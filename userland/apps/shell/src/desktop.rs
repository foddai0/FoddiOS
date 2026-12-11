//! The desktop: wallpaper, menu bar at the top, dock at the bottom, the
//! app menu and app processes.
//!
//! The menu bar shows the FoddiOS mark (it opens the app menu), the name of
//! the app in front and the date and time. The dock floats above the bottom
//! edge with one icon per app: a dot marks the running ones, a click opens
//! the app or brings its window to the front. Both live on the main screen.

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Color, Rect, icons};
use foddi_locale::{Lang, Text, time, tr, tr_dyn};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_ALPHA, FLAG_POPUP, LAYER_BACKGROUND, LAYER_TOP, MAX_OUTPUTS,
    MENU_BAR_SPACE, Surface, TASKBAR_SPACE, key,
};
use libfoddi::ipc::{self, Handle, rights};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

use crate::setup::Name;
use crate::{APP_EXIT_SHIFT, TIMER_CLOCK};

/// Menu bar height.
const BAR_H: i32 = MENU_BAR_SPACE;
/// The dock surface: a transparent strip at the bottom of the main screen
/// holding the dock, its shadow and the name of the icon under the pointer.
/// Fully transparent pixels let clicks through to the windows below.
const STRIP_H: i32 = TASKBAR_SPACE + 34;
const ICON: i32 = 48;
const ICON_GAP: i32 = 10;
const DOCK_PAD: i32 = 10;
const DOCK_H: i32 = ICON + 2 * DOCK_PAD + 4;
const DOCK_RADIUS: i32 = 20;
/// The dock's top inside the strip (room above it for the label).
const DOCK_Y: i32 = STRIP_H - DOCK_H - 8;
/// Shadow margin around the app menu inside its surface.
const MENU_MARGIN: i32 = 16;
const MENU_W: i32 = 300;
const ROW_H: i32 = 40;
const MAX_TASKS: usize = 8;
const MAX_RUNNING: usize = 8;

