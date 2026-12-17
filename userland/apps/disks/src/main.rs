//! Disk Manager (ADR-0031): the disks, their health and use, the volumes
//! and RAID mirrors, and their maintenance, in the spirit of the storage
//! manager of NAS systems.
//!
//! Three pages, chosen in the sidebar:
//! - **Overview**: capacity used over all volumes, the number of disks,
//!   the health of the system, and the list of disks at a glance;
//! - **Disks**: a card per disk (model, kind, size, temperature, hours,
//!   wear, health, used space, serial number), with Optimize (TRIM for
//!   SSDs, defragmentation for hard disks), Analyze and Eject (safe
//!   removal) for the selected one;
//! - **Volumes & RAID**: every volume with its use and state, and "Create
//!   RAID 1" over the free space of two disks.
//!
//! Ejecting and creating a RAID ask for confirmation in a dialog that
//! names the disks. `storaged` enforces every rule (the system disk is
//! never changed); the app only offers what makes sense.
//!
//! Capabilities: 0 = display server endpoint (SEND, client badge),
//! 1 = `storaged` (SEND). Start arguments: as for the welcome app
//! (language in argument 0).

#![no_std]
#![no_main]

use core::fmt::Write;

use foddi_gfx::fonts::Fonts;
use foddi_gfx::icon::{self, Icon};
use foddi_gfx::icons;
use foddi_gfx::ui::{self, ButtonKind, State, color, size};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Lang, Text, tr, tr_fmt};
use libfoddi::display::{Display, EventKind, FLAG_DECORATED, LAYER_NORMAL, PLACE_AUTO};
use libfoddi::fs::{Health, Identity, Media};
use libfoddi::println;
use libfoddi::storage::{self as stg, Disk, Storage, Verdict};

libfoddi::entry!(main);

const STORAGE: libfoddi::ipc::Handle = 1;

const W: i32 = 900;
const H: i32 = 600;
const SIDEBAR_W: i32 = 220;
const CONTENT_X: i32 = SIDEBAR_W + 24;
const CONTENT_W: i32 = W - CONTENT_X - 24;
const NAV_Y: i32 = 76;
const NAV_H: i32 = 38;
const FOOT_H: i32 = size::CONTROL_HEIGHT + 2 * 16;
const ACTIONS_Y: i32 = H - 16 - size::CONTROL_HEIGHT;

const MAX_DISKS: usize = 8;
const MAX_ITEMS: usize = 8;
const MAX_VOLUMES: usize = 16;
/// Disk cards on the Disks page, and their height.
const CARD_H: i32 = 104;
const CARDS_Y: i32 = 72;
const CARDS_SHOWN: usize = 4;
/// Volume rows on the Volumes page.
const VOL_Y: i32 = 72;
const VOL_H: i32 = 58;
const VOLS_SHOWN: usize = 7;
/// Defragmentation calls per volume, at most (16 files each).
const DEFRAG_ROUNDS: usize = 64;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Page {
    Overview,
    Disks,
    Volumes,
}

const NAV: [(&str, Icon, Page); 3] = [
    ("disks.nav.overview", icons::HOUSE, Page::Overview),
    ("disks.nav.disks", icons::HARD_DRIVE, Page::Disks),
    ("disks.nav.volumes", icons::LAYERS, Page::Volumes),
];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Action {
    Optimize,
    Analyze,
    Eject,
    UseAgain,
    CreateRaid,
}

#[derive(Clone, Copy)]
struct DiskRow {
    disk: Disk,
    id: Identity,
    health: Option<Health>,
    verdict: Verdict,
    /// (total, free, volumes) over the disk's volumes.
    usage: (u64, u64, u64),
    /// Its volumes (0: the system's /disk).
    volumes: [u32; 4],
    volume_count: usize,
    /// The largest free area in sectors.
    free_area: u64,
    /// Fragmentation in percent, once analysed.
    frag: Option<u64>,
}

#[derive(Clone, Copy)]
struct VolRow {
    number: u32,
    label: [u8; 24],
    label_len: usize,
    total: u64,
    free: u64,
    mirror: bool,
    degraded: bool,
    syncing: bool,
    /// The disks it lies on, a bit each.
    disks: u64,
}

struct App {
    lang: Lang,
    storage: Storage,
    page: Page,
    disks: [Option<DiskRow>; MAX_DISKS],
    count: usize,
    volumes: [Option<VolRow>; MAX_VOLUMES],
    vol_count: usize,
    selected: usize,
    hover: Option<Target>,
    pressed: Option<Target>,
    /// An action waiting for its confirmation.
    confirm: Option<Action>,
    /// The last result: text and whether it is an error.
    note: Option<(Text<160>, bool)>,
    /// The two disks a new RAID 1 would use.
    raid_pair: Option<(usize, usize)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Target {
    Nav(usize),
    Card(usize),
    Button(usize),
    DialogOk,
    DialogCancel,
}

fn kind_key(media: Media) -> &'static str {
    match media {
        Media::Hdd => "disks.kind.hdd",
        Media::Ssd => "disks.kind.ssd",
        Media::Nvme => "disks.kind.nvme",
        Media::Virtual => "disks.kind.virtual",
        Media::Usb => "disks.kind.usb",
        Media::Mirror => "disks.kind.mirror",
        Media::Unknown => "disks.kind.unknown",
    }
}

