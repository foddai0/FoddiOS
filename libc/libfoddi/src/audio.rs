//! Sound: the protocol between a sound card driver and `audiod`, the
//! protocol between programs and `audiod`, and a client for programs.
//! See `docs/abi/audio.md` and ADR-0083.
//!
//! The path is `devmgr -> driver <- audiod <- programs`. The driver owns
//! one playback and one capture stream of the card, always in the device
//! format (48 kHz, 16-bit signed little-endian, stereo); `audiod` mixes
//! the playback streams programs open into that one stream and hands the
//! captured sound to every capture stream.
//!
//! As with filesystems, each client shares one buffer with its server
//! (`ATTACH`), keyed by the badge of its endpoint capability. A reply's
//! label is 0 on success or a negative error code.

use crate::fs::BUF_SIZE;
use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// The device format: samples per second.
pub const RATE: u32 = 48_000;
/// The device format: interleaved channels.
pub const CHANNELS: u32 = 2;
/// The device format: bytes per frame (16-bit samples, both channels).
pub const FRAME: usize = 4;

/// Driver: attach the shared buffer (`cap` = memory object).
pub const DEV_ATTACH: u64 = 1;
/// Driver: the card. Reply: `data[0]` rate, `data[1]` channels,
/// `data[2]` flags (`CAN_PLAY`, `CAN_CAPTURE`), `data[3]` the codec's
/// vendor and device id (vendor in the high 16 bits).
pub const DEV_INFO: u64 = 2;
/// Driver: queue `data[0]` bytes of the buffer for playback. Reply:
/// `data[0]` the bytes taken (fewer when the card's ring is full).
pub const DEV_PLAY: u64 = 3;
/// Driver: playback state. Reply: `data[0]` bytes the ring can still
/// take, `data[1]` bytes queued and not played yet, `data[2]` frames
/// played since the driver started.
pub const DEV_STATE: u64 = 4;
/// Driver: start (`data[0]` 1) or stop (0) capturing.
pub const DEV_CAPTURE: u64 = 5;
/// Driver: copy the sound captured since the last call into the buffer.
/// Reply: `data[0]` its length in bytes.
pub const DEV_RECORD: u64 = 6;

/// `DEV_INFO` flag: the card has an output path.
pub const CAN_PLAY: u64 = 1;
/// `DEV_INFO` flag: the card has an input path.
pub const CAN_CAPTURE: u64 = 2;
/// `AUDIO_INFO` flag: there is an input, but the program may not record
/// (yet): the user has not allowed it (ADR-0090).
pub const ASK_CAPTURE: u64 = 4;
/// Driver: signal the notification `cap` with `data[0]` after each part
/// (about 10 ms) played or captured, and with `data[1]` when another
/// output or input is in use.
pub const DEV_WATCH: u64 = 7;
/// Driver: the output (`data[1]` `PLAYBACK`) or input (`CAPTURE`) number
/// `data[0]`. Reply: `data[0]` how many there are, `data[1]` its kind
/// (`foddi_sound::codec::Kind`, 0 past the last), `data[2]` `PORT_*`
/// flags, `data[3]` its id.
pub const DEV_PORT: u64 = 8;
/// Driver: use the port with id `data[0]` (0: choose by the plugs) in
/// direction `data[1]`.
pub const DEV_USE: u64 = 9;

/// `DEV_PORT` flag: sound goes through this port.
pub const PORT_IN_USE: u64 = 1;
/// `DEV_PORT` flag: nothing is plugged in.
pub const PORT_EMPTY: u64 = 2;

/// Badge bit of an audiod capability that may record without the user's
/// permission (ADR-0084): only the sound test's programs carry it. Other
/// programs record when the user allowed them (ADR-0090).
pub const MAY_CAPTURE: u64 = 1 << 48;
/// Badge bit of an audiod capability that may change the sound settings
/// and permissions: Settings. (The shell's capability has no badge at
/// all, which allows the same.)
pub const MAY_CONTROL: u64 = 1 << 49;