/// An app of the dock and the app menu.
struct App {
    /// Program name in the initrd; empty for apps not written yet.
    program: &'static str,
    title: &'static str,
    glyph: Icon,
    color: Color,
    /// May change system-wide display settings.
    system: bool,
    /// The service capability it gets besides the display.
    service: Service,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Service {
    None,
    /// The vfs (reads and writes files).
    Files,
    /// claude-d (talks to Claude).
    Claude,
    /// claude-d with the Settings badge.
    ClaudeSettings,
}

/// `Running::app` of a Windows program (winrun), which is not in `APPS`.
const WINDOWS_PROGRAM: usize = usize::MAX;

/// The Claude app, opened by the Ctrl+Space shortcut too.
const CLAUDE_APP: usize = 3;

const APPS: [App; 5] = [
    App {
        program: "welcome",
        title: "app.welcome",
        glyph: icons::HAND,
        color: Color::hex(0xec7a32),
        system: false,
        service: Service::None,
    },
    App {
        program: "files",
        title: "app.files",
        glyph: icons::FOLDER,
        color: Color::hex(0x3b82f6),
        system: false,
        service: Service::Files,
    },
    App {
        program: "settings",
        title: "app.settings",
        glyph: icons::SETTINGS,
        color: Color::hex(0x6b7280),
        system: true,
        service: Service::ClaudeSettings,
    },
    App {
        program: "claude",
        title: "app.claude",
        glyph: icons::SPARKLES,
        color: Color::hex(0xd97757),
        system: false,
        service: Service::Claude,
    },
    App {
        program: "about",
        title: "app.about",
        glyph: icons::INFO,
        color: Color::hex(0x14b8a6),
        system: false,
        service: Service::None,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    /// The FoddiOS mark at the left of the menu bar.
    Brand,
    Dock(usize),
    MenuItem(usize),
}

#[derive(Clone, Copy)]
struct Running {
    process: Handle,
    client: u64,
    app: usize,
}

/// An open window, from the display server's list.
#[derive(Clone, Copy)]
struct Task {
    id: u32,
    focused: bool,
    visible: bool,
    title: [u8; 32],
    title_len: usize,
}

impl Task {
    fn title(&self) -> &str {
        core::str::from_utf8(&self.title[..self.title_len]).unwrap_or("")
    }
}

pub struct Desktop<'a> {
    fonts: &'a Fonts,
    lang: Lang,
    name: Name,
    /// The main screen: the menu bar, dock and app menu live there.
    origin: (i32, i32),
    width: i32,
    height: i32,
    /// One wallpaper per screen, with the screen's rectangle.
    walls: [Option<(Surface, Rect)>; MAX_OUTPUTS],
    bar: Surface,
    dock: Surface,
    menu: Surface,
    menu_open: bool,
    tasks: [Option<Task>; MAX_TASKS],
    running: [Option<Running>; MAX_RUNNING],
    hover: Option<Target>,
    pressed: Option<Target>,
    /// The minute shown by the clock.
    shown_minute: i64,
}

impl<'a> Desktop<'a> {
    pub fn new(
        d: &mut Display,
        fonts: &'a Fonts,
        lang: Lang,
        name: &Name,
    ) -> Result<Desktop<'a>, i64> {
        let outputs = d.outputs();
        let p =
            outputs.iter().flatten().find(|o| o.primary).copied().unwrap_or(outputs[0].unwrap());
        let (w, h) = (p.width, p.height);
        let bar = d.create(w, BAR_H, p.x, p.y, LAYER_TOP | FLAG_ALPHA, "")?;
        let dock = d.create(w, STRIP_H, p.x, p.y + h - STRIP_H, LAYER_TOP | FLAG_ALPHA, "")?;
        let menu_h = 76 + APPS.len() as i32 * ROW_H + 16;
        let m = MENU_MARGIN;
        let menu = d.create(
            MENU_W + 2 * m,
            menu_h + 2 * m,
            p.x,
            p.y + BAR_H,
            LAYER_TOP | FLAG_POPUP | FLAG_ALPHA,
            "",
        )?;
        let mut desk = Desktop {
            fonts,
            lang,
            name: *name,
            origin: (p.x, p.y),
            width: w,
            height: h,
            walls: [const { None }; MAX_OUTPUTS],
            bar,
            dock,
            menu,
            menu_open: false,
            tasks: [None; MAX_TASKS],
            running: [None; MAX_RUNNING],
            hover: None,
            pressed: None,
            shown_minute: -1,
        };
        desk.place_walls(d, &outputs);
        desk.draw_bar(d, None);
        let _ = d.show(&desk.bar, true);
        desk.draw_dock(d);
        let _ = d.show(&desk.dock, true);
        desk.draw_menu(d);
        desk.arm_clock(d);
        desk.log_dock();
        println!("shell: desktop ready");
        Ok(desk)
    }

    // ---- screens ----------------------------------------------------------

    /// Gives every screen a wallpaper, reusing those whose size fits.
    fn place_walls(
        &mut self,
        d: &mut Display,
        outputs: &[Option<libfoddi::display::Output>; MAX_OUTPUTS],
    ) {
        for (slot, o) in self.walls.iter_mut().zip(outputs) {
            let old = slot.take();
            let Some(o) = o else {
                if let Some((s, _)) = old {
                    let _ = d.destroy(s);
                }
                continue;
            };
            let r = Rect::new(o.x, o.y, o.width, o.height);
            match old {
                Some((s, at)) if at.w == r.w && at.h == r.h => {
                    if at != r {
                        let _ = d.move_to(&s, r.x, r.y);
                    }
                    *slot = Some((s, r));
                }
                old => {
                    if let Some((s, _)) = old {
                        let _ = d.destroy(s);
                    }
                    let Ok(mut s) = d.create(r.w, r.h, r.x, r.y, LAYER_BACKGROUND, "") else {
                        continue;
                    };
                    draw_wallpaper(&mut s);
                    let _ = d.show(&s, true);
                    *slot = Some((s, r));
                }
            }
        }
    }

    /// Moves `s` to (x, y), or replaces it with a surface `w` wide when the
    /// width changed.
    fn refit(d: &mut Display, s: &mut Surface, x: i32, y: i32, w: i32) -> bool {
        if s.width == w {
            let _ = d.move_to(s, x, y);
            return false;
        }
        match d.create(w, s.height, x, y, LAYER_TOP | FLAG_ALPHA, "") {
            Ok(new) => {
                let old = core::mem::replace(s, new);
                let _ = d.destroy(old);
                true
            }
            Err(e) => {
                println!("shell: cannot resize a bar: error {e}");
                false
            }
        }
    }

