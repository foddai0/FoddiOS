//! Settings: system preferences, laid out like desktop settings apps (a
//! navigation sidebar on the left, pages of setting cards on the right).
//!
//! Capabilities: 0 = display server endpoint (SEND, system client badge,
//! so it may arrange the screens), 1 = claude-d endpoint (SEND, Settings
//! badge, so it may turn on full control).
//! Start arguments: as for the welcome app (language and name length in
//! argument 0, the name in arguments 1..3).
//!
//! Pages: System (with Displays), Claude, About, and placeholders for sections
//! still to come. The Displays page shows the screens to scale: drag them
//! to arrange them, pick the main one, and choose how the pointer crosses
//! between them.

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::claude::Claude;
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, LAYER_NORMAL, MAX_OUTPUTS, Output, PLACE_AUTO,
    Surface,
};
use libfoddi::println;

libfoddi::entry!(main);

const W: i32 = 920;
const H: i32 = 630;
const SIDEBAR_W: i32 = 260;
const CONTENT_X: i32 = SIDEBAR_W + 24;
const CONTENT_W: i32 = W - CONTENT_X - 28;
const NAV_Y: i32 = 108;
const NAV_H: i32 = 36;
const CARD_RADIUS: i32 = 8;
/// Arrangement area of the Displays page.
const ARRANGE: Rect = Rect::new(CONTENT_X, 76, CONTENT_W, 220);
/// Screens dropped this close (desktop pixels) to lining up are aligned.
const SNAP: i32 = 64;

/// Sidebar sections: catalog key, icon glyph and colour.
const NAV: [(&str, &str, Color); 8] = [
    ("settings.nav.system", "S", Color::hex(0xec7a32)),
    ("settings.nav.personalization", "P", Color::hex(0xf97316)),
    ("settings.nav.network", "N", Color::hex(0x14b8a6)),
    ("settings.nav.apps", "A", Color::hex(0x8b5cf6)),
    ("settings.nav.accounts", "U", Color::hex(0x22c55e)),
    ("settings.nav.time", "L", Color::hex(0xf59e0b)),
    ("settings.nav.claude", "C", Color::hex(0xd97757)),
    ("settings.nav.about", "i", Color::hex(0x6b7280)),
];
const NAV_SYSTEM: usize = 0;
const NAV_CLAUDE: usize = 6;
const NAV_ABOUT: usize = 7;
/// Where the buffer shared with claude-d is mapped.
const CLAUDE_BUF: u64 = 0x1000_0000;

/// Rows of the System page: title and description keys, glyph, colour.
/// Only the first one (Displays) exists so far.
const SYSTEM_ROWS: [(&str, &str, &str, Color); 5] = [
    ("settings.displays", "settings.displays.desc", "D", Color::hex(0x3b82f6)),
    ("settings.sound", "settings.sound.desc", "A", Color::hex(0x14b8a6)),
    ("settings.notifications", "settings.notifications.desc", "N", Color::hex(0xf97316)),
    ("settings.power", "settings.power.desc", "P", Color::hex(0x22c55e)),
    ("settings.storage", "settings.storage.desc", "M", Color::hex(0x6b7280)),
];
const ROW_H: i32 = 68;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    /// A sidebar section.
    Section(usize),
    Displays,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Nav(usize),
    Row(usize),
    /// The "System" part of the Displays page title.
    Crumb,
    Monitor(usize),
    Main,
    Ease,
    FullControl,
}

/// Maps desktop coordinates into the arrangement area.
#[derive(Clone, Copy)]
struct View {
    /// Pixels in the area per 1000 desktop pixels.
    scale: i32,
    /// Window position of desktop point (bx, by).
    ox: i32,
    oy: i32,
    bx: i32,
    by: i32,
}

impl View {
    fn fit(outputs: &[Option<Output>; MAX_OUTPUTS]) -> View {
        let b = outputs
            .iter()
            .flatten()
            .fold(Rect::default(), |acc, o| acc.union(&Rect::new(o.x, o.y, o.width, o.height)));
        let area = Rect::new(ARRANGE.x + 24, ARRANGE.y + 56, ARRANGE.w - 48, ARRANGE.h - 72);
        // Leave room around the screens so one can be dragged beside or
        // below them.
        let scale = (area.w * 1000 / (b.w * 5 / 4).max(1))
            .min(area.h * 1000 / (b.h * 3 / 2).max(1))
            .clamp(10, 250);
        let (w, h) = (b.w * scale / 1000, b.h * scale / 1000);
        View {
            scale,
            ox: area.x + (area.w - w) / 2,
            oy: area.y + (area.h - h) / 2,
            bx: b.x,
            by: b.y,
        }
    }

