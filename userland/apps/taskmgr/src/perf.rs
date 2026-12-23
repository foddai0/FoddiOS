//! The Performance view: live charts of the processor (per core), memory,
//! disks, network, graphics and sensors, with the facts of each device.
//!
//! Every second [`Monitor::sample`] reads the counters (`sys_info`,
//! `sys_perf`, netd's `NET_COUNTERS`, storaged's `STG_IO`, the display
//! server's `DISPLAY_STATS`) and turns their growth into rates; between
//! two samples the charts slide left smoothly (ADR-0072).

use core::cell::{Cell, UnsafeCell};
use core::fmt::Write;

use foddi_gfx::chart::{self, History, Style};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::Display;
use libfoddi::fs::{IoStats, Media};
use libfoddi::ipc::Handle;
use libfoddi::net::{Counters, Net};
use libfoddi::storage::Storage;
use libfoddi::system::{self, Info, PERF_CPUS, Perf};

use crate::{memory_text, percent_text};

/// Samples kept: one minute.
pub const SAMPLES: usize = 61;
type Hist = History<SAMPLES>;
/// Disks shown (the sidebar has room for three).
const MAX_DISKS: usize = 3;
/// Where the netd buffer is mapped.
const NET_BUF: u64 = 0x1000_0000;

/// A page of the view, in sidebar order.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Page {
    Cpu,
    Memory,
    Disk(usize),
    Network,
    Gpu,
    Sensors,
}

#[derive(Clone, Copy, Default)]
struct DiskInfo {
    model: [u8; 32],
    model_len: usize,
    bytes: u64,
    media: Media,
    space: Option<(u64, u64)>,
    counting: bool,
}

impl DiskInfo {
    fn model(&self) -> &str {
        core::str::from_utf8(&self.model[..self.model_len]).unwrap_or("")
    }
}

pub struct Monitor {
    pub info: Info,
    pub perf: Perf,
    net: Option<Net>,
    storage: Option<Storage>,
    disks: [DiskInfo; MAX_DISKS],
    disk_count: usize,
    last_io: [IoStats; MAX_DISKS],
    last_net: Option<Counters>,
    last_gpu: Option<libfoddi::display::Stats>,
    first: bool,
    samples: u64,
    // Rates of the last interval.
    pub cpu: u32,
    pub cores: [u32; PERF_CPUS],
    mhz: u64,
    switches_s: u64,
    interrupts_s: u64,
    syscalls_s: u64,
    disk_read: [u64; MAX_DISKS],
    disk_write: [u64; MAX_DISKS],
    disk_active: [u32; MAX_DISKS],
    net_rx: u64,
    net_tx: u64,
    traffic: Counters,
    ipv4: Option<libfoddi::net::Ipv4>,
    mac: [u8; 6],
    gpu_load: u32,
    fps: u64,
    pixels_s: u64,
    gpu: libfoddi::display::Stats,
    resolution: (i32, i32),
    // Histories.
    pub h_cpu: Hist,
    h_cores: [Hist; PERF_CPUS],
    pub h_mem: Hist,
    h_disk: [Hist; MAX_DISKS],
    h_read: [Hist; MAX_DISKS],
    h_write: [Hist; MAX_DISKS],
    h_rx: Hist,
    h_tx: Hist,
    h_gpu: Hist,
    /// Tenths of a degree.
    h_temp: Hist,
}

/// Rate per second of a counter that grew by `delta` in `us` microseconds.
fn per_second(delta: u64, us: u64) -> u64 {
    (delta as u128 * 1_000_000 / us.max(1) as u128) as u64
}

fn clamp32(v: u64) -> u32 {
    v.min(u32::MAX as u64) as u32
}

