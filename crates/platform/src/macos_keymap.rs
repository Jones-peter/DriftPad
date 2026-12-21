//! Bidirectional macOS Quartz/Carbon `CGKeyCode` <-> USB HID Usage Page `0x07` table.

use driftpad_protocol::HidUsage;

/// `(cg_keycode, hid_usage)` mapping table for ANSI macOS keyboards.
const MAC_KEYMAP: &[(u16, u16)] = &[
    // Letters A..=Z (HID 0x04..=0x1D)
    (0x00, 0x04), // A
    (0x0B, 0x05), // B
    (0x08, 0x06), // C
    (0x02, 0x07), // D
    (0x0E, 0x08), // E
    (0x03, 0x09), // F
    (0x05, 0x0A), // G
    (0x04, 0x0B), // H
    (0x22, 0x0C), // I
    (0x26, 0x0D), // J
    (0x28, 0x0E), // K
    (0x25, 0x0F), // L
    (0x2E, 0x10), // M
    (0x2D, 0x11), // N
    (0x1F, 0x12), // O
    (0x23, 0x13), // P
    (0x0C, 0x14), // Q
    (0x0F, 0x15), // R
    (0x01, 0x16), // S
    (0x11, 0x17), // T
    (0x20, 0x18), // U
    (0x09, 0x19), // V
    (0x0D, 0x1A), // W
    (0x07, 0x1B), // X
    (0x10, 0x1C), // Y
    (0x06, 0x1D), // Z
    // Number row 1..=0 (HID 0x1E..=0x27)
    (0x12, 0x1E), // 1
    (0x13, 0x1F), // 2
    (0x14, 0x20), // 3
    (0x15, 0x21), // 4
    (0x17, 0x22), // 5
    (0x16, 0x23), // 6
    (0x1A, 0x24), // 7
    (0x1C, 0x25), // 8
    (0x19, 0x26), // 9
    (0x1D, 0x27), // 0
    // Control & punctuation
    (0x24, 0x28), // Return
    (0x35, 0x29), // Escape
    (0x33, 0x2A), // Delete (Backspace)
    (0x30, 0x2B), // Tab
    (0x31, 0x2C), // Space
    (0x1B, 0x2D), // Minus
    (0x18, 0x2E), // Equal
    (0x21, 0x2F), // LeftBracket
    (0x1E, 0x30), // RightBracket
    (0x2A, 0x31), // Backslash
    (0x29, 0x33), // Semicolon
    (0x27, 0x34), // Quote
    (0x32, 0x35), // Grave
    (0x2B, 0x36), // Comma
    (0x2F, 0x37), // Period
    (0x2C, 0x38), // Slash
    (0x39, 0x39), // CapsLock
    // Function keys F1..=F12 (HID 0x3A..=0x45)
    (0x7A, 0x3A),
    (0x78, 0x3B),
    (0x63, 0x3C),
    (0x76, 0x3D),
    (0x60, 0x3E),
    (0x61, 0x3F),
    (0x62, 0x40),
    (0x64, 0x41),
    (0x65, 0x42),
    (0x6D, 0x43),
    (0x67, 0x44),
    (0x6F, 0x45),
    // Navigation & Arrows
    (0x72, 0x49), // Help / Insert
    (0x73, 0x4A), // Home
    (0x74, 0x4B), // PageUp
    (0x75, 0x4C), // ForwardDelete
    (0x77, 0x4D), // End
    (0x79, 0x4E), // PageDown
    (0x7C, 0x4F), // RightArrow
    (0x7B, 0x50), // LeftArrow
    (0x7D, 0x51), // DownArrow
    (0x7E, 0x52), // UpArrow
    // Modifiers (HID 0xE0..=0xE7)
    (0x3B, 0xE0), // LeftCtrl
    (0x38, 0xE1), // LeftShift
    (0x3A, 0xE2), // LeftOption/Alt
    (0x37, 0xE3), // LeftCommand/Gui
    (0x3E, 0xE4), // RightCtrl
    (0x3C, 0xE5), // RightShift
    (0x3D, 0xE6), // RightOption/Alt
    (0x36, 0xE7), // RightCommand/Gui
];

/// Converts a macOS Quartz `CGKeyCode` into a canonical USB HID Usage Page `0x07` code.
#[must_use]
pub const fn cgkeycode_to_hid(keycode: u16) -> Option<HidUsage> {
    let mut i = 0;
    while i < MAC_KEYMAP.len() {
        let (cg, hid) = MAC_KEYMAP[i];
        if cg == keycode {
            return Some(HidUsage(hid));
        }
        i += 1;
    }
    None
}

/// Converts a canonical USB HID Usage Page `0x07` code into a macOS Quartz `CGKeyCode`.
#[must_use]
pub const fn hid_to_cgkeycode(usage: HidUsage) -> Option<u16> {
    let mut i = 0;
    while i < MAC_KEYMAP.len() {
        let (cg, hid) = MAC_KEYMAP[i];
        if hid == usage.0 {
            return Some(cg);
        }
        i += 1;
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{MAC_KEYMAP, cgkeycode_to_hid, hid_to_cgkeycode};
    use driftpad_protocol::HidUsage;

    #[test]
    fn macos_keymap_is_exact_bijection() {
        for &(cg, hid) in MAC_KEYMAP {
            assert_eq!(cgkeycode_to_hid(cg), Some(HidUsage(hid)));
            assert_eq!(hid_to_cgkeycode(HidUsage(hid)), Some(cg));
        }
        assert_eq!(cgkeycode_to_hid(0xFF), None);
        assert_eq!(hid_to_cgkeycode(HidUsage(0xFF)), None);
    }
}