/// Bytes as "512 MB", "1.5 GB" or "2.0 TB".
fn bytes_text(bytes: u64) -> Text<16> {
    let mut t = Text::new();
    let (gb10, tb10) = (bytes * 10 / (1 << 30), bytes * 10 / (1 << 40));
    let _ = if tb10 >= 10 {
        write!(t, "{}.{} TB", tb10 / 10, tb10 % 10)
    } else if gb10 >= 10 {
        write!(t, "{}.{} GB", gb10 / 10, gb10 % 10)
    } else {
        write!(t, "{} MB", bytes >> 20)
    };
    t
}

impl App {
    /// Reads the disks, their health and use, and the volumes again.
    fn reload(&mut self) {
        let old_frag: [Option<u64>; MAX_DISKS] =
            core::array::from_fn(|i| self.disks[i].and_then(|d| d.frag));
        self.disks = [None; MAX_DISKS];
        self.volumes = [None; MAX_VOLUMES];
        self.vol_count = 0;
        let count = self.storage.disks().unwrap_or(0).min(MAX_DISKS);
        for (i, &frag) in old_frag.iter().enumerate().take(count) {
            let Ok(disk) = self.storage.disk(i) else { continue };
            let id = self.storage.identify(i).unwrap_or_default();
            let health = self.storage.health(i).ok().filter(|h| h.monitored);
            let verdict = health.as_ref().map_or(Verdict::Good, stg::verdict);
            let usage = self.storage.usage(i).unwrap_or((0, 0, 0));
            let mut row = DiskRow {
                disk,
                id,
                health,
                verdict,
                usage,
                volumes: [0; 4],
                volume_count: 0,
                free_area: 0,
                frag,
            };
            for k in 0..MAX_ITEMS {
                let Ok(Some(item)) = self.storage.item(i, k) else { break };
                if item.kind == stg::KIND_FREE {
                    row.free_area = row.free_area.max(item.sectors);
                    continue;
                }
                let number = if item.flags & stg::ITEM_SYSTEM_VOLUME != 0 {
                    Some(0)
                } else {
                    (item.volume != 0).then_some(item.volume)
                };
                let Some(number) = number else { continue };
                if row.volume_count < row.volumes.len() {
                    row.volumes[row.volume_count] = number;
                    row.volume_count += 1;
                }
                self.add_volume(i, number, &item);
            }
            self.disks[i] = Some(row);
        }
        self.count = count;
        if self.selected >= count {
            self.selected = 0;
        }
        self.raid_pair = self.find_raid_pair();
    }

    fn add_volume(&mut self, disk: usize, number: u32, item: &stg::Item) {
        let mirror = item.kind == stg::KIND_MIRROR;
        if let Some(v) =
            self.volumes[..self.vol_count].iter_mut().flatten().find(|v| v.number == number)
        {
            v.disks |= 1 << disk;
            v.degraded |= item.flags & stg::ITEM_DEGRADED != 0;
            v.syncing |= item.flags & stg::ITEM_SYNCING != 0;
            return;
        }
        if self.vol_count == MAX_VOLUMES {
            return;
        }
        let (total, free) = self.storage.volume_space(number).unwrap_or((0, 0));
        let name = item.name().as_bytes();
        let mut label = [0u8; 24];
        let label_len = name.len().min(24);
        label[..label_len].copy_from_slice(&name[..label_len]);
        self.volumes[self.vol_count] = Some(VolRow {
            number,
            label,
            label_len,
            total,
            free,
            mirror,
            degraded: item.flags & stg::ITEM_DEGRADED != 0,
            syncing: item.flags & stg::ITEM_SYNCING != 0,
            disks: 1 << disk,
        });
        self.vol_count += 1;
    }

    /// Two disks that can hold a new mirror: not the system disk, not MBR,
    /// not removable, not ejected, with at least 4 MiB free.
    fn find_raid_pair(&self) -> Option<(usize, usize)> {
        let ok = |d: &DiskRow| {
            let bad = stg::DISK_SYSTEM | stg::DISK_MBR | stg::DISK_REMOVABLE | stg::DISK_EJECTED;
            d.disk.flags & bad == 0 && d.free_area >= 8192
        };
        let mut found = self.disks[..self.count]
            .iter()
            .enumerate()
            .filter(|(_, d)| d.as_ref().is_some_and(ok))
            .map(|(i, _)| i);
        Some((found.next()?, found.next()?))
    }

    fn row(&self) -> Option<DiskRow> {
        self.disks.get(self.selected).copied().flatten()
    }

