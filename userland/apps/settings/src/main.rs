//! Settings: system preferences, laid out like desktop settings apps (a
//! navigation sidebar on the left, pages of setting cards on the right).
//!
//! Capabilities: 0 = display server endpoint (SEND, system client badge,
//! so it may arrange the screens), 1 = claude-d endpoint (SEND, Settings
//! badge, so it may turn on full control), 2 = vfs (SEND, to read the
//! web administration panel's state), 3 = the update service's endpoint
//! (SEND), 4 = `storaged` (SEND).
//! Start arguments: as for the welcome app (language and name length in
//! argument 0, the name in arguments 1..3).
//!
//! Pages: System (with Displays), Claude, Updates, About, and placeholders for sections
//! still to come. The Displays page shows the screens to scale: drag them
//! to arrange them, pick the main one, and choose how the pointer crosses
//! between them.

#![no_std]
#![no_main]

mod storage;

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::icons;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::claude::Claude;
use libfoddi::display::{
    Display, Event, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, MAX_OUTPUTS, Output,
    PLACE_AUTO, Surface, key,
};
use libfoddi::println;
use libfoddi::syscall::{EACCES, EINVAL, ENODEV};
use libfoddi::update::{self, Updates};

libfoddi::entry!(main);

/// Window size at start. A maximized window keeps this layout at its top
/// left; the rest is background.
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

/// Sidebar sections: catalog key and icon.
const NAV: [(&str, Icon); 10] = [
    ("settings.nav.home", icons::HOUSE),
    ("settings.nav.system", icons::MONITOR),
    ("settings.nav.personalization", icons::PAINTBRUSH),
    ("settings.nav.network", icons::WIFI),
    ("settings.nav.apps", icons::LAYOUT_GRID),
    ("settings.nav.accounts", icons::USER),
    ("settings.nav.time", icons::GLOBE),
    ("settings.nav.claude", icons::SPARKLES),
    ("settings.nav.updates", icons::REFRESH_CW),
    ("settings.nav.about", icons::INFO),
];
const NAV_HOME: usize = 0;
const NAV_SYSTEM: usize = 1;
const NAV_CLAUDE: usize = 7;
const NAV_UPDATES: usize = 8;
const NAV_ABOUT: usize = 9;
/// The Updates page: status card and its button.
const UPDATE_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 108);
const UPDATE_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 140, 80 + 37, 140, 34);
/// The update service's endpoint.
const UPDATES: libfoddi::ipc::Handle = 3;
/// Rows of the "Recommended settings" card on Home: title key, icon and
/// the page they open.
const HOME_ROWS: [(&str, Icon, Page); 3] = [
    ("settings.displays", icons::MONITOR, Page::Displays),
    ("settings.nav.claude", icons::SPARKLES, Page::Section(NAV_CLAUDE)),
    ("settings.nav.about", icons::INFO, Page::Section(NAV_ABOUT)),
];
/// The Home page's cards.
const HOME_LEFT: Rect = Rect::new(CONTENT_X, 168, 300, 228);
const HOME_RIGHT: Rect = Rect::new(CONTENT_X + 312, 168, CONTENT_W - 312, 228);
const HOME_ROW_H: i32 = 48;
/// The Claude page: connection card and the key field in it.
const CLAUDE_HEAD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
const KEY_CARD: Rect = Rect::new(CONTENT_X, 172, CONTENT_W, 150);
const KEY_FIELD: Rect = Rect::new(CONTENT_X + 20, 172 + 44, CONTENT_W - 40 - 112, 34);
const KEY_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 100, 172 + 44, 100, 34);
const KEY_MAX: usize = 256;
/// Where the buffer shared with claude-d is mapped.
const CLAUDE_BUF: u64 = 0x1000_0000;
const VFS: libfoddi::ipc::Handle = 2;
/// Disk management (`storaged`).
const STORAGE: libfoddi::ipc::Handle = 4;
const DISK_BUF: u64 = 0x2000_0000;
/// The display notification's bit that storaged signals when disks change.
const DISKS_CHANGED: u64 = 1 << 4;

/// How to reach the web administration panel, as `webadmin` publishes it
/// in `FoddiOS/server`.
struct Remote {
    url: Text<40>,
    /// Shown until the administrator password is set.
    code: Text<16>,
}

