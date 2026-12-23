//! The Storage page (System > Storage): the disks `storaged` sees, the
//! layout of the chosen one as a bar and a list, and what can be done
//! with the chosen item (ADR-0024): give an empty disk a partition table,
//! make a partition in free space, format or delete a partition. Deleting
//! and formatting ask for a second click. `storaged` enforces the rules
//! (the system disk is never changed); the page only offers what it
//! allows.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::icons;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Color, Rect};
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::fs::Health;
use libfoddi::println;
use libfoddi::storage::{self as stg, Disk, Item, Storage};

pub const MAX_DISKS: usize = 4;
pub const MAX_ITEMS: usize = 8;

const TABS_Y: i32 = 80;
const TAB_H: i32 = 60;
const BAR: Rect = Rect::new(CONTENT_X, 156, CONTENT_W, 36);
const LIST_Y: i32 = 208;
const ITEM_H: i32 = 40;
const ACTIONS_Y: i32 = 560;

/// Something the page can ask `storaged` to do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    NewTable,
    CreateHalf,
    CreateAll,
    Format,
    Delete,
    /// A mirrored volume from this free area and another disk.
    Mirror,
    /// Take a mirror member out (to replace its disk).
    TakeOut,
    /// Put a member taken out back and copy into it.
    Repair,
    /// Second click of Format or Delete.
    Confirm,
    /// The other second click of Format: with FoddiFS (ADR-0091).
    ConfirmFoddifs,
    Cancel,
}

pub struct Page {
    pub storage: Storage,
    pub disks: [Option<Disk>; MAX_DISKS],
    /// Each disk's health, when its self-monitoring reports one.
    pub health: [Option<Health>; MAX_DISKS],
    pub items: [Option<Item>; MAX_ITEMS],
    pub disk: usize,
    pub item: Option<usize>,
    /// Format or Delete waiting for its confirmation.
    pub confirm: Option<Action>,
    /// What happened last: catalog key and whether it is an error.
    pub note: Option<(&'static str, bool)>,
}

impl Page {
    pub fn new(storage: Storage) -> Page {
        Page {
            storage,
            disks: [None; MAX_DISKS],
            health: [None; MAX_DISKS],
            items: [None; MAX_ITEMS],
            disk: 0,
            item: None,
            confirm: None,
            note: None,
        }
    }

    /// Reads the disks and the chosen disk's layout again.
    pub fn reload(&mut self) {
        self.disks = [None; MAX_DISKS];
        let count = self.storage.disks().unwrap_or(0).min(MAX_DISKS);
        for i in 0..count {
            self.disks[i] = self.storage.disk(i).ok();
            self.health[i] = self.storage.health(i).ok().filter(|h| h.monitored);
        }
        if self.disk >= count {
            self.disk = 0;
        }
        self.items = [None; MAX_ITEMS];
        for i in 0..MAX_ITEMS {
            match self.storage.item(self.disk, i) {
                Ok(Some(item)) => self.items[i] = Some(item),
                _ => break,
            }
        }
        if self.item.is_some_and(|i| self.items[i].is_none()) {
            self.item = None;
        }
    }

    /// The disk a mirror pairs the current one with: the first other
    /// disk that is not the system's and not MBR.
    fn mirror_partner(&self) -> Option<usize> {
        self.disks.iter().enumerate().position(|(i, d)| {
            i != self.disk && d.is_some_and(|d| d.flags & (stg::DISK_SYSTEM | stg::DISK_MBR) == 0)
        })
    }

    pub fn count(&self) -> usize {
        self.disks.iter().flatten().count()
    }

    fn current(&self) -> Option<Disk> {
        self.disks[self.disk]
    }

    fn selected(&self) -> Option<Item> {
        self.item.and_then(|i| self.items[i])
    }

