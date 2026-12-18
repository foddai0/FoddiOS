//! Settings > Appearance: light or dark mode and the colour theme
//! (ADR-0031). Each choice is a tile with a small picture of the desktop
//! drawn with that choice's own tokens. Picking one asks the display
//! server to switch every program; the shell saves it. The Background
//! sub-page picks the wallpaper (ADR-0068): each one is shown in the
//! current theme's colours, since they all follow it.

use foddi_gfx::theme::{self, Appearance, Mode, Theme, Wallpaper};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::tr;
use libfoddi::display::Display;
use libfoddi::println;

use crate::{CARD_RADIUS, CONTENT_W, CONTENT_X, H, Settings, Target};

pub const MODE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 214);
pub const THEME_CARD: Rect = Rect::new(CONTENT_X, 310, CONTENT_W, 230);
/// The row that opens the Background page.
pub const BACKGROUND_ROW: Rect = Rect::new(CONTENT_X, 556, CONTENT_W, 56);
/// Background: the card with the wallpapers, two by two.
pub const WALLPAPER_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, H - 80 - 24);
const MODES: [Mode; 2] = [Mode::Light, Mode::Dark];
const LABEL_H: i32 = 34;

fn mode_tile(i: usize) -> Rect {
    let w = (MODE_CARD.w - 40 - 16) / 2;
    Rect::new(MODE_CARD.x + 20 + i as i32 * (w + 16), MODE_CARD.y + 76, w, 118)
}

fn theme_tile(i: usize) -> Rect {
    let w = (THEME_CARD.w - 40 - 2 * 12) / 3;
    Rect::new(THEME_CARD.x + 20 + i as i32 * (w + 12), THEME_CARD.y + 76, w, 134)
}

fn wallpaper_tile(i: usize) -> Rect {
    let c = WALLPAPER_CARD;
    let w = (c.w - 40 - 16) / 2;
    let h = (c.h - 76 - 20 - 12) / 2;
    let (col, row) = ((i % 2) as i32, (i / 2) as i32);
    Rect::new(c.x + 20 + col * (w + 16), c.y + 76 + row * (h + 12), w, h)
}

/// A small desktop in appearance `a`: wallpaper, a window with a sidebar,
/// text, a switch and a default button.
fn preview(c: &mut Canvas, r: Rect, a: Appearance) {
    let look = theme::get();
    theme::set(a);
    let old = c.set_clip(r.intersect(&c.clip()));
    ui::wallpaper(c, r);
    // The window.
    let win = Rect::new(r.x + 14, r.y + 12, r.w - 28, r.h - 20);
    c.fill_round_rect(win, 6, color::frame_border());
    c.fill_round_rect(win.inset(1), 5, color::canvas());
    let bar = Rect::new(win.x + 1, win.y + 1, win.w - 2, 10);
    c.fill_round_rect(bar, 5, color::title_focused());
    c.fill_rect(Rect::new(bar.x, bar.y + 6, bar.w, 5), color::title_focused());
    c.fill_rect(Rect::new(win.x + 1, bar.bottom(), win.w - 2, 1), color::title_separator());
    let body = Rect::new(win.x + 1, bar.bottom() + 1, win.w - 2, win.bottom() - bar.bottom() - 2);
    // Sidebar with the selected row.
    let side = body.w / 3;
    let pill = Rect::new(body.x + 5, body.y + 6, side - 8, 8);
    c.fill_round_rect(pill, 4, color::nav_active());
    c.fill_round_rect(
        Rect::new(pill.x + 4, pill.y + 3, pill.w / 2, 2),
        1,
        color::nav_active_text(),
    );
    for k in 0..2 {
        let y = pill.bottom() + 6 + k * 9;
        c.fill_round_rect(Rect::new(pill.x + 4, y, pill.w / 2 + 4 * k, 2), 1, color::muted());
    }
    // Content: a card with two lines of text, a switch, a button.
    let card = Rect::new(body.x + side + 2, body.y + 6, body.w - side - 8, body.h - 12);
    c.fill_round_rect(card, 4, color::surface());
    let tx = card.x + 7;
    c.fill_round_rect(Rect::new(tx, card.y + 7, card.w / 2, 3), 1, color::foreground());
    c.fill_round_rect(Rect::new(tx, card.y + 14, card.w / 3, 2), 1, color::muted());
    let sw = Rect::new(card.right() - 22, card.y + 6, 15, 8);
    c.fill_round_rect(sw, 4, color::primary());
    c.fill_circle(sw.right() - 4, sw.y + 4, 3, color::on_primary());
    let button = Rect::new(card.right() - 34, card.bottom() - 13, 27, 8);
    c.fill_round_rect(button, 4, color::primary());
    c.fill_round_rect(Rect::new(button.x + 7, button.y + 3, 13, 2), 1, color::on_primary());
    c.set_clip(old);
    theme::set(look);
}

