//! Pure active-remote switching state machine (server side).
//!
//! The desktop capture loop owns the OS hooks and the peer links; this
//! module owns the *decision* of whether the cursor is local or on a
//! remote peer, so the transition rules that used to be scattered inline
//! `active_remote_peer: Option<String>` mutations are unit-testable:
//!
//! - An `EdgeHit` is honoured only for the *current* entry sequence of
//!   the *current* peer. Stale hits queued from a previous entry (the
//!   client repeats them while the user pushes against an edge, and the
//!   capture loop may not drain them until after a fast re-crossing)
//!   must never bounce the new entry back to local.
//! - Hysteresis at the seam: a hit on the mating edge the cursor just
//!   entered through is ignored for [`RETURN_EDGE_GRACE_MS`] after
//!   entry, and re-crossing the same local edge is ignored for
//!   [`LOCAL_RECROSS_GRACE_MS`] after returning. Momentum from a fast
//!   flick, the local cursor park, and queued duplicate hits therefore
//!   cannot flip-flop the state; a deliberate push keeps generating
//!   hits and is honoured as soon as the grace expires.
//! - The silence fail-safe measures from the later of the last
//!   heartbeat and the entry instant, so a heartbeat that was already
//!   stale *before* crossing cannot instantly dump the user back to
//!   local (parked cursor visible at screen centre, keys typing
//!   locally) a millisecond after a successful crossing.
//! - Key routing shares this gate: remote means forward (and the OS
//!   hook suppresses locally), local means type locally. There is no
//!   third state where keys go to the wrong machine.

use driftpad_protocol::{MonitorId, ScreenEdge};

use crate::{KeyRoute, route_key};

/// How long a return hit on the entry mating edge is ignored after
/// entering a remote screen. Long enough to absorb fast-flick momentum
/// and queued stale hits; short enough that a deliberate immediate
/// return (which keeps generating hits while pushing) feels like brief
/// seam resistance, not a wall.
pub const RETURN_EDGE_GRACE_MS: u64 = 300;
/// How long re-crossing the same local edge is ignored after returning
/// to local, for the same anti-flip-flop reason.
pub const LOCAL_RECROSS_GRACE_MS: u64 = 250;

/// One active remote entry: which peer, which entry sequence, when it
/// was entered, and through which of the peer's edges the cursor came
/// (the edge a return crossing must push back through).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemoteEntry {
    /// Peer id hex of the active remote.
    pub peer_id: String,
    /// Monotonic entry sequence sent in `EnterScreen`.
    pub entry_seq: u64,
    /// Capture-loop monotonic/wall milliseconds at entry.
    pub entered_at_ms: u64,
    /// Edge of the remote monitor the cursor entered through; a hit on
    /// this edge is a return crossing and gets grace hysteresis.
    pub entry_edge: ScreenEdge,
}

/// Verdict for one client `EdgeHit` against the current state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EdgeHitDecision {
    /// Honour the hit: resolve the graph crossing from this peer/edge.
    Accept,
    /// No remote is active (duplicate hit after already returning).
    IgnoreNotActive,
    /// Hit belongs to another peer or an older entry sequence: it was
    /// queued before a transition and must not affect the new entry.
    IgnoreStale,
    /// Return-edge hit inside the post-entry grace window (momentum /
    /// park artefact). The client repeats hits while pushing, so a
    /// deliberate return is accepted once the window expires.
    IgnoreGrace,
}

/// Server-side local/remote switching gate. See the module docs.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwitchGate {
    remote: Option<RemoteEntry>,
    local_since_ms: u64,
    local_return_edge: Option<ScreenEdge>,
    last_local_pos: Option<(MonitorId, i32, i32)>,
}

