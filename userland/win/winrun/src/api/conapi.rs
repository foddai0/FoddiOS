//! KERNEL32.dll: the console screen buffer functions (attributes, cursor,
//! filling, reading and writing cells, scrolling, modes, the title), over
//! the screen buffer of `screen.rs`. Each follows Microsoft's public
//! documentation of the Win32 console API.
//!
//! Coordinates are `COORD` values passed by value: X in the low 16 bits,
//! Y in the next 16. Rectangles are `SMALL_RECT` (left, top, right,
//! bottom; inclusive), and cells `CHAR_INFO` (a UTF-16 unit or byte, then
//! a 16-bit attribute).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use alloc::vec::Vec;

use super::error;
use super::kernel32::{fail, store};
use crate::process::{self, STDERR, STDIN, STDOUT};
use crate::screen::{COLS, Cell, ROWS, Screen};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

super::exports! {
    FillConsoleOutputAttribute, FillConsoleOutputCharacterA, FillConsoleOutputCharacterW,
    GetConsoleCursorInfo, GetConsoleMode, GetConsoleScreenBufferInfo,
    GetConsoleScreenBufferInfoEx, GetConsoleTitleA, GetConsoleTitleW, GetConsoleWindow,
    GetLargestConsoleWindowSize, ReadConsoleOutputA, ReadConsoleOutputAttribute,
    ReadConsoleOutputCharacterA, ReadConsoleOutputCharacterW, ReadConsoleOutputW,
    ScrollConsoleScreenBufferA, ScrollConsoleScreenBufferW, SetConsoleActiveScreenBuffer,
    SetConsoleCursorInfo, SetConsoleCursorPosition, SetConsoleMode, SetConsoleScreenBufferSize,
    SetConsoleTextAttribute, SetConsoleTitleA, SetConsoleTitleW, SetConsoleWindowInfo,
    WriteConsoleOutputA, WriteConsoleOutputAttribute, WriteConsoleOutputCharacterA,
    WriteConsoleOutputCharacterW, WriteConsoleOutputW,
}

/// The screen buffer behind an output handle of the console.
fn output(handle: u64) -> Option<&'static mut Screen> {
    (handle == STDOUT || handle == STDERR).then(|| &mut process::get().console.screen)
}

/// The window is told about changes made by these functions. The log
/// line so far ends too: text written after them belongs elsewhere on the
/// screen.
fn changed() {
    let p = process::get();
    p.console.finish();
    if let Some(w) = crate::window::get() {
        w.show(&mut p.console.screen);
    }
}

fn coord(c: u32) -> (i32, i32) {
    (c as u16 as i16 as i32, (c >> 16) as u16 as i16 as i32)
}

fn pack(x: usize, y: usize) -> u32 {
    x as u32 | (y as u32) << 16
}

/// Reads a `SMALL_RECT`.
fn read_rect(p: *const i16) -> [i32; 4] {
    // SAFETY: the program passed a SMALL_RECT (four SHORTs).
    unsafe { core::array::from_fn(|i| p.add(i).read_unaligned() as i32) }
}

fn write_rect(p: *mut i16, r: [i32; 4]) {
    for (i, v) in r.iter().enumerate() {
        // SAFETY: the program passed a SMALL_RECT.
        unsafe { p.add(i).write_unaligned(*v as i16) };
    }
}

/// The byte a character becomes in the ANSI functions: UTF-8 is the
/// console code page, so characters beyond ASCII become '?' where one
/// byte must stand for them.
fn ansi_byte(c: char) -> u8 {
    if c.is_ascii() { c as u8 } else { b'?' }
}

fn utf16_unit(c: char) -> u16 {
    let mut buf = [0u16; 2];
    let units = c.encode_utf16(&mut buf);
    if units.len() == 1 { units[0] } else { 0xfffd }
}

// ---- Information -----------------------------------------------------------

