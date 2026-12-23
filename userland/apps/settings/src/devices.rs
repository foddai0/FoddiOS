//! The Devices page (Network > Devices, A5, ADR-0036): the
//! switch that allows network discovery, and the devices netd found on
//! the home network, as a list or as a map around the router. Discovery is
//! off until the user turns it on here. Each device shows the name the
//! user gave it, else the one it calls itself, else its maker, and what
//! the Security Center's port probes found. A click opens the device
//! (`device.rs`), where it gets a name and a group.

use crate::health::fit;
use crate::{CONTENT_W, CONTENT_X, LIST_ROW_H, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Color, Rect, icon, icons};
use foddi_lan::announce::Label;
use foddi_lan::{Device, MAX_DEVICES};
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::net::Ipv4;
use libfoddi::println;

/// Devices listed at once (the window has room for this many).
pub const SHOWN: usize = 9;

const SWITCH_ROW: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 144);
const LIST_CARD: Rect = Rect::new(CONTENT_X, 240, CONTENT_W, 44 + SHOWN as i32 * LIST_ROW_H + 8);
/// List or map, at the right of the card's title.
const VIEW: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 160, 246, 160, 32);

/// The map: the router in the middle, the devices in rows under it.
const COLUMNS: usize = 6;
const ON_MAP: usize = 2 * COLUMNS;
const CELL_W: i32 = (CONTENT_W - 40) / COLUMNS as i32;
const CELL_H: i32 = 104;
const NODE: i32 = 17;
/// The middle of the router's circle.
const ROUTER: (i32, i32) = (LIST_CARD.x + LIST_CARD.w / 2, LIST_CARD.y + 62);

/// What the probes found on a device: open ports and the worst risk
/// (0 none, 1 medium, 2 high).
#[derive(Clone, Copy, Default, PartialEq, Eq)]
pub struct Probed {
    pub open: u32,
    pub risk: u8,
}

/// A device and what is known about it.
#[derive(Clone, Copy)]
pub struct Known {
    pub dev: Device,
    /// The user's name and group for it; empty without one.
    pub name: Label,
    pub group: Label,
    /// What it calls itself, and its maker and model as it says them.
    pub says: Label,
    pub model: Label,
    pub probed: Option<Probed>,
}

/// What the page shows, read from netd when it opens and on each event,
/// and from the disk (names, groups, network map) when the list changes.
pub struct Page {
    /// `None` without a network card.
    pub allowed: Option<bool>,
    pub total: usize,
    pub list: [Option<Known>; MAX_DEVICES],
    /// The map is shown, not the list.
    map: bool,
    /// The router's address (0 without one): the map draws it apart.
    router: u32,
    /// The part of the list or map shown.
    part: usize,
    /// The device whose page is open.
    pub chosen: Option<[u8; 6]>,
}

impl Page {
    pub const fn new() -> Page {
        Page {
            allowed: None,
            total: 0,
            list: [None; MAX_DEVICES],
            map: false,
            router: 0,
            part: 0,
            chosen: None,
        }
    }

    fn per_part(&self) -> usize {
        if self.map { ON_MAP } else { SHOWN }
    }

    fn parts(&self) -> usize {
        let apart = usize::from(self.map && self.router().is_some());
        (self.total - apart).div_ceil(self.per_part()).max(1)
    }

    /// The devices of the part shown. On the map those of a group are
    /// together, and the devices without one come last.
    fn shown(&self, out: &mut [usize; MAX_DEVICES]) -> usize {
        let mut n = 0;
        for (i, d) in self.list.iter().enumerate() {
            if d.is_some_and(|k| !self.map || k.dev.ip != self.router) {
                out[n] = i;
                n += 1;
            }
        }
        if self.map {
            let group = |i: &usize| self.list[*i].as_ref().map_or("", |k| k.group.as_str());
            out[..n].sort_unstable_by(|i, j| {
                let (a, b) = (group(i), group(j));
                a.is_empty().cmp(&b.is_empty()).then_with(|| a.cmp(b)).then(i.cmp(j))
            });
        }
        let per = self.per_part();
        let from = (self.part * per).min(n);
        out.copy_within(from..n, 0);
        (n - from).min(per)
    }

