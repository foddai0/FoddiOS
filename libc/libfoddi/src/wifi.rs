//! Wi-Fi (ADR-0097, `docs/abi/wifi.md`): the protocol between Settings and
//! `wifid`, the Wi-Fi service, and the one between `wifid` and the driver
//! of a Wi-Fi card.
//!
//! The driver is a radio: it scans, sends and receives, and encrypts with
//! the keys it is given. `wifid` signs in to networks and is the only one
//! that knows passwords. Once a network is joined, `netd` uses the card
//! through the ordinary NIC protocol (`net::NIC_*`) on the same endpoint.
//! The driver tells its clients apart by badge, and each may only send its
//! own messages.
//!
//! Names of networks are personal data and passwords are secrets: neither
//! is ever written to the log.

use crate::fs::{BUF_SIZE, check};
use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// Badges of the card's endpoint: netd, `wifid`, and the boot test (only
/// the stand-in card answers it).
pub const CARD_NETD: u64 = 1;
pub const CARD_WIFID: u64 = 2;
pub const CARD_TEST: u64 = 3;
/// In the boot test netd's cable is the stand-in card's too, so that the
/// test can pull it out.
pub const CARD_CABLE: u64 = 4;

// ------------------------------------------------------- wifid and the card

/// Card: attach the shared buffer (`cap` = memory object).
pub const CARD_ATTACH: u64 = 32;
/// Card: signal the bits `data[0]` of the notification `cap` when
/// [`CARD_RECV`] has something.
pub const CARD_EVENTS: u64 = 33;
/// Card: reply `data[0]` the card's address (as in `NIC_INFO`), `data[1]`
/// a [`CardState`].
pub const CARD_INFO: u64 = 34;
/// Card: look for networks on every channel. The beacons and answers come
/// through [`CARD_RECV`], then one message of kind [`KIND_SCANNED`].
pub const CARD_SCAN: u64 = 35;
/// Card: forget the keys, tune to channel `data[1]` and work with the
/// access point of address `data[0]`, whose beacons come every `data[2]`
/// time units. Reply: `data[0]` rates and `data[1]` bytes of capability
/// elements for this channel, one after the other in the buffer.
pub const CARD_TUNE: u64 = 36;
/// Card: send the `data[1]` bytes in the buffer: `data[0]` is
/// [`SEND_MGMT`], [`SEND_PROTECTED`] or [`SEND_EAPOL`]. The frame leaves
/// before a key installed by the next message is used.
pub const CARD_SEND: u64 = 37;
/// Card: use the 16-byte AES key in the buffer: `data[0]` 0 for the
/// pairwise key, 1 for a group key with id `data[1]`, whose frames up to
/// number `data[2]` are old. The driver wipes the buffer.
pub const CARD_KEY: u64 = 38;
/// Card: the next received frame, copied into the buffer. Reply:
/// `data[0]` its kind, 0 when none waits; `data[1]` its length; `data[2]`
/// 1 when it came encrypted; `data[3]` the channel; `data[4]` the signal
/// in dBm (signed).
pub const CARD_RECV: u64 = 39;
/// Card: `data[0]` 1: the network is joined, data may pass; `data[1]` the
/// association id, `data[2]` a number that names the network for netd.
/// `data[0]` 0: it is left; the driver forgets the keys.
pub const CARD_LINK: u64 = 40;

/// A management frame in the clear, one to encrypt with the pairwise key,
/// and the payload of an EAPOL frame for the access point.
pub const SEND_MGMT: u64 = 0;
pub const SEND_PROTECTED: u64 = 1;
pub const SEND_EAPOL: u64 = 2;

/// Kinds of [`CARD_RECV`]: a management frame, the payload of an EAPOL
/// frame of the access point, the end of a scan.
pub const KIND_MGMT: u64 = 1;
pub const KIND_EAPOL: u64 = 2;
pub const KIND_SCANNED: u64 = 3;

/// What the card is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum CardState {
    /// No Wi-Fi card that FoddiOS knows.
    None = 0,
    /// Starting.
    Starting = 1,
    Ready = 2,
    /// It needs firmware that is not here yet.
    NoFirmware = 3,
    /// It does not work.
    Broken = 4,
}

impl CardState {
    pub fn from_code(code: u64) -> CardState {
        match code {
            1 => CardState::Starting,
            2 => CardState::Ready,
            3 => CardState::NoFirmware,
            4 => CardState::Broken,
            _ => CardState::None,
        }
    }
}

