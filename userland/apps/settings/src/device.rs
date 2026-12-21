//! One device of the home network (Network > Devices > a device, A5,
//! ADR-0036): the name and the group the user gives it, kept by MAC
//! address in `FoddiOS/device-names` and `FoddiOS/device-groups`, what it
//! says about itself, and what the Security Center's port probes found.

use crate::devices::{Mac, map_lines, risk_key};
use crate::health::fit;
use crate::{CONTENT_W, CONTENT_X, LIST_ROW_H, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect};

use foddi_lan::names;
use foddi_locale::{Text, tr};
use libfoddi::display::key;
use libfoddi::net::Ipv4;
use libfoddi::println;

const CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 176);
const FACTS: Rect = Rect::new(CONTENT_X, 272, CONTENT_W, 5 * LIST_ROW_H + 16);
const PORTS: Rect = Rect::new(CONTENT_X, 454, CONTENT_W, 44 + PORT_LINES as i32 * 20);
const PORT_LINES: usize = 5;
/// Groups offered as buttons, so they need not be typed again.
const OFFERED: usize = 4;
const LABEL_W: i32 = 120;

pub struct Page {
    /// Name and group, as typed.
    fields: [Text<{ names::MAX_NAME }>; 2],
    focus: usize,
    /// What happened to the last save (catalog key, is an error).
    note: Option<(&'static str, bool)>,
    /// The network map's lines about the device.
    ports: Text<1024>,
}

impl Page {
    pub const fn new() -> Page {
        Page { fields: [Text::new(), Text::new()], focus: 0, note: None, ports: Text::new() }
    }
}

fn field_rect(i: usize) -> Rect {
    let y = CARD.y + 18 + i as i32 * 46;
    Rect::new(CARD.x + 20 + LABEL_W, y, CARD.w - 40 - LABEL_W, 36)
}

fn save_rect(s: &Settings) -> Rect {
    let w = ui::button_width(&s.f.medium14, tr(s.lang, "settings.device.save"));
    Rect::new(CARD.right() - 20 - w, CARD.bottom() - 50, w, 34)
}

impl Settings<'_> {
    pub fn load_device(&mut self) {
        self.load_device_files();
        let mut map = [0u8; 8192];
        let n = crate::disk()
            .and_then(|mut m| m.read_file("FoddiOS/network-map", &mut map))
            .unwrap_or(0);
        let map = core::str::from_utf8(&map[..n]).unwrap_or("");
        let mut page = Page::new();
        if let Some(k) = self.devices.device() {
            let _ = page.fields[0].write_str(k.name.as_str());
            let _ = page.fields[1].write_str(k.group.as_str());
            let mut ip = Text::<24>::new();
            let _ = write!(ip, "{}", Ipv4(k.dev.ip));
            for l in map_lines(map, ip.as_str()) {
                if l.starts_with("  open:") || l.starts_with("  risk") {
                    let _ = writeln!(page.ports, "{}", l.trim());
                }
            }
        }
        self.device = page;
    }

    /// The groups in use, each once, in the order they are found.
    fn groups(&self) -> [&str; OFFERED] {
        let mut out = [""; OFFERED];
        let mut n = 0;
        for k in self.devices.list.iter().flatten() {
            let g = k.group.as_str();
            if n < OFFERED && !g.is_empty() && !out[..n].contains(&g) {
                out[n] = g;
                n += 1;
            }
        }
        out
    }

    /// The button of the `i`-th group offered.
    fn group_rect(&self, i: usize) -> Rect {
        let groups = self.groups();
        let w = |g: &str| ui::button_width(&self.f.medium14, g).min(160);
        let x = groups[..i].iter().map(|g| w(g) + 8).sum::<i32>();
        let y = CARD.bottom() - 50;
        // Those that would reach the Save button are left out.
        let r = Rect::new(CARD.x + 20 + x, y, w(groups[i]), 34);
        if r.right() + 10 > save_rect(self).x { Rect::new(0, 0, 0, 0) } else { r }
    }

    pub fn device_target(&self, x: i32, y: i32) -> Option<Target> {
        self.devices.device()?;
        if let Some(i) = (0..2).find(|&i| field_rect(i).contains(x, y)) {
            return Some(Target::DeviceField(i));
        }
        if save_rect(self).contains(x, y) {
            return Some(Target::DeviceSave);
        }
        let groups = self.groups();
        (0..OFFERED)
            .find(|&i| !groups[i].is_empty() && self.group_rect(i).contains(x, y))
            .map(Target::DeviceGroup)
    }

    pub fn device_click(&mut self, t: Target) {
        match t {
            Target::DeviceField(i) => self.device.focus = i,
            Target::DeviceGroup(i) => {
                let mut group = Text::new();
                let _ = group.write_str(self.groups()[i]);
                self.device.fields[1] = group;
                self.device.note = None;
            }
            Target::DeviceSave => self.save_device(),
            _ => {}
        }
    }

    /// A key typed on the page goes into the field in focus.
    pub fn device_key(&mut self, k: u32) -> bool {
        if self.page != crate::Page::Device || self.devices.device().is_none() {
            return false;
        }
        let p = &mut self.device;
        if k == key::ENTER {
            self.save_device();
            return true;
        }
        if k == key::TAB || k == key::TAB | key::SHIFT {
            p.focus = 1 - p.focus;
            return true;
        }
        let field = &mut p.fields[p.focus];
        if k == key::BACKSPACE {
            let mut shorter = Text::new();
            let text = field.as_str();
            let Some((last, _)) = text.char_indices().last() else { return false };
            let _ = shorter.write_str(&text[..last]);
            *field = shorter;
        } else if let Some(ch) = char::from_u32(k).filter(|c| !c.is_control()) {
            let _ = field.write_char(ch);
        } else {
            return false;
        }
        p.note = None;
        true
    }