impl Monitor {
    /// `net` and `storage` are the capabilities the shell gave, if any.
    pub fn new(d: &Display, net: Option<Handle>, storage: Option<Handle>) -> Monitor {
        let mut net = net.and_then(|h| {
            Net::connect(h, NET_BUF)
                .inspect_err(|e| libfoddi::println!("taskmgr: no network counters: error {e}"))
                .ok()
        });
        // The shell's capability is look-only (SEC8): say once whether netd
        // refuses what the Task Manager never needs (the configuration).
        if let Some(n) = net.as_mut() {
            match n.config() {
                Err(libfoddi::syscall::EPERM) => {
                    libfoddi::println!("taskmgr: network access is look-only")
                }
                _ => libfoddi::println!("taskmgr: warning: network access is not look-only"),
            }
        }
        let storage = storage.map(Storage);
        let mut disks = [DiskInfo::default(); MAX_DISKS];
        let mut disk_count = 0;
        if let Some(s) = &storage {
            let n = s.disks().unwrap_or(0).min(MAX_DISKS);
            for (i, slot) in disks.iter_mut().enumerate().take(n) {
                let Ok(disk) = s.disk(i) else { break };
                let model = disk.model().as_bytes();
                let len = model.len().min(32);
                slot.model[..len].copy_from_slice(&model[..len]);
                slot.model_len = len;
                slot.bytes = disk.sectors * 512;
                slot.media = s.identify(i).map(|id| id.media).unwrap_or_default();
                slot.space = s.usage(i).ok().map(|(t, f, _)| (t, f));
                slot.counting = s.io(i).is_ok();
                disk_count += 1;
            }
        }
        let resolution = match d.output(0) {
            Ok(Some(o)) => (o.width, o.height),
            _ => (0, 0),
        };
        Monitor {
            info: system::info(),
            perf: Perf::default(),
            net,
            storage,
            disks,
            disk_count,
            last_io: [IoStats::default(); MAX_DISKS],
            last_net: None,
            last_gpu: None,
            first: true,
            samples: 0,
            cpu: 0,
            cores: [0; PERF_CPUS],
            mhz: 0,
            switches_s: 0,
            interrupts_s: 0,
            syscalls_s: 0,
            disk_read: [0; MAX_DISKS],
            disk_write: [0; MAX_DISKS],
            disk_active: [0; MAX_DISKS],
            net_rx: 0,
            net_tx: 0,
            traffic: Counters::default(),
            ipv4: None,
            mac: [0; 6],
            gpu_load: 0,
            fps: 0,
            pixels_s: 0,
            gpu: Default::default(),
            resolution,
            h_cpu: Hist::new(),
            h_cores: [Hist::new(); PERF_CPUS],
            h_mem: Hist::new(),
            h_disk: [Hist::new(); MAX_DISKS],
            h_read: [Hist::new(); MAX_DISKS],
            h_write: [Hist::new(); MAX_DISKS],
            h_rx: Hist::new(),
            h_tx: Hist::new(),
            h_gpu: Hist::new(),
            h_temp: Hist::new(),
        }
    }

    pub fn pages(&self) -> ([Page; 8], usize) {
        let mut out = [Page::Cpu; 8];
        let mut n = 0;
        let mut add = |p| {
            out[n] = p;
            n += 1;
        };
        add(Page::Cpu);
        add(Page::Memory);
        for i in 0..self.disk_count {
            add(Page::Disk(i));
        }
        add(Page::Network);
        add(Page::Gpu);
        add(Page::Sensors);
        (out, n)
    }

    /// Reads every counter and records the rates since the last call.
    pub fn sample(&mut self, d: &Display) {
        let info = system::info();
        let perf = system::perf_full(crate::CONTROL);
        let first = self.first;
        let us = perf.uptime_us.saturating_sub(self.perf.uptime_us).max(1);
        let tsc_us = |ticks: u64| ticks * 1_000_000 / info.tsc_hz.max(1);
        let permille = |busy_us: u64| (busy_us.min(us) * 1000 / us) as u32;

        if !first {
            // Processor: each core's busy share, the total as their mean.
            let mut sum = 0;
            for i in 0..perf.cpus {
                let idle = perf.idle_us[i].saturating_sub(self.perf.idle_us[i]);
                self.cores[i] = 1000 - permille(idle);
                self.h_cores[i].push(self.cores[i]);
                sum += self.cores[i];
            }
            self.cpu = sum / perf.cpus.max(1) as u32;
            self.switches_s = per_second(perf.switches - self.perf.switches, us);
            self.interrupts_s = per_second(perf.interrupts - self.perf.interrupts, us);
            self.syscalls_s = per_second(perf.syscalls - self.perf.syscalls, us);
            let (da, dm) = (perf.aperf - self.perf.aperf, perf.mperf - self.perf.mperf);
            self.mhz = if perf.has_frequency() && dm > 0 {
                let base = if perf.base_mhz > 0 { perf.base_mhz } else { info.tsc_hz / 1_000_000 };
                (base as u128 * da as u128 / dm as u128) as u64
            } else {
                0
            };
            self.h_cpu.push(self.cpu);
        }
        let used = info.total_ram.saturating_sub(info.free_ram);
        self.h_mem.push((used * 1000 / info.total_ram.max(1)) as u32);
        let temp = if perf.package_mc > 0 { perf.package_mc } else { perf.core_mc };
        self.h_temp.push((temp / 100) as u32);

        // Disks.
        if let Some(s) = &self.storage {
            for i in 0..self.disk_count {
                let Ok(io) = s.io(i) else { continue };
                let last = self.last_io[i];
                if !first {
                    let busy = tsc_us(io.busy_ticks.wrapping_sub(last.busy_ticks));
                    self.disk_active[i] = permille(busy);
                    self.disk_read[i] = per_second(io.read_bytes - last.read_bytes, us);
                    self.disk_write[i] = per_second(io.written_bytes - last.written_bytes, us);
                    self.h_disk[i].push(self.disk_active[i]);
                    self.h_read[i].push(clamp32(self.disk_read[i]));
                    self.h_write[i].push(clamp32(self.disk_write[i]));
                }
                self.last_io[i] = io;
                // Free space changes slowly: every 10 seconds.
                if self.samples.is_multiple_of(10) {
                    self.disks[i].space = s.usage(i).ok().map(|(t, f, _)| (t, f));
                }
            }
        }

        // Network.
        if let Some(n) = self.net.as_mut() {
            if let Ok(c) = n.counters() {
                if let Some(last) = self.last_net {
                    self.net_rx = per_second(c.rx_bytes - last.rx_bytes, us);
                    self.net_tx = per_second(c.tx_bytes - last.tx_bytes, us);
                    self.h_rx.push(clamp32(self.net_rx));
                    self.h_tx.push(clamp32(self.net_tx));
                }
                self.traffic = c;
                self.last_net = Some(c);
            }
            if self.samples.is_multiple_of(5)
                && let Ok(st) = n.status()
            {
                self.ipv4 = st.ipv4.map(|c| c.address);
                self.mac = st.mac;
            }
        }

        // Graphics: the compositor's share of time, frames and pixels.
        if let Ok(g) = d.stats() {
            if let Some(last) = self.last_gpu {
                let busy = tsc_us(g.busy_ticks.wrapping_sub(last.busy_ticks));
                self.gpu_load = permille(busy);
                self.fps = per_second(g.frames - last.frames, us);
                self.pixels_s = per_second(g.pixels - last.pixels, us);
                self.h_gpu.push(self.gpu_load);
            }
            self.gpu = g;
            self.last_gpu = Some(g);
        }

        self.info = info;
        self.perf = perf;
        self.first = false;
        self.samples += 1;
    }
}

