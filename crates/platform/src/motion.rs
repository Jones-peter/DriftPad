//! Pure, platform-independent motion pipeline logic: pointer gain with a
//! velocity-based acceleration curve and fractional-remainder accumulation,
//! latest-only motion coalescing with a rate cap, receiver drain-to-latest
//! selection plus no-overshoot smoothing interpolation toward the latest
//! cumulative target, Raw Input vs low-level-hook source arbitration, and
//! `EnterScreen` acknowledgement tracking / classification.
//!
//! Everything here is deterministic and unit-tested on any OS; the Windows
//! capture/injection code and the desktop session bridge are thin adapters
//! over these types. Time is always supplied by the caller as monotonic
//! milliseconds so tests never sleep.

use driftpad_protocol::MotionDatagram;

/// Default remote pointer gain in percent (`175` = 1.75x).
///
/// Raw Input reports unaccelerated device counts; applying them 1px:1count
/// makes the remote cursor far slower than the local Windows pointer feel
/// (default speed + "enhance pointer precision"). 1.75x is a sane middle
/// ground for a typical 800-1600 DPI mouse and is user-configurable.
pub const DEFAULT_POINTER_GAIN_PERCENT: u32 = 175;
/// Minimum configurable pointer gain in percent (0.25x, very slow/precise).
pub const MIN_POINTER_GAIN_PERCENT: u32 = 25;
/// Maximum configurable pointer gain in percent (4x).
pub const MAX_POINTER_GAIN_PERCENT: u32 = 400;

/// Clamps a configured pointer gain percent into the supported range.
#[must_use]
pub const fn clamp_pointer_gain_percent(percent: u32) -> u32 {
    if percent < MIN_POINTER_GAIN_PERCENT {
        MIN_POINTER_GAIN_PERCENT
    } else if percent > MAX_POINTER_GAIN_PERCENT {
        MAX_POINTER_GAIN_PERCENT
    } else {
        percent
    }
}

/// Minimum acceleration factor in milli-units (`600` = 0.60x the configured
/// gain) for slow, precise movement.
pub const POINTER_ACCEL_MIN_FACTOR_MILLI: u32 = 600;
/// Maximum acceleration factor in milli-units (`1950` = 1.95x the configured
/// gain) for fast flicks. Bounded so a flick can never run away.
pub const POINTER_ACCEL_MAX_FACTOR_MILLI: u32 = 1_950;
/// Time constant of the pointer-velocity estimator. Long enough that one
/// bursty Raw Input batch does not spike the gain, short enough that a
/// deliberate flick is boosted within a few batches.
const POINTER_VELOCITY_TAU_MS: f64 = 25.0;
/// `(speed in raw counts/sec, factor milli)` knots of the acceleration
/// curve, linearly interpolated. The configured gain setting stays the
/// anchor: factor is ~1.0 at ordinary movement speeds (~600-800 counts/s
/// on a typical 800-1600 DPI mouse), below it for slow precise aim, and
/// up to [`POINTER_ACCEL_MAX_FACTOR_MILLI`] for fast flicks — the same
/// shape as Windows "enhance pointer precision", applied to raw counts
/// that otherwise have no acceleration at all.
const POINTER_ACCEL_KNOTS: [(u32, u32); 7] = [
    (0, 600),
    (200, 750),
    (600, 950),
    (1_200, 1_150),
    (2_500, 1_450),
    (5_000, 1_750),
    (9_000, 1_950),
];

/// Acceleration factor (milli-units, `1000` = 1.0x) for a raw-count speed.
/// Monotonic non-decreasing and bounded by
/// [`POINTER_ACCEL_MIN_FACTOR_MILLI`]..=[`POINTER_ACCEL_MAX_FACTOR_MILLI`].
#[must_use]
pub fn pointer_accel_factor_milli(speed_counts_per_sec: u32) -> u32 {
    let mut prev = POINTER_ACCEL_KNOTS[0];
    for &knot in &POINTER_ACCEL_KNOTS[1..] {
        if speed_counts_per_sec <= knot.0 {
            let (x0, y0) = prev;
            let (x1, y1) = knot;
            // x1 > x0 for every knot pair; integer interpolation keeps the
            // curve exactly reproducible in tests.
            return y0 + (y1 - y0) * (speed_counts_per_sec - x0) / (x1 - x0);
        }
        prev = knot;
    }
    POINTER_ACCEL_MAX_FACTOR_MILLI
}

/// Pointer gain scaler that preserves sub-pixel remainders.
///
/// Slow, precise movement (e.g. 1 count at a time at 1.75x) must not lose
/// distance to truncation: the fractional part is carried into the next
/// delta, so the long-run output equals `input * gain` exactly.
///
/// [`Self::apply_at`] additionally scales by the velocity-based
/// acceleration curve ([`pointer_accel_factor_milli`]): the configured
/// percent remains the anchor gain at ordinary speeds, slow movement is
/// finer than the setting, and fast flicks travel further. Both axes
/// share one factor derived from speed magnitude, so direction is never
/// distorted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PointerGain {
    gain_milli: u32,
    remainder_x_milli_px: i64,
    remainder_y_milli_px: i64,
    /// Smoothed raw-count speed estimate (counts/sec) for acceleration.
    velocity_cps: u32,
    last_apply_ms: Option<u64>,
}

impl Default for PointerGain {
    fn default() -> Self {
        Self::from_percent(DEFAULT_POINTER_GAIN_PERCENT)
    }
}

impl PointerGain {
    /// Creates a scaler from a gain percent (`100` = 1.0x), clamped to
    /// [`MIN_POINTER_GAIN_PERCENT`]..=[`MAX_POINTER_GAIN_PERCENT`].
    #[must_use]
    pub const fn from_percent(percent: u32) -> Self {
        Self {
            gain_milli: clamp_pointer_gain_percent(percent) * 10,
            remainder_x_milli_px: 0,
            remainder_y_milli_px: 0,
            velocity_cps: 0,
            last_apply_ms: None,
        }
    }

    /// Current gain in percent.
    #[must_use]
    pub const fn percent(&self) -> u32 {
        self.gain_milli / 10
    }

    /// Updates the gain (e.g. the user moved the settings slider), keeping
    /// any accumulated sub-pixel remainder so the cursor does not jump.
    pub fn set_percent(&mut self, percent: u32) {
        self.gain_milli = clamp_pointer_gain_percent(percent) * 10;
    }

    /// Drops the accumulated remainder and the velocity estimate. Call on
    /// screen enter/leave so a fraction (or a flick's boost) earned on one
    /// screen is not spent on another.
    pub fn reset_remainder(&mut self) {
        self.remainder_x_milli_px = 0;
        self.remainder_y_milli_px = 0;
        self.velocity_cps = 0;
        self.last_apply_ms = None;
    }

    /// Current smoothed raw-count speed estimate in counts/sec.
    #[must_use]
    pub const fn velocity_cps(&self) -> u32 {
        self.velocity_cps
    }

    /// Scales one raw delta at the flat configured gain (no acceleration),
    /// carrying the remainder. Prefer [`Self::apply_at`] on the live path.
    pub fn apply(&mut self, dx: i32, dy: i32) -> (i32, i32) {
        self.scale(dx, dy, self.gain_milli)
    }

    /// Scales one raw delta with velocity-based pointer acceleration.
    ///
    /// `now_ms` is a monotonic millisecond clock supplied by the caller.
    /// Speed is estimated from this batch's distance over the time since
    /// the previous batch, smoothed with an EMA so single bursty batches
    /// do not spike the gain; a pause decays the estimate back to the
    /// slow/precise end of the curve. A zero delta (e.g. a scroll-only
    /// batch) leaves the estimate untouched.
    pub fn apply_at(&mut self, now_ms: u64, dx: i32, dy: i32) -> (i32, i32) {
        if dx == 0 && dy == 0 {
            return (0, 0);
        }
        let dist_counts = f64::from(dx).hypot(f64::from(dy));
        // Same-millisecond batch (the caller's clock is whole ms, so
        // sub-ms batches share a timestamp): no time has measurably
        // elapsed, so it must not move the velocity estimate at all.
        // Clamping dt to 1 ms and EMA-blending anyway let a burst of
        // same-ms batches inflate the estimate toward flick gain with
        // no real time passing. The batch still scales at the current
        // factor, so no distance is lost.
        if self.last_apply_ms == Some(now_ms) {
            let factor_milli = pointer_accel_factor_milli(self.velocity_cps);
            let effective_gain_milli = self.gain_milli * factor_milli / 1000;
            return self.scale(dx, dy, effective_gain_milli);
        }
        // Clamp dt: a long pause must read as (near-)zero speed, not
        // divide by the whole pause and then EMA-blend with a stale
        // flick velocity.
        let dt_ms = self
            .last_apply_ms
            .map_or(8, |last| now_ms.saturating_sub(last))
            .clamp(1, 100);
        let inst_cps = dist_counts * 1000.0 / dt_ms as f64;
        self.velocity_cps = if self.last_apply_ms.is_none() {
            inst_cps.round() as u32
        } else {
            let alpha = 1.0 - (-(dt_ms as f64) / POINTER_VELOCITY_TAU_MS).exp();
            (f64::from(self.velocity_cps) + (inst_cps - f64::from(self.velocity_cps)) * alpha)
                .round()
                .clamp(0.0, f64::from(u32::MAX)) as u32
        };
        self.last_apply_ms = Some(now_ms);
        let factor_milli = pointer_accel_factor_milli(self.velocity_cps);
        let effective_gain_milli = self.gain_milli * factor_milli / 1000;
        self.scale(dx, dy, effective_gain_milli)
    }