    /// The buttons for the current page and selection.
    fn actions(&self, out: &mut [Action; 3]) -> usize {
        match self.page {
            Page::Overview => 0,
            Page::Volumes => {
                out[0] = Action::CreateRaid;
                1
            }
            Page::Disks => {
                let Some(d) = self.row() else { return 0 };
                let mut n = 0;
                if d.volume_count > 0 && d.disk.flags & stg::DISK_REMOVABLE == 0 {
                    out[n] = Action::Optimize;
                    out[n + 1] = Action::Analyze;
                    n += 2;
                }
                if d.disk.flags & stg::DISK_SYSTEM == 0 {
                    out[n] = if d.disk.flags & stg::DISK_EJECTED != 0 {
                        Action::UseAgain
                    } else {
                        Action::Eject
                    };
                    n += 1;
                }
                n
            }
        }
    }

    fn enabled(&self, a: Action) -> bool {
        match a {
            Action::CreateRaid => self.raid_pair.is_some(),
            _ => true,
        }
    }

    fn set_note(&mut self, key: &'static str, arg: &str, error: bool) {
        let mut buf = [0u8; 160];
        let text = tr_fmt(self.lang, key, arg, &mut buf);
        let mut t = Text::new();
        let _ = t.write_str(text);
        self.note = Some((t, error));
    }

    /// Runs `a`; destructive actions go through the dialog first.
    fn run(&mut self, a: Action) {
        if matches!(a, Action::Eject | Action::CreateRaid) && self.confirm.is_none() {
            self.confirm = Some(a);
            println!("disks: confirm {a:?}");
            return;
        }
        self.confirm = None;
        let disk = self.selected;
        let mut n = Text::<8>::new();
        let _ = write!(n, "{}", disk + 1);
        match a {
            Action::Optimize => self.optimize(disk),
            Action::Analyze => self.analyze(disk),
            Action::Eject => match self.storage.eject(disk, true) {
                Ok(()) => {
                    println!("disks: disk {} ejected", disk + 1);
                    self.set_note("disks.note.ejected", n.as_str(), false);
                }
                Err(e) => {
                    println!("disks: cannot eject disk {}: error {e}", disk + 1);
                    self.set_note("disks.note.eject_failed", n.as_str(), true);
                }
            },
            Action::UseAgain => {
                let _ = self.storage.eject(disk, false);
                println!("disks: disk {} in use again", disk + 1);
                self.note = None;
            }
            Action::CreateRaid => {
                let Some((a, b)) = self.raid_pair else { return };
                // An empty disk needs a partition table first.
                for d in [a, b] {
                    if self.disks[d].is_some_and(|r| r.disk.flags & stg::DISK_GPT == 0) {
                        let _ = self.storage.new_table(d);
                    }
                }
                match self.storage.mirror(a, b, "RAID1") {
                    Ok(v) => {
                        println!(
                            "disks: RAID 1 created on disks {} and {} as /vol{v}",
                            a + 1,
                            b + 1
                        );
                        self.set_note("disks.note.raid_created", "", false);
                    }
                    Err(e) => {
                        println!("disks: cannot create RAID 1: error {e}");
                        self.set_note("disks.note.raid_failed", "", true);
                    }
                }
            }
        }
        self.reload();
    }

    /// TRIM for flash and for virtual disks that can; defragmentation for
    /// the others.
    fn optimize(&mut self, disk: usize) {
        let Some(d) = self.row() else { return };
        let trim = d.id.media.is_flash() || (d.id.media != Media::Hdd && d.id.trim());
        let mut total = 0u64;
        let mut failed = false;
        for &v in &d.volumes[..d.volume_count] {
            if trim {
                match self.storage.trim(v) {
                    Ok(n) => total += n / 2048,
                    Err(_) => failed = true,
                }
            } else {
                for _ in 0..DEFRAG_ROUNDS {
                    match self.storage.defrag(v, 16) {
                        Ok(step) => {
                            total += step.moved;
                            if step.moved == 0 || step.left == 0 {
                                break;
                            }
                        }
                        Err(_) => {
                            failed = true;
                            break;
                        }
                    }
                }
            }
        }
        let mut n = Text::<16>::new();
        let _ = write!(n, "{total}");
        if failed && total == 0 {
            println!("disks: optimizing disk {} failed", disk + 1);
            self.set_note("disks.note.optimize_failed", "", true);
        } else if trim {
            println!("disks: trimmed disk {}: {total} MiB", disk + 1);
            self.set_note("disks.note.trimmed", n.as_str(), false);
        } else {
            println!("disks: defragmented disk {}: {total} files moved", disk + 1);
            self.set_note("disks.note.defragmented", n.as_str(), false);
            self.analyze(disk);
        }
    }

    fn analyze(&mut self, disk: usize) {
        let Some(d) = self.row() else { return };
        let (mut frag, mut clusters) = (0u64, 0u64);
        for &v in &d.volumes[..d.volume_count] {
            if let Ok(f) = self.storage.analyze(v) {
                frag += f.fragmented_clusters;
                clusters += f.clusters;
            }
        }
        let percent = (frag * 100).checked_div(clusters).unwrap_or(0);
        if let Some(r) = self.disks[disk].as_mut() {
            r.frag = Some(percent);
        }
        println!("disks: disk {} is {percent}% fragmented", disk + 1);
        if self.note.is_none() || self.note.as_ref().is_some_and(|(_, e)| *e) {
            let mut n = Text::<8>::new();
            let _ = write!(n, "{percent}");
            self.set_note("disks.note.analyzed", n.as_str(), false);
        }
    }
}

