//! The Devices page (Network & internet > Devices, A5, ADR-0036): the
//! switch that allows network discovery, and the devices netd found on
//! the home network. Discovery is off until the user turns it on here.
//! Each device shows the name the user gave it (through Claude, step 3)
//! or its maker, and what the Security Center's port probes found.

use crate::{CONTENT_W, CONTENT_X, LIST_ROW_H, Settings, Target};
use core::fmt::Write;
use foddi_gfx::Rect;
use foddi_gfx::ui::{self, State, color};
use foddi_lan::Device;
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::net::Ipv4;
use libfoddi::println;

/// Devices listed at once (the window has room for this many).
pub const SHOWN: usize = 9;

const SWITCH_ROW: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 144);
const LIST_CARD: Rect = Rect::new(CONTENT_X, 240, CONTENT_W, 44 + SHOWN as i32 * LIST_ROW_H + 8);

/// What the probes found on a device: open ports and the worst risk
/// (0 none, 1 medium, 2 high).
#[derive(Clone, Copy, Default)]
pub struct Probed {
    pub open: u32,
    pub risk: u8,
}

/// What the page shows, read from netd when it opens and on each event,
/// and from the disk (names, network map) when the list changes.
#[derive(Clone, Copy)]
pub struct Page {
    /// `None` without a network card.
    pub allowed: Option<bool>,
    pub total: usize,
    pub list: [Option<Device>; SHOWN],
    pub names: [Option<Name>; SHOWN],
    pub probed: [Option<Probed>; SHOWN],
}

impl Page {
    pub const fn new() -> Page {
        Page {
            allowed: None,
            total: 0,
            list: [None; SHOWN],
            names: [None; SHOWN],
            probed: [None; SHOWN],
        }
    }
}

/// A device's name as the user gave it.
#[derive(Clone, Copy)]
pub struct Name {
    b: [u8; foddi_lan::names::MAX_NAME],
    len: usize,
}

impl Name {
    fn new(s: &str) -> Name {
        let mut n = Name { b: [0; foddi_lan::names::MAX_NAME], len: 0 };
        let mut k = s.len().min(n.b.len());
        while !s.is_char_boundary(k) {
            k -= 1;
        }
        n.b[..k].copy_from_slice(&s.as_bytes()[..k]);
        n.len = k;
        n
    }

    pub fn as_str(&self) -> &str {
        core::str::from_utf8(&self.b[..self.len]).unwrap_or("")
    }
}

/// The network map's findings for `ip` (see securityd's `lan.rs`).
fn probed(map: &str, ip: &str) -> Option<Probed> {
    let mut lines = map.lines().skip_while(|l| l.split(' ').next() != Some(ip));
    lines.next()?;
    let mut p = Probed::default();
    for l in lines.take_while(|l| l.starts_with("  ")) {
        if l.starts_with("  open:") {
            p.open += 1;
        } else if l.starts_with("  risk high") {
            p.risk = 2;
        } else if l.starts_with("  risk medium") {
            p.risk = p.risk.max(1);
        }
    }
    Some(p)
}

impl Settings<'_> {
    pub fn reload_devices(&mut self) {
        self.connect_net();
        let mut page = Page::new();
        if let Some(Ok((n, allowed, records))) = self.net.as_mut().map(|net| net.devices()) {
            page.allowed = Some(allowed);
            page.total = n;
            for (slot, rec) in page.list.iter_mut().zip(records.chunks(foddi_lan::RECORD_SIZE)) {
                *slot = Device::decode(rec).map(|(d, _)| d);
            }
        }
        let changed = page.total != self.devices.total || page.list != self.devices.list;
        page.names = self.devices.names;
        page.probed = self.devices.probed;
        self.devices = page;
        if changed {
            self.load_device_files();
        }
    }

    /// The names the user gave and the Security Center's map, from the disk.
    pub fn load_device_files(&mut self) {
        let mut names = [0u8; 4096];
        let mut map = [0u8; 8192];
        let (mut n1, mut n2) = (0, 0);
        if let Ok(mut m) = libfoddi::fs::Mount::connect(crate::VFS, "disk", crate::DISK_BUF) {
            let mut read = |path: &str, buf: &mut [u8]| {
                let Ok(f) = m.open(path) else { return 0 };
                let mut n = 0;
                while n < buf.len() {
                    match m.read(&f, n as u64, &mut buf[n..]) {
                        Ok(0) | Err(_) => break,
                        Ok(k) => n += k,
                    }
                }
                m.close(f);
                n
            };
            n1 = read(foddi_lan::names::PATH, &mut names);
            n2 = read("FoddiOS/network-map", &mut map);
        }
        let names = core::str::from_utf8(&names[..n1]).unwrap_or("");
        let map = core::str::from_utf8(&map[..n2]).unwrap_or("");
        for i in 0..SHOWN {
            let Some(d) = self.devices.list[i] else {
                self.devices.names[i] = None;
                self.devices.probed[i] = None;
                continue;
            };
            self.devices.names[i] = foddi_lan::names::lookup(names, d.mac).map(Name::new);
            let mut ip = Text::<24>::new();
            let _ = write!(ip, "{}", Ipv4(d.ip));
            self.devices.probed[i] = probed(map, ip.as_str());
        }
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
        f.medium14.draw(c, r.x + 20, r.y + 30, title, color::foreground());
        if self.devices.total == 0 {
            let key = if allowed { "settings.devices.none" } else { "settings.devices.off" };
            f.regular14.draw(c, r.x + 20, r.y + 56, tr(l, key), color::muted());
        }
        for (i, d) in self.devices.list.iter().enumerate() {
            let Some(d) = d else { continue };
            let row = Rect::new(r.x + 20, r.y + 40 + i as i32 * LIST_ROW_H, r.w - 40, LIST_ROW_H);
            let mut ip = Text::<24>::new();
            let _ = write!(ip, "{}", Ipv4(d.ip));
            let mut value = Text::<96>::new();
            let maker = foddi_lan::vendor(d.mac).unwrap_or(tr(l, "settings.devices.unknown"));
            let name = self.devices.names[i].as_ref().map_or(maker, |n| n.as_str());
            let _ = write!(value, "{name} \u{2022} ");
            match self.devices.probed[i] {
                Some(p) => {
                    let mut count = Text::<8>::new();
                    let _ = write!(count, "{}", p.open);
                    let mut buf = [0u8; 64];
                    let _ = value.write_str(tr_fmt(
                        l,
                        "settings.devices.ports",
                        count.as_str(),
                        &mut buf,
                    ));
                    let risk = match p.risk {
                        2 => Some("settings.devices.risk_high"),
                        1 => Some("settings.devices.risk_medium"),
                        _ => None,
                    };
                    if let Some(key) = risk {
                        let _ = write!(value, " \u{2022} {}", tr(l, key));
                    }
                }
                None => {
                    let m = d.mac;
                    let _ = write!(
                        value,
                        "{:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                        m[0], m[1], m[2], m[3], m[4], m[5]
                    );
                }
            }
            ui::property_row(c, &f.regular14, &f.medium14, row, ip.as_str(), value.as_str());
        }
    }

    pub fn devices_target(&self, x: i32, y: i32) -> Option<Target> {
        self.devices.allowed?;
        SWITCH_ROW.contains(x, y).then_some(Target::Discovery)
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
