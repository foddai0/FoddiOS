//! Keyboard layouts.
//!
//! Keyboard drivers report where a key is, not what it means: a key
//! position is a usage of the keyboard page (0x07) of the USB HID Usage
//! Tables, whatever the keyboard is (the PS/2 driver converts scancode
//! set 1 with [`set1_usage`]). The display server turns a position and the
//! modifiers held into a FoddiOS key code with the chosen [`Layout`]
//! (`libfoddi::display::key` takes its codes from [`code`]).
//!
//! Layouts: US English and Italian (the standard Italian layout of
//! desktop systems, with AltGr for `@ # [ ] { } €`). Caps Lock changes
//! letters only. Ctrl with a text key gives the US meaning of the key,
//! lowercase, so shortcuts (Ctrl+C, Ctrl+Space) stay where they are.

#![no_std]

/// Key codes sent to programs. Text keys are Unicode scalar values.
pub mod code {
    pub const ENTER: u32 = '\n' as u32;
    pub const TAB: u32 = '\t' as u32;
    pub const BACKSPACE: u32 = 0x08;
    pub const ESCAPE: u32 = 0x1b;
    pub const LEFT: u32 = 0xe000;
    pub const RIGHT: u32 = 0xe001;
    pub const UP: u32 = 0xe002;
    pub const DOWN: u32 = 0xe003;
    pub const HOME: u32 = 0xe004;
    pub const END: u32 = 0xe005;
    pub const DELETE: u32 = 0xe006;
    pub const PAGE_UP: u32 = 0xe007;
    pub const PAGE_DOWN: u32 = 0xe008;
    pub const F2: u32 = 0xe012;
    /// Shift was held (added to TAB for Shift+Tab and to navigation keys).
    pub const SHIFT: u32 = 0x10_0000;
    /// Ctrl was held (added to text keys: Ctrl+A is `'a' | CTRL`, and to
    /// navigation keys).
    pub const CTRL: u32 = 0x20_0000;
}

/// Modifier bits that go with a key position.
pub mod mods {
    pub const SHIFT: u8 = 1 << 0;
    pub const CTRL: u8 = 1 << 1;
    /// The right Alt key (AltGr), which picks the third symbol of a key.
    pub const ALTGR: u8 = 1 << 2;
    pub const CAPS: u8 = 1 << 3;
}

/// Some key positions (usages of the HID keyboard page).
pub mod usage {
    pub const A: u8 = 4;
    pub const Z: u8 = 29;
    pub const ONE: u8 = 30;
    pub const ENTER: u8 = 40;
    pub const ESCAPE: u8 = 41;
    pub const BACKSPACE: u8 = 42;
    pub const TAB: u8 = 43;
    pub const SPACE: u8 = 44;
    pub const MINUS: u8 = 45;
    pub const EQUAL: u8 = 46;
    pub const LEFT_BRACKET: u8 = 47;
    pub const RIGHT_BRACKET: u8 = 48;
    pub const BACKSLASH: u8 = 49;
    /// The key left of Enter on ISO keyboards.
    pub const NON_US_HASH: u8 = 50;
    pub const SEMICOLON: u8 = 51;
    pub const APOSTROPHE: u8 = 52;
    pub const GRAVE: u8 = 53;
    pub const COMMA: u8 = 54;
    pub const PERIOD: u8 = 55;
    pub const SLASH: u8 = 56;
    pub const CAPS_LOCK: u8 = 57;
    pub const F1: u8 = 58;
    pub const F2: u8 = 59;
    pub const INSERT: u8 = 73;
    pub const HOME: u8 = 74;
    pub const PAGE_UP: u8 = 75;
    pub const DELETE: u8 = 76;
    pub const END: u8 = 77;
    pub const PAGE_DOWN: u8 = 78;
    pub const RIGHT: u8 = 79;
    pub const LEFT: u8 = 80;
    pub const DOWN: u8 = 81;
    pub const UP: u8 = 82;
    pub const KEYPAD_SLASH: u8 = 84;
    pub const KEYPAD_ENTER: u8 = 88;
    pub const KEYPAD_PERIOD: u8 = 99;
    /// The key between left Shift and Z on ISO keyboards.
    pub const NON_US_BACKSLASH: u8 = 100;
}

