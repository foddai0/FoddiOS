//! The question about another AI program's action (ADR-0101).
//!
//! `claude-d` asks through `consentd`; the card says which program wants
//! what, whole: it grows with the text, and what does not fit even so cannot
//! be allowed. The answer goes back the same way. It covers the windows, so
//! that nothing can hide part of it, and takes no key and no click in its
//! first moments: it opens on its own, and what the user was typing or
//! clicking at must not answer it.

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Lang, Text, tr};
use libfoddi::claude::consent_key;
use libfoddi::consent::{Consent, TEXT_MAX};
use libfoddi::display::{Display, Event, EventKind, FLAG_ALPHA, LAYER_TOP, Surface};
use libfoddi::ipc;
use libfoddi::println;
use libfoddi::syscall;

const MARGIN: i32 = 24;
const CARD_W: i32 = 500;
/// The height with up to `LINES` lines of text, and the most lines shown.
const CARD_H: i32 = 270;
const LINES: i32 = 4;
const LINES_MAX: i32 = 18;
const LINE_H: i32 = 20;
const SURFACE_H: i32 = CARD_H + (LINES_MAX - LINES) * LINE_H + 2 * MARGIN;
/// The width of the text.
const TEXT_W: i32 = CARD_W - 76;
/// The buttons, in card coordinates, when the card has its least height.
const ALLOW: Rect = Rect::new(CARD_W - 20 - 120, CARD_H - 54, 120, 36);
const DENY: Rect = Rect::new(ALLOW.x - 12 - 150, CARD_H - 54, 150, 36);
/// How long the card cannot be answered after it opens.
const PAUSE_MS: u64 = 800;
/// A free page of the shell's address space.
const BUF: u64 = 0x1900_0000;

pub struct ConsentCard {
    surface: Surface,
    consent: Consent,
    /// The ticket shown (0: none).
    ticket: u64,
    text: [u8; TEXT_MAX],
    len: usize,
    /// When it may be answered (uptime, ms).
    ready_at: u64,
    pressed: Option<bool>,
    /// How much lower the buttons are than in the least card.
    extra: i32,
    /// The whole text is on the card.
    whole: bool,
}

impl ConsentCard {
    fn at(origin: (i32, i32), w: i32, h: i32) -> (i32, i32) {
        let (sw, sh) = (CARD_W + 2 * MARGIN, CARD_H + 2 * MARGIN);
        // On a low screen it starts higher, so that the buttons stay on it.
        let y = ((h - sh) / 3).min(h - SURFACE_H).max(0);
        (origin.0 + (w - sw) / 2, origin.1 + y)
    }

    /// Moves the card after the screen changed.
    pub fn place(&self, d: &Display, origin: (i32, i32), w: i32, h: i32) {
        let (x, y) = Self::at(origin, w, h);
        let _ = d.move_to(&self.surface, x, y);
    }

    /// Creates the hidden card and starts watching for questions.
    pub fn new(d: &mut Display, origin: (i32, i32), w: i32, h: i32) -> Result<ConsentCard, i64> {
        let (x, y) = Self::at(origin, w, h);
        let mut consent = Consent::connect(crate::CONSENT, BUF)?;
        let surface = d.create(CARD_W + 2 * MARGIN, SURFACE_H, x, y, LAYER_TOP | FLAG_ALPHA, "")?;
        consent.watch(d.notification, crate::CONSENT_CHANGED)?;
        let centre = |r: Rect| (x + MARGIN + r.x + r.w / 2, y + MARGIN + r.y + r.h / 2);
        let (deny, allow) = (centre(DENY), centre(ALLOW));
        println!(
            "shell: question card ready, Don't allow at {},{}, Allow at {},{}",
            deny.0, deny.1, allow.0, allow.1
        );
        Ok(ConsentCard {
            surface,
            consent,
            ticket: 0,
            text: [0; TEXT_MAX],
            len: 0,
            ready_at: 0,
            pressed: None,
            extra: 0,
            whole: true,
        })
    }

    pub fn surface_id(&self) -> u32 {
        self.surface.id
    }

    fn ready(&self) -> bool {
        self.ticket != 0 && syscall::uptime_ms() >= self.ready_at
    }

    /// Shows the open question, or hides the card when there is none.
    pub fn check(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        let open = match self.consent.shown() {
            Ok(Some((ticket, text))) => {
                if ticket != self.ticket {
                    self.len = text.len().min(self.text.len());
                    self.text[..self.len].copy_from_slice(&text.as_bytes()[..self.len]);
                }
                ticket
            }
            _ => 0,
        };
        if open == 0 {
            if core::mem::take(&mut self.ticket) != 0 {
                let _ = d.show(&self.surface, false);
            }
            return;
        }
        if open != self.ticket {
            self.ticket = open;
            self.pressed = None;
            self.ready_at = syscall::uptime_ms() + PAUSE_MS;
            self.draw(d, f, lang);
            let _ = d.show(&self.surface, true);
            println!("shell: asking the user about another AI program");
            let _ = ipc::notify_after(d.notification, crate::CONSENT_READY, PAUSE_MS);
        } else if self.ready() {
            self.draw(d, f, lang);
            println!(
                "shell: the question can be answered, {} px lower, {}",
                self.extra,
                if self.whole { "whole" } else { "cut: it cannot be allowed" }
            );
        }
    }