    /// Screens were added or rearranged: follow the main one.
    fn outputs_changed(&mut self, d: &mut Display) {
        let outputs = d.outputs();
        let Some(p) = outputs.iter().flatten().find(|o| o.primary).copied() else { return };
        self.set_menu(d, false);
        self.place_walls(d, &outputs);
        self.origin = (p.x, p.y);
        (self.width, self.height) = (p.width, p.height);
        let new_bar = Self::refit(d, &mut self.bar, p.x, p.y, p.width);
        self.draw_bar(d, None);
        if new_bar {
            let _ = d.show(&self.bar, true);
        }
        let new_dock = Self::refit(d, &mut self.dock, p.x, p.y + p.height - STRIP_H, p.width);
        self.draw_dock(d);
        if new_dock {
            let _ = d.show(&self.dock, true);
        }
        let _ = d.move_to(&self.menu, p.x, p.y + BAR_H);
        let n = outputs.iter().flatten().count();
        println!("shell: {n} screen(s), primary at {},{} size {}x{}", p.x, p.y, p.width, p.height);
        self.log_dock();
    }

    // ---- layout -------------------------------------------------------------

    fn brand_rect(&self) -> Rect {
        Rect::new(6, 2, 34, BAR_H - 4)
    }

    fn clock_rect(&self) -> Rect {
        Rect::new(self.width - 220, 0, 220, BAR_H)
    }

    fn dock_rect(&self) -> Rect {
        let n = APPS.len() as i32;
        let w = 2 * DOCK_PAD + n * ICON + (n - 1) * ICON_GAP;
        Rect::new((self.width - w) / 2, DOCK_Y, w, DOCK_H)
    }

    fn icon_rect(&self, i: usize) -> Rect {
        let dock = self.dock_rect();
        Rect::new(dock.x + DOCK_PAD + i as i32 * (ICON + ICON_GAP), dock.y + DOCK_PAD, ICON, ICON)
    }

    fn state(&self, t: Target) -> State {
        if self.pressed == Some(t) && self.hover == Some(t) {
            State::Pressed
        } else if self.hover == Some(t) {
            State::Hover
        } else {
            State::Normal
        }
    }

    /// The open windows of app `i` (matched by title).
    fn windows_of(&self, i: usize) -> impl Iterator<Item = &Task> {
        let title = tr(self.lang, APPS[i].title);
        self.tasks.iter().flatten().filter(move |t| t.title() == title)
    }

    // ---- drawing ------------------------------------------------------------

    /// Redraws the menu bar (all of it, or `region`).
    fn draw_bar(&mut self, d: &Display, region: Option<Rect>) {
        let f = self.fonts;
        let w = self.width;
        let region = region.unwrap_or(Rect::new(0, 0, w, BAR_H));
        let brand = self.brand_rect();
        let brand_state = self.state(Target::Brand);
        let menu_open = self.menu_open;
        let clock = self.clock_rect();
        let lang = self.lang;
        // The app in front: the focused window's app, else the desktop.
        let front = self.tasks.iter().flatten().find(|t| t.focused && t.visible).copied();
        let now = time::local(syscall::time_now_ms());
        let mut c = Canvas::new_argb(self.bar.pixels(), w, BAR_H, w as usize);
        c.set_clip(region);
        c.clear();
        c.fill_rect_alpha(Rect::new(0, 0, w, BAR_H), Color::hex(0x121114), 214);
        c.fill_rect_alpha(Rect::new(0, BAR_H - 1, w, 1), Color::hex(0xffffff), 20);
        if menu_open || brand_state != State::Normal {
            c.fill_round_rect_alpha(brand, 6, Color::hex(0xffffff), 34);
        }
        let mark = "F";
        let mw = f.semibold18.width(mark);
        f.semibold18.draw_centered_v(
            &mut c,
            brand.x + (brand.w - mw) / 2,
            0,
            BAR_H,
            mark,
            color::PRIMARY,
        );
        let name = front.as_ref().map_or("FoddiOS", |t| t.title());
        f.semibold16.draw_centered_v(&mut c, brand.right() + 12, 0, BAR_H, name, color::FOREGROUND);

        // Date and time at the right: "Thu 10 Dec  22:40".
        let days = time::days_from_civil(now.year, now.month, now.day);
        let mut day_key = Text::<8>::new();
        let _ = write!(day_key, "day.{}", (days + 4).rem_euclid(7));
        let mut month_key = Text::<12>::new();
        let _ = write!(month_key, "month.{}", now.month);
        let mut text = Text::<40>::new();
        let _ = write!(
            text,
            "{} {} {}   {:02}:{:02}",
            tr_dyn(lang, day_key.as_str()),
            now.day,
            tr_dyn(lang, month_key.as_str()),
            now.hour,
            now.minute
        );
        let tw = f.medium14.width(text.as_str());
        f.medium14.draw_centered_v(
            &mut c,
            clock.right() - 16 - tw,
            0,
            BAR_H,
            text.as_str(),
            color::FOREGROUND,
        );
        let r = region.intersect(&c.bounds());
        let _ = d.present(&self.bar, r.x, r.y, r.w, r.h);
    }