// ---------------------------------------------------- the boot test's card

/// Stand-in card: the password of its networks, made up at start. Reply:
/// 24 characters in `data[0..3]`.
pub const TEST_PASSWORD: u64 = 64;
/// Stand-in card: network `data[0]` ends the connection.
pub const TEST_KICK: u64 = 65;
/// Stand-in card: network `data[0]` is switched on (`data[1]` 1) or off.
pub const TEST_POWER: u64 = 66;
/// Stand-in card: the cable is plugged in (`data[0]` 1) or out.
pub const TEST_CABLE: u64 = 67;
/// Stand-in card: reply `data[0]` how many times network `data[0]` was
/// joined with a password.
pub const TEST_JOINED: u64 = 68;
/// The networks of the stand-in card: WPA2, WPA3 and open. The boot test
/// checks that the log never shows such a name or the password, which
/// starts with [`TEST_PASSWORD_START`].
pub const TEST_NETWORKS: [&[u8]; 3] = [b"Sim-Net Two", b"Sim-Net Three", b"Sim-Net Open"];
pub const TEST_PASSWORD_START: &[u8; 8] = b"Sim-Pass";

// ------------------------------------------------------ Settings and wifid

/// wifid: attach the shared buffer.
pub const WIFI_ATTACH: u64 = 1;
/// wifid: the state, as a [`Status`] record in the buffer.
pub const WIFI_STATUS: u64 = 2;
/// wifid: look for networks now.
pub const WIFI_SCAN: u64 = 3;
/// wifid: the networks around, as [`Network`] records in the buffer, the
/// strongest first. Reply: `data[0]` their number.
pub const WIFI_NETWORKS: u64 = 4;
/// wifid: the saved networks, as [`Network`] records (without signal).
pub const WIFI_SAVED: u64 = 5;
/// wifid: join the network whose name is the first `data[0]` bytes of the
/// buffer, with the password in the next `data[1]` bytes (none: with the
/// saved one, or an open network). `data[2]` 1: save it. The reply comes
/// at once and the result in the status. wifid wipes the password.
pub const WIFI_JOIN: u64 = 6;
/// wifid: leave the network, and join none by itself until the user picks
/// one.
pub const WIFI_LEAVE: u64 = 7;
/// wifid: forget the saved network whose name is the first `data[0]`
/// bytes of the buffer (and leave it).
pub const WIFI_FORGET: u64 = 8;
/// wifid: Wi-Fi on (`data[0]` 1) or off.
pub const WIFI_SET_ON: u64 = 9;

/// What `wifid` is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum State {
    /// The user turned Wi-Fi off.
    Off = 0,
    /// Joined to no network.
    Idle = 1,
    /// Signing in.
    Joining = 2,
    Connected = 3,
    /// The last attempt failed; `failure` says why.
    Failed = 4,
}

impl State {
    fn from_code(code: u8) -> State {
        match code {
            0 => State::Off,
            2 => State::Joining,
            3 => State::Connected,
            4 => State::Failed,
            _ => State::Idle,
        }
    }
}

/// The failure code for a network that is not near; the others are
/// `foddi_wifi::station::Failure`.
pub const FAILURE_NOT_FOUND: u8 = 0x80;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Status {
    pub card: CardState,
    pub state: State,
    pub failure: u8,
    /// The network being joined, joined, or that failed.
    pub network: Network,
    pub scanning: bool,
    /// Saved networks survive a restart (the encrypted store is open).
    pub persistent: bool,
}

/// A network in a list: `security` is a `foddi_wifi::ie::Security`.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Network {
    pub ssid: [u8; 32],
    pub ssid_len: u8,
    /// In dBm.
    pub signal: i8,
    pub channel: u8,
    pub security: u8,
    pub saved: bool,
    pub connected: bool,
}

impl Network {
    pub const SIZE: usize = 40;

    pub fn ssid(&self) -> &[u8] {
        &self.ssid[..(self.ssid_len as usize).min(32)]
    }

    pub fn encode(&self, out: &mut [u8]) {
        let flags = u8::from(self.saved) | u8::from(self.connected) << 1;
        let head = [self.ssid_len, self.signal as u8, self.channel, self.security, flags, 0, 0, 0];
        out[..8].copy_from_slice(&head);
        out[8..40].copy_from_slice(&self.ssid);
    }

