//! The desktop: wallpaper, taskbar, start menu and app processes.

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, time, tr, tr_dyn};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_ALPHA, FLAG_POPUP, LAYER_BACKGROUND, LAYER_TOP, MAX_OUTPUTS,
    Surface, TASKBAR_SPACE,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::process::{self, Grant};
use libfoddi::syscall;

use crate::setup::Name;
use crate::{APP_EXIT_SHIFT, TIMER_CLOCK};

/// The taskbar surface: a transparent strip at the bottom of the screen
/// holding the floating bar and its shadow.
const STRIP_H: i32 = TASKBAR_SPACE;
const BAR_H: i32 = 52;
const BAR_Y: i32 = 8;
const BAR_RADIUS: i32 = 16;
const TASK_W: i32 = 172;
const CLOCK_W: i32 = 92;
/// Shadow margin around the start menu inside its surface.
const MENU_MARGIN: i32 = 16;
const MENU_W: i32 = 300;
const ROW_H: i32 = 40;
const MAX_TASKS: usize = 8;
const MAX_RUNNING: usize = 8;

/// An entry of the start menu.
struct App {
    /// Program name in the initrd; empty for apps not written yet.
    program: &'static str,
    title: &'static str,
    glyph: &'static str,
    color: Color,
    /// May change system-wide display settings.
    system: bool,
}

const APPS: [App; 5] = [
    App {
        program: "welcome",
        title: "app.welcome",
        glyph: "W",
        color: Color::hex(0x2453c4),
        system: false,
    },
    App {
        program: "settings",
        title: "app.settings",
        glyph: "S",
        color: Color::hex(0x475569),
        system: true,
    },
    App {
        program: "about",
        title: "app.about",
        glyph: "i",
        color: Color::hex(0x0e7490),
        system: false,
    },
    App { program: "", title: "app.files", glyph: "F", color: Color::hex(0xb45309), system: false },
    App {
        program: "",
        title: "app.terminal",
        glyph: ">",
        color: Color::hex(0x334155),
        system: false,
    },
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Start,
    Task(usize),
    MenuItem(usize),
}

#[derive(Clone, Copy)]
struct Running {
    process: Handle,
    client: u64,
    app: usize,
}