    fn draw_dock(&mut self, d: &Display) {
        let f = self.fonts;
        let (w, h) = (self.width, STRIP_H);
        let dock = self.dock_rect();
        let icons: [Rect; APPS.len()] = core::array::from_fn(|i| self.icon_rect(i));
        let states: [State; APPS.len()] = core::array::from_fn(|i| self.state(Target::Dock(i)));
        let open: [bool; APPS.len()] =
            core::array::from_fn(|i| self.windows_of(i).next().is_some());
        let hovered = match self.hover {
            Some(Target::Dock(i)) => Some(i),
            _ => None,
        };
        let lang = self.lang;
        let mut c = Canvas::new_argb(self.dock.pixels(), w, h, w as usize);
        c.clear();
        // Floating, translucent dock with a soft shadow and a thin edge.
        c.drop_shadow(dock, DOCK_RADIUS, 14, 4, Color::hex(0x000000), 110);
        c.fill_round_rect_alpha(dock, DOCK_RADIUS, Color::hex(0x2a2427), 200);
        c.stroke_round_rect(dock, DOCK_RADIUS, 1, Color::hex(0x55494a));
        for (i, app) in APPS.iter().enumerate() {
            let r = icons[i];
            let ready = !app.program.is_empty();
            let lift = if states[i] == State::Pressed { 1 } else { 0 };
            let r = Rect::new(r.x, r.y + lift, r.w, r.h);
            let tile = if ready { app.color } else { color::TILE_DISABLED };
            // Icon: a rounded tile with a slightly lighter top half.
            c.fill_round_rect(r, 12, tile);
            if states[i] == State::Hover && ready {
                c.fill_round_rect_alpha(r, 12, Color::hex(0xffffff), 28);
            }
            // The white line icon.
            let text = if ready { color::ON_PRIMARY } else { color::MUTED };
            let s = r.w * 13 / 22;
            icon::draw(&mut c, app.glyph, r.x + (r.w - s) / 2, r.y + (r.h - s) / 2, s, text);
            if open[i] {
                c.fill_circle(r.x + r.w / 2, dock.bottom() - 5, 2, color::FOREGROUND);
            }
        }
        // The name of the app under the pointer, above its icon.
        if let Some(i) = hovered {
            let label = tr(lang, APPS[i].title);
            let lw = f.medium14.width(label) + 20;
            let r = icons[i];
            let tip = Rect::new(r.x + r.w / 2 - lw / 2, dock.y - 34, lw, 26);
            c.fill_round_rect_alpha(tip, 7, Color::hex(0x2a2427), 236);
            c.stroke_round_rect(tip, 7, 1, Color::hex(0x55494a));
            f.medium14.draw_centered_v(&mut c, tip.x + 10, tip.y, tip.h, label, color::FOREGROUND);
        }
        let _ = d.present_all(&self.dock);
    }

    /// Menu rows in menu-surface coordinates.
    fn menu_rows(&self) -> [Rect; APPS.len()] {
        let m = MENU_MARGIN;
        core::array::from_fn(|i| Rect::new(m + 8, m + 76 + i as i32 * ROW_H, MENU_W - 16, ROW_H))
    }