    fn scale(&mut self, dx: i32, dy: i32, gain_milli: u32) -> (i32, i32) {
        let total_x = self.remainder_x_milli_px + i64::from(dx) * i64::from(gain_milli);
        let total_y = self.remainder_y_milli_px + i64::from(dy) * i64::from(gain_milli);
        // Truncation toward zero keeps the remainder sign consistent for
        // negative motion, so back-and-forth movement nets to zero.
        let out_x = total_x / 1000;
        let out_y = total_y / 1000;
        self.remainder_x_milli_px = total_x - out_x * 1000;
        self.remainder_y_milli_px = total_y - out_y * 1000;
        (
            out_x.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            out_y.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        )
    }
}

/// Default minimum interval between motion datagrams: 2 ms = max 500/s.
///
/// A 1000 Hz gaming mouse otherwise produces up to 1000 datagrams/s of
/// mostly-redundant cumulative counters. 500/s is above any display refresh
/// rate, so coalescing is invisible while cutting packet pressure 2x; the
/// shorter window also halves the worst-case added motion latency versus
/// the previous 4 ms cap.
pub const DEFAULT_MOTION_MIN_INTERVAL_MS: u64 = 2;

/// Latest-only motion coalescer with a rate cap and zero added idle latency.
///
/// [`MotionDatagram`] carries cumulative counters, so an unsent datagram is
/// fully superseded by the next one: replacing (dropping) it loses no
/// distance. The first datagram after an idle period is emitted immediately;
/// datagrams arriving inside the rate-cap window replace the pending one and
/// are flushed when the window expires.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MotionCoalescer {
    min_interval_ms: u64,
    last_sent_ms: Option<u64>,
    pending: Option<MotionDatagram>,
    coalesced_count: u64,
    sent_count: u64,
}

impl Default for MotionCoalescer {
    fn default() -> Self {
        Self::new(DEFAULT_MOTION_MIN_INTERVAL_MS)
    }
}

impl MotionCoalescer {
    /// Creates a coalescer emitting at most one datagram per interval.
    /// `0` disables the cap (every offer is emitted immediately).
    #[must_use]
    pub const fn new(min_interval_ms: u64) -> Self {
        Self {
            min_interval_ms,
            last_sent_ms: None,
            pending: None,
            coalesced_count: 0,
            sent_count: 0,
        }
    }

    /// Offers the newest cumulative datagram. Returns `Some` to send now, or
    /// `None` if it was stored as the pending latest (flush it later via
    /// [`Self::flush_due`]).
    pub fn offer(&mut self, now_ms: u64, datagram: MotionDatagram) -> Option<MotionDatagram> {
        let due = self
            .last_sent_ms
            .is_none_or(|last| now_ms.saturating_sub(last) >= self.min_interval_ms);
        if due {
            if self.pending.take().is_some() {
                // The pending datagram was superseded before ever being sent.
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            self.last_sent_ms = Some(now_ms);
            self.sent_count = self.sent_count.saturating_add(1);
            Some(datagram)
        } else {
            if self.pending.replace(datagram).is_some() {
                self.coalesced_count = self.coalesced_count.saturating_add(1);
            }
            None
        }
    }

    /// Returns the pending datagram if the rate-cap window has expired.
    pub fn flush_due(&mut self, now_ms: u64) -> Option<MotionDatagram> {
        let deadline = self.next_flush_ms()?;
        if now_ms < deadline {
            return None;
        }
        let datagram = self.pending.take()?;
        self.last_sent_ms = Some(now_ms);
        self.sent_count = self.sent_count.saturating_add(1);
        Some(datagram)
    }

    /// Returns the pending datagram immediately, bypassing the rate
    /// cap. Call before sending a mouse button: the button travels on
    /// the ordered control stream, which is not ordered against
    /// datagrams, so a click must never overtake the motion that
    /// positions it just because that motion was still inside the
    /// 2 ms coalescing window. The cap window restarts from `now_ms`,
    /// so this cannot be used to burst past the cap afterwards.
    pub fn flush_now(&mut self, now_ms: u64) -> Option<MotionDatagram> {
        let datagram = self.pending.take()?;
        self.last_sent_ms = Some(now_ms);
        self.sent_count = self.sent_count.saturating_add(1);
        Some(datagram)
    }

    /// Monotonic-ms deadline at which [`Self::flush_due`] will emit, if a
    /// datagram is pending. Callers arm a timer for this instant.
    #[must_use]
    pub fn next_flush_ms(&self) -> Option<u64> {
        self.pending.as_ref()?;
        Some(
            self.last_sent_ms
                .unwrap_or(0)
                .saturating_add(self.min_interval_ms),
        )
    }

    /// Whether a datagram is waiting for the rate-cap window.
    #[must_use]
    pub const fn has_pending(&self) -> bool {
        self.pending.is_some()
    }

    /// Drops any pending datagram (e.g. the link went down; replaying stale
    /// cumulative motion after a reconnect would jump the cursor). The next
    /// offer after reconnect is emitted immediately.
    pub fn clear_pending(&mut self) {
        self.pending = None;
        self.last_sent_ms = None;
    }

    /// Number of datagrams dropped because a newer cumulative one replaced
    /// them before sending. High values are expected with high-Hz mice.
    #[must_use]
    pub const fn coalesced_count(&self) -> u64 {
        self.coalesced_count
    }

    /// Number of datagrams emitted for sending.
    #[must_use]
    pub const fn sent_count(&self) -> u64 {
        self.sent_count
    }
}

/// Returns whichever datagram is newer by wrapping sequence number.
///
/// Receiver drain-to-latest: when several cumulative motion datagrams are
/// already queued (the receiver was busy injecting, sending an edge hit,
/// or the network delivered a burst), only the newest carries information
/// — every older one is fully superseded because the counters are
/// cumulative. Keeping the newest and dropping the rest removes replay
/// lag without losing any distance or scroll.
#[must_use]
pub fn newer_motion_datagram(current: MotionDatagram, candidate: MotionDatagram) -> MotionDatagram {
    if MotionDatagram::is_newer_seq(candidate.seq, current.seq) {
        candidate
    } else {
        current
    }
}

/// Maximum already-queued datagrams drained per receive before processing
/// the latest. Bounds the drain so a motion flood cannot starve ordered
/// control (keys/buttons/leave) on the same session loop; any remainder
/// is drained on the next receive, still latest-only.
pub const MAX_MOTION_DRAIN_PER_RECV: usize = 64;

/// Interval at which the receiver ticks [`MotionSmoother`] while it is
/// still interpolating toward the latest target and no new datagram has
/// arrived (250 Hz, above any display refresh rate).
pub const MOTION_SMOOTHING_TICK_MS: u64 = 4;
/// Exponential time constant of receiver smoothing. Each 4 ms tick
/// closes ~39% of the remaining distance: a network burst is spread over
/// the next few frames instead of landing as one jump, while steady
/// movement lags the latest target by only a few milliseconds.
const MOTION_SMOOTHING_TAU_MS: f64 = 8.0;
/// Hard cap on how far the injected cursor may lag behind the latest
/// known target. A huge burst (long stall, fast flick) steps straight to
/// within this distance instead of gliding for tens of milliseconds.
pub const MOTION_SMOOTHING_MAX_LAG_PX: i64 = 48;

/// Receiver-side smoothing interpolation toward the latest cumulative
/// motion target, with **no overshoot and no prediction**.
///
/// Datagrams arrive jittered/bursty even when the hand moves smoothly;
/// injecting each cumulative delta whole makes the remote cursor jump,
/// then stall, then jump. This interpolator instead keeps an applied
/// position (sub-pixel, milli-px) and on every new target / tick moves it
/// a fraction of the *remaining* distance toward that target:
///
/// - The step is always a fraction (<= 1) of the remaining vector, so the
///   applied position can never pass the latest known target on either
///   axis. There is no velocity extrapolation: if the hand stops, the
///   cursor settles exactly on the last target and stops.
/// - A newer target simply replaces the old one mid-flight (retargeting);
///   if it lies behind the applied position, the cursor eases back toward
///   it, never beyond it.
/// - After an idle pause a moderate first step is applied whole, so
///   starting to move has no added latency, and small precise deltas
///   (<= 1 px remaining) snap exactly. A huge target after a long gap is
///   treated as a stall burst instead and still spread/capped, since a
///   hand does not teleport 100+ px in one step.
/// - Lag behind the target is capped ([`MOTION_SMOOTHING_MAX_LAG_PX`]),
///   and [`Self::flush`] snaps to the target instantly — call it before
///   injecting a mouse button so a click lands where the hand actually
///   is, not where interpolation had reached.
///
/// Scroll is deliberately not smoothed (discrete wheel ticks); callers
/// inject the drained datagram's cumulative scroll delta immediately.
/// Time is caller-supplied monotonic milliseconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionSmoother {
    has_target: bool,
    applied_x_milli_px: i64,
    applied_y_milli_px: i64,
    target_x_milli_px: i64,
    target_y_milli_px: i64,
    emitted_x_px: i64,
    emitted_y_px: i64,
    last_step_ms: Option<u64>,
}