// ---- layout -----------------------------------------------------------------

fn nav_rect(i: usize) -> Rect {
    Rect::new(12, NAV_Y + i as i32 * NAV_H, SIDEBAR_W - 24, NAV_H - 4)
}

fn card_rect(i: usize) -> Rect {
    Rect::new(CONTENT_X, CARDS_Y + i as i32 * (CARD_H + 10), CONTENT_W, CARD_H)
}

fn action_label(lang: Lang, a: Action) -> &'static str {
    tr(
        lang,
        match a {
            Action::Optimize => "disks.optimize",
            Action::Analyze => "disks.analyze",
            Action::Eject => "disks.eject",
            Action::UseAgain => "disks.use_again",
            Action::CreateRaid => "disks.create_raid",
        },
    )
}

/// The action buttons, right-aligned in the footer.
fn button_rects(f: &Fonts, app: &App, out: &mut [Rect; 3]) -> usize {
    let mut acts = [Action::Analyze; 3];
    let n = app.actions(&mut acts);
    let mut x = W - 24;
    for i in (0..n).rev() {
        let w = ui::button_width(&f.medium14, action_label(app.lang, acts[i]));
        x -= w;
        out[i] = Rect::new(x, ACTIONS_Y, w, size::CONTROL_HEIGHT);
        x -= 10;
    }
    n
}

const DIALOG: Rect = Rect::new((W - 460) / 2, (H - 200) / 2, 460, 200);

fn dialog_buttons(f: &Fonts, lang: Lang) -> (Rect, Rect) {
    let ok_w = ui::button_width(&f.medium14, tr(lang, "disks.confirm"));
    let cancel_w = ui::button_width(&f.medium14, tr(lang, "disks.cancel"));
    let y = DIALOG.bottom() - 20 - size::CONTROL_HEIGHT;
    let ok = Rect::new(DIALOG.right() - 20 - ok_w, y, ok_w, size::CONTROL_HEIGHT);
    let cancel = Rect::new(ok.x - 10 - cancel_w, y, cancel_w, size::CONTROL_HEIGHT);
    (ok, cancel)
}

fn target_at(f: &Fonts, app: &App, x: i32, y: i32) -> Option<Target> {
    if app.confirm.is_some() {
        let (ok, cancel) = dialog_buttons(f, app.lang);
        return if ok.contains(x, y) {
            Some(Target::DialogOk)
        } else if cancel.contains(x, y) {
            Some(Target::DialogCancel)
        } else {
            None
        };
    }
    if let Some(i) = (0..NAV.len()).find(|&i| nav_rect(i).contains(x, y)) {
        return Some(Target::Nav(i));
    }
    let mut rects = [Rect::new(0, 0, 0, 0); 3];
    let n = button_rects(f, app, &mut rects);
    if let Some(i) = (0..n).find(|&i| rects[i].contains(x, y)) {
        return Some(Target::Button(i));
    }
    if app.page == Page::Disks {
        return (0..app.count.min(CARDS_SHOWN))
            .find(|&i| card_rect(i).contains(x, y))
            .map(Target::Card);
    }
    None
}

// ---- drawing ----------------------------------------------------------------

fn verdict_look(v: Verdict) -> (&'static str, Color) {
    match v {
        Verdict::Good => ("disks.health.good", color::success()),
        Verdict::Attention => ("disks.health.attention", color::warning()),
        Verdict::Failing => ("disks.health.failing", color::danger()),
    }
}

/// A small pill with a coloured dot and a label.
fn chip(c: &mut Canvas, f: &Fonts, right: i32, y: i32, label: &str, col: Color) {
    let w = f.medium14.width(label) + 34;
    let r = Rect::new(right - w, y, w, 26);
    c.fill_round_rect(r, 13, color::nav_fill());
    c.fill_circle(r.x + 14, r.y + 13, 4, col);
    f.medium14.draw_centered_v(c, r.x + 24, r.y, r.h, label, color::foreground());
}

/// A bar filled to `used` of `total`.
fn bar(c: &mut Canvas, r: Rect, used: u64, total: u64) {
    c.fill_round_rect(r, r.h / 2, color::nav_fill());
    if total > 0 && used > 0 {
        let w = ((r.w as u64 * used.min(total)) / total) as i32;
        let col = if used * 100 / total >= 90 { color::danger() } else { color::primary() };
        c.fill_round_rect(Rect::new(r.x, r.y, w.max(r.h), r.h), r.h / 2, col);
    }
}