    fn draw_menu(&mut self, d: &Display) {
        let f = self.fonts;
        let m = MENU_MARGIN;
        let (w, h) = (self.menu.width, self.menu.height);
        let states: [State; APPS.len()] = core::array::from_fn(|i| {
            if APPS[i].program.is_empty() {
                State::Disabled
            } else {
                self.state(Target::MenuItem(i))
            }
        });
        let rows = self.menu_rows();
        let name = self.name;
        let lang = self.lang;
        let mut c = Canvas::new_argb(self.menu.pixels(), w, h, w as usize);
        c.clear();
        let panel = Rect::new(m, m, MENU_W, h - 2 * m);
        c.drop_shadow(panel, 12, 14, 4, Color::hex(0x000000), 140);
        c.fill_round_rect(panel, 12, color::CONTROL_BORDER);
        c.fill_round_rect(panel.inset(1), 11, color::SURFACE);
        // Header: avatar with the initial, name, system name.
        let avatar = Rect::new(m + 16, m + 16, 40, 40);
        c.fill_circle(avatar.x + 20, avatar.y + 20, 20, color::PRIMARY);
        let initial = name.as_str().chars().next().unwrap_or('?');
        let mut buf = [0u8; 4];
        let initial = initial.to_uppercase().next().unwrap_or(initial).encode_utf8(&mut buf);
        let iw = f.semibold18.width(initial);
        f.semibold18.draw_centered_v(
            &mut c,
            avatar.x + (40 - iw) / 2,
            avatar.y,
            40,
            initial,
            color::ON_PRIMARY,
        );
        f.semibold16.draw(&mut c, m + 68, m + 33, name.as_str(), color::FOREGROUND);
        f.regular14.draw(&mut c, m + 68, m + 52, "FoddiOS", color::MUTED);
        c.fill_rect(Rect::new(m + 12, m + 68, MENU_W - 24, 1), color::SEPARATOR);
        for (i, app) in APPS.iter().enumerate() {
            let label = tr(lang, app.title);
            ui::menu_item(&mut c, &f.medium14, rows[i], app.color, app.glyph, label, states[i]);
            if app.program.is_empty() {
                let soon = tr(lang, "menu.soon");
                let sw = f.regular14.width(soon);
                let r = rows[i];
                f.regular14.draw_centered_v(
                    &mut c,
                    r.right() - 10 - sw,
                    r.y,
                    r.h,
                    soon,
                    color::MUTED,
                );
            }
        }
        let _ = d.present_all(&self.menu);
    }

    fn redraw_target(&mut self, d: &Display, t: Option<Target>) {
        match t {
            Some(Target::Brand) => self.draw_bar(d, Some(self.brand_rect().inset(-1))),
            Some(Target::Dock(_)) => self.draw_dock(d),
            Some(Target::MenuItem(_)) => self.draw_menu(d),
            None => {}
        }
    }

    // ---- clock ----------------------------------------------------------

    fn arm_clock(&mut self, d: &Display) {
        let now = syscall::time_now_ms();
        self.shown_minute = (now / 60_000) as i64;
        let _ = ipc::notify_after(d.notification, TIMER_CLOCK, 60_000 - now % 60_000 + 50);
    }

    // ---- windows and apps ---------------------------------------------

    fn refresh_tasks(&mut self, d: &Display) {
        let mut tasks = [None; MAX_TASKS];
        for (n, slot) in tasks.iter_mut().enumerate() {
            let Ok(Some(w)) = d.window(n) else { break };
            let t = w.title().as_bytes();
            let mut title = [0u8; 32];
            title[..t.len()].copy_from_slice(t);
            *slot = Some(Task {
                id: w.id,
                focused: w.focused,
                visible: w.visible,
                title,
                title_len: t.len(),
            });
        }
        self.tasks = tasks;
        self.draw_bar(d, None);
        self.draw_dock(d);
        let open = self.tasks.iter().flatten().count();
        println!("shell: {open} window(s) open");
    }

    fn log_dock(&self) {
        let dock = self.dock_rect();
        let (x, y) = (self.origin.0 + dock.x, self.origin.1 + self.height - STRIP_H + dock.y);
        println!("shell: dock at {x},{y} width {}", dock.w);
    }

