//! `wifid`: the Wi-Fi service (ADR-0097). It looks for networks, signs in
//! with `foddi-wifi`, tells the card and `netd` when a network is joined,
//! and joins the saved networks by itself. Settings talks to it through
//! `libfoddi::wifi`; the card's driver is only a radio.
//!
//! Passwords stay here and are wiped after use. They are kept in memory
//! only, so the saved networks last until the computer is turned off:
//! `wifid` does not use the encrypted store of `authd` (ADR-0096) yet.
//! Neither passwords nor the names of networks are ever printed: the log
//! can go into a report or to an AI service.
//!
//! Whether Wi-Fi is on is kept in `FoddiOS/wifi.conf`.
//!
//! Capabilities: 0 = its endpoint (RECV), 1 = the card's endpoint with the
//! badge `CARD_WIFID` (SEND), 2 = vfs (SEND).

#![no_std]
#![no_main]

use foddi_wifi::frame::{BEACON, Frame, Mgmt, PROBE_RESP};
use foddi_wifi::ie::{Bss, Security};
use foddi_wifi::networks::{Entry, Known, MAX_PASSWORD, Saved, Seen, Ssid};
use foddi_wifi::station::{self, Credentials, Failure, Key, Radio, Station};
use foddi_wifi::{Buf, Mac};
use libfoddi::fs::{Clients, Mount};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION, rights};
use libfoddi::println;
use libfoddi::syscall::{EAGAIN, EINVAL, ENODEV, ENOENT, random, uptime_ms};
use libfoddi::wifi::*;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const CARD: Handle = 1;
const VFS: Handle = 2;

const CARD_BUF: u64 = 0x1000_0000;
const DISK_BUF: u64 = 0x1100_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

const EV_CARD: u64 = 1;
const EV_TIMER: u64 = 2;
/// The clock runs faster while a connection needs it.
const TICK_BUSY_MS: u64 = 100;
const TICK_IDLE_MS: u64 = 500;

const CONF_DIR: &str = "FoddiOS";
const CONF: &str = "FoddiOS/wifi.conf";

/// Between looks for a saved network: doubled each time, up to the
/// maximum.
const LOOK_FIRST_MS: u64 = 5_000;
const LOOK_MAX_MS: u64 = 60_000;
/// Two scans asked for by the user are at least this far apart.
const SCAN_GAP_MS: u64 = 3_000;
/// A scan without an end is given up.
const SCAN_LIMIT_MS: u64 = 15_000;
/// How long a network that failed is not joined by itself again.
const AVOID_PASSWORD_MS: u64 = 300_000;
const AVOID_OTHER_MS: u64 = 30_000;
/// Networks in one answer (they fill less than the shared buffer).
const MAX_LIST: usize = 32;

/// The station's way to the card. A frame that cannot be sent is a frame
/// lost: the station's timers deal with it.
struct Air<'a>(&'a mut Card);

impl Radio for Air<'_> {
    fn send_mgmt(&mut self, frame: &[u8], protect: bool) {
        let _ = self.0.send(if protect { SEND_PROTECTED } else { SEND_MGMT }, frame);
    }

    fn send_eapol(&mut self, payload: &[u8]) {
        let _ = self.0.send(SEND_EAPOL, payload);
    }

    fn install(&mut self, key: Key) {
        let _ = match key {
            Key::Pairwise(k) => self.0.key(k, None),
            Key::Group(k) => self.0.key(&k.key, Some((k.id, k.pn))),
            // The station checks the goodbyes sent to everybody itself.
            Key::GroupManagement(_) => Ok(()),
        };
    }

    fn random(&mut self, out: &mut [u8]) {
        random(out)
    }
}

/// The network being joined or joined.
struct Target {
    known: Known,
    save: bool,
    /// Still to be found; joining starts when the scan ends.
    waiting: bool,
}

struct Wifid {
    card: Card,
    card_state: CardState,
    station: Station,
    seen: Seen,
    saved: Saved,
    on: bool,
    /// The user left the network: join none until asked.
    hold: bool,
    target: Option<Target>,
    /// The network of the last attempt, for the status.
    shown: Network,
    failure: u8,
    /// Data passes: the card and netd know about the connection.
    linked: bool,
    /// The number of the network for netd, and which network has it.
    number: u64,
    numbered: Ssid,
    scan_started: Option<u64>,
    last_scan: u64,
    next_look: u64,
    look_gap: u64,
    avoid: [Option<(Ssid, u64)>; 4],
}