// ---- formatting ---------------------------------------------------------------

/// Bytes per second as "0 B/s", "12.3 KB/s", "4.5 MB/s" (decimal units, as
/// transfer rates are shown).
fn rate_text(bps: u64) -> Text<20> {
    let mut t = Text::new();
    let _ = if bps < 1000 {
        write!(t, "{bps} B/s")
    } else if bps < 1_000_000 {
        write!(t, "{}.{} KB/s", bps / 1000, bps / 100 % 10)
    } else if bps < 1_000_000_000 {
        write!(t, "{}.{} MB/s", bps / 1_000_000, bps / 100_000 % 10)
    } else {
        write!(t, "{}.{} GB/s", bps / 1_000_000_000, bps / 100_000_000 % 10)
    };
    t
}

/// A size in decimal units, as disks are sold ("256 GB", "1.9 TB").
fn size_text(bytes: u64) -> Text<16> {
    let mut t = Text::new();
    let gb10 = bytes / 100_000_000;
    let _ = if gb10 >= 10_000 {
        write!(t, "{}.{} TB", gb10 / 10_000, gb10 / 1000 % 10)
    } else if gb10 >= 100 {
        write!(t, "{} GB", gb10 / 10)
    } else if bytes >= 1_000_000_000 {
        write!(t, "{}.{} GB", gb10 / 10, gb10 % 10)
    } else {
        write!(t, "{} MB", bytes / 1_000_000)
    };
    t
}

fn count_text(n: u64) -> Text<24> {
    let mut t = Text::new();
    // Thousands separated by a no-break space, readable in both languages.
    let mut digits = [0u8; 20];
    let mut len = 0;
    let mut v = n;
    loop {
        digits[len] = b'0' + (v % 10) as u8;
        len += 1;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    for i in (0..len).rev() {
        let _ = t.write_char(digits[i] as char);
        if i > 0 && i % 3 == 0 {
            let _ = t.write_char('\u{a0}');
        }
    }
    t
}

fn mhz_text(mhz: u64) -> Text<16> {
    let mut t = Text::new();
    let _ = write!(t, "{}.{:02} GHz", mhz / 1000, mhz % 1000 / 10);
    t
}

fn temp_text(mc: u64) -> Text<16> {
    let mut t = Text::new();
    let _ = write!(t, "{} °C", (mc + 500) / 1000);
    t
}

/// Time since boot as "3:04:05" or "2 d 3:04:05".
pub fn uptime_text(us: u64) -> Text<24> {
    let s = us / 1_000_000;
    let mut t = Text::new();
    let (d, h, m, sec) = (s / 86_400, s / 3600 % 24, s / 60 % 60, s % 60);
    let _ = if d > 0 {
        write!(t, "{d} d {h}:{m:02}:{sec:02}")
    } else {
        write!(t, "{h}:{m:02}:{sec:02}")
    };
    t
}

fn media_key(m: Media) -> &'static str {
    match m {
        Media::Hdd => "disks.kind.hdd",
        Media::Ssd => "disks.kind.ssd",
        Media::Nvme => "disks.kind.nvme",
        Media::Virtual => "disks.kind.virtual",
        Media::Usb => "disks.kind.usb",
        Media::Mirror => "disks.kind.mirror",
        _ => "disks.kind.unknown",
    }
}

// ---- layout -----------------------------------------------------------------

/// The sidebar and the detail panel inside `area`.
pub const SIDEBAR_W: i32 = 236;
const ENTRY_H: i32 = 62;

pub fn sidebar_rect(area: Rect) -> Rect {
    Rect::new(area.x, area.y, SIDEBAR_W, area.h)
}

pub fn entry_rect(area: Rect, i: usize) -> Rect {
    Rect::new(area.x + 6, area.y + 6 + i as i32 * ENTRY_H, SIDEBAR_W - 12, ENTRY_H - 4)
}

fn detail_rect(area: Rect) -> Rect {
    Rect::new(area.x + SIDEBAR_W + 12, area.y, area.w - SIDEBAR_W - 12, area.h)
}

// ---- drawing ----------------------------------------------------------------

