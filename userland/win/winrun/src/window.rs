//! The console window: what a Windows console program shows when it is
//! started from the desktop.
//!
//! The cells of the console's screen buffer (`screen.rs`, 80 x 25) drawn
//! with a monospaced font in the 16 console colours; standard input reads
//! lines typed into the window (with echo and backspace, like the Windows console's line input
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

use crate::screen::{
    COLS, COMMON_LVB_REVERSE_VIDEO, COMMON_LVB_UNDERSCORE, DEFAULT_ATTR, DEFAULT_OUTPUT_MODE,
    PALETTE, ROWS, Screen,
};

/// The attribute of winrun's own notes in the window (dark grey).
const NOTE_ATTR: u16 = 0x08;
const PAD: i32 = 12;
const LINE_H: i32 = 20;
const BACKGROUND: Color = Color::hex(0x141317);
/// Exit code of a program whose console was closed or got Ctrl+C
/// (`STATUS_CONTROL_C_EXIT`).
pub const CONTROL_C_EXIT: u32 = 0xc000_013a;

static MONO: &[u8] = include_bytes!("../../../../assets/fonts/geist-mono-regular-14.ffnt");

pub struct Window {
    d: Display,
    s: Surface,
    font: Font,
    /// Horizontal advance of a cell in 1/64 pixel.
    advance: i32,
    width: i32,
    height: i32,
    /// The cursor is shown while the program reads typed input.
    reading: bool,
    /// Keys typed and not read yet.
    typed: Vec<u32>,
    lang: Lang,
    /// The program name, for the log.
    name: String,
}

struct Global(UnsafeCell<Option<Window>>);

// SAFETY: winrun code runs under the winrun lock (see `threads`), one
// thread at a time.
unsafe impl Sync for Global {}

static WINDOW: Global = Global(UnsafeCell::new(None));

/// The console window, if the program has one.
pub fn get() -> Option<&'static mut Window> {
    // SAFETY: under the winrun lock; callers do not keep the reference
    // across calls that could take it again.
    unsafe { (*WINDOW.0.get()).as_mut() }
}

/// Opens the console window on the display behind `cap`, titled `title`,
/// showing `screen`.
pub fn open(cap: Handle, lang: Lang, title: &str, screen: &mut Screen) -> Result<(), i64> {
    let mut d = Display::connect(cap)?;
    foddi_gfx::theme::apply(d.appearance);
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
        reading: false,
        typed: Vec::new(),
        lang,
        name: title.into(),
    };
    screen.mark_all();
    w.draw(screen);
    let _ = w.d.present_all(&w.s);
    let _ = w.d.show(&w.s, true);
    // SAFETY: under the winrun lock, and nothing borrows the window yet.
    unsafe { *WINDOW.0.get() = Some(w) };
    println!("winrun: console window open ({COLS}x{ROWS})");
    Ok(())
}

/// The colour of console colour `index` in this window: the window's own
/// background, text and note colours for black, grey and dark grey (a
/// console stays dark in both modes, ADR-0031), the
/// Windows console's colours for the others.
fn colour(index: u16) -> Color {
    match index & 0xf {
        0 => BACKGROUND,
        7 => Color::hex(0xf2f1f4),
        8 => Color::hex(0x9d9ba3),
        i => Color::hex(PALETTE[i as usize]),
    }
}

/// The left edge of column `col`, for a cell advance in 1/64 pixel.
fn col_x(advance: i32, col: usize) -> i32 {
    PAD + (col as i32 * advance + 32) / 64
}

impl Window {
    fn row_rect(&self, row: usize) -> Rect {
        Rect::new(0, PAD + row as i32 * LINE_H, self.width, LINE_H)
    }