/// Reads `FoddiOS/server` from the disk.
fn read_remote() -> Option<Remote> {
    let mut m = libfoddi::fs::Mount::connect(VFS, "disk", DISK_BUF).ok()?;
    let f = m.open("FoddiOS/server").ok()?;
    let mut buf = [0u8; 128];
    let n = m.read(&f, 0, &mut buf).unwrap_or(0);
    m.close(f);
    let text = core::str::from_utf8(&buf[..n]).ok()?;
    let mut r = Remote { url: Text::new(), code: Text::new() };
    for line in text.lines() {
        match line.split_once('=') {
            Some(("url", v)) => {
                let _ = r.url.write_str(v);
            }
            Some(("setup_code", v)) => {
                let _ = r.code.write_str(v);
            }
            _ => {}
        }
    }
    (!r.url.as_str().is_empty()).then_some(r)
}

/// Rows of the System page: title and description keys and icon. Only
/// the first one (Displays) exists so far.
const SYSTEM_ROWS: [(&str, &str, Icon); 5] = [
    ("settings.displays", "settings.displays.desc", icons::MONITOR),
    ("settings.sound", "settings.sound.desc", icons::VOLUME_2),
    ("settings.notifications", "settings.notifications.desc", icons::BELL),
    ("settings.power", "settings.power.desc", icons::POWER),
    ("settings.storage", "settings.storage.desc", icons::HARD_DRIVE),
];
/// The Storage row of the System page.
const SYSTEM_STORAGE: usize = 4;
const ROW_H: i32 = 64;
/// Where the System page's rows start (below the device header).
const ROWS_Y: i32 = 168;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    /// A sidebar section.
    Section(usize),
    Displays,
    /// System > Storage: disks and partitions.
    Storage,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Nav(usize),
    Row(usize),
    /// A row of the "Recommended settings" card on Home.
    HomeRow(usize),
    /// The button of the Claude card on Home.
    HomeClaude,
    KeyField,
    Connect,
    Disconnect,
    /// The "System" part of the Displays page title.
    Crumb,
    Monitor(usize),
    Main,
    Ease,
    FullControl,
    /// "Check now" or "Restart now" on the Updates page.
    UpdateButton,
    /// The Storage page: a disk tab, an item of its layout, a button.
    DiskTab(usize),
    Item(usize),
    Storage(storage::Action),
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
    /// The API key being typed on the Claude page.
    key: [u8; KEY_MAX],
    key_len: usize,
    /// What happened to the last key (catalog key, is an error).
    key_note: Option<(&'static str, bool)>,
    updates: Updates,
    /// The update service's last answer; `None` when it did not answer.
    update_status: Option<update::Status>,
    /// A check for updates was asked: it runs after the next redraw, so
    /// the page can say so first.
    checking: bool,
    /// The web administration panel, if it runs.
    remote: Option<Remote>,
    storage: storage::Page,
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
        Rect::new(CONTENT_X, ROWS_Y + i as i32 * (ROW_H + 4), CONTENT_W, ROW_H)
    }

    fn home_row(i: usize) -> Rect {
        Rect::new(
            HOME_LEFT.x + 8,
            HOME_LEFT.y + 76 + i as i32 * HOME_ROW_H,
            HOME_LEFT.w - 16,
            HOME_ROW_H,
        )
    }

    fn home_button(&self) -> Rect {
        let label = tr(self.lang, "settings.home.claude.open");
        let w = ui::button_width(&self.f.medium14, label);
        Rect::new(HOME_RIGHT.x + 20, HOME_RIGHT.bottom() - 20 - 32, w, 32)
    }

    fn disconnect_button(&self) -> Rect {
        let label = tr(self.lang, "claude.disconnect");
        let w = ui::button_width(&self.f.medium14, label);
        Rect::new(CLAUDE_HEAD.right() - 20 - w, CLAUDE_HEAD.y + 22, w, 32)
    }

    fn connected(&self) -> bool {
        self.claude_status.is_some_and(|s| s.0)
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

    /// A page title under System, with the breadcrumb: "System > `page`".
    fn crumb_title(&self, c: &mut Canvas, page: &str) {
        let f = self.f;
        let crumb = self.crumb_rect();
        let system = tr(self.lang, "settings.nav.system");
        let crumb_color =
            if self.hover == Some(Target::Crumb) { color::FOREGROUND } else { color::MUTED };
        f.medium28.draw(c, crumb.x, 52, system, crumb_color);
        ui::chevron(c, crumb.right() + 12, 36, color::MUTED);
        f.medium28.draw(c, crumb.right() + 32, 52, page, color::FOREGROUND);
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
            Page::Section(NAV_HOME) => {
                if self.home_button().contains(x, y) {
                    return Some(Target::HomeClaude);
                }
                (0..HOME_ROWS.len())
                    .find(|&i| Self::home_row(i).contains(x, y))
                    .map(Target::HomeRow)
            }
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
                if self.connected() && self.disconnect_button().contains(x, y) {
                    return Some(Target::Disconnect);
                }
                if !self.connected() && self.claude_status.is_some() {
                    if KEY_FIELD.contains(x, y) {
                        return Some(Target::KeyField);
                    }
                    if KEY_BUTTON.contains(x, y) {
                        return Some(Target::Connect);
                    }
                }
                self.full_control_row().contains(x, y).then_some(Target::FullControl)
            }
            Page::Storage => self.storage_target(x, y),
            Page::Section(NAV_UPDATES) => (self.update_action().is_some()
                && UPDATE_BUTTON.contains(x, y))
            .then_some(Target::UpdateButton),
            Page::Section(_) => None,
        }
    }

    /// The label key of the Updates page's button, if it has one.
    fn update_action(&self) -> Option<&'static str> {
        use update::State::*;
        match self.update_status?.state {
            _ if self.checking => None,
            Pending => Some("settings.updates.restart"),
            NotChecked | UpToDate | Failed => Some("settings.updates.check"),
            Live | NoServer => None,
        }
    }

    /// The running version, such as "0.19.0 (build 1765432100)".
    fn version_text(&self) -> Text<48> {
        let mut t = Text::<48>::new();
        match self.update_status {
            Some(s) if s.build != 0 => {
                let _ = write!(t, "{} (build {})", libfoddi::VERSION, s.build);
            }
            _ => {
                let _ = t.write_str(libfoddi::VERSION);
            }
        }
        t
    }

    fn full_control_row(&self) -> Rect {
        // Below the key card while Claude is not connected.
        let y = if self.connected() || self.claude_status.is_none() { 172 } else { 338 };
        Rect::new(CONTENT_X, y, CONTENT_W, 92)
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
        c.fill_rect(c.bounds(), color::CANVAS);
        self.draw_sidebar(c);
        match self.page {
            Page::Section(NAV_HOME) => self.draw_home(c),
            Page::Section(NAV_SYSTEM) => self.draw_system(c),
            Page::Section(NAV_ABOUT) => self.draw_about(c),
            Page::Section(NAV_CLAUDE) => self.draw_claude(c),
            Page::Section(NAV_UPDATES) => self.draw_updates(c),
            Page::Section(i) => self.draw_soon(c, i),
            Page::Displays => self.draw_displays(c),
            Page::Storage => self.draw_storage(c),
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
            Page::Displays | Page::Storage => NAV_SYSTEM,
        };
        // Pill-shaped rows with a Lucide icon, as in Maestrale's sidebar.
        for (i, (key, glyph)) in NAV.iter().enumerate() {
            let r = Self::nav_rect(i);
            let state = self.state(Target::Nav(i));
            if i == current {
                c.fill_round_rect(r, r.h / 2, color::NAV_ACTIVE);
            } else if state != State::Normal {
                c.fill_round_rect(r, r.h / 2, color::NAV_HOVER);
            }
            let text = if i == current { color::NAV_ACTIVE_TEXT } else { color::FOREGROUND };
            icon::draw(c, *glyph, r.x + 14, r.y + (r.h - 18) / 2, 18, text);
            let font = if i == current { &f.medium14 } else { &f.regular14 };
            font.draw_centered_v(c, r.x + 44, r.y, r.h, tr(self.lang, key), text);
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

    /// A row icon: the Lucide glyph on a soft rounded tile.
    fn icon(&self, c: &mut Canvas, x: i32, y: i32, glyph: Icon, ready: bool) {
        let t = Rect::new(x, y, 32, 32);
        c.fill_round_rect(t, 8, if ready { color::NAV_FILL } else { color::CANVAS });
        let tint = if ready { color::FOREGROUND } else { color::MUTED };
        icon::draw(c, glyph, t.x + 7, t.y + 7, 18, tint);
    }

    /// The device header at the top of Home and System: a small picture
    /// of the desktop, the system name and version.
    fn device_header(&self, c: &mut Canvas) {
        let f = self.f;
        let pic = Rect::new(CONTENT_X, 80, 112, 68);
        c.fill_round_rect(pic, 8, color::CONTROL_BORDER);
        let inner = pic.inset(2);
        c.fill_gradient(inner, Color::hex(0x6b3a1c), Color::hex(0x24140e));
        c.fill_circle(
            inner.x + inner.w * 3 / 4,
            inner.y + inner.h * 3 / 4,
            14,
            Color::hex(0xb8602a),
        );
        c.fill_rect(Rect::new(inner.x, inner.y, inner.w, 5), Color::hex(0x141317));
        c.fill_round_rect(
            Rect::new(inner.x + inner.w / 2 - 18, inner.bottom() - 9, 36, 6),
            3,
            Color::hex(0x3a3034),
        );
        f.semibold16.draw(c, pic.right() + 16, pic.y + 28, "FoddiOS", color::FOREGROUND);
        let mut vbuf = [0u8; 64];
        let version =
            tr_fmt(self.lang, "settings.device.version", self.version_text().as_str(), &mut vbuf);
        f.regular14.draw(c, pic.right() + 16, pic.y + 48, version, color::MUTED);
        // Quick status on the right: screens and Claude.
        let mut n = Text::<4>::new();
        let _ = write!(n, "{}", self.count());
        let mut buf = [0u8; 48];
        let screens = tr_fmt(self.lang, "settings.home.screens", n.as_str(), &mut buf);
        let claude = match self.claude_status {
            Some((true, _)) => tr(self.lang, "settings.home.connected"),
            Some((false, _)) => tr(self.lang, "settings.home.not_connected"),
            None => tr(self.lang, "settings.home.unavailable"),
        };
        let items = [
            (icons::MONITOR, tr(self.lang, "settings.displays"), screens),
            (icons::SPARKLES, "Claude", claude),
        ];
        let mut x = CONTENT_X + CONTENT_W;
        for (glyph, title, value) in items.iter().rev() {
            let w = f.medium14.width(title).max(f.regular14.width(value)) + 30;
            x -= w + 12;
            icon::draw(c, *glyph, x, pic.y + 16, 20, color::PRIMARY);
            f.medium14.draw(c, x + 30, pic.y + 28, title, color::FOREGROUND);
            f.regular14.draw(c, x + 30, pic.y + 48, value, color::MUTED);
        }
    }

    fn draw_home(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.home"));
        self.device_header(c);
        // Recommended settings.
        Self::card(c, HOME_LEFT, State::Normal);
        f.semibold16.draw(
            c,
            HOME_LEFT.x + 20,
            HOME_LEFT.y + 34,
            tr(self.lang, "settings.home.recommended"),
            color::FOREGROUND,
        );
        f.regular14.draw(
            c,
            HOME_LEFT.x + 20,
            HOME_LEFT.y + 56,
            tr(self.lang, "settings.home.recommended.desc"),
            color::MUTED,
        );
        for (i, (key, glyph, _)) in HOME_ROWS.iter().enumerate() {
            let r = Self::home_row(i);
            if self.state(Target::HomeRow(i)) != State::Normal {
                c.fill_round_rect(r, 8, color::CONTROL_HOVER);
            }
            c.fill_rect(Rect::new(r.x + 12, r.y, r.w - 24, 1), color::SEPARATOR);
            icon::draw(c, *glyph, r.x + 12, r.y + (r.h - 18) / 2, 18, color::FOREGROUND);
            f.regular14.draw_centered_v(
                c,
                r.x + 42,
                r.y,
                r.h,
                tr(self.lang, key),
                color::FOREGROUND,
            );
            ui::chevron(c, r.right() - 20, r.y + r.h / 2 - 5, color::MUTED);
        }
        // Claude.
        let r = HOME_RIGHT;
        Self::card(c, r, State::Normal);
        let t = Rect::new(r.x + 20, r.y + 20, 40, 40);
        c.fill_round_rect(t, 10, color::BRAND_SOFT);
        icon::draw(c, icons::SPARKLES, t.x + 9, t.y + 9, 22, color::NAV_ACTIVE_TEXT);
        f.semibold16.draw(
            c,
            r.x + 20,
            r.y + 90,
            tr(self.lang, "settings.home.claude"),
            color::FOREGROUND,
        );
        let text =
            if self.connected() { "settings.home.claude.on" } else { "settings.home.claude.off" };
        f.regular14.draw_wrapped(
            c,
            r.x + 20,
            r.y + 114,
            r.w - 40,
            20,
            tr(self.lang, text),
            color::MUTED,
        );
        let b = self.home_button();
        let kind = if self.connected() { ButtonKind::Secondary } else { ButtonKind::Primary };
        ui::button(
            c,
            &f.medium14,
            b,
            tr(self.lang, "settings.home.claude.open"),
            kind,
            self.state(Target::HomeClaude),
        );
    }

    fn draw_system(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.system"));
        self.device_header(c);
        for (i, (title, desc, glyph)) in SYSTEM_ROWS.iter().enumerate() {
            let r = Self::row_rect(i);
            let ready = i == 0 || i == SYSTEM_STORAGE;
            let state = if ready { self.state(Target::Row(i)) } else { State::Normal };
            Self::card(c, r, state);
            self.icon(c, r.x + 18, r.y + 16, *glyph, ready);
            f.medium14.draw(c, r.x + 66, r.y + 28, tr(self.lang, title), color::FOREGROUND);
            f.regular14.draw(c, r.x + 66, r.y + 48, tr(self.lang, desc), color::MUTED);
            if ready {
                ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::MUTED);
            } else {
                let soon = tr(self.lang, "settings.soon");
                let w = f.regular14.width(soon);
                f.regular14.draw_centered_v(c, r.right() - 20 - w, r.y, r.h, soon, color::MUTED);
            }
        }
        // The web administration panel: its address and, until the
        // password is set, the setup code it asks for.
        let r = Self::row_rect(SYSTEM_ROWS.len());
        Self::card(c, r, State::Normal);
        let ready = self.remote.is_some();
        self.icon(c, r.x + 18, r.y + 16, icons::SERVER, ready);
        f.medium14.draw(c, r.x + 66, r.y + 28, tr(self.lang, "settings.remote"), color::FOREGROUND);
        match &self.remote {
            Some(remote) => {
                let desc = tr(self.lang, "settings.remote.open");
                f.regular14.draw(c, r.x + 66, r.y + 48, desc, color::MUTED);
                let mut code = [0u8; 64];
                let (right, accent) = if remote.code.as_str().is_empty() {
                    (tr(self.lang, "settings.remote.ready"), false)
                } else {
                    (
                        tr_fmt(self.lang, "settings.remote.code", remote.code.as_str(), &mut code),
                        true,
                    )
                };
                let url = remote.url.as_str();
                let w = f.medium14.width(url);
                f.medium14.draw(c, r.right() - 20 - w, r.y + 28, url, color::NAV_ACTIVE_TEXT);
                let w = f.regular14.width(right);
                let tint = if accent { color::FOREGROUND } else { color::MUTED };
                f.regular14.draw(c, r.right() - 20 - w, r.y + 48, right, tint);
            }
            None => {
                let desc = tr(self.lang, "settings.remote.none");
                f.regular14.draw(c, r.x + 66, r.y + 48, desc, color::MUTED);
            }
        }
    }

    fn draw_soon(&self, c: &mut Canvas, section: usize) {
        self.title(c, tr(self.lang, NAV[section].0));
        let r = Rect::new(CONTENT_X, 80, CONTENT_W, 104);
        Self::card(c, r, State::Normal);
        self.icon(c, r.x + 20, r.y + 20, NAV[section].1, false);
        let f = self.f;
        f.medium16.draw(c, r.x + 68, r.y + 34, tr(self.lang, "settings.soon"), color::FOREGROUND);
        let text = tr(self.lang, "settings.soon.text");
        f.regular14.draw_wrapped(c, r.x + 68, r.y + 58, r.w - 92, 20, text, color::MUTED);
    }

    fn draw_updates(&self, c: &mut Canvas) {
        use update::State::*;
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.updates"));
        let r = UPDATE_CARD;
        Self::card(c, r, State::Normal);
        let (glyph, tint, title) = match self.update_status.map(|s| s.state) {
            _ if self.checking => (icons::REFRESH_CW, color::PRIMARY, "settings.updates.checking"),
            None => (icons::CIRCLE_ALERT, color::MUTED, "settings.updates.unavailable"),
            Some(Live) => (icons::INFO, color::MUTED, "settings.updates.live"),
            Some(NoServer) => (icons::INFO, color::MUTED, "settings.updates.no_server"),
            Some(NotChecked) => (icons::REFRESH_CW, color::MUTED, "settings.updates.not_checked"),
            Some(UpToDate) => (icons::CIRCLE_CHECK, color::SUCCESS, "settings.updates.up_to_date"),
            Some(Pending) => (icons::DOWNLOAD, color::PRIMARY, "settings.updates.pending"),
            Some(Failed) => (icons::CIRCLE_ALERT, color::WARNING, "settings.updates.failed"),
        };
        let t = Rect::new(r.x + 20, r.y + 34, 40, 40);
        c.fill_round_rect(t, 10, color::NAV_FILL);
        icon::draw(c, glyph, t.x + 9, t.y + 9, 22, tint);
        let mut buf = [0u8; 96];
        let pending = self.update_status.as_ref().map_or("", |s| s.pending_name());
        let title = tr_fmt(l, title, pending, &mut buf);
        f.semibold16.draw(c, r.x + 76, r.y + 42, title, color::FOREGROUND);
        // "FoddiOS 0.19.0 (build ...)", then "Last checked at 14:05".
        let mut vbuf = [0u8; 80];
        let version = self.version_text();
        let running = tr_fmt(l, "settings.updates.running", version.as_str(), &mut vbuf);
        f.regular14.draw(c, r.x + 76, r.y + 64, running, color::MUTED);
        if let Some(s) = self.update_status.filter(|s| s.checked_ms != 0) {
            let at = foddi_locale::time::local(s.checked_ms);
            let mut hm = Text::<8>::new();
            let _ = write!(hm, "{:02}:{:02}", at.hour, at.minute);
            let mut cbuf = [0u8; 48];
            let checked = tr_fmt(l, "settings.updates.checked", hm.as_str(), &mut cbuf);
            f.regular14.draw(c, r.x + 76, r.y + 84, checked, color::MUTED);
        }
        if let Some(label) = self.update_action() {
            let kind = if label == "settings.updates.restart" {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            };
            ui::button(
                c,
                &f.medium14,
                UPDATE_BUTTON,
                tr(l, label),
                kind,
                self.state(Target::UpdateButton),
            );
        }
        // How updates work.
        let info = Rect::new(CONTENT_X, UPDATE_CARD.bottom() + 16, CONTENT_W, 148);
        Self::card(c, info, State::Normal);
        f.semibold16.draw(
            c,
            info.x + 20,
            info.y + 34,
            tr(l, "settings.updates.how"),
            color::FOREGROUND,
        );
        f.regular14.draw_wrapped(
            c,
            info.x + 20,
            info.y + 58,
            info.w - 40,
            20,
            tr(l, "settings.updates.how.text"),
            color::MUTED,
        );
    }

    /// Asks the update service for its status (or to check now).
    fn refresh_updates(&mut self, check: bool) {
        let result = if check { self.updates.check() } else { self.updates.status() };
        self.update_status = result.ok();
        match self.update_status {
            Some(s) => println!("settings: updates: {:?}, {} build {}", s.state, s.name(), s.build),
            None => println!("settings: the update service did not answer"),
        }
    }

    fn draw_claude(&self, c: &mut Canvas) {
        let f = self.f;
        self.title(c, tr(self.lang, "settings.nav.claude"));
        // Connection.
        let head = CLAUDE_HEAD;
        Self::card(c, head, State::Normal);
        let t = Rect::new(head.x + 20, head.y + 18, 40, 40);
        c.fill_round_rect(t, 10, color::BRAND_SOFT);
        icon::draw(c, icons::SPARKLES, t.x + 9, t.y + 9, 22, color::NAV_ACTIVE_TEXT);
        let (title, desc) = match self.claude_status {
            Some((true, _)) => ("settings.claude.connected", "settings.claude.connected.desc"),
            Some((false, _)) => {
                ("settings.claude.disconnected", "settings.claude.disconnected.desc")
            }
            None => ("settings.claude.unavailable", "settings.claude.unavailable.desc"),
        };
        f.medium14.draw(c, head.x + 76, head.y + 32, tr(self.lang, title), color::FOREGROUND);
        f.regular14.draw(c, head.x + 76, head.y + 52, tr(self.lang, desc), color::MUTED);
        if self.connected() {
            let label = tr(self.lang, "claude.disconnect");
            let state = self.state(Target::Disconnect);
            ui::button(
                c,
                &f.medium14,
                self.disconnect_button(),
                label,
                ButtonKind::Secondary,
                state,
            );
        } else if self.claude_status.is_some() {
            // The key can be entered here as well as in the Claude app.
            let r = KEY_CARD;
            Self::card(c, r, State::Normal);
            f.medium14.draw(
                c,
                r.x + 20,
                r.y + 30,
                tr(self.lang, "claude.key.label"),
                color::FOREGROUND,
            );
            let mut shown = [0u8; KEY_MAX];
            let n = self.key_len.min(48);
            // Show the start of the key, then dots: it is a secret.
            shown[..n].copy_from_slice(&self.key[..n]);
            let shown = core::str::from_utf8(&shown[..n]).unwrap_or("");
            ui::text_field(
                c,
                &f.regular14,
                KEY_FIELD,
                shown,
                tr(self.lang, "claude.key.placeholder"),
                true,
                true,
            );
            let enabled = self.key_len > 0;
            let state = if enabled { self.state(Target::Connect) } else { State::Disabled };
            ui::button(
                c,
                &f.medium14,
                KEY_BUTTON,
                tr(self.lang, "claude.connect"),
                ButtonKind::Primary,
                state,
            );
            let (note, col) = match self.key_note {
                Some((k, true)) => (tr(self.lang, k), color::DANGER),
                Some((k, false)) => (tr(self.lang, k), color::MUTED),
                None => (tr(self.lang, "settings.claude.key.where"), color::MUTED),
            };
            f.regular14.draw_wrapped(c, r.x + 20, r.y + 104, r.w - 40, 19, note, col);
        }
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
        let version = self.version_text();
        f.regular14.draw(c, head.x + 84, head.y + 64, version.as_str(), color::MUTED);

        let mut screens = Text::<64>::new();
        for (n, o) in self.outputs.iter().flatten().enumerate() {
            let sep = if n == 0 { "" } else { ", " };
            let _ = write!(screens, "{sep}{} \u{d7} {}", o.width, o.height);
        }
        let rows = [
            (tr(self.lang, "about.version"), version.as_str()),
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
        self.crumb_title(c, tr(self.lang, "settings.displays"));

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
            Page::Storage => {
                self.storage.item = None;
                self.storage.confirm = None;
                self.storage.note = None;
                self.storage.reload();
                "storage"
            }
            Page::Section(NAV_HOME) => "home",
            Page::Section(NAV_SYSTEM) => "system",
            Page::Section(NAV_ABOUT) => "about",
            Page::Section(NAV_UPDATES) => {
                self.refresh_updates(false);
                "updates"
            }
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

    /// Checks and saves the typed key through claude-d.
    fn connect(&mut self) {
        let Some(cl) = self.claude.as_mut() else { return };
        if self.key_len == 0 {
            return;
        }
        // Copy the key out: `cl` borrows self.
        let mut key = [0u8; KEY_MAX];
        key[..self.key_len].copy_from_slice(&self.key[..self.key_len]);
        let text = core::str::from_utf8(&key[..self.key_len]).unwrap_or("");
        self.key_note = match cl.set_key(text) {
            Ok(saved) => {
                println!("settings: Claude key accepted");
                self.key.fill(0);
                self.key_len = 0;
                (!saved).then_some(("claude.key.unsaved", false))
            }
            Err(EACCES) => Some(("claude.key.refused", true)),
            Err(EINVAL) => Some(("claude.key.malformed", true)),
            Err(ENODEV) => Some(("claude.key.no_network", true)),
            Err(_) => Some(("claude.key.unreachable", true)),
        };
        if let Some((k, true)) = self.key_note {
            println!("settings: Claude key not accepted ({k})");
        }
        self.claude_status = cl.status().ok();
    }

    /// A key typed on the Claude page goes into the key field.
    fn key_event(&mut self, k: u32) -> bool {
        if self.page != Page::Section(NAV_CLAUDE)
            || self.connected()
            || self.claude_status.is_none()
        {
            return false;
        }
        if k == key::ENTER {
            self.connect();
            return true;
        }
        if k == key::BACKSPACE {
            if self.key_len == 0 {
                return false;
            }
            self.key_len -= 1;
            self.key[self.key_len] = 0;
        } else if (0x21..0x7f).contains(&k) && self.key_len < KEY_MAX {
            // API keys are printable ASCII without spaces.
            self.key[self.key_len] = k as u8;
            self.key_len += 1;
        } else {
            return false;
        }
        self.key_note = None;
        true
    }

    fn activate(&mut self, d: &mut Display, t: Target) {
        match t {
            Target::Nav(i) => self.open(Page::Section(i)),
            Target::HomeRow(i) => self.open(HOME_ROWS[i].2),
            Target::HomeClaude => self.open(Page::Section(NAV_CLAUDE)),
            Target::KeyField => {}
            Target::Connect => self.connect(),
            Target::Disconnect => {
                if let Some(cl) = self.claude.as_mut() {
                    let _ = cl.forget();
                    println!("settings: Claude disconnected");
                    self.claude_status = cl.status().ok();
                }
            }
            Target::Row(0) => self.open(Page::Displays),
            Target::Row(SYSTEM_STORAGE) => self.open(Page::Storage),
            Target::DiskTab(_) | Target::Item(_) | Target::Storage(_) => self.storage_click(t),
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
            Target::UpdateButton => match self.update_status.map(|s| s.state) {
                Some(update::State::Pending) => {
                    println!("settings: restarting into the update");
                    if let Err(e) = self.updates.restart() {
                        println!("settings: cannot restart: error {e}");
                        self.refresh_updates(false);
                    }
                }
                _ => self.checking = true,
            },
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
        if e.is(EventKind::Key) {
            return self.key_event(e.code);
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
        LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE,
        tr(lang, "app.settings"),
    ) else {
        return 1;
    };
    let mut s = Settings {
        f: &f,
        lang,
        name,
        page: Page::Section(NAV_HOME),
        outputs: [None; MAX_OUTPUTS],
        selected: 0,
        hover: None,
        pressed: None,
        drag: None,
        claude: None,
        claude_status: None,
        key: [0; KEY_MAX],
        key_len: 0,
        key_note: None,
        updates: Updates::new(UPDATES),
        storage: storage::Page::new(libfoddi::storage::Storage(STORAGE)),
        update_status: None,
        checking: false,
        remote: read_remote(),
    };
    if let Some(r) = &s.remote {
        println!("settings: remote administration at {}", r.url.as_str());
    }
    // Home shows whether Claude is connected.
    s.claude = Claude::connect(1, CLAUDE_BUF).ok();
    s.claude_status = s.claude.as_mut().and_then(|c| c.status().ok());
    // Home and About show the running version.
    s.refresh_updates(false);
    s.reload(&mut d);
    let redraw = |s: &Settings, win: &mut Surface, d: &Display| {
        let (w, h) = (win.width, win.height);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        s.draw(&mut c);
        let _ = d.present_all(win);
    };
    redraw(&s, &mut win, &d);
    let _ = d.show(&win, true);
    println!("settings: ready, {} display(s)", s.count());
    // storaged signals when a disk comes or goes, so the Storage page
    // stays current.
    let _ =
        s.storage.storage.watch(d.notification, DISKS_CHANGED, libfoddi::storage::WATCH_SETTINGS);

    loop {
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        if bits & DISKS_CHANGED != 0 && s.page == Page::Storage {
            s.storage.reload();
            println!("settings: storage: disks changed, {} disk(s)", s.storage.count());
            dirty = true;
        }
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("settings: closed");
                return 0;
            }
            if e.is(EventKind::Resize) {
                // Maximized or restored: draw at the new size, then show it.
                let (w, h) = (e.x.max(W), e.y.max(H));
                if d.resize(&mut win, w, h).is_ok() {
                    let mut c = Canvas::new(win.pixels(), w, h, w as usize);
                    s.draw(&mut c);
                    let _ = d.resized(&mut win);
                    println!("settings: resized to {w}x{h}");
                }
                continue;
            }
            dirty |= s.event(&mut d, e);
        }
        if dirty {
            redraw(&s, &mut win, &d);
        }
        if s.checking {
            // The page says "Checking..." while the service checks.
            s.refresh_updates(true);
            s.checking = false;
            redraw(&s, &mut win, &d);
        }
    }
}