impl SwitchGate {
    /// Creates a gate in the local state.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            remote: None,
            local_since_ms: 0,
            local_return_edge: None,
            last_local_pos: None,
        }
    }

    /// Whether the cursor is currently on a remote peer.
    #[must_use]
    pub const fn is_remote(&self) -> bool {
        self.remote.is_some()
    }

    /// Peer id hex of the active remote, if any.
    #[must_use]
    pub fn active_peer(&self) -> Option<&str> {
        self.remote.as_ref().map(|entry| entry.peer_id.as_str())
    }

    /// Entry sequence of the active remote (`0` when local).
    #[must_use]
    pub fn entry_seq(&self) -> u64 {
        self.remote.as_ref().map_or(0, |entry| entry.entry_seq)
    }

    /// Local cursor position saved at crossing time, so a fail-safe
    /// return (silence watchdog, dead link, panic) can warp the cursor
    /// back to where the user left it instead of leaving it parked at
    /// screen centre.
    #[must_use]
    pub const fn last_local_pos(&self) -> Option<(MonitorId, i32, i32)> {
        self.last_local_pos
    }

    /// Records a crossing into `peer_id`. `crossing_edge` is the edge
    /// pushed through on the *source* screen; the cursor enters the
    /// peer through the opposite (mating) edge. `last_local_pos` is
    /// the local cursor position to restore on a fail-safe return
    /// (`None` for peer-to-peer crossings, keeping the saved local
    /// position from the original local crossing).
    pub fn enter_remote(
        &mut self,
        peer_id: String,
        entry_seq: u64,
        crossing_edge: ScreenEdge,
        now_ms: u64,
        last_local_pos: Option<(MonitorId, i32, i32)>,
    ) {
        if last_local_pos.is_some() {
            self.last_local_pos = last_local_pos;
        }
        self.remote = Some(RemoteEntry {
            peer_id,
            entry_seq,
            entered_at_ms: now_ms,
            entry_edge: crossing_edge.opposite(),
        });
    }

    /// Returns control to local. `return_edge` is the local edge the
    /// cursor re-enters through when this was an edge return (`None`
    /// for fail-safe returns, which do not arm recross hysteresis
    /// against a specific edge). Returns the entry that was left.
    pub fn leave_to_local(
        &mut self,
        now_ms: u64,
        return_edge: Option<ScreenEdge>,
    ) -> Option<RemoteEntry> {
        let left = self.remote.take();
        if left.is_some() {
            self.local_since_ms = now_ms;
            self.local_return_edge = return_edge;
        }
        left
    }

    /// Decides whether a client `EdgeHit` may move the cursor.
    #[must_use]
    pub fn accept_edge_hit(
        &self,
        from_peer_id: &str,
        entry_seq: u64,
        edge: ScreenEdge,
        now_ms: u64,
    ) -> EdgeHitDecision {
        let Some(entry) = &self.remote else {
            return EdgeHitDecision::IgnoreNotActive;
        };
        if entry.peer_id != from_peer_id || entry.entry_seq != entry_seq {
            return EdgeHitDecision::IgnoreStale;
        }
        if edge == entry.entry_edge
            && now_ms.saturating_sub(entry.entered_at_ms) < RETURN_EDGE_GRACE_MS
        {
            return EdgeHitDecision::IgnoreGrace;
        }
        EdgeHitDecision::Accept
    }

    /// Whether pushing through local `edge` may cross to a peer now.
    /// Always true while remote (the local check does not run then)
    /// and for any edge other than the one just returned through
    /// inside the recross grace window.
    #[must_use]
    pub fn accept_local_crossing(&self, edge: ScreenEdge, now_ms: u64) -> bool {
        if self.remote.is_some() {
            return true;
        }
        !(self.local_return_edge == Some(edge)
            && now_ms.saturating_sub(self.local_since_ms) < LOCAL_RECROSS_GRACE_MS)
    }

    /// Whether the silence fail-safe should return control locally:
    /// no heartbeat for `timeout_ms`, measured from the later of the
    /// last heartbeat and the entry instant (see module docs).
    #[must_use]
    pub fn silence_expired(&self, now_ms: u64, last_heartbeat_ms: u64, timeout_ms: u64) -> bool {
        let Some(entry) = &self.remote else {
            return false;
        };
        let baseline = last_heartbeat_ms.max(entry.entered_at_ms);
        now_ms.saturating_sub(baseline) > timeout_ms
    }

    /// Route for one captured key under the current state. Remote
    /// keys forward and are suppressed locally by the hook; local
    /// keys type locally; a remote key on a dead link is a counted
    /// drop, never a silent local type.
    #[must_use]
    pub const fn key_route(&self, peer_link_up: bool) -> KeyRoute {
        route_key(self.remote.is_some(), peer_link_up)
    }

    /// Capture-loop milliseconds at which the current remote entry
    /// began (`None` when local).
    #[must_use]
    pub fn entered_at_ms(&self) -> Option<u64> {
        self.remote.as_ref().map(|entry| entry.entered_at_ms)
    }

    /// Decides what to do with one captured input event (key, button,
    /// wheel) given the suppression stamp it carried at capture time.
    /// See [`StampDecision`].
    #[must_use]
    pub fn stamp_decision(&self, suppressed: bool, now_ms: u64) -> StampDecision {
        let Some(entry) = &self.remote else {
            return StampDecision::Local;
        };
        if suppressed {
            return StampDecision::Forward;
        }
        if now_ms.saturating_sub(entry.entered_at_ms) < UNSUPPRESSED_RACE_GRACE_MS {
            StampDecision::DropCrossingRace
        } else {
            StampDecision::ForwardUnsuppressed
        }
    }
}

