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
    (0x37, true, 0x46),  // PrintScreen
    (0x46, false, 0x47), // ScrollLock
    (0x45, true, 0x48),  // Pause (E1-prefixed; LL hook reports extended)
    (0x56, false, 0x64), // IntlBackslash (ISO <> key)
    (0x5D, true, 0x65),  // Menu / Application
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
    // Function keys F13..=F24 (HID 0x68..=0x73)
    (0x64, false, 0x68),
    (0x65, false, 0x69),
    (0x66, false, 0x6A),
    (0x67, false, 0x6B),
    (0x68, false, 0x6C),
    (0x69, false, 0x6D),
    (0x6A, false, 0x6E),
    (0x6B, false, 0x6F),
    (0x6C, false, 0x70),
    (0x6D, false, 0x71),
    (0x6E, false, 0x72),
    (0x76, false, 0x73),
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
    // Numpad
    (0x45, false, 0x53), // NumLock
    (0x35, true, 0x54),  // NumpadDivide
    (0x37, false, 0x55), // NumpadMultiply
    (0x4A, false, 0x56), // NumpadSubtract
    (0x4E, false, 0x57), // NumpadAdd
    (0x1C, true, 0x58),  // NumpadEnter
    (0x4F, false, 0x59),
    (0x50, false, 0x5A),
    (0x51, false, 0x5B),
    (0x4B, false, 0x5C),
    (0x4C, false, 0x5D),
    (0x4D, false, 0x5E),
    (0x47, false, 0x5F),
    (0x48, false, 0x60),
    (0x49, false, 0x61),
    (0x52, false, 0x62),
    (0x53, false, 0x63), // Numpad0, NumpadDecimal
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

/// Fallback for keyboards reporting scanCode=0 or non-Set-1 codes (some
/// laptop I2C-HID, Bluetooth, Fn-layer, on-screen keyboards): map the
/// Windows virtual-key code to HID usage. Without this every key from
/// such keyboards is silently dropped.
#[must_use]
pub const fn vk_to_hid(vk: u32) -> Option<HidUsage> {
    // Explicit table: VK letter order is alphabetical, HID is not.
    Some(HidUsage(match vk {
        0x41 => 0x04,
        0x42 => 0x05,
        0x43 => 0x06,
        0x44 => 0x07,
        0x45 => 0x08,
        0x46 => 0x09,
        0x47 => 0x0A,
        0x48 => 0x0B,
        0x49 => 0x0C,
        0x4A => 0x0D,
        0x4B => 0x0E,
        0x4C => 0x0F,
        0x4D => 0x10,
        0x4E => 0x11,
        0x4F => 0x12,
        0x50 => 0x13,
        0x51 => 0x14,
        0x52 => 0x15,
        0x53 => 0x16,
        0x54 => 0x17,
        0x55 => 0x18,
        0x56 => 0x19,
        0x57 => 0x1A,
        0x58 => 0x1B,
        0x59 => 0x1C,
        0x5A => 0x1D,
        0x31..=0x39 => 0x1E + (vk as u16 - 0x31), // 1-9
        0x30 => 0x27,                             // 0
        0x0D => 0x28,
        0x1B => 0x29,
        0x08 => 0x2A,
        0x09 => 0x2B,
        0x20 => 0x2C,
        0xBD => 0x2D,
        0xBB => 0x2E,
        0xDB => 0x2F,
        0xDD => 0x30,
        0xDC => 0x31,
        0xBA => 0x33,
        0xDE => 0x34,
        0xC0 => 0x35,
        0xBC => 0x36,
        0xBE => 0x37,
        0xBF => 0x38,
        0x14 => 0x39,
        0x70..=0x7B => 0x3A + (vk as u16 - 0x70), // F1-F12
        0x7C..=0x87 => 0x68 + (vk as u16 - 0x7C), // F13-F24
        0x2C => 0x46,                             // PrintScreen
        0x91 => 0x47,                             // ScrollLock
        0x13 => 0x48,                             // Pause
        0x5D => 0x65,                             // Menu / Application
        0xE2 => 0x64,                             // IntlBackslash (VK_OEM_102)
        0x2D => 0x49,
        0x24 => 0x4A,
        0x21 => 0x4B,
        0x2E => 0x4C,
        0x23 => 0x4D,
        0x22 => 0x4E,
        0x27 => 0x4F,
        0x25 => 0x50,
        0x28 => 0x51,
        0x26 => 0x52,
        0x90 => 0x53,
        0x6F => 0x54,
        0x6A => 0x55,
        0x6D => 0x56,
        0x6B => 0x57,
        0x60 => 0x62,
        0x61..=0x69 => 0x59 + (vk as u16 - 0x61), // numpad 0, 1-9
        0x6E => 0x63,
        0xA0 => 0xE1,
        0xA1 => 0xE5,
        0xA2 => 0xE0,
        0xA3 => 0xE4,
        0xA4 => 0xE2,
        0xA5 => 0xE6,
        0x5B => 0xE3,
        0x5C => 0xE7,
        0x10 => 0xE1,
        0x11 => 0xE0,
        0x12 => 0xE2,
        _ => return None,
    }))
}

#[cfg(test)]
mod tests {
    use super::{KEYMAP, hid_to_scancode, scancode_to_hid, vk_to_hid};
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

    #[test]
    fn vk_fallback_covers_letters_modifiers_and_system_keys() {
        // The fallback exists for keyboards reporting scanCode=0; if it
        // missed ordinary letters the remote keyboard would be fully dead
        // on such hardware while the mouse kept working.
        assert_eq!(vk_to_hid(0x41), Some(HidUsage(0x04))); // A
        assert_eq!(vk_to_hid(0x5A), Some(HidUsage(0x1D))); // Z
        assert_eq!(vk_to_hid(0x20), Some(HidUsage(0x2C))); // Space
        assert_eq!(vk_to_hid(0x0D), Some(HidUsage(0x28))); // Enter
        assert_eq!(vk_to_hid(0xA0), Some(HidUsage(0xE1))); // LeftShift
        assert_eq!(vk_to_hid(0xA2), Some(HidUsage(0xE0))); // LeftCtrl
        assert_eq!(vk_to_hid(0x2C), Some(HidUsage(0x46))); // PrintScreen
        assert_eq!(vk_to_hid(0x87), Some(HidUsage(0x73))); // F24
        assert_eq!(vk_to_hid(0xFF), None);
        // Every VK-mapped usage must be injectable on the peer.
        for vk in 0..=0xFFu32 {
            if let Some(usage) = vk_to_hid(vk) {
                assert!(
                    hid_to_scancode(usage).is_some(),
                    "vk {vk:#04x} maps to HID {:#04x} with no scancode",
                    usage.0
                );
            }
        }
    }
}