    /// The router, when it is one of the devices found.
    fn router(&self) -> Option<&Known> {
        self.list.iter().flatten().find(|k| k.dev.ip == self.router)
    }

    pub fn device(&self) -> Option<&Known> {
        let mac = self.chosen?;
        self.list.iter().flatten().find(|k| k.dev.mac == mac)
    }
}

/// The lines of the network map about `ip` (see securityd's `lan.rs`).
pub fn map_lines<'a>(map: &'a str, ip: &str) -> impl Iterator<Item = &'a str> + Clone {
    let start = map
        .split_inclusive('\n')
        .scan(0, |at, l| {
            let from = *at;
            *at += l.len();
            Some((from, l))
        })
        .find(|(_, l)| l.split(' ').next() == Some(ip))
        .map_or(map.len(), |(from, l)| from + l.len());
    map[start..].lines().take_while(|l| l.starts_with("  "))
}

/// Fills in what the network map says about a device.
fn read_map(map: &str, k: &mut Known) {
    let mut ip = Text::<24>::new();
    let _ = write!(ip, "{}", Ipv4(k.dev.ip));
    k.probed = None;
    for l in map_lines(map, ip.as_str()) {
        let p = k.probed.get_or_insert_default();
        if l.starts_with("  open:") {
            p.open += 1;
        } else if l.starts_with("  risk high") {
            p.risk = 2;
        } else if l.starts_with("  risk medium") {
            p.risk = p.risk.max(1);
        } else if let Some(m) = l.strip_prefix("  model: ") {
            k.model = Label::new(m);
        } else if let Some(n) = l.strip_prefix("  calls itself: '") {
            k.says = Label::new(n.rsplit_once('\'').map_or(n, |(n, _)| n));
        }
    }
}

fn risk_tint(p: Option<Probed>) -> Color {
    match p.map(|p| p.risk) {
        Some(2) => color::danger(),
        Some(1) => color::warning(),
        _ => color::nav_active(),
    }
}

/// The cell of the `i`-th device on the map.
fn cell(i: usize) -> Rect {
    let (row, column) = ((i / COLUMNS) as i32, (i % COLUMNS) as i32);
    let y = LIST_CARD.y + 106 + row * CELL_H;
    Rect::new(LIST_CARD.x + 20 + column * CELL_W, y, CELL_W, CELL_H)
}

fn list_row(i: usize) -> Rect {
    let r = LIST_CARD;
    Rect::new(r.x + 20, r.y + 44 + i as i32 * LIST_ROW_H, r.w - 40, LIST_ROW_H)
}

/// The button that shows the next part, when there are several.
fn part_rect(s: &Settings) -> Rect {
    let w = ui::button_width(&s.f.medium14, "00 / 00");
    Rect::new(VIEW.x - 10 - w, VIEW.y, w, VIEW.h)
}

/// The files about the devices while they are read, kept off the stack.
struct Files {
    names: [u8; 4096],
    groups: [u8; 4096],
    map: [u8; 8192],
}

static mut FILES: Files = Files { names: [0; 4096], groups: [0; 4096], map: [0; 8192] };