    pub fn decode(b: &[u8]) -> Network {
        let mut n = Network {
            ssid: [0; 32],
            ssid_len: b[0].min(32),
            signal: b[1] as i8,
            channel: b[2],
            security: b[3],
            saved: b[4] & 1 != 0,
            connected: b[4] & 2 != 0,
        };
        n.ssid.copy_from_slice(&b[8..40]);
        n
    }
}

impl Status {
    pub const SIZE: usize = 8 + Network::SIZE;

    pub fn encode(&self, out: &mut [u8]) {
        let flags = u8::from(self.scanning) | u8::from(self.persistent) << 1;
        let head = [self.card as u8, self.state as u8, self.failure, flags, 0, 0, 0, 0];
        out[..8].copy_from_slice(&head);
        self.network.encode(&mut out[8..Status::SIZE]);
    }

    pub fn decode(b: &[u8]) -> Status {
        Status {
            card: CardState::from_code(b[0] as u64),
            state: State::from_code(b[1]),
            failure: b[2],
            scanning: b[3] & 1 != 0,
            persistent: b[3] & 2 != 0,
            network: Network::decode(&b[8..Status::SIZE]),
        }
    }
}

/// A buffer shared with a server, mapped at `addr`, attached with the
/// message `label`.
fn share(server: Handle, label: u64, addr: u64) -> Result<&'static mut [u8], i64> {
    let mem = ipc::mem_create(BUF_SIZE as u64)?;
    ipc::mem_map(mem, addr)?;
    let mut msg = Message::new(label);
    msg.cap = mem as u64;
    let sent = ipc::call(server, &mut msg).and_then(|()| check(&msg));
    if let Err(e) = sent {
        let _ = ipc::mem_unmap(addr);
        return Err(e);
    }
    // SAFETY: mapped just above, writable, BUF_SIZE bytes, and handed out
    // once. The server only touches it while it answers a call.
    Ok(unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, BUF_SIZE) })
}

/// A client of `wifid`.
pub struct Wifi {
    server: Handle,
    buf: &'static mut [u8],
}

impl Wifi {
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Wifi, i64> {
        Ok(Wifi { server, buf: share(server, WIFI_ATTACH, buf_addr)? })
    }

    fn call(&mut self, label: u64, data: [u64; 3]) -> Result<u64, i64> {
        let mut msg = Message::new(label);
        msg.data[..3].copy_from_slice(&data);
        ipc::call(self.server, &mut msg)?;
        check(&msg)?;
        Ok(msg.data[0])
    }

    pub fn status(&mut self) -> Result<Status, i64> {
        self.call(WIFI_STATUS, [0; 3])?;
        Ok(Status::decode(self.buf))
    }

    pub fn scan(&mut self) -> Result<(), i64> {
        self.call(WIFI_SCAN, [0; 3]).map(|_| ())
    }

    fn list(&mut self, label: u64, out: &mut [Network]) -> Result<usize, i64> {
        let n = (self.call(label, [0; 3])? as usize).min(out.len());
        for (o, b) in out[..n].iter_mut().zip(self.buf.chunks_exact(Network::SIZE)) {
            *o = Network::decode(b);
        }
        Ok(n)
    }

    /// The networks around; returns how many.
    pub fn networks(&mut self, out: &mut [Network]) -> Result<usize, i64> {
        self.list(WIFI_NETWORKS, out)
    }

    pub fn saved(&mut self, out: &mut [Network]) -> Result<usize, i64> {
        self.list(WIFI_SAVED, out)
    }

    /// Starts to join a network; an empty password means the saved one, or
    /// an open network.
    pub fn join(&mut self, ssid: &[u8], password: &[u8], save: bool) -> Result<(), i64> {
        if ssid.is_empty() || ssid.len() > 32 || password.len() > 64 {
            return Err(EINVAL);
        }
        let n = ssid.len();
        self.buf[..n].copy_from_slice(ssid);
        self.buf[n..n + password.len()].copy_from_slice(password);
        let r = self.call(WIFI_JOIN, [n as u64, password.len() as u64, save as u64]);
        // wifid wiped it; if it could not be reached, nobody did.
        self.buf[n..n + password.len()].fill(0);
        core::hint::black_box(&self.buf);
        r.map(|_| ())
    }

    pub fn leave(&mut self) -> Result<(), i64> {
        self.call(WIFI_LEAVE, [0; 3]).map(|_| ())
    }

    pub fn forget(&mut self, ssid: &[u8]) -> Result<(), i64> {
        if ssid.is_empty() || ssid.len() > 32 {
            return Err(EINVAL);
        }
        self.buf[..ssid.len()].copy_from_slice(ssid);
        self.call(WIFI_FORGET, [ssid.len() as u64, 0, 0]).map(|_| ())
    }

