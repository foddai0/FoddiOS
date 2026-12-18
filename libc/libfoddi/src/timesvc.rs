//! The protocol between Settings and `timed`, the time service
//! (ADR-0045). init gives `timed` an endpoint to receive on and the shell
//! a capability to call it, which the shell passes on to Settings. Each
//! reply's label is 0 or a negative error code; every reply carries the
//! status (see [`Status`]).

use crate::ipc::{self, Handle, Message};

/// The status.
pub const TIME_STATUS: u64 = 1;
/// The time server's name: reply `data[0..6]`, 48 bytes, zero padded.
pub const TIME_SERVER: u64 = 2;
/// `data[0]`: 1 to set the clock from the network, 0 to stop.
pub const TIME_SET_AUTO: u64 = 3;
/// `data[0]`: the time zone id (`foddi_locale::time::Zone::id`).
pub const TIME_SET_ZONE: u64 = 4;
/// `data[0..6]`: the server name (`host` or `host:port`, at most 48 bytes).
pub const TIME_SET_SERVER: u64 = 5;
/// Asks the server now; the reply comes when the attempt is over.
pub const TIME_SYNC: u64 = 6;
/// `data[0]`: Unix time in ms, set by hand. Refused (`EPERM`) while the
/// clock is set automatically.
pub const TIME_SET_CLOCK: u64 = 7;

/// Longest server name.
pub const SERVER_MAX: usize = 48;

/// What the time service is doing.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// The clock is set by hand.
    Manual,
    /// Waiting for a network address.
    NoNetwork,
    /// Not asked yet, or asking now.
    Waiting,
    /// The last attempt worked.
    Synced,
    /// The last attempt failed; tried again later.
    Failed,
}

impl State {
    pub fn code(self) -> u64 {
        match self {
            State::Manual => 0,
            State::NoNetwork => 1,
            State::Waiting => 2,
            State::Synced => 3,
            State::Failed => 4,
        }
    }

    pub fn from_code(code: u64) -> State {
        match code {
            1 => State::NoNetwork,
            2 => State::Waiting,
            3 => State::Synced,
            4 => State::Failed,
            _ => State::Manual,
        }
    }
}

/// A status reply: `data[0]` state, `data[1]` bit 0 automatic, `data[2]`
/// the zone id, `data[3]` when the clock was last set from the network
/// (Unix ms, 0: never), `data[4]` the correction made then (ms, signed),
/// `data[5]` the server's stratum (low byte) and the round trip in ms
/// (the rest).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Status {
    pub state: State,
    pub auto: bool,
    pub zone: u64,
    pub synced_ms: u64,
    pub offset_ms: i64,
    pub stratum: u8,
    pub delay_ms: u64,
}

impl Status {
    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.state.code(),
            self.auto as u64,
            self.zone,
            self.synced_ms,
            self.offset_ms as u64,
            self.stratum as u64 | self.delay_ms << 8,
        ];
    }

    pub fn decode(msg: &Message) -> Status {
        Status {
            state: State::from_code(msg.data[0]),
            auto: msg.data[1] & 1 != 0,
            zone: msg.data[2],
            synced_ms: msg.data[3],
            offset_ms: msg.data[4] as i64,
            stratum: msg.data[5] as u8,
            delay_ms: msg.data[5] >> 8,
        }
    }
}

/// Packs a name into message words (zero padded).
pub fn pack_name(name: &str, words: &mut [u64]) {
    let mut b = [0u8; SERVER_MAX];
    let n = name.len().min(SERVER_MAX).min(words.len() * 8);
    b[..n].copy_from_slice(&name.as_bytes()[..n]);
    for (k, w) in words.iter_mut().enumerate() {
        *w = u64::from_le_bytes(b[k * 8..k * 8 + 8].try_into().unwrap());
    }
}

/// Unpacks a name from message words into `out`; returns its length.
pub fn unpack_name(words: &[u64], out: &mut [u8; SERVER_MAX]) -> usize {
    for (k, w) in words.iter().enumerate().take(SERVER_MAX / 8) {
        out[k * 8..k * 8 + 8].copy_from_slice(&w.to_le_bytes());
    }
    out.iter().position(|&c| c == 0).unwrap_or(SERVER_MAX)
}

/// A client of `timed`.
pub struct TimeService {
    ep: Handle,
}

impl TimeService {
    pub fn new(ep: Handle) -> TimeService {
        TimeService { ep }
    }

    fn call(&self, msg: &mut Message) -> Result<Status, i64> {
        ipc::call(self.ep, msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(Status::decode(msg))
    }

    fn call1(&self, label: u64, arg: u64) -> Result<Status, i64> {
        let mut msg = Message::new(label);
        msg.data[0] = arg;
        self.call(&mut msg)
    }

    pub fn status(&self) -> Result<Status, i64> {
        self.call1(TIME_STATUS, 0)
    }

    /// The server name, written into `out`; returns its length.
    pub fn server(&self, out: &mut [u8; SERVER_MAX]) -> Result<usize, i64> {
        let mut msg = Message::new(TIME_SERVER);
        ipc::call(self.ep, &mut msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(unpack_name(&msg.data, out))
    }

    pub fn set_auto(&self, on: bool) -> Result<Status, i64> {
        self.call1(TIME_SET_AUTO, on as u64)
    }

    pub fn set_zone(&self, zone: u64) -> Result<Status, i64> {
        self.call1(TIME_SET_ZONE, zone)
    }

    pub fn set_server(&self, name: &str) -> Result<Status, i64> {
        let mut msg = Message::new(TIME_SET_SERVER);
        pack_name(name, &mut msg.data);
        self.call(&mut msg)
    }

    pub fn sync(&self) -> Result<Status, i64> {
        self.call1(TIME_SYNC, 0)
    }

    pub fn set_clock(&self, unix_ms: u64) -> Result<Status, i64> {
        self.call1(TIME_SET_CLOCK, unix_ms)
    }
}