/// `CONSOLE_SCREEN_BUFFER_INFO` (22 bytes): size, cursor, attributes,
/// window rectangle, largest window size.
extern "win64" fn GetConsoleScreenBufferInfo(handle: u64, info: *mut u8) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if info.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a CONSOLE_SCREEN_BUFFER_INFO.
    unsafe {
        let p = info as *mut u32;
        p.write_unaligned(pack(COLS, ROWS));
        p.add(1).write_unaligned(pack(s.cx, s.cy));
        (info.add(8) as *mut u16).write_unaligned(s.attr);
        write_rect(info.add(10) as *mut i16, [0, 0, COLS as i32 - 1, ROWS as i32 - 1]);
        (info.add(18) as *mut u32).write_unaligned(pack(COLS, ROWS));
    }
    TRUE
}

/// `CONSOLE_SCREEN_BUFFER_INFOEX` (96 bytes, `cbSize` first): the same,
/// plus the popup attributes, full-screen support and the colour table.
extern "win64" fn GetConsoleScreenBufferInfoEx(handle: u64, info: *mut u8) -> BOOL {
    if output(handle).is_none() {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    // SAFETY: the program passed a CONSOLE_SCREEN_BUFFER_INFOEX.
    unsafe {
        if info.is_null() || (info as *const u32).read_unaligned() != 96 {
            return fail(error::INVALID_PARAMETER, FALSE);
        }
        GetConsoleScreenBufferInfo(handle, info.add(4));
        (info.add(26) as *mut u16).write_unaligned(0xf5); // wPopupAttributes
        (info.add(28) as *mut u32).write_unaligned(0); // bFullscreenSupported
        for (i, &rgb) in crate::screen::PALETTE.iter().enumerate() {
            // COLORREF is 0x00BBGGRR.
            let bgr = (rgb & 0xff) << 16 | (rgb & 0xff00) | rgb >> 16;
            (info.add(32 + i * 4) as *mut u32).write_unaligned(bgr);
        }
    }
    TRUE
}

extern "win64" fn GetLargestConsoleWindowSize(_handle: u64) -> u32 {
    pack(COLS, ROWS)
}

/// The console window has no Win32 window handle of its own; programs
/// that only check for a console get a non-zero value.
extern "win64" fn GetConsoleWindow() -> u64 {
    if crate::window::get().is_some() { 0x10_0001 } else { 0 }
}

/// The buffer has the window's size; only that size is accepted.
extern "win64" fn SetConsoleScreenBufferSize(handle: u64, size: u32) -> BOOL {
    if output(handle).is_none() {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    if size == pack(COLS, ROWS) { TRUE } else { fail(error::INVALID_PARAMETER, FALSE) }
}

/// The window always shows the whole buffer.
extern "win64" fn SetConsoleWindowInfo(handle: u64, absolute: BOOL, rect: *const i16) -> BOOL {
    if output(handle).is_none() {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    let r = read_rect(rect);
    let whole = [0, 0, COLS as i32 - 1, ROWS as i32 - 1];
    if (absolute != 0 && r == whole) || (absolute == 0 && r == [0; 4]) {
        TRUE
    } else {
        fail(error::INVALID_PARAMETER, FALSE)
    }
}

/// There is one screen buffer, always active.
extern "win64" fn SetConsoleActiveScreenBuffer(handle: u64) -> BOOL {
    if output(handle).is_some() { TRUE } else { fail(error::INVALID_HANDLE, FALSE) }
}

// ---- Modes -----------------------------------------------------------------

pub(super) extern "win64" fn GetConsoleMode(handle: u64, mode: *mut u32) -> BOOL {
    let s = &process::get().console.screen;
    match handle {
        STDIN => store(mode, s.input_mode),
        STDOUT | STDERR => store(mode, s.output_mode),
        _ => return fail(error::INVALID_HANDLE, FALSE),
    }
    TRUE
}

/// Output modes take effect at once (processed output, wrapping, virtual
/// terminal processing, no automatic return). The input mode is kept and
/// reported; line input stays on until character input exists.
pub(super) extern "win64" fn SetConsoleMode(handle: u64, mode: u32) -> BOOL {
    let s = &mut process::get().console.screen;
    match handle {
        STDIN => {
            // ENABLE_ECHO_INPUT needs ENABLE_LINE_INPUT.
            if mode & 0x4 != 0 && mode & 0x2 == 0 {
                return fail(error::INVALID_PARAMETER, FALSE);
            }
            s.input_mode = mode;
        }
        STDOUT | STDERR => {
            if mode & !0x1f != 0 {
                return fail(error::INVALID_PARAMETER, FALSE);
            }
            s.output_mode = mode;
        }
        _ => return fail(error::INVALID_HANDLE, FALSE),
    }
    TRUE
}

// ---- Cursor and attributes -------------------------------------------------

extern "win64" fn SetConsoleTextAttribute(handle: u64, attr: u16) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    s.attr = attr;
    TRUE
}

extern "win64" fn SetConsoleCursorPosition(handle: u64, pos: u32) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(pos);
    if !(0..COLS as i32).contains(&x) || !(0..ROWS as i32).contains(&y) {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    s.set_cursor(x as usize, y as usize);
    changed();
    TRUE
}

/// `CONSOLE_CURSOR_INFO`: size (1–100) and visibility.
extern "win64" fn GetConsoleCursorInfo(handle: u64, info: *mut u32) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if info.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a CONSOLE_CURSOR_INFO (two DWORDs).
    unsafe {
        info.write_unaligned(s.cursor_size);
        info.add(1).write_unaligned(s.cursor_visible as u32);
    }
    TRUE
}

extern "win64" fn SetConsoleCursorInfo(handle: u64, info: *const u32) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if info.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a CONSOLE_CURSOR_INFO.
    let (size, visible) = unsafe { (info.read_unaligned(), info.add(1).read_unaligned()) };
    if !(1..=100).contains(&size) {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    s.cursor_size = size;
    s.cursor_visible = visible != 0;
    s.mark_cursor();
    changed();
    TRUE
}

// ---- Filling, writing and reading cells ------------------------------------

/// Common end of the cell functions: the count goes to the program and
/// the window is redrawn.
fn done(out: *mut u32, n: usize) -> BOOL {
    store(out, n as u32);
    changed();
    TRUE
}

extern "win64" fn FillConsoleOutputCharacterA(
    handle: u64,
    c: u8,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    FillConsoleOutputCharacterW(handle, char::from(c) as u16, n, at, written)
}

extern "win64" fn FillConsoleOutputCharacterW(
    handle: u64,
    c: u16,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(at);
    let c = char::from_u32(c as u32).unwrap_or(char::REPLACEMENT_CHARACTER);
    done(written, s.fill_chars(x, y, n as usize, c))
}

extern "win64" fn FillConsoleOutputAttribute(
    handle: u64,
    attr: u16,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(at);
    done(written, s.fill_attrs(x, y, n as usize, attr))
}

extern "win64" fn WriteConsoleOutputCharacterA(
    handle: u64,
    text: *const u8,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if text.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed `n` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(text, n as usize) };
    let chars: Vec<char> = match core::str::from_utf8(bytes) {
        Ok(t) => t.chars().collect(),
        Err(_) => bytes.iter().map(|&b| char::from(b)).collect(),
    };
    let (x, y) = coord(at);
    let used = s.write_chars(x, y, &chars);
    // The count is in bytes of the program's text.
    let bytes_used: usize = chars[..used].iter().map(|c| c.len_utf8()).sum();
    done(written, bytes_used.min(n as usize))
}

