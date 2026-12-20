//! Settings > Appearance: light or dark mode and the colour theme
//! (ADR-0031). Each choice is a tile with a small picture of the desktop
//! drawn with that choice's own tokens. Picking one asks the display
//! server to switch every program; the shell saves it. The Background
//! sub-page picks the wallpaper (ADR-0068): each one is shown in the
//! current theme's colours, since they all follow it.

use foddi_gfx::theme::{self, Appearance, BarEdge, Mode, Taskbar, Theme, Wallpaper};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::tr;
use libfoddi::display::Display;
use libfoddi::println;

use crate::{CARD_RADIUS, CONTENT_W, CONTENT_X, H, Settings, Target};

pub const MODE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 214);
pub const THEME_CARD: Rect = Rect::new(CONTENT_X, 310, CONTENT_W, 230);
/// The rows that open the Background and the Taskbar pages, side by side.
const ROW_W: i32 = (CONTENT_W - 12) / 2;
pub const BACKGROUND_ROW: Rect = Rect::new(CONTENT_X, 556, ROW_W, 56);
pub const TASKBAR_ROW: Rect = Rect::new(CONTENT_X + ROW_W + 12, 556, ROW_W, 56);
/// Taskbar: where it is, then one card per choice with the choice at its
/// right, then the switch for round icons everywhere.
pub const EDGE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 172);
const OPTION_H: i32 = 76;
const SEG_W: i32 = 230;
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

/// A two-way choice of the Taskbar page: icon, title and description
/// keys, the two labels, which one is on, and the target of each.
type BarOption = (
    foddi_gfx::icon::Icon,
    &'static str,
    &'static str,
    &'static [&'static str],
    usize,
    fn(usize) -> Target,
);

fn option_card(i: usize) -> Rect {
    Rect::new(CONTENT_X, EDGE_CARD.bottom() + 12 + i as i32 * (OPTION_H + 12), CONTENT_W, OPTION_H)
}

fn option_seg(i: usize) -> Rect {
    let c = option_card(i);
    Rect::new(c.right() - 20 - SEG_W, c.y + (c.h - 32) / 2, SEG_W, 32)
}

fn edge_tile(i: usize) -> Rect {
    let w = (EDGE_CARD.w - 40 - 3 * 12) / 4;
    Rect::new(EDGE_CARD.x + 20 + i as i32 * (w + 12), EDGE_CARD.y + 76, w, 80)
}