fn disk_title(lang: Lang, i: usize, d: &DiskRow, out: &mut Text<64>) {
    let mut n = Text::<8>::new();
    let _ = write!(n, "{}", i + 1);
    let mut buf = [0u8; 32];
    let name = tr_fmt(lang, "disks.disk_n", n.as_str(), &mut buf);
    let model = d.disk.model();
    let _ = if model.is_empty() { write!(out, "{name}") } else { write!(out, "{name} · {model}") };
}

fn draw_overview(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    let (mut total, mut free) = (0u64, 0u64);
    for v in app.volumes.iter().flatten() {
        total += v.total;
        free += v.free;
    }
    let used = total - free.min(total);
    let w = (CONTENT_W - 2 * 12) / 3;
    let top = 72;
    let card = |i: i32| Rect::new(CONTENT_X + i * (w + 12), top, w, 132);
    // Capacity.
    let r = card(0);
    ui::panel(c, r);
    f.medium14.draw(c, r.x + 16, r.y + 28, tr(lang, "disks.capacity"), color::muted());
    let mut t = Text::<40>::new();
    let _ = write!(t, "{} / {}", bytes_text(used).as_str(), bytes_text(total).as_str());
    f.medium20.draw(c, r.x + 16, r.y + 64, t.as_str(), color::foreground());
    bar(c, Rect::new(r.x + 16, r.y + 84, r.w - 32, 8), used, total);
    let mut buf = [0u8; 64];
    let free_text = tr_fmt(lang, "disks.free", bytes_text(free).as_str(), &mut buf);
    f.regular14.draw(c, r.x + 16, r.y + 116, free_text, color::muted());
    // Disks.
    let r = card(1);
    ui::panel(c, r);
    f.medium14.draw(c, r.x + 16, r.y + 28, tr(lang, "disks.nav.disks"), color::muted());
    let mut t = Text::<16>::new();
    let _ = write!(t, "{}", app.count);
    f.medium28.draw(c, r.x + 16, r.y + 72, t.as_str(), color::foreground());
    let mut t = Text::<16>::new();
    let _ = write!(t, "{}", app.vol_count);
    let mut buf = [0u8; 64];
    let vols = tr_fmt(lang, "disks.volumes_n", t.as_str(), &mut buf);
    f.regular14.draw(c, r.x + 16, r.y + 116, vols, color::muted());
    // Health.
    let r = card(2);
    ui::panel(c, r);
    f.medium14.draw(c, r.x + 16, r.y + 28, tr(lang, "disks.system_health"), color::muted());
    let worst =
        app.disks.iter().flatten().map(|d| d.verdict).fold(Verdict::Good, |a, v| match (a, v) {
            (Verdict::Failing, _) | (_, Verdict::Failing) => Verdict::Failing,
            (Verdict::Attention, _) | (_, Verdict::Attention) => Verdict::Attention,
            _ => Verdict::Good,
        });
    let (key, col) = verdict_look(worst);
    let glyph = if worst == Verdict::Good { icons::CIRCLE_CHECK } else { icons::CIRCLE_ALERT };
    icon::draw(c, glyph, r.x + 16, r.y + 46, 28, col);
    f.medium20.draw(c, r.x + 54, r.y + 68, tr(lang, key), color::foreground());
    let degraded = app.volumes.iter().flatten().any(|v| v.degraded);
    let detail = match worst {
        _ if degraded => "disks.raid_degraded",
        Verdict::Failing => "disks.some_failing",
        Verdict::Attention => "disks.some_attention",
        _ => "disks.all_volumes_ok",
    };
    f.regular14.draw(c, r.x + 16, r.y + 116, tr(lang, detail), color::muted());

    // The disks at a glance.
    let list = Rect::new(CONTENT_X, top + 132 + 16, CONTENT_W, H - FOOT_H - top - 132 - 16);
    ui::panel(c, list);
    f.medium14.draw(c, list.x + 16, list.y + 28, tr(lang, "disks.nav.disks"), color::muted());
    for (i, d) in app.disks[..app.count].iter().enumerate() {
        let Some(d) = d else { continue };
        let y = list.y + 44 + i as i32 * 40;
        if y + 40 > list.bottom() {
            break;
        }
        icon::draw(c, icons::HARD_DRIVE, list.x + 16, y + 10, 20, color::nav_active_text());
        let mut title = Text::<64>::new();
        disk_title(lang, i, d, &mut title);
        let old = c.set_clip(Rect::new(list.x, y, list.w - 330, 40).intersect(&c.clip()));
        f.medium14.draw_centered_v(c, list.x + 48, y, 40, title.as_str(), color::foreground());
        c.set_clip(old);
        let mut info = Text::<48>::new();
        let _ = write!(info, "{}", tr(lang, kind_key(d.id.media)));
        if let Some(t) = d.health.and_then(|h| h.temperature) {
            let _ = write!(info, " · {t} °C");
        }
        f.regular14.draw_centered_v(c, list.right() - 320, y, 40, info.as_str(), color::muted());
        let (key, col) = verdict_look(d.verdict);
        let key = if d.health.is_none() { "disks.health.unknown" } else { key };
        let col = if d.health.is_none() { color::muted() } else { col };
        chip(c, f, list.right() - 16, y + 7, tr(lang, key), col);
    }
}