/// How long after entering a remote screen an *unsuppressed* captured
/// event is still assumed to be the crossing race (pressed just
/// before crossing, typed locally, drained after) rather than proof
/// that local suppression is broken. The capture loop drains at
/// least every 25 ms, so 300 ms is generous for the race and short
/// enough that a genuinely broken suppression (dead hook, desynced
/// suppression flag) starts forwarding — and gets repaired — within
/// the first few keystrokes instead of silently eating typing until
/// the user returns local and crosses again.
pub const UNSUPPRESSED_RACE_GRACE_MS: u64 = 300;

/// Verdict for one captured input event under the gate, combining
/// the gate state with the event's capture-time suppression stamp.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StampDecision {
    /// Cursor is local: the event already applied on this machine;
    /// never forward it.
    Local,
    /// Cursor is remote and the event was suppressed locally:
    /// forward it; it can only take effect on the remote.
    Forward,
    /// Cursor is remote but the event was *not* suppressed, inside
    /// the post-entry race grace: it almost certainly typed locally
    /// just before crossing, so forwarding would double-type. Drop
    /// it (counted), but still re-assert suppression in case this
    /// was the first sign of a broken hook.
    DropCrossingRace,
    /// Cursor is remote, the event was not suppressed, and the race
    /// grace has passed: local suppression is broken/desynced (the
    /// event typed into whatever local app is focused — invisible
    /// when no text field is focused, which reads as "typing does
    /// nothing on the remote"). Forward it so typing works on the
    /// remote regardless of local focus, and re-assert suppression
    /// + probe the hook so subsequent events are suppressed again.
    ForwardUnsuppressed,
}

/// Reconciles OS suppression with the gate: returns the suppression
/// state the capture backend must be driven to, or `None` if it
/// already matches. The gate is the single source of truth — remote
/// always means suppressed, local always means not — so any desync
/// (session-lock handler flipping the OS flag directly, a lost
/// toggle, a backend restart) is repaired on the next capture-loop
/// iteration instead of persisting until the next crossing.
#[must_use]
pub const fn suppression_reconcile(is_remote: bool, is_suppressed: bool) -> Option<bool> {
    if is_remote == is_suppressed {
        None
    } else {
        Some(is_remote)
    }
}

