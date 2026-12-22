//! Remote: use another FoddiOS computer from this one (ADR-0063, the
//! FoddiOS client of FoddiOS Remote Desktop, `docs/abi/frd.md`).
//!
//! A form asks for the address, the name and the password. The first time
//! the other computer's fingerprint is shown to be compared and then
//! remembered in `FoddiOS/remote-known` (one `address fingerprint` per
//! line); if it ever changes, a warning asks again. Once signed in, the
//! window's content is the other computer's desktop: one screen of the
//! window's size, made anew when the window is maximized or restored.
//! Keys, the pointer and the wheel go there, and copied text passes both
//! ways when both sides share the clipboard.
//!
//! The protocol itself is `clients/core`, shared with the Windows client.

#![no_std]
#![no_main]

extern crate alloc;

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;
use foddi_frd::control::Monitor;
use foddi_frd_client::{Client, Error, Event, SignIn, button, bye, lock};
use foddi_gfx::fonts::Fonts;
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect};
use foddi_keymap::mods;
use foddi_locale::{Lang, tr, tr_fmt};
use foddi_tls::tls::Transport;
use libfoddi::display::{
    Display, EventKind, FLAG_ALL_KEYS, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO,
    POINTER_ARROW, POINTER_NONE, Surface, key,
};
use libfoddi::fs::Mount;
use libfoddi::ipc::Handle;
use libfoddi::net::{Ipv4, Net};
use libfoddi::{println, syscall};

libfoddi::entry!(main);
libfoddi::heap!();

const NETD: Handle = 1;
const VFS: Handle = 2;
const NET_BUF: u64 = 0x1000_0000;
const FS_BUF: u64 = 0x1800_0000;
/// The window's content: also the size of the remote desktop at first.
const W: i32 = 1024;
const H: i32 = 640;
/// The smallest remote screen asked for.
const MIN_W: i32 = 640;
const MIN_H: i32 = 480;
const KNOWN: &str = "FoddiOS/remote-known";
const KNOWN_MAX: usize = 8 * 1024;
/// How long the session waits for the network before it looks at the
/// keyboard and the pointer again.
const WAIT_MS: u64 = 10;
/// The other computer sends something at least every ten seconds (a
/// `PING` when nothing else): after this long without a word the
/// connection is taken for lost.
const SILENT_MS: u64 = 30_000;
/// How often the local clipboard is looked at.
const CLIP_MS: u64 = 250;
/// The most clipboard text passed on (the protocol's limit).
const CLIP_MAX: usize = 1 << 20;

static mut NET: Option<Net> = None;

fn net() -> Option<&'static mut Net> {
    // SAFETY: one thread; each caller uses the reference for one call.
    let slot = unsafe { &mut *core::ptr::addr_of_mut!(NET) };
    if slot.is_none() {
        *slot = Net::connect(NETD, NET_BUF).ok();
    }
    slot.as_mut()
}

struct Tcp {
    socket: u64,
}

impl Transport for Tcp {
    fn send(&mut self, data: &[u8]) -> Result<(), i64> {
        net().ok_or(syscall::ENODEV)?.tcp_send(self.socket, data)
    }

    fn recv(&mut self, buf: &mut [u8]) -> Result<usize, i64> {
        net().ok_or(syscall::ENODEV)?.tcp_recv(self.socket, buf)
    }
}

impl Drop for Tcp {
    fn drop(&mut self) {
        if let Some(n) = net() {
            n.tcp_close(self.socket);
        }
    }
}

fn random(out: &mut [u8]) {
    syscall::random(out);
}

/// Empties `text`, its bytes overwritten first.
fn wipe(text: &mut String) {
    let mut bytes = core::mem::take(text).into_bytes();
    bytes.fill(0);
}

/// A fingerprint as 64 hex digits.
fn hex(f: &[u8; 32]) -> String {
    let mut s = String::new();
    for b in f {
        let _ = write!(s, "{b:02x}");
    }
    s
}

/// Half a fingerprint in groups of four, as every client shows it.
fn grouped(half: &str) -> String {
    let mut s = String::new();
    for (i, c) in half.chars().enumerate() {
        if i > 0 && i % 4 == 0 {
            s.push(' ');
        }
        s.push(c);
    }
    s
}