impl Settings<'_> {
    pub fn reload_devices(&mut self) {
        self.connect_net();
        let (mut total, mut changed) = (0, false);
        let mut allowed = None;
        if let Some(Ok((n, on, records))) = self.net.as_mut().map(|net| net.devices()) {
            allowed = Some(on);
            for rec in records.chunks(foddi_lan::RECORD_SIZE).take(n.min(MAX_DEVICES)) {
                let Some((dev, _)) = Device::decode(rec) else { continue };
                let slot = &mut self.devices.list[total];
                if slot.is_none_or(|k| k.dev != dev) {
                    changed = true;
                    let (name, group) = (Label::EMPTY, Label::EMPTY);
                    let (says, model) = (Label::EMPTY, Label::EMPTY);
                    *slot = Some(Known { dev, name, group, says, model, probed: None });
                }
                total += 1;
            }
        }
        changed |= total != self.devices.total;
        self.devices.list[total..].fill(None);
        self.devices.total = total;
        self.devices.allowed = allowed;
        let config = self.net_state.as_ref().and_then(|n| n.config.as_ref());
        self.devices.router = config.map_or(0, |c| c.gateway.0);
        self.devices.part = self.devices.part.min(self.devices.parts() - 1);
        if changed {
            self.load_device_files();
        }
    }

    /// The names and groups the user gave and the Security Center's map,
    /// from the disk.
    pub fn load_device_files(&mut self) {
        // SAFETY: Settings has one thread, and only this function uses FILES.
        let Files { names, groups, map } = unsafe { &mut *core::ptr::addr_of_mut!(FILES) };
        let mut n = [0; 3];
        if let Ok(mut m) = crate::disk() {
            n[0] = m.read_file(foddi_lan::names::PATH, names).unwrap_or(0);
            n[1] = m.read_file(foddi_lan::names::GROUPS_PATH, groups).unwrap_or(0);
            n[2] = m.read_file("FoddiOS/network-map", map).unwrap_or(0);
        }
        let names = core::str::from_utf8(&names[..n[0]]).unwrap_or("");
        let groups = core::str::from_utf8(&groups[..n[1]]).unwrap_or("");
        let map = core::str::from_utf8(&map[..n[2]]).unwrap_or("");
        for k in self.devices.list.iter_mut().flatten() {
            let of =
                |text| foddi_lan::names::lookup(text, k.dev.mac).map_or(Label::EMPTY, Label::new);
            (k.name, k.group) = (of(names), of(groups));
            read_map(map, k);
        }
    }

    /// What a device is called: by the user, by itself, or by its maker.
    pub fn device_name<'k>(&self, k: &'k Known) -> &'k str {
        [k.name.as_str(), k.says.as_str(), k.model.as_str()]
            .into_iter()
            .find(|n| !n.is_empty())
            .or(foddi_lan::vendor(k.dev.mac))
            .unwrap_or(tr(self.lang, "settings.devices.unknown"))
    }

    pub fn draw_devices(&self, c: &mut foddi_gfx::Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.devices"));
        let Some(allowed) = self.devices.allowed else {
            let r = SWITCH_ROW;
            Self::card(c, r, State::Normal);
            let none = tr(l, "settings.net.none");
            f.regular14.draw_centered_v(c, r.x + 20, r.y, r.h, none, color::muted());
            return;
        };
        Self::card(c, SWITCH_ROW, State::Normal);
        self.toggle_row(
            c,
            SWITCH_ROW,
            "settings.devices.discovery",
            "settings.devices.discovery_desc",
            allowed,
            Target::Discovery,
            true,
        );
        let r = LIST_CARD;
        Self::card(c, r, State::Normal);
        // The Security Center searches the NVD for these devices: its terms
        // of use ask for this notice (ADR-0035, ADR-0042).
        let notice = tr(l, "settings.devices.nvd_notice");
        f.regular14.draw(c, r.x + 4, r.bottom() + 24, notice, color::muted());
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", self.devices.total);
        let mut buf = [0u8; 96];
        let title = tr_fmt(l, "settings.devices.found", count.as_str(), &mut buf);
        f.medium14.draw(c, r.x + 20, r.y + 28, title, color::foreground());
        if self.devices.total == 0 {
            let wifi = self.net_state.and_then(|n| n.status).is_some_and(|s| s.wifi);
            let key = match (allowed, wifi) {
                (false, _) => "settings.devices.off",
                (true, true) => "settings.devices.wifi",
                (true, false) => "settings.devices.none",
            };
            f.regular14.draw(c, r.x + 20, r.y + 56, tr(l, key), color::muted());
        }
        if self.devices.total == 0 {
            return;
        }
        let views = [tr(l, "settings.devices.list"), tr(l, "settings.devices.map")];
        let hover = (0..2).find(|&i| self.hover == Some(Target::DevicesView(i)));
        ui::segmented(c, &f.medium14, VIEW, views, usize::from(self.devices.map), hover);
        if self.devices.parts() > 1 {
            let mut part = Text::<16>::new();
            let _ = write!(part, "{} / {}", self.devices.part + 1, self.devices.parts());
            let state = self.state(Target::DevicesPart);
            let r = part_rect(self);
            ui::button(c, &f.medium14, r, part.as_str(), ButtonKind::Secondary, state);
        }
        let mut shown = [0; MAX_DEVICES];
        let n = self.devices.shown(&mut shown);
        let known = |i: usize| self.devices.list[shown[i]].as_ref();
        if self.devices.map {
            self.draw_map(c, (0..n).filter_map(known));
        } else {
            for (i, k) in (0..n).filter_map(known).enumerate() {
                self.draw_device_row(c, i, k);
            }
        }
    }

    fn draw_device_row(&self, c: &mut foddi_gfx::Canvas, i: usize, k: &Known) {
        let f = self.f;
        let l = self.lang;
        let row = list_row(i);
        if self.hover == Some(Target::DeviceRow(i)) {
            let r = Rect::new(row.x - 10, row.y, row.w + 20, row.h - 1);
            c.fill_round_rect(r, 8, color::nav_hover());
        }
        let mut ip = Text::<24>::new();
        let _ = write!(ip, "{}", Ipv4(k.dev.ip));
        let mut value = Text::<160>::new();
        let _ = write!(value, "{} \u{2022} ", self.device_name(k));
        if !k.group.is_empty() {
            let _ = write!(value, "{} \u{2022} ", k.group.as_str());
        }
        match k.probed {
            Some(p) => {
                let mut count = Text::<8>::new();
                let _ = write!(count, "{}", p.open);
                let mut buf = [0u8; 64];
                let ports = tr_fmt(l, "settings.devices.ports", count.as_str(), &mut buf);
                let _ = value.write_str(ports);
                if let Some(key) = risk_key(p) {
                    let _ = write!(value, " \u{2022} {}", tr(l, key));
                }
            }
            None => {
                let _ = write!(value, "{}", Mac(k.dev.mac));
            }
        }
        ui::property_row(c, &f.regular14, &f.medium14, row, ip.as_str(), value.as_str());
    }

    /// The router (this computer without one) and the devices of the part
    /// shown, each hanging from the line of its row.
    fn draw_map<'k>(&self, c: &mut foddi_gfx::Canvas, devices: impl Iterator<Item = &'k Known>) {
        let f = self.f;
        let l = self.lang;
        let config = self.net_state.as_ref().and_then(|n| n.config.as_ref());
        let own = config.map_or(0, |c| c.address.0);
        let middle = ROUTER.0;
        // The router and this computer, side by side above the devices.
        let y = ROUTER.1;
        let line = color::separator();
        c.fill_rect(Rect::new(middle - 130, y, 130, 2), line);
        let router = self.devices.router();
        if self.hover == Some(Target::DeviceRouter) {
            c.fill_circle(middle, y, NODE + 4, color::nav_hover());
        }
        let fill = match router.and_then(|k| k.probed) {
            p @ Some(Probed { risk: 1.., .. }) => risk_tint(p),
            _ => color::primary(),
        };
        self.node(c, middle, y, icons::WIFI, fill);
        self.node(c, middle - 130, y, icons::MONITOR, color::nav_active());
        let mut ip = Text::<24>::new();
        let _ = write!(ip, "{}", Ipv4(self.devices.router));
        let name = router.map_or("", |k| k.name.as_str());
        let name = if name.is_empty() { tr(l, "settings.devices.router") } else { name };
        let name = fit(name, |t| f.medium14.width(t) <= 220);
        f.medium14.draw(c, middle + 28, y - 1, name, color::foreground());
        f.regular14.draw(c, middle + 28, y + 16, ip.as_str(), color::muted());
        let mut ip = Text::<24>::new();
        let _ = write!(ip, "{}", Ipv4(own));
        let here = tr(l, "settings.devices.this_computer");
        let x = middle - 130 - 28;
        f.medium14.draw(c, x - f.medium14.width(here), y - 1, here, color::foreground());
        f.regular14.draw(
            c,
            x - f.regular14.width(ip.as_str()),
            y + 16,
            ip.as_str(),
            color::muted(),
        );

        for (i, k) in devices.enumerate() {
            let cell = cell(i);
            let x = cell.x + cell.w / 2;
            let y = cell.y + 32;
            // The line from the router down the middle, along the row.
            c.fill_rect(Rect::new(x.min(middle), cell.y, (x - middle).abs() + 2, 2), line);
            c.fill_rect(Rect::new(x, cell.y, 2, 32), line);
            if i % COLUMNS == 0 {
                let top = if i == 0 { ROUTER.1 + NODE } else { cell.y - CELL_H };
                c.fill_rect(Rect::new(middle, top, 2, cell.y - top), line);
            }
            if self.hover == Some(Target::DeviceRow(i)) {
                c.fill_circle(x, y, NODE + 4, color::nav_hover());
            }
            self.node(c, x, y, icons::MONITOR_SMARTPHONE, risk_tint(k.probed));
            let mut ip = Text::<24>::new();
            let _ = write!(ip, "{}", Ipv4(k.dev.ip));
            let below = if k.group.is_empty() { ip.as_str() } else { k.group.as_str() };
            let texts = [(self.device_name(k), color::foreground()), (below, color::muted())];
            for (j, (text, ink)) in texts.into_iter().enumerate() {
                let text = fit(text, |t| f.regular14.width(t) <= cell.w - 8);
                let x = x - f.regular14.width(text) / 2;
                f.regular14.draw(c, x, y + 34 + j as i32 * 16, text, ink);
            }
        }
    }

    fn node(&self, c: &mut foddi_gfx::Canvas, x: i32, y: i32, glyph: icon::Icon, fill: Color) {
        c.fill_circle(x, y, NODE, fill);
        icon::draw(c, glyph, x - 9, y - 9, 18, color::foreground());
    }

    pub fn devices_target(&self, x: i32, y: i32) -> Option<Target> {
        self.devices.allowed?;
        if SWITCH_ROW.contains(x, y) {
            return Some(Target::Discovery);
        }
        if self.devices.total == 0 {
            return None;
        }
        if let Some(i) = ui::segments::<2>(VIEW).iter().position(|s| s.contains(x, y)) {
            return Some(Target::DevicesView(i));
        }
        if self.devices.parts() > 1 && part_rect(self).contains(x, y) {
            return Some(Target::DevicesPart);
        }
        let (rx, ry) = ROUTER;
        if self.devices.map
            && self.devices.router().is_some()
            && Rect::new(rx - NODE, ry - NODE, 2 * NODE, 2 * NODE).contains(x, y)
        {
            return Some(Target::DeviceRouter);
        }
        let place = if self.devices.map { cell } else { list_row };
        let n = self.devices.shown(&mut [0; MAX_DEVICES]);
        (0..n).find(|&i| place(i).contains(x, y)).map(Target::DeviceRow)
    }

    pub fn devices_click(&mut self, t: Target) {
        let p = &mut self.devices;
        match t {
            Target::DevicesView(i) => {
                (p.map, p.part) = (i == 1, 0);
                println!("settings: devices as a {}", if p.map { "map" } else { "list" });
            }
            Target::DevicesPart => p.part = (p.part + 1) % p.parts(),
            Target::DeviceRouter => {
                p.chosen = p.router().map(|k| k.dev.mac);
                self.open(crate::Page::Device);
            }
            Target::DeviceRow(i) => {
                let mut shown = [0; MAX_DEVICES];
                if i < p.shown(&mut shown) {
                    p.chosen = p.list[shown[i]].map(|k| k.dev.mac);
                    self.open(crate::Page::Device);
                }
            }
            _ => {}
        }
    }

    pub fn discovery_click(&mut self) {
        let on = self.devices.allowed != Some(true);
        let Some(net) = self.net.as_mut() else { return };
        match net.set_discovery(on) {
            Ok(()) => println!("settings: network discovery {}", if on { "on" } else { "off" }),
            Err(e) => println!("settings: cannot change network discovery: error {e}"),
        }
        self.reload_devices();
    }
}

/// A MAC address as people write it.
pub struct Mac(pub [u8; 6]);

impl core::fmt::Display for Mac {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        let m = self.0;
        write!(f, "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}", m[0], m[1], m[2], m[3], m[4], m[5])
    }
}

pub fn risk_key(p: Probed) -> Option<&'static str> {
    match p.risk {
        2 => Some("settings.devices.risk_high"),
        1 => Some("settings.devices.risk_medium"),
        _ => None,
    }
}