    pub fn set_on(&mut self, on: bool) -> Result<(), i64> {
        self.call(WIFI_SET_ON, [on as u64, 0, 0]).map(|_| ())
    }
}

/// A received frame, still in the buffer of the [`Card`].
#[derive(Clone, Copy)]
pub struct Received {
    pub kind: u64,
    pub len: usize,
    pub decrypted: bool,
    pub channel: u8,
    pub signal: i8,
}

/// The card, as `wifid` sees it.
pub struct Card {
    driver: Handle,
    pub buf: &'static mut [u8],
}

impl Card {
    /// Fails when there is no card (nobody holds the endpoint). `events`
    /// gets `bits` when a frame waits.
    pub fn connect(driver: Handle, buf_addr: u64, events: Handle, bits: u64) -> Result<Card, i64> {
        let buf = share(driver, CARD_ATTACH, buf_addr)?;
        let mut msg = Message::new(CARD_EVENTS);
        msg.data[0] = bits;
        msg.cap = events as u64;
        ipc::call(driver, &mut msg)?;
        check(&msg)?;
        Ok(Card { driver, buf })
    }

    fn call(&mut self, label: u64, data: [u64; 3]) -> Result<Message, i64> {
        let mut msg = Message::new(label);
        msg.data[..3].copy_from_slice(&data);
        ipc::call(self.driver, &mut msg)?;
        check(&msg)?;
        Ok(msg)
    }

    /// The card's address and state.
    pub fn info(&mut self) -> Result<([u8; 6], CardState), i64> {
        let m = self.call(CARD_INFO, [0; 3])?;
        Ok((mac_from(m.data[0]), CardState::from_code(m.data[1])))
    }

    pub fn scan(&mut self) -> Result<(), i64> {
        self.call(CARD_SCAN, [0; 3]).map(|_| ())
    }

    /// Returns the card's rates and capability elements for the channel.
    pub fn tune(&mut self, ap: [u8; 6], channel: u8, beacon: u16) -> Result<(&[u8], &[u8]), i64> {
        let m = self.call(CARD_TUNE, [mac_bits(ap), channel as u64, beacon as u64])?;
        let rates = (m.data[0] as usize).min(self.buf.len());
        let end = (rates + m.data[1] as usize).min(self.buf.len());
        Ok((&self.buf[..rates], &self.buf[rates..end]))
    }

    pub fn send(&mut self, kind: u64, frame: &[u8]) -> Result<(), i64> {
        self.buf.get_mut(..frame.len()).ok_or(EINVAL)?.copy_from_slice(frame);
        self.call(CARD_SEND, [kind, frame.len() as u64, 0]).map(|_| ())
    }

    pub fn key(&mut self, key: &[u8; 16], group: Option<(u8, u64)>) -> Result<(), i64> {
        self.buf[..16].copy_from_slice(key);
        let (id, seen) = group.unwrap_or((0, 0));
        let r = self.call(CARD_KEY, [group.is_some() as u64, id as u64, seen]).map(|_| ());
        self.buf[..16].fill(0);
        core::hint::black_box(&self.buf);
        r
    }

    /// The next frame, copied to the start of `buf`.
    pub fn receive(&mut self) -> Option<Received> {
        let m = self.call(CARD_RECV, [0; 3]).ok()?;
        (m.data[0] != 0).then_some(Received {
            kind: m.data[0],
            len: (m.data[1] as usize).min(self.buf.len()),
            decrypted: m.data[2] & 1 != 0,
            channel: m.data[3] as u8,
            signal: m.data[4] as i8,
        })
    }

    /// Joined (with the association id and the network's number for netd),
    /// or left.
    pub fn link(&mut self, joined: Option<(u16, u64)>) -> Result<(), i64> {
        let (aid, network) = joined.unwrap_or((0, 0));
        self.call(CARD_LINK, [joined.is_some() as u64, aid as u64, network]).map(|_| ())
    }
}

/// An address as the messages carry it: byte 0 in the lowest byte.
pub fn mac_bits(mac: [u8; 6]) -> u64 {
    mac.iter().rev().fold(0, |v, b| v << 8 | *b as u64)
}

pub fn mac_from(bits: u64) -> [u8; 6] {
    core::array::from_fn(|i| (bits >> (8 * i)) as u8)
}
