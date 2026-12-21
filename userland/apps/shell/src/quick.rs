//! The quick panel: it grows out of the taskbar's quick button. Tiles
//! switch what is changed often (Do not disturb, the dark mode, the
//! animations) and show the network; below them are Settings and Shut
//! down, and at the bottom a field to ask the assistant. A click on the
//! field, or simply typing, hands the panel's place to the assistant's own
//! panel (`claude`), which grows from the same rectangle (ADR-0095).
//!
//! The panel only draws and says what was clicked; `desktop` acts on it.

use foddi_gfx::anim::{self, Ease, Timeline};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Lang, tr};
use libfoddi::display::{Display, FLAG_ALPHA, FLAG_POPUP, LAYER_TOP, Surface};
use libfoddi::ipc;
use libfoddi::syscall;

use crate::TIMER_QUICK;

/// Shadow margin around the panel inside its surface.
pub const MARGIN: i32 = 16;
pub const PANEL_W: i32 = 380;
pub const PANEL_H: i32 = 264;
pub const RADIUS: i32 = 16;
const PAD: i32 = 16;
const GAP: i32 = 8;
const TILE_W: i32 = (PANEL_W - 2 * PAD - GAP) / 2;
const TILE_H: i32 = 60;
const FOOT_Y: i32 = PAD + 2 * TILE_H + GAP + 12;
const FOOT_H: i32 = 36;
const FIELD_H: i32 = 48;
/// A click on the button that comes this soon after the panel was
/// dismissed is the click that dismissed it.
const JUST_MS: u64 = 300;

/// What a click on the panel hit.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Network,
    Quiet,
    Dark,
    Motion,
    Settings,
    ShutDown,
    /// The field that asks the assistant.
    Ask,
}

const TILES: [Part; 4] = [Part::Network, Part::Quiet, Part::Dark, Part::Motion];

/// What the tiles show.
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct Look {
    /// The computer has an address; `None` when netd did not say.
    pub online: Option<bool>,
    pub quiet: bool,
    pub dark: bool,
    pub motion: bool,
}

pub struct Quick {
    pub surface: Surface,
    pub open: bool,
    /// The assistant was asked for: the panel stays until it shows.
    pub handing_over: bool,
    look: Look,
    hover: Option<Part>,
    pressed: Option<Part>,
    grow: Timeline,
    /// The bar is at the top of the screen: the panel comes down from it.
    from_top: bool,
    dismissed_ms: u64,
}

/// Surface size.
pub const fn size() -> (i32, i32) {
    (PANEL_W + 2 * MARGIN, PANEL_H + 2 * MARGIN)
}

/// The panel inside its surface, once open.
const PANEL: Rect = Rect::new(MARGIN, MARGIN, PANEL_W, PANEL_H);

fn part_rect(p: Part) -> Rect {
    let (x, y) = (PANEL.x + PAD, PANEL.y);
    let tile = |k: i32| {
        let (cx, cy) = (x + (k % 2) * (TILE_W + GAP), y + PAD + (k / 2) * (TILE_H + GAP));
        Rect::new(cx, cy, TILE_W, TILE_H)
    };
    match p {
        Part::Network => tile(0),
        Part::Quiet => tile(1),
        Part::Dark => tile(2),
        Part::Motion => tile(3),
        Part::ShutDown => Rect::new(PANEL.right() - PAD - FOOT_H, y + FOOT_Y, FOOT_H, FOOT_H),
        Part::Settings => {
            Rect::new(PANEL.right() - PAD - 2 * FOOT_H - 4, y + FOOT_Y, FOOT_H, FOOT_H)
        }
        Part::Ask => Rect::new(PANEL.x + 12, PANEL.bottom() - 12 - FIELD_H, PANEL_W - 24, FIELD_H),
    }
}