/// audiod: attach the shared buffer. Reply: `data[0]` the session, which
/// every later call names in `data[5]` (several processes may share a
/// capability's badge).
pub const AUDIO_ATTACH: u64 = 1;
/// audiod: the device. Reply as `DEV_INFO`.
pub const AUDIO_INFO: u64 = 2;
/// audiod: open a stream, `data[0]` `PLAYBACK` or `CAPTURE`. Reply:
/// `data[0]` the stream's number.
pub const AUDIO_OPEN: u64 = 3;
/// audiod: queue `data[1]` bytes of the buffer on playback stream
/// `data[0]`. Reply: `data[0]` the bytes taken (fewer when the stream's
/// queue is full; the program writes the rest later).
pub const AUDIO_WRITE: u64 = 4;
/// audiod: copy what capture stream `data[0]` recorded into the buffer.
/// Reply: `data[0]` its length in bytes.
pub const AUDIO_READ: u64 = 5;
/// audiod: state of stream `data[0]`. Reply: `data[0]` bytes queued and
/// not played yet (playback) or waiting to be read (capture), `data[1]`
/// frames played or captured since the stream opened, `data[2]` bytes
/// the stream's queue can still take.
pub const AUDIO_STATE: u64 = 6;
/// audiod: set the gain of stream `data[0]` to `data[1]`/256 (0 silent,
/// 256 unchanged, at most 1024).
pub const AUDIO_GAIN: u64 = 7;
/// audiod: close stream `data[0]`. A playback stream still plays what it
/// queued (`data[1]` 1 drops it instead).
pub const AUDIO_CLOSE: u64 = 8;
/// audiod: end the session, closing its streams and forgetting its buffer.
pub const AUDIO_DETACH: u64 = 9;

/// audiod: the sound settings. Reply: `data[0]` the volume (0-100),
/// `data[1]` 1 when muted; with control also `data[2]` 1 when programs
/// may use the microphone at all, `data[3]` the open capture streams,
/// `data[4]` and `data[5]` the output and input the user chose (0: by the
/// plugs).
pub const AUDIO_SOUND: u64 = 10;
/// audiod (control): set `data[0]` (`SET_*`) to `data[1]`.
pub const AUDIO_SET: u64 = 11;
/// audiod (control): signal the notification `cap` with `data[0]` when
/// the settings, the recording streams, the ports or a program's request
/// change; until the session ends.
pub const AUDIO_WATCH: u64 = 12;
/// audiod (control): as `DEV_PORT`.
pub const AUDIO_PORT: u64 = 13;
/// audiod (control): capabilities with badge `data[0]` belong to the
/// program whose path is the buffer's first `data[1]` bytes.
pub const AUDIO_PROGRAM: u64 = 14;
/// audiod (control): the user's answer number `data[0]`. Reply: the
/// program's path in the buffer, `data[0]` its length (0 past the last),
/// `data[1]` 1 when it may record.
pub const AUDIO_ANSWER: u64 = 15;
/// audiod (control): the user's answer for the program whose path is the
/// buffer's first `data[1]` bytes: `data[0]` `DENY`, `ALLOW` or `FORGET`.
pub const AUDIO_PERMIT: u64 = 16;
/// audiod (control): the program that wanted to record and waits for the
/// user's answer. Reply: its path in the buffer, `data[0]` its length (0:
/// none).
pub const AUDIO_ASKING: u64 = 17;
/// audiod (control): who owns capture stream number `data[0]` of the open
/// ones. Reply: the program's path in the buffer, `data[0]` its length (0
/// when it is not known).
pub const AUDIO_RECORDER: u64 = 18;
/// audiod (control): take the settings file in the buffer's first
/// `data[0]` bytes (`foddi_sound::settings`).
pub const AUDIO_LOAD: u64 = 19;
/// audiod (control): write the settings file into the buffer. Reply:
/// `data[0]` its length.
pub const AUDIO_SAVE: u64 = 20;

pub const SET_VOLUME: u64 = 0;
pub const SET_MUTED: u64 = 1;
pub const SET_MICROPHONE: u64 = 2;
pub const SET_OUTPUT: u64 = 3;
pub const SET_INPUT: u64 = 4;

pub const DENY: u64 = 0;
pub const ALLOW: u64 = 1;
pub const FORGET: u64 = 2;

/// `AUDIO_OPEN`: a playback stream.
pub const PLAYBACK: u64 = 0;
/// `AUDIO_OPEN`: a capture stream.
pub const CAPTURE: u64 = 1;

/// The bytes of one stream's queue in audiod: about 680 ms.
pub const STREAM_QUEUE: usize = 128 * 1024;

fn call(ep: Handle, msg: &mut Message) -> Result<(), i64> {
    ipc::call(ep, msg)?;
    if msg.label != 0 {
        return Err(msg.label as i64);
    }
    Ok(())
}

/// The device format and capabilities.
#[derive(Clone, Copy, Debug)]
pub struct Info {
    pub rate: u32,
    pub channels: u32,
    pub flags: u64,
    pub codec: u32,
}

