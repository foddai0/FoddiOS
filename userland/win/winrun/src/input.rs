//! The console's input buffer: key events, as `ReadConsoleInput` reports
//! them, and console control events (Ctrl+C).
//!
//! Keys typed into the console window become pairs of key-down and key-up
//! records (the display server reports presses only) with the Windows
//! virtual-key code, the scan code of the key on a PC keyboard (set 1),
//! the character and the control key state. Programs can add records
//! themselves with `WriteConsoleInput`. Line input (`console.rs`), the
//! character reads, `ReadConsoleInput` and the C runtime's `_getch` all
//! take from this one buffer.
//!
//! With `ENABLE_PROCESSED_INPUT`, Ctrl+C is not put in the buffer: it is a
//! control event, handed to the handlers registered with
//! `SetConsoleCtrlHandler`, newest first, each on a thread of its own as
//! on Windows, until one returns TRUE. When none does, the program ends
//! with `STATUS_CONTROL_C_EXIT`.

use alloc::collections::VecDeque;
use alloc::vec::Vec;

use crate::user::{translate_key, vk};
use libfoddi::display::key;

// Control key state bits of a key record.
pub const SHIFT_PRESSED: u32 = 0x10;
pub const LEFT_CTRL_PRESSED: u32 = 0x08;
pub const ENHANCED_KEY: u32 = 0x100;

pub const ENABLE_PROCESSED_INPUT: u32 = 0x1;
pub const ENABLE_LINE_INPUT: u32 = 0x2;
pub const ENABLE_ECHO_INPUT: u32 = 0x4;

pub const CTRL_C_EVENT: u32 = 0;
pub const CTRL_BREAK_EVENT: u32 = 1;

/// The most records kept; older typed keys are dropped beyond it.
const MAX_RECORDS: usize = 1024;

/// A `KEY_EVENT_RECORD`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct KeyRecord {
    pub down: bool,
    pub repeat: u16,
    pub vk: u16,
    pub scan: u16,
    /// The UTF-16 character, 0 for keys that type none.
    pub ch: u16,
    pub state: u32,
}

impl KeyRecord {
    /// Whether the record is an extended key (arrows and the navigation
    /// block), reported by `_getch` as 0xE0 and a scan code.
    pub fn enhanced(&self) -> bool {
        self.state & ENHANCED_KEY != 0
    }
}

pub struct Input {
    pub records: VecDeque<KeyRecord>,
    /// Handlers from `SetConsoleCtrlHandler`, oldest first.
    pub handlers: Vec<u64>,
    /// `SetConsoleCtrlHandler(NULL, TRUE)`: Ctrl+C is ignored.
    pub ignore_ctrl_c: bool,
    /// A Ctrl+C arrived and its handlers have not run yet.
    pub ctrl_c: bool,
}

impl Input {
    pub const fn new() -> Input {
        Input {
            records: VecDeque::new(),
            handlers: Vec::new(),
            ignore_ctrl_c: false,
            ctrl_c: false,
        }
    }

    pub fn push(&mut self, r: KeyRecord) {
        if self.records.len() >= MAX_RECORDS {
            self.records.pop_front();
        }
        self.records.push_back(r);
    }

    /// Adds a key typed in the window (a display key code). `processed`:
    /// Ctrl+C is a control event, not a key.
    pub fn typed(&mut self, code: u32, processed: bool) {
        if code == key::CTRL | 'c' as u32 && processed {
            if !self.ignore_ctrl_c {
                self.ctrl_c = true;
            }
            return;
        }
        let Some(down) = record(code) else { return };
        self.push(down);
        self.push(KeyRecord { down: false, ..down });
    }

    /// Takes the next key-down record that types a character (key-up
    /// records and keys without a character are dropped on the way).
    pub fn next_char(&mut self) -> Option<char> {
        while let Some(r) = self.records.pop_front() {
            if r.down && r.ch != 0 {
                return Some(char::from_u32(r.ch as u32).unwrap_or(char::REPLACEMENT_CHARACTER));
            }
        }
        None
    }
}

/// The key record of a key press from the display server.
pub fn record(code: u32) -> Option<KeyRecord> {
    let (vk, ch) = translate_key(code);
    if vk == 0 {
        return None;
    }
    let base = code & !(key::SHIFT | key::CTRL);
    let mut state = 0;
    if code & key::SHIFT != 0 || ch.is_some_and(|c| c.is_ascii_uppercase()) {
        state |= SHIFT_PRESSED;
    }
    if code & key::CTRL != 0 {
        state |= LEFT_CTRL_PRESSED;
    }
    if (key::LEFT..=key::PAGE_DOWN).contains(&base) {
        state |= ENHANCED_KEY;
    }
    let ch = match ch {
        // The console reports Enter as a carriage return.
        Some(c) => {
            let mut buf = [0u16; 2];
            let units = c.encode_utf16(&mut buf);
            if units.len() == 1 { units[0] } else { 0 }
        }
        None => 0,
    };
    Some(KeyRecord { down: true, repeat: 1, vk: vk as u16, scan: scan_code(vk), ch, state })
}

/// The scan code (set 1) of a virtual key on a US PC keyboard.
fn scan_code(v: u32) -> u16 {
    const LETTERS: &[u8; 26] = &[
        0x1e, 0x30, 0x2e, 0x20, 0x12, 0x21, 0x22, 0x23, 0x17, 0x24, 0x25, 0x26, 0x32, 0x31, 0x18,
        0x19, 0x10, 0x13, 0x1f, 0x14, 0x16, 0x2f, 0x11, 0x2d, 0x15, 0x2c,
    ];
    match v {
        0x41..=0x5a => LETTERS[(v - 0x41) as usize] as u16,
        0x31..=0x39 => (v - 0x31 + 2) as u16,
        0x30 => 0x0b,
        vk::RETURN => 0x1c,
        vk::ESCAPE => 0x01,
        vk::BACK => 0x0e,
        vk::TAB => 0x0f,
        vk::SPACE => 0x39,
        vk::UP => 0x48,
        vk::DOWN => 0x50,
        vk::LEFT => 0x4b,
        vk::RIGHT => 0x4d,
        vk::HOME => 0x47,
        vk::END => 0x4f,
        vk::PRIOR => 0x49,
        vk::NEXT => 0x51,
        vk::DELETE => 0x53,
        vk::F2 => 0x3c,
        _ => 0,
    }
}