impl Quick {
    pub fn new(d: &mut Display, x: i32, y: i32) -> Result<Quick, i64> {
        let (w, h) = size();
        Ok(Quick {
            surface: d.create(w, h, x, y, LAYER_TOP | FLAG_POPUP | FLAG_ALPHA, "")?,
            open: false,
            handing_over: false,
            look: Look::default(),
            hover: None,
            pressed: None,
            grow: Timeline::done(),
            from_top: false,
            dismissed_ms: 0,
        })
    }

    pub fn part_at(&self, x: i32, y: i32) -> Option<Part> {
        let all = TILES.into_iter().chain([Part::Settings, Part::ShutDown, Part::Ask]);
        all.into_iter().find(|p| part_rect(*p).contains(x, y))
    }

    /// Opens the panel, growing out of the bar, or closes it.
    pub fn set_open(
        &mut self,
        d: &Display,
        f: &Fonts,
        lang: Lang,
        name: &str,
        open: bool,
        from_top: bool,
    ) {
        self.handing_over = false;
        if open == self.open {
            return;
        }
        self.open = open;
        (self.hover, self.pressed) = (None, None);
        if open {
            self.from_top = from_top;
            self.grow = Timeline::new(syscall::uptime_ms(), anim::MEDIUM, Ease::Decelerate);
            self.draw(d, f, lang, name);
            self.arm(d);
        }
        let _ = d.show(&self.surface, open);
    }

    /// The display server hid the panel after a click outside it.
    pub fn dismissed(&mut self) {
        self.open = false;
        self.handing_over = false;
        self.dismissed_ms = syscall::uptime_ms();
    }

    pub fn just_dismissed(&self) -> bool {
        self.dismissed_ms != 0 && syscall::uptime_ms() - self.dismissed_ms < JUST_MS
    }

    pub fn set_look(&mut self, look: Look) {
        self.look = look;
    }

    fn arm(&self, d: &Display) {
        if self.open && !self.grow.finished(syscall::uptime_ms()) {
            let _ = ipc::notify_after(d.notification, TIMER_QUICK, anim::FRAME_SMALL);
        }
    }

    /// The next frame of the opening.
    pub fn tick(&mut self, d: &Display, f: &Fonts, lang: Lang, name: &str) {
        if self.open {
            self.draw(d, f, lang, name);
            self.arm(d);
        }
    }

    /// The pointer moved over `part`; true when the panel needs drawing.
    pub fn hover(&mut self, part: Option<Part>) -> bool {
        core::mem::replace(&mut self.hover, part) != part
    }

    pub fn press(&mut self, part: Option<Part>) {
        self.pressed = part;
    }

    /// The button went up over `part`: the part clicked.
    pub fn release(&mut self, part: Option<Part>) -> Option<Part> {
        self.pressed.take().filter(|p| Some(*p) == part)
    }