impl Default for MotionSmoother {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionSmoother {
    /// Creates a smoother with no target; the first [`Self::on_target`]
    /// only establishes the baseline and emits nothing.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            has_target: false,
            applied_x_milli_px: 0,
            applied_y_milli_px: 0,
            target_x_milli_px: 0,
            target_y_milli_px: 0,
            emitted_x_px: 0,
            emitted_y_px: 0,
            last_step_ms: None,
        }
    }

    /// Forgets target and applied position (screen leave / disconnect).
    /// The next [`Self::on_target`] re-baselines instead of jumping.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Establishes the cumulative baseline at `(acc_x, acc_y)` with no
    /// motion emitted (screen enter / first datagram of an entry).
    pub fn reset_to(&mut self, acc_x: i64, acc_y: i64, now_ms: u64) {
        self.has_target = true;
        self.applied_x_milli_px = acc_x.saturating_mul(1000);
        self.applied_y_milli_px = acc_y.saturating_mul(1000);
        self.target_x_milli_px = self.applied_x_milli_px;
        self.target_y_milli_px = self.applied_y_milli_px;
        self.emitted_x_px = acc_x;
        self.emitted_y_px = acc_y;
        self.last_step_ms = Some(now_ms);
    }

    /// Whether a baseline/target has been established.
    #[must_use]
    pub const fn has_target(&self) -> bool {
        self.has_target
    }

    /// Whether the applied position has reached the latest target.
    /// Callers only need a smoothing tick while this is `false`.
    #[must_use]
    pub const fn is_settled(&self) -> bool {
        !self.has_target
            || (self.applied_x_milli_px == self.target_x_milli_px
                && self.applied_y_milli_px == self.target_y_milli_px)
    }

    /// Whole pixels still to travel to reach the latest target
    /// (truncated toward zero per axis; `(0, 0)` when settled).
    #[must_use]
    pub const fn pending_px(&self) -> (i64, i64) {
        if !self.has_target {
            return (0, 0);
        }
        (
            (self.target_x_milli_px - self.applied_x_milli_px) / 1000,
            (self.target_y_milli_px - self.applied_y_milli_px) / 1000,
        )
    }

    /// Accepts the newest cumulative target and steps toward it now.
    /// Returns the whole-pixel delta to inject (possibly `(0, 0)` for a
    /// sub-pixel step; the fraction is retained, never lost).
    pub fn on_target(&mut self, acc_x: i64, acc_y: i64, now_ms: u64) -> (i32, i32) {
        if !self.has_target {
            self.reset_to(acc_x, acc_y, now_ms);
            return (0, 0);
        }
        self.target_x_milli_px = acc_x.saturating_mul(1000);
        self.target_y_milli_px = acc_y.saturating_mul(1000);
        self.step(now_ms)
    }

    /// Continues interpolating toward the existing target. Call every
    /// [`MOTION_SMOOTHING_TICK_MS`] while [`Self::is_settled`] is `false`
    /// and no newer datagram has arrived.
    pub fn tick(&mut self, now_ms: u64) -> (i32, i32) {
        self.step(now_ms)
    }

    /// Snaps applied position to the latest target, returning the exact
    /// remaining whole-pixel delta. Call before injecting a mouse button
    /// (click must land at the hand's real position) — never overshoots,
    /// it lands exactly on the target.
    pub fn flush(&mut self) -> (i32, i32) {
        if !self.has_target {
            return (0, 0);
        }
        self.applied_x_milli_px = self.target_x_milli_px;
        self.applied_y_milli_px = self.target_y_milli_px;
        self.take_emitted_delta()
    }

    fn step(&mut self, now_ms: u64) -> (i32, i32) {
        if !self.has_target {
            return (0, 0);
        }
        let rem_x = self.target_x_milli_px - self.applied_x_milli_px;
        let rem_y = self.target_y_milli_px - self.applied_y_milli_px;
        if rem_x == 0 && rem_y == 0 {
            self.last_step_ms = Some(now_ms);
            return (0, 0);
        }
        let dt_ms = self
            .last_step_ms
            .map_or(100, |last| now_ms.saturating_sub(last))
            .min(100);
        if dt_ms == 0 {
            // Same-millisecond retarget: keep the newest target, step on
            // the next tick/arrival instead of inventing elapsed time.
            return (0, 0);
        }
        self.last_step_ms = Some(now_ms);
        let rem_mag = (rem_x as f64).hypot(rem_y as f64);
        // Snap the final pixel exactly: precise movement must land, and
        // the exponential tail must terminate in finite ticks. Also snap
        // a moderate step after an idle pause (no added start latency);
        // a huge step after a long gap is a stall burst, handled below.
        let (step_x, step_y) = if (rem_x.abs() <= 1000 && rem_y.abs() <= 1000)
            || (dt_ms >= 32 && rem_mag <= 64_000.0)
        {
            (rem_x, rem_y)
        } else {
            // For a huge remaining distance, cap the effective dt so a
            // stall burst is spread over ticks instead of saturating the
            // exponential into a single jump.
            let alpha_dt_ms = if rem_mag > 64_000.0 {
                dt_ms.min(8)
            } else {
                dt_ms
            };
            let alpha = 1.0 - (-(alpha_dt_ms as f64) / MOTION_SMOOTHING_TAU_MS).exp();
            let mut step_x = (rem_x as f64 * alpha) as i64;
            let mut step_y = (rem_y as f64 * alpha) as i64;
            // Lag cap: if this step would still leave us further than
            // the cap behind the target, scale the step up (same
            // direction, still a fraction of remaining) to land exactly
            // cap-distance behind it.
            let after_mag = ((rem_x - step_x) as f64).hypot((rem_y - step_y) as f64);
            let cap_milli = (MOTION_SMOOTHING_MAX_LAG_PX * 1000) as f64;
            if after_mag > cap_milli && rem_mag > 0.0 {
                let fraction = (rem_mag - cap_milli) / rem_mag;
                step_x = (rem_x as f64 * fraction) as i64;
                step_y = (rem_y as f64 * fraction) as i64;
            }
            // No-overshoot clamp, per axis, regardless of rounding.
            (
                step_x.clamp(rem_x.min(0), rem_x.max(0)),
                step_y.clamp(rem_y.min(0), rem_y.max(0)),
            )
        };
        self.applied_x_milli_px += step_x;
        self.applied_y_milli_px += step_y;
        self.take_emitted_delta()
    }

    fn take_emitted_delta(&mut self) -> (i32, i32) {
        // Emit only whole pixels completed in the direction of travel
        // (truncate the applied position toward the last emitted
        // pixel). Plain floor division rounds negative positions
        // away from the emitted pixel: applied -9.5 px emitted -10,
        // so if the hand then reversed to a -9 target the injected
        // cursor sat 1 px past the latest target. Truncating toward
        // the emitted pixel keeps the cursor on the near side of the
        // applied position in both directions and both signs, so it
        // can lag the target by <1 px but never pass it.
        let new_x = trunc_toward_emitted(self.applied_x_milli_px, self.emitted_x_px);
        let new_y = trunc_toward_emitted(self.applied_y_milli_px, self.emitted_y_px);
        let dx = new_x - self.emitted_x_px;
        let dy = new_y - self.emitted_y_px;
        self.emitted_x_px = new_x;
        self.emitted_y_px = new_y;
        (
            dx.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
            dy.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32,
        )
    }
}

/// Whole pixel nearest `applied_milli_px` on the `emitted_px` side:
/// floor when moving up from the emitted pixel, ceil when moving
/// down from it. See [`MotionSmoother::take_emitted_delta`].
const fn trunc_toward_emitted(applied_milli_px: i64, emitted_px: i64) -> i64 {
    if applied_milli_px >= emitted_px.saturating_mul(1000) {
        applied_milli_px.div_euclid(1000)
    } else {
        // Ceil division for possibly-negative values.
        applied_milli_px.saturating_add(999).div_euclid(1000)
    }
}

/// Which Windows motion source is currently authoritative.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MotionSource {
    /// Not yet known whether relative Raw Input exists for this device;
    /// hook deltas are accumulated, not emitted, during the probe window.
    Probing,
    /// Relative Raw Input (`WM_INPUT`) is the single source of truth;
    /// `WH_MOUSE_LL` move deltas are ignored.
    RawInput,
    /// No relative Raw Input (e.g. some Precision Touchpads); hook deltas
    /// are the single source of truth.
    HookOnly,
}

/// How long hook deltas are held while waiting to see if Raw Input exists.
pub const MOTION_PROBE_MS: u64 = 250;
/// After this long without Raw Input, a hook move re-enters probing (the
/// user may have switched from mouse to touchpad).
pub const MOTION_RAW_IDLE_REPROBE_MS: u64 = 3_000;

/// Single-source-of-truth arbitration between Raw Input and the LL hook.
///
/// Both sources fire for the same physical mouse movement, and their
/// delivery order is not guaranteed: the previous "did the raw sequence
/// change since the last hook move?" check double-counted whenever the hook
/// callback ran before `WM_INPUT` for the same move. This arbiter instead
/// latches a mode:
///
/// - Raw Input arriving at any time latches [`MotionSource::RawInput`] and
///   hook deltas are never emitted again (until a long raw-idle re-probe).
/// - Hook deltas are only emitted after a full probe window with no Raw
///   Input, proving the device has no relative raw stream. Deltas seen
///   during probing are accumulated and emitted as one sum on transition,
///   so no distance is lost — the only cost is a one-off 250 ms delay for
///   touchpad-only devices at capture start / device switch.
/// - If Raw Input appears while in [`MotionSource::HookOnly`] (user grabbed
///   the mouse), that first raw delta is dropped because the hook already
///   emitted approximately the same movement; subsequent raw deltas flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MotionSourceArbiter {
    mode: MotionSource,
    probe_start_ms: Option<u64>,
    pending_dx: i32,
    pending_dy: i32,
    last_raw_ms: Option<u64>,
}

