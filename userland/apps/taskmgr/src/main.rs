//! Task Manager: what runs on the system and what it uses.
//!
//! Two tabs. **Processes**: the top shows how busy the processor is and
//! how much memory is in use, with their last minute as small charts; the
//! list below has one row per process with its state, its share of the
//! processor over the last second and its memory. **Performance**
//! (`perf.rs`, ADR-0061): live charts of the processor (per core),
//! memory, each disk, the network, graphics and the sensors, with the
//! facts of each device; the charts slide smoothly between samples. Tab
//! (or a click on the tabs) switches between them; on Performance the
//! arrow keys pick the device.
//! A click on a column title sorts by that column; "End task" (or the
//! Delete key) ends the selected process. The arrow keys, Home and End move
//! the selection, and typing selects a process by name: a letter picks the
//! next process whose name starts with it, and letters typed in quick
//! succession pick the first one whose name starts with all of them.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge),
//! 1 = system control (process list and ending processes), then netd (a
//! badge of its own) when bit 16 of argument 0 is set and storaged (the
//! look-only badge) when bit 17 is set.
//! Start arguments: as for the welcome app (language in argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

mod perf;

use foddi_gfx::chart::{self, History, Style};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect, icon, icons};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO, key};
use libfoddi::system::{self, Info, Process};
use libfoddi::{ipc, println};

libfoddi::entry!(main);

const CONTROL: ipc::Handle = 1;

const W: i32 = 900;
const H: i32 = 620;
const PAD: i32 = 20;
/// The tabs at the top, and below them the page.
const TABS: Rect = Rect::new(PAD, 14, 300, size::CONTROL_HEIGHT);
const PAGE_Y: i32 = 14 + size::CONTROL_HEIGHT + 14;
/// The two meters at the top of the Processes tab.
const METER_H: i32 = 100;
/// The list: column titles, then rows.
const LIST_Y: i32 = PAGE_Y + METER_H + 14;
const HEAD_H: i32 = 30;
const ROW_H: i32 = 28;
const FOOT_H: i32 = size::CONTROL_HEIGHT + 2 * 14;
const ROWS_Y: i32 = LIST_Y + HEAD_H;
const VISIBLE: usize = ((H - FOOT_H - ROWS_Y) / ROW_H) as usize;
const MAX_PROCESSES: usize = 128;
const TICK: u64 = 2;
/// The animation's frame timer (Performance tab only).
const FRAME: u64 = 4;
/// Time between two refreshes, in milliseconds.
const REFRESH_MS: u64 = 1000;
/// Time between two animation frames (15 per second).
const FRAME_MS: u64 = 66;

/// Columns: left edge and width inside the list; text is right-aligned
/// except for the name.
const COL_NAME: (i32, i32) = (0, 330);
const COL_PID: (i32, i32) = (330, 70);
const COL_STATE: (i32, i32) = (430, 160);
const COL_CPU: (i32, i32) = (590, 110);
const COL_MEM: (i32, i32) = (700, 124);

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Sort {
    Name,
    Pid,
    Cpu,
    Memory,
}

/// Programs the desktop cannot live without: they are not offered for
/// ending (the kernel itself refuses to end init).
const ESSENTIAL: [&str; 3] = ["init", "display", "shell"];

/// Letters typed within this time of each other form one prefix.
const TYPE_AHEAD_MS: u64 = 1000;

