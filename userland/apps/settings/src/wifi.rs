//! The Wi-Fi page (Network > Wi-Fi, ADR-0097): the switch, the networks
//! around with their signal, and a card to join, leave or forget the one
//! that is selected. The work is done by `wifid` (`libfoddi::wifi`).
//!
//! The log says what the page did, never which network it was: names of
//! networks can tell where somebody lives. The password is wiped as soon
//! as it was handed over, and when the page or the selection changes.

use crate::{CONTENT_W, CONTENT_X, Page, ROW_H, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State as Look, color};
use foddi_gfx::{Canvas, Rect, icon, icons};
use foddi_locale::{Text, tr, tr_dyn};
use foddi_wifi::ie::Security;
use libfoddi::display::{Display, key};
use libfoddi::ipc::{self, Handle};
use libfoddi::println;
use libfoddi::syscall::uptime_ms;
use libfoddi::wifi::{CardState, FAILURE_NOT_FOUND, Network, State, Status, Wifi};

/// wifid's endpoint, and where the buffer shared with it is mapped.
const WIFID: Handle = 14;
const WIFI_BUF: u64 = 0x2600_0000;
/// The display notification's bit for the timer that follows the page.
pub const WIFI_TICK: u64 = 1 << 8;
const TICK_MS: u64 = 500;
/// While the page is open the list is kept fresh.
const SCAN_MS: u64 = 10_000;

/// The row of the Network page that opens this page. The rows below move
/// down by [`SHIFT`] when there is a Wi-Fi card.
pub const ROW: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, ROW_H);
pub const SHIFT: i32 = ROW_H + 12;

const SWITCH: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 72);
const LIST: Rect = Rect::new(CONTENT_X, 164, CONTENT_W, 44 + SHOWN as i32 * NET_H + 8);
const NET_H: i32 = 40;
const SHOWN: usize = 7;
const MAX: usize = 32;
const JOIN: Rect = Rect::new(CONTENT_X, LIST.y + LIST.h + 12, CONTENT_W, 102);
const FIELD: Rect = Rect::new(CONTENT_X + 20, JOIN.y + 50, 320, 34);

const PASSWORD_MAX: usize = 64;

/// What the page's controls do.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Action {
    /// The row of the Network page.
    Open,
    Switch,
    /// Selects a row of the list.
    Pick(usize),
    Field,
    Join,
    Leave,
    Forget,
}

pub struct Wireless {
    server: Option<Wifi>,
    /// `None` until wifid answered.
    pub status: Option<Status>,
    list: [Network; MAX],
    count: usize,
    scroll: usize,
    picked: Option<Network>,
    password: Text<PASSWORD_MAX>,
    next_scan: u64,
}

impl Wireless {
    pub const fn new() -> Wireless {
        const NONE: Network = Network {
            ssid: [0; 32],
            ssid_len: 0,
            signal: 0,
            channel: 0,
            security: 0,
            saved: false,
            connected: false,
        };
        Wireless {
            server: None,
            status: None,
            list: [NONE; MAX],
            count: 0,
            scroll: 0,
            picked: None,
            password: Text::new(),
            next_scan: 0,
        }
    }

    /// There is a card, even one that is not ready.
    pub fn present(&self) -> bool {
        self.status.is_some_and(|s| s.card != CardState::None)
    }

    fn on(&self) -> bool {
        self.status.is_some_and(|s| s.card == CardState::Ready && s.state != State::Off)
    }

    fn shown(&self) -> &[Network] {
        let end = (self.scroll + SHOWN).min(self.count);
        &self.list[self.scroll.min(end)..end]
    }

    fn pick(&mut self, n: Option<Network>) {
        self.password.wipe();
        self.picked = n;
    }

    /// Leaving the page forgets a password that was typed.
    pub fn close(&mut self) {
        self.pick(None);
    }