extern "win64" fn WriteConsoleOutputCharacterW(
    handle: u64,
    text: *const u16,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if text.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed `n` UTF-16 units.
    let units = unsafe { core::slice::from_raw_parts(text, n as usize) };
    let chars: Vec<char> = char::decode_utf16(units.iter().copied())
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect();
    let (x, y) = coord(at);
    let used = s.write_chars(x, y, &chars);
    let units_used: usize = chars[..used].iter().map(|c| c.len_utf16()).sum();
    done(written, units_used)
}

extern "win64" fn WriteConsoleOutputAttribute(
    handle: u64,
    attrs: *const u16,
    n: u32,
    at: u32,
    written: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if attrs.is_null() && n > 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed `n` attributes.
    let attrs = unsafe { core::slice::from_raw_parts(attrs, n as usize) };
    let (x, y) = coord(at);
    done(written, s.write_attrs(x, y, attrs))
}

extern "win64" fn ReadConsoleOutputCharacterA(
    handle: u64,
    out: *mut u8,
    n: u32,
    at: u32,
    read: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(at);
    let cells = s.read_cells(x, y, n as usize);
    for (i, cell) in cells.iter().enumerate() {
        // SAFETY: the program passed room for `n` bytes.
        unsafe { out.add(i).write(ansi_byte(cell.c)) };
    }
    store(read, cells.len() as u32);
    TRUE
}