impl Default for MotionSourceArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl MotionSourceArbiter {
    /// Creates an arbiter in the probing state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            mode: MotionSource::Probing,
            probe_start_ms: None,
            pending_dx: 0,
            pending_dy: 0,
            last_raw_ms: None,
        }
    }

    /// Current authoritative source.
    #[must_use]
    pub const fn mode(&self) -> MotionSource {
        self.mode
    }

    /// Back to probing (capture restart). Accumulated probe deltas are
    /// dropped; they belong to the previous capture session.
    pub fn reset(&mut self) {
        *self = Self::new();
    }

    /// Feeds a relative Raw Input delta. Returns the delta to emit, if any.
    pub fn on_raw(&mut self, now_ms: u64, dx: i32, dy: i32) -> Option<(i32, i32)> {
        let was_hook_only = self.mode == MotionSource::HookOnly;
        self.mode = MotionSource::RawInput;
        self.probe_start_ms = None;
        self.pending_dx = 0;
        self.pending_dy = 0;
        self.last_raw_ms = Some(now_ms);
        if was_hook_only {
            // The hook already emitted this movement; emitting the raw copy
            // too would double-count exactly once at the device switch.
            None
        } else {
            Some((dx, dy))
        }
    }

    /// Feeds a `WH_MOUSE_LL` move delta. Returns the delta to emit, if any.
    pub fn on_hook(&mut self, now_ms: u64, dx: i32, dy: i32) -> Option<(i32, i32)> {
        match self.mode {
            MotionSource::RawInput => {
                let raw_idle = self
                    .last_raw_ms
                    .is_none_or(|last| now_ms.saturating_sub(last) > MOTION_RAW_IDLE_REPROBE_MS);
                if raw_idle {
                    // Possibly a switch to a touchpad: probe again rather
                    // than ignoring hook motion forever.
                    self.mode = MotionSource::Probing;
                    self.probe_start_ms = Some(now_ms);
                    self.pending_dx = dx;
                    self.pending_dy = dy;
                }
                None
            }
            MotionSource::HookOnly => Some((dx, dy)),
            MotionSource::Probing => {
                self.pending_dx = self.pending_dx.saturating_add(dx);
                self.pending_dy = self.pending_dy.saturating_add(dy);
                match self.probe_start_ms {
                    None => {
                        self.probe_start_ms = Some(now_ms);
                        None
                    }
                    Some(start) if now_ms.saturating_sub(start) >= MOTION_PROBE_MS => {
                        self.mode = MotionSource::HookOnly;
                        self.probe_start_ms = None;
                        let out = (self.pending_dx, self.pending_dy);
                        self.pending_dx = 0;
                        self.pending_dy = 0;
                        Some(out)
                    }
                    Some(_) => None,
                }
            }
        }
    }
}

/// Fast `EnterScreen` retry interval while waiting for `EnterAck`.
/// The ack normally returns in one LAN RTT; 100 ms keeps a lost
/// entry/ack from feeling like a dead keyboard for a quarter second
/// while staying trivially cheap (same entry_seq, re-ack only).
pub const ENTER_FAST_RETRY_MS: u64 = 100;
/// Number of fast retries before dropping to the slow interval.
pub const ENTER_FAST_RETRIES: u32 = 20;
/// Slow `EnterScreen` retry interval thereafter, for as long as the server
/// believes the cursor is on that peer. Cheap (1 msg/s) and self-repairing
/// if the client session restarted without the server noticing.
pub const ENTER_SLOW_RETRY_MS: u64 = 1_000;

/// Server-side tracking of one `EnterScreen` awaiting its `EnterAck`.
///
/// Retries resend the *same* `entry_seq`; the client treats a duplicate of
/// the active entry as re-ack-only (no cursor warp), so retrying is safe
/// even if the original was delivered and only the ack was lost.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct EnterTracker {
    entry_seq: u64,
    acked: bool,
    last_sent_ms: u64,
    retries: u32,
}

impl EnterTracker {
    /// Starts tracking an `EnterScreen` that was just sent.
    #[must_use]
    pub const fn begin(entry_seq: u64, now_ms: u64) -> Self {
        Self {
            entry_seq,
            acked: false,
            last_sent_ms: now_ms,
            retries: 0,
        }
    }

    /// The tracked entry sequence.
    #[must_use]
    pub const fn entry_seq(&self) -> u64 {
        self.entry_seq
    }

    /// Whether the matching `EnterAck` has been seen.
    #[must_use]
    pub const fn is_acked(&self) -> bool {
        self.acked
    }

    /// Number of resends performed so far.
    #[must_use]
    pub const fn retries(&self) -> u32 {
        self.retries
    }

    /// Records an `EnterAck`. Returns `true` if it matched this entry.
    pub fn on_ack(&mut self, entry_seq: u64) -> bool {
        if entry_seq == self.entry_seq {
            self.acked = true;
            true
        } else {
            false
        }
    }

    /// Whether the `EnterScreen` should be resent now.
    #[must_use]
    pub const fn due_retry(&self, now_ms: u64) -> bool {
        if self.acked {
            return false;
        }
        let interval = if self.retries < ENTER_FAST_RETRIES {
            ENTER_FAST_RETRY_MS
        } else {
            ENTER_SLOW_RETRY_MS
        };
        now_ms.saturating_sub(self.last_sent_ms) >= interval
    }

    /// Records that a resend just happened.
    pub fn mark_retried(&mut self, now_ms: u64) {
        self.last_sent_ms = now_ms;
        self.retries = self.retries.saturating_add(1);
    }

    /// Restarts ack tracking after a reconnect resync resend: the client
    /// session is new, so a previously-acked entry must be acked again.
    pub fn restart(&mut self, now_ms: u64) {
        self.acked = false;
        self.retries = 0;
        self.last_sent_ms = now_ms;
    }
}

/// What a client should do with an incoming `EnterScreen`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnterDecision {
    /// New entry: activate, warp the cursor to the entry point, reset the
    /// motion baseline, and ack.
    EnterAndWarp,
    /// Duplicate of the currently active entry (server retry/resync):
    /// re-ack only — do not warp or reset the motion baseline, the user
    /// has already moved from the entry point.
    ReAckOnly,
    /// Older than the active entry within this session: ignore entirely.
    StaleIgnore,
}

/// Classifies an incoming `EnterScreen` against the client's current state.
///
/// When the client is inactive, any sequence is accepted: that is the repair
/// path for a lost entry or a restarted client session, and within one
/// connection entry sequences only move forward.
#[must_use]
pub const fn classify_enter(
    active_remote: bool,
    active_entry_seq: u64,
    incoming_entry_seq: u64,
) -> EnterDecision {
    if !active_remote {
        EnterDecision::EnterAndWarp
    } else if incoming_entry_seq == active_entry_seq {
        EnterDecision::ReAckOnly
    } else if incoming_entry_seq < active_entry_seq {
        EnterDecision::StaleIgnore
    } else {
        EnterDecision::EnterAndWarp
    }
}

/// Consecutive missed hook probes before the low-level hooks are
/// reinstalled. With the 500 ms probe interval this repairs a
/// silently removed hook within ~1.5-2 s while tolerating a
/// transient probe loss (e.g. `SendInput` momentarily blocked by an
/// elevated foreground app). Hooks are also pre-installed at app
/// start and probed immediately on connect/crossing, so a dead hook
/// is normally repaired before the user ever crosses.
pub const HOOK_PROBE_MISS_LIMIT: u32 = 3;

/// Watchdog for Windows low-level hooks (`WH_KEYBOARD_LL`/`WH_MOUSE_LL`).
///
/// Windows silently removes a low-level hook whose callback does not
/// return within `LowLevelHooksTimeout`, with no error to the installing
/// process. The symptom is asymmetric and confusing: Raw Input mouse
/// motion keeps working (it does not use the hook), crossing still
/// triggers from cursor position, but the keyboard — which only exists
/// on `WH_KEYBOARD_LL` — goes completely dead on the remote while typing
/// still works locally. There is no API to query whether a hook is still
/// installed, so the capture thread periodically injects a tagged probe
/// key (`SendInput`, swallowed by our own hook) and this state machine
/// decides when missed probes mean the hooks must be reinstalled.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HookWatchdog {
    probes_sent: u64,
    missed_ticks: u32,
}

impl Default for HookWatchdog {
    fn default() -> Self {
        Self::new()
    }
}

impl HookWatchdog {
    /// Creates a watchdog with no probes sent yet.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            probes_sent: 0,
            missed_ticks: 0,
        }
    }

    /// Probes the caller has successfully injected so far.
    #[must_use]
    pub const fn probes_sent(&self) -> u64 {
        self.probes_sent
    }

    /// One watchdog tick. `probes_seen` is the cumulative count of probe
    /// keys the keyboard hook has observed. Returns `true` when the hooks
    /// must be reinstalled before sending the next probe.
    ///
    /// The caller sends one probe after every tick (after reinstalling if
    /// told to) and reports success via [`Self::probe_injected`]; a probe
    /// that could not be injected at all (blocked `SendInput`) must not
    /// count as a miss, since it says nothing about hook health.
    pub fn tick(&mut self, probes_seen: u64) -> bool {
        if probes_seen >= self.probes_sent {
            self.missed_ticks = 0;
            return false;
        }
        self.missed_ticks = self.missed_ticks.saturating_add(1);
        if self.missed_ticks >= HOOK_PROBE_MISS_LIMIT {
            self.missed_ticks = 0;
            // Re-baseline: probes injected into the dead hook will never
            // be seen, so stop counting them against the new hook.
            self.probes_sent = probes_seen;
            return true;
        }
        false
    }

    /// Records that one probe key was successfully injected.
    pub fn probe_injected(&mut self) {
        self.probes_sent = self.probes_sent.saturating_add(1);
    }
}