/// A keyboard layout.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum Layout {
    #[default]
    Us,
    It,
}

impl Layout {
    pub const ALL: [Layout; 2] = [Layout::Us, Layout::It];

    /// Short name, as saved on the disk and in logs.
    pub fn code(self) -> &'static str {
        match self {
            Layout::Us => "us",
            Layout::It => "it",
        }
    }

    pub fn from_code(code: &str) -> Option<Layout> {
        Layout::ALL.into_iter().find(|l| l.code() == code)
    }

    /// The number used in the display protocol.
    pub fn index(self) -> u64 {
        self as u64
    }

    pub fn from_index(i: u64) -> Option<Layout> {
        Layout::ALL.get(i as usize).copied()
    }

    /// The next layout, for a switch that goes round them all.
    pub fn next(self) -> Layout {
        Layout::ALL[(self as usize + 1) % Layout::ALL.len()]
    }
}

/// Usages 4..=56 in the US layout, without and with Shift.
const US: &[u8; 53] = b"abcdefghijklmnopqrstuvwxyz1234567890\n\x1b\x08\t -=[]\\\\;'`,./";
const US_SHIFT: &[u8; 53] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ!@#$%^&*()\n\x1b\x08\t _+{}||:\"~<>?";
/// Keypad usages 84..=99 (always digits: there is no Num Lock state).
const KEYPAD: &[u8; 16] = b"/*-+\n1234567890.";

/// The Italian symbol keys: usage, then the character without and with
/// Shift and with AltGr (and AltGr+Shift), `\0` for none.
const IT_SYMBOLS: [(u8, [char; 4]); 15] = [
    (usage::GRAVE, ['\\', '|', '\0', '\0']),
    (30, ['1', '!', '\0', '\0']),
    (31, ['2', '"', '\0', '\0']),
    (32, ['3', '£', '\0', '\0']),
    (33, ['4', '$', '\0', '\0']),
    (34, ['5', '%', '€', '\0']),
    (35, ['6', '&', '\0', '\0']),
    (36, ['7', '/', '{', '\0']),
    (37, ['8', '(', '[', '\0']),
    (38, ['9', ')', ']', '\0']),
    (39, ['0', '=', '}', '\0']),
    (usage::MINUS, ['\'', '?', '`', '\0']),
    (usage::EQUAL, ['ì', '^', '~', '\0']),
    (usage::LEFT_BRACKET, ['è', 'é', '[', '{']),
    (usage::RIGHT_BRACKET, ['+', '*', ']', '}']),
];
const IT_SYMBOLS_2: [(u8, [char; 4]); 8] = [
    (usage::BACKSLASH, ['ù', '§', '\0', '\0']),
    (usage::NON_US_HASH, ['ù', '§', '\0', '\0']),
    (usage::SEMICOLON, ['ò', 'ç', '@', '\0']),
    (usage::APOSTROPHE, ['à', '°', '#', '\0']),
    (usage::COMMA, [',', ';', '\0', '\0']),
    (usage::PERIOD, ['.', ':', '\0', '\0']),
    (usage::SLASH, ['-', '_', '\0', '\0']),
    (usage::NON_US_BACKSLASH, ['<', '>', '\0', '\0']),
];

