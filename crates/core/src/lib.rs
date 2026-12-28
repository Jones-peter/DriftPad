//! Shared types: roles, switch state, held-input tracking, DPI conversion.
//!
//! The live switching engine is in the desktop session bridge; a second
//! pure engine here was removed because production never used it.

pub mod layout;
pub mod switching;

use std::sync::atomic::{AtomicU64, Ordering};

use driftpad_protocol::HidUsage;

pub use layout::{
    CrossingCandidate, CrossingResolution, DeskRect, ENTRY_INSET_PX, MAX_SEAM_GAP_DIP,
    resolve_crossing,
};
pub use switching::{
    EdgeHitDecision, LOCAL_RECROSS_GRACE_MS, RETURN_EDGE_GRACE_MS, RemoteEntry, StampDecision,
    SwitchGate, UNSUPPRESSED_RACE_GRACE_MS, suppression_reconcile,
};

/// USB HID usage for Escape.
pub const HID_ESCAPE: HidUsage = HidUsage(0x29);
/// USB HID usage for Left Control.
pub const HID_LEFT_CTRL: HidUsage = HidUsage(0xE0);
/// USB HID usage for Left Shift.
pub const HID_LEFT_SHIFT: HidUsage = HidUsage(0xE1);
/// USB HID usage for Left Alt.
pub const HID_LEFT_ALT: HidUsage = HidUsage(0xE2);

/// Where a captured key event goes, decided by the capture loop's routing
/// state. Mouse motion and keys share the `active_remote` gate; this makes
/// the key-specific decision (and its drop reasons) explicit and testable
/// instead of an inline `if let` that silently discards keys.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyRoute {
    /// Forward to the active remote peer over the ordered control stream.
    Forward,
    /// Cursor is local: the key belongs to this machine (normal typing).
    Local,
    /// Cursor is remote but the peer link is missing/closed: the key is
    /// lost and must be counted/logged, never silently swallowed.
    DropLinkDown,
}

/// Decides the route for one captured key event.
#[must_use]
pub const fn route_key(active_remote: bool, peer_link_up: bool) -> KeyRoute {
    if !active_remote {
        KeyRoute::Local
    } else if peer_link_up {
        KeyRoute::Forward
    } else {
        KeyRoute::DropLinkDown
    }
}

/// Bit position of a modifier usage (`0xE0..=0xE7`) in a held-modifiers
/// mask, or `None` for non-modifier keys.
#[must_use]
pub const fn modifier_bit(usage: HidUsage) -> Option<u8> {
    if usage.0 >= 0xE0 && usage.0 <= 0xE7 {
        Some((usage.0 - 0xE0) as u8)
    } else {
        None
    }
}

/// Modifier usage for a held-modifiers mask bit (`0..=7`).
#[must_use]
pub const fn modifier_usage(bit: u8) -> Option<HidUsage> {
    if bit < 8 {
        Some(HidUsage(0xE0 + bit as u16))
    } else {
        None
    }
}

/// Modifier watchdog reconciliation: given the mask currently
/// believed injected/held and the authoritative target mask
/// (physical key state on the controller, or the controller's
/// held mask on the client), returns `(press_mask, release_mask)`
/// — bits to press and bits to release so held state converges to
/// the target. This is what un-sticks a Ctrl whose key-up was
/// missed (crossing, disconnect, focus loss, lost frame): the
/// next watchdog tick releases it instead of leaving it held
/// until the session ends.
#[must_use]
pub const fn modifier_reconcile(current_mask: u8, target_mask: u8) -> (u8, u8) {
    (target_mask & !current_mask, current_mask & !target_mask)
}

/// Converts a physical pixel length to device-independent pixels at `scale_percent`.
#[must_use]
pub const fn phys_to_dip(phys_len: u32, scale_percent: u16) -> i32 {
    let scale = if scale_percent == 0 {
        100u64
    } else {
        scale_percent as u64
    };
    let dip = ((phys_len as u64)
        .saturating_mul(100)
        .saturating_add(scale / 2))
        / scale;
    if dip == 0 {
        1
    } else if dip > i32::MAX as u64 {
        i32::MAX
    } else {
        dip as i32
    }
}

