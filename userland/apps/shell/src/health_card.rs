//! The desktop card for repairs that wait for the user (A3, ADR-0033).
//!
//! When an incident's rule is "Ask", `healthd` keeps a proposal ("end
//! this program?") and signals the shell, which shows a card above the
//! disk notifications with "End program" and "Ignore". The answer goes
//! back to healthd, which ends the program or leaves it running.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Lang, tr, tr_fmt};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_NO_FOCUS, LAYER_TOP, Surface};
use libfoddi::health::{self, Proposal};
use libfoddi::ipc::Handle;
use libfoddi::println;

const MARGIN: i32 = 16;
const CARD_W: i32 = 360;
const CARD_H: i32 = 128;
/// The buttons, in card coordinates.
const END: Rect = Rect::new(CARD_W - 236, CARD_H - 48, 120, 36);
const IGNORE: Rect = Rect::new(CARD_W - 108, CARD_H - 48, 92, 36);

pub struct HealthCard {
    surface: Surface,
    healthd: Handle,
    shown: Option<Proposal>,
}

impl HealthCard {
    /// Where the card's surface goes: at the bottom right of the screen
    /// at `origin` sized `w` x `h`, leaving `space` (bottom, right) free
    /// for the taskbar.
    fn origin(origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) -> (i32, i32) {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        (origin.0 + w - space.1 - sw, origin.1 + h - space.0 - sh + MARGIN / 2 - 112)
    }

    /// Moves the card after the taskbar or the screen changed.
    pub fn place(&self, d: &Display, origin: (i32, i32), w: i32, h: i32, space: (i32, i32)) {
        let (x, y) = Self::origin(origin, w, h, space);
        let _ = d.move_to(&self.surface, x, y);
    }

    /// Creates the hidden card at the bottom right of the screen at
    /// `origin` (`w` x `h`), leaving `space` free for the taskbar, and asks
    /// healthd to signal `bits` when proposals change.
    pub fn new(
        d: &mut Display,
        healthd: Handle,
        origin: (i32, i32),
        w: i32,
        h: i32,
        space: (i32, i32),
        bits: u64,
    ) -> Result<HealthCard, i64> {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        let (x, y) = Self::origin(origin, w, h, space);
        let surface = d.create(sw, sh, x, y, LAYER_TOP | FLAG_ALPHA | FLAG_NO_FOCUS, "")?;
        health::watch(healthd, d.notification, bits)?;
        println!(
            "shell: health card ready, End at {},{}",
            x + MARGIN + END.x + END.w / 2,
            y + MARGIN + END.y + END.h / 2
        );
        Ok(HealthCard { surface, healthd, shown: None })
    }

    pub fn surface_id(&self) -> u32 {
        self.surface.id
    }

    /// Asks healthd for the first proposal and shows or hides the card.
    pub fn check(&mut self, d: &Display, fonts: &Fonts, lang: Lang) {
        match health::proposal(self.healthd) {
            Ok(Some(p)) => {
                if self.shown.is_none_or(|s| s.id != p.id) {
                    println!("shell: health card: end {} (pid {})?", p.name(), p.pid);
                    self.draw(d, fonts, lang, &p);
                    let _ = d.show(&self.surface, true);
                }
                self.shown = Some(p);
            }
            _ => {
                if self.shown.take().is_some() {
                    let _ = d.show(&self.surface, false);
                }
            }
        }
    }

    /// A button released at (x, y) on the card's surface.
    pub fn click(&mut self, d: &Display, x: i32, y: i32) {
        let Some(p) = self.shown else { return };
        let at = |r: Rect| Rect::new(MARGIN + r.x, MARGIN + r.y, r.w, r.h).contains(x, y);
        let repair = if at(END) {
            true
        } else if at(IGNORE) {
            false
        } else {
            return;
        };
        println!("shell: health card: {}", if repair { "end chosen" } else { "ignored" });
        let _ = health::decide(self.healthd, p.id, repair);
        self.shown = None;
        let _ = d.show(&self.surface, false);
    }

    fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang, p: &Proposal) {
        let (w, h) = (self.surface.width, self.surface.height);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H);
        c.drop_shadow(card, 12, 14, 4, Color::hex(0x000000), 140);
        let (glass, round) = ui::glass_panel(&mut c, card, 10);
        c.fill_round_rect(Rect::new(card.x + 1, card.y + 1, 4, card.h - 2), 2, color::warning());
        icon::draw(&mut c, icons::CIRCLE_ALERT, card.x + 18, card.y + 18, 24, color::warning());
        let (title, text) = match p.family {
            1 => ("health.card.cpu", "health.card.cpu.text"),
            4 => ("health.card.idle", "health.card.idle.text"),
            _ => ("health.card.memory", "health.card.memory.text"),
        };
        let x = card.x + 54;
        let mut buf = [0u8; 96];
        f.semibold16.draw(
            &mut c,
            x,
            card.y + 30,
            tr_fmt(lang, title, p.name(), &mut buf),
            color::foreground(),
        );
        f.regular14.draw(&mut c, x, card.y + 54, tr(lang, text), color::muted());
        let r = |b: Rect| Rect::new(card.x + b.x, card.y + b.y, b.w, b.h);
        ui::button(
            &mut c,
            &f.medium14,
            r(END),
            tr(lang, "health.card.end"),
            ButtonKind::Primary,
            State::Normal,
        );
        ui::button(
            &mut c,
            &f.regular14,
            r(IGNORE),
            tr(lang, "health.card.ignore"),
            ButtonKind::Secondary,
            State::Normal,
        );
        let _ = d.set_glass(&self.surface, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.surface);
    }
}
