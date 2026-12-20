//! The graphics card page (About > Graphics card, ADR-0049): an NVIDIA
//! card and the firmware it needs.
//!
//! FoddiOS does not include NVIDIA's GSP firmware. The page explains that
//! and offers to show NVIDIA's licence: only that button makes the driver
//! contact gitlab.com. The licence is shown whole, as downloaded (in
//! English, whatever the language of the system), with Decline and
//! Accept; Accept works only once the text has been scrolled to its end,
//! and it sends the SHA-256 of the bytes shown, which the driver checks
//! against the pinned licence before it downloads anything. Only this
//! page holds the driver's capability: neither Claude nor any other
//! program can accept the licence for the user.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_crypto::hash::{Hash, Sha256};
use foddi_gfx::font::Font;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr, tr_fmt};
use foddi_nvgpu::Chip;
use libfoddi::gpu::{Gpu, LICENCE_MAX, State as GpuState, Status};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::EPIPE;

/// The NVIDIA driver's endpoint (SEND and GRANT: the licence buffer goes
/// with a call).
pub const GPU: Handle = 11;
/// Where the licence text is copied.
const LICENCE_BUF: u64 = 0x2300_0000;

/// The card on the About page (below the facts) and its button.
pub const ABOUT_CARD: Rect = Rect::new(CONTENT_X, 384, CONTENT_W, 76);
const CHIP_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 72);
const BODY: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, 190);
/// The licence text, its scroll bar, the note below it and the buttons.
const TEXT_BOX: Rect = Rect::new(CONTENT_X, 194, CONTENT_W, 296);
const LINE_H: i32 = 18;
const VISIBLE: usize = ((TEXT_BOX.h - 20) / LINE_H) as usize;
const TEXT_W: i32 = TEXT_BOX.w - 52;
const NOTE_Y: i32 = TEXT_BOX.y + TEXT_BOX.h + 22;
const BUTTON_Y: i32 = 566;

pub struct Page {
    gpu: Gpu,
    /// The driver's last answer: `None` before the first, `Err(EPIPE)`
    /// when there is no NVIDIA card.
    pub status: Option<Result<Status, i64>>,
    /// The licence text's length in the buffer (0: not read yet), its
    /// SHA-256, how many lines it takes and the first line shown.
    text_len: usize,
    digest: [u8; 32],
    lines: usize,
    pub scroll: usize,
    /// The user has scrolled to the end of the text.
    seen_end: bool,
}

impl Page {
    pub const fn new() -> Page {
        Page {
            gpu: Gpu::new(GPU),
            status: None,
            text_len: 0,
            digest: [0; 32],
            lines: 0,
            scroll: 0,
            seen_end: false,
        }
    }

    /// The status, when the driver answers (there is a card).
    pub fn card(&self) -> Option<Status> {
        self.status.and_then(|s| s.ok())
    }

    pub fn reload(&mut self) {
        self.status = Some(self.gpu.status());
    }

    /// True while the driver downloads (the page polls then).
    pub fn busy(&self) -> bool {
        self.card()
            .is_some_and(|s| matches!(s.state, GpuState::FetchingLicence | GpuState::Downloading))
    }

    fn text(&self) -> &str {
        if self.text_len == 0 {
            return "";
        }
        // SAFETY: LICENCE_BUF is mapped with LICENCE_MAX bytes (read_text)
        // before text_len is set, and the driver wrote text_len <=
        // LICENCE_MAX bytes there; Settings has one thread.
        let bytes = unsafe { core::slice::from_raw_parts(LICENCE_BUF as *const u8, self.text_len) };
        core::str::from_utf8(bytes).unwrap_or("")
    }

