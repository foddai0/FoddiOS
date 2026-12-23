//! A Wi-Fi card and three access points that exist only in this program,
//! for the boot test (`wifitest`): QEMU has no Wi-Fi card. It speaks the
//! card protocol (`libfoddi::wifi`) like a real driver, every frame is
//! encrypted for real, and what the access points receive goes out through
//! the machine's wired card, so a page opened over the simulated Wi-Fi
//! comes from a real server. The same wired card is also netd's cable here,
//! which the test plugs in and out.
//!
//! Capabilities: 0 = the card's endpoint (RECV), 1 = netd's event
//! notification (SEND), 2 = the wired card's endpoint (SEND), 3 = the
//! notification the wired driver signals (all rights).
//!
//! The password is made up at each start and only the test program can ask
//! for it. A release image never starts this program.

#![no_std]
#![no_main]

use foddi_wifi::Mac;
use foddi_wifi::ap::{Air, Ap};
use foddi_wifi::eapol::GroupKey;
use foddi_wifi::frame::{Frame, Mgmt};
use foddi_wifi::ie::Security;
use foddi_wifi::soft::{Heard, Part, SoftCard};
use foddi_wifi::station::{Key, Radio};
use libfoddi::fs::{BUF_SIZE, Clients};
use libfoddi::ipc::{self, Handle, Message, NO_CAP, NOTIFICATION};
use libfoddi::net;
use libfoddi::println;
use libfoddi::syscall::{EAGAIN, EINVAL, EPERM, random};
use libfoddi::wifi::*;

libfoddi::entry!(main);

const ENDPOINT: Handle = 0;
const NETD_EVENTS: Handle = 1;
const WIRED: Handle = 2;
const EVENTS: Handle = 3;

const WIRED_BUF: u64 = 0x1000_0000;
const CLIENTS_BASE: u64 = 0x4000_0000;

const APS: usize = 3;
const SECURITY: [Security; APS] = [Security::Wpa2, Security::Wpa3, Security::Open];
const CHANNELS: [u8; APS] = [6, 36, 11];
const SIGNAL: [i8; APS] = [-48, -61, -72];

/// Rates in units of 500 kb/s: 6 to 54 Mb/s.
const CARD_RATES: [u8; 8] = [12, 18, 24, 36, 48, 72, 96, 108];

/// Frames on their way, oldest first; what does not fit is lost, as on
/// the air.
struct Queue<const N: usize> {
    frames: [(u64, u64, Frame); N],
    first: usize,
    len: usize,
}

impl<const N: usize> Queue<N> {
    const fn new() -> Self {
        Queue { frames: [const { (0, 0, Frame::new()) }; N], first: 0, len: 0 }
    }

    fn push(&mut self, kind: u64, info: u64, f: &[u8]) {
        if self.len < N {
            self.frames[(self.first + self.len) % N] = (kind, info, Frame::from(f));
            self.len += 1;
        }
    }

    fn pop(&mut self) -> Option<&(u64, u64, Frame)> {
        if self.len == 0 {
            return None;
        }
        let i = self.first;
        self.first = (i + 1) % N;
        self.len -= 1;
        Some(&self.frames[i])
    }
}

/// The side of the access points: frames for the station, and the wire.
struct Ether {
    to_station: &'static mut Queue<8>,
    wired: &'static mut [u8],
}

impl Air for Ether {
    fn transmit(&mut self, frame: &[u8]) {
        self.to_station.push(0, 0, frame);
    }

    fn deliver(&mut self, ether: &[u8]) {
        if ether.len() > self.wired.len() {
            return;
        }
        self.wired[..ether.len()].copy_from_slice(ether);
        let mut msg = Message::new(net::NIC_SEND);
        msg.data[0] = ether.len() as u64;
        let _ = ipc::call(WIRED, &mut msg);
    }

    fn random(&mut self, out: &mut [u8]) {
        random(out)
    }
}

struct Sim {
    mac: Mac,
    aps: [Ap; APS],
    on: [bool; APS],
    air: Ether,
    card: SoftCard,
    /// The access point the card is tuned to.
    tuned: Option<usize>,
    /// Joined: the network's number for netd.
    link: Option<u64>,
    last_network: u64,
    encrypted: bool,
    for_wifid: &'static mut Queue<16>,
    for_netd: &'static mut Queue<64>,
    /// The simulated cable is in; its frames for netd.
    cable: bool,
    for_cable: &'static mut Queue<64>,
    /// `wifid`'s notification and its bits.
    wifid: Option<(Handle, u64)>,
    password: [u8; 24],
}