    fn to_window(self, o: &Output) -> Rect {
        let x = self.ox + (o.x - self.bx) * self.scale / 1000;
        let y = self.oy + (o.y - self.by) * self.scale / 1000;
        Rect::new(x, y, o.width * self.scale / 1000, o.height * self.scale / 1000)
    }

    fn to_desktop(self, x: i32, y: i32) -> (i32, i32) {
        (self.bx + (x - self.ox) * 1000 / self.scale, self.by + (y - self.oy) * 1000 / self.scale)
    }
}

/// A screen being dragged in the arrangement area.
#[derive(Clone, Copy)]
struct Drag {
    index: usize,
    /// Pointer offset from the screen's top-left corner.
    grab: (i32, i32),
    /// Where the screen's top-left corner is drawn now.
    at: (i32, i32),
    moved: bool,
    view: View,
}

struct Settings<'a> {
    f: &'a Fonts,
    lang: Lang,
    name: Text<24>,
    page: Page,
    outputs: [Option<Output>; MAX_OUTPUTS],
    selected: usize,
    hover: Option<Target>,
    pressed: Option<Target>,
    drag: Option<Drag>,
    claude: Option<Claude>,
    /// (key saved, full control), or `None` without claude-d.
    claude_status: Option<(bool, bool)>,
}

fn rect(o: &Output) -> Rect {
    Rect::new(o.x, o.y, o.width, o.height)
}

