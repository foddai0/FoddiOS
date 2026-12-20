//! Virtual machines: the app for FoddiOS's virtual machines (ADR-0015,
//! V5), in the style of a hypervisor manager. On the left the list of
//! machines with their state; on the right the selected machine's
//! settings (guest, network switch, memory, start with FoddiOS) and its
//! Start and Stop buttons. "New machine" creates a machine with a free
//! name and the defaults (test guest, NAT, 64 MiB). Settings change at
//! once and are saved by `vmmd`; a running machine's settings are locked.
//! "Show screen" opens a second window with the machine's screen, redrawn
//! ten times a second while it is open; closing it leaves the machine
//! running.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 =
//! `vmmd` (SEND). Start arguments: as for the welcome app (language in
//! argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State as Look, color, size};
use foddi_gfx::{Canvas, Rect};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::EBUSY;
use libfoddi::vmsvc::*;

libfoddi::entry!(main);

const VMMD: Handle = 1;

const W: i32 = 720;
const H: i32 = 460;
const PAD: i32 = 24;
const LIST_W: i32 = 220;
const ROW: i32 = 48;
const LABEL_W: i32 = 150;
const TICK: u64 = 2;
/// Redraws the screen window.
const SCREEN_TICK: u64 = 4;
const SCREEN_MS: u64 = 100;
/// Where a machine's screen is mapped while its window is open.
const SCREEN_AT: u64 = 0x40_0000_0000;
/// The memory sizes offered, in MiB.
const MEMORY: [u32; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];
const NEW_MEMORY: u32 = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    New,
    Row(usize),
    Guest(usize),
    Switch(usize),
    Less,
    More,
    Autostart,
    Start,
    Stop,
    Show,
}

/// The open screen window: the machine's name, its screen object (mapped
/// at `SCREEN_AT`) and the window.
struct ScreenWindow {
    name: [u8; NAME_MAX],
    name_len: usize,
    obj: Handle,
    win: Surface,
}

impl ScreenWindow {
    fn name(&self) -> &str {
        core::str::from_utf8(&self.name[..self.name_len]).unwrap_or("")
    }

    /// Copies the machine's screen into the window.
    fn draw(&mut self) {
        let n = (SCREEN_WIDTH * SCREEN_HEIGHT) as usize;
        // SAFETY: the screen object (SCREEN_BYTES, more than n pixels) is
        // mapped read-only at SCREEN_AT while this window exists; the
        // monitor may write it meanwhile, which only changes pixel values.
        let src = unsafe { core::slice::from_raw_parts(SCREEN_AT as *const u32, n) };
        let dst = self.win.pixels();
        for (d, s) in dst.iter_mut().zip(src) {
            *d = *s & 0x00ff_ffff;
        }
    }
}

struct App<'a> {
    f: &'a Fonts,
    lang: Lang,
    vms: Vms,
    list: [Option<Info>; MAX_MACHINES],
    count: usize,
    selected: usize,
    hover: Option<Hit>,
    pressed: Option<Hit>,
    /// A message under the settings (key into the catalog).
    note: Option<&'static str>,
    service: bool,
    screen: Option<ScreenWindow>,
}

fn close_screen(d: &Display, s: ScreenWindow) {
    println!("vms: closed the screen of '{}'", s.name());
    let _ = d.destroy(s.win);
    let _ = ipc::mem_unmap(SCREEN_AT);
    let _ = ipc::cap_close(s.obj);
}

/// The right-hand side.
fn detail() -> Rect {
    let x = PAD + LIST_W + PAD;
    Rect::new(x, PAD + 56, W - x - PAD, H - PAD - 56 - PAD)
}

fn setting_row(i: i32) -> Rect {
    let d = detail();
    Rect::new(d.x, d.y + 56 + i * 52, d.w, 40)
}

fn control(i: i32) -> Rect {
    let r = setting_row(i);
    Rect::new(r.x + LABEL_W, r.y + 4, r.w - LABEL_W, size::CONTROL_HEIGHT)
}

