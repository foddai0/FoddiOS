//! The protocol of `voiced`, the voice service (ADR-0109), and a client
//! for it. See `docs/abi/voice.md`.
//!
//! `voiced` listens to the microphone while a client asks it to, finds
//! where the sentence ends and turns it into text on the computer; the
//! sound never leaves it. Each client attaches one buffer, where the text
//! comes back. A reply's label is 0 on success or a negative error code.
//!
//! Turning speech into text takes seconds, and `voiced` answers no call
//! meanwhile: clients wait for the signal of [`VOICE_WATCH`] and ask for
//! [`VOICE_STATE`] after it, never in a loop.

use crate::fs::{self, BUF_SIZE};
use crate::ipc::{self, Handle, Message};

/// Attach the shared buffer (`cap` = memory object).
pub const VOICE_ATTACH: u64 = 1;
/// Start listening for one sentence in language `data[0]` (one of
/// `LANG_*`). `EBUSY`: it already listens; `ENOENT`: no speech model is
/// installed; `EACCES`: the microphone is not allowed or switched off.
pub const VOICE_LISTEN: u64 = 2;
/// End the sentence now (the button was pressed again) and turn what was
/// heard into text; with `data[0]` 1, forget it instead. Only the client
/// that asked for it may (`EACCES` for others).
pub const VOICE_STOP: u64 = 3;
/// Reply: `data[0]` one of `STATE_*`, `data[1]` the loudness now (0–100,
/// to draw it), `data[2]` the length of the text in the buffer, `data[3]`
/// the number of the sentence (it grows with each one), `data[4]` the ms
/// the text took; in the buffer the text of the last sentence, only for
/// the client that asked for it and only the first time (else length 0).
pub const VOICE_STATE: u64 = 4;
/// Signal the notification `cap` with `data[0]` when the state changes.
pub const VOICE_WATCH: u64 = 5;
/// Reply: `data[0]` `INFO_*` flags.
pub const VOICE_INFO: u64 = 6;

/// The "character typed" of a summon of the assistant's panel that makes
/// it listen instead (above every Unicode scalar value).
pub const SUMMON_LISTEN: u32 = 0x11_0000;

pub const LANG_ENGLISH: u64 = 0;
pub const LANG_ITALIAN: u64 = 1;

/// Nothing happens.
pub const STATE_IDLE: u64 = 0;
/// The microphone is open: somebody may speak.
pub const STATE_LISTENING: u64 = 1;
/// The sentence ended; it is being turned into text.
pub const STATE_THINKING: u64 = 2;
/// The text of the sentence is ready.
pub const STATE_HEARD: u64 = 3;
/// Nobody spoke, or the sentence was forgotten.
pub const STATE_NOTHING: u64 = 4;
/// The microphone or the model failed.
pub const STATE_FAILED: u64 = 5;

/// A speech model is installed.
pub const INFO_MODEL: u64 = 1;
/// The test sound is used instead of the microphone (test images only).
pub const INFO_TEST: u64 = 2;

/// The language code the model takes.
pub fn language(lang: u64) -> &'static str {
    if lang == LANG_ITALIAN { "it" } else { "en" }
}

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub struct State {
    pub state: u64,
    pub level: u8,
    pub sentence: u64,
    pub ms: u64,
}

pub struct Voice {
    server: Handle,
    buf: &'static mut [u8],
}

impl Voice {
    /// Attaches a buffer of `BUF_SIZE` bytes mapped at `buf_addr` (page
    /// aligned, `BUF_SIZE` bytes free).
    pub fn connect(server: Handle, buf_addr: u64) -> Result<Voice, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        if let Err(e) = ipc::mem_map(mem, buf_addr) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        let mut msg = Message::new(VOICE_ATTACH);
        msg.cap = mem as u64;
        let attached = ipc::call(server, &mut msg).and_then(|_| fs::check(&msg));
        // The server has its own capability to the buffer now.
        let _ = ipc::cap_close(mem);
        if let Err(e) = attached {
            let _ = ipc::mem_unmap(buf_addr);
            return Err(e);
        }
        // SAFETY: the object was just mapped there, writable, BUF_SIZE
        // bytes, and nothing else in this process uses that range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(Voice { server, buf })
    }

    fn call(&self, label: u64, data0: u64) -> Result<Message, i64> {
        let mut msg = Message::new(label);
        msg.data[0] = data0;
        ipc::call(self.server, &mut msg)?;
        fs::check(&msg)?;
        Ok(msg)
    }

    pub fn listen(&mut self, lang: u64) -> Result<(), i64> {
        self.call(VOICE_LISTEN, lang).map(|_| ())
    }

    pub fn stop(&mut self, forget: bool) -> Result<(), i64> {
        self.call(VOICE_STOP, forget as u64).map(|_| ())
    }

    pub fn info(&mut self) -> Result<u64, i64> {
        Ok(self.call(VOICE_INFO, 0)?.data[0])
    }

    /// The state and the text of the last sentence.
    pub fn state(&mut self) -> Result<(State, &str), i64> {
        let m = self.call(VOICE_STATE, 0)?;
        let len = (m.data[2] as usize).min(self.buf.len());
        let text = core::str::from_utf8(&self.buf[..len]).unwrap_or("");
        let s =
            State { state: m.data[0], level: m.data[1] as u8, sentence: m.data[3], ms: m.data[4] };
        Ok((s, text))
    }

    pub fn watch(&mut self, n: Handle, bits: u64) -> Result<(), i64> {
        let mut msg = Message::new(VOICE_WATCH);
        msg.cap = n as u64;
        msg.data[0] = bits;
        ipc::call(self.server, &mut msg)?;
        fs::check(&msg)
    }
}