// The queues are larger than the stack. Each is borrowed once, in `main`.
static mut TO_STATION: Queue<8> = Queue::new();
static mut FOR_WIFID: Queue<16> = Queue::new();
static mut FOR_NETD: Queue<64> = Queue::new();
static mut FOR_CABLE: Queue<64> = Queue::new();

impl Sim {
    fn queue_for_wifid(&mut self, kind: u64, decrypted: bool, ap: usize, f: &[u8]) {
        let info = decrypted as u64 | (ap as u64) << 8;
        self.for_wifid.push(kind, info, f);
        if let Some((n, bits)) = self.wifid {
            let _ = ipc::notify_signal(n, bits);
        }
    }

    /// Carries frames both ways until nothing moves.
    fn run(&mut self) {
        let before = self.for_netd.len;
        loop {
            let mut idle = true;
            while let Some(f) = self.card.next_frame() {
                idle = false;
                if let Some(i) = self.tuned.filter(|&i| self.on[i]) {
                    self.aps[i].input(&f, &mut self.air);
                }
            }
            while let Some((_, _, f)) = self.air.to_station.pop() {
                idle = false;
                let Some(h) = self.card.hear(f) else { continue };
                self.heard(&h);
            }
            if idle {
                break;
            }
        }
        if self.for_netd.len > before {
            let _ = ipc::notify_signal(NETD_EVENTS, 1);
        }
    }

    fn heard(&mut self, h: &Heard) {
        let Some(ap) = self.tuned else { return };
        if h.management {
            return self.queue_for_wifid(KIND_MGMT, h.decrypted, ap, &h.frame);
        }
        let pass = self.link.is_some() && (h.decrypted || !self.encrypted);
        let mac = self.aps[ap].mac;
        h.ethernet(&mac, &mut |part| match part {
            Part::Eapol(p) => self.queue_for_wifid(KIND_EAPOL, h.decrypted, ap, p),
            Part::Ethernet(e) if pass => self.for_netd.push(0, 0, e),
            Part::Ethernet(_) => {}
        });
    }

    /// Frames of the wired card go to the access point the station is at.
    fn wired_frames(&mut self) {
        loop {
            let mut msg = Message::new(net::NIC_RECV);
            if ipc::call(WIRED, &mut msg).is_err() || msg.label != 0 || msg.data[0] == 0 {
                break;
            }
            let f = Frame::from(&self.air.wired[..(msg.data[0] as usize).min(1600)]);
            if self.cable {
                self.for_cable.push(0, 0, &f);
                let _ = ipc::notify_signal(NETD_EVENTS, 1);
            }
            if let Some(i) = self.tuned.filter(|&i| self.on[i]) {
                self.aps[i].send_ethernet(&f, &mut self.air);
            }
            self.run();
        }
    }

    fn set_link(&mut self, network: Option<u64>) {
        self.link = network;
        if let Some(n) = network {
            self.last_network = n;
        } else {
            self.card.tune(&[0; 6]);
            self.tuned = None;
            self.encrypted = false;
        }
        let _ = ipc::notify_signal(NETD_EVENTS, net::NIC_LINK_EVENT);
    }

    fn netd(&mut self, msg: &Message, buf: &mut [u8]) -> Result<[u64; 5], i64> {
        match msg.label {
            net::NIC_INFO => {
                let up = if self.link.is_some() { net::LINK_UP } else { 0 };
                Ok([mac_bits(self.mac), net::LINK_KNOWN | up, self.last_network, 0, 0])
            }
            net::NIC_SEND => {
                let f = buf.get(..msg.data[0] as usize).ok_or(EINVAL)?;
                // Like a real access point, refuse frames in another name.
                if self.link.is_some() && f.len() >= 14 && f[6..12] == self.mac {
                    self.card.send_ethernet(f);
                    self.run();
                }
                Ok([0; 5])
            }
            net::NIC_RECV => {
                let Some((_, _, f)) = self.for_netd.pop() else { return Ok([0; 5]) };
                buf[..f.len()].copy_from_slice(f);
                Ok([f.len() as u64, 0, 0, 0, 0])
            }
            _ => Err(EINVAL),
        }
    }