/// Operating role of a Driftpad machine.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum DeviceRole {
    /// Machine with the physical mouse and keyboard.
    Server,
    /// Machine controlled remotely by a server.
    Client,
}

/// Switching state machine lifecycle for active input routing.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SwitchState {
    /// Input is routed to the local machine.
    Local,
    /// Transitioning control onto a remote peer.
    Entering,
    /// Input is actively captured and forwarded to a remote peer.
    Remote,
    /// Transitioning control back to the local machine.
    Leaving,
}

/// Zero-heap 256-bit held-key bitset and 8-button mouse mask for fail-safe release.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeldInputSet {
    keys: [u64; 4],
    buttons: u8,
}

impl HeldInputSet {
    /// Creates an empty held-input tracker.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            keys: [0; 4],
            buttons: 0,
        }
    }

    /// Clears all tracked held keys and buttons without invoking callbacks.
    pub fn clear(&mut self) {
        self.keys = [0; 4];
        self.buttons = 0;
    }

    /// Returns `true` if `usage` is currently marked as pressed.
    #[must_use]
    pub const fn is_key_held(&self, usage: HidUsage) -> bool {
        let Some(index) = usage.tracked_index() else {
            return false;
        };
        let word = (index >> 6) as usize;
        let bit = 1u64 << (index & 63);
        (self.keys[word] & bit) != 0
    }

    /// Returns an 8-bit USB HID modifier bitmask corresponding to usages `0xE0..=0xE7`.
    #[must_use]
    pub const fn modifier_mask(&self) -> u8 {
        ((self.keys[3] >> 32) & 0xFF) as u8
    }

    /// Records a physical HID key as pressed. Returns `true` if the key was newly pressed.
    pub fn press_key(&mut self, usage: HidUsage) -> bool {
        let Some(index) = usage.tracked_index() else {
            return false;
        };
        let word = usize::from(index >> 6);
        let bit = 1u64 << (index & 63);
        let was_held = (self.keys[word] & bit) != 0;
        self.keys[word] |= bit;
        !was_held
    }

    /// Records a physical HID key as released. Returns `true` if the key was previously held.
    pub fn release_key(&mut self, usage: HidUsage) -> bool {
        let Some(index) = usage.tracked_index() else {
            return false;
        };
        let word = usize::from(index >> 6);
        let bit = 1u64 << (index & 63);
        let was_held = (self.keys[word] & bit) != 0;
        self.keys[word] &= !bit;
        was_held
    }

    /// Records a mouse button (`0..=7`) as pressed.
    pub fn press_button(&mut self, button: u8) -> bool {
        if button >= 8 {
            return false;
        }
        let mask = 1u8 << button;
        let was_held = (self.buttons & mask) != 0;
        self.buttons |= mask;
        !was_held
    }

    /// Records a mouse button (`0..=7`) as released.
    pub fn release_button(&mut self, button: u8) -> bool {
        if button >= 8 {
            return false;
        }
        let mask = 1u8 << button;
        let was_held = (self.buttons & mask) != 0;
        self.buttons &= !mask;
        was_held
    }

    /// Returns `true` if no keys or mouse buttons are currently held.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.keys[0] == 0
            && self.keys[1] == 0
            && self.keys[2] == 0
            && self.keys[3] == 0
            && self.buttons == 0
    }

    /// Releases every held key and mouse button, invoking callbacks for each released input.
    pub fn drain_all(
        &mut self,
        mut on_key_up: impl FnMut(HidUsage),
        mut on_button_up: impl FnMut(u8),
    ) {
        for (word_idx, word) in self.keys.iter_mut().enumerate() {
            let mut bits = *word;
            *word = 0;
            while bits != 0 {
                let tz = bits.trailing_zeros();
                let usage = ((word_idx as u16) << 6) | (tz as u16);
                on_key_up(HidUsage(usage));
                bits &= bits - 1;
            }
        }
        let mut button_bits = self.buttons;
        self.buttons = 0;
        while button_bits != 0 {
            let tz = button_bits.trailing_zeros() as u8;
            on_button_up(tz);
            button_bits &= button_bits - 1;
        }
    }
}

