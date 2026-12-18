//! A simple text viewer: a second window that shows a text file, wrapped
//! to the window width, scrolled with the wheel or the arrow keys. Escape
//! or the close button hide it.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, tr};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, MENU_BAR_SPACE, PLACE_AUTO, Surface, TASKBAR_SPACE,
    TITLE_HEIGHT,
    key,
};
use libfoddi::fs::Mount;
use libfoddi::println;

const W: i32 = 720;
const H: i32 = 520;
const PAD: i32 = 24;
const LINE_H: i32 = 21;
/// Largest file shown (the rest is cut off).
const MAX_TEXT: usize = 64 * 1024;

static mut TEXT: [u8; MAX_TEXT] = [0; MAX_TEXT];

fn text_buf() -> &'static mut [u8; MAX_TEXT] {
    // SAFETY: the program is single-threaded and only the viewer uses the
    // buffer, through the one `Viewer`.
    unsafe { &mut *core::ptr::addr_of_mut!(TEXT) }
}

pub struct Viewer {
    lang: Lang,
    surface: Option<Surface>,
    pub visible: bool,
    len: usize,
    /// The file is not UTF-8 text.
    binary: bool,
    /// Cut off at `MAX_TEXT` bytes.
    cut: bool,
    /// First wrapped line shown.
    top: i32,
    lines: i32,
    /// Opens centred on the main screen instead of taking a place in the
    /// display server's cascade (Files started only to show one file).
    pub centred: bool,
    /// Window size.
    w: i32,
    h: i32,
}

/// The position that centres a `w` x `h` window on the main screen, below
/// the menu bar and above the taskbar.
pub fn centre(d: &Display, w: i32, h: i32) -> (i32, i32) {
    let (sw, sh) = (d.width as i32, d.height as i32);
    let x = ((sw - w) / 2).max(16);
    let y = ((sh - TASKBAR_SPACE - h) / 2).max(MENU_BAR_SPACE + TITLE_HEIGHT + 12);
    (x, y)
}

impl Viewer {
    pub const fn new(lang: Lang) -> Viewer {
        Viewer {
            lang,
            surface: None,
            centred: false,
            visible: false,
            len: 0,
            binary: false,
            cut: false,
            top: 0,
            lines: 0,
            w: W,
            h: H,
        }
    }

    /// The viewer window was maximized or restored: wraps the text again
    /// and shows it `w` x `h`.
    pub fn resize(&mut self, d: &mut Display, f: &Fonts, w: i32, h: i32) {
        let Some(mut s) = self.surface.take() else { return };
        let resized = d.resize(&mut s, w, h);
        self.surface = Some(s);
        if resized.is_err() {
            return;
        }
        (self.w, self.h) = (w, h);
        let mut lines = 0;
        self.each_line(f, |_, _| lines += 1);
        self.lines = lines;
        self.top = self.top.clamp(0, (lines - self.page() + 1).max(0));
        self.draw(f);
        if let Some(s) = self.surface.as_mut() {
            let _ = d.resized(s);
        }
        println!("files: viewer resized to {w}x{h}");
    }

    pub fn id(&self) -> Option<u32> {
        self.surface.as_ref().map(|s| s.id)
    }

    fn text(&self) -> &str {
        core::str::from_utf8(&text_buf()[..self.len]).unwrap_or("")
    }

    /// Calls `f(index, line)` for each wrapped line of the text.
    fn each_line(&self, f: &Fonts, mut visit: impl FnMut(i32, &str)) {
        let mut n = 0;
        for raw in self.text().split('\n') {
            let line = raw.strip_suffix('\r').unwrap_or(raw);
            if line.trim().is_empty() {
                visit(n, "");
                n += 1;
                continue;
            }
            f.regular14.wrap(line, self.w - 2 * PAD - 12, |part| {
                visit(n, part);
                n += 1;
            });
        }
    }

    fn page(&self) -> i32 {
        (self.h - 2 * PAD) / LINE_H
    }

