//! Key positions: from the scan codes Windows reports (PC scan code set
//! 1, with the "extended" flag for the keys that send an E0 prefix) to
//! the usages of the USB HID keyboard page, which the protocol carries.
//! The correspondence is the one of the USB HID Usage Tables and of
//! Microsoft's published "Keyboard Scan Code Specification".

/// The usage for scan code `code`; `extended` is bit 24 of a key
/// message's `lParam`. `None` for codes that are not keys of a PC
/// keyboard.
pub fn usage(code: u8, extended: bool) -> Option<u16> {
    if extended {
        return Some(match code {
            0x1c => 0x58, // keypad Enter
            0x1d => 0xe4, // right Control
            0x35 => 0x54, // keypad /
            0x37 => 0x46, // Print Screen
            0x38 => 0xe6, // right Alt (AltGr)
            0x45 => 0x53, // Num Lock
            0x47 => 0x4a, // Home
            0x48 => 0x52, // Up
            0x49 => 0x4b, // Page Up
            0x4b => 0x50, // Left
            0x4d => 0x4f, // Right
            0x4f => 0x4d, // End
            0x50 => 0x51, // Down
            0x51 => 0x4e, // Page Down
            0x52 => 0x49, // Insert
            0x53 => 0x4c, // Delete
            0x5b => 0xe3, // left system key
            0x5c => 0xe7, // right system key
            0x5d => 0x65, // menu key
            _ => return None,
        });
    }
    Some(match code {
        0x01 => 0x29,                               // Escape
        0x02..=0x0a => 0x1e + (code - 0x02) as u16, // 1 to 9
        0x0b => 0x27,                               // 0
        0x0c => 0x2d,                               // -
        0x0d => 0x2e,                               // =
        0x0e => 0x2a,                               // Backspace
        0x0f => 0x2b,                               // Tab
        0x10 => 0x14,                               // Q
        0x11 => 0x1a,                               // W
        0x12 => 0x08,                               // E
        0x13 => 0x15,                               // R
        0x14 => 0x17,                               // T
        0x15 => 0x1c,                               // Y
        0x16 => 0x18,                               // U
        0x17 => 0x0c,                               // I
        0x18 => 0x12,                               // O
        0x19 => 0x13,                               // P
        0x1a => 0x2f,                               // [
        0x1b => 0x30,                               // ]
        0x1c => 0x28,                               // Enter
        0x1d => 0xe0,                               // left Control
        0x1e => 0x04,                               // A
        0x1f => 0x16,                               // S
        0x20 => 0x07,                               // D
        0x21 => 0x09,                               // F
        0x22 => 0x0a,                               // G
        0x23 => 0x0b,                               // H
        0x24 => 0x0d,                               // J
        0x25 => 0x0e,                               // K
        0x26 => 0x0f,                               // L
        0x27 => 0x33,                               // ;
        0x28 => 0x34,                               // '
        0x29 => 0x35,                               // `
        0x2a => 0xe1,                               // left Shift
        0x2b => 0x31, // backslash (0x32 on ISO keyboards reports the same position)
        0x2c => 0x1d, // Z
        0x2d => 0x1b, // X
        0x2e => 0x06, // C
        0x2f => 0x19, // V
        0x30 => 0x05, // B
        0x31 => 0x11, // N
        0x32 => 0x10, // M
        0x33 => 0x36, // ,
        0x34 => 0x37, // .
        0x35 => 0x38, // /
        0x36 => 0xe5, // right Shift
        0x37 => 0x55, // keypad *
        0x38 => 0xe2, // left Alt
        0x39 => 0x2c, // Space
        0x3a => 0x39, // Caps Lock
        0x3b..=0x44 => 0x3a + (code - 0x3b) as u16, // F1 to F10
        0x45 => 0x48, // Pause (Windows reports it as a plain 0x45)
        0x46 => 0x47, // Scroll Lock
        0x47 => 0x5f, // keypad 7
        0x48 => 0x60, // keypad 8
        0x49 => 0x61, // keypad 9
        0x4a => 0x56, // keypad -
        0x4b => 0x5c, // keypad 4
        0x4c => 0x5d, // keypad 5
        0x4d => 0x5e, // keypad 6
        0x4e => 0x57, // keypad +
        0x4f => 0x59, // keypad 1
        0x50 => 0x5a, // keypad 2
        0x51 => 0x5b, // keypad 3
        0x52 => 0x62, // keypad 0
        0x53 => 0x63, // keypad .
        0x56 => 0x64, // the key next to the left Shift of ISO keyboards
        0x57 => 0x44, // F11
        0x58 => 0x45, // F12
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::usage;

    #[test]
    fn letters_digits_and_extended_keys() {
        assert_eq!(usage(0x1e, false), Some(0x04)); // A
        assert_eq!(usage(0x02, false), Some(0x1e)); // 1
        assert_eq!(usage(0x0a, false), Some(0x26)); // 9
        assert_eq!(usage(0x44, false), Some(0x43)); // F10
        assert_eq!(usage(0x1c, false), Some(0x28)); // Enter
        assert_eq!(usage(0x1c, true), Some(0x58)); // keypad Enter
        assert_eq!(usage(0x48, true), Some(0x52)); // Up
        assert_eq!(usage(0x48, false), Some(0x60)); // keypad 8
        assert_eq!(usage(0x38, true), Some(0xe6)); // AltGr
        assert_eq!(usage(0x56, false), Some(0x64)); // ISO key
        assert_eq!(usage(0x00, false), None);
        assert_eq!(usage(0x7f, true), None);
    }

    #[test]
    fn no_two_positions_share_a_usage() {
        let mut seen = [false; 256];
        for extended in [false, true] {
            for code in 0..=255u8 {
                if let Some(u) = usage(code, extended) {
                    assert!(!seen[u as usize], "usage {u:#x} twice");
                    seen[u as usize] = true;
                }
            }
        }
    }
}