fn draw_disks(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    if app.count == 0 {
        f.regular14.draw(c, CONTENT_X, 100, tr(lang, "disks.none"), color::muted());
        return;
    }
    for (i, d) in app.disks[..app.count.min(CARDS_SHOWN)].iter().enumerate() {
        let Some(d) = d else { continue };
        let r = card_rect(i);
        ui::panel(c, r);
        if i == app.selected {
            c.stroke_round_rect(r, size::PANEL_RADIUS, 2, color::primary());
        } else if app.hover == Some(Target::Card(i)) {
            c.stroke_round_rect(r, size::PANEL_RADIUS, 1, color::control_border());
        }
        icon::draw(c, icons::HARD_DRIVE, r.x + 16, r.y + 16, 24, color::nav_active_text());
        let mut title = Text::<64>::new();
        disk_title(lang, i, d, &mut title);
        let old = c.set_clip(Rect::new(r.x, r.y, r.w - 170, r.h).intersect(&c.clip()));
        f.semibold16.draw(c, r.x + 52, r.y + 34, title.as_str(), color::foreground());
        c.set_clip(old);
        // Kind, size, serial.
        let mut line = Text::<96>::new();
        let size = d.disk.sectors * 512;
        let _ = write!(line, "{} · {}", tr(lang, kind_key(d.id.media)), bytes_text(size).as_str());
        if d.id.rpm > 0 {
            let _ = write!(line, " · {} rpm", d.id.rpm);
        }
        if !d.id.serial().is_empty() {
            let _ = write!(line, " · S/N {}", d.id.serial());
        }
        if d.disk.flags & stg::DISK_SYSTEM != 0 {
            let _ = write!(line, " · {}", tr(lang, "disks.system_disk"));
        }
        f.regular14.draw(c, r.x + 52, r.y + 56, line.as_str(), color::muted());
        // Health facts.
        let mut facts = Text::<128>::new();
        match d.health {
            Some(h) => {
                if let Some(t) = h.temperature {
                    let _ = write!(facts, "{t} °C   ");
                }
                if let Some(hours) = h.power_on_hours {
                    let mut buf = [0u8; 32];
                    let mut n = Text::<12>::new();
                    let _ = write!(n, "{hours}");
                    let _ =
                        write!(facts, "{}   ", tr_fmt(lang, "disks.hours", n.as_str(), &mut buf));
                }
                if let Some(w) = h.wear {
                    let mut buf = [0u8; 32];
                    let mut n = Text::<8>::new();
                    let _ = write!(n, "{w}");
                    let _ =
                        write!(facts, "{}   ", tr_fmt(lang, "disks.wear", n.as_str(), &mut buf));
                }
                if let Some(moved) = h.reallocated.filter(|&m| m > 0) {
                    let _ = write!(facts, "{moved} {}", tr(lang, "disks.reallocated"));
                }
            }
            None => {
                let _ = write!(facts, "{}", tr(lang, "disks.not_monitored"));
            }
        }
        if let Some(p) = d.frag {
            let mut buf = [0u8; 48];
            let mut n = Text::<8>::new();
            let _ = write!(n, "{p}");
            let _ = write!(facts, "   {}", tr_fmt(lang, "disks.fragmented", n.as_str(), &mut buf));
        }
        f.regular14.draw(c, r.x + 52, r.y + 78, facts.as_str(), color::foreground());
        // Use.
        let (total, free, _) = d.usage;
        let used = total - free.min(total);
        let ux = r.right() - 216;
        bar(c, Rect::new(ux, r.y + 72, 200, 6), used, total);
        let mut t = Text::<40>::new();
        if d.disk.flags & stg::DISK_EJECTED != 0 {
            let _ = write!(t, "{}", tr(lang, "disks.ejected"));
        } else if total > 0 {
            let _ = write!(t, "{} / {}", bytes_text(used).as_str(), bytes_text(total).as_str());
        } else {
            let _ = write!(t, "{}", tr(lang, "disks.no_volumes"));
        }
        f.regular14.draw(c, ux, r.y + 98 - 6, t.as_str(), color::muted());
        let (key, col) = verdict_look(d.verdict);
        let (key, col) =
            if d.health.is_none() { ("disks.health.unknown", color::muted()) } else { (key, col) };
        chip(c, f, r.right() - 16, r.y + 14, tr(lang, key), col);
    }
}