impl Settings<'_> {
    fn count(&self) -> usize {
        self.outputs.iter().flatten().count()
    }

    fn ease(&self) -> bool {
        self.outputs[0].is_some_and(|o| o.ease)
    }

    fn reload(&mut self, d: &mut Display) {
        self.outputs = d.outputs();
        if self.selected >= self.count() {
            self.selected = 0;
        }
    }

    fn nav_rect(i: usize) -> Rect {
        Rect::new(12, NAV_Y + i as i32 * (NAV_H + 2), SIDEBAR_W - 24, NAV_H)
    }

    fn row_rect(i: usize) -> Rect {
        Rect::new(CONTENT_X, 80 + i as i32 * (ROW_H + 4), CONTENT_W, ROW_H)
    }

    /// The display card and its rows (resolution, position, main).
    fn display_card(&self) -> Rect {
        Rect::new(CONTENT_X, 342, CONTENT_W, 44 + 44 + 64)
    }

    fn main_row(&self) -> Rect {
        let c = self.display_card();
        Rect::new(c.x, c.y + 88, c.w, 64)
    }

    fn ease_row(&self) -> Rect {
        Rect::new(CONTENT_X, 538, CONTENT_W, 72)
    }

    fn toggle_at(row: Rect) -> (i32, i32) {
        (row.right() - 20 - ui::TOGGLE_W, row.y + (row.h - ui::TOGGLE_H) / 2)
    }

    fn crumb_rect(&self) -> Rect {
        let w = self.f.medium28.width(tr(self.lang, "settings.nav.system"));
        Rect::new(CONTENT_X, 20, w, 40)
    }

    fn target_at(&self, x: i32, y: i32) -> Option<Target> {
        if let Some(i) = (0..NAV.len()).find(|&i| Self::nav_rect(i).contains(x, y)) {
            return Some(Target::Nav(i));
        }
        match self.page {
            Page::Section(NAV_SYSTEM) => {
                (0..SYSTEM_ROWS.len()).find(|&i| Self::row_rect(i).contains(x, y)).map(Target::Row)
            }
            Page::Displays => {
                if self.crumb_rect().contains(x, y) {
                    return Some(Target::Crumb);
                }
                let view = View::fit(&self.outputs);
                for (i, o) in self.outputs.iter().enumerate() {
                    if o.is_some_and(|o| view.to_window(&o).contains(x, y)) {
                        return Some(Target::Monitor(i));
                    }
                }
                if self.main_row().contains(x, y) {
                    return Some(Target::Main);
                }
                if self.ease_row().contains(x, y) {
                    return Some(Target::Ease);
                }
                None
            }
            Page::Section(NAV_CLAUDE) => {
                self.full_control_row().contains(x, y).then_some(Target::FullControl)
            }
            Page::Section(_) => None,
        }
    }

    fn full_control_row(&self) -> Rect {
        Rect::new(CONTENT_X, 172, CONTENT_W, 92)
    }

    fn state(&self, t: Target) -> State {
        match (self.hover == Some(t), self.pressed == Some(t)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    // ---- drawing --------------------------------------------------------

    fn draw(&self, c: &mut Canvas) {
        c.fill_rect(Rect::new(0, 0, W, H), color::CANVAS);
        self.draw_sidebar(c);
        match self.page {
            Page::Section(NAV_SYSTEM) => self.draw_system(c),
            Page::Section(NAV_ABOUT) => self.draw_about(c),
            Page::Section(NAV_CLAUDE) => self.draw_claude(c),
            Page::Section(i) => self.draw_soon(c, i),
            Page::Displays => self.draw_displays(c),
        }
    }

    fn draw_sidebar(&self, c: &mut Canvas) {
        let f = self.f;
        // The user, as on the start of desktop settings apps.
        c.fill_circle(24 + 28, 24 + 28, 28, color::PRIMARY);
        let initial = self.name.as_str().get(..1).unwrap_or("?");
        let iw = f.medium20.width(initial);
        f.medium20.draw_centered_v(c, 52 - iw / 2, 24, 56, initial, color::ON_PRIMARY);
        f.semibold16.draw(c, 92, 48, self.name.as_str(), color::FOREGROUND);
        f.regular14.draw(c, 92, 68, tr(self.lang, "settings.account"), color::MUTED);

        let current = match self.page {
            Page::Section(i) => i,
            Page::Displays => NAV_SYSTEM,
        };
        for (i, (key, glyph, tile)) in NAV.iter().enumerate() {
            let r = Self::nav_rect(i);
            let state = self.state(Target::Nav(i));
            if i == current {
                c.fill_round_rect(r, 6, color::NAV_ACTIVE);
                c.fill_round_rect(Rect::new(r.x, r.y + 9, 3, r.h - 18), 1, color::PRIMARY);
            } else if state != State::Normal {
                c.fill_round_rect(r, 6, color::NAV_HOVER);
            }
            let t = Rect::new(r.x + 14, r.y + 7, 22, 22);
            c.fill_round_rect(t, 6, *tile);
            let gw = f.medium14.width(glyph);
            f.medium14.draw_centered_v(c, t.x + (t.w - gw) / 2, t.y, t.h, glyph, color::ON_PRIMARY);
            let text = if i == current { color::NAV_ACTIVE_TEXT } else { color::FOREGROUND };
            let font = if i == current { &f.medium14 } else { &f.regular14 };
            font.draw_centered_v(c, t.right() + 12, r.y, r.h, tr(self.lang, key), text);
        }
    }

    fn title(&self, c: &mut Canvas, text: &str) {
        self.f.medium28.draw(c, CONTENT_X, 52, text, color::FOREGROUND);
    }

    fn card(c: &mut Canvas, r: Rect, state: State) {
        let fill = match state {
            State::Hover => Color::hex(0x2d2c32),
            State::Pressed => color::CONTROL_HOVER,
            _ => color::SURFACE,
        };
        c.fill_round_rect(r, CARD_RADIUS, color::SEPARATOR);
        c.fill_round_rect(r.inset(1), CARD_RADIUS - 1, fill);
    }

    fn icon(&self, c: &mut Canvas, x: i32, y: i32, glyph: &str, tile: Color) {
        let t = Rect::new(x, y, 32, 32);
        c.fill_round_rect(t, 8, tile);
        let gw = self.f.medium16.width(glyph);
        self.f.medium16.draw_centered_v(
            c,
            t.x + (t.w - gw) / 2,
            t.y,
            t.h,
            glyph,
            color::ON_PRIMARY,
        );
    }

    fn draw_system(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.system"));
        for (i, (title, desc, glyph, tile)) in SYSTEM_ROWS.iter().enumerate() {
            let r = Self::row_rect(i);
            let ready = i == 0;
            let state = if ready { self.state(Target::Row(i)) } else { State::Normal };
            Self::card(c, r, state);
            self.icon(
                c,
                r.x + 20,
                r.y + 18,
                glyph,
                if ready { *tile } else { color::TILE_DISABLED },
            );
            f.medium14.draw(c, r.x + 68, r.y + 30, tr(self.lang, title), color::FOREGROUND);
            f.regular14.draw(c, r.x + 68, r.y + 50, tr(self.lang, desc), color::MUTED);
            if ready {
                ui::chevron(c, r.right() - 28, r.y + 29, color::MUTED);
            } else {
                let soon = tr(self.lang, "settings.soon");
                let w = f.regular14.width(soon);
                f.regular14.draw_centered_v(c, r.right() - 20 - w, r.y, r.h, soon, color::MUTED);
            }
        }
    }

    fn draw_soon(&self, c: &mut Canvas, section: usize) {
        self.title(c, tr(self.lang, NAV[section].0));
        let r = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 20, r.y + 20, NAV[section].1, color::TILE_DISABLED);
        let f = self.f;
        f.medium16.draw(c, r.x + 68, r.y + 34, tr(self.lang, "settings.soon"), color::FOREGROUND);
        let text = tr(self.lang, "settings.soon.text");
        f.regular14.draw_wrapped(c, r.x + 68, r.y + 58, r.w - 92, 20, text, color::MUTED);
    }

    fn draw_claude(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.claude"));
        // Connection.
        let head = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
        Self::card(c, head, State::Normal);
        self.icon(c, head.x + 20, head.y + 18, "C", Color::hex(0xd97757));
        let (title, desc) = match self.claude_status {
            Some((true, _)) => ("settings.claude.connected", "settings.claude.connected.desc"),
            Some((false, _)) => {
                ("settings.claude.disconnected", "settings.claude.disconnected.desc")
            }
            None => ("settings.claude.unavailable", "settings.claude.unavailable.desc"),
        };
        f.medium14.draw(c, head.x + 68, head.y + 32, tr(self.lang, title), color::FOREGROUND);
        f.regular14.draw(c, head.x + 68, head.y + 52, tr(self.lang, desc), color::MUTED);
        // Full control.
        let row = self.full_control_row();
        Self::card(c, row, State::Normal);
        let on = self.claude_status.is_some_and(|s| s.1);
        self.toggle_row(
            c,
            row,
            "settings.claude.full",
            "settings.claude.full.desc",
            on,
            Target::FullControl,
            true,
        );
        let note = tr(self.lang, "settings.claude.log");
        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            row.bottom() + 28,
            CONTENT_W - 8,
            20,
            note,
            color::MUTED,
        );
    }

    fn draw_about(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.about"));
        let head = Rect::new(CONTENT_X, 80, CONTENT_W, 88);
        Self::card(c, head, State::Normal);
        ui::logo(c, &f.medium28, Rect::new(head.x + 20, head.y + 20, 48, 48));
        f.medium20.draw(c, head.x + 84, head.y + 42, "FoddiOS", color::FOREGROUND);
        f.regular14.draw(c, head.x + 84, head.y + 64, "0.1.0 \u{2022} M16", color::MUTED);

        let mut screens = Text::<64>::new();
        for (n, o) in self.outputs.iter().flatten().enumerate() {
            let sep = if n == 0 { "" } else { ", " };
            let _ = write!(screens, "{sep}{} \u{d7} {}", o.width, o.height);
        }
        let rows = [
            (tr(self.lang, "about.version"), "0.1.0 (M16)"),
            (tr(self.lang, "about.kernel"), tr(self.lang, "about.kernel.value")),
            (tr(self.lang, "settings.displays.count"), screens.as_str()),
            (tr(self.lang, "about.language"), self.lang.native_name()),
        ];
        let card = Rect::new(CONTENT_X, 184, CONTENT_W, rows.len() as i32 * 44 + 8);
        Self::card(c, card, State::Normal);
        for (i, (label, value)) in rows.iter().enumerate() {
            let r = Rect::new(card.x + 20, card.y + 4 + i as i32 * 44, card.w - 40, 44);
            ui::property_row(c, &f.regular14, &f.medium14, r, label, value);
        }
    }

    fn draw_displays(&self, c: &mut Canvas) {
        let f = self.f;
        // Title with breadcrumb: "System > Displays".
        let crumb = self.crumb_rect();
        let system = tr(self.lang, "settings.nav.system");
        let crumb_color =
            if self.hover == Some(Target::Crumb) { color::FOREGROUND } else { color::MUTED };
        f.medium28.draw(c, crumb.x, 52, system, crumb_color);
        ui::chevron(c, crumb.right() + 12, 36, color::MUTED);
        f.medium28.draw(
            c,
            crumb.right() + 32,
            52,
            tr(self.lang, "settings.displays"),
            color::FOREGROUND,
        );

        // Arrangement.
        Self::card(c, ARRANGE, State::Normal);
        let hint =
            if self.count() > 1 { "settings.arrange.hint" } else { "settings.arrange.single" };
        f.regular14.draw_wrapped(
            c,
            ARRANGE.x + 20,
            ARRANGE.y + 26,
            ARRANGE.w - 40,
            20,
            tr(self.lang, hint),
            color::MUTED,
        );
        let view = self.drag.map_or(View::fit(&self.outputs), |d| d.view);
        let old = c.set_clip(ARRANGE.inset(1));
        for (i, o) in self.outputs.iter().enumerate() {
            let Some(o) = o else { continue };
            if self.drag.is_some_and(|d| d.index == i && d.moved) {
                continue;
            }
            self.monitor(c, view.to_window(o), i, o.primary);
        }
        if let Some(d) = self.drag.filter(|d| d.moved)
            && let Some(o) = self.outputs[d.index]
        {
            let r = view.to_window(&o);
            self.monitor(c, Rect::new(d.at.0, d.at.1, r.w, r.h), d.index, o.primary);
        }
        c.set_clip(old);

        // The selected display.
        let Some(o) = self.outputs[self.selected] else { return };
        let mut n = [0u8; 8];
        let mut num = Text::<4>::new();
        let _ = write!(num, "{}", self.selected + 1);
        let heading = tr_fmt(self.lang, "settings.display.n", num.as_str(), &mut n);
        let mut heading_buf = Text::<40>::new();
        let _ = heading_buf.write_str(heading);
        f.medium16.draw(c, CONTENT_X, 328, heading_buf.as_str(), color::FOREGROUND);
        let card = self.display_card();
        Self::card(c, card, State::Normal);
        let mut res = Text::<24>::new();
        let _ = write!(res, "{} \u{d7} {}", o.width, o.height);
        let mut pos = Text::<24>::new();
        let _ = write!(pos, "{}, {}", o.x, o.y);
        let rows = [("settings.resolution", res.as_str()), ("settings.position", pos.as_str())];
        for (i, (label, value)) in rows.iter().enumerate() {
            let r = Rect::new(card.x + 20, card.y + i as i32 * 44, card.w - 40, 44);
            f.regular14.draw_centered_v(c, r.x, r.y, r.h, tr(self.lang, label), color::FOREGROUND);
            let w = f.medium14.width(value);
            f.medium14.draw_centered_v(c, r.right() - w, r.y, r.h, value, color::MUTED);
            c.fill_rect(Rect::new(card.x + 1, r.bottom() - 1, card.w - 2, 1), color::SEPARATOR);
        }
        let main = self.main_row();
        self.toggle_row(
            c,
            main,
            "settings.main",
            "settings.main.desc",
            o.primary,
            Target::Main,
            false,
        );

        f.medium16.draw(c, CONTENT_X, 524, tr(self.lang, "settings.pointer"), color::FOREGROUND);
        let ease = self.ease_row();
        Self::card(c, ease, State::Normal);
        self.toggle_row(
            c,
            ease,
            "settings.ease",
            "settings.ease.desc",
            self.ease(),
            Target::Ease,
            true,
        );
    }

    /// A row with a title, a description and a switch on the right.
    #[allow(clippy::too_many_arguments)]
    fn toggle_row(
        &self,
        c: &mut Canvas,
        r: Rect,
        title: &str,
        desc: &str,
        on: bool,
        t: Target,
        wrap: bool,
    ) {
        let f = self.f;
        let (tx, ty) = Self::toggle_at(r);
        f.regular14.draw(
            c,
            r.x + 20,
            r.y + 26,
            foddi_locale::tr_dyn(self.lang, title),
            color::FOREGROUND,
        );
        let desc = foddi_locale::tr_dyn(self.lang, desc);
        if wrap {
            f.regular14.draw_wrapped(c, r.x + 20, r.y + 46, tx - r.x - 40, 18, desc, color::MUTED);
        } else {
            f.regular14.draw(c, r.x + 20, r.y + 46, desc, color::MUTED);
        }
        ui::toggle(c, tx, ty, on, self.state(t));
    }

    /// One screen of the arrangement, numbered like the screens list.
    fn monitor(&self, c: &mut Canvas, r: Rect, i: usize, primary: bool) {
        let r = r.inset(2);
        let selected = i == self.selected;
        let (fill, text) = if selected {
            (color::PRIMARY, color::ON_PRIMARY)
        } else if self.hover == Some(Target::Monitor(i)) {
            (color::NAV_ACTIVE, color::NAV_ACTIVE_TEXT)
        } else {
            (color::NAV_FILL, color::FOREGROUND)
        };
        c.fill_round_rect(
            r,
            6,
            if selected { color::PRIMARY_PRESSED } else { color::CONTROL_BORDER },
        );
        c.fill_round_rect(r.inset(1), 5, fill);
        let mut n = Text::<4>::new();
        let _ = write!(n, "{}", i + 1);
        let font = if r.h >= 48 { &self.f.medium28 } else { &self.f.medium16 };
        let w = font.width(n.as_str());
        if primary {
            // A taskbar mark along the bottom of the main screen.
            let bar = Rect::new(r.x + r.w / 2 - 12, r.bottom() - 8, 24, 3);
            c.fill_round_rect(bar, 1, text);
        }
        font.draw_centered_v(c, r.x + (r.w - w) / 2, r.y, r.h - 6, n.as_str(), text);
    }

    // ---- actions --------------------------------------------------------

    fn open(&mut self, page: Page) {
        self.page = page;
        let name = match page {
            Page::Displays => "displays",
            Page::Section(NAV_SYSTEM) => "system",
            Page::Section(NAV_ABOUT) => "about",
            Page::Section(NAV_CLAUDE) => {
                // Reach claude-d only when needed: it waits for the disk,
                // which a machine may not have.
                if self.claude.is_none() {
                    self.claude = Claude::connect(1, CLAUDE_BUF).ok();
                }
                self.claude_status = self.claude.as_mut().and_then(|c| c.status().ok());
                "claude"
            }
            Page::Section(_) => "soon",
        };
        println!("settings: page {name}");
    }

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Nav(i) => self.open(Page::Section(i)),
            Target::Row(0) => self.open(Page::Displays),
            Target::Row(_) => {}
            Target::Crumb => self.open(Page::Section(NAV_SYSTEM)),
            Target::Monitor(i) => self.selected = i,
            Target::Main => {
                if let Some(o) = self.outputs[self.selected].filter(|o| !o.primary) {
                    match d.configure_output(self.selected, o.x, o.y, true) {
                        Ok(()) => println!("settings: main display {}", self.selected + 1),
                        Err(e) => println!("settings: cannot change the main display: error {e}"),
                    }
                    self.reload(d);
                }
            }
            Target::FullControl => {
                if let (Some(cl), Some((_, on))) = (self.claude.as_mut(), self.claude_status) {
                    match cl.set_full_control(!on) {
                        Ok(()) => println!(
                            "settings: Claude full control {}",
                            if on { "off" } else { "on" }
                        ),
                        Err(e) => println!("settings: cannot change full control: error {e}"),
                    }
                    self.claude_status = cl.status().ok();
                }
            }
            Target::Ease => {
                let on = !self.ease();
                if d.set_pointer_ease(on).is_ok() {
                    println!("settings: ease {}", if on { "on" } else { "off" });
                }
                self.reload(d);
            }
        }
    }

    /// Where screen `index` goes when dropped at desktop (x, y): touching
    /// the nearest other screen, lined up with it when close.
    fn snap(&self, index: usize, x: i32, y: i32) -> (i32, i32) {
        let Some(me) = self.outputs[index] else { return (x, y) };
        let (w, h) = (me.width, me.height);
        let others =
            || self.outputs.iter().enumerate().filter(|(j, _)| *j != index).filter_map(|(_, o)| *o);
        let align = |v: i32, start: i32, end: i32, size: i32| {
            if (v - start).abs() < SNAP {
                start
            } else if (v + size - end).abs() < SNAP {
                end - size
            } else {
                v
            }
        };
        let mut best: Option<((i32, i32), i64)> = None;
        for o in others() {
            let ys = align(y.clamp(o.y - h + 1, o.y + o.height - 1), o.y, o.y + o.height, h);
            let xs = align(x.clamp(o.x - w + 1, o.x + o.width - 1), o.x, o.x + o.width, w);
            let candidates =
                [(o.x + o.width, ys), (o.x - w, ys), (xs, o.y + o.height), (xs, o.y - h)];
            for (cx, cy) in candidates {
                let r = Rect::new(cx, cy, w, h);
                if others().any(|p| !rect(&p).intersect(&r).is_empty()) {
                    continue;
                }
                let dist = ((cx - x) as i64).pow(2) + ((cy - y) as i64).pow(2);
                if best.is_none_or(|(_, b)| dist < b) {
                    best = Some(((cx, cy), dist));
                }
            }
        }
        best.map_or((me.x, me.y), |(p, _)| p)
    }

    /// Returns true if the window needs redrawing.
    fn event(&mut self, d: &mut Display, e: Event) -> bool {
        if e.is(EventKind::OutputsChanged) {
            self.reload(d);
            return true;
        }
        let target = if e.is(EventKind::Leave) { None } else { self.target_at(e.x, e.y) };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            if let Some(mut drag) = self.drag
                && e.is(EventKind::MouseMove)
            {
                let at = (e.x - drag.grab.0, e.y - drag.grab.1);
                drag.moved |= (at.0 - drag.at.0).abs() + (at.1 - drag.at.1).abs() > 2 || drag.moved;
                if drag.moved {
                    drag.at = at;
                }
                self.drag = Some(drag);
                return drag.moved;
            }
            if target != self.hover {
                self.hover = target;
                return true;
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            println!("settings: click at {},{} on {:?}", e.x, e.y, target);
            self.pressed = target;
            if let Some(Target::Monitor(i)) = target
                && let Some(o) = self.outputs[i]
            {
                let view = View::fit(&self.outputs);
                let r = view.to_window(&o);
                self.drag = Some(Drag {
                    index: i,
                    grab: (e.x - r.x, e.y - r.y),
                    at: (r.x, r.y),
                    moved: false,
                    view,
                });
            }
            return true;
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            if let Some(drag) = self.drag.take()
                && drag.moved
            {
                let (x, y) = drag.view.to_desktop(drag.at.0, drag.at.1);
                let (x, y) = self.snap(drag.index, x, y);
                self.selected = drag.index;
                let primary = self.outputs[drag.index].is_some_and(|o| o.primary);
                match d.configure_output(drag.index, x, y, primary) {
                    Ok(()) => println!("settings: display {} moved to {x},{y}", drag.index + 1),
                    Err(e) => println!(
                        "settings: display {} cannot go to {x},{y}: error {e}",
                        drag.index + 1
                    ),
                }
                self.reload(d);
                return true;
            }
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
            return true;
        }
        false
    }
}