#[derive(Clone, Copy)]
struct Row {
    p: Process,
    /// Share of the processor over the last interval, in tenths of a percent.
    cpu: u32,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Tab {
    Processes,
    Performance,
}

/// Whether charts move between samples. The design system's
/// `anim::enabled()` (Settings > Appearance > Animations) replaces this.
fn animations() -> bool {
    true
}

struct App {
    lang: Lang,
    tab: Tab,
    hover_tab: Option<usize>,
    /// The Performance page shown, and the sidebar entry under the pointer.
    page: usize,
    hover_page: Option<usize>,
    monitor: &'static mut perf::Monitor,
    /// When the last sample was taken (ms since boot), for the animation.
    sampled_at: u64,
    info: Info,
    /// Processor use over the last interval, in tenths of a percent.
    cpu: u32,
    rows: &'static mut [Row; MAX_PROCESSES],
    count: usize,
    /// The previous sample: (pid, CPU time), and when it was taken.
    last: &'static mut [(u64, u64); MAX_PROCESSES],
    last_count: usize,
    last_uptime: u64,
    last_idle: u64,
    sort: Sort,
    selected: Option<u64>,
    /// Letters typed in quick succession, and when the last one came.
    typed: [u8; 16],
    typed_len: usize,
    typed_at: u64,
    scroll: usize,
    hover_row: Option<usize>,
    hover_end: bool,
    pressed_end: bool,
}

impl App {
    /// Reads the system facts and the process list and works out the
    /// processor shares since the previous sample.
    fn sample(&mut self) {
        let info = system::info();
        let mut list = [Process::EMPTY; MAX_PROCESSES];
        let n = system::processes(CONTROL, &mut list).unwrap_or(0);
        let interval = info.uptime_us.saturating_sub(self.last_uptime).max(1);
        let idle = info.idle_us.saturating_sub(self.last_idle).min(interval);
        let share = |used: u64| (used.min(interval) * 1000 / interval) as u32;
        // The first sample has nothing to compare with.
        let first = self.last_uptime == 0;
        self.cpu = if first { 0 } else { share(interval - idle) };

        for (row, p) in self.rows.iter_mut().zip(&list[..n]) {
            let before = self.last[..self.last_count].iter().find(|(pid, _)| *pid == p.pid);
            let cpu = match before {
                Some((_, t)) if !first => share(p.cpu_us.saturating_sub(*t)),
                _ => 0,
            };
            *row = Row { p: *p, cpu };
        }
        self.count = n;
        for (slot, p) in self.last.iter_mut().zip(&list[..n]) {
            *slot = (p.pid, p.cpu_us);
        }
        self.last_count = n;
        (self.last_uptime, self.last_idle) = (info.uptime_us, info.idle_us);
        self.info = info;
        self.sort_rows();
        if let Some(pid) = self.selected
            && !self.rows[..self.count].iter().any(|r| r.p.pid == pid)
        {
            self.selected = None;
        }
        self.scroll = self.scroll.min(self.count.saturating_sub(VISIBLE));
    }

    fn sort_rows(&mut self) {
        let sort = self.sort;
        let rows = &mut self.rows[..self.count];
        // Largest first for numbers, alphabetical for names; the process
        // id settles ties, so rows do not jump around.
        rows.sort_unstable_by(|a, b| {
            let order = match sort {
                Sort::Name => a.p.name().cmp(b.p.name()),
                Sort::Pid => core::cmp::Ordering::Equal,
                Sort::Cpu => b.cpu.cmp(&a.cpu),
                Sort::Memory => b.p.memory.cmp(&a.p.memory),
            };
            order.then(a.p.pid.cmp(&b.p.pid))
        });
    }

    fn selected_row(&self) -> Option<&Row> {
        self.rows[..self.count].iter().find(|r| Some(r.p.pid) == self.selected)
    }

    /// The selected process, if it may be ended.
    fn can_end(&self) -> Option<&Row> {
        self.selected_row().filter(|r| !ESSENTIAL.contains(&r.p.name()))
    }

    fn end_selected(&mut self) {
        let Some(row) = self.can_end().copied() else { return };
        match system::kill(CONTROL, row.p.pid) {
            Ok(()) => println!("taskmgr: ended '{}' (pid {})", row.p.name(), row.p.pid),
            Err(e) => println!("taskmgr: cannot end pid {}: error {e}", row.p.pid),
        }
        self.selected = None;
    }

    fn selected_index(&self) -> Option<usize> {
        self.rows[..self.count].iter().position(|r| Some(r.p.pid) == self.selected)
    }

    /// Moves the selection by `step` rows and keeps it in view.
    fn move_selection(&mut self, step: i32) {
        if self.count == 0 {
            return;
        }
        let to = match self.selected_index() {
            Some(i) => (i as i32 + step).clamp(0, self.count as i32 - 1) as usize,
            None => 0,
        };
        self.select(to);
    }

