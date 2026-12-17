//! The Devices page (Network & internet > Devices, A5, ADR-0036): the
//! switch that allows network discovery, and the devices netd found on
//! the home network. Discovery is off until the user turns it on here.

use crate::{CONTENT_W, CONTENT_X, LIST_ROW_H, Settings, Target};
use core::fmt::Write;
use foddi_gfx::Rect;
use foddi_gfx::ui::{self, State, color};
use foddi_lan::Device;
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::net::Ipv4;
use libfoddi::println;

/// Devices listed at once (the window has room for this many).
pub const SHOWN: usize = 12;

const SWITCH_ROW: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 72);
const LIST_CARD: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, 44 + SHOWN as i32 * LIST_ROW_H + 8);

/// What the page shows, read from netd when it opens and on each event.
#[derive(Clone, Copy)]
pub struct Page {
    /// `None` without a network card.
    pub allowed: Option<bool>,
    pub total: usize,
    pub list: [Option<Device>; SHOWN],
}

impl Page {
    pub const fn new() -> Page {
        Page { allowed: None, total: 0, list: [None; SHOWN] }
    }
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
        self.devices = page;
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
        let mut count = Text::<8>::new();
        let _ = write!(count, "{}", self.devices.total);
        let mut buf = [0u8; 96];
        let title = tr_fmt(l, "settings.devices.found", count.as_str(), &mut buf);
        f.medium14.draw(c, r.x + 20, r.y + 30, title, color::foreground());
        if self.devices.total == 0 {
            let key = if allowed { "settings.devices.none" } else { "settings.devices.off" };
            f.regular14.draw(c, r.x + 20, r.y + 56, tr(l, key), color::muted());
        }
        for (i, d) in self.devices.list.iter().flatten().enumerate() {
            let row = Rect::new(r.x + 20, r.y + 40 + i as i32 * LIST_ROW_H, r.w - 40, LIST_ROW_H);
            let mut ip = Text::<24>::new();
            let _ = write!(ip, "{}", Ipv4(d.ip));
            let mut value = Text::<96>::new();
            let maker = foddi_lan::vendor(d.mac).unwrap_or(tr(l, "settings.devices.unknown"));
            let m = d.mac;
            let _ = write!(
                value,
                "{maker} \u{2022} {:02x}:{:02x}:{:02x}:{:02x}:{:02x}:{:02x}",
                m[0], m[1], m[2], m[3], m[4], m[5]
            );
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