fn main() -> i32 {
    let args = libfoddi::start_args();
    let lang = Lang::from_index(args[0] & 0xff);
    let mut name_bytes = [0u8; 24];
    for (k, w) in args[1..4].iter().enumerate() {
        name_bytes[k * 8..k * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    let len = ((args[0] >> 8) as usize).min(24);
    let mut name = Text::<24>::new();
    let _ = name.write_str(core::str::from_utf8(&name_bytes[..len]).unwrap_or(""));

    let Ok(mut d) = Display::connect(0) else { return 1 };
    let f = Fonts::load();
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.settings"),
    ) else {
        return 1;
    };
    let mut s = Settings {
        f: &f,
        lang,
        name,
        page: Page::Section(NAV_SYSTEM),
        outputs: [None; MAX_OUTPUTS],
        selected: 0,
        hover: None,
        pressed: None,
        drag: None,
        claude: None,
        claude_status: None,
    };
    s.reload(&mut d);
    let redraw = |s: &Settings, win: &mut Surface, d: &Display| {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        s.draw(&mut c);
        let _ = d.present_all(win);
    };
    redraw(&s, &mut win, &d);
    let _ = d.show(&win, true);
    println!("settings: ready, {} display(s)", s.count());

    loop {
        if d.wait().is_err() {
            return 1;
        }
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("settings: closed");
                return 0;
            }
            dirty |= s.event(&mut d, e);
        }
        if dirty {
            redraw(&s, &mut win, &d);
        }
    }
}