    fn save_device(&mut self) {
        let Some(mac) = self.devices.device().map(|k| k.dev.mac) else { return };
        let r = crate::disk().and_then(|mut m| {
            if let Ok(f) = m.create("FoddiOS", true) {
                m.close(f);
            }
            for (path, value) in
                [names::PATH, names::GROUPS_PATH].into_iter().zip(&self.device.fields)
            {
                let (mut old, mut new) = ([0u8; 4096], [0u8; 4096]);
                let n = match m.read_file(path, &mut old) {
                    Ok(n) => n,
                    Err(libfoddi::syscall::ENOENT) => 0,
                    Err(e) => return Err(e),
                };
                let old = core::str::from_utf8(&old[..n]).map_err(|_| libfoddi::syscall::EIO)?;
                let value = value.as_str().trim();
                if names::lookup(old, mac).unwrap_or("") == value {
                    continue;
                }
                let n = names::set(old, mac, value, &mut new).ok_or(libfoddi::syscall::EINVAL)?;
                m.save(path, &new[..n])?;
            }
            Ok(())
        });
        match r {
            // The name itself stays out of the log: it is often a person's.
            Ok(()) => println!("settings: device {} saved", Mac(mac)),
            Err(e) => println!("settings: cannot save the device: error {e}"),
        }
        let key = if r.is_ok() { "settings.device.saved" } else { "settings.device.not_saved" };
        self.load_device();
        self.device.note = Some((key, r.is_err()));
    }

    pub fn draw_device(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        let Some(k) = self.devices.device() else {
            self.crumb_title(c, tr(l, "settings.device"));
            Self::card(c, CARD, State::Normal);
            let gone = tr(l, "settings.device.gone");
            f.regular14.draw(c, CARD.x + 20, CARD.y + 32, gone, color::muted());
            return;
        };
        self.crumb_title(c, fit(self.device_name(k), |t| f.medium20.width(t) <= CONTENT_W / 2));
        Self::card(c, CARD, State::Normal);
        for (i, key) in ["settings.device.name", "settings.device.group"].into_iter().enumerate() {
            let r = field_rect(i);
            f.medium14.draw_centered_v(c, CARD.x + 20, r.y, r.h, tr(l, key), color::foreground());
            let hint = if i == 0 { k.says.as_str() } else { tr(l, "settings.device.group_hint") };
            let focused = self.device.focus == i;
            let text = self.device.fields[i].as_str();
            ui::text_field(c, &f.regular14, r, text, hint, focused, true);
        }
        for (i, g) in self.groups().into_iter().enumerate() {
            let r = self.group_rect(i);
            if !g.is_empty() && r.w > 0 {
                let g = fit(g, |t| f.medium14.width(t) <= r.w - 16);
                let state = self.state(Target::DeviceGroup(i));
                ui::button(c, &f.medium14, r, g, ButtonKind::Secondary, state);
            }
        }
        let r = save_rect(self);
        let label = tr(l, "settings.device.save");
        ui::button(c, &f.medium14, r, label, ButtonKind::Primary, self.state(Target::DeviceSave));
        if let Some((key, error)) = self.device.note {
            let ink = if error { color::danger() } else { color::success() };
            let x = r.x - 14 - f.regular14.width(tr(l, key));
            f.regular14.draw_centered_v(c, x, r.y, r.h, tr(l, key), ink);
        }

        Self::card(c, FACTS, State::Normal);
        let (mut ip, mut mac) = (Text::<24>::new(), Text::<24>::new());
        let _ = write!(ip, "{}", Ipv4(k.dev.ip));
        let _ = write!(mac, "{}", Mac(k.dev.mac));
        let unknown = tr(l, "settings.device.not_said");
        let said = |s| if str::is_empty(s) { unknown } else { s };
        let facts = [
            ("settings.device.address", ip.as_str()),
            ("settings.device.mac", mac.as_str()),
            ("settings.device.maker", foddi_lan::vendor(k.dev.mac).unwrap_or(unknown)),
            ("settings.device.says", said(k.says.as_str())),
            ("settings.device.model", said(k.model.as_str())),
        ];
        for (i, (key, value)) in facts.into_iter().enumerate() {
            let y = FACTS.y + 8 + i as i32 * LIST_ROW_H;
            let row = Rect::new(FACTS.x + 20, y, FACTS.w - 40, LIST_ROW_H);
            ui::property_row(c, &f.regular14, &f.medium14, row, tr(l, key), value);
        }

        Self::card(c, PORTS, State::Normal);
        let mut head = Text::<96>::new();
        let _ = head.write_str(tr(l, "settings.device.ports"));
        if let Some(key) = k.probed.and_then(risk_key) {
            let _ = write!(head, " \u{2022} {}", tr(l, key));
        }
        f.medium14.draw(c, PORTS.x + 20, PORTS.y + 26, head.as_str(), color::foreground());
        let lines = self.device.ports.as_str();
        if lines.is_empty() {
            let key = if k.probed.is_some() {
                "settings.device.no_ports"
            } else {
                "settings.device.not_probed"
            };
            f.regular14.draw(c, PORTS.x + 20, PORTS.y + 48, tr(l, key), color::muted());
        }
        for (i, line) in lines.lines().take(PORT_LINES).enumerate() {
            let ink = if line.starts_with("risk") { color::warning() } else { color::muted() };
            let line = fit(line, |t| f.regular14.width(t) <= PORTS.w - 40);
            f.regular14.draw(c, PORTS.x + 20, PORTS.y + 48 + i as i32 * 20, line, ink);
        }
    }
}