#[cfg(test)]
mod tests {
    use super::{
        EdgeHitDecision, LOCAL_RECROSS_GRACE_MS, RETURN_EDGE_GRACE_MS, StampDecision, SwitchGate,
        UNSUPPRESSED_RACE_GRACE_MS, suppression_reconcile,
    };
    use crate::KeyRoute;
    use driftpad_protocol::{MonitorId, ScreenEdge};

    fn entered_gate() -> SwitchGate {
        let mut gate = SwitchGate::new();
        // Cross local right edge into peer "b" entry 1 at t=10_000.
        gate.enter_remote(
            "b".to_owned(),
            1,
            ScreenEdge::Right,
            10_000,
            Some((MonitorId(1), 1919, 500)),
        );
        gate
    }

    #[test]
    fn keys_forward_while_remote_and_type_locally_after_return() {
        let mut gate = SwitchGate::new();
        assert_eq!(gate.key_route(true), KeyRoute::Local);
        gate.enter_remote("b".to_owned(), 1, ScreenEdge::Right, 0, None);
        assert_eq!(gate.key_route(true), KeyRoute::Forward);
        assert_eq!(gate.key_route(false), KeyRoute::DropLinkDown);
        gate.leave_to_local(1_000, Some(ScreenEdge::Right));
        assert_eq!(gate.key_route(true), KeyRoute::Local);
    }