    /// Copies the licence from the driver, once it has downloaded it.
    fn read_text(&mut self, font: &Font) {
        if self.text_len != 0 {
            return;
        }
        let Ok(mem) = ipc::mem_create(LICENCE_MAX as u64) else { return };
        if ipc::mem_map(mem, LICENCE_BUF).is_err() {
            let _ = ipc::cap_close(mem);
            return;
        }
        // The object goes to the driver with the call; the mapping stays.
        match self.gpu.read_licence(mem) {
            Ok(n) if n > 0 && n <= LICENCE_MAX => {
                self.text_len = n;
                if self.text().is_empty() {
                    println!("settings: graphics: the licence is not text");
                    self.text_len = 0;
                    return;
                }
            }
            _ => {
                let _ = ipc::mem_unmap(LICENCE_BUF);
                return;
            }
        }
        let mut h = Sha256::new();
        h.update(self.text().as_bytes());
        h.finish(&mut self.digest);
        let mut lines = 0;
        each_line(font, self.text(), |_| lines += 1);
        self.lines = lines;
        self.scroll = 0;
        self.seen_end = lines <= VISIBLE;
        println!("settings: graphics: licence shown ({} bytes, {lines} lines)", self.text_len);
    }

    /// Wheel on the licence text.
    pub fn scroll_by(&mut self, delta: i32) -> bool {
        if !self.showing() {
            return false;
        }
        let max = self.lines.saturating_sub(VISIBLE);
        let to = (self.scroll as i32 + 3 * delta).clamp(0, max as i32) as usize;
        if to >= max {
            self.seen_end = true;
        }
        core::mem::replace(&mut self.scroll, to) != to
    }

    /// The licence text is on screen.
    fn showing(&self) -> bool {
        self.text_len != 0 && self.card().is_some_and(|s| s.state == GpuState::Licence)
    }

    /// Accept can be pressed.
    fn can_accept(&self) -> bool {
        self.showing() && self.seen_end
    }
}

/// Calls `f` with each line of `text` as drawn: its own lines, each
/// wrapped at the box's width (an empty line stays one).
fn each_line<'t>(font: &Font, text: &'t str, mut f: impl FnMut(&'t str)) {
    for line in text.lines() {
        if line.trim().is_empty() {
            f("");
        } else {
            font.wrap(line, TEXT_W, &mut f);
        }
    }
}

fn accept_rect(f: &Font, l: foddi_locale::Lang) -> Rect {
    let w = ui::button_width(f, tr(l, "settings.gpu.accept"));
    Rect::new(CONTENT_X + CONTENT_W - w, BUTTON_Y, w, 34)
}

fn decline_rect(f: &Font, l: foddi_locale::Lang) -> Rect {
    let a = accept_rect(f, l);
    let w = ui::button_width(f, tr(l, "settings.gpu.decline"));
    Rect::new(a.x - 12 - w, BUTTON_Y, w, 34)
}

fn show_rect(f: &Font, l: foddi_locale::Lang) -> Rect {
    let w = ui::button_width(f, tr(l, "settings.gpu.show"));
    Rect::new(BODY.right() - 20 - w, BODY.bottom() - 20 - 34, w, 34)
}

pub fn about_button(f: &Font, l: foddi_locale::Lang) -> Rect {
    let w = ui::button_width(f, tr(l, "settings.gpu.open"));
    Rect::new(ABOUT_CARD.right() - 20 - w, ABOUT_CARD.y + (ABOUT_CARD.h - 34) / 2, w, 34)
}

/// "NVIDIA GA104 (Ampere)".
fn chip_name(s: &Status) -> Text<48> {
    let mut t = Text::<48>::new();
    match Chip::decode(s.boot0, s.boot42) {
        Some(chip) => {
            let _ = write!(t, "NVIDIA {} ({})", chip.name().unwrap_or("?"), chip.family.name());
        }
        None => {
            let _ = t.write_str("NVIDIA");
        }
    }
    t
}

/// Megabytes, rounded up, for the notes.
fn mb(bytes: u64) -> Text<16> {
    let mut t = Text::<16>::new();
    let _ = write!(t, "{}", bytes.div_ceil(1_000_000));
    t
}