/// The character of a key that types text, before Ctrl is applied.
fn character(layout: Layout, u: u8, m: u8) -> Option<char> {
    let shift = m & mods::SHIFT != 0;
    let altgr = m & mods::ALTGR != 0;
    let caps = m & mods::CAPS != 0;
    if (usage::A..=usage::Z).contains(&u) {
        if altgr {
            // AltGr+E is the euro sign in the Italian layout.
            return (layout == Layout::It && u == usage::A + 4).then_some('€');
        }
        let c = (b'a' + (u - usage::A)) as char;
        return Some(if shift != caps { c.to_ascii_uppercase() } else { c });
    }
    if (84..=99).contains(&u) {
        return Some(KEYPAD[(u - 84) as usize] as char);
    }
    if layout == Layout::It
        && let Some((_, row)) = IT_SYMBOLS.iter().chain(IT_SYMBOLS_2.iter()).find(|(k, _)| *k == u)
    {
        let c = row[(altgr as usize) * 2 + shift as usize];
        return (c != '\0').then_some(c);
    }
    if altgr {
        return None;
    }
    match u {
        4..=56 => {
            let i = (u - 4) as usize;
            Some((if shift { US_SHIFT[i] } else { US[i] }) as char)
        }
        usage::NON_US_BACKSLASH => Some(if shift { '|' } else { '\\' }),
        _ => None,
    }
}

/// The key code of key position `u` with modifiers `m` (bits of [`mods`])
/// in `layout`, or `None` for keys that are not reported (modifiers alone,
/// most function keys).
pub fn translate(layout: Layout, u: u8, m: u8) -> Option<u32> {
    let shift = m & mods::SHIFT != 0;
    let ctrl = m & mods::CTRL != 0;
    let nav = match u {
        usage::F2 => Some(code::F2),
        usage::HOME => Some(code::HOME),
        usage::PAGE_UP => Some(code::PAGE_UP),
        usage::DELETE => Some(code::DELETE),
        usage::END => Some(code::END),
        usage::PAGE_DOWN => Some(code::PAGE_DOWN),
        usage::RIGHT => Some(code::RIGHT),
        usage::LEFT => Some(code::LEFT),
        usage::DOWN => Some(code::DOWN),
        usage::UP => Some(code::UP),
        _ => None,
    };
    if let Some(n) = nav {
        // Navigation keys carry the modifiers (Shift selects, Ctrl moves
        // by words or to the ends).
        return Some(n | if shift { code::SHIFT } else { 0 } | if ctrl { code::CTRL } else { 0 });
    }
    match u {
        usage::ENTER | usage::KEYPAD_ENTER => return Some(code::ENTER),
        // Ctrl+Escape opens the Start menu (the display server's shortcut).
        usage::ESCAPE => return Some(code::ESCAPE | if ctrl { code::CTRL } else { 0 }),
        usage::BACKSPACE => return Some(code::BACKSPACE),
        usage::TAB => return Some(code::TAB | if shift { code::SHIFT } else { 0 }),
        _ => {}
    }
    if ctrl {
        // Ctrl+Shift+Space talks to the assistant (ADR-0109): the only
        // shortcut that keeps Shift on a text key.
        if u == usage::SPACE && shift {
            return Some(' ' as u32 | code::CTRL | code::SHIFT);
        }
        // Shortcuts keep the US meaning of the key, whatever the layout.
        let c = character(Layout::Us, u, m & !(mods::SHIFT | mods::CAPS | mods::ALTGR))?;
        return Some(c as u32 | code::CTRL);
    }
    character(layout, u, m).map(|c| c as u32)
}