static mut WIFID: Option<Wifid> = None;

fn network(ssid: &[u8], security: Security) -> Network {
    let mut n = Network { security: security as u8, ssid_len: ssid.len() as u8, ..<_>::default() };
    n.ssid[..ssid.len()].copy_from_slice(ssid);
    n
}

fn sign_in_name(b: &Bss, s: &Station) -> &'static str {
    use foddi_wifi::ie::Akm;
    match s.sign_in() {
        Some(Akm::Sae) => "WPA3",
        Some(_) => "WPA2",
        None if b.security == Security::Open => "open",
        None => "unknown",
    }
}

impl Wifid {
    fn state(&self) -> State {
        if !self.on {
            State::Off
        } else if self.linked {
            State::Connected
        } else if self.target.is_some() {
            State::Joining
        } else if self.failure != 0 {
            State::Failed
        } else {
            State::Idle
        }
    }

    // ------------------------------------------------------------ scanning

    fn scan(&mut self, now: u64) {
        if self.scan_started.is_some() || !self.on || self.card_state != CardState::Ready {
            return;
        }
        match self.card.scan() {
            Ok(()) => {
                self.scan_started = Some(now);
                self.last_scan = now;
            }
            Err(e) => println!("wifid: the card cannot scan: error {e}"),
        }
    }

    fn scanned(&mut self, now: u64) {
        self.scan_started = None;
        self.seen.expire(now);
        if self.target.as_ref().is_some_and(|t| t.waiting) {
            self.start(now);
        } else if self.target.is_none() && self.on && !self.hold {
            self.join_saved(now);
        }
    }

    /// Joins the best saved network that is near, if there is one.
    fn join_saved(&mut self, now: u64) {
        let avoid = &self.avoid;
        let allowed =
            |k: &Known| !avoid.iter().flatten().any(|(s, until)| **s == *k.ssid && now < *until);
        let known = self.saved.choose(&self.seen, allowed).map(|(k, _)| k.clone());
        if let Some(known) = known {
            self.target = Some(Target { known, save: false, waiting: true });
            self.start(now);
        }
    }

    // ------------------------------------------------------------- joining

    /// Signs in to the target, whose access point is among those seen.
    fn start(&mut self, now: u64) {
        let Some(t) = &mut self.target else { return };
        t.waiting = false;
        let (known, seen) = (&t.known, &self.seen);
        // The strongest that the password fits; else the strongest of that
        // name, for the station to say what is wrong with it.
        let bss = seen
            .strongest(&known.ssid, |b| known.fits(b))
            .or_else(|| seen.strongest(&known.ssid, |_| true));
        let Some(bss) = bss else {
            return self.failed(FAILURE_NOT_FOUND, now);
        };
        self.shown = network(&bss.ssid, bss.security);
        self.shown.channel = bss.channel;
        self.shown.signal = bss.signal;
        if known.password.is_empty() && bss.security.needs_password() {
            return self.failed(Failure::WrongPassword as u8, now);
        }
        match self.card.tune(bss.bssid, bss.channel, bss.beacon_interval) {
            Ok((rates, elements)) => self.station.set_card(rates, elements),
            Err(e) => {
                println!("wifid: the card cannot tune to channel {}: error {e}", bss.channel);
                return self.failed(Failure::Timeout as u8, now);
            }
        }
        let cred = Credentials { password: &known.password, wpa3_only: known.wpa3_only };
        self.station.join(bss, &cred, now, &mut Air(&mut self.card));
        self.follow(now);
    }

    fn failed(&mut self, why: u8, now: u64) {
        let _ = self.card.link(None);
        self.linked = false;
        self.failure = why;
        self.next_look = now + LOOK_FIRST_MS;
        self.look_gap = LOOK_FIRST_MS;
        let Some(t) = self.target.take() else { return };
        let wait =
            if why == Failure::WrongPassword as u8 { AVOID_PASSWORD_MS } else { AVOID_OTHER_MS };
        self.avoid.rotate_right(1);
        self.avoid[0] = Some((t.known.ssid.clone(), now + wait));
        println!("wifid: not joined: {}", reason(why));
    }

