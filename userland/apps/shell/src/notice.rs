//! Desktop notifications for disk alerts (ADR-0026).
//!
//! `storaged` reads every disk's self-monitoring now and then and signals
//! the shell's notification when a disk starts failing or needs
//! attention. The shell then shows a card above the right end of the
//! taskbar. A click on the card opens Settings; its × closes it. An alert
//! that was closed comes back only if it goes away and returns.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::color;
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, FLAG_ALPHA, LAYER_TOP, Surface};
use libfoddi::ipc::Handle;
use libfoddi::println;
use libfoddi::storage::{Alerts, Storage};

/// Shadow margin around the card inside its surface.
const MARGIN: i32 = 16;
const CARD_W: i32 = 360;
const CARD_H: i32 = 96;
/// The close button, in card coordinates.
const CLOSE: Rect = Rect::new(CARD_W - 36, 8, 28, 28);

pub struct Notice {
    surface: Surface,
    storage: Storage,
    shown: bool,
    /// The alerts the user has already been told about (failing,
    /// attention), so a closed card does not come back by itself.
    told: (u64, u64),
}

/// What a click on the notice asks for.
pub enum Click {
    Close,
    Open,
}

impl Notice {
    /// Where the card's surface goes: at the bottom right of the screen
    /// at `origin` sized `w` x `h`, leaving `space` (bottom, right) free
    /// for the taskbar.
    fn origin(origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) -> (i32, i32) {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        (origin.0 + w - space.1 - sw, origin.1 + h - space.0 - sh + MARGIN / 2)
    }

    /// Moves the card after the taskbar or the screen changed.
    pub fn place(&self, d: &Display, origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) {
        let (x, y) = Self::origin(origin, w, h, space);
        let _ = d.move_to(&self.surface, x, y);
    }

    /// Creates the (hidden) card at the bottom right of the screen at
    /// `origin` sized `w` x `h`, leaving `space` free for the taskbar, and
    /// asks `storaged` to signal `bits` on the display notification.
    pub fn new(
        d: &mut Display,
        storage: Handle,
        origin: (i32, i32),
        w: i32,
        h: i32,
        space: (i32, i32),
        bits: u64,
    ) -> Result<Notice, i64> {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        let (x, y) = Self::origin(origin, w, h, space);
        let surface = d.create(sw, sh, x, y, LAYER_TOP | FLAG_ALPHA, "")?;
        let storage = Storage(storage);
        if let Err(e) = storage.watch(d.notification, bits, libfoddi::storage::WATCH_DESKTOP) {
            println!("shell: no disk alerts: error {e}");
        }
        Ok(Notice { surface, storage, shown: false, told: (0, 0) })
    }

    pub fn surface_id(&self) -> u32 {
        self.surface.id
    }

    /// Asks storaged for the alerts and shows the card for a new one.
    pub fn check(&mut self, d: &Display, fonts: &Fonts, lang: Lang) {
        let Ok(a) = self.storage.alerts() else { return };
        let Alerts { failing, attention, .. } = a;
        let attention = attention & !failing;
        let new_failing = failing & !self.told.0;
        let new_attention = attention & !self.told.1;
        // Forget alerts that went away, so they are told again if they
        // come back.
        self.told = (failing, attention);
        let (disk, is_failing) = if new_failing != 0 {
            (new_failing.trailing_zeros() as usize, true)
        } else if new_attention != 0 {
            (new_attention.trailing_zeros() as usize, false)
        } else {
            if failing == 0 && attention == 0 && self.shown {
                self.hide(d);
            }
            return;
        };
        let state = if is_failing { "is failing" } else { "needs attention" };
        println!("shell: notification: disk {} {state}", disk + 1);
        self.draw(d, fonts, lang, disk, is_failing);
        self.shown = true;
        let _ = d.show(&self.surface, true);
    }

    /// The appearance changed: redraws the card if it is shown.
    pub fn restyle(&mut self, d: &Display, fonts: &Fonts, lang: Lang) {
        if self.shown {
            self.told = (0, 0);
            self.check(d, fonts, lang);
        }
    }

    pub fn hide(&mut self, d: &Display) {
        self.shown = false;
        let _ = d.show(&self.surface, false);
    }

    /// What a click at (x, y) on the card's surface means.
    pub fn click(&self, x: i32, y: i32) -> Option<Click> {
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        if !self.shown || !card.contains(x, y) {
            return None;
        }
        let close = Rect::new(MARGIN + CLOSE.x, MARGIN + CLOSE.y, CLOSE.w, CLOSE.h);
        Some(if close.contains(x, y) { Click::Close } else { Click::Open })
    }

    fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang, disk: usize, failing: bool) {
        let (w, h) = (self.surface.width, self.surface.height);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        c.drop_shadow(card, 12, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = foddi_gfx::ui::glass_panel(&mut c, card, 10);
        let accent = if failing { color::danger() } else { color::warning() };
        c.fill_round_rect(Rect::new(card.x + 1, card.y + 1, 4, card.h - 2), 2, accent);
        icon::draw(&mut c, icons::CIRCLE_ALERT, card.x + 18, card.y + 18, 24, accent);
        let mut n = [0u8; 4];
        let number = number(disk + 1, &mut n);
        let mut buf = [0u8; 96];
        let (title, text) = if failing {
            (tr_fmt(lang, "notice.disk.failing", number, &mut buf), "notice.disk.failing.text")
        } else {
            (tr_fmt(lang, "notice.disk.attention", number, &mut buf), "notice.disk.attention.text")
        };
        let x = card.x + 54;
        f.semibold16.draw(&mut c, x, card.y + 30, title, color::foreground());
        f.regular14.draw(&mut c, x, card.y + 54, tr(lang, text), color::foreground());
        f.regular14.draw(&mut c, x, card.y + 76, tr(lang, "notice.open_settings"), color::muted());
        let close = Rect::new(card.x + CLOSE.x, card.y + CLOSE.y, CLOSE.w, CLOSE.h);
        icon::draw(&mut c, icons::X, close.x + 6, close.y + 6, 16, color::muted());
        let _ = d.set_glass(&self.surface, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.surface);
    }
}

fn number(n: usize, out: &mut [u8; 4]) -> &str {
    let mut len = 0;
    let mut digits = [0u8; 4];
    let mut v = n.min(9999);
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in 0..len {
        out[i] = digits[len - 1 - i];
    }
    core::str::from_utf8(&out[..len]).unwrap_or("?")
}