/// What a call to [`draw`] does: the whole view, or only the moving
/// charts between two samples (then it lists what it redrew, so only
/// those rectangles are presented).
pub struct Frame {
    pub full: bool,
    pub rects: [Rect; 16],
    pub count: usize,
}

impl Frame {
    pub fn new(full: bool) -> Frame {
        Frame { full, rects: [Rect::new(0, 0, 0, 0); 16], count: 0 }
    }

    fn redrew(&mut self, r: Rect) {
        if self.count < self.rects.len() {
            self.rects[self.count] = r;
            self.count += 1;
        }
    }

    pub fn redrawn(&self) -> &[Rect] {
        &self.rects[..self.count]
    }
}

/// One line of the sidebar: the page's name, its value and a small chart.
struct Entry<'a> {
    glyph: icon::Icon,
    title: &'a str,
    value: &'a str,
    hist: &'a Hist,
    max: u32,
    series: usize,
}

/// The facts under a page's chart: label and value, three per row.
struct Facts<'a, const N: usize> {
    cells: [(&'a str, &'a str); N],
    count: usize,
}

impl<'a, const N: usize> Facts<'a, N> {
    fn new() -> Self {
        Facts { cells: [("", ""); N], count: 0 }
    }

    fn add(&mut self, label: &'a str, value: &'a str) {
        if self.count < N {
            self.cells[self.count] = (label, value);
            self.count += 1;
        }
    }
}

/// Text storage for one frame: formatted values live here while drawn.
/// Append-only, so the slices handed out never change.
struct Strings {
    buf: UnsafeCell<[u8; 2048]>,
    used: Cell<usize>,
}

impl Strings {
    fn new() -> Strings {
        Strings { buf: UnsafeCell::new([0; 2048]), used: Cell::new(0) }
    }