    #[test]
    fn stale_edge_hits_never_bounce_a_new_entry() {
        let mut gate = entered_gate();
        // Return deliberately after grace, then re-cross fast (entry 2).
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Left, 10_000 + RETURN_EDGE_GRACE_MS),
            EdgeHitDecision::Accept
        );
        gate.leave_to_local(10_400, Some(ScreenEdge::Right));
        gate.enter_remote("b".to_owned(), 2, ScreenEdge::Right, 10_500, None);
        // Queued duplicate hits from entry 1 arrive now: stale, ignored
        // even though the peer matches and grace has long passed.
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Left, 20_000),
            EdgeHitDecision::IgnoreStale
        );
        // Hits from another peer are stale too.
        assert_eq!(
            gate.accept_edge_hit("c", 2, ScreenEdge::Left, 20_000),
            EdgeHitDecision::IgnoreStale
        );
        assert!(gate.is_remote(), "new entry survives stale hits");
    }

    #[test]
    fn return_edge_grace_absorbs_fast_flick_momentum() {
        let gate = entered_gate();
        // Entered through the peer's left edge: an immediate left hit
        // (park artefact / momentum) is ignored during grace...
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Left, 10_050),
            EdgeHitDecision::IgnoreGrace
        );
        // ...but a far-edge hit (flick across to the next screen) is
        // honoured immediately, and the return edge opens after grace.
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Right, 10_050),
            EdgeHitDecision::Accept
        );
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Left, 10_000 + RETURN_EDGE_GRACE_MS),
            EdgeHitDecision::Accept
        );
    }

    #[test]
    fn duplicate_hits_after_return_are_ignored() {
        let mut gate = entered_gate();
        gate.leave_to_local(11_000, Some(ScreenEdge::Right));
        assert_eq!(
            gate.accept_edge_hit("b", 1, ScreenEdge::Left, 11_010),
            EdgeHitDecision::IgnoreNotActive
        );
    }

    #[test]
    fn local_recross_grace_prevents_seam_flip_flop() {
        let mut gate = entered_gate();
        gate.leave_to_local(11_000, Some(ScreenEdge::Right));
        // Immediately pushing back through the same (right) edge is
        // seam resistance; other edges and later pushes cross freely.
        assert!(!gate.accept_local_crossing(ScreenEdge::Right, 11_050));
        assert!(gate.accept_local_crossing(ScreenEdge::Left, 11_050));
        assert!(gate.accept_local_crossing(ScreenEdge::Right, 11_000 + LOCAL_RECROSS_GRACE_MS));
    }

    #[test]
    fn silence_measures_from_entry_when_heartbeat_was_already_stale() {
        let gate = entered_gate();
        // Heartbeat last seen long before crossing: must not flip
        // local instantly after entry.
        assert!(!gate.silence_expired(10_100, 0, 3_500));
        assert!(!gate.silence_expired(13_500, 0, 3_500));
        // Still silent a full timeout after entry: fail-safe fires.
        assert!(gate.silence_expired(13_501, 0, 3_500));
        // Fresh heartbeats keep the session alive indefinitely.
        assert!(!gate.silence_expired(100_000, 99_000, 3_500));
        assert!(gate.silence_expired(100_000, 96_000, 3_500));
    }

    #[test]
    fn fail_safe_return_keeps_saved_local_position() {
        let mut gate = entered_gate();
        assert_eq!(gate.last_local_pos(), Some((MonitorId(1), 1919, 500)));
        let left = gate.leave_to_local(12_000, None);
        assert_eq!(left.map(|entry| entry.peer_id), Some("b".to_owned()));
        assert_eq!(
            gate.last_local_pos(),
            Some((MonitorId(1), 1919, 500)),
            "warp target survives for the fail-safe return"
        );
        // Peer-to-peer entry does not overwrite the saved local spot.
        gate.enter_remote(
            "b".to_owned(),
            2,
            ScreenEdge::Right,
            12_100,
            Some((MonitorId(1), 10, 10)),
        );
        gate.enter_remote("c".to_owned(), 3, ScreenEdge::Right, 12_200, None);
        assert_eq!(gate.last_local_pos(), Some((MonitorId(1), 10, 10)));
        assert_eq!(gate.active_peer(), Some("c"));
        assert_eq!(gate.entry_seq(), 3);
    }

    #[test]
    fn stamp_decision_forwards_suppressed_and_local_never_forwards() {
        let gate = SwitchGate::new();
        assert_eq!(gate.stamp_decision(true, 0), StampDecision::Local);
        assert_eq!(gate.stamp_decision(false, 0), StampDecision::Local);
        assert_eq!(gate.entered_at_ms(), None);
        let gate = entered_gate();
        assert_eq!(gate.entered_at_ms(), Some(10_000));
        assert_eq!(gate.stamp_decision(true, 10_000), StampDecision::Forward);
        assert_eq!(gate.stamp_decision(true, 999_000), StampDecision::Forward);
    }

    #[test]
    fn unsuppressed_while_remote_drops_only_inside_race_grace() {
        let gate = entered_gate();
        // Pressed just before crossing, drained just after: typed
        // locally already, forwarding would double-type.
        assert_eq!(
            gate.stamp_decision(false, 10_000),
            StampDecision::DropCrossingRace
        );
        assert_eq!(
            gate.stamp_decision(false, 10_000 + UNSUPPRESSED_RACE_GRACE_MS - 1),
            StampDecision::DropCrossingRace
        );
        // Sustained unsuppressed typing while remote is broken
        // suppression, not a race: forward so the remote keyboard
        // works regardless of which local app/text field is focused.
        assert_eq!(
            gate.stamp_decision(false, 10_000 + UNSUPPRESSED_RACE_GRACE_MS),
            StampDecision::ForwardUnsuppressed
        );
        assert_eq!(
            gate.stamp_decision(false, 60_000),
            StampDecision::ForwardUnsuppressed
        );
    }

    #[test]
    fn suppression_reconcile_repairs_any_gate_desync() {
        assert_eq!(suppression_reconcile(true, true), None);
        assert_eq!(suppression_reconcile(false, false), None);
        // Remote but OS suppression off (lock handler flipped it,
        // toggle lost): drive it back on immediately.
        assert_eq!(suppression_reconcile(true, false), Some(true));
        // Local but still suppressed (would eat local typing): off.
        assert_eq!(suppression_reconcile(false, true), Some(false));
    }
}
