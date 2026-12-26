//! Per-peer pairing attempt rate limiting (pure logic, injected clock).
//!
//! Pairing prompts are an abuse surface: anyone on the LAN can trigger one.
//! This limiter bounds attempts per key (peer certificate fingerprint and/or
//! source IP) with a sliding attempt window plus a longer lockout after
//! repeated failures (declines, timeouts, wrong codes). A successful pairing
//! clears the key's history. State is bounded so key-spraying cannot grow
//! memory without limit.

use std::collections::{BTreeMap, VecDeque};
use std::time::{Duration, Instant};

/// Attempts allowed per key inside [`PairingRateLimiter::WINDOW`].
pub const MAX_PAIRING_ATTEMPTS_PER_WINDOW: usize = 5;
/// Sliding window for counting pairing attempts.
pub const PAIRING_ATTEMPT_WINDOW: Duration = Duration::from_secs(60);
/// Failures (decline/timeout/wrong code) that trigger a lockout.
pub const MAX_PAIRING_FAILURES_BEFORE_LOCKOUT: u32 = 5;
/// How long a key stays locked out after too many failures.
pub const PAIRING_LOCKOUT: Duration = Duration::from_secs(300);
/// Hard cap on tracked keys (oldest-idle keys are evicted first).
const MAX_TRACKED_KEYS: usize = 1024;

#[derive(Debug, Default)]
struct KeyState {
    attempts: VecDeque<Instant>,
    failures: u32,
    locked_until: Option<Instant>,
    last_seen: Option<Instant>,
}

/// Sliding-window + failure-lockout limiter for pairing attempts.
#[derive(Debug, Default)]
pub struct PairingRateLimiter {
    keys: BTreeMap<String, KeyState>,
}

impl PairingRateLimiter {
    /// Creates an empty limiter.
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn prune(state: &mut KeyState, now: Instant) {
        while let Some(front) = state.attempts.front() {
            if now.duration_since(*front) >= PAIRING_ATTEMPT_WINDOW {
                state.attempts.pop_front();
            } else {
                break;
            }
        }
        if state.locked_until.is_some_and(|until| now >= until) {
            state.locked_until = None;
            state.failures = 0;
        }
    }

    /// Bounds tracked keys before inserting a new one: evicts the
    /// least-recently-seen key at the cap. Every insertion path must
    /// go through here — `record_failure` previously inserted via
    /// `entry()` directly, so failure key-spraying (fresh cert
    /// fingerprints) grew the map without limit.
    fn ensure_capacity_for(&mut self, key: &str) {
        if !self.keys.contains_key(key)
            && self.keys.len() >= MAX_TRACKED_KEYS
            && let Some(oldest) = self
                .keys
                .iter()
                .min_by_key(|(_, s)| s.last_seen)
                .map(|(k, _)| k.clone())
        {
            self.keys.remove(&oldest);
        }
    }

    /// Checks whether `key` may start a pairing attempt at `now`, recording
    /// the attempt if allowed.
    ///
    /// # Errors
    /// Returns the remaining wait when the key is locked out or has used up
    /// its attempts in the current window. The attempt is not recorded then.
    pub fn check_and_record_attempt(&mut self, key: &str, now: Instant) -> Result<(), Duration> {
        self.ensure_capacity_for(key);
        let state = self.keys.entry(key.to_owned()).or_default();
        Self::prune(state, now);
        state.last_seen = Some(now);
        if let Some(until) = state.locked_until {
            return Err(until.duration_since(now));
        }
        if state.attempts.len() >= MAX_PAIRING_ATTEMPTS_PER_WINDOW {
            let oldest = state.attempts.front().copied().unwrap_or(now);
            let retry = PAIRING_ATTEMPT_WINDOW
                .checked_sub(now.duration_since(oldest))
                .unwrap_or(Duration::ZERO);
            return Err(retry);
        }
        state.attempts.push_back(now);
        Ok(())
    }

    /// Records a failed attempt (declined, timed out, wrong code). Reaching
    /// [`MAX_PAIRING_FAILURES_BEFORE_LOCKOUT`] locks the key out for
    /// [`PAIRING_LOCKOUT`].
    pub fn record_failure(&mut self, key: &str, now: Instant) {
        self.ensure_capacity_for(key);
        let state = self.keys.entry(key.to_owned()).or_default();
        Self::prune(state, now);
        state.last_seen = Some(now);
        state.failures = state.failures.saturating_add(1);
        if state.failures >= MAX_PAIRING_FAILURES_BEFORE_LOCKOUT {
            state.locked_until = Some(now + PAIRING_LOCKOUT);
        }
    }

    /// Clears all history for `key` after a successful pairing.
    pub fn record_success(&mut self, key: &str) {
        self.keys.remove(key);
    }

    /// Returns `true` if `key` is currently locked out at `now`.
    #[must_use]
    pub fn is_locked_out(&mut self, key: &str, now: Instant) -> bool {
        let Some(state) = self.keys.get_mut(key) else {
            return false;
        };
        Self::prune(state, now);
        state.locked_until.is_some()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn window_limits_attempts_then_recovers() {
        let mut rl = PairingRateLimiter::new();
        let t0 = Instant::now();
        for _ in 0..MAX_PAIRING_ATTEMPTS_PER_WINDOW {
            assert!(rl.check_and_record_attempt("peer-a", t0).is_ok());
        }
        // Next attempt inside the window is refused with a retry hint,
        // but a different peer is unaffected.
        assert!(rl.check_and_record_attempt("peer-a", t0).is_err());
        assert!(rl.check_and_record_attempt("peer-b", t0).is_ok());
        // After the window slides past, attempts are allowed again.
        let later = t0 + PAIRING_ATTEMPT_WINDOW + Duration::from_secs(1);
        assert!(rl.check_and_record_attempt("peer-a", later).is_ok());
    }

    #[test]
    fn repeated_failures_lock_out_then_expire() {
        let mut rl = PairingRateLimiter::new();
        let t0 = Instant::now();
        for _ in 0..MAX_PAIRING_FAILURES_BEFORE_LOCKOUT {
            rl.record_failure("attacker", t0);
        }
        assert!(rl.is_locked_out("attacker", t0));
        assert!(rl.check_and_record_attempt("attacker", t0).is_err());
        let after = t0 + PAIRING_LOCKOUT + Duration::from_secs(1);
        assert!(!rl.is_locked_out("attacker", after));
        assert!(rl.check_and_record_attempt("attacker", after).is_ok());
    }

    #[test]
    fn failure_key_spraying_stays_bounded() {
        let mut rl = PairingRateLimiter::new();
        let t0 = Instant::now();
        for i in 0..(MAX_TRACKED_KEYS + 64) {
            rl.record_failure(&format!("spray-{i}"), t0);
        }
        assert!(
            rl.keys.len() <= MAX_TRACKED_KEYS,
            "record_failure must evict at the cap, got {}",
            rl.keys.len()
        );
    }

    #[test]
    fn success_clears_history() {
        let mut rl = PairingRateLimiter::new();
        let t0 = Instant::now();
        for _ in 0..MAX_PAIRING_FAILURES_BEFORE_LOCKOUT {
            rl.record_failure("peer", t0);
        }
        assert!(rl.is_locked_out("peer", t0));
        rl.record_success("peer");
        assert!(!rl.is_locked_out("peer", t0));
        assert!(rl.check_and_record_attempt("peer", t0).is_ok());
    }
}