/// `address` or `address:port` as numbers.
fn parse_address(text: &str) -> Option<(Ipv4, u16)> {
    let text = text.trim();
    let (host, port) = match text.split_once(':') {
        Some((h, p)) => (h, p.parse().ok().filter(|&p| p != 0)?),
        None => (text, foddi_frd::PORT),
    };
    Some((Ipv4::parse(host)?, port))
}

/// The fingerprint remembered for `address`.
fn known(disk: &mut Option<Mount>, address: &str) -> Option<String> {
    let m = disk.as_mut()?;
    let mut buf = vec![0u8; KNOWN_MAX];
    let n = m.read_file(KNOWN, &mut buf).ok()?;
    let text = core::str::from_utf8(&buf[..n]).ok()?;
    text.lines().find_map(|l| {
        let (a, f) = l.split_once(' ')?;
        (a == address).then(|| String::from(f.trim()))
    })
}

/// Remembers `fingerprint` for `address`, instead of what was there.
fn remember(disk: &mut Option<Mount>, address: &str, fingerprint: &str) -> bool {
    let Some(m) = disk.as_mut() else { return false };
    let mut buf = vec![0u8; KNOWN_MAX];
    let n = m.read_file(KNOWN, &mut buf).unwrap_or(0);
    let mut out = String::new();
    for l in core::str::from_utf8(&buf[..n]).unwrap_or("").lines() {
        if l.split_once(' ').is_some_and(|(a, _)| a != address) {
            let _ = writeln!(out, "{l}");
        }
    }
    let _ = writeln!(out, "{address} {fingerprint}");
    if out.len() > KNOWN_MAX {
        return false;
    }
    if let Ok(dir) = m.create("FoddiOS", true) {
        m.close(dir);
    }
    m.save(KNOWN, out.as_bytes()).is_ok()
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Field {
    Address,
    User,
    Password,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Target {
    Field(Field),
    Connect,
    Trust,
    Cancel,
}

/// What the window shows.
enum Page {
    Form,
    /// The fingerprint to accept: `changed` when another one was
    /// remembered.
    Trust {
        fingerprint: String,
        changed: bool,
    },
    Session,
}

struct App {
    lang: Lang,
    page: Page,
    address: String,
    user: String,
    password: String,
    focus: Field,
    /// A catalog key, and the number it carries if any.
    message: Option<(&'static str, u16)>,
    hover: Option<Target>,
    pressed: Option<Target>,
    w: i32,
    h: i32,
}

impl App {
    fn field_rect(&self, f: Field) -> Rect {
        let x = (self.w - 420) / 2;
        let y = match f {
            Field::Address => 174,
            Field::User => 250,
            Field::Password => 326,
        };
        Rect::new(x, y, 420, 38)
    }

    fn connect_rect(&self) -> Rect {
        Rect::new((self.w - 420) / 2 + 420 - 140, 388, 140, 38)
    }

    fn trust_rects(&self, f: &Fonts) -> (Rect, Rect) {
        let yes = ui::button_width(&f.medium14, tr(self.lang, "remote.trust.yes"));
        let no = ui::button_width(&f.medium14, tr(self.lang, "remote.trust.no"));
        let right = (self.w + 560) / 2;
        (Rect::new(right - yes, 380, yes, 38), Rect::new(right - yes - 12 - no, 380, no, 38))
    }

    fn target_at(&self, f: &Fonts, x: i32, y: i32) -> Option<Target> {
        match self.page {
            Page::Form => {
                for field in [Field::Address, Field::User, Field::Password] {
                    if self.field_rect(field).contains(x, y) {
                        return Some(Target::Field(field));
                    }
                }
                self.connect_rect().contains(x, y).then_some(Target::Connect)
            }
            Page::Trust { .. } => {
                let (yes, no) = self.trust_rects(f);
                if yes.contains(x, y) {
                    return Some(Target::Trust);
                }
                no.contains(x, y).then_some(Target::Cancel)
            }
            Page::Session => None,
        }
    }

    fn state(&self, t: Target) -> State {
        match (self.hover == Some(t), self.pressed == Some(t)) {
            (true, true) => State::Pressed,
            (true, false) => State::Hover,
            _ => State::Normal,
        }
    }

    fn text(&mut self, f: Field) -> &mut String {
        match f {
            Field::Address => &mut self.address,
            Field::User => &mut self.user,
            Field::Password => &mut self.password,
        }
    }

    /// A key on the form. True: connect now.
    fn typed(&mut self, code: u32) -> bool {
        match code {
            key::ENTER => return true,
            key::TAB => {
                self.focus = match self.focus {
                    Field::Address => Field::User,
                    Field::User => Field::Password,
                    Field::Password => Field::Address,
                };
            }
            key::BACKSPACE => {
                let focus = self.focus;
                self.text(focus).pop();
            }
            c => {
                if let Some(ch) = char::from_u32(c).filter(|ch| !ch.is_control()) {
                    let focus = self.focus;
                    let t = self.text(focus);
                    if t.len() < 64 {
                        t.push(ch);
                    }
                }
            }
        }
        false
    }

    fn draw(&self, c: &mut Canvas, f: &Fonts) {
        let l = self.lang;
        c.fill_rect(Rect::new(0, 0, self.w, self.h), color::canvas());
        let x = (self.w - 420) / 2;
        match &self.page {
            Page::Session => {}
            Page::Form => {
                f.medium20.draw(c, x, 84, tr(l, "remote.title"), color::foreground());
                f.regular14.draw_wrapped(c, x, 110, 420, 18, tr(l, "remote.hint"), color::muted());
                let mut dots = String::new();
                for _ in 0..self.password.chars().count() {
                    dots.push('\u{2022}');
                }
                let fields = [
                    (
                        Field::Address,
                        "remote.address",
                        self.address.as_str(),
                        "remote.address.hint",
                    ),
                    (Field::User, "remote.user", self.user.as_str(), "remote.user.hint"),
                    (Field::Password, "remote.password", dots.as_str(), ""),
                ];
                for (field, label, text, hint) in fields {
                    let r = self.field_rect(field);
                    f.medium14.draw(c, r.x, r.y - 8, tr(l, label), color::foreground());
                    let hint = if hint.is_empty() { "" } else { tr(l, hint) };
                    let focused = self.focus == field;
                    ui::text_field(c, &f.regular14, r, text, hint, focused, focused);
                }
                let state = self.state(Target::Connect);
                let label = tr(l, "remote.connect");
                ui::button(c, &f.medium14, self.connect_rect(), label, ButtonKind::Primary, state);
                if let Some((key, n)) = self.message {
                    let mut number = String::new();
                    let _ = write!(number, "{n}");
                    let mut buf = [0u8; 200];
                    let text = tr_fmt(l, key, &number, &mut buf);
                    f.regular14.draw_wrapped(c, x, 456, 420, 18, text, color::danger());
                }
            }
            Page::Trust { fingerprint, changed } => {
                let x = (self.w - 560) / 2;
                f.medium20.draw(c, x, 84, self.address.as_str(), color::foreground());
                let (key, tint) = if *changed {
                    ("remote.trust.changed", color::danger())
                } else {
                    ("remote.trust.first", color::foreground())
                };
                let mut y = 126;
                y = f.regular14.draw_wrapped(c, x, y, 560, 20, tr(l, key), tint) + 40;
                let half = fingerprint.len() / 2;
                for part in [&fingerprint[..half], &fingerprint[half..]] {
                    f.medium16.draw(c, x, y, grouped(part).as_str(), color::foreground());
                    y += 26;
                }
                let compare = tr(l, "remote.trust.compare");
                f.regular14.draw_wrapped(c, x, y + 14, 560, 20, compare, color::muted());
                let (yes, no) = self.trust_rects(f);
                let kind = if *changed { ButtonKind::Secondary } else { ButtonKind::Primary };
                let label = tr(l, "remote.trust.yes");
                ui::button(c, &f.medium14, yes, label, kind, self.state(Target::Trust));
                let label = tr(l, "remote.trust.no");
                let state = self.state(Target::Cancel);
                ui::button(c, &f.medium14, no, label, ButtonKind::Secondary, state);
            }
        }
    }
}

/// A running session.
struct Session {
    client: Client<Tcp>,
    socket: u64,
    buttons: u8,
    /// The modifier keys held on the other computer (`mods` bits).
    held: u8,
    pointer: (u16, u16),
    /// The local clipboard's sequence number last looked at, and when.
    clip_seq: u64,
    clip_at: u64,
    frames: u64,
    /// When the other computer was last heard.
    heard: u64,
}

/// Why connecting did not get to a session.
enum Refused {
    /// The fingerprint is not the one remembered, or none is.
    Unknown {
        fingerprint: String,
        changed: bool,
    },
    Message(&'static str, u16),
}

fn connect(app: &App, disk: &mut Option<Mount>) -> Result<Session, Refused> {
    let Some((ip, port)) = parse_address(&app.address) else {
        return Err(Refused::Message("remote.error.address", 0));
    };
    let n = net().ok_or(Refused::Message("remote.error.network", 0))?;
    if !n.status().is_ok_and(|s| s.online()) {
        return Err(Refused::Message("remote.error.network", 0));
    }
    let socket = n.tcp_connect(ip, port).map_err(|e| {
        println!("remote: cannot connect: error {e}");
        Refused::Message("remote.error.connect", 0)
    })?;
    let remembered = known(disk, app.address.trim());
    let seen = core::cell::RefCell::new(String::new());
    let pin = |f: &[u8; 32]| {
        *seen.borrow_mut() = hex(f);
        remembered.as_deref().is_some_and(|k| k.eq_ignore_ascii_case(&hex(f)))
    };
    let mut name = String::from("FoddiOS");
    if !app.user.is_empty() {
        let _ = write!(name, " ({})", app.user);
    }
    let mut client = match Client::connect(Tcp { socket }, random, &pin, &name) {
        Ok(c) => c,
        Err(e) => {
            let fingerprint = seen.borrow().clone();
            if matches!(e, Error::Tls(foddi_tls::Error::UnknownIssuer)) && !fingerprint.is_empty() {
                let changed = remembered.is_some();
                println!(
                    "remote: fingerprint {fingerprint} is {}",
                    if changed { "not the one remembered" } else { "not known yet" }
                );
                return Err(Refused::Unknown { fingerprint, changed });
            }
            println!("remote: connection failed: {e:?}");
            return Err(Refused::Message("remote.error.failed", 0));
        }
    };
    println!("remote: connected to '{}'", client.server);
    let failed = |e: Error| {
        println!("remote: sign-in failed: {e:?}");
        Refused::Message("remote.error.closed", 0)
    };
    match client.sign_in(&app.user, app.password.as_bytes()).map_err(failed)? {
        SignIn::Welcome { .. } => {}
        SignIn::Wrong => return Err(Refused::Message("remote.error.wrong", 0)),
        SignIn::Wait(s) => return Err(Refused::Message("remote.error.wait", s)),
        SignIn::InUse => return Err(Refused::Message("remote.error.in_use", 0)),
        SignIn::Off => return Err(Refused::Message("remote.error.off", 0)),
    }
    let (w, h) = (app.w.max(MIN_W) as u16, app.h.max(MIN_H) as u16);
    client.monitors(&[Monitor { x: 0, y: 0, w, h, scale: 100, primary: true }]).map_err(failed)?;
    println!("remote: signed in, asked for a screen of {w}x{h}");
    Ok(Session {
        client,
        socket,
        buttons: 0,
        held: 0,
        pointer: (0, 0),
        clip_seq: 0,
        clip_at: 0,
        frames: 0,
        heard: syscall::uptime_ms(),
    })
}

/// The usages of the modifier keys, by `mods` bit.
const MODIFIERS: [(u8, u16); 3] = [(mods::CTRL, 0xe0), (mods::SHIFT, 0xe1), (mods::ALTGR, 0xe6)];

impl Session {
    /// Presses and releases modifier keys there until `want` are held.
    fn hold(&mut self, want: u8, locks: u8) -> Result<(), Error> {
        for (bit, usage) in MODIFIERS {
            if (want ^ self.held) & bit != 0 {
                self.client.key(usage, want & bit != 0, locks)?;
            }
        }
        self.held = want & (mods::CTRL | mods::SHIFT | mods::ALTGR);
        Ok(())
    }

    /// Passes an event of the window on.
    fn input(&mut self, e: &libfoddi::display::Event) -> Result<(), Error> {
        let at = |v: i32| v.clamp(0, u16::MAX as i32) as u16;
        if e.is(EventKind::MouseMove) {
            self.pointer = (at(e.x), at(e.y));
            self.client.pointer(0, self.pointer.0, self.pointer.1, self.buttons)?;
        } else if e.is(EventKind::ButtonDown) || e.is(EventKind::ButtonUp) {
            let bit = match e.code {
                0 => button::LEFT,
                1 => button::RIGHT,
                _ => button::MIDDLE,
            };
            if e.is(EventKind::ButtonDown) {
                self.buttons |= bit;
            } else {
                self.buttons &= !bit;
            }
            self.pointer = (at(e.x), at(e.y));
            self.client.pointer(0, self.pointer.0, self.pointer.1, self.buttons)?;
        } else if e.is(EventKind::Scroll) {
            // Steps towards the user are positive here, notches away from
            // the user there.
            let steps = (e.code as i32).clamp(-100, 100);
            self.client.wheel(0, (-steps * 120) as i16, 0)?;
        } else if e.is(EventKind::Key) || e.is(EventKind::KeyUp) {
            let down = e.is(EventKind::Key);
            let usage = (e.position & 0xff) as u16;
            let held = (e.position >> 8) as u8;
            let locks = if held & mods::CAPS != 0 { lock::CAPS } else { 0 };
            if usage == 0 {
                // No position: only the character can be passed on.
                let ch = char::from_u32(e.code & 0x1f_ffff).filter(|c| !c.is_control());
                if let (true, Some(ch)) = (down, ch) {
                    let mut b = [0u8; 4];
                    self.client.text(ch.encode_utf8(&mut b))?;
                }
                return Ok(());
            }
            if down {
                self.hold(held, locks)?;
                self.client.key(usage, true, locks)?;
            } else {
                self.client.key(usage, false, locks)?;
                self.hold(0, locks)?;
            }
        } else if e.is(EventKind::Focus) && e.code != 1 {
            // Nothing stays held there when the window is left.
            self.buttons = 0;
            self.held = 0;
            self.client.release_all()?;
        }
        Ok(())
    }

    /// Copies the changed part of the screen into the window.
    fn show(&self, win: &mut Surface, d: &Display, changed: foddi_frd_client::Rect) {
        let Some(screen) = self.client.screen(0) else { return };
        let p = &screen.picture;
        let (pw, ph) = (p.width() as i32, p.height() as i32);
        let (x, y) = (changed.x as i32, changed.y as i32);
        let w = (changed.w as i32).min(pw - x).min(win.width - x);
        let h = (changed.h as i32).min(ph - y).min(win.height - y);
        if w <= 0 || h <= 0 {
            return;
        }
        let stride = win.width as usize;
        let pixels = win.pixels();
        for row in y..y + h {
            let src = &p.pixels()[row as usize * pw as usize + x as usize..][..w as usize];
            pixels[row as usize * stride + x as usize..][..w as usize].copy_from_slice(src);
        }
        let _ = d.present(win, x, y, w, h);
    }

    /// Offers the local clipboard's text when it changed.
    fn clipboard(&mut self, d: &Display, now: u64) -> Result<(), Error> {
        if !self.client.shares_clipboard() || now.saturating_sub(self.clip_at) < CLIP_MS {
            return Ok(());
        }
        self.clip_at = now;
        let Ok((len, seq)) = d.clipboard_info() else { return Ok(()) };
        if seq == self.clip_seq {
            return Ok(());
        }
        self.clip_seq = seq;
        let mut buf = vec![0u8; len.min(CLIP_MAX)];
        let text = match d.clipboard(&mut buf) {
            Ok((n, _)) if len <= CLIP_MAX => core::str::from_utf8(&buf[..n]).unwrap_or(""),
            _ => "",
        };
        let sent = self.client.set_clipboard(text);
        buf.fill(0);
        sent
    }
}

fn main() -> i32 {
    let lang = Lang::from_index(libfoddi::start_args()[0] & 0xff);
    let Ok(mut d) = Display::connect(0) else { return 1 };
    foddi_gfx::theme::apply(d.appearance);
    let f = Fonts::load();
    let flags = LAYER_NORMAL | FLAG_DECORATED | FLAG_RESIZABLE | FLAG_ALL_KEYS;
    let title = tr(lang, "app.remote");
    let Ok(mut win) = d.create(W, H, PLACE_AUTO, PLACE_AUTO, flags, title) else {
        return 1;
    };
    let mut disk = Mount::connect(VFS, "disk", FS_BUF).ok();
    let mut app = App {
        lang,
        page: Page::Form,
        address: String::new(),
        user: String::new(),
        password: String::new(),
        focus: Field::Address,
        message: None,
        hover: None,
        pressed: None,
        w: W,
        h: H,
    };
    let mut session: Option<Session> = None;
    let redraw = |win: &mut Surface, d: &Display, app: &App| {
        let (w, h) = (win.width, win.height);
        let mut c = Canvas::new(win.pixels(), w, h, w as usize);
        app.draw(&mut c, &f);
        let _ = d.present_all(win);
    };
    redraw(&mut win, &d, &app);
    let _ = d.show(&win, true);
    println!("remote: ready");

    loop {
        let mut dirty = false;
        let mut go = false;
        let mut events: Vec<libfoddi::display::Event> = Vec::new();
        match session.as_mut() {
            // In a session the network is waited for, a moment at a time.
            Some(s) => {
                let readable = net().and_then(|n| n.wait(0, WAIT_MS).ok()).map_or(0, |r| r.0);
                let mut ended: Option<(&'static str, u16)> = None;
                let mut steps = 0;
                while ended.is_none()
                    && steps < 64
                    && (s.client.waiting() || (steps == 0 && readable & 1 << s.socket != 0))
                {
                    steps += 1;
                    s.heard = syscall::uptime_ms();
                    match s.client.step() {
                        Ok(Event::Frame { screen: 0, changed }) => {
                            if s.frames == 0 {
                                println!("remote: first frame");
                            }
                            s.frames += 1;
                            s.show(&mut win, &d, changed);
                        }
                        Ok(Event::Layout) => {
                            if let Some(screen) = s.client.screen(0) {
                                let p = &screen.picture;
                                println!("remote: screen of {}x{}", p.width(), p.height());
                            }
                        }
                        Ok(Event::Clipboard) => {
                            // The text copied there becomes this desktop's.
                            if let Ok(seq) = d.set_clipboard(s.client.clipboard().as_bytes()) {
                                s.clip_seq = seq;
                            }
                        }
                        Ok(Event::Bye(reason)) => {
                            ended = Some(match reason {
                                bye::SWITCHED_OFF => ("remote.bye.off", 0),
                                bye::IDLE => ("remote.bye.idle", 0),
                                _ => ("remote.bye.ended", 0),
                            });
                        }
                        Ok(_) => {}
                        Err(e) => {
                            println!("remote: the session failed: {e:?}");
                            ended = Some(("remote.error.closed", 0));
                        }
                    }
                }
                while let Some(e) = d.next_event() {
                    events.push(e);
                }
                if ended.is_none() && syscall::uptime_ms().saturating_sub(s.heard) > SILENT_MS {
                    println!("remote: nothing heard for {} s", SILENT_MS / 1000);
                    ended = Some(("remote.error.closed", 0));
                }
                if ended.is_none() && s.clipboard(&d, syscall::uptime_ms()).is_err() {
                    ended = Some(("remote.error.closed", 0));
                }
                for e in &events {
                    if ended.is_none()
                        && !e.is(EventKind::Close)
                        && !e.is(EventKind::Resize)
                        && s.input(e).is_err()
                    {
                        ended = Some(("remote.error.closed", 0));
                    }
                }
                if let Some(message) = ended {
                    println!("remote: session ended ({} frames)", s.frames);
                    session = None;
                    let _ = d.set_cursor(&win, POINTER_ARROW);
                    app.page = Page::Form;
                    app.message = Some(message);
                    dirty = true;
                }
            }
            None => {
                if d.wait().is_err() {
                    return 1;
                }
                while let Some(e) = d.next_event() {
                    events.push(e);
                }
            }
        }
        for e in events {
            if e.is(EventKind::Close) {
                if let Some(mut s) = session.take() {
                    s.client.leave();
                    println!("remote: session ended ({} frames)", s.frames);
                }
                wipe(&mut app.password);
                println!("remote: closed");
                return 0;
            }
            if e.is(EventKind::AppearanceChanged) {
                foddi_gfx::theme::apply(e.code);
                dirty = true;
            } else if e.is(EventKind::Resize) {
                // Maximized or restored: the window at the new size, and
                // in a session a screen of that size.
                let (w, h) = (e.x.max(MIN_W), e.y.max(MIN_H));
                if d.resize(&mut win, w, h).is_ok() {
                    (app.w, app.h) = (w, h);
                    let mut c = Canvas::new(win.pixels(), w, h, w as usize);
                    app.draw(&mut c, &f);
                    let _ = d.resized(&mut win);
                    if let Some(s) = session.as_mut() {
                        let m = Monitor {
                            x: 0,
                            y: 0,
                            w: w as u16,
                            h: h as u16,
                            scale: 100,
                            primary: true,
                        };
                        let _ = s.client.monitors(&[m]);
                    }
                    println!("remote: resized to {w}x{h}");
                }
            } else if session.is_some() {
                // Already passed on.
            } else if e.is(EventKind::MouseMove) || e.is(EventKind::Leave) {
                let t = if e.is(EventKind::Leave) { None } else { app.target_at(&f, e.x, e.y) };
                dirty |= t != app.hover;
                app.hover = t;
            } else if e.is(EventKind::ButtonDown) && e.code == 0 {
                app.hover = app.target_at(&f, e.x, e.y);
                app.pressed = app.hover;
                dirty = true;
            } else if e.is(EventKind::ButtonUp) && e.code == 0 {
                let t = app.target_at(&f, e.x, e.y);
                match app.pressed.take().filter(|p| Some(*p) == t) {
                    Some(Target::Field(field)) => app.focus = field,
                    Some(Target::Connect) => go = true,
                    Some(Target::Trust) => {
                        if let Page::Trust { fingerprint, .. } = &app.page {
                            let saved = remember(&mut disk, app.address.trim(), fingerprint);
                            println!("remote: fingerprint trusted (saved: {saved})");
                            go = saved;
                            if !saved {
                                app.message = Some(("remote.error.failed", 0));
                            }
                        }
                        app.page = Page::Form;
                    }
                    Some(Target::Cancel) => app.page = Page::Form,
                    None => {}
                }
                dirty = true;
            } else if e.is(EventKind::Key) {
                match app.page {
                    Page::Form => go |= app.typed(e.code),
                    Page::Trust { .. } if e.code == key::ESCAPE => app.page = Page::Form,
                    _ => {}
                }
                dirty = true;
            }
        }
        if go && session.is_none() {
            app.message = Some(("remote.connecting", 0));
            redraw(&mut win, &d, &app);
            app.message = None;
            match connect(&app, &mut disk) {
                Ok(s) => {
                    // The password is not kept once it has been used. After a
                    // refusal it stays in the form, to be corrected.
                    wipe(&mut app.password);
                    app.page = Page::Session;
                    session = Some(s);
                    // The other computer draws its pointer in the picture.
                    let _ = d.set_cursor(&win, POINTER_NONE);
                }
                Err(Refused::Unknown { fingerprint, changed }) => {
                    app.page = Page::Trust { fingerprint, changed };
                }
                Err(Refused::Message(key, n)) => app.message = Some((key, n)),
            }
            dirty = true;
        }
        if dirty && session.is_none() {
            redraw(&mut win, &d, &app);
        }
    }
}
