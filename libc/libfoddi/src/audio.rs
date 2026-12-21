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
/// Badge bit of an audiod capability that may record (ADR-0084). Without
/// it `AUDIO_INFO` hides capture and `AUDIO_OPEN` of a capture stream
/// fails with `EACCES`: only capabilities that init mints for allowed
/// programs carry it (today the sound test's; backlog AUD3 adds the
/// user's permission).
pub const MAY_CAPTURE: u64 = 1 << 48;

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
}