    /// The buttons for the current choice, in order.
    pub fn actions(&self, out: &mut [Action; 3]) -> usize {
        let Some(disk) = self.current() else { return 0 };
        if disk.flags & stg::DISK_SYSTEM != 0 || disk.flags & stg::DISK_MBR != 0 {
            return 0;
        }
        if self.confirm.is_some() {
            out[0] = Action::Confirm;
            out[1] = Action::Cancel;
            // USB disks stay readable by other computers.
            if self.confirm == Some(Action::Format) && disk.flags & stg::DISK_REMOVABLE == 0 {
                out[1] = Action::ConfirmFoddifs;
                out[2] = Action::Cancel;
                return 3;
            }
            return 2;
        }
        if disk.flags & stg::DISK_GPT == 0 {
            let empty = self.items.iter().flatten().all(|i| i.kind == stg::KIND_FREE);
            if empty {
                out[0] = Action::NewTable;
                return 1;
            }
            return 0;
        }
        match self.selected() {
            Some(i) if i.kind == stg::KIND_FREE => {
                out[0] = Action::CreateHalf;
                out[1] = Action::CreateAll;
                if self.mirror_partner().is_some() {
                    out[2] = Action::Mirror;
                    return 3;
                }
                2
            }
            Some(i) if i.kind == stg::KIND_MIRROR => {
                if i.flags & stg::ITEM_OUT != 0 {
                    out[0] = Action::Repair;
                    1
                } else if i.flags & stg::ITEM_DEGRADED == 0 {
                    out[0] = Action::TakeOut;
                    1
                } else {
                    0
                }
            }
            Some(_) => {
                out[0] = Action::Format;
                out[1] = Action::Delete;
                2
            }
            None => 0,
        }
    }
}

fn label_key(a: Action, confirm: Option<Action>) -> &'static str {
    match a {
        Action::NewTable => "settings.storage.new_table",
        Action::CreateHalf => "settings.storage.create_half",
        Action::CreateAll => "settings.storage.create_all",
        Action::Format => "settings.storage.format",
        Action::Delete => "settings.storage.delete",
        Action::Mirror => "settings.storage.mirror",
        Action::TakeOut => "settings.storage.take_out",
        Action::Repair => "settings.storage.repair",
        Action::Confirm if confirm == Some(Action::Delete) => "settings.storage.confirm_delete",
        Action::Confirm => "settings.storage.confirm_format",
        Action::ConfirmFoddifs => "settings.storage.confirm_foddifs",
        Action::Cancel => "settings.storage.cancel",
    }
}

/// "64 MiB", "1.5 GiB", "2 TiB".
pub fn size_text(sectors: u64) -> Text<16> {
    let mut t = Text::new();
    let mib = sectors / 2048;
    if mib < 1024 {
        let _ = write!(t, "{mib} MiB");
    } else if mib < 1024 * 1024 {
        let tenths = mib * 10 / 1024;
        let _ = write!(t, "{}.{} GiB", tenths / 10, tenths % 10);
    } else {
        let tenths = mib * 10 / (1024 * 1024);
        let _ = write!(t, "{}.{} TiB", tenths / 10, tenths % 10);
    }
    t
}

fn kind_key(kind: u64) -> &'static str {
    match kind {
        stg::KIND_FREE => "settings.storage.kind.free",
        stg::KIND_FAT32 => "settings.storage.kind.fat32",
        stg::KIND_FODDIFS => "settings.storage.kind.foddifs",
        stg::KIND_NTFS => "settings.storage.kind.ntfs",
        stg::KIND_EFI => "settings.storage.kind.efi",
        stg::KIND_MIRROR => "settings.storage.kind.mirror",
        _ => "settings.storage.kind.other",
    }
}

fn kind_color(kind: u64) -> Color {
    match kind {
        stg::KIND_FREE => color::control_border(),
        stg::KIND_FAT32 | stg::KIND_FODDIFS | stg::KIND_NTFS => color::primary(),
        stg::KIND_EFI => Color::hex(0x8b5cf6),
        stg::KIND_MIRROR => Color::hex(0x14b8a6),
        _ => Color::hex(0x5b8def),
    }
}

