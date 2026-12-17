//! The console input and output functions of the C runtimes (`conio.h`):
//! `_getch`, `_getwch`, `_getche`, `_kbhit`, `_ungetch`, `_cputs`, as
//! documented for msvcrt and the UCRT. They read key records straight from
//! the console's input buffer (`input.rs`), without line editing or echo,
//! and with Ctrl+C read as a character.

#![allow(non_snake_case)]

use super::cstr;
use crate::process;

/// `EOF` and `WEOF`.
const EOF: i32 = -1;
const WEOF: i32 = 0xffff;

/// The character `_ungetch` pushed back, or the scan code that follows the
/// 0xE0 of an extended key; -1 when none.
static PENDING: super::msvcrt::Global<i32> = super::msvcrt::Global::new(-1);

fn pending() -> &'static mut i32 {
    // SAFETY: winrun touches it under the winrun lock.
    unsafe { &mut *PENDING.ptr() }
}

/// The next key as `_getch` reports it: its character, or 0xE0 for an
/// extended key without one (the scan code comes next). Waits for a key;
/// `None` without a console window and with nothing in the buffer.
fn next_key() -> Option<i32> {
    let p = pending();
    if *p >= 0 {
        let v = *p;
        *p = -1;
        return Some(v);
    }
    let c = &mut process::get().console;
    let mode = c.screen.input_mode;
    c.screen.input_mode &= !crate::input::ENABLE_PROCESSED_INPUT;
    let result = loop {
        if let Some(r) = c.keys.records.pop_front() {
            if !r.down {
                continue;
            }
            if r.ch != 0 {
                break Some(r.ch as i32);
            }
            if r.scan != 0 && (r.enhanced() || r.vk >= 0x70) {
                *pending() = r.scan as i32;
                break Some(0xe0);
            }
            continue;
        }
        if !c.gather(true) {
            break None;
        }
    };
    c.screen.input_mode = mode;
    result
}

pub(super) extern "win64" fn _getch() -> i32 {
    next_key().map_or(EOF, |v| if v > 0xff && v != 0xe0 { b'?' as i32 } else { v })
}

pub(super) extern "win64" fn _getwch() -> i32 {
    next_key().unwrap_or(WEOF)
}

fn echo(v: i32) {
    if let Some(ch) = char::from_u32(v as u32).filter(|c| !c.is_control() || *c == '\r') {
        let mut buf = [0u8; 4];
        process::get().console.write(ch.encode_utf8(&mut buf).as_bytes());
    }
}

pub(super) extern "win64" fn _getche() -> i32 {
    let v = _getch();
    if v != EOF && v != 0xe0 {
        echo(v);
    }
    v
}

pub(super) extern "win64" fn _getwche() -> i32 {
    let v = _getwch();
    if v != WEOF && v != 0xe0 {
        echo(v);
    }
    v
}

/// Non-zero when a key is waiting to be read.
pub(super) extern "win64" fn _kbhit() -> i32 {
    if *pending() >= 0 {
        return 1;
    }
    let c = &mut process::get().console;
    c.gather(false);
    // Key-up records and keys that `_getch` skips do not count.
    while let Some(r) = c.keys.records.front() {
        if r.down && (r.ch != 0 || (r.scan != 0 && (r.enhanced() || r.vk >= 0x70))) {
            return 1;
        }
        c.keys.records.pop_front();
    }
    0
}

pub(super) extern "win64" fn _ungetch(ch: i32) -> i32 {
    let p = pending();
    if *p >= 0 || ch == EOF {
        return EOF;
    }
    *p = ch & 0xff;
    ch & 0xff
}

pub(super) extern "win64" fn _ungetwch(ch: i32) -> i32 {
    let p = pending();
    if *p >= 0 || ch == WEOF {
        return WEOF;
    }
    *p = ch & 0xffff;
    ch & 0xffff
}

/// Writes a string to the console, without a line end.
pub(super) extern "win64" fn _cputs(s: *const u8) -> i32 {
    if s.is_null() {
        return -1;
    }
    // SAFETY: the program passes a NUL-terminated string.
    let text = unsafe { cstr(s) };
    process::get().console.write(text);
    0
}