    /// Whether the selected network waits for a password: a protected one
    /// that is not saved, or whose saved password was not accepted.
    fn asks_password(&self) -> bool {
        self.picked.is_some_and(|n| {
            let refused = self.status.is_some_and(|s| {
                s.state == State::Failed && s.failure == 1 && s.network.ssid() == n.ssid()
            });
            Security::from_u8(n.security).needs_password() && (!n.saved || refused)
        })
    }

    pub fn refresh(&mut self) -> bool {
        if self.server.is_none() {
            self.server = Wifi::connect(WIFID, WIFI_BUF).ok();
        }
        let Some(w) = &mut self.server else { return false };
        let before = (self.status, self.count, self.list);
        self.status = w.status().ok();
        self.count = w.networks(&mut self.list).unwrap_or(0);
        self.list[self.count..].fill(Network::default());
        self.scroll = self.scroll.min(self.count.saturating_sub(SHOWN));
        // The selection follows its network: saved and connected change.
        if let Some(p) = self.picked
            && let Some(n) = self.list[..self.count]
                .iter()
                .find(|n| n.ssid() == p.ssid() && n.security == p.security)
        {
            self.picked = Some(*n);
        }
        before != (self.status, self.count, self.list)
    }
}

/// A network's name as text: names are bytes, usually UTF-8. Control
/// characters could play tricks with the page, so they are not shown.
fn name(n: &Network) -> Text<96> {
    let mut t = Text::new();
    for chunk in n.ssid().utf8_chunks() {
        for c in chunk.valid().chars() {
            let _ = t.write_char(if c.is_control() { '\u{b7}' } else { c });
        }
        if !chunk.invalid().is_empty() {
            let _ = t.write_char('\u{b7}');
        }
    }
    t
}

fn security_key(n: &Network) -> &'static str {
    match Security::from_u8(n.security) {
        Security::Open => "settings.wifi.open",
        Security::Wpa2 => "settings.wifi.wpa2",
        Security::Wpa2Wpa3 | Security::Wpa3 => "settings.wifi.wpa3",
        Security::Outdated => "settings.wifi.outdated",
        Security::Enterprise => "settings.wifi.enterprise",
        Security::Unsupported => "settings.wifi.unsupported",
    }
}

fn failure_key(code: u8) -> &'static str {
    match code {
        1 => "settings.wifi.fail.password",
        3 => "settings.wifi.fail.refused",
        4 | 5 => "settings.wifi.fail.security",
        FAILURE_NOT_FOUND => "settings.wifi.fail.not_found",
        _ => "settings.wifi.fail.no_answer",
    }
}

/// The line under "Wi-Fi": what it is doing.
fn state_key(s: Option<Status>) -> &'static str {
    let Some(s) = s else { return "settings.wifi.no_card" };
    match (s.card, s.state) {
        (CardState::None, _) => "settings.wifi.no_card",
        (CardState::Starting, _) => "settings.wifi.starting",
        (CardState::NoFirmware, _) => "settings.wifi.no_firmware",
        (CardState::Broken, _) => "settings.wifi.broken",
        (_, State::Off) => "settings.wifi.off",
        (_, State::Idle) => "settings.wifi.idle",
        (_, State::Joining) => "settings.wifi.joining",
        (_, State::Connected) => "settings.wifi.connected",
        (_, State::Failed) => failure_key(s.failure),
    }
}

/// Four bars, as many of them strong as the signal.
fn bars(c: &mut Canvas, x: i32, y: i32, signal: i8) {
    let level = match signal {
        -55..=i8::MAX => 4,
        -67..-55 => 3,
        -78..-67 => 2,
        _ => 1,
    };
    for i in 0..4 {
        let h = 5 + 4 * i;
        let col = if i < level { color::foreground() } else { color::separator() };
        c.fill_round_rect(Rect::new(x + 6 * i, y + 17 - h, 4, h), 1, col);
    }
}