    /// Keeps a copy of `s` (cut at a character boundary when full) for as
    /// long as the storage lives.
    fn keep(&self, s: &str) -> &str {
        let start = self.used.get();
        let mut n = s.len().min(2048 - start);
        while !s.is_char_boundary(n) {
            n -= 1;
        }
        // SAFETY: bytes from `start` on have never been handed out, and
        // `used` moves past them before this returns, so no slice given
        // out earlier or later overlaps the ones written here.
        let bytes = unsafe {
            let base = (*self.buf.get()).as_mut_ptr().add(start);
            core::ptr::copy_nonoverlapping(s.as_ptr(), base, n);
            core::slice::from_raw_parts(base, n)
        };
        self.used.set(start + n);
        core::str::from_utf8(bytes).unwrap_or("")
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_entry(
    c: &mut Canvas,
    f: &Fonts,
    fr: &mut Frame,
    r: Rect,
    e: &Entry,
    selected: bool,
    hover: bool,
    phase: u32,
) {
    let line = chart::series(e.series);
    let spark = Rect::new(r.right() - 70, r.y + 10, 60, r.h - 20);
    // Inside the rounded corners, so it can be redrawn on its own.
    let inner = spark.inset(3);
    if !fr.full {
        c.fill_rect(inner, color::canvas());
        chart::draw(c, inner, e.hist, SAMPLES, e.max, phase, Style::small(line));
        fr.redrew(inner);
        return;
    }
    if selected {
        c.fill_round_rect(r, 10, color::nav_active());
    } else if hover {
        c.fill_round_rect(r, 10, color::nav_hover());
    }
    c.fill_round_rect(spark, 6, color::canvas());
    chart::draw(c, inner, e.hist, SAMPLES, e.max, phase, Style::small(line));
    icon::draw(c, e.glyph, r.x + 10, r.y + 10, 16, line);
    let title = if selected { color::nav_active_text() } else { color::foreground() };
    let clip = Rect::new(r.x, r.y, spark.x - r.x - 6, r.h);
    let old = c.set_clip(clip.intersect(&c.clip()));
    f.medium14.draw(c, r.x + 34, r.y + 24, e.title, title);
    f.regular14.draw(c, r.x + 34, r.y + 45, e.value, color::muted());
    c.set_clip(old);
}

fn draw_facts<const N: usize>(c: &mut Canvas, f: &Fonts, r: Rect, facts: &Facts<N>) {
    let cols = 3;
    let w = r.w / cols;
    for (i, (label, value)) in facts.cells[..facts.count].iter().enumerate() {
        let x = r.x + (i as i32 % cols) * w;
        let y = r.y + (i as i32 / cols) * 50;
        let old = c.set_clip(Rect::new(x, y, w - 12, 50).intersect(&c.clip()));
        f.regular14.draw(c, x, y + 14, label, color::muted());
        f.semibold16.draw(c, x, y + 36, value, color::foreground());
        c.set_clip(old);
    }
}

/// A chart in a card: caption with a legend at the left, scale at the right.
#[allow(clippy::too_many_arguments)]
fn chart_card(
    c: &mut Canvas,
    f: &Fonts,
    fr: &mut Frame,
    r: Rect,
    caption: &str,
    scale: &str,
    lines: &[(&Hist, usize, &str)],
    max: u32,
    phase: u32,
) {
    let plot = Rect::new(r.x, r.y + 22, r.w, r.h - 22);
    // Inside the rounded corners, so it can be redrawn on its own.
    let inner = plot.inset(4);
    if fr.full {
        draw_caption(c, f, r, caption, scale, lines);
        c.fill_round_rect(plot, 10, color::canvas());
        c.stroke_round_rect(plot, 10, 1, color::border());
    } else {
        c.fill_rect(inner, color::canvas());
        fr.redrew(inner);
    }
    for (k, &(h, s, _)) in lines.iter().enumerate() {
        let mut style = Style::large(chart::series(s));
        if k > 0 {
            // The second line: less fill, so the first stays readable.
            style.fill_top = 50;
            style.fill_bottom = 6;
            style.grid_y = 0;
            style.grid_x = 0;
        }
        chart::draw(c, inner, h, SAMPLES, max, phase, style);
    }
}

fn draw_caption(
    c: &mut Canvas,
    f: &Fonts,
    r: Rect,
    caption: &str,
    scale: &str,
    lines: &[(&Hist, usize, &str)],
) {
    f.regular14.draw(c, r.x, r.y + 14, caption, color::muted());
    let sw = f.regular14.width(scale);
    f.regular14.draw(c, r.right() - sw, r.y + 14, scale, color::muted());
    // Legend after the caption when there are two lines.
    if lines.len() > 1 {
        let mut x = r.x + f.regular14.width(caption) + 18;
        for &(_, s, name) in lines {
            c.fill_circle(x + 4, r.y + 9, 4, chart::series(s));
            f.regular14.draw(c, x + 13, r.y + 14, name, color::muted());
            x += 13 + f.regular14.width(name) + 16;
        }
    }
}

fn draw_title(c: &mut Canvas, f: &Fonts, inner: Rect, title: &str, subtitle: &str) {
    f.medium28.draw(c, inner.x, inner.y + 28, title, color::foreground());
    let tw = f.medium28.width(title);
    let old = c.set_clip(
        Rect::new(inner.x + tw + 16, inner.y, inner.w - tw - 16, 40).intersect(&c.clip()),
    );
    let sw = f.regular16.width(subtitle);
    let x = (inner.right() - sw).max(inner.x + tw + 16);
    f.regular16.draw(c, x, inner.y + 26, subtitle, color::muted());
    c.set_clip(old);
}

/// A two-line rate chart's top: a nice round rate above both lines.
fn rate_max(a: &Hist, b: &Hist) -> u32 {
    chart::nice_max(a.max().max(b.max()) as u64, 10_000).min(u32::MAX as u64) as u32
}

#[allow(clippy::too_many_arguments)]
pub fn draw(
    c: &mut Canvas,
    f: &Fonts,
    lang: Lang,
    area: Rect,
    m: &Monitor,
    page: Page,
    hover: Option<usize>,
    phase: u32,
    fr: &mut Frame,
) {
    let s = Strings::new();
    let side = sidebar_rect(area);
    if fr.full {
        ui::panel(c, side);
    }
    let (pages, n) = m.pages();
    let info = &m.info;
    let used = info.total_ram.saturating_sub(info.free_ram);
    let mut fmt1 = [0u8; 96];

    // Sidebar.
    for (i, &p) in pages[..n].iter().enumerate() {
        let r = entry_rect(area, i);
        let e = match p {
            Page::Cpu => {
                let mut v = Text::<40>::new();
                let _ = write!(v, "{}", percent_text(m.cpu).as_str());
                if m.mhz > 0 {
                    let _ = write!(v, "  {}", mhz_text(m.mhz).as_str());
                }
                Entry {
                    glyph: icons::CPU,
                    title: tr(lang, "taskmgr.perf.cpu"),
                    value: s.keep(v.as_str()),
                    hist: &m.h_cpu,
                    max: 1000,
                    series: 0,
                }
            }
            Page::Memory => {
                let mut v = Text::<40>::new();
                let share = (used * 1000 / info.total_ram.max(1)) as u32;
                let _ =
                    write!(v, "{} · {}", memory_text(used).as_str(), percent_text(share).as_str());
                Entry {
                    glyph: icons::MEMORY_STICK,
                    title: tr(lang, "taskmgr.perf.memory"),
                    value: s.keep(v.as_str()),
                    hist: &m.h_mem,
                    max: 1000,
                    series: 4,
                }
            }
            Page::Disk(k) => {
                let mut num = Text::<8>::new();
                let _ = write!(num, "{k}");
                let title = s.keep(tr_fmt(lang, "taskmgr.perf.disk", num.as_str(), &mut fmt1));
                let mut v = Text::<40>::new();
                let _ = write!(v, "{}", percent_text(m.disk_active[k]).as_str());
                Entry {
                    glyph: icons::HARD_DRIVE,
                    title,
                    value: s.keep(v.as_str()),
                    hist: &m.h_disk[k],
                    max: 1000,
                    series: 2,
                }
            }
            Page::Network => {
                let value = if m.net_is_there() {
                    let mut v = Text::<48>::new();
                    let _ = write!(
                        v,
                        "{} · {}",
                        rate_text(m.net_rx).as_str(),
                        rate_text(m.net_tx).as_str()
                    );
                    s.keep(v.as_str())
                } else {
                    tr(lang, "taskmgr.value.offline")
                };
                Entry {
                    glyph: icons::NETWORK,
                    title: tr(lang, "taskmgr.perf.network"),
                    value,
                    hist: &m.h_rx,
                    max: rate_max(&m.h_rx, &m.h_tx),
                    series: 1,
                }
            }
            Page::Gpu => {
                let mut v = Text::<40>::new();
                let _ = write!(v, "{}", percent_text(m.gpu_load).as_str());
                Entry {
                    glyph: icons::MONITOR,
                    title: tr(lang, "taskmgr.perf.gpu"),
                    value: s.keep(v.as_str()),
                    hist: &m.h_gpu,
                    max: 1000,
                    series: 3,
                }
            }
            Page::Sensors => {
                let t = m.temperature();
                let value = if t > 0 {
                    s.keep(temp_text(t).as_str())
                } else {
                    tr(lang, "taskmgr.value.na")
                };
                Entry {
                    glyph: icons::SUN,
                    title: tr(lang, "taskmgr.perf.sensors"),
                    value,
                    hist: &m.h_temp,
                    max: m.temp_max(),
                    series: 5,
                }
            }
        };
        draw_entry(c, f, fr, r, &e, p == page, hover == Some(i), phase);
    }

    // Detail panel.
    let d = detail_rect(area);
    if fr.full {
        ui::panel(c, d);
    }
    let inner = Rect::new(d.x + 20, d.y + 16, d.w - 40, d.h - 32);
    let (title, subtitle) = match page {
        Page::Cpu => (tr(lang, "taskmgr.perf.cpu"), m.cpu_name()),
        Page::Memory => {
            let mut v = Text::<24>::new();
            let _ = write!(v, "{}", memory_text(info.total_ram).as_str());
            (tr(lang, "taskmgr.perf.memory"), s.keep(v.as_str()))
        }
        Page::Disk(k) => {
            let mut num = Text::<8>::new();
            let _ = write!(num, "{k}");
            let mut buf = [0u8; 64];
            let t = s.keep(tr_fmt(lang, "taskmgr.perf.disk", num.as_str(), &mut buf));
            (t, s.keep(m.disks[k].model()))
        }
        Page::Network => (tr(lang, "taskmgr.perf.network"), tr(lang, "taskmgr.value.ethernet")),
        Page::Gpu => (
            tr(lang, "taskmgr.perf.gpu"),
            tr(
                lang,
                if m.gpu.gpu { "taskmgr.value.virtio_gpu" } else { "taskmgr.value.framebuffer" },
            ),
        ),
        Page::Sensors => (tr(lang, "taskmgr.perf.sensors"), m.cpu_name()),
    };
    if fr.full {
        draw_title(c, f, inner, title, subtitle);
    }
    let body = Rect::new(inner.x, inner.y + 48, inner.w, inner.h - 48);
    let facts_h = 3 * 50;
    let charts = Rect::new(body.x, body.y, body.w, body.h - facts_h - 14);
    let facts_r = Rect::new(body.x, charts.bottom() + 14, body.w, facts_h);
    let mut facts = Facts::<9>::new();
    let pct = "100 %";
    match page {
        Page::Cpu => {
            let cores = m.perf.cpus.max(1);
            if cores == 1 {
                let caption = tr(lang, "taskmgr.chart.utilization");
                chart_card(c, f, fr, charts, caption, pct, &[(&m.h_cpu, 0, "")], 1000, phase);
            } else {
                // One small chart per core.
                let cols = if cores <= 4 { 2 } else { 4 };
                let rows = cores.div_ceil(cols) as i32;
                let (cw, ch) = ((charts.w + 10) / cols as i32 - 10, (charts.h + 10) / rows - 10);
                for k in 0..cores {
                    let r = Rect::new(
                        charts.x + (k % cols) as i32 * (cw + 10),
                        charts.y + (k / cols) as i32 * (ch + 10),
                        cw,
                        ch,
                    );
                    let mut num = Text::<8>::new();
                    let _ = write!(num, "{k}");
                    let mut buf = [0u8; 32];
                    let cap = tr_fmt(lang, "taskmgr.chart.core", num.as_str(), &mut buf);
                    chart_card(c, f, fr, r, cap, "", &[(&m.h_cores[k], 0, "")], 1000, phase);
                }
            }
            facts.add(tr(lang, "taskmgr.stat.utilization"), s.keep(percent_text(m.cpu).as_str()));
            let speed = if m.mhz > 0 {
                s.keep(mhz_text(m.mhz).as_str())
            } else {
                tr(lang, "taskmgr.value.na")
            };
            facts.add(tr(lang, "taskmgr.stat.speed"), speed);
            let base = if m.perf.base_mhz > 0 { m.perf.base_mhz } else { info.tsc_hz / 1_000_000 };
            facts.add(tr(lang, "taskmgr.stat.base_speed"), s.keep(mhz_text(base).as_str()));
            let mut cores_t = Text::<16>::new();
            let _ = write!(cores_t, "{} / {}", info.cpus_online, info.cpus_detected);
            facts.add(tr(lang, "taskmgr.stat.cores"), s.keep(cores_t.as_str()));
            let mut pt = Text::<24>::new();
            let _ = write!(pt, "{} · {}", info.processes, info.threads);
            facts.add(tr(lang, "taskmgr.stat.processes"), s.keep(pt.as_str()));
            facts.add(
                tr(lang, "taskmgr.stat.uptime"),
                s.keep(uptime_text(m.perf.uptime_us).as_str()),
            );
            facts.add(tr(lang, "taskmgr.stat.switches"), s.keep(count_text(m.switches_s).as_str()));
            facts.add(
                tr(lang, "taskmgr.stat.interrupts"),
                s.keep(count_text(m.interrupts_s).as_str()),
            );
            facts.add(tr(lang, "taskmgr.stat.syscalls"), s.keep(count_text(m.syscalls_s).as_str()));
        }
        Page::Memory => {
            let caption = tr(lang, "taskmgr.chart.memory");
            let total = s.keep(memory_text(info.total_ram).as_str());
            chart_card(c, f, fr, charts, caption, total, &[(&m.h_mem, 4, "")], 1000, phase);
            facts.add(tr(lang, "taskmgr.stat.in_use"), s.keep(memory_text(used).as_str()));
            facts.add(
                tr(lang, "taskmgr.stat.available"),
                s.keep(memory_text(info.free_ram).as_str()),
            );
            facts.add(tr(lang, "taskmgr.stat.total"), total);
            facts.add(
                tr(lang, "taskmgr.stat.kernel"),
                s.keep(memory_text(info.kernel_heap).as_str()),
            );
            let share = (used * 1000 / info.total_ram.max(1)) as u32;
            facts.add(tr(lang, "taskmgr.stat.utilization"), s.keep(percent_text(share).as_str()));
            let mut pt = Text::<24>::new();
            let _ = write!(pt, "{} · {}", info.processes, info.threads);
            facts.add(tr(lang, "taskmgr.stat.processes"), s.keep(pt.as_str()));
        }
        Page::Disk(k) => {
            let disk = &m.disks[k];
            let top = Rect::new(charts.x, charts.y, charts.w, charts.h * 55 / 100);
            let bottom = Rect::new(charts.x, top.bottom() + 12, charts.w, charts.h - top.h - 12);
            let caption = tr(lang, "taskmgr.chart.active");
            chart_card(c, f, fr, top, caption, pct, &[(&m.h_disk[k], 2, "")], 1000, phase);
            let max = rate_max(&m.h_read[k], &m.h_write[k]);
            let scale = s.keep(rate_text(max as u64).as_str());
            let lines = [
                (&m.h_read[k], 2, tr(lang, "taskmgr.legend.read")),
                (&m.h_write[k], 3, tr(lang, "taskmgr.legend.write")),
            ];
            let caption = tr(lang, "taskmgr.chart.transfer");
            chart_card(c, f, fr, bottom, caption, scale, &lines, max, phase);
            facts.add(
                tr(lang, "taskmgr.stat.active"),
                s.keep(percent_text(m.disk_active[k]).as_str()),
            );
            facts.add(tr(lang, "taskmgr.stat.read"), s.keep(rate_text(m.disk_read[k]).as_str()));
            facts.add(tr(lang, "taskmgr.stat.write"), s.keep(rate_text(m.disk_write[k]).as_str()));
            facts.add(tr(lang, "taskmgr.stat.type"), tr(lang, media_key(disk.media)));
            facts.add(tr(lang, "taskmgr.stat.capacity"), s.keep(size_text(disk.bytes).as_str()));
            let free = match disk.space {
                Some((total, free)) if total > 0 => {
                    let mut t = Text::<40>::new();
                    let _ =
                        write!(t, "{} / {}", size_text(free).as_str(), size_text(total).as_str());
                    s.keep(t.as_str())
                }
                _ => "–",
            };
            facts.add(tr(lang, "taskmgr.stat.free_space"), free);
            if !disk.counting {
                facts.add(tr(lang, "taskmgr.stat.counters"), tr(lang, "taskmgr.value.na"));
            }
        }
        Page::Network => {
            let max = rate_max(&m.h_rx, &m.h_tx);
            let scale = s.keep(rate_text(max as u64).as_str());
            let lines = [
                (&m.h_rx, 1, tr(lang, "taskmgr.legend.receive")),
                (&m.h_tx, 5, tr(lang, "taskmgr.legend.send")),
            ];
            let caption = tr(lang, "taskmgr.chart.throughput");
            chart_card(c, f, fr, charts, caption, scale, &lines, max, phase);
            if m.net_is_there() {
                facts.add(tr(lang, "taskmgr.stat.receive"), s.keep(rate_text(m.net_rx).as_str()));
                facts.add(tr(lang, "taskmgr.stat.send"), s.keep(rate_text(m.net_tx).as_str()));
                let state = if m.traffic.online {
                    "taskmgr.value.connected"
                } else {
                    "taskmgr.value.offline"
                };
                facts.add(tr(lang, "taskmgr.stat.status"), tr(lang, state));
                facts.add(
                    tr(lang, "taskmgr.stat.received"),
                    s.keep(size_text(m.traffic.rx_bytes).as_str()),
                );
                facts.add(
                    tr(lang, "taskmgr.stat.sent"),
                    s.keep(size_text(m.traffic.tx_bytes).as_str()),
                );
                let mut frames = Text::<48>::new();
                let _ = write!(
                    frames,
                    "{} · {}",
                    count_text(m.traffic.rx_frames).as_str(),
                    count_text(m.traffic.tx_frames).as_str()
                );
                facts.add(tr(lang, "taskmgr.stat.frames"), s.keep(frames.as_str()));
                if let Some(a) = m.ipv4 {
                    let mut t = Text::<20>::new();
                    let _ = write!(t, "{a}");
                    facts.add(tr(lang, "taskmgr.stat.address"), s.keep(t.as_str()));
                }
                let mut mac = Text::<20>::new();
                let b = m.mac;
                let _ = write!(
                    mac,
                    "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                    b[0], b[1], b[2], b[3], b[4], b[5]
                );
                facts.add(tr(lang, "taskmgr.stat.mac"), s.keep(mac.as_str()));
            } else {
                facts.add(tr(lang, "taskmgr.stat.status"), tr(lang, "taskmgr.value.offline"));
            }
        }
        Page::Gpu => {
            let caption = tr(lang, "taskmgr.chart.composition");
            chart_card(c, f, fr, charts, caption, pct, &[(&m.h_gpu, 3, "")], 1000, phase);
            facts.add(tr(lang, "taskmgr.stat.load"), s.keep(percent_text(m.gpu_load).as_str()));
            facts.add(tr(lang, "taskmgr.stat.fps"), s.keep(count_text(m.fps).as_str()));
            let mut px = Text::<24>::new();
            let _ = write!(px, "{}.{} M", m.pixels_s / 1_000_000, m.pixels_s / 100_000 % 10);
            facts.add(tr(lang, "taskmgr.stat.pixels"), s.keep(px.as_str()));
            let adapter =
                if m.gpu.gpu { "taskmgr.value.virtio_gpu" } else { "taskmgr.value.framebuffer" };
            facts.add(tr(lang, "taskmgr.stat.adapter"), tr(lang, adapter));
            facts.add(tr(lang, "taskmgr.stat.screens"), s.keep(count_text(m.gpu.screens).as_str()));
            let mut res = Text::<24>::new();
            let _ = write!(res, "{} × {}", m.resolution.0, m.resolution.1);
            facts.add(tr(lang, "taskmgr.stat.resolution"), s.keep(res.as_str()));
        }
        Page::Sensors => {
            let caption = tr(lang, "taskmgr.chart.temperature");
            let mut top = Text::<16>::new();
            let _ = write!(top, "{} °C", m.temp_max() / 10);
            let scale = s.keep(top.as_str());
            chart_card(
                c,
                f,
                fr,
                charts,
                caption,
                scale,
                &[(&m.h_temp, 5, "")],
                m.temp_max(),
                phase,
            );
            let p = &m.perf;
            let na = tr(lang, "taskmgr.value.na");
            let t = |mc: u64| if mc > 0 { s.keep(temp_text(mc).as_str()) } else { na };
            facts.add(tr(lang, "taskmgr.stat.package_temp"), t(p.package_mc));
            facts.add(tr(lang, "taskmgr.stat.core_temp"), t(p.core_mc));
            facts.add(tr(lang, "taskmgr.stat.critical"), t(p.critical_mc));
            let throttling = if p.throttling() { "taskmgr.value.yes" } else { "taskmgr.value.no" };
            let throttling = if p.core_mc > 0 { tr(lang, throttling) } else { na };
            facts.add(tr(lang, "taskmgr.stat.throttling"), throttling);
            facts.add(tr(lang, "taskmgr.stat.fans"), tr(lang, "taskmgr.value.next"));
            facts.add(tr(lang, "taskmgr.stat.board"), tr(lang, "taskmgr.value.next"));
        }
    }
    if !fr.full {
        return;
    }
    draw_facts(c, f, facts_r, &facts);
    // A note under some pages: what is not measured yet, and why.
    let note = match page {
        Page::Sensors if m.perf.virtual_machine() => Some("taskmgr.note.vm"),
        Page::Sensors => Some("taskmgr.note.sensors"),
        Page::Gpu => Some("taskmgr.note.gpu"),
        _ => None,
    };
    if let Some(key) = note {
        let y = facts_r.y + facts_r.h - 4;
        let old = c.set_clip(Rect::new(facts_r.x, y - 16, facts_r.w, 22).intersect(&c.clip()));
        f.regular14.draw(c, facts_r.x, y, tr(lang, key), color::muted());
        c.set_clip(old);
    }
}

impl Monitor {
    fn net_is_there(&self) -> bool {
        self.last_net.is_some()
    }

    fn cpu_name(&self) -> &str {
        match self.info.cpu_name() {
            "" => self.info.vendor(),
            n => n,
        }
    }

    /// The processor temperature in thousandths of a degree, or 0.
    fn temperature(&self) -> u64 {
        if self.perf.package_mc > 0 { self.perf.package_mc } else { self.perf.core_mc }
    }

    /// The top of the temperature chart, in tenths of a degree.
    fn temp_max(&self) -> u32 {
        let crit = self.perf.critical_mc / 100;
        if crit > 0 { crit as u32 } else { 1000 }
    }
}