    /// Type-ahead: within `TYPE_AHEAD_MS` of the previous letter the
    /// letter extends the typed prefix and the first process (from the
    /// selected one) whose name starts with it is selected; otherwise it
    /// starts a new prefix and selects the next process after the selected
    /// one whose name starts with the letter, wrapping around.
    fn select_by_letter(&mut self, letter: u8, now: u64) {
        let extend = self.typed_len > 0
            && self.typed_len < self.typed.len()
            && now.saturating_sub(self.typed_at) < TYPE_AHEAD_MS;
        if !extend {
            self.typed_len = 0;
        }
        self.typed[self.typed_len] = letter;
        self.typed_len += 1;
        self.typed_at = now;
        let prefix = &self.typed[..self.typed_len];
        let here = self.selected_index();
        let start = match (here, extend) {
            (Some(i), true) => i,
            (Some(i), false) => i + 1,
            (None, _) => 0,
        };
        let found = (0..self.count).map(|k| (start + k) % self.count).find(|&i| {
            let name = self.rows[i].p.name().as_bytes();
            name.len() >= prefix.len() && name[..prefix.len()].eq_ignore_ascii_case(prefix)
        });
        if let Some(i) = found {
            self.select(i);
        }
    }

    /// Selects row `to` and scrolls it into view.
    fn select(&mut self, to: usize) {
        self.selected = Some(self.rows[to].p.pid);
        if to < self.scroll {
            self.scroll = to;
        } else if to >= self.scroll + VISIBLE {
            self.scroll = to + 1 - VISIBLE;
        }
    }
}

// ---- layout -----------------------------------------------------------------

fn list_rect() -> Rect {
    Rect::new(PAD, LIST_Y, W - 2 * PAD, H - FOOT_H - LIST_Y)
}

fn row_rect(i: usize) -> Rect {
    Rect::new(PAD, ROWS_Y + i as i32 * ROW_H, W - 2 * PAD, ROW_H)
}

fn column_at(x: i32) -> Option<Sort> {
    let x = x - PAD - 12;
    let inside = |c: (i32, i32)| x >= c.0 && x < c.0 + c.1;
    if inside(COL_NAME) {
        Some(Sort::Name)
    } else if inside(COL_PID) {
        Some(Sort::Pid)
    } else if inside(COL_CPU) {
        Some(Sort::Cpu)
    } else if inside(COL_MEM) {
        Some(Sort::Memory)
    } else {
        None
    }
}

fn end_button(f: &Fonts, lang: Lang) -> Rect {
    let w = ui::button_width(&f.medium14, tr(lang, "taskmgr.end"));
    Rect::new(W - PAD - w, H - 14 - size::CONTROL_HEIGHT, w, size::CONTROL_HEIGHT)
}

// ---- drawing ----------------------------------------------------------------

/// Bytes as "640 KB", "123 MB" or "1.5 GB" (binary units, as memory
/// sizes are shown).
fn memory_text(bytes: u64) -> Text<16> {
    let mut t = Text::new();
    let mb10 = bytes * 10 / (1 << 20);
    let _ = if bytes < 1 << 20 {
        write!(t, "{} KB", bytes >> 10)
    } else if mb10 >= 10240 {
        let gb10 = bytes * 10 / (1 << 30);
        write!(t, "{}.{} GB", gb10 / 10, gb10 % 10)
    } else if mb10 >= 100 {
        write!(t, "{} MB", mb10 / 10)
    } else {
        write!(t, "{}.{} MB", mb10 / 10, mb10 % 10)
    };
    t
}

fn percent_text(tenths: u32) -> Text<12> {
    let mut t = Text::new();
    let _ = write!(t, "{}.{} %", tenths / 10, tenths % 10);
    t
}

/// A meter card: icon, title, big value, detail line and the last minute
/// as a small chart, whose top is 100 %.
#[allow(clippy::too_many_arguments)]
fn meter(
    c: &mut Canvas,
    f: &Fonts,
    r: Rect,
    glyph: icon::Icon,
    title: &str,
    value: &str,
    detail: &str,
    hist: &History<{ perf::SAMPLES }>,
    series: usize,
    phase: u32,
) {
    ui::panel(c, r);
    let line = chart::series(series);
    icon::draw(c, glyph, r.x + 16, r.y + 15, 18, line);
    f.medium14.draw(c, r.x + 42, r.y + 29, title, color::muted());
    let vw = f.medium20.width(value);
    f.medium20.draw(c, r.right() - 16 - vw, r.y + 32, value, color::foreground());
    let old = c.set_clip(Rect::new(r.x + 16, r.y + 38, r.w - 32, 24).intersect(&c.clip()));
    f.regular14.draw(c, r.x + 16, r.y + 56, detail, color::muted());
    c.set_clip(old);
    let spark = Rect::new(r.x + 16, r.y + 64, r.w - 32, r.h - 74);
    let mut style = Style::small(line);
    style.grid_x = 10;
    chart::draw(c, spark, hist, perf::SAMPLES, 1000, phase, style);
}

/// How far the charts are between the last sample and the next one.
fn phase(app: &App) -> u32 {
    if !animations() {
        return chart::ONE;
    }
    let since = libfoddi::syscall::uptime_ms().saturating_sub(app.sampled_at);
    (since.min(REFRESH_MS) * chart::ONE as u64 / REFRESH_MS) as u32
}

/// The page area below the tabs.
fn page_rect() -> Rect {
    Rect::new(PAD, PAGE_Y, W - 2 * PAD, H - PAGE_Y - PAD)
}

fn draw(c: &mut Canvas, f: &Fonts, app: &App, fr: &mut perf::Frame) {
    let lang = app.lang;
    let phase = phase(app);
    if !fr.full {
        // Between two samples only the Performance charts move.
        let (pages, _) = app.monitor.pages();
        let page = pages[app.page];
        perf::draw(c, f, lang, page_rect(), app.monitor, page, app.hover_page, phase, fr);
        return;
    }
    c.fill_rect(Rect::new(0, 0, W, H), color::canvas());
    let selected = match app.tab {
        Tab::Processes => 0,
        Tab::Performance => 1,
    };
    let labels = [tr(lang, "taskmgr.tab.processes"), tr(lang, "taskmgr.tab.performance")];
    ui::segmented(c, &f.medium14, TABS, labels, selected, app.hover_tab);
    // Up time at the right of the tabs.
    let up = perf::uptime_text(app.monitor.perf.uptime_us.max(app.info.uptime_us));
    let mut buf = [0u8; 64];
    let up = tr_fmt(lang, "taskmgr.uptime", up.as_str(), &mut buf);
    let uw = f.regular14.width(up);
    f.regular14.draw_centered_v(c, W - PAD - uw, TABS.y, TABS.h, up, color::muted());
    match app.tab {
        Tab::Processes => draw_processes(c, f, app, phase),
        Tab::Performance => {
            let (pages, _) = app.monitor.pages();
            let page = pages[app.page];
            perf::draw(c, f, lang, page_rect(), app.monitor, page, app.hover_page, phase, fr)
        }
    }
}

fn draw_processes(c: &mut Canvas, f: &Fonts, app: &App, phase: u32) {
    let lang = app.lang;
    // Meters: processor and memory.
    let mw = (W - 2 * PAD - 12) / 2;
    let cpu_name = match app.info.cpu_name() {
        "" => app.info.vendor(),
        name => name,
    };
    meter(
        c,
        f,
        Rect::new(PAD, PAGE_Y, mw, METER_H),
        icons::CPU,
        tr(lang, "taskmgr.cpu"),
        percent_text(app.cpu).as_str(),
        cpu_name,
        &app.monitor.h_cpu,
        0,
        phase,
    );
    let used = app.info.total_ram.saturating_sub(app.info.free_ram);
    let mut of = Text::<40>::new();
    let _ =
        write!(of, "{} / {}", memory_text(used).as_str(), memory_text(app.info.total_ram).as_str());
    let mut free = [0u8; 64];
    let free = tr_fmt(lang, "taskmgr.free", memory_text(app.info.free_ram).as_str(), &mut free);
    meter(
        c,
        f,
        Rect::new(PAD + mw + 12, PAGE_Y, mw, METER_H),
        icons::MEMORY_STICK,
        tr(lang, "taskmgr.memory"),
        of.as_str(),
        free,
        &app.monitor.h_mem,
        4,
        phase,
    );

    // The list: column titles, then one row per process.
    let list = list_rect();
    ui::panel(c, list);
    let x0 = list.x + 12;
    let title = |c: &mut Canvas, col: (i32, i32), key: &'static str, sort: Sort, right: bool| {
        let text = tr(lang, key);
        let colour = if app.sort == sort { color::nav_active_text() } else { color::muted() };
        let x = if right { x0 + col.0 + col.1 - f.medium14.width(text) } else { x0 + col.0 };
        f.medium14.draw_centered_v(c, x, list.y, HEAD_H, text, colour);
    };
    title(c, COL_NAME, "taskmgr.col.name", Sort::Name, false);
    title(c, COL_PID, "taskmgr.col.pid", Sort::Pid, true);
    let state_title = tr(lang, "taskmgr.col.state");
    f.medium14.draw_centered_v(c, x0 + COL_STATE.0, list.y, HEAD_H, state_title, color::muted());
    title(c, COL_CPU, "taskmgr.col.cpu", Sort::Cpu, true);
    title(c, COL_MEM, "taskmgr.col.memory", Sort::Memory, true);
    c.fill_rect(Rect::new(list.x, list.y + HEAD_H - 1, list.w, 1), color::separator());