    /// Acts on what the station became after a frame or a tick.
    fn follow(&mut self, now: u64) {
        match self.station.state() {
            station::State::Connected if !self.linked => self.connected(now),
            station::State::Failed(f) if self.linked => {
                println!("wifid: connection ended by the network (code {})", self.station.code);
                self.linked = false;
                let _ = self.card.link(None);
                debug_assert!(f == Failure::Disconnected);
                // Look for it at once: often it is back in a moment.
                if let Some(t) = &mut self.target {
                    t.waiting = true;
                    t.save = false;
                }
                self.scan(now);
            }
            station::State::Failed(f) if self.target.as_ref().is_some_and(|t| !t.waiting) => {
                self.failed(f as u8, now)
            }
            _ => {}
        }
    }

    fn connected(&mut self, now: u64) {
        let (Some(t), Some(bss)) = (&mut self.target, self.station.bss()) else { return };
        if *self.numbered != *t.known.ssid || self.number == 0 {
            self.numbered = t.known.ssid.clone();
            self.number += 1;
        }
        if let Err(e) = self.card.link(Some((self.station.aid, self.number))) {
            println!("wifid: the card did not take the connection: error {e}");
            return self.failed(Failure::Timeout as u8, now);
        }
        // A network that is WPA3 now, or asks for it, stays WPA3: a copy
        // of it with a weaker sign-in is not trusted.
        if self.station.wpa3_only || bss.security == Security::Wpa3 {
            t.known.wpa3_only = true;
        }
        println!(
            "wifid: connected with {} on channel {}{}",
            sign_in_name(bss, &self.station),
            bss.channel,
            if self.station.has_protected_management() { ", protected management" } else { "" }
        );
        // The used network moves to the front of the saved ones.
        if t.save || self.saved.find(&t.known.ssid).is_some() {
            self.saved.put(t.known.clone());
        }
        self.linked = true;
        self.failure = 0;
        self.avoid = [const { None }; 4];
    }

    /// Leaves whatever is joined or being joined.
    fn drop_connection(&mut self) {
        self.station.leave(&mut Air(&mut self.card));
        if self.linked || self.target.is_some() {
            let _ = self.card.link(None);
        }
        self.linked = false;
        self.target = None;
        self.failure = 0;
    }

    // ----------------------------------------------------------- the events

    fn card_events(&mut self) {
        while let Some(r) = self.card.receive() {
            let now = uptime_ms();
            if r.kind == KIND_SCANNED {
                self.scanned(now);
                continue;
            }
            if !self.on {
                continue;
            }
            let f = Frame::from(&self.card.buf[..r.len]);
            if f.full() {
                continue;
            }
            if r.kind == KIND_EAPOL {
                self.station.eapol(&f, r.decrypted, now, &mut Air(&mut self.card));
            } else if Mgmt::parse(&f).is_some_and(|m| matches!(m.subtype, BEACON | PROBE_RESP)) {
                if let Some(b) = Bss::parse(&f, r.channel, r.signal) {
                    self.seen.put(b, now);
                }
                continue;
            } else {
                self.station.management(&f, r.decrypted, now, &mut Air(&mut self.card));
            }
            self.follow(now);
        }
    }

    fn tick(&mut self) -> u64 {
        let now = uptime_ms();
        if self.card_state != CardState::Ready
            && let Ok((mac, state)) = self.card.info()
            && state != self.card_state
        {
            self.card_ready(mac, state, now);
        }
        if self.scan_started.is_some_and(|at| now - at > SCAN_LIMIT_MS) {
            self.scanned(now);
        }
        self.station.tick(now, &mut Air(&mut self.card));
        self.follow(now);
        let looking = self.on && !self.hold && self.target.is_none();
        if looking && now >= self.next_look && self.saved.iter().next().is_some() {
            self.next_look = now + self.look_gap;
            self.look_gap = (self.look_gap * 2).min(LOOK_MAX_MS);
            self.scan(now);
        }
        if self.target.is_some() { TICK_BUSY_MS } else { TICK_IDLE_MS }
    }

    fn card_ready(&mut self, mac: Mac, state: CardState, now: u64) {
        self.card_state = state;
        match state {
            CardState::Ready => {
                self.station = Station::new(mac);
                println!("wifid: the card is ready{}", if self.on { "" } else { ", Wi-Fi is off" });
                self.scan(now);
            }
            CardState::NoFirmware => println!("wifid: the card needs firmware"),
            CardState::Broken => println!("wifid: the card does not work"),
            CardState::Starting | CardState::None => {}
        }
    }