impl Settings<'_> {
    /// The state line of the card.
    fn gpu_state_key(s: &Status) -> &'static str {
        match s.state {
            GpuState::Unsupported => "settings.gpu.unsupported",
            GpuState::NeedsLicence | GpuState::Licence => "settings.gpu.needs",
            GpuState::FetchingLicence => "settings.gpu.fetching",
            GpuState::Declined => "settings.gpu.declined",
            GpuState::Downloading => "settings.gpu.downloading",
            GpuState::Ready => "settings.gpu.ready",
            GpuState::Failed => "settings.gpu.failed",
        }
    }

    /// The card on the About page; nothing without an NVIDIA card.
    pub fn draw_about_gpu(&self, c: &mut Canvas) {
        let Some(s) = self.gpu.card() else { return };
        let f = self.f;
        let l = self.lang;
        let r = ABOUT_CARD;
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 18, r.y + 22, icons::MONITOR, true);
        let name = chip_name(&s);
        f.medium14.draw(c, r.x + 66, r.y + 32, name.as_str(), color::foreground());
        f.regular14.draw(c, r.x + 66, r.y + 54, tr(l, Self::gpu_state_key(&s)), color::muted());
        ui::button(
            c,
            &f.medium14,
            about_button(&f.medium14, l),
            tr(l, "settings.gpu.open"),
            ButtonKind::Secondary,
            self.state(Target::AboutGpu),
        );
    }

    pub fn draw_graphics(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.gpu"));
        let s = match self.gpu.status {
            Some(Ok(s)) => s,
            Some(Err(EPIPE)) | None => {
                let r = CHIP_CARD;
                Self::card(c, r, State::Normal);
                f.regular14.draw_centered_v(
                    c,
                    r.x + 20,
                    r.y,
                    r.h,
                    tr(l, "settings.gpu.none"),
                    color::muted(),
                );
                return;
            }
            Some(Err(_)) => return,
        };
        let r = CHIP_CARD;
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 18, r.y + 20, icons::MONITOR, true);
        let name = chip_name(&s);
        f.medium14.draw(c, r.x + 66, r.y + 30, name.as_str(), color::foreground());
        let state_color = match s.state {
            GpuState::Ready => color::success(),
            GpuState::Failed => color::danger(),
            _ => color::muted(),
        };
        f.regular14.draw(c, r.x + 66, r.y + 52, tr(l, Self::gpu_state_key(&s)), state_color);

        match s.state {
            GpuState::Licence if self.gpu.text_len != 0 => self.draw_licence(c, &s),
            GpuState::Downloading => {
                let r = BODY;
                Self::card(c, r, State::Normal);
                let mut done = [0u8; 64];
                let text = tr_fmt(l, "settings.gpu.progress", mb(s.total).as_str(), &mut done);
                f.regular14.draw(c, r.x + 20, r.y + 34, text, color::foreground());
                let track = Rect::new(r.x + 20, r.y + 56, r.w - 40, 8);
                c.fill_round_rect(track, 4, color::nav_fill());
                let w = (track.w as u64 * s.done).checked_div(s.total).unwrap_or(0) as i32;
                if w > 0 {
                    c.fill_round_rect(Rect::new(track.x, track.y, w, track.h), 4, color::primary());
                }
            }
            GpuState::Ready => {
                let r = BODY;
                Self::card(c, r, State::Normal);
                f.regular14.draw_wrapped(
                    c,
                    r.x + 20,
                    r.y + 32,
                    r.w - 40,
                    20,
                    tr(l, "settings.gpu.ready.text"),
                    color::muted(),
                );
            }
            GpuState::Unsupported | GpuState::FetchingLicence => {}
            _ => {
                // Not seen yet, declined or failed: the explanation and
                // the button that contacts gitlab.com.
                let r = BODY;
                Self::card(c, r, State::Normal);
                f.regular14.draw_wrapped(
                    c,
                    r.x + 20,
                    r.y + 30,
                    r.w - 40,
                    20,
                    tr(l, "settings.gpu.explain"),
                    color::muted(),
                );
                ui::button(
                    c,
                    &f.medium14,
                    show_rect(&f.medium14, l),
                    tr(l, "settings.gpu.show"),
                    ButtonKind::Primary,
                    self.state(Target::GpuShow),
                );
            }
        }
    }

    fn draw_licence(&self, c: &mut Canvas, s: &Status) {
        let f = self.f;
        let l = self.lang;
        f.medium14.draw(
            c,
            CONTENT_X,
            TEXT_BOX.y - 10,
            tr(l, "settings.gpu.licence"),
            color::muted(),
        );
        let r = TEXT_BOX;
        Self::card(c, r, State::Normal);
        let old = c.set_clip(r.inset(1));
        let mut i = 0;
        let mut y = r.y + 10 + 13;
        each_line(&f.regular14, self.gpu.text(), |line| {
            if i >= self.gpu.scroll && i < self.gpu.scroll + VISIBLE {
                f.regular14.draw(c, r.x + 20, y, line, color::foreground());
                y += LINE_H;
            }
            i += 1;
        });
        c.set_clip(old);
        // Scroll bar.
        if self.gpu.lines > VISIBLE {
            let track = Rect::new(r.right() - 16, r.y + 10, 6, r.h - 20);
            c.fill_round_rect(track, 3, color::nav_fill());
            let thumb_h = (track.h * VISIBLE as i32 / self.gpu.lines as i32).max(24);
            let max = (self.gpu.lines - VISIBLE) as i32;
            let ty = track.y + (track.h - thumb_h) * self.gpu.scroll as i32 / max.max(1);
            c.fill_round_rect(Rect::new(track.x, ty, track.w, thumb_h), 3, color::muted());
        }
        let mut note = [0u8; 512];
        let text = tr_fmt(l, "settings.gpu.note", mb(s.total).as_str(), &mut note);
        f.regular14.draw_wrapped(c, CONTENT_X, NOTE_Y, CONTENT_W, 18, text, color::muted());
        ui::button(
            c,
            &f.medium14,
            decline_rect(&f.medium14, l),
            tr(l, "settings.gpu.decline"),
            ButtonKind::Secondary,
            self.state(Target::GpuDecline),
        );
        let accept =
            if self.gpu.can_accept() { self.state(Target::GpuAccept) } else { State::Disabled };
        ui::button(
            c,
            &f.medium14,
            accept_rect(&f.medium14, l),
            tr(l, "settings.gpu.accept"),
            ButtonKind::Primary,
            accept,
        );
        if !self.gpu.can_accept() {
            let hint = tr(l, "settings.gpu.scroll");
            f.regular14.draw_centered_v(c, CONTENT_X, BUTTON_Y, 34, hint, color::muted());
        }
    }

    pub fn graphics_target(&self, x: i32, y: i32) -> Option<Target> {
        let f = &self.f.medium14;
        let l = self.lang;
        let s = self.gpu.card()?;
        if self.gpu.showing() {
            if decline_rect(f, l).contains(x, y) {
                return Some(Target::GpuDecline);
            }
            if self.gpu.can_accept() && accept_rect(f, l).contains(x, y) {
                return Some(Target::GpuAccept);
            }
            return None;
        }
        let offers =
            matches!(s.state, GpuState::NeedsLicence | GpuState::Declined | GpuState::Failed)
                || (s.state == GpuState::Licence && self.gpu.text_len == 0);
        (offers && show_rect(f, l).contains(x, y)).then_some(Target::GpuShow)
    }

    /// A click on the page (always from the user's own pointer: Settings
    /// takes no requests from other programs).
    pub fn graphics_click(&mut self, t: Target) {
        let gpu = &mut self.gpu;
        let result = match t {
            Target::GpuShow => {
                println!("settings: graphics: licence asked for");
                gpu.gpu.fetch_licence()
            }
            Target::GpuDecline => {
                println!("settings: graphics: licence declined");
                gpu.gpu.decline()
            }
            Target::GpuAccept if gpu.can_accept() => {
                println!("settings: graphics: licence accepted");
                gpu.gpu.accept(&gpu.digest)
            }
            _ => return,
        };
        if let Err(e) = result {
            println!("settings: graphics: the driver refused: error {e}");
        }
        self.graphics_refresh();
    }

    /// Asks the driver again; copies the licence once it is there.
    pub fn graphics_refresh(&mut self) {
        self.gpu.reload();
        if self.gpu.card().is_some_and(|s| s.state == GpuState::Licence) {
            self.gpu.read_text(&self.f.regular14);
        }
    }
}