/// Cumulative input-event counters for health/status reporting.
///
/// Cheap relaxed atomics, safe to increment from the capture hot path
/// (no allocation, no locking). The desktop session bridge increments
/// these on both sides of a session (capture/forward on the server,
/// receive/inject on the client) so a dead keyboard can be localized to
/// hook, link, or injection from the status/metrics surfaces. Counters
/// never decrease and wrap only after 2^64 events.
#[derive(Debug, Default)]
pub struct InputCounters {
    motion_datagrams: AtomicU64,
    key_events: AtomicU64,
    button_events: AtomicU64,
    control_messages: AtomicU64,
    keys_captured: AtomicU64,
    keys_forwarded: AtomicU64,
    keys_dropped_link: AtomicU64,
    keys_received: AtomicU64,
    keys_injected: AtomicU64,
    key_inject_failures: AtomicU64,
}

/// Point-in-time copy of [`InputCounters`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct InputCountersSnapshot {
    /// Cumulative motion datagrams sent/received.
    pub motion_datagrams: u64,
    /// Cumulative key press/release events forwarded.
    pub key_events: u64,
    /// Cumulative mouse button events forwarded.
    pub button_events: u64,
    /// Cumulative ordered control messages (Enter/Leave/heartbeat/...).
    pub control_messages: u64,
    /// Key events seen by the capture loop on this machine (server side).
    /// Zero while typing remotely means the OS keyboard hook is not
    /// delivering events — the first thing to check for a dead keyboard.
    pub keys_captured: u64,
    /// Captured keys forwarded to the active remote peer.
    pub keys_forwarded: u64,
    /// Captured keys lost because the active peer link was missing/closed.
    pub keys_dropped_link: u64,
    /// Key events received from a controlling peer (client side).
    pub keys_received: u64,
    /// Received keys successfully injected into this machine's OS.
    pub keys_injected: u64,
    /// Received keys whose OS injection failed (e.g. `SendInput` blocked
    /// by UIPI/elevated target or a locked desktop).
    pub key_inject_failures: u64,
}

impl InputCounters {
    /// Creates zeroed counters.
    #[must_use]
    pub const fn new() -> Self {
        Self {
            motion_datagrams: AtomicU64::new(0),
            key_events: AtomicU64::new(0),
            button_events: AtomicU64::new(0),
            control_messages: AtomicU64::new(0),
            keys_captured: AtomicU64::new(0),
            keys_forwarded: AtomicU64::new(0),
            keys_dropped_link: AtomicU64::new(0),
            keys_received: AtomicU64::new(0),
            keys_injected: AtomicU64::new(0),
            key_inject_failures: AtomicU64::new(0),
        }
    }