    pub fn start_app(&mut self, d: &Display, index: usize) {
        let app = &APPS[index];
        if app.program.is_empty() {
            return;
        }
        let Some(slot) = self.running.iter().position(|r| r.is_none()) else { return };
        let Ok((cap, client)) = d.new_client(app.system) else {
            println!("shell: no display capability for {}", app.program);
            return;
        };
        // Start arguments: language | name length << 8, then the name.
        let mut name = [0u8; 24];
        name[..self.name.len].copy_from_slice(&self.name.bytes[..self.name.len]);
        let word = |k: usize| u64::from_le_bytes(name[k * 8..k * 8 + 8].try_into().unwrap());
        let args = [self.lang.index() | (self.name.len as u64) << 8, word(0), word(1), word(2)];
        let grants = match app.service {
            Service::None => &[Grant::all(cap)][..],
            Service::Files => &[
                Grant::all(cap),
                Grant::only(crate::VFS, rights::SEND),
                Grant::only(crate::SHELL_APPS, rights::SEND),
            ],
            Service::Claude => &[Grant::all(cap), Grant::only(crate::CLAUDE, rights::SEND)],
            Service::ClaudeSettings => {
                &[Grant::all(cap), Grant::only(crate::CLAUDE_SETTINGS, rights::SEND)]
            }
        };
        match process::spawn(app.program, grants, args) {
            Ok(p) => {
                let _ = process::watch(p, d.notification, 1 << (APP_EXIT_SHIFT + slot as u32));
                println!("shell: started {} (pid {})", app.program, process::pid(p));
                self.running[slot] = Some(Running { process: p, client, app: index });
            }
            Err(e) => {
                println!("shell: cannot start {}: error {e}", app.program);
                let _ = d.client_gone(client);
            }
        }
        let _ = ipc::cap_close(cap);
    }

    /// Runs a Windows program in its own console window: winrun gets the
    /// vfs, the path object `path` (`len` bytes) and a display capability.
    fn run_windows(&mut self, d: &Display, path: Handle, len: u64) -> Result<(), i64> {
        let slot = self.running.iter().position(|r| r.is_none()).ok_or(syscall::ENOMEM)?;
        let (cap, client) = d.new_client(false)?;
        let grants = [Grant::only(crate::VFS, rights::SEND), Grant::all(path), Grant::all(cap)];
        let result = process::spawn("winrun", &grants, [len, self.lang.index(), 1, 0]);
        let _ = ipc::cap_close(cap);
        match result {
            Ok(p) => {
                let _ = process::watch(p, d.notification, 1 << (APP_EXIT_SHIFT + slot as u32));
                println!("shell: started winrun (pid {})", process::pid(p));
                self.running[slot] = Some(Running { process: p, client, app: WINDOWS_PROGRAM });
                Ok(())
            }
            Err(e) => {
                println!("shell: cannot start winrun: error {e}");
                let _ = d.client_gone(client);
                Err(e)
            }
        }
    }

    fn app_exited(&mut self, d: &Display, slot: usize) {
        let Some(r) = self.running[slot].take() else { return };
        let code = process::exit_code(r.process).unwrap_or(0);
        let _ = ipc::cap_close(r.process);
        let _ = d.client_gone(r.client);
        let program = APPS.get(r.app).map_or("winrun", |a| a.program);
        println!("shell: {program} exited with code {code}");
    }

    // ---- input ----------------------------------------------------------

    fn set_menu(&mut self, d: &Display, open: bool) {
        if open == self.menu_open {
            return;
        }
        self.menu_open = open;
        if open {
            self.draw_menu(d);
        }
        let _ = d.show(&self.menu, open);
        self.draw_bar(d, Some(self.brand_rect().inset(-1)));
    }

    fn target(&self, e: &Event) -> Option<Target> {
        if e.surface == self.bar.id {
            self.brand_rect().contains(e.x, e.y).then_some(Target::Brand)
        } else if e.surface == self.dock.id {
            (0..APPS.len()).find(|&i| self.icon_rect(i).contains(e.x, e.y)).map(Target::Dock)
        } else if e.surface == self.menu.id {
            self.menu_rows().iter().position(|r| r.contains(e.x, e.y)).map(Target::MenuItem)
        } else {
            None
        }
    }

    /// Opens app `i`, or brings its window to the front (hides it if it is
    /// already in front).
    fn open_app(&mut self, d: &Display, i: usize) {
        if APPS[i].program.is_empty() {
            return;
        }
        if let Some(w) = self.windows_of(i).next() {
            let _ = d.activate(w.id);
            return;
        }
        println!("shell: opening {}", APPS[i].program);
        self.start_app(d, i);
    }