impl Settings<'_> {
    pub fn appearance_target(&self, x: i32, y: i32) -> Option<Target> {
        if let Some(i) = (0..MODES.len()).find(|&i| mode_tile(i).contains(x, y)) {
            return Some(Target::Mode(i));
        }
        if BACKGROUND_ROW.contains(x, y) {
            return Some(Target::BackgroundRow);
        }
        (0..Theme::ALL.len()).find(|&i| theme_tile(i).contains(x, y)).map(Target::Theme)
    }

    pub fn background_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        (0..Wallpaper::ALL.len()).find(|&i| wallpaper_tile(i).contains(x, y)).map(Target::Wallpaper)
    }

    /// A choice: its picture, a radio mark and its name; the chosen one
    /// has an accent outline.
    fn choice(&self, c: &mut Canvas, r: Rect, a: Appearance, label: &str, on: bool, t: Target) {
        self.choice_with(c, r, label, on, t, |c, pic| preview(c, pic, a));
    }

    /// [`Self::choice`] with any picture.
    fn choice_with(
        &self,
        c: &mut Canvas,
        r: Rect,
        label: &str,
        on: bool,
        t: Target,
        picture: impl Fn(&mut Canvas, Rect),
    ) {
        let state = self.state(t);
        let edge = if on {
            color::primary()
        } else if state == State::Normal {
            color::separator()
        } else {
            color::control_border()
        };
        c.fill_round_rect(r, CARD_RADIUS, edge);
        let inner = r.inset(if on { 2 } else { 1 });
        let fill =
            if state != State::Normal && !on { color::card_hover() } else { color::surface() };
        c.fill_round_rect(inner, CARD_RADIUS - 2, fill);
        let pic = Rect::new(r.x + 6, r.y + 6, r.w - 12, r.h - 12 - LABEL_H + 6);
        c.fill_round_rect(pic, 5, color::separator());
        picture(c, pic.inset(1));
        // Radio mark and label.
        let (cx, cy) = (r.x + 18, r.bottom() - LABEL_H / 2 - 2);
        if on {
            c.fill_circle(cx, cy, 8, color::primary());
            icon::draw_weight(c, icons::CHECK, cx - 6, cy - 6, 12, color::on_primary(), 3);
        } else {
            c.fill_circle(cx, cy, 8, color::muted());
            c.fill_circle(cx, cy, 7, fill);
        }
        let font = if on { &self.f.medium14 } else { &self.f.regular14 };
        font.draw_centered_v(c, cx + 16, cy - 14, 28, label, color::foreground());
    }

    pub fn draw_appearance(&self, c: &mut Canvas) {
        let lang = self.lang;
        let look = theme::get();
        self.title(c, tr(lang, "settings.nav.appearance"));
        let mode_glyph = if look.mode == Mode::Dark { icons::MOON } else { icons::SUN };
        self.head(
            c,
            MODE_CARD,
            mode_glyph,
            tr(lang, "appearance.mode"),
            tr(lang, "appearance.mode.desc"),
        );
        for (i, mode) in MODES.into_iter().enumerate() {
            let key = match mode {
                Mode::Light => "appearance.mode.light",
                Mode::Dark => "appearance.mode.dark",
            };
            let a = Appearance { mode, ..look };
            self.choice(c, mode_tile(i), a, tr(lang, key), mode == look.mode, Target::Mode(i));
        }
        self.head(
            c,
            THEME_CARD,
            icons::PALETTE,
            tr(lang, "appearance.theme"),
            tr(lang, "appearance.theme.desc"),
        );
        for (i, t) in Theme::ALL.into_iter().enumerate() {
            let a = Appearance { theme: t, ..look };
            let label = tr(lang, t.name_key());
            self.choice(c, theme_tile(i), a, label, t == look.theme, Target::Theme(i));
        }
        // The row to the Background page: the wallpaper small, its name.
        let r = BACKGROUND_ROW;
        Self::card(c, r, self.state(Target::BackgroundRow));
        let pic = Rect::new(r.x + 20, r.y + 10, 58, 36);
        c.fill_round_rect(pic, 6, color::control_border());
        let old = c.set_clip(pic.inset(1).intersect(&c.clip()));
        ui::wallpaper(c, pic.inset(1));
        c.set_clip(old);
        self.f.medium14.draw(
            c,
            r.x + 94,
            r.y + 25,
            tr(lang, "appearance.wallpaper"),
            color::foreground(),
        );
        let name = tr(lang, look.wallpaper.name_key());
        self.f.regular14.draw(c, r.x + 94, r.y + 44, name, color::muted());
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
    }

    pub fn draw_background(&self, c: &mut Canvas) {
        let lang = self.lang;
        let look = theme::get();
        self.crumb_title(c, tr(lang, "appearance.wallpaper"));
        self.head(
            c,
            WALLPAPER_CARD,
            icons::IMAGE,
            tr(lang, "appearance.wallpaper"),
            tr(lang, "appearance.wallpaper.desc"),
        );
        for (i, w) in Wallpaper::ALL.into_iter().enumerate() {
            let r = wallpaper_tile(i);
            let label = tr(lang, w.name_key());
            let on = w == look.wallpaper;
            self.choice_with(c, r, label, on, Target::Wallpaper(i), |c, pic| {
                let old = c.set_clip(pic.intersect(&c.clip()));
                ui::paint_wallpaper(c, pic, w, ui::WALLPAPER_STILL_MS);
                c.set_clip(old);
            });
            if w.moves() {
                // Say which ones move, at the right of the name.
                let note = tr(lang, "appearance.wallpaper.moves");
                let x = r.right() - 14 - self.f.regular14.width(note);
                self.f.regular14.draw_centered_v(c, x, r.bottom() - 33, 28, note, color::muted());
            }
        }
    }

    /// Asks the display server to switch every program to `a`.
    pub fn set_appearance(&self, d: &Display, a: Appearance) {
        if a == theme::get() {
            return;
        }
        match d.set_appearance(a.code()) {
            Ok(()) => println!(
                "settings: appearance {} {}, wallpaper {}",
                a.theme.id(),
                a.mode.id(),
                a.wallpaper.id()
            ),
            Err(e) => println!("settings: cannot change the appearance: error {e}"),
        }
    }
}

/// The appearance a click on target `t` asks for.
pub fn chosen(t: Target) -> Option<Appearance> {
    let look = theme::get();
    match t {
        Target::Mode(i) => Some(Appearance { mode: MODES[i], ..look }),
        Target::Theme(i) => Some(Appearance { theme: Theme::ALL[i], ..look }),
        Target::Wallpaper(i) => Some(Appearance { wallpaper: Wallpaper::ALL[i], ..look }),
        _ => None,
    }
}