    /// netd's cable: straight to the wired card.
    fn cable(&mut self, msg: &Message, buf: &mut [u8]) -> Result<[u64; 5], i64> {
        match msg.label {
            net::NIC_INFO => {
                let up = if self.cable { net::LINK_UP } else { 0 };
                Ok([mac_bits(self.mac), net::LINK_KNOWN | up, 0, 0, 0])
            }
            net::NIC_SEND => {
                let f = buf.get(..msg.data[0] as usize).ok_or(EINVAL)?;
                if self.cable {
                    self.air.deliver(f);
                }
                Ok([0; 5])
            }
            net::NIC_RECV => {
                let Some((_, _, f)) = self.for_cable.pop() else { return Ok([0; 5]) };
                buf[..f.len()].copy_from_slice(f);
                Ok([f.len() as u64, 0, 0, 0, 0])
            }
            _ => Err(EINVAL),
        }
    }

    fn wifid(&mut self, msg: &Message, buf: &mut [u8]) -> Result<[u64; 5], i64> {
        let d = &msg.data;
        match msg.label {
            CARD_EVENTS if msg.cap != NO_CAP => {
                self.wifid = Some((msg.cap as Handle, d[0]));
            }
            CARD_INFO => return Ok([mac_bits(self.mac), CardState::Ready as u64, 0, 0, 0]),
            CARD_SCAN => {
                let on = self.on;
                for i in (0..APS).filter(|&i| on[i]) {
                    let f = self.aps[i].beacon();
                    self.queue_for_wifid(KIND_MGMT, false, i, &f);
                }
                self.queue_for_wifid(KIND_SCANNED, false, 0, &[]);
            }
            CARD_TUNE => {
                let ap = mac_from(d[0]);
                self.tuned = self.aps.iter().position(|a| a.mac == ap && a.channel as u64 == d[1]);
                self.encrypted = false;
                self.card.tune(&ap);
                buf[..CARD_RATES.len()].copy_from_slice(&CARD_RATES);
                return Ok([CARD_RATES.len() as u64, 0, 0, 0, 0]);
            }
            CARD_SEND => {
                let f = Frame::from(buf.get(..d[1] as usize).ok_or(EINVAL)?);
                match d[0] {
                    SEND_MGMT | SEND_PROTECTED => {
                        Mgmt::parse(&f).ok_or(EINVAL)?;
                        self.card.send_mgmt(&f, d[0] == SEND_PROTECTED);
                    }
                    SEND_EAPOL => self.card.send_eapol(&f),
                    _ => return Err(EINVAL),
                }
                self.run();
            }
            CARD_KEY => {
                let mut key = [0; 16];
                key.copy_from_slice(&buf[..16]);
                buf[..16].fill(0);
                if d[0] == 0 {
                    self.card.install(Key::Pairwise(&key));
                    self.encrypted = true;
                } else {
                    self.card.install(Key::Group(&GroupKey { id: d[1] as u8, key, pn: d[2] }));
                }
            }
            CARD_RECV => {
                let Some((kind, info, f)) = self.for_wifid.pop() else { return Ok([0; 5]) };
                let ap = (info >> 8) as usize;
                buf[..f.len()].copy_from_slice(f);
                let signal = SIGNAL[ap] as i64 as u64;
                return Ok([*kind, f.len() as u64, info & 1, CHANNELS[ap] as u64, signal]);
            }
            CARD_LINK => self.set_link((d[0] == 1).then_some(d[2])),
            _ => return Err(EINVAL),
        }
        Ok([0; 5])
    }

    fn test(&mut self, msg: &Message) -> Result<[u64; 5], i64> {
        let i = (msg.data[0] as usize).min(APS - 1);
        match msg.label {
            TEST_PASSWORD => {
                let w = |k: usize| u64::from_le_bytes(self.password[k..k + 8].try_into().unwrap());
                return Ok([w(0), w(8), w(16), 0, 0]);
            }
            TEST_KICK => {
                self.aps[i].kick(self.mac, 1, true, &mut self.air);
                self.run();
            }
            TEST_JOINED => return Ok([self.aps[i].joined as u64, 0, 0, 0, 0]),
            TEST_POWER => self.on[i] = msg.data[1] != 0,
            TEST_CABLE => {
                self.cable = msg.data[0] != 0;
                let _ = ipc::notify_signal(NETD_EVENTS, net::NIC_LINK_EVENT);
            }
            _ => return Err(EINVAL),
        }
        Ok([0; 5])
    }
}