impl App<'_> {
    fn new_button(&self) -> Rect {
        let label = tr(self.lang, "vms.new");
        let w = ui::button_width(&self.f.medium14, label);
        Rect::new(W - PAD - w, PAD + 4, w, size::CONTROL_HEIGHT)
    }

    fn row(&self, i: usize) -> Rect {
        Rect::new(PAD, PAD + 56 + i as i32 * ROW, LIST_W, ROW - 4)
    }

    fn memory_buttons(&self) -> [Rect; 2] {
        let c = control(2);
        [Rect::new(c.x, c.y, 40, c.h), Rect::new(c.x + 40 + 96, c.y, 40, c.h)]
    }

    fn autostart_toggle(&self) -> Rect {
        let c = control(3);
        Rect::new(c.x, c.y + (c.h - ui::TOGGLE_H) / 2, ui::TOGGLE_W, ui::TOGGLE_H)
    }

    fn power_buttons(&self) -> [Rect; 3] {
        let d = detail();
        let width = |key| ui::button_width(&self.f.medium14, tr(self.lang, key));
        let (ws, wt, wv) = (width("vms.start"), width("vms.stop"), width("vms.show"));
        let y = d.bottom() - size::CONTROL_HEIGHT;
        [
            Rect::new(d.x, y, ws, size::CONTROL_HEIGHT),
            Rect::new(d.x + ws + 12, y, wt, size::CONTROL_HEIGHT),
            Rect::new(d.right() - wv, y, wv, size::CONTROL_HEIGHT),
        ]
    }

    fn current(&self) -> Option<Info> {
        self.list.get(self.selected).copied().flatten()
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if self.new_button().contains(x, y) {
            return Some(Hit::New);
        }
        for i in 0..self.count {
            if self.row(i).contains(x, y) {
                return Some(Hit::Row(i));
            }
        }
        self.current()?;
        for (i, r) in ui::segments::<2>(control(0)).into_iter().enumerate() {
            if r.contains(x, y) {
                return Some(Hit::Guest(i));
            }
        }
        for (i, r) in ui::segments::<3>(control(1)).into_iter().enumerate() {
            if r.contains(x, y) {
                return Some(Hit::Switch(i));
            }
        }
        let [less, more] = self.memory_buttons();
        let [start, stop, show] = self.power_buttons();
        [
            (less, Hit::Less),
            (more, Hit::More),
            (self.autostart_toggle(), Hit::Autostart),
            (start, Hit::Start),
            (stop, Hit::Stop),
            (show, Hit::Show),
        ]
        .into_iter()
        .find(|(r, _)| r.contains(x, y))
        .map(|(_, h)| h)
    }

    fn refresh(&mut self) {
        let Ok(n) = self.vms.count() else {
            self.service = false;
            self.count = 0;
            return;
        };
        self.service = true;
        self.count = n.min(MAX_MACHINES);
        for i in 0..MAX_MACHINES {
            self.list[i] = if i < self.count { self.vms.info(i).ok() } else { None };
        }
        if self.selected >= self.count {
            self.selected = self.count.saturating_sub(1);
        }
    }

    fn select_name(&mut self, name: &str) {
        if let Some(i) = (0..self.count).find(|&i| self.list[i].is_some_and(|m| m.name() == name)) {
            self.selected = i;
        }
    }

    fn create(&mut self) {
        let mut buf = [0u8; NAME_MAX];
        for k in 1..=MAX_MACHINES as u32 {
            let mut num = Text::<8>::new();
            let _ = write!(num, "{k}");
            let name = tr_fmt(self.lang, "vms.default_name", num.as_str(), &mut buf);
            let taken = self.list.iter().flatten().any(|m| m.name() == name);
            if taken || !valid_name(name) {
                continue;
            }
            let info = Info::new(name, Guest::Test, Switch::Nat, NEW_MEMORY);
            match self.vms.create(&info) {
                Ok(_) => {
                    println!("vms: created '{name}'");
                    let mut keep = [0u8; NAME_MAX];
                    keep[..name.len()].copy_from_slice(name.as_bytes());
                    let n = name.len();
                    self.refresh();
                    self.select_name(core::str::from_utf8(&keep[..n]).unwrap_or(""));
                }
                Err(e) => println!("vms: cannot create '{name}': error {e}"),
            }
            return;
        }
    }

    /// Saves changed settings of the selected machine.
    fn change(&mut self, f: impl FnOnce(&mut Info)) {
        let Some(mut m) = self.current() else { return };
        if m.state == State::Running {
            self.note = Some("vms.busy");
            return;
        }
        let before = m;
        f(&mut m);
        if m == before {
            return;
        }
        match self.vms.set(&m) {
            Ok(()) => {
                println!(
                    "vms: '{}' now {} guest, {} switch, {} MiB, autostart {}",
                    m.name(),
                    m.guest.name(),
                    m.switch.name(),
                    m.memory_mib,
                    if m.autostart { "on" } else { "off" }
                );
                self.note = None;
            }
            Err(EBUSY) => self.note = Some("vms.busy"),
            Err(e) => println!("vms: cannot save the settings: error {e}"),
        }
        self.refresh();
    }

    /// Opens the selected machine's screen in a window (or brings the open
    /// one to it).
    fn show_screen(&mut self, d: &mut Display) {
        let Some(m) = self.current() else { return };
        if let Some(s) = self.screen.take() {
            close_screen(d, s);
        }
        let obj = match self.vms.screen(self.selected) {
            Ok(h) => h,
            Err(_) => {
                self.note = Some("vms.no_screen");
                return;
            }
        };
        if ipc::mem_map_with(obj, SCREEN_AT, ipc::MAP_READ_ONLY).is_err() {
            let _ = ipc::cap_close(obj);
            return;
        }
        let mut buf = [0u8; 96];
        let title = tr_fmt(self.lang, "vms.screen_title", m.name(), &mut buf);
        let flags = LAYER_NORMAL | FLAG_DECORATED;
        let Ok(win) = d.create(SCREEN_WIDTH, SCREEN_HEIGHT, PLACE_AUTO, PLACE_AUTO, flags, title)
        else {
            let _ = ipc::mem_unmap(SCREEN_AT);
            let _ = ipc::cap_close(obj);
            return;
        };
        let mut s = ScreenWindow { name: [0; NAME_MAX], name_len: 0, obj, win };
        s.name[..m.name().len()].copy_from_slice(m.name().as_bytes());
        s.name_len = m.name().len();
        s.draw();
        let _ = d.present_all(&s.win);
        let _ = d.show(&s.win, true);
        let _ = ipc::notify_after(d.notification, SCREEN_TICK, SCREEN_MS);
        println!("vms: showing the screen of '{}'", s.name());
        self.note = None;
        self.screen = Some(s);
    }

    fn act(&mut self, hit: Hit, d: &mut Display) {
        match hit {
            Hit::Show => self.show_screen(d),
            Hit::New => self.create(),
            Hit::Row(i) => {
                self.selected = i;
                self.note = None;
            }
            Hit::Guest(g) => self.change(|m| m.guest = [Guest::Test, Guest::Linux][g]),
            Hit::Switch(s) => {
                self.change(|m| m.switch = [Switch::External, Switch::Internal, Switch::Nat][s])
            }
            Hit::Less => self.change(|m| {
                m.memory_mib =
                    MEMORY.iter().rev().copied().find(|&x| x < m.memory_mib).unwrap_or(MEMORY[0])
            }),
            Hit::More => self.change(|m| {
                m.memory_mib =
                    MEMORY.iter().copied().find(|&x| x > m.memory_mib).unwrap_or(m.memory_mib)
            }),
            Hit::Autostart => self.change(|m| m.autostart = !m.autostart),
            Hit::Start => {
                let Some(m) = self.current() else { return };
                match self.vms.start(self.selected) {
                    Ok(()) => println!("vms: started '{}'", m.name()),
                    Err(e) => println!("vms: cannot start '{}': error {e}", m.name()),
                }
                self.note = None;
                self.refresh();
            }
            Hit::Stop => {
                let Some(m) = self.current() else { return };
                if m.state == State::Running && self.vms.stop(self.selected).is_ok() {
                    println!("vms: stopped '{}'", m.name());
                }
                self.refresh();
            }
        }
    }

    fn look(&self, h: Hit, enabled: bool) -> Look {
        if !enabled {
            Look::Disabled
        } else if self.pressed == Some(h) && self.hover == Some(h) {
            Look::Pressed
        } else if self.hover == Some(h) {
            Look::Hover
        } else {
            Look::Normal
        }
    }

    fn state_text(&self, s: State) -> &'static str {
        match s {
            State::Off => tr(self.lang, "vms.state.off"),
            State::Running => tr(self.lang, "vms.state.running"),
            State::Failed => tr(self.lang, "vms.state.failed"),
        }
    }

    fn draw(&self, win: &mut Surface) {
        let f = self.f;
        let lang = self.lang;
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        c.fill_rect(Rect::new(0, 0, W, H), color::surface());
        f.medium20.draw(&mut c, PAD, PAD + 26, tr(lang, "app.vms"), color::foreground());
        let new = self.new_button();
        let new_look = self.look(Hit::New, self.service && self.count < MAX_MACHINES);
        ui::button(&mut c, &f.medium14, new, tr(lang, "vms.new"), ButtonKind::Primary, new_look);
        c.fill_rect(Rect::new(PAD, PAD + 48, W - 2 * PAD, 1), color::separator());

        if !self.service || self.count == 0 {
            let key = if self.service { "vms.empty" } else { "vms.no_service" };
            f.regular14.draw_wrapped(
                &mut c,
                PAD,
                PAD + 90,
                W - 2 * PAD,
                20,
                tr(lang, key),
                color::muted(),
            );
            return;
        }

        for i in 0..self.count {
            let Some(m) = self.list[i] else { continue };
            let r = self.row(i);
            if i == self.selected {
                c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_active());
            } else if self.hover == Some(Hit::Row(i)) {
                c.fill_round_rect(r, size::CONTROL_RADIUS, color::nav_hover());
            }
            let text =
                if i == self.selected { color::nav_active_text() } else { color::foreground() };
            f.medium14.draw(&mut c, r.x + 12, r.y + 19, m.name(), text);
            let dot = match m.state {
                State::Running => color::success(),
                State::Failed => color::danger(),
                State::Off => color::muted(),
            };
            c.fill_circle(r.x + 16, r.y + 33, 4, dot);
            f.regular14.draw(&mut c, r.x + 26, r.y + 38, self.state_text(m.state), color::muted());
        }

        let Some(m) = self.current() else { return };
        let d = detail();
        let running = m.state == State::Running;
        f.medium20.draw(&mut c, d.x, d.y + 22, m.name(), color::foreground());
        f.regular14.draw(&mut c, d.x, d.y + 44, self.state_text(m.state), color::muted());

        let labels = ["vms.guest", "vms.network", "vms.memory", "vms.autostart"];
        for (i, key) in labels.iter().enumerate() {
            let r = setting_row(i as i32);
            f.regular14.draw_centered_v(&mut c, r.x, r.y, r.h, tr(lang, key), color::muted());
        }
        let hover_seg =
            |n: usize, mk: fn(usize) -> Hit| (0..n).find(|&i| self.hover == Some(mk(i)));
        ui::segmented(
            &mut c,
            &f.medium14,
            control(0),
            [tr(lang, "vms.guest.test"), tr(lang, "vms.guest.linux")],
            m.guest.code() as usize,
            hover_seg(2, Hit::Guest),
        );
        ui::segmented(
            &mut c,
            &f.medium14,
            control(1),
            [
                tr(lang, "vms.switch.external"),
                tr(lang, "vms.switch.internal"),
                tr(lang, "vms.switch.nat"),
            ],
            m.switch.code() as usize,
            hover_seg(3, Hit::Switch),
        );
        let [less, more] = self.memory_buttons();
        let can_less = !running && m.memory_mib > MEMORY[0];
        let can_more = !running && m.memory_mib < MEMORY[MEMORY.len() - 1];
        ui::button(
            &mut c,
            &f.medium16,
            less,
            "-",
            ButtonKind::Secondary,
            self.look(Hit::Less, can_less),
        );
        ui::button(
            &mut c,
            &f.medium16,
            more,
            "+",
            ButtonKind::Secondary,
            self.look(Hit::More, can_more),
        );
        let mut mem = Text::<16>::new();
        let _ = write!(mem, "{} MiB", m.memory_mib);
        let mid = Rect::new(less.right(), less.y, more.x - less.right(), less.h);
        let mw = f.medium14.width(mem.as_str());
        f.medium14.draw_centered_v(
            &mut c,
            mid.x + (mid.w - mw) / 2,
            mid.y,
            mid.h,
            mem.as_str(),
            color::foreground(),
        );
        let t = self.autostart_toggle();
        let tl = if running { Look::Disabled } else { self.look(Hit::Autostart, true) };
        ui::toggle(&mut c, t.x, t.y, m.autostart, tl);

        let note_y = setting_row(4).y + 18;
        let mut buf = [0u8; 160];
        let note = match self.note {
            Some(key) => Some(tr(lang, key)),
            None if m.guest == Guest::Linux => {
                Some(tr_fmt(lang, "vms.linux_files", m.name(), &mut buf))
            }
            None if m.state == State::Failed && m.exit_code != 0 => {
                Some(tr(lang, "vms.failed_note"))
            }
            None => None,
        };
        if let Some(text) = note {
            f.regular14.draw_wrapped(&mut c, d.x, note_y, d.w, 20, text, color::muted());
        }
        let [start, stop, show] = self.power_buttons();
        let start_look = self.look(Hit::Start, !running);
        let stop_look = self.look(Hit::Stop, running);
        ui::button(
            &mut c,
            &f.medium14,
            show,
            tr(lang, "vms.show"),
            ButtonKind::Secondary,
            self.look(Hit::Show, true),
        );
        ui::button(
            &mut c,
            &f.medium14,
            start,
            tr(lang, "vms.start"),
            ButtonKind::Primary,
            start_look,
        );
        ui::button(
            &mut c,
            &f.medium14,
            stop,
            tr(lang, "vms.stop"),
            ButtonKind::Secondary,
            stop_look,
        );
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let Ok(mut win) =
        d.create(W, H, PLACE_AUTO, PLACE_AUTO, LAYER_NORMAL | FLAG_DECORATED, tr(lang, "app.vms"))
    else {
        return 1;
    };
    let mut app = App {
        f: &f,
        lang,
        vms: Vms::new(VMMD),
        list: [None; MAX_MACHINES],
        count: 0,
        selected: 0,
        hover: None,
        pressed: None,
        note: None,
        service: false,
        screen: None,
    };
    app.refresh();
    app.draw(&mut win);
    let _ = d.present_all(&win);
    let _ = d.show(&win, true);
    let _ = ipc::notify_after(d.notification, TICK, 1000);
    println!("vms: ready, {} machine(s)", app.count);

    loop {
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if app.screen.as_ref().is_some_and(|s| s.win.id == e.surface) {
                if e.is(EventKind::Close)
                    && let Some(s) = app.screen.take()
                {
                    close_screen(&d, s);
                }
                continue;
            }
            if e.is(EventKind::Close) {
                println!("vms: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            let over = if e.is(EventKind::Leave) { None } else { app.hit(e.x, e.y) };
            if over != app.hover {
                app.hover = over;
                dirty = true;
            }
            if e.is(EventKind::ButtonDown) && e.code == 0 {
                app.pressed = over;
                dirty = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                if let Some(h) = over.filter(|h| app.pressed == Some(*h)) {
                    app.act(h, &mut d);
                }
                app.pressed = None;
                dirty = true;
            }
        }
        if bits & TICK != 0 {
            let _ = ipc::notify_after(d.notification, TICK, 1000);
            let before = app.list;
            app.refresh();
            dirty |= before != app.list;
        }
        if bits & SCREEN_TICK != 0
            && let Some(s) = app.screen.as_mut()
        {
            s.draw();
            let _ = d.present_all(&s.win);
            let _ = ipc::notify_after(d.notification, SCREEN_TICK, SCREEN_MS);
        }
        if dirty {
            app.draw(&mut win);
            let _ = d.present_all(&win);
        }
    }
}
