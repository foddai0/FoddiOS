//! The protocol between Settings and `nvgpu`, the NVIDIA GPU driver
//! (ADR-0049). init gives devmgr an endpoint that devmgr passes on to the
//! driver when it finds a supported card, and closes otherwise: calls then
//! fail at once (`EPIPE`), which means "no NVIDIA card". The shell gets a
//! capability to call it, which it passes on to Settings.
//!
//! The card needs NVIDIA's GSP firmware, which FoddiOS does not ship. The
//! driver downloads the licence the firmware comes with only when asked
//! ([`GPU_FETCH_LICENCE`]), hands its text to Settings to show
//! ([`GPU_READ_LICENCE`]), and downloads the firmware only after the user
//! accepted that exact text ([`GPU_ACCEPT`], with the text's SHA-256).
//! Each reply's label is 0 or a negative error code; every reply carries
//! the [`Status`].

use crate::ipc::{self, Handle, Message};

/// The status.
pub const GPU_STATUS: u64 = 1;
/// Downloads the licence (in the background): the state goes to
/// [`State::FetchingLicence`], then [`State::Licence`] or
/// [`State::Failed`].
pub const GPU_FETCH_LICENCE: u64 = 2;
/// Copies the licence text into the memory object in the message
/// (writable, at least [`LICENCE_MAX`] bytes); `data[0]` of the reply is
/// its length. `EAGAIN` while the licence is not downloaded.
pub const GPU_READ_LICENCE: u64 = 3;
/// The user accepted the licence: `data[0..4]` is the SHA-256 of the text
/// shown (four little-endian words). Refused (`EINVAL`) unless it is the
/// downloaded text's; then the firmware download starts (in the
/// background): [`State::Downloading`], then [`State::Ready`] or
/// [`State::Failed`].
pub const GPU_ACCEPT: u64 = 4;
/// The user declined the licence: nothing is downloaded.
pub const GPU_DECLINE: u64 = 5;

/// The longest licence text the driver hands out.
pub const LICENCE_MAX: usize = 8192;

/// What the driver is doing, `data[0]` of a status reply.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    /// The card needs firmware that this version of FoddiOS cannot
    /// download yet (a chip without a firmware set).
    Unsupported,
    /// Waiting for the user to look at the licence.
    NeedsLicence,
    FetchingLicence,
    /// The licence is downloaded and waits for an answer.
    Licence,
    /// The user declined the licence.
    Declined,
    Downloading,
    /// The firmware is downloaded and verified.
    Ready,
    /// The last download failed (`error`); the request can be repeated.
    Failed,
}

impl State {
    pub fn code(self) -> u64 {
        match self {
            State::Unsupported => 0,
            State::NeedsLicence => 1,
            State::FetchingLicence => 2,
            State::Licence => 3,
            State::Declined => 4,
            State::Downloading => 5,
            State::Ready => 6,
            State::Failed => 7,
        }
    }

    pub fn from_code(code: u64) -> State {
        match code {
            1 => State::NeedsLicence,
            2 => State::FetchingLicence,
            3 => State::Licence,
            4 => State::Declined,
            5 => State::Downloading,
            6 => State::Ready,
            7 => State::Failed,
            _ => State::Unsupported,
        }
    }
}

/// A status reply: `data[0]` state, `data[1]` bytes downloaded,
/// `data[2]` bytes to download, `data[3]` the last error (0: none),
/// `data[4]` and `data[5]` the card's PMC_BOOT_0 and PMC_BOOT_42
/// registers (`foddi_nvgpu::Chip::decode` names the chip).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Status {
    pub state: State,
    pub done: u64,
    pub total: u64,
    pub error: i64,
    pub boot0: u32,
    pub boot42: u32,
}

impl Status {
    pub fn encode(&self, msg: &mut Message) {
        msg.data = [
            self.state.code(),
            self.done,
            self.total,
            self.error as u64,
            self.boot0 as u64,
            self.boot42 as u64,
        ];
    }

    pub fn decode(msg: &Message) -> Status {
        Status {
            state: State::from_code(msg.data[0]),
            done: msg.data[1],
            total: msg.data[2],
            error: msg.data[3] as i64,
            boot0: msg.data[4] as u32,
            boot42: msg.data[5] as u32,
        }
    }
}

/// Packs a SHA-256 digest into four message words.
pub fn digest_words(d: &[u8; 32]) -> [u64; 4] {
    let mut w = [0u64; 4];
    for (i, word) in w.iter_mut().enumerate() {
        *word = u64::from_le_bytes(d[i * 8..i * 8 + 8].try_into().unwrap());
    }
    w
}

/// A client of the driver.
pub struct Gpu {
    ep: Handle,
}

impl Gpu {
    pub const fn new(ep: Handle) -> Gpu {
        Gpu { ep }
    }

    fn call(&self, msg: &mut Message) -> Result<Status, i64> {
        ipc::call(self.ep, msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(Status::decode(msg))
    }

    /// The status; `Err(EPIPE)` when there is no NVIDIA card.
    pub fn status(&self) -> Result<Status, i64> {
        self.call(&mut Message::new(GPU_STATUS))
    }

    pub fn fetch_licence(&self) -> Result<Status, i64> {
        self.call(&mut Message::new(GPU_FETCH_LICENCE))
    }

    /// Copies the licence into `mem` (mapped by the caller); returns its
    /// length.
    pub fn read_licence(&self, mem: Handle) -> Result<usize, i64> {
        let mut msg = Message::new(GPU_READ_LICENCE);
        msg.cap = mem as u64;
        ipc::call(self.ep, &mut msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(msg.data[0] as usize)
    }

    /// Accepts the licence whose text has SHA-256 `digest`.
    pub fn accept(&self, digest: &[u8; 32]) -> Result<Status, i64> {
        let mut msg = Message::new(GPU_ACCEPT);
        msg.data[..4].copy_from_slice(&digest_words(digest));
        self.call(&mut msg)
    }

    pub fn decline(&self) -> Result<Status, i64> {
        self.call(&mut Message::new(GPU_DECLINE))
    }
}