    let old = c.set_clip(Rect::new(list.x, ROWS_Y, list.w, list.bottom() - ROWS_Y - 6));
    for (i, row) in app.rows[app.scroll..app.count].iter().take(VISIBLE).enumerate() {
        let r = row_rect(i);
        let selected = app.selected == Some(row.p.pid);
        if selected {
            c.fill_round_rect(r.inset(2), 5, color::nav_active());
        } else if app.hover_row == Some(i) {
            c.fill_round_rect(r.inset(2), 5, color::nav_hover());
        }
        let text = if selected { color::nav_active_text() } else { color::foreground() };
        let right = |c: &mut Canvas, col: (i32, i32), s: &str, colour: Color| {
            let x = x0 + col.0 + col.1 - f.regular14.width(s);
            f.regular14.draw_centered_v(c, x, r.y, r.h, s, colour);
        };
        f.regular14.draw_centered_v(c, x0 + COL_NAME.0, r.y, r.h, row.p.name(), text);
        let mut pid = Text::<12>::new();
        let _ = write!(pid, "{}", row.p.pid);
        right(c, COL_PID, pid.as_str(), color::muted());
        let state = match row.p.state() {
            system::State::Running | system::State::Ready => "taskmgr.state.running",
            system::State::Waiting => "taskmgr.state.waiting",
            system::State::Sleeping => "taskmgr.state.sleeping",
            system::State::Ending => "taskmgr.state.ending",
        };
        f.regular14.draw_centered_v(c, x0 + COL_STATE.0, r.y, r.h, tr(lang, state), color::muted());
        // A small bar behind the CPU figure shows the share at a glance.
        if row.cpu > 0 {
            let bar = Rect::new(x0 + COL_CPU.0 + 8, r.y + r.h / 2 - 2, 40, 4);
            chart::bar(c, bar, row.cpu, chart::series(0));
        }
        let busy = if row.cpu >= 500 { color::warning() } else { text };
        right(c, COL_CPU, percent_text(row.cpu).as_str(), busy);
        right(c, COL_MEM, memory_text(row.p.memory).as_str(), text);
    }
    c.set_clip(old);
    // Scroll bar, when not every process fits.
    if app.count > VISIBLE {
        let track = Rect::new(list.right() - 8, ROWS_Y + 4, 4, VISIBLE as i32 * ROW_H - 8);
        let h = (track.h * VISIBLE as i32 / app.count as i32).max(24);
        let y = track.y + (track.h - h) * app.scroll as i32 / (app.count - VISIBLE) as i32;
        c.fill_round_rect(Rect::new(track.x, y, track.w, h), 2, color::control_border());
    }