    /// Tells `consentd` that the screens are locked or unlocked. Locking ends
    /// the open question.
    pub fn locked(&mut self, d: &Display, f: &Fonts, lang: Lang, locked: bool) {
        if let Err(e) = self.consent.locked(locked) {
            println!("shell: consentd does not know that the screens are locked: error {e}");
        }
        self.check(d, f, lang);
    }

    pub fn event(&mut self, d: &Display, f: &Fonts, lang: Lang, e: &Event) {
        let (x, y) = (e.x - MARGIN, e.y - MARGIN - self.extra);
        let over = match (DENY.contains(x, y), ALLOW.contains(x, y)) {
            (true, _) => Some(false),
            (_, true) if self.whole => Some(true),
            _ => None,
        };
        if e.is(EventKind::ButtonDown) && e.code == 0 {
            self.pressed = over.filter(|_| self.ready());
            self.draw(d, f, lang);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            match pressed.filter(|_| pressed == over) {
                Some(allow) => {
                    println!(
                        "shell: the user {} it",
                        if allow { "allowed" } else { "did not allow" }
                    );
                    let _ = self.consent.decide(self.ticket, allow);
                    self.ticket = 0;
                    let _ = d.show(&self.surface, false);
                }
                None => self.draw(d, f, lang),
            }
        }
    }

    /// Draws the question, if one is open.
    pub fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang) {
        if self.ticket == 0 {
            return;
        }
        let ready = self.ready();
        let text = core::str::from_utf8(&self.text[..self.len]).unwrap_or("");
        let mut parts = text.splitn(4, '\0');
        let mut next = || parts.next().unwrap_or("");
        let (program, action, a, b) = (next(), next(), next(), next());
        let action = tr(lang, consent_key(action.parse().unwrap_or(0)));
        let what = fill(action, a, b);
        let mut lines = 0;
        f.medium14.wrap(what.as_str(), TEXT_W, |_| lines += 1);
        self.whole = lines <= LINES_MAX;
        self.extra = (lines.min(LINES_MAX) - LINES).max(0) * LINE_H;
        let (w, h) = (self.surface.width, self.surface.height);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        let card = Rect::new(MARGIN, MARGIN, CARD_W, CARD_H + self.extra);
        c.drop_shadow(card, 14, 20, 6, Color::hex(0x000000), 160);
        c.fill_round_rect(card, 14, color::surface());
        icon::draw(&mut c, icons::CIRCLE_ALERT, card.x + 20, card.y + 20, 24, color::warning());
        let title = fill(tr(lang, "consent.title"), program, "");
        let x = card.x + 56;
        f.semibold16.draw(&mut c, x, card.y + 38, title.as_str(), color::foreground());
        let (mut y, mut left) = (card.y + 68, LINES_MAX);
        f.medium14.wrap(what.as_str(), TEXT_W, |line| {
            if left > 0 {
                f.medium14.draw(&mut c, x, y, line, color::foreground());
            }
            y += LINE_H;
            left -= 1;
        });
        let note = if self.whole { "consent.note" } else { "consent.too_long" };
        let y = card.y + 158 + self.extra;
        f.regular14.draw_wrapped(&mut c, x, y, TEXT_W, 18, tr(lang, note), color::muted());
        for (r, key, allow) in
            [(DENY, "claude.confirm.deny", false), (ALLOW, "claude.confirm.allow", true)]
        {
            let state = match (ready && (self.whole || !allow), self.pressed == Some(allow)) {
                (false, _) => State::Disabled,
                (true, true) => State::Pressed,
                _ => State::Normal,
            };
            // Saying no is the highlighted answer.
            let kind = if allow { ButtonKind::Secondary } else { ButtonKind::Primary };
            let r = Rect::new(card.x + r.x, card.y + r.y + self.extra, r.w, r.h);
            ui::button(&mut c, &f.medium14, r, tr(lang, key), kind, state);
        }
        let _ = d.present_all(&self.surface);
    }
}

/// Puts `a` and `b` in the places of a catalog text.
fn fill(template: &str, a: &str, b: &str) -> Text<800> {
    use core::fmt::Write;
    let mut t = Text::new();
    let mut parts = template.splitn(3, "{}");
    let _ = t.write_str(parts.next().unwrap_or(""));
    for (part, value) in parts.zip([a, b]) {
        let _ = t.write_str(value);
        let _ = t.write_str(part);
    }
    t
}