fn draw_volumes(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    if app.vol_count == 0 {
        f.regular14.draw(c, CONTENT_X, 100, tr(lang, "disks.no_volumes"), color::muted());
    }
    for (i, v) in app.volumes[..app.vol_count.min(VOLS_SHOWN)].iter().enumerate() {
        let Some(v) = v else { continue };
        let r = Rect::new(CONTENT_X, VOL_Y + i as i32 * (VOL_H + 8), CONTENT_W, VOL_H);
        ui::panel(c, r);
        let glyph = if v.mirror { icons::COPY } else { icons::LAYERS };
        icon::draw(c, glyph, r.x + 16, r.y + 18, 22, color::nav_active_text());
        let mut name = Text::<48>::new();
        let label = core::str::from_utf8(&v.label[..v.label_len]).unwrap_or("");
        let label = if label.is_empty() { tr(lang, "disks.volume") } else { label };
        let _ = if v.number == 0 {
            write!(name, "{label} (/disk)")
        } else {
            write!(name, "{label} (/vol{})", v.number)
        };
        f.medium14.draw(c, r.x + 52, r.y + 25, name.as_str(), color::foreground());
        let mut info = Text::<96>::new();
        let kind = if v.mirror { "disks.raid1" } else { "disks.basic" };
        let _ = write!(info, "{}", tr(lang, kind));
        let disks = (0..MAX_DISKS).filter(|&d| v.disks & 1 << d != 0);
        for (k, d) in disks.enumerate() {
            let _ = write!(info, "{}{}", if k == 0 { " · " } else { ", " }, d + 1);
        }
        f.regular14.draw(c, r.x + 52, r.y + 45, info.as_str(), color::muted());
        let used = v.total - v.free.min(v.total);
        let ux = r.right() - 360;
        bar(c, Rect::new(ux, r.y + 26, 160, 6), used, v.total);
        let mut t = Text::<40>::new();
        let _ = write!(t, "{} / {}", bytes_text(used).as_str(), bytes_text(v.total).as_str());
        f.regular14.draw(c, ux, r.y + 50, t.as_str(), color::muted());
        let (key, col) = if v.syncing {
            ("disks.state.repairing", color::warning())
        } else if v.degraded {
            ("disks.state.degraded", color::danger())
        } else {
            ("disks.state.healthy", color::success())
        };
        chip(c, f, r.right() - 16, r.y + 16, tr(lang, key), col);
    }
}

fn draw_dialog(c: &mut Canvas, f: &Fonts, app: &App, a: Action) {
    let lang = app.lang;
    c.fill_rect_alpha(Rect::new(0, 0, W, H), Color::hex(0x000000), 140);
    ui::menu_background(c, DIALOG);
    let (title, body, arg) = match a {
        Action::Eject => {
            let mut n = Text::<8>::new();
            let _ = write!(n, "{}", app.selected + 1);
            ("disks.eject_title", "disks.eject_body", n)
        }
        _ => {
            let mut n = Text::<8>::new();
            if let Some((x, y)) = app.raid_pair {
                let _ = write!(n, "{} + {}", x + 1, y + 1);
            }
            ("disks.raid_title", "disks.raid_body", n)
        }
    };
    let mut buf = [0u8; 96];
    let title = tr_fmt(lang, title, arg.as_str(), &mut buf);
    f.semibold16.draw(c, DIALOG.x + 20, DIALOG.y + 36, title, color::foreground());
    let mut buf = [0u8; 256];
    let body = if tr(lang, body).contains("{}") {
        tr_fmt(lang, body, arg.as_str(), &mut buf)
    } else {
        tr(lang, body)
    };
    f.regular14.draw_wrapped(
        c,
        DIALOG.x + 20,
        DIALOG.y + 72,
        DIALOG.w - 40,
        20,
        body,
        color::muted(),
    );
    let (ok, cancel) = dialog_buttons(f, lang);
    let st = |t: Target| if app.hover == Some(t) { State::Hover } else { State::Normal };
    ui::button(
        c,
        &f.medium14,
        cancel,
        tr(lang, "disks.cancel"),
        ButtonKind::Secondary,
        st(Target::DialogCancel),
    );
    ui::button(
        c,
        &f.medium14,
        ok,
        tr(lang, "disks.confirm"),
        ButtonKind::Primary,
        st(Target::DialogOk),
    );
}