    fn activate(&mut self, d: &Display, t: Target) {
        match t {
            Target::Brand => {
                let open = !self.menu_open;
                self.set_menu(d, open);
            }
            Target::Dock(i) => self.open_app(d, i),
            Target::MenuItem(i) => {
                if !APPS[i].program.is_empty() {
                    self.set_menu(d, false);
                    self.open_app(d, i);
                }
            }
        }
    }

    fn event(&mut self, d: &mut Display, e: Event) {
        if e.is(EventKind::WindowsChanged) {
            return self.refresh_tasks(d);
        }
        if e.is(EventKind::OutputsChanged) {
            return self.outputs_changed(d);
        }
        if e.is(EventKind::Key) && e.code == key::ASK_CLAUDE {
            println!("shell: Ctrl+Space, opening Claude");
            self.set_menu(d, false);
            return self.open_app(d, CLAUDE_APP);
        }
        if e.is(EventKind::Dismissed) && e.surface == self.menu.id {
            self.menu_open = false;
            self.draw_bar(d, Some(self.brand_rect().inset(-1)));
            return;
        }
        let target = self.target(&e);
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            let target = if e.is(EventKind::Leave) { None } else { target };
            if target != self.hover {
                let old = core::mem::replace(&mut self.hover, target);
                self.redraw_target(d, old);
                if !matches!((old, target), (Some(Target::Dock(_)), Some(Target::Dock(_)))) {
                    self.redraw_target(d, target);
                }
            }
        } else if e.is(EventKind::ButtonDown) && e.code == 0 {
            if let Some(t) = target {
                println!("shell: click at {},{} on {:?}", e.x, e.y, t);
            }
            self.pressed = target;
            self.redraw_target(d, target);
        } else if e.is(EventKind::ButtonUp) && e.code == 0 {
            let pressed = self.pressed.take();
            self.redraw_target(d, pressed);
            if let Some(t) = pressed.filter(|t| Some(*t) == target) {
                self.activate(d, t);
            }
        }
    }

    /// Binds the display notification to the shell's endpoint, so the
    /// desktop waits in one place for display events, timers and claude-d's
    /// requests.
    fn listen(d: &Display) -> Option<Handle> {
        match ipc::notify_bind(crate::SHELL_EP, d.notification) {
            Ok(()) => Some(crate::SHELL_EP),
            Err(e) => {
                println!("shell: no endpoint for Claude's requests: error {e}");
                None
            }
        }
    }

    /// Answers a request from claude-d.
    fn request(&mut self, d: &Display, msg: &ipc::Message, badge: u64) -> ipc::Message {
        use libfoddi::shell::*;
        let mut reply = ipc::Message::new(0);
        let result: Result<(), i64> = match msg.label {
            SHELL_RUN_WINDOWS if badge == BADGE_APPS && msg.cap != ipc::NO_CAP => {
                let path = msg.cap as Handle;
                let result = self.run_windows(d, path, msg.data[0]);
                let _ = ipc::cap_close(path);
                result
            }
            _ if badge != 0 => Err(syscall::EPERM),
            SHELL_OPEN_APP => {
                let mut name = [0u8; 32];
                let n = unpack(&msg.data[0..2], &mut name);
                let name = core::str::from_utf8(&name[..n]).unwrap_or("");
                match APPS.iter().position(|a| !a.program.is_empty() && a.program == name) {
                    Some(i) => {
                        println!("shell: Claude opens {name}");
                        self.set_menu(d, false);
                        self.open_app(d, i);
                        Ok(())
                    }
                    None => Err(syscall::ENOENT),
                }
            }
            SHELL_WINDOW => match d.window(msg.data[0] as usize) {
                Ok(Some(w)) => {
                    reply.data[0] = 1 | (w.focused as u64) << 1;
                    reply.data[1] = w.id as u64;
                    pack(w.title(), &mut reply.data[2..6]);
                    Ok(())
                }
                Ok(None) => Ok(()),
                Err(e) => Err(e),
            },
            SHELL_FOCUS => {
                println!("shell: Claude brings window {} to the front", msg.data[0]);
                d.activate(msg.data[0] as u32)
            }
            _ => Err(syscall::EINVAL),
        };
        if let Err(e) = result {
            reply.label = e as u64;
        }
        reply
    }

    pub fn run(&mut self, d: &mut Display) -> i32 {
        let ep = Self::listen(d);
        loop {
            let bits = match ep {
                Some(ep) => {
                    let mut msg = ipc::Message::new(0);
                    let Ok((token, badge)) = ipc::recv_badged(ep, &mut msg) else { return 1 };
                    if msg.label != ipc::NOTIFICATION {
                        let reply = self.request(d, &msg, badge);
                        let _ = ipc::reply(token, &reply);
                        // Its effects (new windows) arrive as display events.
                        while let Some(e) = d.next_event() {
                            self.event(d, e);
                        }
                        continue;
                    }
                    msg.data[0]
                }
                None => {
                    let Ok(bits) = d.wait() else { return 1 };
                    bits
                }
            };
            while let Some(e) = d.next_event() {
                self.event(d, e);
            }
            if bits & TIMER_CLOCK != 0 {
                if (syscall::time_now_ms() / 60_000) as i64 != self.shown_minute {
                    let clock = self.clock_rect();
                    self.draw_bar(d, Some(clock));
                }
                self.arm_clock(d);
            }
            for slot in 0..MAX_RUNNING {
                if bits & (1 << (APP_EXIT_SHIFT + slot as u32)) != 0 {
                    self.app_exited(d, slot);
                }
            }
        }
    }
}

