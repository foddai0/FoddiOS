//! Settings > Date & time: the date and time page and the time zone
//! list (ADR-0045). The clock is set from internet time servers by the
//! time service (`timed`); this page shows when it last did, lets the
//! user sync now, turn the automatic time off, pick the server and the
//! time zone.

use core::fmt::Write;

use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::time::{self, ZONES, Zone};
use foddi_locale::{Text, tr, tr_dyn, tr_fmt};
use libfoddi::println;
use libfoddi::timesvc::{SERVER_MAX, State as TimeState, Status};

use crate::{CONTENT_W, CONTENT_X, Page, Settings, Target};

/// The clock card, the automatic switch, the server card and the zone row.
pub const CLOCK_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 112);
const SYNC_BUTTON: Rect = Rect::new(CONTENT_X + CONTENT_W - 20 - 140, 80 + 39, 140, 34);
pub const AUTO_ROW: Rect = Rect::new(CONTENT_X, 204, CONTENT_W, 72);
const SERVER_CARD: Rect = Rect::new(CONTENT_X, 288, CONTENT_W, 116);
const SERVER_SEG: Rect = Rect::new(CONTENT_X + 20, 288 + 62, CONTENT_W - 40, 34);
pub const ZONE_ROW: Rect = Rect::new(CONTENT_X, 416, CONTENT_W, 64);
/// Servers offered (any other name can be put in `FoddiOS/time.conf`).
/// The first is the default, which falls back to `time.google.com` when
/// it does not answer; the others are the user's choice (ADR-0046).
/// Cloudflare and INRiM step leap seconds, Google smears them; one
/// server is used at a time.
pub const SERVERS: [&str; 4] =
    ["time.cloudflare.com", "time.google.com", "ntp1.inrim.it", "time.windows.com"];
/// The time zone list.
const LIST: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 520);
const LIST_ROW_H: i32 = 36;
pub const LIST_ROWS: usize = 14;

/// What the page knows about the time service.
#[derive(Clone, Copy)]
pub struct TimeInfo {
    pub status: Status,
    pub server: [u8; SERVER_MAX],
    pub server_len: usize,
}

impl TimeInfo {
    pub fn server(&self) -> &str {
        core::str::from_utf8(&self.server[..self.server_len]).unwrap_or("")
    }
}

fn zone_label(lang: foddi_locale::Lang, z: &Zone, out: &mut Text<64>) {
    let mut off = Text::<12>::new();
    z.offset_text(&mut off);
    let _ = write!(out, "({}) {}", off.as_str(), tr_dyn(lang, z.city));
}

fn server_seg(i: usize) -> Rect {
    let w = SERVER_SEG.w / SERVERS.len() as i32;
    Rect::new(SERVER_SEG.x + i as i32 * w, SERVER_SEG.y, w, SERVER_SEG.h)
}

fn list_row(i: usize) -> Rect {
    Rect::new(LIST.x + 8, LIST.y + 8 + i as i32 * LIST_ROW_H, LIST.w - 16, LIST_ROW_H)
}