    /// Draws the rows of `screen` that changed and returns their area.
    fn draw(&mut self, screen: &mut Screen) -> Option<Rect> {
        let (first, end) = screen.take_dirty()?;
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
                let cell = screen.cell(col, row);
                let (mut fg, mut bg) = (cell.attr & 0xf, cell.attr >> 4 & 0xf);
                if cell.attr & COMMON_LVB_REVERSE_VIDEO != 0 {
                    core::mem::swap(&mut fg, &mut bg);
                }
                let x = col_x(self.advance, col);
                let cw = col_x(self.advance, col + 1) - x;
                if bg != 0 {
                    c.fill_rect(Rect::new(x, y, cw, LINE_H), colour(bg));
                }
                if cell.attr & COMMON_LVB_UNDERSCORE != 0 {
                    c.fill_rect(Rect::new(x, y + LINE_H - 3, cw, 1), colour(fg));
                }
                if cell.c == ' ' {
                    continue;
                }
                let mut buf = [0u8; 4];
                self.font.draw(&mut c, x, y + baseline, cell.c.encode_utf8(&mut buf), colour(fg));
            }
            if self.reading && screen.cursor_visible && row == screen.cy {
                let x = col_x(self.advance, screen.cx);
                let cw = (self.advance + 63) / 64;
                c.fill_rect(Rect::new(x, y + LINE_H - 4, cw, 2), color::primary());
            }
        }
        let r = self.row_rect(first).union(&self.row_rect(end - 1));
        Some(if first == 0 { r.union(&Rect::new(0, 0, self.width, PAD)) } else { r })
    }

    /// Draws and presents what changed in `screen`, then handles events
    /// that arrived while the program runs (closing the window ends it).
    pub fn show(&mut self, screen: &mut Screen) {
        self.present(screen);
        self.pump();
    }

    fn present(&mut self, screen: &mut Screen) {
        if let Some(r) = self.draw(screen) {
            let _ = self.d.present(&self.s, r.x, r.y, r.w, r.h);
        }
        if core::mem::take(&mut screen.title_changed) {
            let title = String::from_utf16_lossy(screen.title());
            let _ = self.d.set_title(&self.s, &title);
        }
    }

    /// Reads the display's events: keys are kept for [`Window::keys`],
    /// closing the window ends the program.
    fn pump(&mut self) {
        while let Some(e) = self.d.next_event() {
            if e.is(EventKind::Close) {
                self.closed();
            }
            if e.is(EventKind::Key) && self.typed.len() < 256 {
                self.typed.push(e.code);
            }
        }
    }

    /// The keys typed since the last call (display key codes). With
    /// `block`, waits for at least one, showing the cursor meanwhile.
    pub fn keys(&mut self, screen: &mut Screen, block: bool) -> Vec<u32> {
        self.pump();
        if block && self.typed.is_empty() {
            self.set_reading(screen, true);
            while self.typed.is_empty() {
                // Other threads of the program run while this one waits
                // for a key (see `threads`).
                let d = &mut self.d;
                let Ok(_) = crate::threads::call_out(|| d.wait()) else { self.closed() };
                self.pump();
            }
            self.set_reading(screen, false);
        }
        core::mem::take(&mut self.typed)
    }

    fn set_reading(&mut self, screen: &mut Screen, on: bool) {
        self.reading = on;
        screen.mark_cursor();
        self.present(screen);
    }

    /// The user closed the window (or pressed Ctrl+C): the program ends at
    /// once, as on Windows. This does not touch the process state, which
    /// the caller may be using.
    pub fn closed(&self) -> ! {
        println!("winrun: console window closed while the program runs");
        println!("winrun: {} exited with code {CONTROL_C_EXIT}", self.name);
        crate::files::detach_all();
        libfoddi::syscall::exit(CONTROL_C_EXIT as i32)
    }

    /// A message box of the console window's own, for a console program
    /// (its user32 windows have no display): a decorated window with the
    /// text and an OK button, shown until the user presses Enter, Escape
    /// or OK, or closes it (ADR-0087).
    pub fn dialog(&mut self, title: &str, text: &str) {
        use foddi_gfx::ui::{self, ButtonKind, State};
        let font = crate::gdi::face(crate::gdi::DEFAULT_FACE);
        let lines: Vec<&str> = text.split('\n').collect();
        let ok = tr(self.lang, "winrun.ok");
        let (pad, bh, lh) = (20, 30, font.line_height + 2);
        let bw = ui::button_width(font, ok).max(88);
        let text_w = lines.iter().map(|l| font.width(l)).max().unwrap_or(0);
        let w = (text_w + 2 * pad).clamp(300, 900);
        let h = pad + lines.len() as i32 * lh + pad + bh + pad;
        let flags = LAYER_NORMAL | FLAG_DECORATED;
        let Ok(mut s) = self.d.create(w, h, PLACE_AUTO, PLACE_AUTO, flags, title) else { return };
        let button = Rect::new(w - pad - bw, h - pad - bh, bw, bh);
        {
            let mut c = Canvas::new(s.pixels(), w, h, w as usize);
            c.fill_rect(Rect::new(0, 0, w, h), color::surface());
            for (i, l) in lines.iter().enumerate() {
                let y = pad + i as i32 * lh + font.ascent;
                font.draw(&mut c, pad, y, l, color::foreground());
            }
            ui::button(&mut c, font, button, ok, ButtonKind::Primary, State::Normal);
        }
        let _ = self.d.present_all(&s);
        let _ = self.d.show(&s, true);
        println!("winrun: console dialog '{title}'");
        'wait: while self.d.wait().is_ok() {
            while let Some(e) = self.d.next_event() {
                if e.surface != s.id {
                    continue;
                }
                let key = e.is(EventKind::Key) && matches!(e.code, key::ENTER | key::ESCAPE);
                let click = e.is(EventKind::ButtonUp) && button.contains(e.x, e.y);
                if key || click || e.is(EventKind::Close) {
                    break 'wait;
                }
            }
        }
        let _ = self.d.destroy(s);
    }

    /// The program ended by itself: shows its exit code and waits until
    /// the user closes the window or presses a key.
    pub fn ended(&mut self, screen: &mut Screen, code: u32) {
        let mut text = Text::<96>::new();
        let _ = write!(text, "[{} {code}]", tr(self.lang, "winrun.ended"));
        screen.output_mode = DEFAULT_OUTPUT_MODE;
        if screen.cx > 0 {
            screen.put('\n');
        }
        screen.attr = NOTE_ATTR;
        screen.write(text.as_str().as_bytes());
        screen.attr = DEFAULT_ATTR;
        self.present(screen);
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