fn draw(c: &mut Canvas, f: &Fonts, app: &App) {
    let lang = app.lang;
    c.fill_rect(Rect::new(0, 0, W, H), color::canvas());
    // Sidebar.
    c.fill_rect(Rect::new(0, 0, SIDEBAR_W, H), color::surface());
    icon::draw(c, icons::HARD_DRIVE, 20, 22, 24, color::primary());
    f.semibold16.draw(c, 54, 40, tr(lang, "app.disks"), color::foreground());
    for (i, (key, glyph, page)) in NAV.iter().enumerate() {
        let r = nav_rect(i);
        let active = app.page == *page;
        if active {
            c.fill_round_rect(r, r.h / 2, color::nav_active());
        } else if app.hover == Some(Target::Nav(i)) {
            c.fill_round_rect(r, r.h / 2, color::nav_hover());
        }
        let col = if active { color::nav_active_text() } else { color::foreground() };
        icon::draw(c, *glyph, r.x + 14, r.y + (r.h - 18) / 2, 18, col);
        f.medium14.draw_centered_v(c, r.x + 44, r.y, r.h, tr(lang, key), col);
    }
    // Page title.
    let title = NAV.iter().find(|n| n.2 == app.page).map_or("", |n| tr(lang, n.0));
    f.medium20.draw(c, CONTENT_X, 44, title, color::foreground());
    match app.page {
        Page::Overview => draw_overview(c, f, app),
        Page::Disks => draw_disks(c, f, app),
        Page::Volumes => draw_volumes(c, f, app),
    }
    // Footer: the note and the buttons.
    let mut rects = [Rect::new(0, 0, 0, 0); 3];
    let n = button_rects(f, app, &mut rects);
    let mut acts = [Action::Analyze; 3];
    app.actions(&mut acts);
    if let Some((text, error)) = &app.note {
        let left = if n > 0 { rects[0].x - 12 } else { W - 24 };
        let old =
            c.set_clip(Rect::new(CONTENT_X, ACTIONS_Y, left - CONTENT_X, size::CONTROL_HEIGHT));
        let col = if *error { color::danger() } else { color::muted() };
        f.regular14.draw_centered_v(
            c,
            CONTENT_X,
            ACTIONS_Y,
            size::CONTROL_HEIGHT,
            text.as_str(),
            col,
        );
        c.set_clip(old);
    } else if app.page == Page::Volumes && app.raid_pair.is_none() {
        let hint = tr(lang, "disks.raid_hint");
        f.regular14.draw_centered_v(
            c,
            CONTENT_X,
            ACTIONS_Y,
            size::CONTROL_HEIGHT,
            hint,
            color::muted(),
        );
    }
    for i in 0..n {
        let a = acts[i];
        let state = if !app.enabled(a) {
            State::Disabled
        } else if app.pressed == Some(Target::Button(i)) {
            State::Pressed
        } else if app.hover == Some(Target::Button(i)) {
            State::Hover
        } else {
            State::Normal
        };
        let kind = if i + 1 == n { ButtonKind::Primary } else { ButtonKind::Secondary };
        ui::button(c, &f.medium14, rects[i], action_label(lang, a), kind, state);
    }
    if let Some(a) = app.confirm {
        draw_dialog(c, f, app, a);
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    let f = Fonts::load();
    let Ok(mut win) = d.create(
        W,
        H,
        PLACE_AUTO,
        PLACE_AUTO,
        LAYER_NORMAL | FLAG_DECORATED,
        tr(lang, "app.disks"),
    ) else {
        return 1;
    };
    let mut app = App {
        lang,
        storage: Storage(STORAGE),
        page: Page::Overview,
        disks: [None; MAX_DISKS],
        count: 0,
        volumes: [None; MAX_VOLUMES],
        vol_count: 0,
        selected: 0,
        hover: None,
        pressed: None,
        confirm: None,
        note: None,
        raid_pair: None,
    };
    app.reload();
    let redraw = |win: &mut libfoddi::display::Surface, d: &Display, app: &App| {
        let mut c = Canvas::new(win.pixels(), W, H, W as usize);
        draw(&mut c, &f, app);
        let _ = d.present_all(win);
    };
    redraw(&mut win, &d, &app);
    let _ = d.show(&win, true);
    println!("disks: ready ({} disk(s), {} volume(s))", app.count, app.vol_count);
    for (i, row) in app.disks[..app.count].iter().enumerate() {
        if let Some(r) = row {
            println!(
                "disks: disk {} is {} ({}{})",
                i + 1,
                tr(Lang::from_index(0), kind_key(r.id.media)),
                if r.id.trim() { "TRIM, " } else { "" },
                if r.health.is_some() { "monitored" } else { "not monitored" }
            );
        }
    }

    loop {
        let Ok(_) = d.wait() else { return 1 };
        let mut dirty = false;
        while let Some(e) = d.next_event() {
            if e.is(EventKind::Close) {
                println!("disks: closed");
                return 0;
            }
            let at = if e.is(EventKind::Leave) { None } else { target_at(&f, &app, e.x, e.y) };
            if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
                dirty |= at != app.hover;
                app.hover = at;
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                app.pressed = at;
                dirty = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                let pressed = app.pressed.take();
                if pressed.is_some() && pressed == at {
                    match at {
                        Some(Target::Nav(i)) => {
                            app.page = NAV[i].2;
                            app.note = None;
                            app.reload();
                            println!("disks: page {:?}", app.page);
                        }
                        Some(Target::Card(i)) => {
                            app.selected = i;
                            println!("disks: selected disk {}", i + 1);
                        }
                        Some(Target::Button(i)) => {
                            let mut acts = [Action::Analyze; 3];
                            let n = app.actions(&mut acts);
                            if i < n && app.enabled(acts[i]) {
                                app.run(acts[i]);
                            }
                        }
                        Some(Target::DialogOk) => {
                            if let Some(a) = app.confirm {
                                app.run(a);
                            }
                        }
                        Some(Target::DialogCancel) => {
                            app.confirm = None;
                            println!("disks: cancelled");
                        }
                        None => {}
                    }
                }
                dirty = true;
            }
        }
        if dirty {
            redraw(&mut win, &d, &app);
        }
    }
}
