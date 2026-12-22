//! Network > Remote desktop (ADR-0063, `docs/abi/frd.md`): the switch of
//! FoddiOS Remote Desktop, where to connect and the fingerprint to compare
//! the first time, who is connected with a button to end the session, and
//! whether the clipboard is shared.
//!
//! The switch and the server's status are files on the disk
//! (`libfoddi::remote`): the server follows the switch within a second,
//! and the page reads the status again once a second while it is open.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr, tr_fmt};
use libfoddi::fs::Mount;
use libfoddi::net::Ipv4;
use libfoddi::println;
use libfoddi::remote::{self, State as Server, Status};

/// The display notification's bit for the timer that reads the status
/// again.
pub const TICK: u64 = 1 << 10;
/// How often the status is read while the page is open.
pub const TICK_MS: u64 = 1000;

const SWITCH_CARD: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 76);
const ROW_H: i32 = 34;
/// Two rows, the fingerprint's two lines and the note under them.
const INFO_CARD: Rect = Rect::new(CONTENT_X, 168, CONTENT_W, 40 + 2 * ROW_H + 50 + 36);
const WHO_CARD: Rect = Rect::new(CONTENT_X, INFO_CARD.y + INFO_CARD.h + 12, CONTENT_W, 76);
const CLIP_CARD: Rect = Rect::new(CONTENT_X, WHO_CARD.y + WHO_CARD.h + 12, CONTENT_W, 76);

/// What can be clicked on the page.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Part {
    Switch,
    Disconnect,
    Clipboard,
}

pub struct Page {
    /// The switch as it is on the disk.
    pub on: bool,
    /// Whether the clipboard is shared with remote clients.
    pub clipboard: bool,
    /// What the server last said; `None` when it has said nothing.
    pub status: Option<Status>,
    /// A timer for the next read is running.
    pub armed: bool,
}

impl Page {
    pub const fn new() -> Page {
        Page { on: false, clipboard: true, status: None, armed: false }
    }

    /// Reads the switches and the status. `true` when something changed.
    pub fn reload(&mut self, disk: Option<&mut Mount>) -> bool {
        let before = (self.on, self.clipboard, self.status);
        match disk {
            Some(m) => {
                self.on = remote::enabled(m);
                self.clipboard = remote::clipboard(m);
                self.status = Status::read(m);
            }
            None => {
                self.on = false;
                self.status = None;
            }
        }
        before != (self.on, self.clipboard, self.status)
    }

    /// The server's state as far as the page can tell.
    fn server(&self) -> Server {
        match (self.on, self.status) {
            (true, Some(s)) => s.state,
            _ => Server::Off,
        }
    }

    /// Says what the page shows (the boot tests look for it).
    pub fn report(&self) {
        let state = match (self.on, self.server()) {
            (false, _) => "off",
            (true, Server::Listening) => "listening",
            (true, Server::NoNetwork) => "no network",
            (true, Server::Off) => "starting",
        };
        let who = match self.status.and_then(|s| s.client) {
            Some(_) if self.server() == Server::Listening => "someone connected",
            _ => "nobody connected",
        };
        let clip = if self.clipboard { "shared" } else { "not shared" };
        println!("settings: remote desktop: {state}, {who}, clipboard {clip}");
    }
}

/// The Disconnect button of the "who is connected" card.
fn disconnect_rect(s: &Settings) -> Rect {
    let w = ui::button_width(&s.f.medium14, tr(s.lang, "settings.frd.disconnect"));
    Rect::new(WHO_CARD.right() - 20 - w, WHO_CARD.y + (WHO_CARD.h - 34) / 2, w, 34)
}

/// A fingerprint's half (32 hex digits) in groups of four, as the clients
/// show it.
fn grouped(half: &[u8]) -> Text<48> {
    let mut t = Text::new();
    for (i, group) in half.chunks(4).enumerate() {
        if i > 0 {
            let _ = t.write_str(" ");
        }
        let _ = t.write_str(core::str::from_utf8(group).unwrap_or(""));
    }
    t
}