/// How long a keyboard event from one capture source suppresses the
/// identical event from the other source. Both Windows sources
/// (`WH_KEYBOARD_LL` and Raw Input `RIDEV_INPUTSINK`) are delivered on
/// the same hook thread, so copies of one physical keypress arrive
/// within a few milliseconds of each other even under mouse flood;
/// 50 ms absorbs that skew while staying below a human double-tap of
/// the same key. Eating a *raw* copy of a key-repeat is harmless (the
/// hook copy is emitted); raw only has to carry the keyboard while
/// the hook is dead, when there are no hook copies to collide with.
pub const KEY_SOURCE_DEDUP_MS: u64 = 50;
/// Recent events remembered per keyboard source for dedup. Chords
/// (Shift down, A down) can interleave between sources, so a single
/// last-event slot is not enough.
const KEY_SOURCE_HISTORY: usize = 8;

/// Dedup arbiter between the two Windows keyboard capture sources.
///
/// The low-level hook is the only source that can *suppress* local
/// delivery, but it is also the fragile one: Windows silently removes
/// it on callback timeout, and it does not fire for every foreground
/// situation (e.g. an elevated foreground window under UIPI). Raw
/// Input with `RIDEV_INPUTSINK` fires regardless of which local app
/// is focused, so it is registered as a second source and this
/// arbiter emits each physical keypress exactly once, whichever
/// source reports it first. When the hook is healthy it normally
/// wins and the raw copy is dropped; when the hook is dead the raw
/// copy carries typing until the watchdog reinstalls the hook
/// (local delivery may leak during that window — the hook returning
/// nonzero is the only suppression mechanism — but the key at least
/// reaches the remote instead of vanishing).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct KeySourceArbiter {
    /// `(usage, pressed, at_ms)` recently emitted from the hook.
    hook_history: [(u16, bool, u64); KEY_SOURCE_HISTORY],
    hook_next: usize,
    /// `(usage, pressed, at_ms)` recently emitted from Raw Input.
    raw_history: [(u16, bool, u64); KEY_SOURCE_HISTORY],
    raw_next: usize,
}

impl Default for KeySourceArbiter {
    fn default() -> Self {
        Self::new()
    }
}

impl KeySourceArbiter {
    /// Creates an arbiter with empty histories.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            hook_history: [(0, false, 0); KEY_SOURCE_HISTORY],
            hook_next: 0,
            raw_history: [(0, false, 0); KEY_SOURCE_HISTORY],
            raw_next: 0,
        }
    }

    fn seen_recently(
        history: &[(u16, bool, u64); KEY_SOURCE_HISTORY],
        now_ms: u64,
        usage: u16,
        pressed: bool,
    ) -> bool {
        history.iter().any(|&(u, p, at)| {
            u == usage
                && p == pressed
                && at != 0
                && now_ms.saturating_sub(at) <= KEY_SOURCE_DEDUP_MS
        })
    }

    fn record(
        history: &mut [(u16, bool, u64); KEY_SOURCE_HISTORY],
        next: &mut usize,
        now_ms: u64,
        usage: u16,
        pressed: bool,
    ) {
        // `at_ms == 0` is the empty-slot sentinel; a real event at
        // process-relative 0 ms is recorded as 1 so it still dedups.
        history[*next] = (usage, pressed, now_ms.max(1));
        *next = (*next + 1) % KEY_SOURCE_HISTORY;
    }

    /// Feeds one `WH_KEYBOARD_LL` key. Returns `true` if it should be
    /// emitted (Raw Input did not already emit this keypress).
    pub fn on_hook_key(&mut self, now_ms: u64, usage: u16, pressed: bool) -> bool {
        if Self::seen_recently(&self.raw_history, now_ms, usage, pressed) {
            return false;
        }
        Self::record(
            &mut self.hook_history,
            &mut self.hook_next,
            now_ms,
            usage,
            pressed,
        );
        true
    }

    /// Feeds one Raw Input sink key. Returns `true` if it should be
    /// emitted (the hook did not already emit this keypress).
    pub fn on_raw_key(&mut self, now_ms: u64, usage: u16, pressed: bool) -> bool {
        if Self::seen_recently(&self.hook_history, now_ms, usage, pressed) {
            return false;
        }
        Self::record(
            &mut self.raw_history,
            &mut self.raw_next,
            now_ms,
            usage,
            pressed,
        );
        true
    }
}

/// Inset of the remote-cursor park point from the primary screen's
/// bottom-right corner, in physical pixels. The park must not sit at
/// screen centre (visible glitch/bounce while remote, and every
/// physical move excursions around the middle of the user's work),
/// but it also must not sit on the very edge: the `WH_MOUSE_LL`
/// touchpad fallback measures deltas as `pt - park`, and a park on
/// the edge clamps right/down deltas to zero. 160 px of headroom
/// covers any single touchpad event while keeping the park in the
/// inconspicuous corner region.
pub const PARK_INSET_PX: i32 = 160;
/// Half-size of the `ClipCursor` box around the park point. The box
/// confines the physical cursor to the corner region while remote
/// (suppression alone does not stop cursor movement — the hook
/// returning nonzero only blocks message delivery), while leaving
/// enough room for touchpad-fallback `pt - park` deltas to register
/// before the hook re-parks the cursor.
pub const PARK_CLIP_HALF_PX: i32 = 192;

/// Park point for the suppressed local cursor: inset from the
/// bottom-right corner of a `width`x`height` primary screen whose
/// origin is `(origin_x, origin_y)`. Degenerate/tiny screens clamp
/// to their centre rather than parking off-screen.
#[must_use]
pub fn park_point(origin_x: i32, origin_y: i32, width: i32, height: i32) -> (i32, i32) {
    let w = width.max(1);
    let h = height.max(1);
    let inset_x = PARK_INSET_PX.min(w / 2);
    let inset_y = PARK_INSET_PX.min(h / 2);
    (
        origin_x.saturating_add(w - 1 - inset_x),
        origin_y.saturating_add(h - 1 - inset_y),
    )
}

/// `ClipCursor` rectangle `(left, top, right, bottom)` (right/bottom
/// exclusive, Win32 convention) confining the cursor around `park`
/// inside the primary screen rect. Always contains the park point
/// and never extends past the screen, so clipping itself cannot
/// push the cursor somewhere unexpected.
#[must_use]
pub fn park_clip_rect(
    park: (i32, i32),
    origin_x: i32,
    origin_y: i32,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let w = width.max(1);
    let h = height.max(1);
    let left = park
        .0
        .saturating_sub(PARK_CLIP_HALF_PX)
        .max(origin_x)
        .min(park.0);
    let top = park
        .1
        .saturating_sub(PARK_CLIP_HALF_PX)
        .max(origin_y)
        .min(park.1);
    let right = park
        .0
        .saturating_add(PARK_CLIP_HALF_PX)
        .min(origin_x.saturating_add(w))
        .max(park.0.saturating_add(1));
    let bottom = park
        .1
        .saturating_add(PARK_CLIP_HALF_PX)
        .min(origin_y.saturating_add(h))
        .max(park.1.saturating_add(1));
    (left, top, right, bottom)
}

/// Maximum `ShowCursor(FALSE)` depth we will hold. A foreground app
/// can re-show the cursor (`WM_SETCURSOR` class-cursor restore), so
/// re-asserting the hide may need to go deeper than one; the cap
/// stops a pathological app that re-shows every frame from driving
/// the display counter arbitrarily negative (restore must replay
/// exactly the depth we applied).
pub const MAX_CURSOR_HIDE_DEPTH: u32 = 4;

/// Balanced accounting for `ShowCursor` hide/show calls.
///
/// `ShowCursor` is a counter, not a flag: every hide must be paired
/// with a show or the cursor stays invisible after returning local,
/// and a single hide is not sticky while other apps' windows restore
/// their class cursor as the physical cursor moves over them. This
/// tracks the depth *we* applied so re-asserts can deepen it (when
/// the cursor is observed showing again) and restore replays
/// exactly that many shows — never more (which would unhide a cursor
/// another app hid) and never fewer.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CursorHideBalance {
    depth: u32,
}

impl CursorHideBalance {
    /// Creates a balance with no hide applied.
    #[must_use]
    pub const fn new() -> Self {
        Self { depth: 0 }
    }

    /// Hide depth currently applied by us.
    #[must_use]
    pub const fn depth(&self) -> u32 {
        self.depth
    }

    /// Whether we currently hold the cursor hidden.
    #[must_use]
    pub const fn is_hidden(&self) -> bool {
        self.depth > 0
    }

    /// Records entering the remote state. Returns `true` if the
    /// caller must call `ShowCursor(FALSE)` (first hide only;
    /// re-asserts while already hidden are handled by
    /// [`Self::reassert`]).
    pub fn hide(&mut self) -> bool {
        if self.depth > 0 {
            return false;
        }
        self.depth = 1;
        true
    }

    /// Records a re-assert tick while remote (callers must only
    /// re-assert in the remote state). `cursor_showing` is the
    /// observed OS state (`GetCursorInfo`): if the cursor is
    /// showing while remote, another app re-showed it (or our hide
    /// was released by a desync path) and the caller must call
    /// `ShowCursor(FALSE)` to (re-)apply/deepen the hide. Returns
    /// whether to call it.
    pub fn reassert(&mut self, cursor_showing: bool) -> bool {
        if !cursor_showing || self.depth >= MAX_CURSOR_HIDE_DEPTH {
            return false;
        }
        self.depth += 1;
        true
    }

    /// Records leaving the remote state. Returns how many
    /// `ShowCursor(TRUE)` calls the caller must make to exactly
    /// undo our hides (0 if we held none).
    pub fn show_all(&mut self) -> u32 {
        let depth = self.depth;
        self.depth = 0;
        depth
    }
}