/// The sound settings (`AUDIO_SOUND`).
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Sound {
    pub volume: u8,
    pub muted: bool,
    /// Programs may use the microphone (those the user allowed).
    pub microphone: bool,
    /// Open capture streams.
    pub recording: usize,
    /// The ids of the output and input the user chose; 0: the one that
    /// is plugged in.
    pub output: u32,
    pub input: u32,
}

/// An output or input (`AUDIO_PORT`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct PortInfo {
    /// `foddi_sound::codec::Kind` as a number.
    pub kind: u64,
    pub in_use: bool,
    pub empty: bool,
    pub id: u32,
}

/// A program's connection to audiod.
pub struct Audio {
    server: Handle,
    session: u64,
    buf: &'static mut [u8],
}

impl Audio {
    /// Attaches a buffer of `BUF_SIZE` bytes mapped at `buf_addr` (page
    /// aligned, `BUF_SIZE` bytes free).
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Audio, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(AUDIO_ATTACH);
        msg.cap = mem as u64;
        let attached = call(server, &mut msg);
        // The server has its own capability to the buffer now.
        let _ = ipc::cap_close(mem);
        if let Err(e) = attached {
            let _ = ipc::mem_unmap(buf_addr);
            return Err(e);
        }
        // SAFETY: the object was just mapped there, writable, BUF_SIZE bytes.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Audio { server, session: msg.data[0], buf })
    }

    fn call(&self, msg: &mut Message) -> Result<(), i64> {
        msg.data[5] = self.session;
        call(self.server, msg)
    }

    /// Ends the session: its streams close at once.
    pub fn detach(&mut self) -> Result<(), i64> {
        let mut msg = Message::new(AUDIO_DETACH);
        self.call(&mut msg)
    }

    pub fn info(&mut self) -> Result<Info, i64> {
        let mut msg = Message::new(AUDIO_INFO);
        self.call(&mut msg)?;
        Ok(Info {
            rate: msg.data[0] as u32,
            channels: msg.data[1] as u32,
            flags: msg.data[2],
            codec: msg.data[3] as u32,
        })
    }

    /// Opens a `PLAYBACK` or `CAPTURE` stream.
    pub fn open(&mut self, kind: u64) -> Result<u64, i64> {
        let mut msg = Message::new(AUDIO_OPEN);
        msg.data[0] = kind;
        self.call(&mut msg)?;
        Ok(msg.data[0])
    }

    /// Queues as much of `pcm` (device format) as the stream takes;
    /// returns the bytes taken.
    pub fn write(&mut self, stream: u64, pcm: &[u8]) -> Result<usize, i64> {
        let n = pcm.len().min(self.buf.len()) / FRAME * FRAME;
        self.buf[..n].copy_from_slice(&pcm[..n]);
        let mut msg = Message::new(AUDIO_WRITE);
        msg.data[0] = stream;
        msg.data[1] = n as u64;
        self.call(&mut msg)?;
        Ok(msg.data[0] as usize)
    }

    /// Copies what the capture stream recorded into `out`; returns its
    /// length (at most `out.len()`, rounded down to whole frames).
    pub fn read(&mut self, stream: u64, out: &mut [u8]) -> Result<usize, i64> {
        let mut msg = Message::new(AUDIO_READ);
        msg.data[0] = stream;
        msg.data[1] = out.len().min(self.buf.len()) as u64;
        self.call(&mut msg)?;
        let n = (msg.data[0] as usize).min(out.len());
        out[..n].copy_from_slice(&self.buf[..n]);
        Ok(n)
    }

    /// (queued bytes, frames played or captured, free bytes).
    pub fn state(&mut self, stream: u64) -> Result<(usize, u64, usize), i64> {
        let mut msg = Message::new(AUDIO_STATE);
        msg.data[0] = stream;
        self.call(&mut msg)?;
        Ok((msg.data[0] as usize, msg.data[1], msg.data[2] as usize))
    }

    pub fn gain(&mut self, stream: u64, gain: u32) -> Result<(), i64> {
        let mut msg = Message::new(AUDIO_GAIN);
        msg.data[0] = stream;
        msg.data[1] = gain as u64;
        self.call(&mut msg)
    }

    /// Closes the stream; with `drop_queued` false, what it queued still
    /// plays.
    pub fn close(&mut self, stream: u64, drop_queued: bool) -> Result<(), i64> {
        let mut msg = Message::new(AUDIO_CLOSE);
        msg.data[0] = stream;
        msg.data[1] = drop_queued as u64;
        self.call(&mut msg)
    }

    // ---- Control: the shell and Settings ----------------------------------

    pub fn sound(&mut self) -> Result<Sound, i64> {
        let mut msg = Message::new(AUDIO_SOUND);
        self.call(&mut msg)?;
        Ok(Sound {
            volume: msg.data[0] as u8,
            muted: msg.data[1] != 0,
            microphone: msg.data[2] != 0,
            recording: msg.data[3] as usize,
            output: msg.data[4] as u32,
            input: msg.data[5] as u32,
        })
    }

    /// Changes one setting (`SET_*`).
    pub fn set(&mut self, what: u64, value: u64) -> Result<(), i64> {
        let mut msg = Message::new(AUDIO_SET);
        msg.data[0] = what;
        msg.data[1] = value;
        self.call(&mut msg)
    }

    /// Has `bits` signalled on `n` when anything about sound changes.
    pub fn watch(&mut self, n: Handle, bits: u64) -> Result<(), i64> {
        let mut msg = Message::new(AUDIO_WATCH);
        msg.cap = n as u64;
        msg.data[0] = bits;
        self.call(&mut msg)
    }

    /// Output (`PLAYBACK`) or input (`CAPTURE`) number `index`; `None`
    /// past the last.
    pub fn port(&mut self, index: usize, direction: u64) -> Result<Option<PortInfo>, i64> {
        let mut msg = Message::new(AUDIO_PORT);
        msg.data[0] = index as u64;
        msg.data[1] = direction;
        self.call(&mut msg)?;
        let [_, kind, flags, id, ..] = msg.data;
        Ok((kind != 0).then_some(PortInfo {
            kind,
            in_use: flags & PORT_IN_USE != 0,
            empty: flags & PORT_EMPTY != 0,
            id: id as u32,
        }))
    }

    /// Sends `text` in the buffer: label, two words, text; the length goes
    /// into word `at`.
    fn send_text(&mut self, label: u64, word: u64, text: &[u8], at: usize) -> Result<(), i64> {
        let buf = self.buf.get_mut(..text.len()).ok_or(EINVAL)?;
        buf.copy_from_slice(text);
        let mut msg = Message::new(label);
        msg.data[0] = word;
        msg.data[at] = text.len() as u64;
        self.call(&mut msg)
    }

    /// Asks for text number `index`: the text and the reply's second word.
    fn ask_text(&mut self, label: u64, index: usize) -> Result<(&str, u64), i64> {
        let mut msg = Message::new(label);
        msg.data[0] = index as u64;
        self.call(&mut msg)?;
        let n = (msg.data[0] as usize).min(self.buf.len());
        Ok((core::str::from_utf8(&self.buf[..n]).unwrap_or(""), msg.data[1]))
    }

    /// Tells which program capabilities with `badge` belong to.
    pub fn set_program(&mut self, badge: u64, path: &str) -> Result<(), i64> {
        self.send_text(AUDIO_PROGRAM, badge, path.as_bytes(), 1)
    }

    /// The user's answer number `index`: the program's path and whether
    /// it may record; an empty path past the last.
    pub fn answer(&mut self, index: usize) -> Result<(&str, bool), i64> {
        self.ask_text(AUDIO_ANSWER, index).map(|(path, allowed)| (path, allowed != 0))
    }

    /// Gives the user's answer for a program (`DENY`, `ALLOW`, `FORGET`).
    pub fn permit(&mut self, path: &str, answer: u64) -> Result<(), i64> {
        self.send_text(AUDIO_PERMIT, answer, path.as_bytes(), 1)
    }

    /// The program that waits for the user's answer ("" for none).
    pub fn asking(&mut self) -> Result<&str, i64> {
        self.ask_text(AUDIO_ASKING, 0).map(|t| t.0)
    }

    /// The program that owns open capture stream number `index` ("" when
    /// it is not known).
    pub fn recorder(&mut self, index: usize) -> Result<&str, i64> {
        self.ask_text(AUDIO_RECORDER, index).map(|t| t.0)
    }

    /// Hands audiod a saved settings file.
    pub fn load_settings(&mut self, file: &[u8]) -> Result<(), i64> {
        self.send_text(AUDIO_LOAD, 0, file, 0)
    }

    /// The settings file to save.
    pub fn settings_file(&mut self) -> Result<&str, i64> {
        self.ask_text(AUDIO_SAVE, 0).map(|t| t.0)
    }
}