/// The default wallpaper: a dark warm gradient lit by a soft orange glow.
fn draw_wallpaper(s: &mut Surface) {
    let (w, h) = (s.width, s.height);
    let mut c = Canvas::new(s.pixels(), w, h, w as usize);
    paint_wallpaper(&mut c, w, h);
}

/// Paints the wallpaper on a `w` x `h` canvas: a dark warm gradient lit
/// by soft orange glows (smooth radial falloff computed per pixel).
pub fn paint_wallpaper(c: &mut Canvas, w: i32, h: i32) {
    // (centre x, centre y, radius, colour, strength 0..256)
    let glows = [
        (w * 3 / 4, h * 19 / 20, h * 11 / 10, 0xc45a22u32, 200i64),
        (w * 4 / 5, h, h * 9 / 20, 0xf4a25au32, 150),
        (w / 8, h / 10, h * 3 / 5, 0x4a2418u32, 140),
    ];
    let clip = c.clip();
    let mut row = [0u32; 4096];
    for y in clip.y.max(0)..clip.bottom().min(h) {
        // Vertical base gradient: #161012 at the top to #2b1810 at the bottom.
        let t = y as i64 * 256 / h.max(1) as i64;
        let lerp = |a: u32, b: u32| (a as i64 + (b as i64 - a as i64) * t / 256) as u32;
        let base = [lerp(0x16, 0x2b), lerp(0x10, 0x18), lerp(0x12, 0x10)];
        let (x0, x1) = (clip.x.max(0), clip.right().min(w).min(4096));
        for x in x0..x1 {
            let mut px = [base[0] as i64, base[1] as i64, base[2] as i64];
            for &(cx, cy, r, col, strength) in &glows {
                let (dx, dy) = ((x - cx) as i64, (y - cy) as i64);
                let (d2, r2) = (dx * dx + dy * dy, r as i64 * r as i64);
                if d2 >= r2 {
                    continue;
                }
                // Falloff (1 - d²/r²)², in 1/256 steps.
                let f = 256 - d2 * 256 / r2;
                let a = f * f / 256 * strength / 256;
                let rgb = [(col >> 16) as i64 & 0xff, (col >> 8) as i64 & 0xff, col as i64 & 0xff];
                for k in 0..3 {
                    px[k] += (rgb[k] - px[k]) * a / 256;
                }
            }
            // A little ordered dither hides banding in the dark gradient.
            let n = [0, 2, 1, 3][((x & 1) + 2 * (y & 1)) as usize] - 1;
            let ch = |v: i64| (v + n).clamp(0, 255) as u32;
            row[(x - x0) as usize] = ch(px[0]) << 16 | ch(px[1]) << 8 | ch(px[2]);
        }
        c.put_row(x0, y, &row[..(x1 - x0) as usize]);
    }
}
