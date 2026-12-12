//! The console window: what a Windows console program shows when it is
//! started from the desktop.
//!
//! A grid of 80 x 25 character cells drawn with a monospaced font. Output
//! scrolls up at the bottom; standard input reads lines typed into the
//! window (with echo and backspace, like the Windows console's line input
//! mode). Closing the window ends the program, as on Windows. When the
//! program ends by itself the window stays open with its exit code until
//! the user closes it or presses a key.
//!
//! Without a display capability (programs started by init) there is no
//! window: output goes to the serial log only and input is at its end.

use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::fmt::Write;

use foddi_gfx::font::Font;
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr};
use libfoddi::display::{
    Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface, key,
};
use libfoddi::ipc::Handle;
use libfoddi::println;

pub const COLS: usize = 80;
pub const ROWS: usize = 25;
const PAD: i32 = 12;
const LINE_H: i32 = 20;
const BACKGROUND: Color = Color::hex(0x141317);
const TEXT: Color = color::FOREGROUND;
const NOTE: Color = color::MUTED;
/// Exit code of a program whose console was closed or got Ctrl+C
/// (`STATUS_CONTROL_C_EXIT`).
pub const CONTROL_C_EXIT: u32 = 0xc000_013a;

static MONO: &[u8] = include_bytes!("../../../../assets/fonts/geist-mono-regular-14.ffnt");

#[derive(Clone, Copy, PartialEq, Eq)]
struct Cell {
    c: char,
    note: bool,
}

const BLANK: Cell = Cell { c: ' ', note: false };

pub struct Window {
    d: Display,
    s: Surface,
    font: Font,
    /// Horizontal advance of a cell in 1/64 pixel.
    advance: i32,
    width: i32,
    height: i32,
    cells: Vec<Cell>,
    cx: usize,
    cy: usize,
    /// Rows to present: first and one past the last.
    dirty: Option<(usize, usize)>,
    utf8: [u8; 4],
    utf8_len: usize,
    cursor: bool,
    note: bool,
    lang: Lang,
    /// The program name, for the log.
    name: String,
}

struct Global(UnsafeCell<Option<Window>>);

// SAFETY: winrun has a single thread.
unsafe impl Sync for Global {}

static WINDOW: Global = Global(UnsafeCell::new(None));

/// The console window, if the program has one.
pub fn get() -> Option<&'static mut Window> {
    // SAFETY: single-threaded; callers do not keep the reference across
    // calls that could take it again.
    unsafe { (*WINDOW.0.get()).as_mut() }
}

/// Opens the console window on the display behind `cap`, titled `title`.
pub fn open(cap: Handle, lang: Lang, title: &str) -> Result<(), i64> {
    let mut d = Display::connect(cap)?;
    let font = Font::parse(MONO);
    let advance = font.glyph('M').map_or(8 * 64, |g| g.advance);
    let width = 2 * PAD + (COLS as i32 * advance + 63) / 64;
    let height = 2 * PAD + ROWS as i32 * LINE_H;
    let s =
        d.create(width, height, PLACE_AUTO, PLACE_AUTO, LAYER_NORMAL | FLAG_DECORATED, title)?;
    let mut w = Window {
        d,
        s,
        font,
        advance,
        width,
        height,
        cells: alloc::vec![BLANK; COLS * ROWS],
        cx: 0,
        cy: 0,
        dirty: None,
        utf8: [0; 4],
        utf8_len: 0,
        cursor: false,
        note: false,
        lang,
        name: title.into(),
    };
    w.draw_rows(0, ROWS);
    let _ = w.d.present_all(&w.s);
    let _ = w.d.show(&w.s, true);
    // SAFETY: single-threaded, and nothing borrows the window yet.
    unsafe { *WINDOW.0.get() = Some(w) };
    println!("winrun: console window open ({COLS}x{ROWS})");
    Ok(())
}

impl Window {
    fn row_rect(&self, row: usize) -> Rect {
        Rect::new(0, PAD + row as i32 * LINE_H, self.width, LINE_H)
    }