impl Settings<'_> {
    /// Asks `timed` for its status and server.
    pub fn load_time(&mut self) {
        let Some(ts) = self.time.as_ref() else {
            self.time_info = None;
            return;
        };
        let mut server = [0u8; SERVER_MAX];
        let info = ts.status().and_then(|status| {
            let n = ts.server(&mut server)?;
            Ok(TimeInfo { status, server, server_len: n })
        });
        let error = info.err();
        self.time_info = info.ok();
        match &self.time_info {
            Some(i) => println!(
                "settings: time: {:?}, server {}, zone {}",
                i.status.state,
                i.server(),
                Zone::from_id(i.status.zone).name
            ),
            None => {
                println!("settings: the time service did not answer (error {})", error.unwrap_or(0))
            }
        }
    }

    pub fn datetime_target(&self, x: i32, y: i32) -> Option<Target> {
        let info = self.time_info?;
        if info.status.auto && SYNC_BUTTON.contains(x, y) {
            return Some(Target::SyncNow);
        }
        if AUTO_ROW.contains(x, y) {
            return Some(Target::AutoTime);
        }
        if info.status.auto
            && let Some(i) = (0..SERVERS.len()).find(|&i| server_seg(i).contains(x, y))
        {
            return Some(Target::Server(i));
        }
        ZONE_ROW.contains(x, y).then_some(Target::ZoneRow)
    }

    pub fn zones_target(&self, x: i32, y: i32) -> Option<Target> {
        if self.crumb_rect().contains(x, y) {
            return Some(Target::Crumb);
        }
        (0..LIST_ROWS)
            .find(|&i| list_row(i).contains(x, y))
            .map(|i| i + self.zone_scroll)
            .filter(|&i| i < ZONES.len())
            .map(Target::Zone)
    }

    pub fn draw_datetime(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.title(c, tr(l, "settings.nav.time"));
        let Some(info) = self.time_info else {
            let r = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
            self.head(c, r, icons::CLOCK, tr(l, "time.title"), tr(l, "time.unavailable"));
            return;
        };
        let s = info.status;
        let zone = Zone::from_id(s.zone);
        let now = time::local(s.zone, libfoddi::syscall::time_now_ms());

        // The clock: time, date and zone, then how it was set.
        let r = CLOCK_CARD;
        Self::card(c, r, State::Normal);
        let mut hm = Text::<8>::new();
        let _ = write!(hm, "{:02}:{:02}", now.hour, now.minute);
        f.medium28.draw(c, r.x + 20, r.y + 44, hm.as_str(), color::foreground());
        let days = time::days_from_civil(now.year, now.month, now.day);
        let mut dkey = Text::<16>::new();
        let _ = write!(dkey, "day.full.{}", time::weekday(days));
        let mut mkey = Text::<16>::new();
        let _ = write!(mkey, "month.full.{}", now.month);
        let mut date = Text::<64>::new();
        let _ = write!(
            date,
            "{} {} {} {}",
            tr_dyn(l, dkey.as_str()),
            now.day,
            tr_dyn(l, mkey.as_str()),
            now.year
        );
        let hw = f.medium28.width(hm.as_str());
        f.medium14.draw(c, r.x + 36 + hw, r.y + 26, date.as_str(), color::foreground());
        let mut zl = Text::<64>::new();
        zone_label(l, &zone, &mut zl);
        f.regular14.draw(c, r.x + 36 + hw, r.y + 46, zl.as_str(), color::muted());
        let (glyph, tint) = match s.state {
            TimeState::Synced => (icons::CIRCLE_CHECK, color::success()),
            TimeState::Failed => (icons::CIRCLE_ALERT, color::warning()),
            _ => (icons::INFO, color::muted()),
        };
        icon::draw(c, glyph, r.x + 20, r.y + 74, 16, tint);
        let mut line = [0u8; 128];
        let mut synced = Text::<128>::new();
        let text = match s.state {
            TimeState::Synced => {
                let at = time::local(s.zone, s.synced_ms);
                let head = tr_fmt(l, "time.synced", info.server(), &mut line);
                let _ = write!(synced, "{head} {:02}:{:02}", at.hour, at.minute);
                synced.as_str()
            }
            TimeState::Failed => tr_fmt(l, "time.failed", info.server(), &mut line),
            TimeState::NoNetwork => tr(l, "time.no_network"),
            TimeState::Waiting => tr(l, "time.waiting"),
            TimeState::Manual => tr(l, "time.manual"),
        };
        f.regular14.draw(c, r.x + 44, r.y + 87, text, color::muted());
        if s.auto {
            let label = if self.syncing { "time.syncing" } else { "time.sync_now" };
            ui::button(
                c,
                &f.medium14,
                SYNC_BUTTON,
                tr(l, label),
                ButtonKind::Secondary,
                self.state(Target::SyncNow),
            );
        }

        // Set automatically.
        Self::card(c, AUTO_ROW, State::Normal);
        self.toggle_row(
            c,
            AUTO_ROW,
            "time.auto",
            "time.auto.desc",
            s.auto,
            Target::AutoTime,
            false,
        );

        // The time server.
        let r = SERVER_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 28, tr(l, "time.server"), color::foreground());
        f.regular14.draw(c, r.x + 20, r.y + 48, tr(l, "time.server.desc"), color::muted());
        let chosen = SERVERS.iter().position(|n| *n == info.server());
        if s.auto {
            let hover = match self.hover {
                Some(Target::Server(i)) => Some(i),
                _ => None,
            };
            ui::segmented(c, &f.medium14, SERVER_SEG, SERVERS, chosen.unwrap_or(usize::MAX), hover);
        } else {
            let off = tr(l, "time.server.off");
            f.regular14.draw_centered_v(
                c,
                SERVER_SEG.x,
                SERVER_SEG.y,
                SERVER_SEG.h,
                off,
                color::muted(),
            );
        }
        if chosen.is_none() && s.auto {
            // A name from the settings file: shown above the choices.
            let name = info.server();
            let w = f.regular14.width(name);
            f.regular14.draw(c, r.right() - 20 - w, r.y + 28, name, color::nav_active_text());
        }

        // The time zone (opens the list).
        let r = ZONE_ROW;
        Self::card(c, r, self.state(Target::ZoneRow));
        self.icon(c, r.x + 18, r.y + 16, icons::GLOBE, true);
        f.medium14.draw(c, r.x + 66, r.y + 28, tr(l, "time.zone"), color::foreground());
        f.regular14.draw(c, r.x + 66, r.y + 48, zl.as_str(), color::muted());
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
    }

    pub fn draw_zones(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "time.zone"));
        let current = self.time_info.map_or(0, |i| i.status.zone);
        let current = Zone::from_id(current).id();
        Self::card(c, LIST, State::Normal);
        for i in 0..LIST_ROWS {
            let k = i + self.zone_scroll;
            let Some(z) = ZONES.get(k) else { break };
            let r = list_row(i);
            let selected = z.id() == current;
            if selected {
                c.fill_round_rect(r, 6, color::nav_active());
            } else if self.hover == Some(Target::Zone(k)) {
                c.fill_round_rect(r, 6, color::nav_hover());
            }
            let mut label = Text::<64>::new();
            zone_label(l, z, &mut label);
            let tint = if selected { color::nav_active_text() } else { color::foreground() };
            f.regular14.draw_centered_v(c, r.x + 14, r.y, r.h, label.as_str(), tint);
            let w = f.regular14.width(z.name);
            f.regular14.draw_centered_v(c, r.right() - 14 - w, r.y, r.h, z.name, color::muted());
        }
        // Scroll position.
        let track = Rect::new(LIST.right() - 6, LIST.y + 10, 3, LIST.h - 20);
        let thumb_h = track.h * LIST_ROWS as i32 / ZONES.len() as i32;
        let max = (ZONES.len() - LIST_ROWS) as i32;
        let y = track.y + (track.h - thumb_h) * self.zone_scroll as i32 / max.max(1);
        c.fill_round_rect(Rect::new(track.x, y, track.w, thumb_h), 1, color::muted());
    }

    /// Wheel on the zone list.
    pub fn scroll_zones(&mut self, delta: i32) -> bool {
        let max = ZONES.len() - LIST_ROWS;
        let to = (self.zone_scroll as i32 + 3 * delta).clamp(0, max as i32) as usize;
        core::mem::replace(&mut self.zone_scroll, to) != to
    }

    /// Opening the zone list: the chosen zone in view.
    pub fn show_zone(&mut self) {
        let current = Zone::from_id(self.time_info.map_or(0, |i| i.status.zone)).id() as usize;
        let max = ZONES.len() - LIST_ROWS;
        self.zone_scroll = current.saturating_sub(1 + LIST_ROWS / 2).min(max);
    }

    /// Asks the time service to sync now (after the page said so).
    pub fn sync_now(&mut self) {
        self.syncing = false;
        let Some(ts) = self.time.as_ref() else { return };
        println!("settings: time: sync now");
        if let Err(e) = ts.sync() {
            println!("settings: time: error {e}");
        }
        self.load_time();
    }

    pub fn time_activate(&mut self, t: Target) {
        let Some(ts) = self.time.as_ref() else { return };
        let result = match t {
            Target::SyncNow => {
                // The page shows "Syncing..." first; `sync_now` asks.
                self.syncing = true;
                return;
            }
            Target::AutoTime => {
                let on = !self.time_info.is_some_and(|i| i.status.auto);
                println!("settings: time: automatic {}", if on { "on" } else { "off" });
                ts.set_auto(on)
            }
            Target::Server(i) => {
                println!("settings: time: server {}", SERVERS[i]);
                ts.set_server(SERVERS[i])
            }
            Target::Zone(k) => {
                println!("settings: time: zone {}", ZONES[k].name);
                let r = ts.set_zone(ZONES[k].id());
                self.page = Page::Section(crate::NAV_TIME);
                r
            }
            _ => return,
        };
        if let Err(e) = result {
            println!("settings: time: error {e}");
        }
        self.load_time();
    }
}