    // --------------------------------------------------------- the requests

    fn join(&mut self, ssid: &[u8], password: &[u8], save: bool, now: u64) -> Result<(), i64> {
        if self.card_state != CardState::Ready {
            return Err(ENODEV);
        }
        if !self.on {
            return Err(EAGAIN);
        }
        let known = match self.saved.find(ssid) {
            Some(k) if password.is_empty() => k.clone(),
            _ => Known {
                ssid: Buf::from(ssid),
                password: Buf::from(password),
                auto: true,
                wpa3_only: false,
            },
        };
        self.drop_connection();
        self.hold = false;
        self.shown = network(ssid, Security::Open);
        let near = self.seen.strongest(ssid, |_| true).is_some();
        self.target = Some(Target { known, save, waiting: true });
        // While a scan runs the card is busy: its end starts the sign-in.
        if self.scan_started.is_none() {
            if near {
                self.start(now);
            } else {
                self.scan(now);
            }
        }
        Ok(())
    }

    fn mark(&self, n: &mut Network) {
        n.saved = self.saved.find(n.ssid()).is_some();
        n.connected =
            self.linked && n.ssid() == self.shown.ssid() && n.security == self.shown.security;
    }

    fn request(&mut self, msg: &Message, buf: &mut [u8]) -> Result<u64, i64> {
        let now = uptime_ms();
        let d = &msg.data;
        match msg.label {
            WIFI_STATUS => {
                let mut shown = self.shown;
                if matches!(self.state(), State::Off | State::Idle) {
                    shown = Network::default();
                }
                self.mark(&mut shown);
                let s = Status {
                    card: self.card_state,
                    state: self.state(),
                    failure: self.failure,
                    network: shown,
                    scanning: self.scan_started.is_some(),
                    persistent: false,
                };
                s.encode(buf);
            }
            WIFI_SCAN => {
                let joining = self.target.is_some() && !self.linked;
                if !joining && (self.last_scan == 0 || now - self.last_scan >= SCAN_GAP_MS) {
                    self.scan(now);
                }
            }
            WIFI_NETWORKS => {
                self.seen.expire(now);
                let mut list: [Option<Entry>; MAX_LIST] = [None; MAX_LIST];
                let n = self.seen.entries(&mut list);
                for (e, out) in list.iter().flatten().zip(buf.chunks_exact_mut(Network::SIZE)) {
                    let mut net = network(e.ssid(), e.security);
                    (net.signal, net.channel) = (e.signal, e.channel);
                    self.mark(&mut net);
                    net.encode(out);
                }
                return Ok(n as u64);
            }
            WIFI_SAVED => {
                let mut n = 0;
                for (k, out) in self.saved.iter().zip(buf.chunks_exact_mut(Network::SIZE)) {
                    let open = k.password.is_empty();
                    let s = match (open, k.wpa3_only) {
                        (true, _) => Security::Open,
                        (_, true) => Security::Wpa3,
                        _ => Security::Wpa2,
                    };
                    let mut net = network(&k.ssid, s);
                    net.saved = true;
                    net.connected = self.linked && k.ssid[..] == *self.shown.ssid();
                    net.encode(out);
                    n += 1;
                }
                return Ok(n);
            }
            WIFI_JOIN => {
                let (n, p) = (d[0] as usize, d[1] as usize);
                if n == 0 || n > 32 || p > MAX_PASSWORD {
                    return Err(EINVAL);
                }
                let ssid = Buf::<32>::from(&buf[..n]);
                let mut password = Buf::<MAX_PASSWORD>::from(&buf[n..n + p]);
                foddi_wifi::wipe(&mut buf[n..n + p]);
                let r = self.join(&ssid, &password, d[2] & 1 != 0, now);
                password.clear();
                r?;
            }
            WIFI_LEAVE => {
                self.drop_connection();
                self.hold = true;
            }
            WIFI_FORGET => {
                let ssid = buf.get(..d[0] as usize).filter(|s| s.len() <= 32).ok_or(EINVAL)?;
                if self.target.as_ref().is_some_and(|t| *t.known.ssid == *ssid) {
                    self.drop_connection();
                }
                if !self.saved.remove(ssid) {
                    return Err(ENOENT);
                }
            }
            WIFI_SET_ON => {
                let on = d[0] != 0;
                if on != self.on {
                    if !on {
                        self.drop_connection();
                        self.seen.clear();
                    }
                    self.on = on;
                    self.hold = false;
                    self.next_look = now;
                    self.look_gap = LOOK_FIRST_MS;
                    println!("wifid: Wi-Fi turned {}", if on { "on" } else { "off" });
                    save_on(on);
                    self.scan(now);
                }
            }
            _ => return Err(EINVAL),
        }
        Ok(0)
    }
}