    // Foot: a summary and the button.
    let mut count = Text::<12>::new();
    let _ = write!(count, "{}", app.count);
    let mut summary = [0u8; 96];
    let summary = tr_fmt(lang, "taskmgr.summary", count.as_str(), &mut summary);
    f.regular14.draw_centered_v(
        c,
        PAD + 4,
        H - 14 - size::CONTROL_HEIGHT,
        size::CONTROL_HEIGHT,
        summary,
        color::muted(),
    );
    let state = if app.can_end().is_none() {
        State::Disabled
    } else if app.pressed_end && app.hover_end {
        State::Pressed
    } else if app.hover_end {
        State::Hover
    } else {
        State::Normal
    };
    let label = tr(lang, "taskmgr.end");
    ui::button(c, &f.medium14, end_button(f, lang), label, ButtonKind::Primary, state);
}

impl App {
    fn set_tab(&mut self, tab: Tab) {
        if self.tab != tab {
            self.tab = tab;
            let name = match tab {
                Tab::Processes => "processes",
                Tab::Performance => "performance",
            };
            println!("taskmgr: showing {name}");
        }
    }

    fn set_page(&mut self, page: usize) {
        let (pages, n) = self.monitor.pages();
        let page = page.min(n - 1);
        if page != self.page {
            self.page = page;
            println!("taskmgr: performance page {:?}", pages[page]);
        }
    }