/// Whether a running failure/drop counter should emit a log line at this
/// count: the first occurrence, then every 100th. Keeps diagnostics visible
/// without flooding the log from a hot path.
#[must_use]
pub const fn is_log_worthy_count(count: u64) -> bool {
    count == 1 || (count > 0 && count.is_multiple_of(100))
}

#[cfg(test)]
mod tests {
    use super::*;
    use driftpad_protocol::ProtocolVersion;

    fn datagram(seq: u32, acc_x: i64) -> MotionDatagram {
        MotionDatagram {
            version: ProtocolVersion::current(),
            seq,
            acc_x,
            acc_y: 0,
            acc_scroll_x: 0,
            acc_scroll_y: 0,
        }
    }

    #[test]
    fn gain_default_and_clamp() {
        assert_eq!(PointerGain::default().percent(), 175);
        assert_eq!(PointerGain::from_percent(0).percent(), 25);
        assert_eq!(PointerGain::from_percent(10_000).percent(), 400);
        assert_eq!(PointerGain::from_percent(100).apply(10, -10), (10, -10));
    }

    #[test]
    fn gain_preserves_slow_precise_movement() {
        // 1 count at a time at 1.75x: 4 counts must yield exactly 7 px,
        // not 4 px (truncation) and not 8 px (rounding).
        let mut gain = PointerGain::from_percent(175);
        let mut total = 0;
        for _ in 0..4 {
            total += gain.apply(1, 0).0;
        }
        assert_eq!(total, 7);
        // Negative direction is symmetric and back-and-forth nets to zero.
        let mut gain = PointerGain::from_percent(175);
        let mut total = 0;
        for _ in 0..4 {
            total += gain.apply(-1, 0).0;
        }
        assert_eq!(total, -7);
        let mut gain = PointerGain::from_percent(150);
        assert_eq!(gain.apply(1, 0), (1, 0));
        assert_eq!(gain.apply(-1, 0), (-1, 0));
        assert_eq!(gain.apply(1, 0), (1, 0));
    }

    #[test]
    fn gain_remainder_reset_and_live_change() {
        let mut gain = PointerGain::from_percent(175);
        assert_eq!(gain.apply(1, 0), (1, 0)); // 0.75 px remainder held
        gain.reset_remainder();
        assert_eq!(gain.apply(1, 0), (1, 0)); // not 2: remainder was dropped
        gain.set_percent(200);
        assert_eq!(gain.percent(), 200);
        assert_eq!(gain.apply(3, 0), (6, 0));
    }

    #[test]
    fn coalescer_immediate_when_idle_then_rate_caps_latest_only() {
        let mut c = MotionCoalescer::new(4);
        // Idle: first datagram goes out with zero added latency.
        assert_eq!(c.offer(1000, datagram(1, 10)), Some(datagram(1, 10)));
        // Inside the window: stored, then replaced by newer cumulative data.
        assert_eq!(c.offer(1001, datagram(2, 20)), None);
        assert_eq!(c.offer(1002, datagram(3, 30)), None);
        assert_eq!(c.coalesced_count(), 1);
        assert_eq!(c.next_flush_ms(), Some(1004));
        assert_eq!(c.flush_due(1003), None);
        // Flush emits only the latest; cumulative acc_x=30 loses no distance.
        assert_eq!(c.flush_due(1004), Some(datagram(3, 30)));
        assert_eq!(c.sent_count(), 2);
        assert!(!c.has_pending());
        // After another idle gap the next offer is immediate again.
        assert_eq!(c.offer(2000, datagram(4, 40)), Some(datagram(4, 40)));
    }

    #[test]
    fn coalescer_default_interval_is_2ms() {
        assert_eq!(DEFAULT_MOTION_MIN_INTERVAL_MS, 2);
        let mut c = MotionCoalescer::default();
        assert!(c.offer(1000, datagram(1, 10)).is_some());
        assert_eq!(c.offer(1001, datagram(2, 20)), None);
        assert_eq!(c.next_flush_ms(), Some(1002));
        assert_eq!(c.flush_due(1002), Some(datagram(2, 20)));
    }

    #[test]
    fn coalescer_offer_after_window_supersedes_pending() {
        let mut c = MotionCoalescer::new(4);
        assert!(c.offer(0, datagram(1, 1)).is_some());
        assert_eq!(c.offer(1, datagram(2, 2)), None);
        // No flush timer ran, but a newer offer after the window wins.
        assert_eq!(c.offer(10, datagram(3, 3)), Some(datagram(3, 3)));
        assert_eq!(c.coalesced_count(), 1);
        assert!(!c.has_pending());
    }

    #[test]
    fn coalescer_clear_pending_drops_stale_and_resets_idle() {
        let mut c = MotionCoalescer::new(4);
        assert!(c.offer(0, datagram(1, 1)).is_some());
        assert_eq!(c.offer(1, datagram(2, 2)), None);
        c.clear_pending();
        assert_eq!(c.flush_due(100), None);
        // First offer after reconnect is immediate despite the old window.
        assert!(c.offer(2, datagram(3, 3)).is_some());
    }

    #[test]
    fn coalescer_flush_now_bypasses_cap_for_click_and_restarts_window() {
        let mut c = MotionCoalescer::default();
        assert!(c.offer(1000, datagram(1, 10)).is_some());
        // Inside the 2 ms window: pending, not yet due.
        assert_eq!(c.offer(1001, datagram(2, 20)), None);
        assert_eq!(c.flush_due(1001), None);
        // A click must not overtake this motion: flush it now.
        assert_eq!(c.flush_now(1001), Some(datagram(2, 20)));
        assert_eq!(c.flush_now(1001), None, "nothing left pending");
        assert_eq!(c.sent_count(), 2);
        // The cap window restarts at the flush, so the next offer
        // inside 2 ms is coalesced again (no burst loophole).
        assert_eq!(c.offer(1002, datagram(3, 30)), None);
        assert_eq!(c.next_flush_ms(), Some(1003));
        assert_eq!(c.flush_due(1003), Some(datagram(3, 30)));
    }

    #[test]
    fn arbiter_mouse_raw_wins_regardless_of_order() {
        // Hook first, then raw, for the same physical move: hook is held
        // during probing, raw latches and emits once. No double count.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 5, 0), None);
        assert_eq!(a.on_raw(1, 3, 0), Some((3, 0)));
        assert_eq!(a.mode(), MotionSource::RawInput);
        // Subsequent hook copies are always ignored.
        assert_eq!(a.on_hook(2, 5, 0), None);
        assert_eq!(a.on_raw(3, 3, 0), Some((3, 0)));

        // Raw first: same outcome.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_raw(0, 3, 0), Some((3, 0)));
        assert_eq!(a.on_hook(0, 5, 0), None);
    }