    fn draw_rows(&mut self, first: usize, end: usize) {
        let (w, h) = (self.width, self.height);
        let mut c = Canvas::new(self.s.pixels(), w, h, w as usize);
        if first == 0 {
            c.fill_rect(Rect::new(0, 0, w, PAD), BACKGROUND);
        }
        if end == ROWS {
            c.fill_rect(Rect::new(0, h - PAD, w, PAD), BACKGROUND);
        }
        let baseline = (LINE_H + self.font.ascent - self.font.descent) / 2;
        for row in first..end {
            let y = PAD + row as i32 * LINE_H;
            c.fill_rect(Rect::new(0, y, w, LINE_H), BACKGROUND);
            for col in 0..COLS {
                let cell = self.cells[row * COLS + col];
                if cell.c == ' ' {
                    continue;
                }
                let x = PAD + (col as i32 * self.advance + 32) / 64;
                let mut buf = [0u8; 4];
                let colour = if cell.note { NOTE } else { TEXT };
                self.font.draw(&mut c, x, y + baseline, cell.c.encode_utf8(&mut buf), colour);
            }
            if self.cursor && row == self.cy && self.cx < COLS {
                let x = PAD + (self.cx as i32 * self.advance + 32) / 64;
                let cw = (self.advance + 63) / 64;
                c.fill_rect(Rect::new(x, y + LINE_H - 4, cw, 2), color::PRIMARY);
            }
        }
    }

    fn mark(&mut self, row: usize) {
        self.dirty = Some(match self.dirty {
            Some((a, b)) => (a.min(row), b.max(row + 1)),
            None => (row, row + 1),
        });
    }

    /// Draws and presents the rows that changed.
    fn present(&mut self) {
        let Some((first, end)) = self.dirty.take() else { return };
        self.draw_rows(first, end);
        let r = self.row_rect(first).union(&self.row_rect(end - 1));
        let r = if first == 0 { r.union(&Rect::new(0, 0, self.width, PAD)) } else { r };
        let _ = self.d.present(&self.s, r.x, r.y, r.w, r.h);
    }

    fn scroll(&mut self) {
        self.cells.copy_within(COLS.., 0);
        self.cells[(ROWS - 1) * COLS..].fill(BLANK);
        self.dirty = Some((0, ROWS));
    }

    fn newline(&mut self) {
        self.cx = 0;
        if self.cy + 1 == ROWS {
            self.scroll();
        } else {
            self.cy += 1;
        }
    }

    fn put(&mut self, c: char) {
        match c {
            '\n' => {
                self.mark(self.cy);
                self.newline();
            }
            '\r' => self.cx = 0,
            '\t' => {
                let next = (self.cx / 8 + 1) * 8;
                while self.cx < next.min(COLS) {
                    self.put(' ');
                }
            }
            '\u{8}' => self.cx = self.cx.saturating_sub(1),
            '\u{7}' => {}
            c => {
                if self.cx == COLS {
                    self.newline();
                }
                let c = if c.is_control() { '?' } else { c };
                self.cells[self.cy * COLS + self.cx] = Cell { c, note: self.note };
                self.mark(self.cy);
                self.cx += 1;
            }
        }
        self.mark(self.cy);
    }

    /// Shows bytes in the console code page (UTF-8; a byte that is not
    /// part of valid UTF-8 is shown as Latin-1).
    pub fn write(&mut self, bytes: &[u8]) {
        for &b in bytes {
            if self.utf8_len == 0 && b < 0x80 {
                self.put(b as char);
                continue;
            }
            self.utf8[self.utf8_len] = b;
            self.utf8_len += 1;
            match core::str::from_utf8(&self.utf8[..self.utf8_len]) {
                Ok(s) => {
                    let c = s.chars().next().unwrap_or('?');
                    self.utf8_len = 0;
                    self.put(c);
                }
                Err(e) if e.error_len().is_none() && self.utf8_len < 4 => {}
                Err(_) => {
                    let pending = self.utf8;
                    let n = core::mem::take(&mut self.utf8_len);
                    for &b in &pending[..n] {
                        self.put(char::from(b));
                    }
                }
            }
        }
        self.present();
        self.pump();
    }