    /// The Performance sidebar entry at (x, y).
    fn page_at(&self, x: i32, y: i32) -> Option<usize> {
        let (_, n) = self.monitor.pages();
        (0..n).find(|&i| perf::entry_rect(page_rect(), i).contains(x, y))
    }
}

static mut MONITOR: Option<perf::Monitor> = None;
static mut ROWS: [Row; MAX_PROCESSES] = [Row { p: Process::EMPTY, cpu: 0 }; MAX_PROCESSES];
static mut LAST: [(u64, u64); MAX_PROCESSES] = [(0, 0); MAX_PROCESSES];

fn main() -> i32 {
    let args = libfoddi::start_args();
    let lang = Lang::from_index(args[0] & 0xff);
    let has_net = args[0] & 1 << 16 != 0;
    let has_storage = args[0] & 1 << 17 != 0;
    let net = has_net.then_some(2);
    let storage = has_storage.then_some(2 + has_net as ipc::Handle);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.taskmgr"),
    ) else {
        return 1;
    };
    // The big parts of the state live in statics: the user stack is 64 KiB.
    // SAFETY: the only references to these statics, taken once here in
    // this single-threaded program.
    let (monitor, rows, last) = unsafe {
        let m = &mut *core::ptr::addr_of_mut!(MONITOR);
        (
            m.insert(perf::Monitor::new(&d, net, storage)),
            &mut *core::ptr::addr_of_mut!(ROWS),
            &mut *core::ptr::addr_of_mut!(LAST),
        )
    };
    let mut app = App {
        lang,
        tab: Tab::Processes,
        hover_tab: None,
        page: 0,
        hover_page: None,
        monitor,
        sampled_at: 0,
        info: system::info(),
        cpu: 0,
        rows,
        count: 0,
        last,
        last_count: 0,
        last_uptime: 0,
        last_idle: 0,
        sort: Sort::Cpu,
        selected: None,
        typed: [0; 16],
        typed_len: 0,
        typed_at: 0,
        scroll: 0,
        hover_row: None,
        hover_end: false,
        pressed_end: false,
    };
    app.sample();
    app.monitor.sample(&d);
    app.sampled_at = libfoddi::syscall::uptime_ms();
    let redraw = |win: &mut libfoddi::display::Surface, d: &Display, app: &App, full: bool| {
        let mut fr = perf::Frame::new(full);
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        draw(&mut c, &f, app, &mut fr);
        if full {
            let _ = d.present_all(win);
        } else {
            for r in fr.redrawn() {
                let _ = d.present(win, r.x, r.y, r.w, r.h);
            }
        }
    };
    redraw(&mut win, &d, &app, true);
    let _ = d.show(&win, true);
    let _ = ipc::notify_after(d.notification, TICK, REFRESH_MS);
    println!(
        "taskmgr: ready ({} processes, {} MiB of RAM, processor '{}', network {}, disks {})",
        app.count,
        app.info.total_ram >> 20,
        app.info.cpu_name(),
        if has_net { "yes" } else { "no" },
        app.monitor.pages().1 - 5,
    );

    let end = end_button(&f, lang);
    let tabs = ui::segments::<2>(TABS);
    // A frame timer is armed while the Performance tab animates.
    let mut frame_armed = false;
    loop {
        if app.tab == Tab::Performance && animations() && !frame_armed {
            frame_armed = ipc::notify_after(d.notification, FRAME, FRAME_MS).is_ok();
        }
        let Ok(bits) = d.wait() else { return 1 };
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("taskmgr: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
                continue;
            }
            let leave = e.is(EventKind::Leave);
            let tab = (!leave).then(|| tabs.iter().position(|t| t.contains(e.x, e.y))).flatten();
            if e.is(EventKind::MouseMove) || leave {
                dirty |= tab != app.hover_tab;
                app.hover_tab = tab;
            } else if e.is(EventKind::ButtonDown) && e.code == 0 && tab.is_some() {
                app.set_tab(if tab == Some(0) { Tab::Processes } else { Tab::Performance });
                dirty = true;
                continue;
            }
            if e.is(EventKind::Key) && e.code == key::TAB {
                let next = match app.tab {
                    Tab::Processes => Tab::Performance,
                    Tab::Performance => Tab::Processes,
                };
                app.set_tab(next);
                dirty = true;
                continue;
            }
            if app.tab == Tab::Performance {
                let over = (!leave).then(|| app.page_at(e.x, e.y)).flatten();
                if e.is(EventKind::MouseMove) || leave {
                    dirty |= over != app.hover_page;
                    app.hover_page = over;
                } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                    if let Some(p) = over {
                        app.set_page(p);
                        dirty = true;
                    }
                } else if e.is(EventKind::Key) {
                    let (_, n) = app.monitor.pages();
                    match key::plain(e.code) {
                        key::UP => app.set_page(app.page.saturating_sub(1)),
                        key::DOWN => app.set_page(app.page + 1),
                        key::HOME => app.set_page(0),
                        key::END => app.set_page(n - 1),
                        _ => {}
                    }
                    dirty = true;
                }
                continue;
            }
            let over_end = !leave && end.contains(e.x, e.y);
            let row = (!leave && e.y >= ROWS_Y && list_rect().contains(e.x, e.y))
                .then(|| ((e.y - ROWS_Y) / ROW_H) as usize)
                .filter(|&i| i < VISIBLE && app.scroll + i < app.count);
            if e.is(EventKind::MouseMove) || leave {
                dirty |= row != app.hover_row || over_end != app.hover_end;
                (app.hover_row, app.hover_end) = (row, over_end);
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                if let Some(i) = row {
                    app.selected = Some(app.rows[app.scroll + i].p.pid);
                } else if over_end {
                    app.pressed_end = true;
                } else if e.y >= LIST_Y
                    && e.y < ROWS_Y
                    && let Some(sort) = column_at(e.x)
                {
                    app.sort = sort;
                    app.sort_rows();
                    println!("taskmgr: sorted by {sort:?}");
                }
                dirty = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                if app.pressed_end && over_end {
                    app.end_selected();
                }
                app.pressed_end = false;
                dirty = true;
            } else if e.is(EventKind::Scroll) {
                let max = app.count.saturating_sub(VISIBLE) as i32;
                app.scroll = (app.scroll as i32 + e.code as i32 * 3).clamp(0, max) as usize;
                dirty = true;
            } else if e.is(EventKind::Key) {
                match key::plain(e.code) {
                    key::UP => app.move_selection(-1),
                    key::DOWN => app.move_selection(1),
                    key::HOME => app.move_selection(-(MAX_PROCESSES as i32)),
                    key::END => app.move_selection(MAX_PROCESSES as i32),
                    key::DELETE => app.end_selected(),
                    c @ 0x20..0x7f => app.select_by_letter(
                        (c as u8).to_ascii_lowercase(),
                        libfoddi::syscall::uptime_ms(),
                    ),
                    _ => {}
                }
                dirty = true;
            }
        }
        if bits & TICK != 0 {
            let _ = ipc::notify_after(d.notification, TICK, REFRESH_MS);
            app.sample();
            app.monitor.sample(&d);
            app.sampled_at = libfoddi::syscall::uptime_ms();
            dirty = true;
        }
        if bits & FRAME != 0 {
            frame_armed = false;
            if !dirty && app.tab == Tab::Performance {
                redraw(&mut win, &d, &app, false);
            }
        }
        if dirty {
            redraw(&mut win, &d, &app, true);
        }
    }
}