/// The key position of a scancode of set 1 (as PS/2 keyboards send after
/// the controller's translation), without its release bit; `extended`
/// when it came after an `0xE0` prefix. Modifier keys are not positions:
/// the driver tracks them itself (see [`set1`]).
pub fn set1_usage(scancode: u8, extended: bool) -> Option<u8> {
    if extended {
        return Some(match scancode {
            0x1c => usage::KEYPAD_ENTER,
            0x35 => usage::KEYPAD_SLASH,
            0x47 => usage::HOME,
            0x48 => usage::UP,
            0x49 => usage::PAGE_UP,
            0x4b => usage::LEFT,
            0x4d => usage::RIGHT,
            0x4f => usage::END,
            0x50 => usage::DOWN,
            0x51 => usage::PAGE_DOWN,
            0x52 => usage::INSERT,
            0x53 => usage::DELETE,
            _ => return None,
        });
    }
    const LETTERS_Q: [u8; 10] = [20, 26, 8, 21, 23, 28, 24, 12, 18, 19]; // q w e r t y u i o p
    const LETTERS_A: [u8; 9] = [4, 22, 7, 9, 10, 11, 13, 14, 15]; // a s d f g h j k l
    const LETTERS_Z: [u8; 7] = [29, 27, 6, 25, 5, 17, 16]; // z x c v b n m
    Some(match scancode {
        0x01 => usage::ESCAPE,
        0x02..=0x0b => usage::ONE + (scancode - 0x02),
        0x0c => usage::MINUS,
        0x0d => usage::EQUAL,
        0x0e => usage::BACKSPACE,
        0x0f => usage::TAB,
        0x10..=0x19 => LETTERS_Q[(scancode - 0x10) as usize],
        0x1a => usage::LEFT_BRACKET,
        0x1b => usage::RIGHT_BRACKET,
        0x1c => usage::ENTER,
        0x1e..=0x26 => LETTERS_A[(scancode - 0x1e) as usize],
        0x27 => usage::SEMICOLON,
        0x28 => usage::APOSTROPHE,
        0x29 => usage::GRAVE,
        0x2b => usage::BACKSLASH,
        0x2c..=0x32 => LETTERS_Z[(scancode - 0x2c) as usize],
        0x33 => usage::COMMA,
        0x34 => usage::PERIOD,
        0x35 => usage::SLASH,
        0x37 => 85, // keypad *
        0x39 => usage::SPACE,
        0x3b..=0x44 => usage::F1 + (scancode - 0x3b),
        0x56 => usage::NON_US_BACKSLASH,
        0x57 => 68, // F11
        0x58 => 69, // F12
        _ => return None,
    })
}

/// The scancode of set 1 of key position `u`, and whether it comes after
/// an `0xE0` prefix: the reverse of [`set1_usage`], for an emulated PS/2
/// keyboard. The keypad's digits give the digits above the letters: they
/// always type digits here, whereas a guest's keypad types them only with
/// its own Num Lock on.
pub fn usage_set1(u: u8) -> Option<(bool, u8)> {
    let u = match u {
        86 => return Some((false, 0x4a)), // keypad -
        87 => return Some((false, 0x4e)), // keypad +
        89..=98 => u - 89 + usage::ONE,
        usage::KEYPAD_PERIOD => usage::PERIOD,
        usage::NON_US_HASH => usage::BACKSLASH, // the same key on ISO keyboards
        _ => u,
    };
    [false, true]
        .into_iter()
        .flat_map(|extended| (1..0x80).map(move |code| (extended, code)))
        .find(|&(extended, code)| set1_usage(code, extended) == Some(u))
}

/// The key position and modifiers that type key code `code` in the US
/// layout, for a key known only by its code.
pub fn us_position(code: u32) -> Option<(u8, u8)> {
    [0, mods::SHIFT, mods::CTRL, mods::CTRL | mods::SHIFT]
        .into_iter()
        .flat_map(|m| (4..=100).map(move |u| (u, m)))
        .find(|&(u, m)| translate(Layout::Us, u, m) == Some(code))
}

/// Modifier scancodes of set 1.
pub mod set1 {
    pub const LEFT_SHIFT: u8 = 0x2a;
    pub const RIGHT_SHIFT: u8 = 0x36;
    pub const CAPS_LOCK: u8 = 0x3a;
    /// Left Ctrl; right Ctrl is the same code after an 0xE0 prefix.
    pub const CTRL: u8 = 0x1d;
    /// Left Alt; after an 0xE0 prefix it is the right Alt (AltGr).
    pub const ALT: u8 = 0x38;
}

#[cfg(test)]
mod tests {
    use super::*;

    fn us(u: u8, m: u8) -> Option<u32> {
        translate(Layout::Us, u, m)
    }

