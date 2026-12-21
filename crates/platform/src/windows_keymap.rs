//! Bidirectional Windows PS/2 Set 1 hardware scan-code <-> USB HID Usage Page `0x07` table.

use driftpad_protocol::HidUsage;

/// `(scancode, extended, hid_usage)` mapping table for standard PC keyboards.
const KEYMAP: &[(u16, bool, u16)] = &[
    // Letters A..=Z (HID 0x04..=0x1D)
    (0x1E, false, 0x04), // A
    (0x30, false, 0x05), // B
    (0x2E, false, 0x06), // C
    (0x20, false, 0x07), // D
    (0x12, false, 0x08), // E
    (0x21, false, 0x09), // F
    (0x22, false, 0x0A), // G
    (0x23, false, 0x0B), // H
    (0x17, false, 0x0C), // I
    (0x24, false, 0x0D), // J
    (0x25, false, 0x0E), // K
    (0x26, false, 0x0F), // L
    (0x32, false, 0x10), // M
    (0x31, false, 0x11), // N
    (0x18, false, 0x12), // O
    (0x19, false, 0x13), // P
    (0x10, false, 0x14), // Q
    (0x13, false, 0x15), // R
    (0x1F, false, 0x16), // S
    (0x14, false, 0x17), // T
    (0x16, false, 0x18), // U
    (0x2F, false, 0x19), // V
    (0x11, false, 0x1A), // W
    (0x2D, false, 0x1B), // X
    (0x15, false, 0x1C), // Y
    (0x2C, false, 0x1D), // Z
    // Number row 1..=0 (HID 0x1E..=0x27)
    (0x02, false, 0x1E), // 1
    (0x03, false, 0x1F), // 2
    (0x04, false, 0x20), // 3
    (0x05, false, 0x21), // 4
    (0x06, false, 0x22), // 5
    (0x07, false, 0x23), // 6
    (0x08, false, 0x24), // 7
    (0x09, false, 0x25), // 8
    (0x0A, false, 0x26), // 9
    (0x0B, false, 0x27), // 0
    // Control & punctuation
    (0x1C, false, 0x28), // Enter
    (0x01, false, 0x29), // Escape
    (0x0E, false, 0x2A), // Backspace
    (0x0F, false, 0x2B), // Tab
    (0x39, false, 0x2C), // Space
    (0x0C, false, 0x2D), // Minus
    (0x0D, false, 0x2E), // Equal
    (0x1A, false, 0x2F), // LeftBracket
    (0x1B, false, 0x30), // RightBracket
    (0x2B, false, 0x31), // Backslash
    (0x27, false, 0x33), // Semicolon
    (0x28, false, 0x34), // Quote
    (0x29, false, 0x35), // Grave
    (0x33, false, 0x36), // Comma
    (0x34, false, 0x37), // Period
    (0x35, false, 0x38), // Slash
    (0x3A, false, 0x39), // CapsLock
    // Function keys F1..=F12 (HID 0x3A..=0x45)
    (0x3B, false, 0x3A),
    (0x3C, false, 0x3B),
    (0x3D, false, 0x3C),
    (0x3E, false, 0x3D),
    (0x3F, false, 0x3E),
    (0x40, false, 0x3F),
    (0x41, false, 0x40),
    (0x42, false, 0x41),
    (0x43, false, 0x42),
    (0x44, false, 0x43),
    (0x57, false, 0x44),
    (0x58, false, 0x45),
    // Navigation & Arrows (extended scan codes)
    (0x52, true, 0x49), // Insert
    (0x47, true, 0x4A), // Home
    (0x49, true, 0x4B), // PageUp
    (0x53, true, 0x4C), // Delete
    (0x4F, true, 0x4D), // End
    (0x51, true, 0x4E), // PageDown
    (0x4D, true, 0x4F), // RightArrow
    (0x4B, true, 0x50), // LeftArrow
    (0x50, true, 0x51), // DownArrow
    (0x48, true, 0x52), // UpArrow
    // Modifiers (HID 0xE0..=0xE7)
    (0x1D, false, 0xE0), // LeftCtrl
    (0x2A, false, 0xE1), // LeftShift
    (0x38, false, 0xE2), // LeftAlt
    (0x5B, true, 0xE3),  // LeftGui (Win)
    (0x1D, true, 0xE4),  // RightCtrl
    (0x36, false, 0xE5), // RightShift
    (0x38, true, 0xE6),  // RightAlt
    (0x5C, true, 0xE7),  // RightGui (Win)
];

/// Converts a Windows hardware Set 1 scan code and extended flag into a canonical USB HID usage.
#[must_use]
pub const fn scancode_to_hid(scancode: u16, extended: bool) -> Option<HidUsage> {
    let mut i = 0;
    while i < KEYMAP.len() {
        let (sc, ext, hid) = KEYMAP[i];
        if sc == scancode && ext == extended {
            return Some(HidUsage(hid));
        }
        i += 1;
    }
    None
}

/// Converts a canonical USB HID usage into a Windows hardware Set 1 `(scancode, extended)` pair.
#[must_use]
pub const fn hid_to_scancode(usage: HidUsage) -> Option<(u16, bool)> {
    let mut i = 0;
    while i < KEYMAP.len() {
        let (sc, ext, hid) = KEYMAP[i];
        if hid == usage.0 {
            return Some((sc, ext));
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{KEYMAP, hid_to_scancode, scancode_to_hid};
    use driftpad_protocol::HidUsage;

    #[test]
    fn windows_keymap_is_exact_bijection() {
        for &(sc, ext, hid) in KEYMAP {
            assert_eq!(scancode_to_hid(sc, ext), Some(HidUsage(hid)));
            assert_eq!(hid_to_scancode(HidUsage(hid)), Some((sc, ext)));
        }
        assert_eq!(scancode_to_hid(0xFF, false), None);
        assert_eq!(hid_to_scancode(HidUsage(0xFF)), None);
    }
}