extern "win64" fn ReadConsoleOutputCharacterW(
    handle: u64,
    out: *mut u16,
    n: u32,
    at: u32,
    read: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(at);
    let cells = s.read_cells(x, y, n as usize);
    for (i, cell) in cells.iter().enumerate() {
        // SAFETY: the program passed room for `n` UTF-16 units.
        unsafe { out.add(i).write(utf16_unit(cell.c)) };
    }
    store(read, cells.len() as u32);
    TRUE
}

extern "win64" fn ReadConsoleOutputAttribute(
    handle: u64,
    out: *mut u16,
    n: u32,
    at: u32,
    read: *mut u32,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    let (x, y) = coord(at);
    let cells = s.read_cells(x, y, n as usize);
    for (i, cell) in cells.iter().enumerate() {
        // SAFETY: the program passed room for `n` attributes.
        unsafe { out.add(i).write(cell.attr) };
    }
    store(read, cells.len() as u32);
    TRUE
}

/// The part of the buffer a `CHAR_INFO` transfer touches: `region` (in
/// buffer coordinates) clipped to the buffer and to what the program's
/// array of `size` cells holds from `origin` on. Returns the clipped
/// region and its top left corner in the array.
fn transfer_region(size: u32, origin: u32, region: [i32; 4]) -> Option<([i32; 4], (i32, i32))> {
    let (w, h) = coord(size);
    let (ox, oy) = coord(origin);
    if w <= 0 || h <= 0 || ox < 0 || oy < 0 || ox >= w || oy >= h {
        return None;
    }
    let mut r = region;
    r[2] = r[2].min(r[0] + (w - ox) - 1).min(COLS as i32 - 1);
    r[3] = r[3].min(r[1] + (h - oy) - 1).min(ROWS as i32 - 1);
    let (cx, cy) = (r[0].max(0) - r[0], r[1].max(0) - r[1]);
    r[0] = r[0].max(0);
    r[1] = r[1].max(0);
    (r[0] <= r[2] && r[1] <= r[3]).then_some((r, (ox + cx, oy + cy)))
}

fn write_output(
    handle: u64,
    cells: *const u32,
    size: u32,
    origin: u32,
    region: *mut i16,
    wide: bool,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if cells.is_null() || region.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let (w, _) = coord(size);
    let Some((r, (ax, ay))) = transfer_region(size, origin, read_rect(region)) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    for y in r[1]..=r[3] {
        for x in r[0]..=r[2] {
            let i = ((ay + y - r[1]) * w + ax + x - r[0]) as usize;
            // SAFETY: the program passed an array of `size` CHAR_INFOs.
            let v = unsafe { cells.add(i).read_unaligned() };
            let unit = if wide { v as u16 as u32 } else { v as u8 as u32 };
            let c = char::from_u32(unit).unwrap_or(char::REPLACEMENT_CHARACTER);
            s.set_cell(x as usize, y as usize, Cell { c, attr: (v >> 16) as u16 });
        }
    }
    write_rect(region, r);
    changed();
    TRUE
}

extern "win64" fn WriteConsoleOutputW(
    handle: u64,
    cells: *const u32,
    size: u32,
    origin: u32,
    region: *mut i16,
) -> BOOL {
    write_output(handle, cells, size, origin, region, true)
}

extern "win64" fn WriteConsoleOutputA(
    handle: u64,
    cells: *const u32,
    size: u32,
    origin: u32,
    region: *mut i16,
) -> BOOL {
    write_output(handle, cells, size, origin, region, false)
}

