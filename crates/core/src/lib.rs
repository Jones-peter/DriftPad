//! Shared types: roles, switch state, held-input tracking, DPI conversion.
//!
//! The live switching engine is in the desktop session bridge; a second
//! pure engine here was removed because production never used it.

use std::sync::atomic::{AtomicU64, Ordering};

use driftpad_protocol::HidUsage;

/// USB HID usage for Escape.
pub const HID_ESCAPE: HidUsage = HidUsage(0x29);
/// USB HID usage for Left Control.
pub const HID_LEFT_CTRL: HidUsage = HidUsage(0xE0);
/// USB HID usage for Left Shift.
pub const HID_LEFT_SHIFT: HidUsage = HidUsage(0xE1);
/// USB HID usage for Left Alt.
pub const HID_LEFT_ALT: HidUsage = HidUsage(0xE2);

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
/// (no allocation, no locking). The desktop session bridge is the intended
/// producer; until it increments these, status surfaces report zeroes —
/// see ARCHITECTURE.md. Counters never decrease and wrap only after
/// 2^64 events.
#[derive(Debug, Default)]
pub struct InputCounters {
    motion_datagrams: AtomicU64,
    key_events: AtomicU64,
    button_events: AtomicU64,
    control_messages: AtomicU64,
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

    /// Returns a point-in-time copy of all counters.
    #[must_use]
    pub fn snapshot(&self) -> InputCountersSnapshot {
        InputCountersSnapshot {
            motion_datagrams: self.motion_datagrams.load(Ordering::Relaxed),
            key_events: self.key_events.load(Ordering::Relaxed),
            button_events: self.button_events.load(Ordering::Relaxed),
            control_messages: self.control_messages.load(Ordering::Relaxed),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DeviceRole, HID_ESCAPE, HID_LEFT_ALT, HID_LEFT_CTRL, HID_LEFT_SHIFT, HeldInputSet,
        InputCounters, SwitchState, phys_to_dip,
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
}