    fn it(u: u8, m: u8) -> Option<u32> {
        translate(Layout::It, u, m)
    }

    fn ch(c: char) -> Option<u32> {
        Some(c as u32)
    }

    #[test]
    fn positions_go_back_to_scancodes() {
        for extended in [false, true] {
            for code in 1..0x80 {
                if let Some(u) = set1_usage(code, extended) {
                    assert_eq!(usage_set1(u), Some((extended, code)), "usage {u}");
                }
            }
        }
        // The keypad: digits as the digits above the letters.
        assert_eq!(usage_set1(89), Some((false, 0x02))); // 1
        assert_eq!(usage_set1(98), Some((false, 0x0b))); // 0
        assert_eq!(usage_set1(usage::NON_US_HASH), Some((false, 0x2b)));
        assert_eq!(usage_set1(0), None);
        assert_eq!(usage_set1(200), None);
    }

    #[test]
    fn codes_go_back_to_us_positions() {
        assert_eq!(us_position('a' as u32), Some((usage::A, 0)));
        assert_eq!(us_position('A' as u32), Some((usage::A, mods::SHIFT)));
        assert_eq!(us_position('@' as u32), Some((31, mods::SHIFT)));
        assert_eq!(us_position('c' as u32 | code::CTRL), Some((usage::A + 2, mods::CTRL)));
        assert_eq!(us_position(code::UP), Some((usage::UP, 0)));
        assert_eq!(us_position('è' as u32), None);
    }

    #[test]
    fn us_layout_matches_the_old_tables() {
        assert_eq!(us(usage::A, 0), ch('a'));
        assert_eq!(us(usage::A, mods::SHIFT), ch('A'));
        assert_eq!(us(usage::A, mods::CAPS), ch('A'));
        assert_eq!(us(usage::A, mods::CAPS | mods::SHIFT), ch('a'));
        assert_eq!(us(31, mods::SHIFT), ch('@'));
        assert_eq!(us(usage::SEMICOLON, 0), ch(';'));
        assert_eq!(us(usage::SLASH, mods::SHIFT), ch('?'));
        assert_eq!(us(usage::SPACE, 0), ch(' '));
        assert_eq!(us(usage::ENTER, 0), Some(code::ENTER));
        assert_eq!(us(usage::KEYPAD_ENTER, 0), Some(code::ENTER));
        assert_eq!(us(usage::TAB, mods::SHIFT), Some(code::TAB | code::SHIFT));
        assert_eq!(us(usage::BACKSPACE, 0), Some(code::BACKSPACE));
        assert_eq!(us(usage::KEYPAD_PERIOD, 0), ch('.'));
        assert_eq!(us(usage::A, mods::ALTGR), None);
    }

    #[test]
    fn navigation_keys_carry_shift_and_ctrl() {
        assert_eq!(us(usage::LEFT, 0), Some(code::LEFT));
        assert_eq!(
            it(usage::HOME, mods::SHIFT | mods::CTRL),
            Some(code::HOME | code::SHIFT | code::CTRL)
        );
        assert_eq!(us(usage::F2, mods::SHIFT), Some(code::F2 | code::SHIFT));
        assert_eq!(us(usage::F1, 0), None);
    }