    /// Records one motion datagram.
    pub fn record_motion(&self) {
        self.motion_datagrams.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one key event.
    pub fn record_key(&self) {
        self.key_events.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one mouse button event.
    pub fn record_button(&self) {
        self.button_events.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one ordered control message.
    pub fn record_control(&self) {
        self.control_messages.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one key event captured from the local OS hook.
    pub fn record_key_captured(&self) {
        self.keys_captured.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one captured key forwarded to the active remote peer.
    pub fn record_key_forwarded(&self) {
        self.keys_forwarded.fetch_add(1, Ordering::Relaxed);
        self.key_events.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one captured key dropped because the peer link was down.
    pub fn record_key_dropped_link(&self) {
        self.keys_dropped_link.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one key event received from a controlling peer.
    pub fn record_key_received(&self) {
        self.keys_received.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one received key successfully injected into the local OS.
    pub fn record_key_injected(&self) {
        self.keys_injected.fetch_add(1, Ordering::Relaxed);
    }

    /// Records one received key whose OS injection failed.
    pub fn record_key_inject_failure(&self) {
        self.key_inject_failures.fetch_add(1, Ordering::Relaxed);
    }

    /// Returns a point-in-time copy of all counters.
    #[must_use]
    pub fn snapshot(&self) -> InputCountersSnapshot {
        InputCountersSnapshot {
            motion_datagrams: self.motion_datagrams.load(Ordering::Relaxed),
            key_events: self.key_events.load(Ordering::Relaxed),
            button_events: self.button_events.load(Ordering::Relaxed),
            control_messages: self.control_messages.load(Ordering::Relaxed),
            keys_captured: self.keys_captured.load(Ordering::Relaxed),
            keys_forwarded: self.keys_forwarded.load(Ordering::Relaxed),
            keys_dropped_link: self.keys_dropped_link.load(Ordering::Relaxed),
            keys_received: self.keys_received.load(Ordering::Relaxed),
            keys_injected: self.keys_injected.load(Ordering::Relaxed),
            key_inject_failures: self.key_inject_failures.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceRole, HID_ESCAPE, HID_LEFT_ALT, HID_LEFT_CTRL, HID_LEFT_SHIFT, HeldInputSet,
        InputCounters, KeyRoute, SwitchState, modifier_bit, modifier_reconcile, modifier_usage,
        phys_to_dip, route_key,
    };
    use driftpad_protocol::HidUsage;

    #[test]
    fn drain_all_releases_every_held_key_and_button() {
        let mut held = HeldInputSet::new();
        assert!(held.is_empty());

        assert!(held.press_key(HidUsage(0x04)));
        assert!(!held.press_key(HidUsage(0x04)));
        assert!(held.press_key(HID_LEFT_CTRL));
        assert!(held.press_key(HID_LEFT_SHIFT));
        assert_eq!(held.modifier_mask(), 0b0000_0011);
        assert!(held.press_button(0));
        assert!(held.press_button(2));
        assert!(!held.is_empty());

        let mut released_keys = Vec::new();
        let mut released_buttons = Vec::new();
        held.drain_all(|k| released_keys.push(k), |b| released_buttons.push(b));

        assert!(held.is_empty());
        assert_eq!(
            released_keys,
            vec![HidUsage(0x04), HID_LEFT_CTRL, HID_LEFT_SHIFT]
        );
        assert_eq!(released_buttons, vec![0, 2]);
    }

    #[test]
    fn default_roles_and_states_are_distinct() {
        assert_ne!(DeviceRole::Server, DeviceRole::Client);
        assert_ne!(SwitchState::Local, SwitchState::Remote);
    }
    #[test]
    fn phys_to_dip_scales_rounds_and_clamps() {
        assert_eq!(phys_to_dip(1920, 100), 1920);
        assert_eq!(phys_to_dip(1920, 200), 960);
        assert_eq!(phys_to_dip(1920, 150), 1280);
        assert_eq!(phys_to_dip(100, 0), 100, "zero scale means 100%");
        assert_eq!(phys_to_dip(0, 100), 1, "never collapses to zero width");
        assert_eq!(phys_to_dip(1, 400), 1);
        assert_eq!(phys_to_dip(u32::MAX, 1), i32::MAX, "saturates, no overflow");
    }

    #[test]
    fn held_input_rejects_untracked_usages_and_buttons() {
        let mut held = HeldInputSet::new();
        assert!(!held.press_key(HidUsage(256)));
        assert!(!held.is_key_held(HidUsage(256)));
        assert!(!held.release_key(HidUsage(256)));
        assert!(held.press_key(HidUsage(255)), "top tracked usage works");
        assert!(held.is_key_held(HidUsage(255)));
        assert!(!held.press_button(8));
        assert!(!held.release_button(8));
        assert!(held.press_button(7));
        assert!(!held.press_button(7), "repeat press is not new");
        assert!(held.release_button(7));
        assert!(!held.release_button(7), "repeat release is not held");
    }

    #[test]
    fn modifier_mask_covers_all_eight_modifiers() {
        let mut held = HeldInputSet::new();
        for usage in 0xE0..=0xE7u16 {
            assert!(held.press_key(HidUsage(usage)));
        }
        assert_eq!(held.modifier_mask(), 0xFF);
        assert!(held.release_key(HID_LEFT_ALT));
        assert_eq!(held.modifier_mask(), 0b1111_1011);
        held.clear();
        assert!(held.is_empty());
        assert_eq!(held.modifier_mask(), 0);
    }

    #[test]
    fn panic_combo_keys_are_trackable_together() {
        // Ctrl+Alt+Shift+Esc fail-safe depends on all four being held at once.
        let mut held = HeldInputSet::new();
        for key in [HID_LEFT_CTRL, HID_LEFT_ALT, HID_LEFT_SHIFT, HID_ESCAPE] {
            assert!(held.press_key(key));
        }
        assert!(held.is_key_held(HID_ESCAPE));
        assert_eq!(held.modifier_mask(), 0b0000_0111);
    }

    #[test]
    fn input_counters_accumulate_independently() {
        let counters = InputCounters::new();
        assert_eq!(counters.snapshot().motion_datagrams, 0);
        counters.record_motion();
        counters.record_motion();
        counters.record_key();
        counters.record_button();
        counters.record_control();
        counters.record_control();
        counters.record_control();
        let snap = counters.snapshot();
        assert_eq!(snap.motion_datagrams, 2);
        assert_eq!(snap.key_events, 1);
        assert_eq!(snap.button_events, 1);
        assert_eq!(snap.control_messages, 3);
    }

    #[test]
    fn keyboard_counters_track_each_stage_independently() {
        let counters = InputCounters::new();
        counters.record_key_captured();
        counters.record_key_captured();
        counters.record_key_forwarded();
        counters.record_key_dropped_link();
        counters.record_key_received();
        counters.record_key_injected();
        counters.record_key_inject_failure();
        let snap = counters.snapshot();
        assert_eq!(snap.keys_captured, 2);
        assert_eq!(snap.keys_forwarded, 1);
        assert_eq!(snap.key_events, 1, "forwarded keys count as key events");
        assert_eq!(snap.keys_dropped_link, 1);
        assert_eq!(snap.keys_received, 1);
        assert_eq!(snap.keys_injected, 1);
        assert_eq!(snap.key_inject_failures, 1);
    }

    #[test]
    fn key_routing_gate_matches_active_remote_state() {
        // Local cursor: keys belong to this machine even if a peer is up.
        assert_eq!(route_key(false, true), KeyRoute::Local);
        assert_eq!(route_key(false, false), KeyRoute::Local);
        // Remote cursor + live link: forward (same gate mouse motion uses).
        assert_eq!(route_key(true, true), KeyRoute::Forward);
        // Remote cursor + dead link: counted drop, never silent.
        assert_eq!(route_key(true, false), KeyRoute::DropLinkDown);
    }

    #[test]
    fn modifier_bits_round_trip_all_eight_modifiers() {
        for bit in 0..8u8 {
            let usage = modifier_usage(bit).unwrap();
            assert_eq!(usage.0, 0xE0 + u16::from(bit));
            assert_eq!(modifier_bit(usage), Some(bit));
        }
        assert_eq!(
            modifier_bit(HidUsage(0x04)),
            None,
            "letter is not a modifier"
        );
        assert_eq!(modifier_usage(8), None);
    }

    #[test]
    fn modifier_watchdog_releases_missed_key_up() {
        // Ctrl (bit 0) believed held, physically released: release it.
        assert_eq!(modifier_reconcile(0b0000_0001, 0), (0, 0b0000_0001));
        // Shift held physically but never forwarded: press it.
        assert_eq!(modifier_reconcile(0, 0b0000_0010), (0b0000_0010, 0));
        // Converged state is a no-op (watchdog ticks stay silent).
        assert_eq!(modifier_reconcile(0b0101_0101, 0b0101_0101), (0, 0));
        // Mixed drift converges in one tick.
        assert_eq!(
            modifier_reconcile(0b0000_0101, 0b0000_1010),
            (0b0000_1010, 0b0000_0101)
        );
    }
}
