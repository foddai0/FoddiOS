//! Virtual machines: the app for FoddiOS's virtual machines (ADR-0015,
//! V5), in the style of a hypervisor manager. On the left the list of
//! machines with their state; on the right the selected machine's
//! settings (guest, network switch, memory, processors, start with FoddiOS) and its
//! power buttons: Start; while it runs, Shut down (Linux: the guest is
//! asked to turn itself off) and Force stop, which asks for confirmation
//! first, or just Stop for the test guest, which has nothing to lose.
//! Snapshot keeps a copy of the disk and settings of a machine that is
//! off, to go back to later. Rename (or F2) changes the name of a machine that is off. "New machine" creates a machine with a free
//! name and the defaults (test guest, NAT, 64 MiB). Settings change at
//! once and are saved by `vmmd`; a running machine's settings are locked.
//! "Show screen" opens a second window with the machine's screen, redrawn
//! ten times a second while it is open; what is typed there goes to the
//! machine's keyboard, and closing it leaves the machine running.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge), 1 =
//! `vmmd` (SEND). Start arguments: as for the welcome app (language in
//! argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State as Look, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::{
    Display, Event, EventKind, FLAG_ALL_KEYS, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, Surface,
    key,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::{EBUSY, EEXIST, ENOSPC};
use libfoddi::vmsvc::*;

libfoddi::entry!(main);

const VMMD: Handle = 1;

const W: i32 = 720;
const H: i32 = 564;
const PAD: i32 = 24;
const LIST_W: i32 = 220;
const ROW: i32 = 48;
const LABEL_W: i32 = 136;
const TICK: u64 = 2;
/// Redraws the screen window.
const SCREEN_TICK: u64 = 4;
const SCREEN_MS: u64 = 100;
/// Where a machine's screen is mapped while its window is open.
const SCREEN_AT: u64 = 0x40_0000_0000;
/// The memory sizes offered, in MiB.
const MEMORY: [u32; 8] = [16, 32, 64, 128, 256, 512, 1024, 2048];
const NEW_MEMORY: u32 = 64;
/// The settings changed with a - and a + button.
const MEMORY_ROW: i32 = 2;
const CPUS_ROW: i32 = 3;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Hit {
    New,
    Row(usize),
    Guest(usize),
    Switch(usize),
    LessMemory,
    MoreMemory,
    FewerCpus,
    MoreCpus,
    Autostart,
    /// Start, Shut down or Stop: what the machine's state allows.
    Power,
    ForceStop,
    Show,
    Rename,
    TakeSnapshot,
    GoBack,
    DeleteSnapshot,
    /// The buttons of the confirmation.
    Confirm,
    Cancel,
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
    /// The new name being typed.
    renaming: Option<Text<NAME_MAX>>,
    /// Asking whether to do this to this machine.
    confirm: Option<(Ask, Info)>,
}

/// What asks for a confirmation first.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Ask {
    ForceStop,
    /// Take a snapshot over the one there is.
    ReplaceSnapshot,
    GoBack,
    DeleteSnapshot,
}

impl Ask {
    /// The title, the text and the button (keys into the catalog).
    fn texts(self) -> [&'static str; 3] {
        match self {
            Ask::ForceStop => ["vms.stop_title", "vms.stop_confirm", "vms.force_stop"],
            Ask::ReplaceSnapshot => {
                ["vms.replace_title", "vms.replace_confirm", "vms.snapshot.replace"]
            }
            Ask::GoBack => ["vms.back_title", "vms.back_confirm", "vms.snapshot.back"],
            Ask::DeleteSnapshot => {
                ["vms.delete_title", "vms.delete_confirm", "vms.snapshot.delete"]
            }
        }
    }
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

    /// The - and + buttons of setting `row` (`MEMORY_ROW`, `CPUS_ROW`).
    fn steppers(&self, row: i32) -> [Rect; 2] {
        let c = control(row);
        [Rect::new(c.x, c.y, 40, c.h), Rect::new(c.x + 40 + 96, c.y, 40, c.h)]
    }