fn row_rect(i: usize) -> Rect {
    Rect::new(LIST.x + 8, LIST.y + 44 + i as i32 * NET_H, LIST.w - 16, NET_H)
}

impl Settings<'_> {
    /// The two buttons of the card for the selected network, from the
    /// right: the main one, then "Forget" for a saved one.
    fn wifi_buttons(&self) -> [Option<(Rect, Action, &'static str)>; 2] {
        let Some(n) = self.wifi.picked else { return [None; 2] };
        let button = |right: i32, a, key| {
            let w = ui::button_width(&self.f.medium14, tr(self.lang, key));
            (Rect::new(right - w, FIELD.y, w, FIELD.h), a, key)
        };
        let right = JOIN.right() - 20;
        let main = if n.connected {
            Some(button(right, Action::Leave, "settings.wifi.disconnect"))
        } else if Security::from_u8(n.security).supported() {
            Some(button(right, Action::Join, "settings.wifi.connect"))
        } else {
            None
        };
        let right = main.map_or(right, |(r, ..)| r.x - 10);
        [main, n.saved.then(|| button(right, Action::Forget, "settings.wifi.forget"))]
    }

    pub fn wifi_target(&self, x: i32, y: i32) -> Option<Target> {
        let w = &self.wifi;
        if SWITCH.contains(x, y) && w.status.is_some_and(|s| s.card == CardState::Ready) {
            return Some(Target::Wifi(Action::Switch));
        }
        if !w.on() {
            return None;
        }
        if let Some(i) = (0..w.shown().len()).find(|&i| row_rect(i).contains(x, y)) {
            return Some(Target::Wifi(Action::Pick(w.scroll + i)));
        }
        for (r, a, _) in self.wifi_buttons().into_iter().flatten() {
            if r.contains(x, y) {
                return Some(Target::Wifi(a));
            }
        }
        (w.asks_password() && FIELD.contains(x, y)).then_some(Target::Wifi(Action::Field))
    }

    /// The row of the Network page.
    pub fn draw_wifi_row(&self, c: &mut Canvas) {
        let (f, l, r) = (self.f, self.lang, ROW);
        Self::card(c, r, self.state(Target::Wifi(Action::Open)));
        let glyph = if self.wifi.on() { icons::WIFI } else { icons::WIFI_OFF };
        self.icon(c, r.x + 18, r.y + 16, glyph, true);
        f.medium14.draw(c, r.x + 66, r.y + 28, tr(l, "settings.wifi"), color::foreground());
        let s = self.wifi.status;
        if let Some(n) = s.filter(|s| s.state == State::Connected).map(|s| s.network) {
            f.regular14.draw(c, r.x + 66, r.y + 48, name(&n).as_str(), color::muted());
        } else {
            f.regular14.draw(c, r.x + 66, r.y + 48, tr_dyn(l, state_key(s)), color::muted());
        }
        ui::chevron(c, r.right() - 28, r.y + r.h / 2 - 5, color::muted());
    }

    pub fn draw_wifi(&self, c: &mut Canvas) {
        let (f, l, w) = (self.f, self.lang, &self.wifi);
        self.crumb_title(c, tr(l, "settings.wifi"));
        Self::card(c, SWITCH, Look::Normal);
        let state = state_key(w.status);
        self.toggle_row(
            c,
            SWITCH,
            "settings.wifi",
            state,
            w.on(),
            Target::Wifi(Action::Switch),
            true,
        );
        if !w.on() {
            return;
        }
        Self::card(c, LIST, Look::Normal);
        let title = tr(l, "settings.wifi.networks");
        f.medium14.draw(c, LIST.x + 20, LIST.y + 28, title, color::foreground());
        if w.status.is_some_and(|s| s.scanning) {
            let t = tr(l, "settings.wifi.scanning");
            let x = LIST.right() - 20 - f.regular14.width(t);
            f.regular14.draw(c, x, LIST.y + 28, t, color::muted());
        }
        if w.count == 0 {
            let none = tr(l, "settings.wifi.none");
            f.regular14.draw(c, LIST.x + 20, LIST.y + 62, none, color::muted());
        }
        for (i, n) in w.shown().iter().enumerate() {
            let r = row_rect(i);
            let picked = w.picked.is_some_and(|p| p.ssid() == n.ssid() && p.security == n.security);
            if picked {
                c.fill_round_rect(r, 8, color::brand_soft());
            } else if self.hover == Some(Target::Wifi(Action::Pick(w.scroll + i))) {
                c.fill_round_rect(r, 8, color::control_hover());
            }
            bars(c, r.x + 14, r.y + (r.h - 17) / 2, n.signal);
            // What it is, at the right; the name gets the rest.
            let mut about = Text::<96>::new();
            if n.connected {
                let _ = write!(about, "{} \u{2022} ", tr(l, "settings.net.connected"));
            } else if n.saved {
                let _ = write!(about, "{} \u{2022} ", tr(l, "settings.wifi.saved"));
            }
            let _ = about.write_str(tr_dyn(l, security_key(n)));
            let x = r.right() - 14 - f.regular14.width(about.as_str());
            f.regular14.draw_centered_v(c, x, r.y, r.h, about.as_str(), color::muted());
            let old = c.set_clip(Rect::new(r.x, r.y, x - 12 - r.x, r.h).intersect(&c.clip()));
            let font = if n.connected { &f.medium14 } else { &f.regular14 };
            font.draw_centered_v(c, r.x + 50, r.y, r.h, name(n).as_str(), color::foreground());
            c.set_clip(old);
        }
        // More above or below.
        if w.count > SHOWN {
            let track = Rect::new(LIST.right() - 6, LIST.y + 44, 3, SHOWN as i32 * NET_H);
            let h = track.h * SHOWN as i32 / w.count as i32;
            let y = track.y + track.h * w.scroll as i32 / w.count as i32;
            c.fill_round_rect(Rect::new(track.x, y, 3, h), 1, color::muted());
        }
        self.draw_picked(c);
    }

    /// The card of the selected network.
    fn draw_picked(&self, c: &mut Canvas) {
        let (f, l, w) = (self.f, self.lang, &self.wifi);
        let Some(n) = w.picked else {
            let hint = tr(l, "settings.wifi.hint");
            f.regular14.draw(c, JOIN.x + 4, JOIN.y + 16, hint, color::muted());
            return;
        };
        Self::card(c, JOIN, Look::Normal);
        icon::draw(c, icons::WIFI, JOIN.x + 20, JOIN.y + 14, 20, color::nav_active_text());
        let old = c.set_clip(JOIN.inset(12).intersect(&c.clip()));
        let title = name(&n);
        let x = f.medium14.draw(c, JOIN.x + 50, JOIN.y + 30, title.as_str(), color::foreground());
        // What went wrong with this one, or what to know before joining.
        let s = w.status.filter(|s| s.network.ssid() == n.ssid());
        let note = match s.map(|s| (s.state, s.failure)) {
            Some((State::Failed, why)) => Some((failure_key(why), true)),
            Some((State::Joining, _)) => Some(("settings.wifi.joining", false)),
            _ if !Security::from_u8(n.security).supported() => {
                Some(("settings.wifi.cannot", false))
            }
            _ if n.security == Security::Open as u8 && !n.connected => {
                Some(("settings.wifi.open.note", false))
            }
            _ => None,
        };
        if let Some((key, bad)) = note {
            let tint = if bad { color::danger() } else { color::muted() };
            f.regular14.draw(c, x + 14, JOIN.y + 30, tr_dyn(l, key), tint);
        }
        c.set_clip(old);
        if w.asks_password() {
            let mut dots = Text::<{ 3 * PASSWORD_MAX }>::new();
            for _ in 0..w.password.as_str().len() {
                let _ = dots.write_char('\u{2022}');
            }
            let hint = tr(l, "settings.wifi.password");
            ui::text_field(c, &f.regular14, FIELD, dots.as_str(), hint, true, true);
        } else if !w.status.is_some_and(|s| s.persistent) {
            let t = tr(l, "settings.wifi.until_restart");
            f.regular14.draw_centered_v(c, FIELD.x, FIELD.y, FIELD.h, t, color::muted());
        }
        for (i, (r, a, key)) in self.wifi_buttons().into_iter().flatten().enumerate() {
            let kind = if i == 0 && a == Action::Join {
                ButtonKind::Primary
            } else {
                ButtonKind::Secondary
            };
            let look = self.state(Target::Wifi(a));
            ui::button(c, &f.medium14, r, tr_dyn(l, key), kind, look);
        }
    }

    pub fn wifi_key(&mut self, k: u32) -> bool {
        let w = &mut self.wifi;
        if self.page != Page::Wifi || w.picked.is_none() {
            return false;
        }
        if k == key::ENTER {
            self.wifi_activate(Action::Join);
            return true;
        }
        if !w.asks_password() {
            return false;
        }
        if k == key::BACKSPACE {
            let mut shorter = Text::<PASSWORD_MAX>::new();
            let s = w.password.as_str();
            let Some(end) = s.len().checked_sub(1) else { return false };
            let _ = shorter.write_str(&s[..end]);
            w.password.wipe();
            core::mem::swap(&mut w.password, &mut shorter);
            return true;
        }
        // Passphrases are printable ASCII, spaces included.
        match char::from_u32(k).filter(|c| (' '..='~').contains(c)) {
            Some(ch) => w.password.write_char(ch).is_ok(),
            None => false,
        }
    }

    pub fn wifi_scroll(&mut self, lines: i32) -> bool {
        let w = &mut self.wifi;
        let last = w.count.saturating_sub(SHOWN) as i32;
        let to = (w.scroll as i32 + lines).clamp(0, last) as usize;
        let moved = to != w.scroll;
        w.scroll = to;
        moved
    }

    pub fn wifi_activate(&mut self, a: Action) {
        if a == Action::Open {
            return self.open(Page::Wifi);
        }
        let w = &mut self.wifi;
        if let Action::Pick(i) = a {
            let n = w.list[..w.count].get(i).copied();
            return w.pick(n);
        }
        let asks = w.asks_password();
        let (Some(server), status) = (&mut w.server, w.status) else { return };
        let picked = w.picked;
        let result = match (a, picked) {
            (Action::Switch, _) => server.set_on(status.is_some_and(|s| s.state == State::Off)),
            // Eight characters at least, for WPA2 and WPA3 alike.
            (Action::Join, Some(n)) if !n.connected && !(asks && w.password.as_str().len() < 8) => {
                let password = if asks { w.password.as_str() } else { "" };
                let r = server.join(n.ssid(), password.as_bytes(), true);
                w.password.wipe();
                r
            }
            (Action::Leave, _) => server.leave(),
            (Action::Forget, Some(n)) => server.forget(n.ssid()),
            _ => return,
        };
        match result {
            Ok(()) => println!("settings: wifi: {a:?} ok"),
            Err(e) => println!("settings: wifi: {a:?} failed: error {e}"),
        }
        w.refresh();
    }

    /// Follows wifid while the page is open; true when something changed.
    pub fn wifi_tick(&mut self, d: &Display) -> bool {
        let now = uptime_ms();
        let w = &mut self.wifi;
        if now >= w.next_scan
            && w.on()
            && let Some(server) = &mut w.server
        {
            let _ = server.scan();
            w.next_scan = now + SCAN_MS;
        }
        let _ = ipc::notify_after(d.notification, WIFI_TICK, TICK_MS);
        w.refresh()
    }
}