    #[test]
    fn arbiter_touchpad_hook_only_after_probe_preserves_distance() {
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 2, 1), None);
        assert_eq!(a.on_hook(100, 2, 1), None);
        // Probe window elapsed with no raw: accumulated sum emitted once.
        assert_eq!(a.on_hook(250, 2, 1), Some((6, 3)));
        assert_eq!(a.mode(), MotionSource::HookOnly);
        // From then on hook deltas flow with zero added latency.
        assert_eq!(a.on_hook(260, 4, 0), Some((4, 0)));
    }

    #[test]
    fn arbiter_device_switches_do_not_double_count() {
        // Touchpad -> mouse: first raw delta dropped (hook emitted it),
        // then raw is the source.
        let mut a = MotionSourceArbiter::new();
        assert_eq!(a.on_hook(0, 1, 0), None);
        assert_eq!(a.on_hook(300, 1, 0), Some((2, 0)));
        assert_eq!(a.on_hook(400, 5, 0), Some((5, 0)));
        assert_eq!(a.on_raw(400, 3, 0), None);
        assert_eq!(a.mode(), MotionSource::RawInput);
        assert_eq!(a.on_raw(410, 3, 0), Some((3, 0)));
        assert_eq!(a.on_hook(410, 5, 0), None);

        // Mouse -> touchpad after long raw idle: re-probe, then hook flows.
        assert_eq!(a.on_hook(410 + MOTION_RAW_IDLE_REPROBE_MS + 1, 2, 0), None);
        assert_eq!(a.mode(), MotionSource::Probing);
        let t = 410 + MOTION_RAW_IDLE_REPROBE_MS + 1 + MOTION_PROBE_MS;
        assert_eq!(a.on_hook(t, 2, 0), Some((4, 0)));
        assert_eq!(a.mode(), MotionSource::HookOnly);
    }

    #[test]
    fn enter_tracker_retry_ack_and_restart() {
        let mut t = EnterTracker::begin(7, 1000);
        assert!(!t.due_retry(1000 + ENTER_FAST_RETRY_MS - 1));
        assert!(t.due_retry(1000 + ENTER_FAST_RETRY_MS));
        t.mark_retried(1250);
        assert_eq!(t.retries(), 1);
        // Wrong-seq ack does not clear the pending entry.
        assert!(!t.on_ack(6));
        assert!(t.due_retry(1500));
        assert!(t.on_ack(7));
        assert!(t.is_acked());
        assert!(!t.due_retry(100_000));

        // Reconnect resync: same seq must be acked again.
        t.restart(2000);
        assert!(!t.is_acked());
        assert_eq!(t.retries(), 0);
        assert!(t.due_retry(2000 + ENTER_FAST_RETRY_MS));
    }

    #[test]
    fn enter_tracker_drops_to_slow_retry() {
        let mut t = EnterTracker::begin(1, 0);
        let mut now = 0;
        for _ in 0..ENTER_FAST_RETRIES {
            now += ENTER_FAST_RETRY_MS;
            assert!(t.due_retry(now));
            t.mark_retried(now);
        }
        assert!(!t.due_retry(now + ENTER_FAST_RETRY_MS));
        assert!(t.due_retry(now + ENTER_SLOW_RETRY_MS));
    }

    #[test]
    fn classify_enter_decisions() {
        // Inactive client accepts any seq (lost-entry / restart repair).
        assert_eq!(classify_enter(false, 0, 1), EnterDecision::EnterAndWarp);
        assert_eq!(classify_enter(false, 9, 3), EnterDecision::EnterAndWarp);
        // Duplicate of active entry: re-ack, never re-warp.
        assert_eq!(classify_enter(true, 5, 5), EnterDecision::ReAckOnly);
        // Stale retry after a newer entry: ignore.
        assert_eq!(classify_enter(true, 5, 4), EnterDecision::StaleIgnore);
        // Newer entry (crossed away and back): warp.
        assert_eq!(classify_enter(true, 5, 6), EnterDecision::EnterAndWarp);
    }

    #[test]
    fn hook_watchdog_healthy_probes_never_reinstall() {
        let mut wd = HookWatchdog::new();
        for seen in 0..10u64 {
            assert!(!wd.tick(seen));
            wd.probe_injected();
            // hook observed the probe before the next tick
        }
        assert_eq!(wd.probes_sent(), 10);
    }

    #[test]
    fn hook_watchdog_reinstalls_after_miss_limit_and_rebaselines() {
        let mut wd = HookWatchdog::new();
        // Hook dead from the start: probes are injected but never seen.
        // The first tick only establishes the baseline (nothing sent yet);
        // each later tick with no observed probe is one miss.
        assert!(!wd.tick(0));
        wd.probe_injected();
        for _ in 0..HOOK_PROBE_MISS_LIMIT - 1 {
            assert!(!wd.tick(0), "tolerates transient misses");
            wd.probe_injected();
        }
        assert!(wd.tick(0), "miss limit reached: reinstall");
        // After reinstall the baseline resets, so the new hook is judged
        // only on probes sent to it.
        wd.probe_injected();
        assert!(!wd.tick(1), "new hook saw its first probe");
    }

    #[test]
    fn hook_watchdog_recovers_without_reinstall_on_late_probe() {
        let mut wd = HookWatchdog::new();
        assert!(!wd.tick(0));
        wd.probe_injected();
        assert!(!wd.tick(0), "one miss");
        wd.probe_injected();
        // Both probes eventually observed (slow pump, not a dead hook).
        assert!(!wd.tick(2));
        wd.probe_injected();
        assert!(!wd.tick(3));
    }

    #[test]
    fn key_arbiter_emits_each_keypress_once_whichever_source_wins() {
        // Hook first (healthy hook): raw copy dropped.
        let mut a = KeySourceArbiter::new();
        assert!(a.on_hook_key(1_000, 0x04, true));
        assert!(!a.on_raw_key(1_003, 0x04, true));
        assert!(a.on_hook_key(1_080, 0x04, false));
        assert!(!a.on_raw_key(1_082, 0x04, false));

        // Raw first (hook delayed/dead for this press): hook copy dropped.
        let mut a = KeySourceArbiter::new();
        assert!(a.on_raw_key(1_000, 0x04, true));
        assert!(!a.on_hook_key(1_005, 0x04, true));
    }

    #[test]
    fn key_arbiter_raw_carries_typing_while_hook_dead() {
        // No hook events at all: every raw press/release/repeat emits,
        // including same-key repeats inside the dedup window (dedup is
        // only against the *other* source).
        let mut a = KeySourceArbiter::new();
        assert!(a.on_raw_key(0, 0x04, true));
        assert!(a.on_raw_key(33, 0x04, true), "key repeat while held");
        assert!(a.on_raw_key(66, 0x04, true));
        assert!(a.on_raw_key(100, 0x04, false));
        // Hook revived (watchdog reinstall): it takes over again and
        // the raw copies go back to being dropped.
        assert!(a.on_hook_key(500, 0x05, true));
        assert!(!a.on_raw_key(502, 0x05, true));
    }

    #[test]
    fn key_arbiter_chords_and_double_taps_survive() {
        let mut a = KeySourceArbiter::new();
        // Shift+A chord interleaved between sources.
        assert!(a.on_hook_key(1_000, 0xE1, true));
        assert!(a.on_hook_key(1_010, 0x04, true));
        assert!(!a.on_raw_key(1_012, 0xE1, true), "late raw Shift copy");
        assert!(!a.on_raw_key(1_013, 0x04, true), "late raw A copy");
        // A deliberate double-tap of the same key after the window
        // emits both times from either source.
        assert!(a.on_hook_key(1_200, 0x04, false));
        assert!(a.on_raw_key(1_300, 0x04, true));
        assert!(a.on_hook_key(1_450, 0x04, false));
    }

    #[test]
    fn park_point_is_corner_inset_not_centre_or_edge() {
        let (x, y) = park_point(0, 0, 1920, 1080);
        assert_eq!((x, y), (1920 - 1 - PARK_INSET_PX, 1080 - 1 - PARK_INSET_PX));
        // Headroom in every direction for touchpad-fallback deltas,
        // and far from screen centre.
        assert!(x < 1920 - 100 && y < 1080 - 100);
        assert!(x > 960 + 400 && y > 540 + 200);
        // Non-zero origin (primary not at virtual origin) and tiny
        // screens stay on-screen.
        assert_eq!(park_point(-1920, 0, 1920, 1080).0, -1 - PARK_INSET_PX);
        let (tx, ty) = park_point(0, 0, 200, 100);
        assert!((0..200).contains(&tx) && (0..100).contains(&ty));
    }

    #[test]
    fn park_clip_rect_contains_park_and_stays_on_screen() {
        let park = park_point(0, 0, 1920, 1080);
        let (l, t, r, b) = park_clip_rect(park, 0, 0, 1920, 1080);
        assert!(l <= park.0 && park.0 < r && t <= park.1 && park.1 < b);
        assert!(l >= 0 && t >= 0 && r <= 1920 && b <= 1080);
        // Corner region only: the confined cursor cannot wander over
        // the user's windows and get re-shown by their WM_SETCURSOR.
        assert!(l > 1920 - 400 && t > 1080 - 400);
        // Tiny screen: still a valid non-empty rect containing park.
        let park = park_point(0, 0, 200, 100);
        let (l, t, r, b) = park_clip_rect(park, 0, 0, 200, 100);
        assert!(l <= park.0 && park.0 < r && t <= park.1 && park.1 < b);
        assert!(r <= 200 && b <= 100);
    }

    #[test]
    fn cursor_hide_balance_pairs_every_hide_with_a_show() {
        let mut bal = CursorHideBalance::new();
        assert_eq!(bal.show_all(), 0, "nothing held, nothing to restore");
        assert!(bal.hide(), "first hide calls ShowCursor(FALSE)");
        assert!(!bal.hide(), "re-assert entry does not deepen blindly");
        assert!(bal.is_hidden());
        // Cursor observed showing again (foreground app re-showed it):
        // deepen, up to the cap.
        assert!(bal.reassert(true));
        assert!(bal.reassert(true));
        assert!(bal.reassert(true));
        assert_eq!(bal.depth(), MAX_CURSOR_HIDE_DEPTH);
        assert!(!bal.reassert(true), "cap stops counter runaway");
        assert!(!bal.reassert(false), "already hidden: no call");
        // Restore replays exactly the applied depth, once.
        assert_eq!(bal.show_all(), MAX_CURSOR_HIDE_DEPTH);
        assert_eq!(bal.show_all(), 0);
        assert!(!bal.is_hidden());
        // Reassert while remote with no held hide (desync released
        // it) re-applies the hide; restore then replays that one.
        assert!(bal.reassert(true));
        assert_eq!(bal.depth(), 1);
        assert_eq!(bal.show_all(), 1);
    }

    #[test]
    fn accel_curve_is_monotonic_bounded_and_anchored_at_setting() {
        assert_eq!(
            pointer_accel_factor_milli(0),
            POINTER_ACCEL_MIN_FACTOR_MILLI
        );
        assert_eq!(
            pointer_accel_factor_milli(100_000),
            POINTER_ACCEL_MAX_FACTOR_MILLI
        );
        let mut prev = 0;
        for speed in (0..=12_000).step_by(50) {
            let factor = pointer_accel_factor_milli(speed);
            assert!(factor >= prev, "curve must not dip at {speed} cps");
            assert!(
                (POINTER_ACCEL_MIN_FACTOR_MILLI..=POINTER_ACCEL_MAX_FACTOR_MILLI).contains(&factor)
            );
            prev = factor;
        }
        // Slow aim is finer than the configured gain, ordinary movement
        // is ~the setting (factor 1.0 near 700 counts/s), flicks boost.
        assert!(pointer_accel_factor_milli(100) < 800);
        assert!((900..=1_050).contains(&pointer_accel_factor_milli(700)));
        assert!(pointer_accel_factor_milli(5_000) >= 1_700);
    }

    #[test]
    fn accel_slow_precise_movement_is_finer_and_lossless() {
        // 1 count every 16 ms (~62 counts/s) at the default 175% setting:
        // total must be well under the flat 1.75x (finer aim) yet lose
        // nothing to truncation (remainder still carried).
        let mut gain = PointerGain::default();
        let mut total = 0;
        for i in 0..100u64 {
            total += gain.apply_at(i * 16, 1, 0).0;
        }
        let flat = 175; // 100 counts * 1.75
        assert!(total < flat - 40, "slow total {total} should be finer");
        assert!(total > 90, "slow total {total} should still move ~1.1x");
        assert_eq!(gain.percent(), 175, "setting itself is unchanged");
    }

    #[test]
    fn accel_fast_flick_boosts_and_pause_decays() {
        // Sustained fast batches: 20 counts every 4 ms = 5000 counts/s.
        let mut gain = PointerGain::default();
        let mut total = 0;
        for i in 0..50u64 {
            total += gain.apply_at(i * 4, 20, 0).0;
        }
        let flat = 50 * 20 * 175 / 100;
        assert!(
            total > flat * 13 / 10,
            "flick total {total} should beat flat {flat} by >30%"
        );
        assert!(gain.velocity_cps() > 3_000);
        // After a long pause the boost is gone: a small precise move
        // uses the slow end of the curve again, not the stale flick gain.
        let (dx, _) = gain.apply_at(50 * 4 + 5_000, 2, 0);
        assert!(dx <= 3, "post-pause move {dx}px should be precise");
        assert!(gain.velocity_cps() < 200);
        // Reset (screen enter/leave) also clears the velocity estimate.
        gain.reset_remainder();
        assert_eq!(gain.velocity_cps(), 0);
    }

    #[test]
    fn accel_preserves_direction_and_ignores_zero_batches() {
        let mut gain = PointerGain::default();
        // Scroll-only / empty batches must not disturb velocity or time.
        assert_eq!(gain.apply_at(1_000, 0, 0), (0, 0));
        assert_eq!(gain.velocity_cps(), 0);
        let mut total = (0, 0);
        for i in 0..20u64 {
            let (dx, dy) = gain.apply_at(i * 4, 10, 10);
            total.0 += dx;
            total.1 += dy;
        }
        assert_eq!(total.0, total.1, "diagonal must stay diagonal");
        assert!(total.0 > 200, "fast diagonal boosted: {total:?}");
    }

    #[test]
    fn accel_same_ms_batches_do_not_inflate_velocity() {
        let mut gain = PointerGain::default();
        // One ordinary batch establishes the estimate.
        gain.apply_at(1_000, 2, 0);
        let velocity = gain.velocity_cps();
        assert!(velocity > 0);
        // A burst of further batches inside the same millisecond
        // (sub-ms capture wakes sharing a whole-ms timestamp) must
        // not EMA-climb toward flick gain: no time has passed.
        for _ in 0..50 {
            gain.apply_at(1_000, 20, 0);
        }
        assert_eq!(gain.velocity_cps(), velocity);
        // Once time advances, the estimate moves again.
        gain.apply_at(1_004, 20, 0);
        assert!(gain.velocity_cps() > velocity);
    }

    #[test]
    fn drain_to_latest_keeps_newest_seq_including_wraparound() {
        let a = datagram(10, 100);
        let b = datagram(12, 300);
        let stale = datagram(11, 200);
        // Burst drained in arrival order: only the newest survives, and a
        // late out-of-order datagram cannot resurrect stale position.
        let latest = newer_motion_datagram(newer_motion_datagram(a, b), stale);
        assert_eq!(latest, b);
        // Wrapping sequence: 0 is newer than u32::MAX.
        let wrapped = newer_motion_datagram(datagram(u32::MAX, 1), datagram(0, 2));
        assert_eq!(wrapped.seq, 0);
        assert_eq!(
            newer_motion_datagram(wrapped, datagram(u32::MAX, 1)),
            wrapped
        );
    }

    #[test]
    fn smoother_burst_spreads_monotonically_and_settles_exactly() {
        let mut sm = MotionSmoother::new();
        assert_eq!(sm.on_target(0, 0, 0), (0, 0), "first target baselines");
        // A 40 px burst lands as one target; it must be spread over
        // ticks, monotonic, never past 40, and settle exactly on 40.
        let mut total = sm.on_target(40, 0, 4).0;
        assert!(total > 0 && total < 40, "first step {total} spreads burst");
        let mut prev_step = total;
        for tick in 2..40u64 {
            let step = sm.tick(tick * 4).0;
            assert!(step >= 0, "never moves away from target");
            assert!(step <= prev_step + 1, "steps decay, no re-acceleration");
            total += step;
            assert!(total <= 40, "never overshoots latest target");
            prev_step = step;
            if sm.is_settled() {
                break;
            }
        }
        assert!(sm.is_settled());
        assert_eq!(total, 40, "settles exactly on target, no distance lost");
        assert_eq!(sm.tick(10_000), (0, 0), "settled: no prediction drift");
        assert_eq!(sm.pending_px(), (0, 0));
    }

    #[test]
    fn smoother_retarget_never_overshoots_new_latest() {
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 0);
        let mut pos = sm.on_target(100, 0, 4).0;
        pos += sm.tick(8).0;
        assert!(pos < 100);
        // Hand reverses: newest target is behind current position. The
        // cursor eases back toward it and never passes it (no overshoot
        // in either direction, no extrapolated momentum).
        for tick in 3..60u64 {
            let step = if tick == 3 {
                sm.on_target(10, 0, tick * 4).0
            } else {
                sm.tick(tick * 4).0
            };
            pos += step;
            assert!(pos >= 10, "passed the new target: pos={pos}");
            if sm.is_settled() {
                break;
            }
        }
        assert!(sm.is_settled());
        assert_eq!(pos, 10);
    }

    #[test]
    fn smoother_idle_start_and_small_moves_have_no_added_latency() {
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 0);
        // First move after a long idle: applied (near-)whole at once.
        assert_eq!(sm.on_target(30, -20, 5_000), (30, -20));
        assert!(sm.is_settled());
        // Precise 1 px steps snap exactly, each time.
        assert_eq!(sm.on_target(31, -20, 5_004), (1, 0));
        assert_eq!(sm.on_target(31, -19, 5_008), (0, 1));
        assert!(sm.is_settled());
    }

    #[test]
    fn smoother_negative_and_diagonal_settle_exactly() {
        let mut sm = MotionSmoother::new();
        sm.reset_to(500, 500, 0);
        let mut pos = (500, 500);
        let step = sm.on_target(460, 470, 4);
        pos.0 += step.0;
        pos.1 += step.1;
        for tick in 2..60u64 {
            let step = sm.tick(tick * 4);
            pos.0 += step.0;
            pos.1 += step.1;
            assert!(pos.0 >= 460 && pos.1 >= 470, "overshoot: {pos:?}");
            assert!(pos.0 <= 500 && pos.1 <= 500, "moved backwards: {pos:?}");
            if sm.is_settled() {
                break;
            }
        }
        assert!(sm.is_settled());
        assert_eq!(pos, (460, 470));
    }

    #[test]
    fn smoother_lag_cap_and_flush() {
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 0);
        // Huge jump (long stall / flick): first step lands within the
        // lag cap of the target instead of gliding from far behind.
        let step = sm.on_target(1_000, 0, 4).0;
        assert!(
            i64::from(1_000 - step) <= MOTION_SMOOTHING_MAX_LAG_PX + 1,
            "lag after step: {}",
            1_000 - step
        );
        assert!(step < 1_000, "still interpolates, does not teleport");
        // Flush (pre-click) snaps exactly to the target, then settles.
        let rest = sm.flush().0;
        assert_eq!(step + rest, 1_000);
        assert!(sm.is_settled());
        assert_eq!(sm.flush(), (0, 0));
        // A huge target after a long gap (network stall burst) is still
        // spread and lag-capped, not snapped whole like an idle start.
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 0);
        let step = sm.on_target(200, 0, 1_000).0;
        assert!(step < 200, "stall burst must spread, got {step}");
        assert!(i64::from(200 - step) <= MOTION_SMOOTHING_MAX_LAG_PX + 1);
        // Reset forgets the target: next on_target re-baselines silently.
        sm.reset();
        assert!(!sm.has_target());
        assert_eq!(sm.on_target(5_000, 5_000, 100), (0, 0));
        assert!(sm.is_settled());
    }

    #[test]
    fn smoother_same_ms_retarget_defers_to_tick() {
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 100);
        // No elapsed time: no invented step, but the newest target is
        // kept and the next tick moves toward it.
        assert_eq!(sm.on_target(40, 0, 100), (0, 0));
        assert!(!sm.is_settled());
        let step = sm.tick(104).0;
        assert!(step > 0 && step < 40);
    }

    #[test]
    fn smoother_negative_reversal_never_passes_latest_target() {
        // Regression: floor-division emission put the cursor at -10
        // while the applied position was only -9.5, so reversing to
        // a -9 target left the cursor 1 px past it. Emission now
        // truncates toward the last emitted pixel.
        let mut sm = MotionSmoother::new();
        sm.reset_to(0, 0, 0);
        // First step toward -24 lands at applied ~= -9.5 px: the
        // emitted cursor must be -9 (near side), not -10.
        let mut pos = sm.on_target(-24, 0, 4).0;
        assert_eq!(pos, -9, "emitted past the applied position");
        // Hand reverses to -9: cursor must never sit beyond it, and
        // must settle exactly on it.
        let mut now = 8;
        pos += sm.on_target(-9, 0, now).0;
        assert!(pos >= -9, "passed reversed target: pos={pos}");
        while !sm.is_settled() {
            now += 4;
            pos += sm.tick(now).0;
            assert!(pos >= -9, "passed reversed target: pos={pos}");
            assert!(now < 2_000, "must settle in finite ticks");
        }
        assert_eq!(pos, -9);
    }

    #[test]
    fn log_worthy_counts_are_sparse() {
        assert!(!is_log_worthy_count(0));
        assert!(is_log_worthy_count(1));
        assert!(!is_log_worthy_count(2));
        assert!(!is_log_worthy_count(99));
        assert!(is_log_worthy_count(100));
        assert!(is_log_worthy_count(200));
    }
}