impl Settings<'_> {
    pub fn tab_rect(&self, i: usize) -> Rect {
        let n = self.storage.count().max(1) as i32;
        let w = (CONTENT_W - 12 * (n - 1)) / n;
        Rect::new(CONTENT_X + i as i32 * (w + 12), TABS_Y, w, TAB_H)
    }

    pub fn item_rect(i: usize) -> Rect {
        Rect::new(CONTENT_X, LIST_Y + i as i32 * (ITEM_H + 4), CONTENT_W, ITEM_H)
    }

    /// Where the bar segment of each item lies (by size, at least 8 px).
    fn segments(&self, out: &mut [Rect; MAX_ITEMS]) -> usize {
        let total: u64 = self.storage.items.iter().flatten().map(|i| i.sectors).sum();
        let n = self.storage.items.iter().flatten().count();
        if total == 0 || n == 0 {
            return 0;
        }
        let usable = BAR.w - 2 * (n as i32 - 1);
        let mut x = BAR.x;
        for (k, item) in self.storage.items.iter().flatten().enumerate() {
            let mut w = ((item.sectors as u128 * usable as u128) / total as u128) as i32;
            w = w.max(8);
            if k == n - 1 {
                w = BAR.right() - x;
            }
            out[k] = Rect::new(x, BAR.y, w.max(1), BAR.h);
            x += w + 2;
        }
        n
    }

    pub fn action_rects(&self, out: &mut [(Action, Rect); 3]) -> usize {
        let mut acts = [Action::Cancel; 3];
        let n = self.storage.actions(&mut acts);
        let mut x = CONTENT_X;
        for (k, a) in acts[..n].iter().enumerate() {
            let label = tr(self.lang, label_key(*a, self.storage.confirm));
            let w = ui::button_width(&self.f.medium14, label);
            out[k] = (*a, Rect::new(x, ACTIONS_Y, w, 34));
            x += w + 12;
        }
        n
    }

    pub fn storage_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        if let Some(i) = (0..self.storage.count()).find(|&i| self.tab_rect(i).contains(x, y)) {
            return Some(Target::DiskTab(i));
        }
        let mut segs = [Rect::new(0, 0, 0, 0); MAX_ITEMS];
        let n = self.segments(&mut segs);
        if let Some(i) = (0..n).find(|&i| segs[i].contains(x, y)) {
            return Some(Target::Item(i));
        }
        let n = self.storage.items.iter().flatten().count();
        if let Some(i) = (0..n).find(|&i| Self::item_rect(i).contains(x, y)) {
            return Some(Target::Item(i));
        }
        let mut acts = [(Action::Cancel, Rect::new(0, 0, 0, 0)); 3];
        let n = self.action_rects(&mut acts);
        acts[..n].iter().find(|(_, r)| r.contains(x, y)).map(|(a, _)| Target::Storage(*a))
    }

    pub fn draw_storage(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.storage"));
        let page = &self.storage;
        if page.count() == 0 {
            let r = Rect::new(CONTENT_X, TABS_Y, CONTENT_W, 72);
            Self::card(c, r, State::Normal);
            f.regular14.draw(c, r.x + 20, r.y + 40, tr(l, "settings.storage.none"), color::muted());
            return;
        }
        // One tab per disk.
        for (i, disk) in page.disks.iter().enumerate() {
            let Some(disk) = disk else { continue };
            let r = self.tab_rect(i);
            let chosen = i == page.disk;
            let state = self.state(Target::DiskTab(i));
            if chosen {
                c.fill_round_rect(r, 8, color::nav_active());
            } else {
                Self::card(c, r, state);
            }
            self.icon(c, r.x + 14, r.y + 14, icons::HARD_DRIVE, true);
            let mut n = Text::<8>::new();
            let _ = write!(n, "{}", i + 1);
            let mut buf = [0u8; 48];
            let title = tr_fmt(l, "settings.storage.disk_n", n.as_str(), &mut buf);
            let tint = if chosen { color::nav_active_text() } else { color::foreground() };
            f.medium14.draw(c, r.x + 58, r.y + 26, title, tint);
            if let Some(h) = page.health[i] {
                let verdict = stg::verdict(&h);
                let (key, short, tint) = match verdict {
                    stg::Verdict::Failing => (
                        "settings.storage.health.failing",
                        "settings.storage.health.failing_short",
                        color::danger(),
                    ),
                    stg::Verdict::Attention => (
                        "settings.storage.health.attention",
                        "settings.storage.health.attention_short",
                        color::warning(),
                    ),
                    stg::Verdict::Good => ("settings.storage.health.good", "", color::muted()),
                };
                // The whole text when it fits beside the title, else a
                // short one (or only the temperature for a healthy disk).
                let room = r.right() - 14 - (r.x + 58 + f.medium14.width(title) + 12);
                let mut text = Text::<48>::new();
                let _ = write!(text, "{}", tr(l, key));
                if let Some(t) = h.temperature {
                    let _ = write!(text, " · {t} °C");
                }
                if f.regular14.width(text.as_str()) > room {
                    text = Text::new();
                    match (short, h.temperature) {
                        ("", Some(t)) => {
                            let _ = write!(text, "{t} °C");
                        }
                        ("", None) => {}
                        (short, _) => {
                            let _ = write!(text, "{}", tr(l, short));
                        }
                    }
                }
                let w = f.regular14.width(text.as_str());
                if w <= room {
                    f.regular14.draw(c, r.right() - 14 - w, r.y + 26, text.as_str(), tint);
                }
            }
            let mut line = Text::<64>::new();
            let _ = write!(line, "{}", size_text(disk.sectors).as_str());
            if disk.flags & stg::DISK_REMOVABLE != 0 {
                let _ = write!(line, " · {}", tr(l, "settings.storage.usb"));
            } else if !disk.model().is_empty() {
                let _ = write!(line, " · {}", disk.model());
            }
            let old = c.set_clip(r.inset(1));
            f.regular14.draw(c, r.x + 58, r.y + 46, line.as_str(), color::muted());
            c.set_clip(old);
        }
        // The chosen disk: a bar and a list.
        let mut segs = [Rect::new(0, 0, 0, 0); MAX_ITEMS];
        let n = self.segments(&mut segs);
        for (k, item) in page.items.iter().flatten().enumerate().take(n) {
            let r = segs[k];
            c.fill_round_rect(r, 4, kind_color(item.kind));
            if page.item == Some(k) {
                c.stroke_round_rect(r.inset(-2), 6, 2, color::foreground());
            }
        }
        for (k, item) in page.items.iter().flatten().enumerate() {
            let r = Self::item_rect(k);
            let state =
                if page.item == Some(k) { State::Pressed } else { self.state(Target::Item(k)) };
            Self::card(c, r, state);
            let dot = Rect::new(r.x + 16, r.y + 14, 12, 12);
            c.fill_round_rect(dot, 3, kind_color(item.kind));
            let name =
                if item.name().is_empty() { tr(l, kind_key(item.kind)) } else { item.name() };
            f.medium14.draw_centered_v(c, r.x + 40, r.y, r.h, name, color::foreground());
            let mut right = Text::<64>::new();
            if !item.name().is_empty() {
                let _ = write!(right, "{} · ", tr(l, kind_key(item.kind)));
            }
            let _ = write!(right, "{}", size_text(item.sectors).as_str());
            if item.flags & stg::ITEM_OUT != 0 {
                let _ = write!(right, " · {}", tr(l, "settings.storage.out"));
            } else if item.flags & stg::ITEM_SYNCING != 0 {
                let _ = write!(right, " · {}", tr(l, "settings.storage.syncing"));
            } else if item.flags & stg::ITEM_DEGRADED != 0 {
                let _ = write!(right, " · {}", tr(l, "settings.storage.degraded"));
            }
            if item.volume > 0 {
                let _ = write!(right, " · /vol{}", item.volume);
            } else if item.flags & stg::ITEM_MOUNTED != 0 {
                let _ = write!(right, " · {}", tr(l, "settings.storage.in_use"));
            }
            let w = f.regular14.width(right.as_str());
            f.regular14.draw_centered_v(
                c,
                r.right() - 16 - w,
                r.y,
                r.h,
                right.as_str(),
                color::muted(),
            );
        }
        // What the disk allows, or why not.
        let disk = page.current();
        let note = match (page.note, disk) {
            (Some((key, err)), _) => Some((key, err)),
            (None, Some(d)) if d.flags & stg::DISK_SYSTEM != 0 => {
                Some(("settings.storage.system_note", false))
            }
            (None, Some(d)) if d.flags & stg::DISK_MBR != 0 => {
                Some(("settings.storage.mbr_note", false))
            }
            (None, _) if page.confirm == Some(Action::Delete) => {
                Some(("settings.storage.delete_note", true))
            }
            (None, _) if page.confirm == Some(Action::Format) => {
                Some(("settings.storage.format_note", true))
            }
            (None, _) if page.selected().is_some_and(|i| i.kind == stg::KIND_MIRROR) => {
                Some(("settings.storage.mirror_note", false))
            }
            (None, Some(d)) if d.flags & stg::DISK_GPT != 0 && page.item.is_none() => {
                Some(("settings.storage.pick_note", false))
            }
            (None, Some(d)) if d.flags & stg::DISK_GPT == 0 => {
                Some(("settings.storage.empty_note", false))
            }
            _ => None,
        };
        if let Some((key, err)) = note {
            let tint = if err { color::warning() } else { color::muted() };
            // The note about formatting takes two lines.
            let y = ACTIONS_Y - if key == "settings.storage.format_note" { 42 } else { 22 };
            f.regular14.draw_wrapped(c, CONTENT_X, y, CONTENT_W, 20, tr(l, key), tint);
        }
        let mut acts = [(Action::Cancel, Rect::new(0, 0, 0, 0)); 3];
        let n = self.action_rects(&mut acts);
        for &(a, r) in &acts[..n] {
            let kind = match a {
                Action::Confirm | Action::NewTable | Action::CreateAll => ButtonKind::Primary,
                _ => ButtonKind::Secondary,
            };
            let label = tr(l, label_key(a, page.confirm));
            ui::button(c, &f.medium14, r, label, kind, self.state(Target::Storage(a)));
        }
    }

    pub fn storage_click(&mut self, t: Target) {
        let page = &mut self.storage;
        match t {
            Target::DiskTab(i) => {
                page.disk = i;
                page.item = None;
                page.confirm = None;
                page.note = None;
                page.reload();
                println!("settings: storage: disk {}", i + 1);
            }
            Target::Item(i) => {
                page.item = Some(i);
                page.confirm = None;
                page.note = None;
                if let Some(item) = page.items[i] {
                    println!(
                        "settings: storage: item {} ({} sectors at {})",
                        i + 1,
                        item.sectors,
                        item.first
                    );
                }
            }
            Target::Storage(a) => self.storage_action(a),
            _ => {}
        }
    }

    fn storage_action(&mut self, a: Action) {
        let name = tr(self.lang, "settings.storage.new_name");
        let label = tr(self.lang, "settings.storage.new_label");
        let page = &mut self.storage;
        let disk = page.disk;
        let item = page.selected();
        let formatting = page.confirm == Some(Action::Format);
        let result = match (a, item) {
            (Action::NewTable, _) => page.storage.new_table(disk).map(|()| {
                println!("settings: storage: new partition table on disk {}", disk + 1);
            }),
            (Action::CreateHalf | Action::CreateAll, Some(i)) => {
                let sectors = if a == Action::CreateHalf { i.sectors / 2 } else { 0 };
                page.storage.create(disk, i.first, sectors, name).map(|e| {
                    println!("settings: storage: created partition {} on disk {}", e + 1, disk + 1);
                })
            }
            (Action::Mirror, Some(_)) => {
                match page.mirror_partner() {
                    Some(other) => {
                        // An empty partner gets a partition table first.
                        let empty = page.disks[other].is_some_and(|d| d.flags & stg::DISK_GPT == 0);
                        let prepared = if empty { page.storage.new_table(other) } else { Ok(()) };
                        let mirror_label = tr(self.lang, "settings.storage.mirror_label");
                        prepared.and_then(|()| page.storage.mirror(disk, other, mirror_label)).map(|v| {
                        println!(
                            "settings: storage: mirror on disks {} and {}, mounted as /vol{v}",
                            disk + 1,
                            other + 1
                        );
                    })
                    }
                    None => return,
                }
            }
            (Action::TakeOut, Some(i)) => page.storage.mirror_detach(disk, i.entry).map(|()| {
                println!("settings: storage: mirror member on disk {} taken out", disk + 1);
            }),
            (Action::Repair, Some(i)) => page.storage.mirror_repair(disk, i.entry).map(|()| {
                println!("settings: storage: repairing the mirror onto disk {}", disk + 1);
            }),
            (Action::Format | Action::Delete, Some(_)) => {
                page.confirm = Some(a);
                page.note = None;
                return;
            }
            (Action::Cancel, _) => {
                page.confirm = None;
                return;
            }
            (Action::Confirm | Action::ConfirmFoddifs, Some(i)) => match page.confirm.take() {
                Some(Action::Delete) => page.storage.delete(disk, i.entry).map(|()| {
                    println!(
                        "settings: storage: deleted partition {} on disk {}",
                        i.entry + 1,
                        disk + 1
                    );
                }),
                Some(Action::Format) => {
                    // "DATA 1", "DATA 2": the label tells volumes apart.
                    let mut l = Text::<16>::new();
                    let _ = write!(l, "{label} {}", i.entry + 1);
                    let fs = if a == Action::ConfirmFoddifs {
                        stg::FORMAT_FODDIFS
                    } else {
                        stg::FORMAT_FAT32
                    };
                    page.storage.format_as(disk, i.entry, l.as_str(), fs).map(|v| {
                    println!(
                        "settings: storage: formatted partition {} on disk {}, mounted as /vol{v}",
                        i.entry + 1,
                        disk + 1
                    );
                    })
                }
                _ => return,
            },
            _ => return,
        };
        page.note = match result {
            Ok(()) => None,
            Err(e) => {
                println!("settings: storage: refused: error {e}");
                Some((
                    if formatting {
                        "settings.storage.format_failed"
                    } else {
                        "settings.storage.failed"
                    },
                    true,
                ))
            }
        };
        page.item = None;
        page.reload();
    }
}