    fn autostart_toggle(&self) -> Rect {
        let c = control(4);
        Rect::new(c.x, c.y + (c.h - ui::TOGGLE_H) / 2, ui::TOGGLE_W, ui::TOGGLE_H)
    }

    fn width(&self, key: &'static str) -> i32 {
        ui::button_width(&self.f.medium14, tr(self.lang, key))
    }

    /// The label of the first power button for machine `m`.
    fn power_label(m: &Info) -> &'static str {
        match (m.state, m.guest) {
            (State::Running, Guest::Linux) => "vms.shut_down",
            (State::Running, Guest::Test) => "vms.stop",
            _ => "vms.start",
        }
    }

    /// Whether `m` has a Force stop button.
    fn can_force(m: &Info) -> bool {
        m.state == State::Running && m.guest == Guest::Linux
    }

    /// The power button, Force stop and Show screen for machine `m`.
    fn power_buttons(&self, m: &Info) -> [Rect; 3] {
        let d = detail();
        let (wp, wf, wv) = (
            self.width(Self::power_label(m)),
            self.width("vms.force_stop"),
            self.width("vms.show"),
        );
        let y = d.bottom() - size::CONTROL_HEIGHT;
        [
            Rect::new(d.x, y, wp, size::CONTROL_HEIGHT),
            Rect::new(d.x + wp + 12, y, wf, size::CONTROL_HEIGHT),
            Rect::new(d.right() - wv, y, wv, size::CONTROL_HEIGHT),
        ]
    }

    /// Take, Restore and Delete, for the snapshot.
    fn snapshot_buttons(&self) -> [Rect; 3] {
        let c = control(5);
        let mut x = c.x;
        ["vms.snapshot.take", "vms.snapshot.back", "vms.snapshot.delete"].map(|key| {
            let r = Rect::new(x, c.y, self.width(key), c.h);
            x = r.right() + 8;
            r
        })
    }

    fn rename_button(&self) -> Rect {
        let d = detail();
        let w = self.width("vms.rename");
        Rect::new(d.right() - w, d.y + 4, w, size::CONTROL_HEIGHT)
    }

    fn name_field(&self) -> Rect {
        let d = detail();
        Rect::new(d.x, d.y + 3, self.rename_button().x - 12 - d.x, size::FIELD_HEIGHT)
    }

    /// The confirmation's panel and its buttons.
    fn dialog(&self, ask: Ask) -> (Rect, Rect, Rect) {
        let r = Rect::new((W - 440) / 2, (H - 200) / 2, 440, 200);
        let (yes, no) = (self.width(ask.texts()[2]), self.width("vms.cancel"));
        let y = r.bottom() - 20 - size::CONTROL_HEIGHT;
        let confirm = Rect::new(r.right() - 24 - yes, y, yes, size::CONTROL_HEIGHT);
        (r, confirm, Rect::new(confirm.x - 12 - no, y, no, size::CONTROL_HEIGHT))
    }

    fn current(&self) -> Option<Info> {
        self.list.get(self.selected).copied().flatten()
    }

    fn hit(&self, x: i32, y: i32) -> Option<Hit> {
        if let Some((ask, _)) = self.confirm {
            // Only the confirmation's buttons work while it is open.
            let (_, yes, no) = self.dialog(ask);
            return [(yes, Hit::Confirm), (no, Hit::Cancel)]
                .into_iter()
                .find(|(r, _)| r.contains(x, y))
                .map(|(_, h)| h);
        }
        if self.new_button().contains(x, y) {
            return Some(Hit::New);
        }
        for i in 0..self.count {
            if self.row(i).contains(x, y) {
                return Some(Hit::Row(i));
            }
        }
        let m = self.current()?;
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
        let [less, more] = self.steppers(MEMORY_ROW);
        let [fewer, more_cpus] = self.steppers(CPUS_ROW);
        let [power, force, show] = self.power_buttons(&m);
        if Self::can_force(&m) && force.contains(x, y) {
            return Some(Hit::ForceStop);
        }
        let [take, back, delete] = self.snapshot_buttons();
        [
            (take, Hit::TakeSnapshot),
            (back, Hit::GoBack),
            (delete, Hit::DeleteSnapshot),
            (less, Hit::LessMemory),
            (more, Hit::MoreMemory),
            (fewer, Hit::FewerCpus),
            (more_cpus, Hit::MoreCpus),
            (self.autostart_toggle(), Hit::Autostart),
            (power, Hit::Power),
            (show, Hit::Show),
            (self.rename_button(), Hit::Rename),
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
                    "vms: '{}' now {} guest, {} switch, {} MiB, {} processor(s), autostart {}",
                    m.name(),
                    m.guest.name(),
                    m.switch.name(),
                    m.memory_mib,
                    m.cpus,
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
        let flags = LAYER_NORMAL | FLAG_DECORATED | FLAG_ALL_KEYS;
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

    /// A key for the machine whose screen window is open. `None`: the
    /// window lost the keyboard, so the machine's keys are all released.
    fn type_key(&mut self, e: Option<&Event>) {
        let Some(s) = self.screen.as_ref() else { return };
        let running = |m: &Info| m.name() == s.name() && m.state == State::Running;
        let Some(i) = (0..self.count).find(|&i| self.list[i].is_some_and(|m| running(&m))) else {
            return;
        };
        let word = match e {
            None => 0,
            Some(e) => {
                // A key known only by its code (from a remote desktop) is
                // the one that types it on a US keyboard.
                let (position, mods) = match e.position {
                    0 => match foddi_keymap::us_position(e.code) {
                        Some(p) => p,
                        None => return,
                    },
                    p => (p as u8, (p >> 8) as u8),
                };
                key_word(position, mods, e.is(EventKind::KeyUp))
            }
        };
        let _ = self.vms.key(i, word);
        // Such keys come without their release.
        if e.is_some_and(|e| e.position == 0) {
            let _ = self.vms.key(i, 0);
        }
    }

    fn start_rename(&mut self) {
        let Some(m) = self.current() else { return };
        if m.state == State::Running {
            self.note = Some("vms.busy");
            return;
        }
        let mut text = Text::new();
        let _ = text.write_str(m.name());
        self.note = None;
        self.renaming = Some(text);
    }

    fn finish_rename(&mut self) {
        let Some(text) = self.renaming.as_ref() else { return };
        let name = text.as_str();
        if !valid_name(name) {
            self.note = Some("vms.bad_name");
            return;
        }
        match self.vms.rename(self.selected, name) {
            Ok(i) => {
                println!("vms: renamed to '{name}'");
                self.selected = i;
                self.renaming = None;
                self.note = None;
                self.refresh();
            }
            Err(EEXIST) => self.note = Some("vms.name_taken"),
            Err(EBUSY) => self.note = Some("vms.busy"),
            Err(e) => println!("vms: cannot rename to '{name}': error {e}"),
        }
    }

    /// A key typed in the app's own window. Returns whether it did
    /// something.
    fn typed(&mut self, code: u32) -> bool {
        if self.confirm.is_some() {
            if code == key::ESCAPE {
                self.confirm = None;
            }
            return code == key::ESCAPE;
        }
        let Some(text) = self.renaming.as_mut() else {
            if code == key::F2 {
                self.start_rename();
            }
            return code == key::F2;
        };
        match code {
            key::ENTER => self.finish_rename(),
            key::ESCAPE => {
                self.renaming = None;
                self.note = None;
            }
            key::BACKSPACE => text.pop(),
            // The characters of `valid_name`.
            _ => match char::from_u32(code) {
                Some(c) if c.is_ascii_alphanumeric() || " -_".contains(c) => {
                    let _ = text.write_char(c);
                }
                _ => return false,
            },
        }
        true
    }

    fn power(&mut self) {
        let Some(m) = self.current() else { return };
        self.note = None;
        match (m.state, m.guest) {
            (State::Running, Guest::Linux) => match self.vms.shut_down(self.selected) {
                Ok(()) => {
                    println!("vms: asked '{}' to shut down", m.name());
                    self.note = Some("vms.shutting_down");
                }
                Err(e) => println!("vms: cannot shut down '{}': error {e}", m.name()),
            },
            (State::Running, Guest::Test) => self.stop(&m),
            _ => match self.vms.start(self.selected) {
                Ok(()) => println!("vms: started '{}'", m.name()),
                Err(e) => println!("vms: cannot start '{}': error {e}", m.name()),
            },
        }
        self.refresh();
    }

    /// Asks before doing `ask` to the selected machine.
    fn ask(&mut self, ask: Ask) {
        self.note = None;
        self.confirm = self.current().map(|m| (ask, m));
    }

    /// Takes, goes back to or deletes the snapshot of `m`, wherever it is
    /// in the list now.
    fn snapshot(&mut self, m: &Info, what: u64) {
        self.refresh();
        let same = |o: &Option<Info>| o.is_some_and(|o| o.name() == m.name());
        let Some(i) = self.list.iter().position(same) else { return };
        self.note = match self.vms.snapshot(i, what) {
            Ok(()) => None,
            Err(EBUSY) => Some("vms.snapshot.busy"),
            Err(ENOSPC) => Some("vms.snapshot.no_room"),
            Err(e) => {
                println!("vms: the snapshot of '{}' failed: error {e}", m.name());
                Some("vms.snapshot.failed")
            }
        };
        self.refresh();
    }

    /// Stops `m` at once, wherever it is in the list now.
    fn stop(&mut self, m: &Info) {
        self.refresh();
        let same = |o: &Option<Info>| o.is_some_and(|o| o.name() == m.name());
        if let Some(i) = self.list.iter().position(same)
            && self.vms.stop(i).is_ok()
        {
            println!("vms: stopped '{}'", m.name());
        }
        self.refresh();
    }

    fn act(&mut self, hit: Hit, d: &mut Display) {
        if !matches!(hit, Hit::Rename) && self.renaming.take().is_some() {
            self.note = None;
        }
        match hit {
            Hit::Rename if self.renaming.is_some() => self.finish_rename(),
            Hit::Rename => self.start_rename(),
            Hit::Power => self.power(),
            Hit::ForceStop => {
                self.ask(Ask::ForceStop);
                println!("vms: asking before a forced stop");
            }
            Hit::TakeSnapshot | Hit::GoBack | Hit::DeleteSnapshot
                if self.current().is_some_and(|m| m.state == State::Running) =>
            {
                self.note = Some("vms.snapshot.busy");
            }
            Hit::TakeSnapshot => match self.current() {
                Some(m) if m.snapshot => self.ask(Ask::ReplaceSnapshot),
                Some(m) => self.snapshot(&m, SNAPSHOT_TAKE),
                None => {}
            },
            Hit::GoBack if self.current().is_some_and(|m| m.snapshot) => self.ask(Ask::GoBack),
            Hit::DeleteSnapshot if self.current().is_some_and(|m| m.snapshot) => {
                self.ask(Ask::DeleteSnapshot)
            }
            Hit::GoBack | Hit::DeleteSnapshot => {}
            Hit::Cancel => self.confirm = None,
            Hit::Confirm => {
                self.note = None;
                match self.confirm.take() {
                    Some((Ask::ForceStop, m)) => self.stop(&m),
                    Some((Ask::ReplaceSnapshot, m)) => self.snapshot(&m, SNAPSHOT_TAKE),
                    Some((Ask::GoBack, m)) => self.snapshot(&m, SNAPSHOT_GO_BACK),
                    Some((Ask::DeleteSnapshot, m)) => self.snapshot(&m, SNAPSHOT_DELETE),
                    None => {}
                }
            }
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
            Hit::LessMemory => self.change(|m| {
                m.memory_mib =
                    MEMORY.iter().rev().copied().find(|&x| x < m.memory_mib).unwrap_or(MEMORY[0])
            }),
            Hit::MoreMemory => self.change(|m| {
                m.memory_mib =
                    MEMORY.iter().copied().find(|&x| x > m.memory_mib).unwrap_or(m.memory_mib)
            }),
            Hit::FewerCpus => self.change(|m| m.cpus = m.cpus.saturating_sub(1).max(1)),
            Hit::MoreCpus => self.change(|m| m.cpus = (m.cpus + 1).min(MAX_CPUS)),
            Hit::Autostart => self.change(|m| m.autostart = !m.autostart),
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

    fn state_text(&self, m: &Info) -> &'static str {
        match m.state {
            State::Off | State::Failed if m.copying == Some(Copying::Taking) => {
                tr(self.lang, "vms.state.taking")
            }
            State::Off | State::Failed if m.copying.is_some() => {
                tr(self.lang, "vms.state.going_back")
            }
            State::Running if m.stopping => tr(self.lang, "vms.state.stopping"),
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
            f.regular14.draw(&mut c, r.x + 26, r.y + 38, self.state_text(&m), color::muted());
        }

        let Some(m) = self.current() else { return };
        let d = detail();
        let running = m.state == State::Running;
        // Nothing changes while it runs or its disk is being copied.
        let locked = running || m.copying.is_some();
        if let Some(text) = &self.renaming {
            let r = self.name_field();
            ui::text_field(&mut c, &f.regular14, r, text.as_str(), "", true, true);
        } else {
            f.medium20.draw(&mut c, d.x, d.y + 22, m.name(), color::foreground());
            let mut state = Text::<64>::new();
            let _ = state.write_str(self.state_text(&m));
            if m.copying.is_some() {
                let _ = write!(state, " ({}%)", m.percent);
            }
            f.regular14.draw(&mut c, d.x, d.y + 44, state.as_str(), color::muted());
        }
        let label = if self.renaming.is_some() { "vms.save" } else { "vms.rename" };
        ui::button(
            &mut c,
            &f.medium14,
            self.rename_button(),
            tr(lang, label),
            ButtonKind::Secondary,
            self.look(Hit::Rename, !locked),
        );

        let labels =
            ["vms.guest", "vms.network", "vms.memory", "vms.cpus", "vms.autostart", "vms.snapshot"];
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
        let mut text = Text::<16>::new();
        let _ = write!(text, "{} MiB", m.memory_mib);
        let can = [
            !locked && m.memory_mib > MEMORY[0],
            !locked && m.memory_mib < MEMORY[MEMORY.len() - 1],
        ];
        let hits = [Hit::LessMemory, Hit::MoreMemory];
        self.draw_stepper(&mut c, MEMORY_ROW, text.as_str(), hits, can);
        let mut text = Text::<16>::new();
        let _ = write!(text, "{}", m.cpus);
        let can = [!locked && m.cpus > 1, !locked && m.cpus < MAX_CPUS];
        self.draw_stepper(&mut c, CPUS_ROW, text.as_str(), [Hit::FewerCpus, Hit::MoreCpus], can);
        let t = self.autostart_toggle();
        let tl = if locked { Look::Disabled } else { self.look(Hit::Autostart, true) };
        ui::toggle(&mut c, t.x, t.y, m.autostart, tl);

        let buttons = [
            ("vms.snapshot.take", Hit::TakeSnapshot, !locked),
            ("vms.snapshot.back", Hit::GoBack, !locked && m.snapshot),
            ("vms.snapshot.delete", Hit::DeleteSnapshot, !locked && m.snapshot),
        ];
        for (r, (key, hit, on)) in self.snapshot_buttons().into_iter().zip(buttons) {
            let look = self.look(hit, on);
            ui::button(&mut c, &f.medium14, r, tr(lang, key), ButtonKind::Secondary, look);
        }

        let note_y = setting_row(6).y + 18;
        let mut buf = [0u8; 160];
        let note = match self.note {
            Some(key) => Some(tr(lang, key)),
            None if m.copy_failed => Some(tr(lang, "vms.snapshot.failed")),
            None if m.guest == Guest::Linux && !running => {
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
        let [power, force, show] = self.power_buttons(&m);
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
            power,
            tr(lang, Self::power_label(&m)),
            ButtonKind::Primary,
            self.look(Hit::Power, !m.stopping && m.copying.is_none()),
        );
        if Self::can_force(&m) {
            ui::button(
                &mut c,
                &f.medium14,
                force,
                tr(lang, "vms.force_stop"),
                ButtonKind::Secondary,
                self.look(Hit::ForceStop, true),
            );
        }
        if let Some((ask, m)) = &self.confirm {
            self.draw_confirm(&mut c, *ask, m);
        }
    }

    /// The value of setting `row` between its - and + buttons.
    fn draw_stepper(&self, c: &mut Canvas, row: i32, value: &str, hits: [Hit; 2], can: [bool; 2]) {
        let f = self.f;
        let [less, more] = self.steppers(row);
        for (i, (r, label)) in [(less, "-"), (more, "+")].into_iter().enumerate() {
            let look = self.look(hits[i], can[i]);
            ui::button(c, &f.medium16, r, label, ButtonKind::Secondary, look);
        }
        let x = less.right() + (more.x - less.right() - f.medium14.width(value)) / 2;
        f.medium14.draw_centered_v(c, x, less.y, less.h, value, color::foreground());
    }

    /// The question of `ask`, over the dimmed window.
    fn draw_confirm(&self, c: &mut Canvas, ask: Ask, m: &Info) {
        let f = self.f;
        let (r, yes, no) = self.dialog(ask);
        let [title, text, action] = ask.texts();
        c.fill_rect_alpha(Rect::new(0, 0, W, H), Color::hex(0), color::overlay_alpha());
        ui::panel(c, r);
        c.stroke_round_rect(r, size::PANEL_RADIUS, 1, color::control_border());
        let mut buf = [0u8; 96];
        let title = tr_fmt(self.lang, title, m.name(), &mut buf);
        f.medium16.draw(c, r.x + 24, r.y + 36, title, color::foreground());
        let text = tr(self.lang, text);
        f.regular14.draw_wrapped(c, r.x + 24, r.y + 64, r.w - 48, 20, text, color::muted());
        for (hit, r, key, kind) in [
            (Hit::Cancel, no, "vms.cancel", ButtonKind::Secondary),
            (Hit::Confirm, yes, action, ButtonKind::Primary),
        ] {
            ui::button(c, &f.medium14, r, tr(self.lang, key), kind, self.look(hit, true));
        }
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
        renaming: None,
        confirm: None,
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
                if e.is(EventKind::Close) {
                    app.type_key(None);
                    if let Some(s) = app.screen.take() {
                        close_screen(&d, s);
                    }
                } else if e.is(EventKind::Key) || e.is(EventKind::KeyUp) {
                    app.type_key(Some(&e));
                } else if e.is(EventKind::Focus) && e.code != 1 {
                    app.type_key(None);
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
            if e.is(EventKind::Key) {
                dirty |= app.typed(e.code);
                continue;
            }
            // Only the pointer from here on.
            if !(e.is(EventKind::MouseMove)
                || e.is(EventKind::ButtonDown)
                || e.is(EventKind::ButtonUp)
                || e.is(EventKind::Leave))
            {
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