/// Joins the wired card like netd does; returns its address and the buffer.
fn wired() -> Result<(Mac, &'static mut [u8]), i64> {
    let mem = ipc::mem_create(BUF_SIZE as u64)?;
    ipc::mem_map(mem, WIRED_BUF)?;
    let mut msg = Message::new(net::NIC_ATTACH);
    msg.cap = mem as u64;
    ipc::call(WIRED, &mut msg)?;
    libfoddi::fs::check(&msg)?;
    let mut msg = Message::new(net::NIC_INFO);
    ipc::call(WIRED, &mut msg)?;
    libfoddi::fs::check(&msg)?;
    // SAFETY: mapped above, BUF_SIZE bytes, writable, used by `Ether` only.
    let buf = unsafe { core::slice::from_raw_parts_mut(WIRED_BUF as *mut u8, BUF_SIZE) };
    Ok((mac_from(msg.data[0]), buf))
}

fn main() -> i32 {
    // The station has the wired card's address: the wire then delivers
    // its frames without any trick.
    let (mac, wired) = match wired() {
        Ok(w) => w,
        Err(e) => {
            println!("wifi-sim: no wired card to carry the frames: error {e}");
            return 1;
        }
    };
    let mut password = [0; 24];
    random(&mut password);
    password.iter_mut().for_each(|b| *b = b"abcdefghijkmnpqrstuvwxyz23456789"[*b as usize & 31]);
    password[..8].copy_from_slice(TEST_PASSWORD_START);
    // SAFETY: single-threaded, and these are the only references to the
    // four statics.
    let (to_station, for_wifid, for_netd, for_cable) = unsafe {
        (
            &mut *core::ptr::addr_of_mut!(TO_STATION),
            &mut *core::ptr::addr_of_mut!(FOR_WIFID),
            &mut *core::ptr::addr_of_mut!(FOR_NETD),
            &mut *core::ptr::addr_of_mut!(FOR_CABLE),
        )
    };
    let mut air = Ether { to_station, wired };
    let aps = core::array::from_fn(|i| {
        let secret: &[u8] = if SECURITY[i] == Security::Open { &[] } else { &password };
        let id = [2, 0xfd, 0, 0, 0, i as u8 + 1];
        Ap::new(id, TEST_NETWORKS[i], secret, SECURITY[i], CHANNELS[i], &mut air)
    });
    let mut sim = Sim {
        mac,
        aps,
        on: [true; APS],
        air,
        card: SoftCard::new(mac, random),
        tuned: None,
        link: None,
        last_network: 0,
        encrypted: false,
        for_wifid,
        for_netd,
        cable: false,
        for_cable,
        wifid: None,
        password,
    };
    if ipc::notify_bind(ENDPOINT, EVENTS).is_err() {
        println!("wifi-sim: cannot bind the wired card's events");
        return 1;
    }
    println!("wifi-sim: ready, a stand-in Wi-Fi card with {APS} networks (boot test only)");
    let mut clients = Clients::new(CLIENTS_BASE);
    let mut msg = Message::new(0);
    loop {
        let Ok((token, badge)) = ipc::recv_badged(ENDPOINT, &mut msg) else { return 1 };
        if msg.label == NOTIFICATION {
            sim.wired_frames();
            continue;
        }
        let attach = (matches!(badge, CARD_NETD | CARD_CABLE) && msg.label == net::NIC_ATTACH)
            || (badge == CARD_WIFID && msg.label == CARD_ATTACH);
        let result = if attach && msg.cap != NO_CAP {
            clients.attach(badge, msg.cap as Handle).map(|()| [0; 5])
        } else {
            match (badge, clients.buffer(badge)) {
                (CARD_NETD, Some(b)) => sim.netd(&msg, b),
                (CARD_CABLE, Some(b)) => sim.cable(&msg, b),
                (CARD_WIFID, Some(b)) => sim.wifid(&msg, b),
                (CARD_TEST, _) => sim.test(&msg),
                (CARD_NETD | CARD_WIFID | CARD_CABLE, None) => Err(EAGAIN),
                _ => Err(EPERM),
            }
        };
        let mut reply = Message::new(0);
        match result {
            Ok(d) => reply.data[..5].copy_from_slice(&d),
            Err(e) => reply.label = e as u64,
        }
        let _ = ipc::reply(token, &reply);
    }
}