/// A taskbar button.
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
    /// The primary screen: the taskbar and start menu live there.
    origin: (i32, i32),
    width: i32,
    height: i32,
    /// One wallpaper per screen, with the screen's rectangle.
    walls: [Option<(Surface, Rect)>; MAX_OUTPUTS],
    bar: Surface,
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
        let bar = d.create(w, STRIP_H, p.x, p.y + h - STRIP_H, LAYER_TOP | FLAG_ALPHA, "")?;
        let menu_h = 76 + APPS.len() as i32 * ROW_H + 16;
        let m = MENU_MARGIN;
        let menu = d.create(
            MENU_W + 2 * m,
            menu_h + 2 * m,
            0,
            h - STRIP_H - menu_h - m,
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
        desk.draw_menu(d);
        desk.arm_clock(d);
        println!("shell: desktop ready");
        Ok(desk)
    }

    // ---- drawing --------------------------------------------------------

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

    /// Screens were added or rearranged: follow the primary one.
    fn outputs_changed(&mut self, d: &mut Display) {
        let outputs = d.outputs();
        let Some(p) = outputs.iter().flatten().find(|o| o.primary).copied() else { return };
        self.set_menu(d, false);
        self.place_walls(d, &outputs);
        self.origin = (p.x, p.y);
        (self.width, self.height) = (p.width, p.height);
        let y = p.y + p.height - STRIP_H;
        if self.bar.width != p.width {
            match d.create(p.width, STRIP_H, p.x, y, LAYER_TOP | FLAG_ALPHA, "") {
                Ok(bar) => {
                    let old = core::mem::replace(&mut self.bar, bar);
                    let _ = d.destroy(old);
                    self.draw_bar(d, None);
                    let _ = d.show(&self.bar, true);
                }
                Err(e) => println!("shell: cannot resize the taskbar: error {e}"),
            }
        } else {
            let _ = d.move_to(&self.bar, p.x, y);
            self.draw_bar(d, None);
        }
        let n = outputs.iter().flatten().count();
        println!("shell: {n} screen(s), primary at {},{} size {}x{}", p.x, p.y, p.width, p.height);
        self.log_bar();
    }

    fn task_count(&self) -> i32 {
        self.tasks.iter().flatten().count() as i32
    }

    /// The floating bar inside the taskbar strip, sized to its content and
    /// centred.
    fn bar_rect(&self) -> Rect {
        let n = self.task_count();
        let w = 6 + 40 + 8 + n * (TASK_W + 4) + 8 + 1 + 8 + CLOCK_W + 10;
        Rect::new((self.width - w) / 2, BAR_Y, w, BAR_H)
    }

    fn task_rects(&self) -> [Rect; MAX_TASKS] {
        let bar = self.bar_rect();
        core::array::from_fn(|i| {
            Rect::new(bar.x + 54 + i as i32 * (TASK_W + 4), bar.y + 6, TASK_W, BAR_H - 12)
        })
    }

    fn start_rect(&self) -> Rect {
        let bar = self.bar_rect();
        Rect::new(bar.x + 6, bar.y + 6, 40, 40)
    }

    fn clock_rect(&self) -> Rect {
        let bar = self.bar_rect();
        Rect::new(bar.right() - 10 - CLOCK_W, bar.y, CLOCK_W, BAR_H)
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

    /// Redraws the taskbar (all of it, or `region`).
    fn draw_bar(&mut self, d: &Display, region: Option<Rect>) {
        let f = self.fonts;
        let (w, h) = (self.width, STRIP_H);
        let region = region.unwrap_or(Rect::new(0, 0, w, h));
        let start_state = self.state(Target::Start);
        let menu_open = self.menu_open;
        let task_states: [State; MAX_TASKS] = core::array::from_fn(|i| self.state(Target::Task(i)));
        let tasks = self.tasks;
        let rects = self.task_rects();
        let bar = self.bar_rect();
        let start = self.start_rect();
        let clock = self.clock_rect();
        let now = time::local(syscall::time_now_ms());
        let lang = self.lang;
        let mut c = Canvas::new_argb(self.bar.pixels(), w, h, w as usize);
        c.set_clip(region);
        c.clear();
        // Floating, slightly translucent bar with a soft shadow.
        c.drop_shadow(bar, BAR_RADIUS, 10, 3, Color::hex(0x0a1430), 70);
        c.fill_round_rect_alpha(bar, BAR_RADIUS, Color::hex(0xf8f9fd), 236);
        c.stroke_round_rect(bar, BAR_RADIUS, 1, Color::hex(0xffffff));
        if menu_open || start_state == State::Pressed {
            c.fill_round_rect(start, 10, color::NAV_ACTIVE);
        } else if start_state == State::Hover {
            c.fill_round_rect(start, 10, color::NAV_HOVER);
        }
        ui::logo(&mut c, &f.semibold16, start.inset(6));
        for (i, task) in tasks.iter().enumerate() {
            let Some(t) = task else { continue };
            let r = rects[i];
            if t.focused && t.visible {
                c.fill_round_rect(r, 8, color::NAV_ACTIVE);
                c.fill_round_rect(
                    Rect::new(r.x + r.w / 2 - 12, r.bottom() - 3, 24, 3),
                    1,
                    color::PRIMARY,
                );
            } else if matches!(task_states[i], State::Hover | State::Pressed) {
                c.fill_round_rect(r, 8, color::NAV_HOVER);
            } else if t.visible {
                c.fill_round_rect(
                    Rect::new(r.x + r.w / 2 - 4, r.bottom() - 3, 8, 3),
                    1,
                    color::MUTED,
                );
            }
            let (glyph, tile) = APPS
                .iter()
                .find(|a| tr(lang, a.title) == t.title())
                .map_or(("•", color::MUTED), |a| (a.glyph, a.color));
            let icon = Rect::new(r.x + 8, r.y + (r.h - 24) / 2, 24, 24);
            c.fill_round_rect(icon, 6, tile);
            let gx = icon.x + (icon.w - f.medium14.width(glyph)) / 2;
            f.medium14.draw_centered_v(&mut c, gx, icon.y, icon.h, glyph, color::ON_PRIMARY);
            let text = if t.visible { color::FOREGROUND } else { color::MUTED };
            let old = c.set_clip(Rect::new(r.x, r.y, r.w - 8, r.h).intersect(&region));
            f.medium14.draw_centered_v(&mut c, icon.right() + 8, r.y, r.h, t.title(), text);
            c.set_clip(old);
        }
        // Separator, then the clock: time over date, centred.
        c.fill_rect(Rect::new(clock.x - 9, bar.y + 12, 1, BAR_H - 24), color::SEPARATOR);
        let mut hm = Text::<8>::new();
        let _ = write!(hm, "{:02}:{:02}", now.hour, now.minute);
        let mut month_key = Text::<12>::new();
        let _ = write!(month_key, "month.{}", now.month);
        let mut date = Text::<24>::new();
        let _ = write!(date, "{} {}", now.day, tr_dyn(lang, month_key.as_str()));
        let tw = f.medium14.width(hm.as_str());
        f.medium14.draw(
            &mut c,
            clock.x + (clock.w - tw) / 2,
            bar.y + 23,
            hm.as_str(),
            color::FOREGROUND,
        );
        let dw = f.regular14.width(date.as_str());
        f.regular14.draw(
            &mut c,
            clock.x + (clock.w - dw) / 2,
            bar.y + 41,
            date.as_str(),
            color::MUTED,
        );
        let r = region.intersect(&c.bounds());
        let _ = d.present(&self.bar, r.x, r.y, r.w, r.h);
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
        c.drop_shadow(panel, 12, 14, 4, Color::hex(0x0a1430), 80);
        c.fill_round_rect(panel, 12, color::CONTROL_BORDER);
        c.fill_round_rect(panel.inset(1), 11, color::SURFACE);
        // Header: avatar with the initial, name, system name.
        let avatar = Rect::new(m + 16, m + 16, 40, 40);
        c.fill_circle(avatar.x + 20, avatar.y + 20, 20, color::NAV_ACTIVE);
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
            color::NAV_ACTIVE_TEXT,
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
            Some(Target::Start) => self.draw_bar(d, Some(self.start_rect().inset(-1))),
            Some(Target::Task(i)) => self.draw_bar(d, Some(self.task_rects()[i].inset(-1))),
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
        self.log_bar();
        self.draw_bar(d, None);
    }

    fn log_bar(&self) {
        let bar = self.bar_rect();
        let (x, y) = (self.origin.0 + bar.x, self.origin.1 + self.height - STRIP_H + bar.y);
        println!("shell: taskbar at {x},{y} width {}", bar.w);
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
        match process::spawn(app.program, &[Grant::all(cap)], args) {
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

    fn app_exited(&mut self, d: &Display, slot: usize) {
        let Some(r) = self.running[slot].take() else { return };
        let code = process::exit_code(r.process).unwrap_or(0);
        let _ = ipc::cap_close(r.process);
        let _ = d.client_gone(r.client);
        println!("shell: {} exited with code {code}", APPS[r.app].program);
    }

    // ---- input ----------------------------------------------------------

    fn set_menu(&mut self, d: &Display, open: bool) {
        if open == self.menu_open {
            return;
        }
        self.menu_open = open;
        if open {
            // Open above the start button.
            let x = self.bar_rect().x - MENU_MARGIN;
            let x = x + self.origin.0;
            let y =
                self.origin.1 + self.height - STRIP_H + BAR_Y - 8 - self.menu.height + MENU_MARGIN;
            let _ = d.move_to(&self.menu, x, y);
            self.draw_menu(d);
        }
        let _ = d.show(&self.menu, open);
        self.draw_bar(d, Some(self.start_rect().inset(-1)));
    }

    fn bar_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.start_rect().contains(x, y) {
            return Some(Target::Start);
        }
        let rects = self.task_rects();
        (0..MAX_TASKS)
            .find(|&i| self.tasks[i].is_some() && rects[i].contains(x, y))
            .map(Target::Task)
    }

    fn menu_target(&self, x: i32, y: i32) -> Option<Target> {
        self.menu_rows().iter().position(|r| r.contains(x, y)).map(Target::MenuItem)
    }

    fn activate(&mut self, d: &Display, t: Target) {
        match t {
            Target::Start => {
                let open = !self.menu_open;
                self.set_menu(d, open);
            }
            Target::Task(i) => {
                if let Some(task) = self.tasks[i] {
                    let _ = d.activate(task.id);
                }
            }
            Target::MenuItem(i) => {
                if !APPS[i].program.is_empty() {
                    self.set_menu(d, false);
                    println!("shell: opening {}", APPS[i].program);
                    self.start_app(d, i);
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
        if e.is(EventKind::Dismissed) && e.surface == self.menu.id {
            self.menu_open = false;
            self.draw_bar(d, Some(self.start_rect().inset(-1)));
            return;
        }
        let target = if e.surface == self.bar.id {
            self.bar_target(e.x, e.y)
        } else if e.surface == self.menu.id {
            self.menu_target(e.x, e.y)
        } else {
            None
        };
        if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
            let target = if e.is(EventKind::Leave) { None } else { target };
            if target != self.hover {
                let old = core::mem::replace(&mut self.hover, target);
                self.redraw_target(d, old);
                self.redraw_target(d, target);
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

    pub fn run(&mut self, d: &mut Display) -> i32 {
        loop {
            let Ok(bits) = d.wait() else { return 1 };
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

/// The default wallpaper: a blue gradient with soft light shapes.
fn draw_wallpaper(s: &mut Surface) {
    let (w, h) = (s.width, s.height);
    let mut c = Canvas::new(s.pixels(), w, h, w as usize);
    c.fill_gradient(Rect::new(0, 0, w, h), Color::hex(0x3561cf), Color::hex(0x172f73));
    // Soft light shapes.
    c.fill_round_rect_alpha(
        Rect::new(w * 3 / 4 - h / 2, h / 5 - h / 2, h, h),
        h / 2,
        Color::hex(0xffffff),
        18,
    );
    c.fill_round_rect_alpha(Rect::new(-h / 3, h / 2, h, h), h / 2, Color::hex(0xffffff), 12);
    c.fill_round_rect_alpha(
        Rect::new(w / 3, h * 2 / 3, h / 2, h / 2),
        h / 4,
        Color::hex(0x9ab4f0),
        22,
    );
}