    fn state(&self, p: Part) -> State {
        match (self.hover == Some(p), self.pressed == Some(p)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    pub fn draw(&mut self, d: &Display, f: &Fonts, lang: Lang, name: &str) {
        let t = self.grow.at(syscall::uptime_ms());
        let (w, h) = (self.surface.width, self.surface.height);
        let states = TILES.map(|p| self.state(p));
        let (settings, power, ask) =
            (self.state(Part::Settings), self.state(Part::ShutDown), self.state(Part::Ask));
        let (look, from_top) = (self.look, self.from_top);
        let mut c = Canvas::new_argb(self.surface.pixels(), w, h, w as usize);
        c.clear();
        // While it opens, the edge away from the bar travels, uncovering
        // the content, and the whole sheet fades in.
        let short = anim::lerp(PANEL_H * 2 / 5, PANEL_H, t);
        let top = if from_top { PANEL.y } else { PANEL.bottom() - short };
        let panel = Rect::new(PANEL.x, top, PANEL_W, short);
        c.drop_shadow(panel, RADIUS, 14, 4, color::shadow(), color::shadow_alpha() * 14 / 15);
        let (glass, round) = ui::glass_panel(&mut c, panel, RADIUS);
        let whole = c.set_clip(glass);
        for (k, p) in TILES.into_iter().enumerate() {
            draw_tile(&mut c, f, lang, p, look, states[k]);
        }
        let foot = PANEL.y + FOOT_Y;
        let muted = color::muted();
        f.regular14.draw_centered_v(&mut c, PANEL.x + PAD + 4, foot, FOOT_H, name, muted);
        for (p, glyph, state) in
            [(Part::Settings, icons::SETTINGS, settings), (Part::ShutDown, icons::POWER, power)]
        {
            let r = part_rect(p);
            pane(&mut c, r, 10, state, false);
            icon::draw(&mut c, glyph, r.x + 9, r.y + 9, 18, color::foreground());
        }
        draw_field(&mut c, f, tr(lang, "quick.ask"), ask);
        c.set_clip(whole);
        c.fade((80 + t.clamp(0, anim::ONE) * 175 / anim::ONE) as u32);
        let _ = d.set_glass(&self.surface, (glass.x, glass.y, glass.w, glass.h), round);
        let _ = d.present_all(&self.surface);
    }
}

/// The lighter pane of a tile or a button; `shown` also without the
/// pointer on it.
fn pane(c: &mut Canvas, r: Rect, radius: i32, state: State, shown: bool) {
    let alpha = match state {
        State::Pressed => 36,
        State::Hover => 28,
        _ if shown => 16,
        _ => return,
    };
    c.fill_round_rect_alpha(r, radius, color::foreground(), alpha);
}

/// A tile: a round-cornered icon, filled with the accent colour while the
/// thing is on, its name and its state.
fn draw_tile(c: &mut Canvas, f: &Fonts, lang: Lang, p: Part, look: Look, state: State) {
    let (glyph, title, on, words): (Icon, _, _, [&str; 2]) = match p {
        Part::Network => {
            let words = [tr(lang, "quick.network.on"), tr(lang, "quick.network.off")];
            (icons::NETWORK, tr(lang, "quick.network"), look.online == Some(true), words)
        }
        Part::Quiet => {
            let words = [tr(lang, "quick.on"), tr(lang, "quick.off")];
            (icons::BELL, tr(lang, "quick.quiet"), look.quiet, words)
        }
        Part::Dark => {
            let words = [tr(lang, "quick.on"), tr(lang, "quick.off")];
            (icons::MOON, tr(lang, "quick.dark"), look.dark, words)
        }
        _ => {
            let words = [tr(lang, "quick.on"), tr(lang, "quick.off")];
            (icons::WIND, tr(lang, "quick.motion"), look.motion, words)
        }
    };
    let r = part_rect(p);
    pane(c, r, 12, state, true);
    let disc = Rect::new(r.x + 12, r.y + (r.h - 34) / 2, 34, 34);
    let ink = if on {
        c.fill_round_rect(disc, 10, color::primary());
        color::on_primary()
    } else {
        c.fill_round_rect_alpha(disc, 10, color::foreground(), 22);
        color::foreground()
    };
    icon::draw(c, glyph, disc.x + 8, disc.y + 8, 18, ink);
    let x = disc.right() + 10;
    f.medium14.draw(c, x, r.y + 27, title, color::foreground());
    let word = if p == Part::Network && look.online.is_none() {
        tr(lang, "quick.network.unknown")
    } else {
        words[!on as usize]
    };
    f.regular14.draw(c, x, r.y + 45, word, color::muted());
}

/// The field that asks the assistant; its panel draws the same one in the
/// same place, so handing over does not show.
fn draw_field(c: &mut Canvas, f: &Fonts, hint: &str, state: State) {
    let r = part_rect(Part::Ask);
    pane(c, r, 14, state, true);
    icon::draw(c, icons::SPARKLES, r.x + 15, r.y + (r.h - 18) / 2, 18, color::nav_active_text());
    f.regular14.draw_centered_v(c, r.x + 45, r.y, r.h, hint, color::muted());
}
