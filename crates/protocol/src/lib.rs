//! Wire protocol version, canonical USB HID keycodes, and message types.

/// Current Driftpad wire protocol major version.
pub const PROTOCOL_VERSION: u16 = 1;

/// Wire protocol version negotiated during session handshake.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ProtocolVersion(pub u16);

impl ProtocolVersion {
    /// Returns the current wire protocol version supported by this binary.
    #[must_use]
    pub const fn current() -> Self {
        Self(PROTOCOL_VERSION)
    }

    /// Returns `true` when two peers speak the same protocol major version.
    #[must_use]
    pub const fn is_compatible_with(self, peer: Self) -> bool {
        self.0 == peer.0
    }
}

/// Canonical physical key identifier using USB HID Usage Page `0x07` (Keyboard/Keypad).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct HidUsage(pub u16);

impl HidUsage {
    /// Maximum HID usage code tracked in the fixed-size 256-bit held-key bitset.
    pub const MAX_TRACKED: u16 = 255;

    /// Returns the usage code as a `u8` index when within the tracked range `0..=255`.
    #[must_use]
    pub const fn tracked_index(self) -> Option<u8> {
        if self.0 <= Self::MAX_TRACKED {
            Some(self.0 as u8)
        } else {
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{HidUsage, PROTOCOL_VERSION, ProtocolVersion};

    #[test]
    fn protocol_version_compatibility() {
        let current = ProtocolVersion::current();
        assert_eq!(current.0, PROTOCOL_VERSION);
        assert!(current.is_compatible_with(ProtocolVersion(1)));
        assert!(!current.is_compatible_with(ProtocolVersion(2)));
    }

    #[test]
    fn hid_usage_bounds_check() {
        assert_eq!(HidUsage(0x04).tracked_index(), Some(4));
        assert_eq!(HidUsage(255).tracked_index(), Some(255));
        assert_eq!(HidUsage(256).tracked_index(), None);
    }
}
