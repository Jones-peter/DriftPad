//! Bidirectional Linux `evdev` / X11 (`evdev + 8`) keycode <-> USB HID Usage Page `0x07` table.

use driftpad_protocol::HidUsage;

/// X11 standard offset from Linux kernel `evdev` keycodes.
pub const X11_EVDEV_OFFSET: u16 = 8;

/// `(evdev_code, hid_usage)` mapping table.
const LINUX_KEYMAP: &[(u16, u16)] = &[
    // Letters A..=Z (HID 0x04..=0x1D)
    (30, 0x04), // A
    (48, 0x05), // B
    (46, 0x06), // C
    (32, 0x07), // D
    (18, 0x08), // E
    (33, 0x09), // F
    (34, 0x0A), // G
    (35, 0x0B), // H
    (23, 0x0C), // I
    (36, 0x0D), // J
    (37, 0x0E), // K
    (38, 0x0F), // L
    (50, 0x10), // M
    (49, 0x11), // N
    (24, 0x12), // O
    (25, 0x13), // P
    (16, 0x14), // Q
    (19, 0x15), // R
    (31, 0x16), // S
    (20, 0x17), // T
    (22, 0x18), // U
    (47, 0x19), // V
    (17, 0x1A), // W
    (45, 0x1B), // X
    (21, 0x1C), // Y
    (44, 0x1D), // Z
    // Number row 1..=0 (HID 0x1E..=0x27)
    (2, 0x1E),  // 1
    (3, 0x1F),  // 2
    (4, 0x20),  // 3
    (5, 0x21),  // 4
    (6, 0x22),  // 5
    (7, 0x23),  // 6
    (8, 0x24),  // 7
    (9, 0x25),  // 8
    (10, 0x26), // 9
    (11, 0x27), // 0
    // Control & punctuation
    (28, 0x28), // Enter
    (1, 0x29),  // Escape
    (14, 0x2A), // Backspace
    (15, 0x2B), // Tab
    (57, 0x2C), // Space
    (12, 0x2D), // Minus
    (13, 0x2E), // Equal
    (26, 0x2F), // LeftBracket
    (27, 0x30), // RightBracket
    (43, 0x31), // Backslash
    (39, 0x33), // Semicolon
    (40, 0x34), // Quote
    (41, 0x35), // Grave
    (51, 0x36), // Comma
    (52, 0x37), // Period
    (53, 0x38), // Slash
    (58, 0x39), // CapsLock
    // Function keys F1..=F12 (HID 0x3A..=0x45)
    (59, 0x3A),
    (60, 0x3B),
    (61, 0x3C),
    (62, 0x3D),
    (63, 0x3E),
    (64, 0x3F),
    (65, 0x40),
    (66, 0x41),
    (67, 0x42),
    (68, 0x43),
    (87, 0x44),
    (88, 0x45),
    // Navigation & Arrows
    (110, 0x49), // Insert
    (102, 0x4A), // Home
    (104, 0x4B), // PageUp
    (111, 0x4C), // Delete
    (107, 0x4D), // End
    (109, 0x4E), // PageDown
    (106, 0x4F), // RightArrow
    (105, 0x50), // LeftArrow
    (108, 0x51), // DownArrow
    (103, 0x52), // UpArrow
    // Modifiers (HID 0xE0..=0xE7)
    (29, 0xE0),  // LeftCtrl
    (42, 0xE1),  // LeftShift
    (56, 0xE2),  // LeftAlt
    (125, 0xE3), // LeftMeta/Super
    (97, 0xE4),  // RightCtrl
    (54, 0xE5),  // RightShift
    (100, 0xE6), // RightAlt
    (126, 0xE7), // RightMeta/Super
];

/// Converts a Linux `evdev` keycode into a canonical USB HID Usage Page `0x07` code.
#[must_use]
pub const fn evdev_to_hid(evdev: u16) -> Option<HidUsage> {
    let mut i = 0;
    while i < LINUX_KEYMAP.len() {
        let (ev, hid) = LINUX_KEYMAP[i];
        if ev == evdev {
            return Some(HidUsage(hid));
        }
        i += 1;
    }
    None
}

/// Converts a canonical USB HID Usage Page `0x07` code into a Linux `evdev` keycode.
#[must_use]
pub const fn hid_to_evdev(usage: HidUsage) -> Option<u16> {
    let mut i = 0;
    while i < LINUX_KEYMAP.len() {
        let (ev, hid) = LINUX_KEYMAP[i];
        if hid == usage.0 {
            return Some(ev);
        }
        i += 1;
    }
    None
}

/// Converts an X11 keycode (`evdev + 8`) into a canonical USB HID Usage Page `0x07` code.
#[must_use]
pub const fn x11_keycode_to_hid(keycode: u8) -> Option<HidUsage> {
    if (keycode as u16) < X11_EVDEV_OFFSET {
        return None;
    }
    evdev_to_hid((keycode as u16) - X11_EVDEV_OFFSET)
}

/// Converts a canonical USB HID Usage Page `0x07` code into an X11 keycode (`evdev + 8`).
#[must_use]
pub const fn hid_to_x11_keycode(usage: HidUsage) -> Option<u8> {
    let Some(ev) = hid_to_evdev(usage) else {
        return None;
    };
    let x11 = ev + X11_EVDEV_OFFSET;
    if x11 <= u8::MAX as u16 {
        Some(x11 as u8)
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::{LINUX_KEYMAP, evdev_to_hid, hid_to_evdev, hid_to_x11_keycode, x11_keycode_to_hid};
    use driftpad_protocol::HidUsage;

    #[test]
    fn linux_evdev_and_x11_keymaps_are_exact_bijections() {
        for &(ev, hid) in LINUX_KEYMAP {
            let usage = HidUsage(hid);
            assert_eq!(evdev_to_hid(ev), Some(usage));
            assert_eq!(hid_to_evdev(usage), Some(ev));
            let x11 = hid_to_x11_keycode(usage).unwrap();
            assert_eq!(x11_keycode_to_hid(x11), Some(usage));
        }
        assert_eq!(x11_keycode_to_hid(0), None);
    }
}
