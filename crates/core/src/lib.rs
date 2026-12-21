//! Pure, OS-independent layout geometry, switching state machine, and fail-safe input tracking.

pub mod layout;
pub mod session;

use driftpad_protocol::HidUsage;

pub use layout::{
    CursorStep, DEFAULT_CORNER_DEAD_ZONE_DIP, DEFAULT_SEAM_SNAP_TOLERANCE_DIP, DipRect,
    EdgeCrossing, LayoutError, PlacedMonitor, VirtualDesk, phys_to_dip,
};
pub use session::{
    ACTION_BATCH_CAPACITY, ActionBatch, DEFAULT_HEARTBEAT_INTERVAL_MS, DEFAULT_SILENCE_TIMEOUT_MS,
    EngineAction, HID_ESCAPE, HID_LEFT_ALT, HID_LEFT_CTRL, HID_LEFT_SHIFT, HID_RIGHT_ALT,
    HID_RIGHT_CTRL, HID_RIGHT_SHIFT, PanicHotkey, PeerSessionEngine,
};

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

#[cfg(test)]
mod tests {
    use super::{DeviceRole, HID_LEFT_CTRL, HID_LEFT_SHIFT, HeldInputSet, SwitchState};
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
}