    /// Opens `path` of `m` and shows it with `name` as the window title.
    pub fn open(
        &mut self,
        d: &mut Display,
        f: &Fonts,
        m: &mut Mount,
        path: &str,
        name: &str,
    ) -> Result<(), i64> {
        let file = m.open(path)?;
        let buf = text_buf();
        let mut done = 0usize;
        let result = loop {
            if done == MAX_TEXT {
                break Ok(());
            }
            match m.read(&file, done as u64, &mut buf[done..]) {
                Ok(0) => break Ok(()),
                Ok(n) => done += n,
                Err(e) => break Err(e),
            }
        };
        self.cut = file.size > done as u64;
        m.close(file);
        result?;
        // A cut may split a character: drop the partial tail.
        let mut len = done;
        while len > 0 && core::str::from_utf8(&buf[..len]).is_err() && done - len < 4 {
            len -= 1;
        }
        self.binary = core::str::from_utf8(&buf[..len]).is_err() || buf[..len].contains(&0);
        self.len = if self.binary { 0 } else { len };
        self.top = 0;
        let mut lines = 0;
        self.each_line(f, |_, _| lines += 1);
        self.lines = lines;

        if self.surface.is_none() {
            let (x, y) = if self.centred {
                centre(d, W, H)
            } else {
                (PLACE_AUTO, PLACE_AUTO)
            };
            let s = d.create(
                W,
                H,
                x,
                y,
                LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE,
                name,
            )?;
            self.surface = Some(s);
        } else if let Some(s) = &self.surface {
            d.set_title(s, name)?;
        }
        self.visible = true;
        self.redraw(d, f);
        if let Some(s) = &self.surface {
            d.show(s, true)?;
        }
        println!("files: viewing '{name}' ({done} bytes, {} lines)", self.lines);
        Ok(())
    }

    pub fn redraw(&mut self, d: &Display, f: &Fonts) {
        self.draw(f);
        if let Some(s) = &self.surface {
            let _ = d.present_all(s);
        }
    }

    fn draw(&mut self, f: &Fonts) {
        let (lang, binary, top, page, len, cut, lines) =
            (self.lang, self.binary, self.top, self.page(), self.len, self.cut, self.lines);
        let (w, h) = (self.w, self.h);
        let Some(s) = self.surface.as_mut() else { return };
        let mut c = Canvas::new(s.pixels(), w, h, w as usize);
        c.fill_rect(Rect::new(0, 0, w, h), color::canvas());
        if binary {
            let msg = tr(lang, "files.viewer.binary");
            f.regular14.draw_wrapped(
                &mut c,
                PAD,
                PAD + 16,
                w - 2 * PAD,
                LINE_H,
                msg,
                color::muted(),
            );
        } else {
            let text = core::str::from_utf8(&text_buf()[..len]).unwrap_or("");
            let mut n = 0;
            for raw in text.split('\n') {
                let line = raw.strip_suffix('\r').unwrap_or(raw);
                if n >= top + page {
                    break;
                }
                if line.trim().is_empty() {
                    n += 1;
                    continue;
                }
                f.regular14.wrap(line, w - 2 * PAD - 12, |part| {
                    if n >= top && n < top + page {
                        let y = PAD + 15 + (n - top) * LINE_H;
                        f.regular14.draw(&mut c, PAD, y, part, color::foreground());
                    }
                    n += 1;
                });
            }
            if cut && top + page >= lines {
                let y = PAD + 15 + (lines - top) * LINE_H;
                f.regular14.draw(&mut c, PAD, y, tr(lang, "files.viewer.cut"), color::muted());
            }
            // Scroll bar.
            if lines > page {
                let track = Rect::new(w - 10, 6, 4, h - 12);
                c.fill_round_rect(track, 2, color::separator());
                let h = (track.h * page / lines).max(24);
                let y = track.y + (track.h - h) * top.min(lines - page) / (lines - page).max(1);
                c.fill_round_rect(Rect::new(track.x, y, 4, h), 2, color::muted());
            }
        }
    }

    fn scroll_to(&mut self, top: i32) -> bool {
        let max = (self.lines - self.page() + 1).max(0);
        let top = top.clamp(0, max);
        core::mem::replace(&mut self.top, top) != top
    }

    /// Handles an event of the viewer window; returns true to redraw.
    pub fn event(&mut self, d: &Display, e: Event) -> bool {
        if e.is(EventKind::Close) || (e.is(EventKind::Key) && e.code == key::ESCAPE) {
            if let Some(s) = &self.surface {
                let _ = d.show(s, false);
            }
            self.visible = false;
            println!("files: viewer closed");
            return false;
        }
        if e.is(EventKind::Scroll) {
            let moved = self.scroll_to(self.top + 3 * e.code as i32);
            if moved {
                println!("files: viewer at line {} of {}", self.top + 1, self.lines);
            }
            return moved;
        }
        if e.is(EventKind::Key) {
            let page = self.page();
            let top = match key::plain(e.code) {
                key::UP => self.top - 1,
                key::DOWN => self.top + 1,
                key::PAGE_UP => self.top - page,
                key::PAGE_DOWN | 0x20 => self.top + page,
                key::HOME => 0,
                key::END => self.lines,
                _ => return false,
            };
            return self.scroll_to(top);
        }
        false
    }
}