impl Settings<'_> {
    pub fn frd_target(&self, x: i32, y: i32) -> Option<Target> {
        if SWITCH_CARD.contains(x, y) {
            return Some(Target::Frd(Part::Switch));
        }
        if CLIP_CARD.contains(x, y) {
            return Some(Target::Frd(Part::Clipboard));
        }
        let connected = self.frd.status.is_some_and(|s| s.client.is_some());
        (connected
            && self.frd.server() == Server::Listening
            && disconnect_rect(self).contains(x, y))
        .then_some(Target::Frd(Part::Disconnect))
    }

    pub fn frd_click(&mut self, part: Part) {
        let Some(m) = self.sharing_disk.as_mut() else {
            println!("settings: remote desktop: no disk");
            return;
        };
        match part {
            Part::Switch => {
                let on = !self.frd.on;
                match remote::set(m, on) {
                    Ok(()) => {
                        println!("settings: remote desktop {}", if on { "on" } else { "off" })
                    }
                    Err(e) => println!("settings: cannot change remote desktop: error {e}"),
                }
            }
            Part::Clipboard => {
                let on = !self.frd.clipboard;
                match remote::set_clipboard(m, on) {
                    Ok(()) => println!(
                        "settings: remote desktop: clipboard {}",
                        if on { "shared" } else { "not shared" }
                    ),
                    Err(e) => println!("settings: cannot change the clipboard switch: error {e}"),
                }
            }
            Part::Disconnect => match remote::disconnect(m) {
                Ok(()) => println!("settings: remote desktop: asked to disconnect"),
                Err(e) => println!("settings: cannot ask to disconnect: error {e}"),
            },
        }
        self.frd.reload(self.sharing_disk.as_mut());
    }

    pub fn draw_frd(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.frd"));
        let page = &self.frd;
        let server = page.server();

        // The switch.
        let r = SWITCH_CARD;
        Self::card(c, r, self.state(Target::Frd(Part::Switch)));
        self.icon(c, r.x + 18, r.y + 22, icons::MONITOR, page.on);
        f.medium14.draw(c, r.x + 66, r.y + 34, tr(l, "settings.frd"), color::foreground());
        let key = match (page.on, server) {
            (false, _) => "settings.frd.off",
            (true, Server::Listening) => "settings.frd.on",
            (true, Server::NoNetwork) => "settings.frd.no_network",
            (true, Server::Off) => "settings.frd.starting",
        };
        f.regular14.draw(c, r.x + 66, r.y + 54, tr(l, key), color::muted());
        let (tx, ty) = Self::toggle_at(r);
        ui::toggle(c, tx, ty, page.on, self.state(Target::Frd(Part::Switch)));

        // Where to connect, and the fingerprint to compare the first time.
        let r = INFO_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 30, tr(l, "settings.frd.connect"), color::foreground());
        let row = |i: i32| Rect::new(r.x + 20, r.y + 40 + i * ROW_H, r.w - 40, ROW_H);
        match page.status.filter(|_| server == Server::Listening) {
            Some(s) => {
                let mut address = Text::<32>::new();
                let _ = write!(address, "{}", Ipv4(s.address));
                let mut port = Text::<8>::new();
                let _ = write!(port, "{}", s.port);
                let (bold, plain) = (&f.medium14, &f.regular14);
                let label = tr(l, "settings.frd.address");
                ui::property_row(c, plain, bold, row(0), label, address.as_str());
                let label = tr(l, "settings.frd.port");
                ui::property_row(c, plain, bold, row(1), label, port.as_str());
                // Two lines of eight groups, as the clients show it.
                let label = tr(l, "settings.frd.fingerprint");
                let first = grouped(&s.fingerprint[..32]);
                let second = grouped(&s.fingerprint[32..]);
                let top = row(2);
                plain.draw_centered_v(c, top.x, top.y, top.h, label, color::muted());
                for (i, half) in [first, second].iter().enumerate() {
                    let w = bold.width(half.as_str());
                    let y = top.y + 2 + i as i32 * 22;
                    bold.draw_centered_v(
                        c,
                        top.right() - w,
                        y,
                        22,
                        half.as_str(),
                        color::foreground(),
                    );
                }
            }
            None => {
                let none = tr(l, "settings.frd.connect.off");
                f.regular14.draw(c, r.x + 20, r.y + 58, none, color::muted());
            }
        }
        let note = tr(l, "settings.frd.fingerprint.note");
        if server == Server::Listening {
            let y = r.y + 40 + 2 * ROW_H + 50 + 20;
            f.regular14.draw(c, r.x + 20, y, note, color::muted());
        }

        // Who is connected.
        let r = WHO_CARD;
        Self::card(c, r, State::Normal);
        f.medium14.draw(c, r.x + 20, r.y + 34, tr(l, "settings.frd.who"), color::foreground());
        match page.status.and_then(|s| s.client).filter(|_| server == Server::Listening) {
            Some(client) => {
                // "'Study PC' as anna, from 192.168.1.20".
                let mut who = Text::<160>::new();
                let _ = write!(who, "{}", Ipv4(client.peer));
                let mut b1 = [0u8; 96];
                let from = tr_fmt(l, "settings.frd.who.from", who.as_str(), &mut b1);
                let mut line = Text::<200>::new();
                let _ = write!(
                    line,
                    "{} \u{2022} {} \u{2022} {from}",
                    client.device.as_str(),
                    client.account.as_str()
                );
                f.regular14.draw(c, r.x + 20, r.y + 54, line.as_str(), color::muted());
                let label = tr(l, "settings.frd.disconnect");
                let state = self.state(Target::Frd(Part::Disconnect));
                let button = disconnect_rect(self);
                ui::button(c, &f.medium14, button, label, ButtonKind::Secondary, state);
            }
            None => {
                let none = tr(l, "settings.frd.who.none");
                f.regular14.draw(c, r.x + 20, r.y + 54, none, color::muted());
            }
        }

        // The clipboard.
        let r = CLIP_CARD;
        Self::card(c, r, self.state(Target::Frd(Part::Clipboard)));
        f.medium14.draw(
            c,
            r.x + 20,
            r.y + 34,
            tr(l, "settings.frd.clipboard"),
            color::foreground(),
        );
        let desc = tr(l, "settings.frd.clipboard.desc");
        f.regular14.draw(c, r.x + 20, r.y + 54, desc, color::muted());
        let (tx, ty) = Self::toggle_at(r);
        ui::toggle(c, tx, ty, page.clipboard, self.state(Target::Frd(Part::Clipboard)));
    }
}