    /// Handles events that arrived while the program runs: closing the
    /// window ends it.
    fn pump(&mut self) {
        while let Some(e) = self.d.next_event() {
            if e.is(EventKind::Close) {
                self.closed();
            }
        }
    }

    /// Reads a line typed by the user, with echo, ending with "\r\n" like
    /// the Windows console. `None` means end of input (Ctrl+Z, then Enter).
    pub fn read_line(&mut self) -> Option<Vec<u8>> {
        let mut line: Vec<char> = Vec::new();
        self.set_cursor(true);
        loop {
            // Other threads of the program run while this one waits for a
            // key (see `threads`).
            let d = &mut self.d;
            let Ok(_) = crate::threads::call_out(|| d.wait()) else { self.closed() };
            while let Some(e) = self.d.next_event() {
                if e.is(EventKind::Close) {
                    self.closed();
                }
                if !e.is(EventKind::Key) {
                    continue;
                }
                match e.code {
                    key::ENTER => {
                        self.set_cursor(false);
                        self.put('\n');
                        self.present();
                        if line.first() == Some(&'\u{1a}') {
                            return None;
                        }
                        let mut out: Vec<u8> = Vec::new();
                        let mut buf = [0u8; 4];
                        for c in &line {
                            out.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
                        }
                        out.extend_from_slice(b"\r\n");
                        return Some(out);
                    }
                    key::BACKSPACE => {
                        if let Some(c) = line.pop() {
                            let width = if c == '\u{1a}' { 2 } else { 1 };
                            for _ in 0..width {
                                self.erase_back();
                            }
                        }
                    }
                    code if code == key::CTRL | 'c' as u32 => {
                        self.write(b"^C\n");
                        self.closed();
                    }
                    code if code == key::CTRL | 'z' as u32 => {
                        line.push('\u{1a}');
                        self.write(b"^Z");
                    }
                    code => {
                        let Some(c) = char::from_u32(code) else { continue };
                        if c.is_control() || line.len() >= 1024 {
                            continue;
                        }
                        line.push(c);
                        self.put(c);
                    }
                }
                self.present();
            }
        }
    }

    /// Erases the character before the cursor (line editing).
    fn erase_back(&mut self) {
        if self.cx == 0 {
            if self.cy == 0 {
                return;
            }
            self.cy -= 1;
            self.cx = COLS;
        }
        self.cx -= 1;
        self.cells[self.cy * COLS + self.cx] = BLANK;
        self.mark(self.cy);
    }

    fn set_cursor(&mut self, on: bool) {
        self.cursor = on;
        self.mark(self.cy);
        self.present();
    }

    /// The user closed the window (or pressed Ctrl+C): the program ends at
    /// once, as on Windows. This does not touch the process state, which
    /// the caller may be using.
    fn closed(&self) -> ! {
        println!("winrun: console window closed while the program runs");
        println!("winrun: {} exited with code {CONTROL_C_EXIT}", self.name);
        libfoddi::syscall::exit(CONTROL_C_EXIT as i32)
    }

    /// The program ended by itself: shows its exit code and waits until
    /// the user closes the window or presses a key.
    pub fn ended(&mut self, code: u32) {
        let mut text = Text::<96>::new();
        let _ = write!(text, "[{} {code}]", tr(self.lang, "winrun.ended"));
        if self.cx > 0 {
            self.put('\n');
        }
        self.note = true;
        self.write(text.as_str().as_bytes());
        self.note = false;
        println!("winrun: console window waits to be closed");
        loop {
            let Ok(_) = self.d.wait() else { return };
            while let Some(e) = self.d.next_event() {
                if e.is(EventKind::Close) || e.is(EventKind::Key) {
                    println!("winrun: console window closed");
                    return;
                }
            }
        }
    }
}