/// A small screen with taskbar `t` on it.
fn bar_preview(c: &mut Canvas, r: Rect, t: Taskbar) {
    let old = c.set_clip(r.intersect(&c.clip()));
    ui::wallpaper(c, r);
    let thick = if t.edge == BarEdge::Top { 5 } else { 7 };
    let m = if t.floating { 3 } else { 0 };
    let len = |full: i32| if t.floating { full * 6 / 10 } else { full };
    let bar = match t.edge {
        BarEdge::Bottom => {
            Rect::new(r.x + (r.w - len(r.w)) / 2, r.bottom() - m - thick, len(r.w), thick)
        }
        BarEdge::Top => Rect::new(r.x + (r.w - len(r.w)) / 2, r.y + m, len(r.w), thick),
        BarEdge::Left => Rect::new(r.x + m, r.y + (r.h - len(r.h)) / 2, thick, len(r.h)),
        BarEdge::Right => {
            Rect::new(r.right() - m - thick, r.y + (r.h - len(r.h)) / 2, thick, len(r.h))
        }
    };
    let round = if t.floating { thick / 2 } else { 0 };
    c.fill_round_rect_alpha(bar, round, color::taskbar(), 235);
    // Three buttons in the middle of the bar.
    for k in -1..=1 {
        let (cx, cy) = if t.edge.vertical() {
            (bar.x + bar.w / 2, bar.y + bar.h / 2 + k * 6)
        } else {
            (bar.x + bar.w / 2 + k * 6, bar.y + bar.h / 2)
        };
        let dot = Rect::new(cx - 2, cy - 2, 4, 4);
        let fill = if k == -1 { color::primary() } else { color::muted() };
        c.fill_round_rect(dot, if t.round_icons { 2 } else { 1 }, fill);
    }
    c.set_clip(old);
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
        if TASKBAR_ROW.contains(x, y) {
            return Some(Target::TaskbarRow);
        }
        (0..Theme::ALL.len()).find(|&i| theme_tile(i).contains(x, y)).map(Target::Theme)
    }

    pub fn background_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        (0..Wallpaper::ALL.len()).find(|&i| wallpaper_tile(i).contains(x, y)).map(Target::Wallpaper)
    }

    pub fn taskbar_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        if let Some(i) = (0..4).find(|&i| edge_tile(i).contains(x, y)) {
            return Some(Target::BarEdge(i));
        }
        let makers: [fn(usize) -> Target; 3] =
            [Target::BarStyle, Target::IconStyle, Target::IconShape];
        for (i, make) in makers.into_iter().enumerate() {
            // The icon style has three choices, the others two.
            let hit = if i == 1 {
                ui::segments::<3>(option_seg(i)).iter().position(|s| s.contains(x, y))
            } else {
                ui::segments::<2>(option_seg(i)).iter().position(|s| s.contains(x, y))
            };
            if let Some(k) = hit {
                return Some(make(k));
            }
        }
        (theme::get().taskbar.round_icons && option_card(3).contains(x, y))
            .then_some(Target::ShapeEverywhere)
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
        // The rows to the Background and Taskbar pages: a small picture,
        // the name and what is chosen now.
        let bar = look.taskbar;
        let rows = [
            (
                BACKGROUND_ROW,
                Target::BackgroundRow,
                "appearance.wallpaper",
                look.wallpaper.name_key(),
            ),
            (TASKBAR_ROW, Target::TaskbarRow, "appearance.taskbar", bar.edge.name_key()),
        ];
        for (i, (r, target, title, value)) in rows.into_iter().enumerate() {
            Self::card(c, r, self.state(target));
            let pic = Rect::new(r.x + 20, r.y + 10, 58, 36);
            c.fill_round_rect(pic, 6, color::control_border());
            if i == 0 {
                let old = c.set_clip(pic.inset(1).intersect(&c.clip()));
                ui::wallpaper(c, pic.inset(1));
                c.set_clip(old);
            } else {
                bar_preview(c, pic.inset(1), bar);
            }
            self.f.medium14.draw(c, r.x + 94, r.y + 25, tr(lang, title), color::foreground());
            self.f.regular14.draw(c, r.x + 94, r.y + 44, tr(lang, value), color::muted());
            ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
        }
    }

    pub fn draw_taskbar(&self, c: &mut Canvas) {
        let lang = self.lang;
        let bar = theme::get().taskbar;
        self.crumb_title(c, tr(lang, "appearance.taskbar"));
        self.head(
            c,
            EDGE_CARD,
            icons::APP_WINDOW,
            tr(lang, "taskbar.edge"),
            tr(lang, "taskbar.edge.desc"),
        );
        for (i, edge) in BarEdge::ALL.into_iter().enumerate() {
            let label = tr(lang, edge.name_key());
            let on = edge == bar.edge;
            self.choice_with(c, edge_tile(i), label, on, Target::BarEdge(i), |c, pic| {
                bar_preview(c, pic, Taskbar { edge, ..bar });
            });
        }
        // Style and icon shape: two choices each; icon style: three.
        let options: [BarOption; 3] = [
            (
                icons::MONITOR,
                "taskbar.style",
                "taskbar.style.desc",
                &["taskbar.style.docked", "taskbar.style.floating"],
                usize::from(bar.floating),
                Target::BarStyle,
            ),
            (
                icons::PALETTE,
                "taskbar.icons",
                "taskbar.icons.desc",
                &["taskbar.icons.colour", "taskbar.icons.soft", "taskbar.icons.minimal"],
                if bar.minimal_icons { 2 } else { usize::from(bar.soft_icons) },
                Target::IconStyle,
            ),
            (
                icons::SQUARE,
                "taskbar.shape",
                "taskbar.shape.desc",
                &["taskbar.shape.square", "taskbar.shape.round"],
                usize::from(bar.round_icons),
                Target::IconShape,
            ),
        ];
        for (i, (glyph, title, desc, labels, chosen, make)) in options.into_iter().enumerate() {
            self.head(c, option_card(i), glyph, tr(lang, title), tr(lang, desc));
            let hover = (0..labels.len()).find(|&k| self.hover == Some(make(k)));
            let name = |k: usize| tr(lang, labels[k]);
            let (font, seg) = (&self.f.medium14, option_seg(i));
            if labels.len() == 3 {
                ui::segmented(c, font, seg, [name(0), name(1), name(2)], chosen, hover);
            } else {
                ui::segmented(c, font, seg, [name(0), name(1)], chosen, hover);
            }
        }
        // Round icons in the whole system: only with round icons.
        let r = option_card(3);
        let state =
            if bar.round_icons { self.state(Target::ShapeEverywhere) } else { State::Disabled };
        self.head_in(
            c,
            r,
            if state == State::Disabled { State::Normal } else { state },
            icons::LAYOUT_GRID,
            tr(lang, "taskbar.everywhere"),
            tr(lang, "taskbar.everywhere.desc"),
        );
        let (tx, ty) = (r.right() - 20 - ui::TOGGLE_W, r.y + (r.h - ui::TOGGLE_H) / 2);
        ui::toggle(c, tx, ty, bar.round_icons && bar.shape_everywhere, state);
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
            Ok(()) => {
                let t = a.taskbar;
                println!(
                    "settings: appearance {} {}, wallpaper {}, taskbar {} {}{}{}",
                    a.theme.id(),
                    a.mode.id(),
                    a.wallpaper.id(),
                    t.edge.id(),
                    if t.floating { "floating" } else { "docked" },
                    if t.minimal_icons {
                        ", one-colour icons"
                    } else if t.soft_icons {
                        ", soft icons"
                    } else {
                        ""
                    },
                    match (t.round_icons, t.shape_everywhere) {
                        (false, _) => "",
                        (true, false) => ", round icons",
                        (true, true) => ", round icons everywhere",
                    },
                );
            }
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
        Target::BarEdge(i) => Some(with_bar(Taskbar { edge: BarEdge::ALL[i], ..look.taskbar })),
        // A floating bar starts with one-colour icons (they can be changed back).
        Target::BarStyle(i) => Some(with_bar(Taskbar {
            floating: i == 1,
            minimal_icons: look.taskbar.minimal_icons || (i == 1 && !look.taskbar.floating),
            soft_icons: look.taskbar.soft_icons && !(i == 1 && !look.taskbar.floating),
            ..look.taskbar
        })),
        Target::IconStyle(i) => {
            Some(with_bar(Taskbar { soft_icons: i == 1, minimal_icons: i == 2, ..look.taskbar }))
        }
        Target::IconShape(i) => Some(with_bar(Taskbar {
            round_icons: i == 1,
            shape_everywhere: i == 1 && look.taskbar.shape_everywhere,
            ..look.taskbar
        })),
        Target::ShapeEverywhere => Some(with_bar(Taskbar {
            shape_everywhere: !look.taskbar.shape_everywhere,
            ..look.taskbar
        })),
        _ => None,
    }
}

/// The current appearance with taskbar `taskbar`.
fn with_bar(taskbar: Taskbar) -> Appearance {
    Appearance { taskbar, ..theme::get() }
}