    #[test]
    fn italian_layout() {
        assert_eq!(it(usage::LEFT_BRACKET, 0), ch('è'));
        assert_eq!(it(usage::LEFT_BRACKET, mods::SHIFT), ch('é'));
        assert_eq!(it(usage::SEMICOLON, mods::ALTGR), ch('@'));
        assert_eq!(it(usage::APOSTROPHE, mods::ALTGR), ch('#'));
        assert_eq!(it(usage::APOSTROPHE, 0), ch('à'));
        assert_eq!(it(usage::SEMICOLON, 0), ch('ò'));
        assert_eq!(it(usage::BACKSLASH, 0), ch('ù'));
        assert_eq!(it(usage::NON_US_HASH, 0), ch('ù'));
        assert_eq!(it(usage::EQUAL, 0), ch('ì'));
        assert_eq!(it(usage::LEFT_BRACKET, mods::ALTGR | mods::SHIFT), ch('{'));
        assert_eq!(it(usage::RIGHT_BRACKET, mods::ALTGR), ch(']'));
        assert_eq!(it(usage::A + 4, mods::ALTGR), ch('€'));
        assert_eq!(it(34, mods::ALTGR), ch('€'));
        assert_eq!(it(36, mods::SHIFT), ch('/'));
        assert_eq!(it(usage::PERIOD, mods::SHIFT), ch(':'));
        assert_eq!(it(usage::SLASH, 0), ch('-'));
        assert_eq!(it(usage::NON_US_BACKSLASH, mods::SHIFT), ch('>'));
        assert_eq!(it(32, mods::SHIFT), ch('£'));
        assert_eq!(it(usage::A, 0), ch('a'));
        // Caps Lock changes letters only.
        assert_eq!(it(usage::LEFT_BRACKET, mods::CAPS), ch('è'));
        assert_eq!(it(31, mods::ALTGR), None);
    }

    #[test]
    fn shortcuts_keep_the_us_keys() {
        assert_eq!(it(usage::A + 2, mods::CTRL), Some('c' as u32 | code::CTRL));
        assert_eq!(it(usage::A + 2, mods::CTRL | mods::SHIFT), Some('c' as u32 | code::CTRL));
        assert_eq!(it(usage::SPACE, mods::CTRL), Some(' ' as u32 | code::CTRL));
        assert_eq!(
            it(usage::SPACE, mods::CTRL | mods::SHIFT),
            Some(' ' as u32 | code::CTRL | code::SHIFT)
        );
        assert_eq!(it(usage::ESCAPE, mods::CTRL), Some(code::ESCAPE | code::CTRL));
        assert_eq!(it(usage::ESCAPE, 0), Some(code::ESCAPE));
        assert_eq!(us(usage::A + 21, mods::CTRL), Some('v' as u32 | code::CTRL));
    }

    #[test]
    fn set1_scancodes() {
        assert_eq!(set1_usage(0x10, false), Some(20)); // q
        assert_eq!(set1_usage(0x1e, false), Some(usage::A));
        assert_eq!(set1_usage(0x2c, false), Some(usage::Z));
        assert_eq!(set1_usage(0x32, false), Some(16)); // m
        assert_eq!(set1_usage(0x02, false), Some(usage::ONE));
        assert_eq!(set1_usage(0x0b, false), Some(39)); // 0
        assert_eq!(set1_usage(0x1a, false), Some(usage::LEFT_BRACKET));
        assert_eq!(set1_usage(0x56, false), Some(usage::NON_US_BACKSLASH));
        assert_eq!(set1_usage(0x3c, false), Some(usage::F2));
        assert_eq!(set1_usage(0x48, true), Some(usage::UP));
        assert_eq!(set1_usage(0x1c, true), Some(usage::KEYPAD_ENTER));
        assert_eq!(set1_usage(set1::LEFT_SHIFT, false), None);
        assert_eq!(set1_usage(set1::CTRL, false), None);
        // Every letter scancode maps to a different letter.
        let mut seen = [false; 26];
        for s in (0x10..=0x19).chain(0x1e..=0x26).chain(0x2c..=0x32) {
            let u = set1_usage(s, false).unwrap();
            assert!((usage::A..=usage::Z).contains(&u));
            assert!(!seen[(u - usage::A) as usize]);
            seen[(u - usage::A) as usize] = true;
        }
        assert!(seen.iter().all(|&s| s));
    }

    #[test]
    fn layout_codes() {
        assert_eq!(Layout::from_code("it"), Some(Layout::It));
        assert_eq!(Layout::Us.next(), Layout::It);
        assert_eq!(Layout::It.next(), Layout::Us);
        assert_eq!(Layout::from_index(1), Some(Layout::It));
        assert_eq!(Layout::from_index(2), None);
    }
}