fn read_output(
    handle: u64,
    cells: *mut u32,
    size: u32,
    origin: u32,
    region: *mut i16,
    wide: bool,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if cells.is_null() || region.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let (w, _) = coord(size);
    let Some((r, (ax, ay))) = transfer_region(size, origin, read_rect(region)) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    for y in r[1]..=r[3] {
        for x in r[0]..=r[2] {
            let cell = s.cell(x as usize, y as usize);
            let unit = if wide { utf16_unit(cell.c) as u32 } else { ansi_byte(cell.c) as u32 };
            let i = ((ay + y - r[1]) * w + ax + x - r[0]) as usize;
            // SAFETY: the program passed an array of `size` CHAR_INFOs.
            unsafe { cells.add(i).write_unaligned(unit | (cell.attr as u32) << 16) };
        }
    }
    write_rect(region, r);
    TRUE
}

extern "win64" fn ReadConsoleOutputW(
    handle: u64,
    cells: *mut u32,
    size: u32,
    origin: u32,
    region: *mut i16,
) -> BOOL {
    read_output(handle, cells, size, origin, region, true)
}

extern "win64" fn ReadConsoleOutputA(
    handle: u64,
    cells: *mut u32,
    size: u32,
    origin: u32,
    region: *mut i16,
) -> BOOL {
    read_output(handle, cells, size, origin, region, false)
}

fn scroll(
    handle: u64,
    src: *const i16,
    clip: *const i16,
    dest: u32,
    fill: *const u32,
    wide: bool,
) -> BOOL {
    let Some(s) = output(handle) else { return fail(error::INVALID_HANDLE, FALSE) };
    if src.is_null() || fill.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let src = read_rect(src);
    let clip =
        if clip.is_null() { [0, 0, COLS as i32 - 1, ROWS as i32 - 1] } else { read_rect(clip) };
    // SAFETY: the program passed a CHAR_INFO.
    let v = unsafe { fill.read_unaligned() };
    let unit = if wide { v as u16 as u32 } else { v as u8 as u32 };
    let c = char::from_u32(unit).unwrap_or(' ');
    let (dx, dy) = coord(dest);
    s.scroll_rect(src, clip, dx, dy, Cell { c, attr: (v >> 16) as u16 });
    changed();
    TRUE
}

extern "win64" fn ScrollConsoleScreenBufferW(
    handle: u64,
    src: *const i16,
    clip: *const i16,
    dest: u32,
    fill: *const u32,
) -> BOOL {
    scroll(handle, src, clip, dest, fill, true)
}

extern "win64" fn ScrollConsoleScreenBufferA(
    handle: u64,
    src: *const i16,
    clip: *const i16,
    dest: u32,
    fill: *const u32,
) -> BOOL {
    scroll(handle, src, clip, dest, fill, false)
}

// ---- The title -------------------------------------------------------------

extern "win64" fn SetConsoleTitleW(title: *const u16) -> BOOL {
    if title.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes a NUL-terminated string.
    let t = unsafe { super::wstr(title) };
    process::get().console.screen.set_title(t);
    changed();
    TRUE
}

extern "win64" fn SetConsoleTitleA(title: *const u8) -> BOOL {
    if title.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes a NUL-terminated string.
    let t = unsafe { super::cstr(title) };
    let w: Vec<u16> = alloc::string::String::from_utf8_lossy(t).encode_utf16().collect();
    process::get().console.screen.set_title(&w);
    changed();
    TRUE
}

/// Copies the title, cut to fit and NUL-terminated; returns its length.
extern "win64" fn GetConsoleTitleW(out: *mut u16, size: u32) -> u32 {
    let t = process::get().console.screen.title();
    if out.is_null() || size == 0 {
        return t.len() as u32;
    }
    let n = t.len().min(size as usize - 1);
    // SAFETY: the program passed room for `size` UTF-16 units.
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), out, n);
        out.add(n).write(0);
    }
    t.len() as u32
}

extern "win64" fn GetConsoleTitleA(out: *mut u8, size: u32) -> u32 {
    let t = alloc::string::String::from_utf16_lossy(process::get().console.screen.title());
    if out.is_null() || size == 0 {
        return t.len() as u32;
    }
    let n = t.len().min(size as usize - 1);
    // SAFETY: the program passed room for `size` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(t.as_ptr(), out, n);
        out.add(n).write(0);
    }
    t.len() as u32
}