fn reason(code: u8) -> &'static str {
    match code {
        1 => "the password is not accepted",
        2 => "no answer",
        3 => "refused by the access point",
        4 => "its protection is not supported",
        5 => "its protection is not the one it announces",
        6 => "disconnected",
        FAILURE_NOT_FOUND => "the network is not near",
        _ => "unknown reason",
    }
}

fn load_on() -> bool {
    let Ok(mut m) = Mount::connect(VFS, "disk", DISK_BUF) else { return true };
    let mut buf = [0; 64];
    let n = m.read_file(CONF, &mut buf).unwrap_or(0);
    m.detach();
    !core::str::from_utf8(&buf[..n]).unwrap_or("").lines().any(|l| l.trim() == "on=0")
}

fn save_on(on: bool) {
    let Ok(mut m) = Mount::connect(VFS, "disk", DISK_BUF) else { return };
    if let Ok(f) = m.create(CONF_DIR, true) {
        m.close(f);
    }
    // Without a disk (started from the ISO) there is nowhere to save it.
    if let Err(e) = m.save(CONF, if on { b"on=1\n" } else { b"on=0\n" })
        && e != ENODEV
    {
        println!("wifid: cannot save the settings: error {e}");
    }
    m.detach();
}

/// Without a card: says so to everybody.
fn serve_without_card() -> i32 {
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        let result = match (msg.label, clients.buffer(badge)) {
            (WIFI_ATTACH, _) if msg.cap != NO_CAP => clients.attach(badge, msg.cap as Handle),
            (WIFI_STATUS, Some(buf)) => {
                buf[..Status::SIZE].fill(0);
                Ok(())
            }
            _ => Err(ENODEV),
        };
        let _ = ipc::reply(token, &Message::new(result.err().unwrap_or(0) as u64));
    }
}

fn main() -> i32 {
    let events = ipc::notify_create().expect("wifid: notification");
    let signal = ipc::cap_dup(events, rights::SEND | rights::GRANT).expect("wifid: dup");
    let card = match Card::connect(CARD, CARD_BUF, signal, EV_CARD) {
        Ok(c) => c,
        Err(_) => {
            println!("wifid: no Wi-Fi card");
            return serve_without_card();
        }
    };
    // SAFETY: single-threaded, and this is the only reference to WIFID; it
    // is a static because the lists are larger than the stack likes.
    let w = unsafe { &mut *core::ptr::addr_of_mut!(WIFID) }.insert(Wifid {
        card,
        card_state: CardState::Starting,
        station: Station::new([0; 6]),
        seen: Seen::new(),
        saved: Saved::new(),
        on: load_on(),
        hold: false,
        target: None,
        shown: Network::default(),
        failure: 0,
        linked: false,
        number: 0,
        numbered: Buf::new(),
        scan_started: None,
        last_scan: 0,
        next_look: 0,
        look_gap: LOOK_FIRST_MS,
        avoid: [const { None }; 4],
    });
    if ipc::notify_bind(ENDPOINT, events).is_err() {
        println!("wifid: cannot bind events");
        return 1;
    }
    let _ = ipc::notify_after(events, EV_TIMER, w.tick());
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            if msg.data[0] & EV_CARD != 0 {
                w.card_events();
            }
            if msg.data[0] & EV_TIMER != 0 {
                let _ = ipc::notify_after(events, EV_TIMER, w.tick());
            }
            continue;
        }
        let result = match (msg.label, clients.buffer(badge)) {
            (WIFI_ATTACH, _) if msg.cap != NO_CAP => {
                clients.attach(badge, msg.cap as Handle).map(|()| 0)
            }
            (_, Some(buf)) => w.request(&msg, buf),
            _ => Err(EINVAL),
        };
        let mut reply = Message::new(0);
        match result {
            Ok(v) => reply.data[0] = v,
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
    }
}
