//! The protocol of `llmd`, the local model service (ADR-0055).
//!
//! A client first attaches a shared buffer ([`LLM_ATTACH`], like file
//! system clients do); names, conversations and answer text then travel
//! through it. Models are the `.gguf` files in `FoddiOS/models` on the
//! disk. One model is loaded at a time and one answer is made at a time:
//! [`LLM_CHAT`] hands over the conversation, then each [`LLM_NEXT`] does a
//! slice of work (a fraction of a second) and returns its progress and the
//! new text, so the client stays responsive and can stop at any moment.
//! Every reply's label is 0 or a negative error code.
//!
//! The user comes first: a request marked as background work (the system
//! asking for a diagnosis, ADR-0064) is refused with `EAGAIN` while the
//! user is in a conversation with a local model, and a request of the
//! user's takes the place of a background answer. The conversation counts
//! as going on for [`BUSY_MS`] after its last sign of life.

use crate::ipc::{self, Handle, Message};

/// `cap`: a memory object of at least [`BUF_SIZE`] bytes.
pub const LLM_ATTACH: u64 = 1;
/// The models on the disk, written into the buffer as lines
/// `name<TAB>bytes<LF>`. Reply: `data[0]` count, `data[1]` bytes written.
pub const LLM_MODELS: u64 = 2;
/// Loads the model whose file name is in the buffer (`data[0]` = length;
/// `data[1]` = 1 for background work). A model already loaded stays.
/// Reply: `data[0]` layers, `data[1]` embedding size, `data[2]` vocabulary
/// size, `data[3]` context length, `data[4]` load time in ms, `data[5]`
/// parameters in millions. `ENOENT`: no such file; `ENOMEM`: not enough
/// memory; `EINVAL`: not a model this engine runs.
pub const LLM_LOAD: u64 = 3;
/// Starts an answer to the conversation in the buffer, from the model this
/// client loaded last (`data[0]` = length,
/// records of a role byte `s`/`u`/`a`, a 32-bit little-endian length and
/// the text). `data[1]`: temperature in thousandths (0: always the most
/// likely token), `data[2]`: most tokens to write (0: until the model
/// stops), `data[3]`: random seed, `data[4]`: 1 for background work. Reply:
/// `data[0]` prompt tokens, `data[1]` of them already in the cache from
/// the previous answer, `data[2]` the answer's number.
pub const LLM_CHAT: u64 = 4;
/// Does the next slice of work on answer `data[0]`; another answer in
/// progress is not touched and the state is `STATE_IDLE`. Reply: `data[0]` bytes of new text in the
/// buffer, `data[1]` the state (`STATE_*`), `data[2]` prompt tokens done,
/// `data[3]` prompt tokens in all, `data[4]` tokens written, `data[5]` ms
/// spent writing them (so tokens per second can be shown).
pub const LLM_NEXT: u64 = 5;
/// Stops answer `data[0]`.
pub const LLM_STOP: u64 = 6;
/// The loaded model's file name in the buffer. Reply: `data[0]` its
/// length (0: no model loaded).
pub const LLM_STATUS: u64 = 7;

/// Downloads a model into `FoddiOS/models`: the buffer holds the lines
/// `https-address`, `sha256-hex`, `size in bytes` and `file name`
/// (`data[0]` = length). A download already stopped half way continues
/// where it stopped. `EINVAL`: a bad address, hash or name.
pub const LLM_DOWNLOAD: u64 = 8;
/// Downloads for a fraction of a second. Reply: `data[0]` bytes so far,
/// `data[1]` the size, `data[2]` the outcome (`DOWNLOAD_*`), `data[3]` the
/// error code of a failure.
pub const LLM_DOWNLOAD_NEXT: u64 = 9;
/// Stops the download, keeping its bytes for a later resume.
pub const LLM_DOWNLOAD_CANCEL: u64 = 10;
/// Deletes the model whose file name is in the buffer (`data[0]` =
/// length), with what is left of an unfinished download of it.
pub const LLM_DELETE: u64 = 11;

/// The switch of the API for other programs (`llmapi`): `data[0]` =
/// 0 asks, 1 turns it off, 2 turns it on (the Models app only, `EPERM`
/// for others). Reply: `data[0]` 1 if it is on.
pub const LLM_API: u64 = 12;
/// The badge of the Models app (through the shell).
pub const BADGE_APP: u64 = 2;

pub const DOWNLOAD_RUNNING: u64 = 0;
/// Saved, with the size and SHA-256 the catalog gave.
pub const DOWNLOAD_DONE: u64 = 1;
/// The file differed from the catalog's SHA-256 or size; it was deleted.
pub const DOWNLOAD_REFUSED: u64 = 2;
/// The network or the disk failed; the download can be resumed.
pub const DOWNLOAD_FAILED: u64 = 3;
/// No download in progress.
pub const DOWNLOAD_NONE: u64 = 4;

/// How long after the last answer the user's conversation still keeps
/// background work away.
pub const BUSY_MS: u64 = 5 * 60 * 1000;

/// Size of the shared buffer.
pub const BUF_SIZE: usize = 64 * 1024;

/// Reading the prompt.
pub const STATE_PROMPT: u64 = 0;
/// Writing the answer.
pub const STATE_WRITING: u64 = 1;
/// Finished: the model ended its turn.
pub const STATE_DONE: u64 = 2;
/// Finished: the most tokens asked for were written.
pub const STATE_LIMIT: u64 = 3;
/// Finished: the context is full.
pub const STATE_FULL: u64 = 4;
/// No answer in progress (stopped, or none started).
pub const STATE_IDLE: u64 = 5;

/// Progress of an answer, from a [`LLM_NEXT`] reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Progress {
    pub text_len: usize,
    pub state: u64,
    pub prompt_done: u64,
    pub prompt_total: u64,
    pub tokens: u64,
    pub writing_ms: u64,
}

impl Progress {
    pub fn finished(&self) -> bool {
        self.state >= STATE_DONE
    }
}

/// Facts about a loaded model, from a [`LLM_LOAD`] reply.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModelInfo {
    pub layers: u64,
    pub dim: u64,
    pub vocab: u64,
    pub ctx: u64,
    pub load_ms: u64,
    pub params_m: u64,
}

/// Roles of conversation records.
pub const ROLE_SYSTEM: u8 = b's';
pub const ROLE_USER: u8 = b'u';
pub const ROLE_ASSISTANT: u8 = b'a';

/// Writes a conversation record into `buf` at `at`; returns the new end,
/// or `None` if it does not fit.
pub fn put_record(buf: &mut [u8], at: usize, role: u8, text: &str) -> Option<usize> {
    let end = at.checked_add(5)?.checked_add(text.len())?;
    if end > buf.len() || text.len() > u32::MAX as usize {
        return None;
    }
    buf[at] = role;
    buf[at + 1..at + 5].copy_from_slice(&(text.len() as u32).to_le_bytes());
    buf[at + 5..end].copy_from_slice(text.as_bytes());
    Some(end)
}

/// Reads the records of a conversation: calls `f(role, text)` for each.
/// Returns false if the bytes are not well formed.
pub fn records<'a>(data: &'a [u8], mut f: impl FnMut(u8, &'a str)) -> bool {
    let mut at = 0;
    while at < data.len() {
        let Some(head) = data.get(at..at + 5) else { return false };
        let n = u32::from_le_bytes([head[1], head[2], head[3], head[4]]) as usize;
        let Some(text) = data.get(at + 5..at + 5 + n) else { return false };
        let Ok(text) = core::str::from_utf8(text) else { return false };
        f(head[0], text);
        at += 5 + n;
    }
    true
}

/// A client of `llmd`, with its shared buffer mapped at `buf_addr`.
pub struct LocalModels {
    ep: Handle,
    buf: &'static mut [u8],
    /// The number of the last answer started with [`LocalModels::chat`].
    answer: u64,
}

impl LocalModels {
    pub fn connect(ep: Handle, buf_addr: u64) -> Result<LocalModels, i64> {
        let mem = ipc::mem_create(BUF_SIZE as u64)?;
        ipc::mem_map(mem, buf_addr)?;
        let mut msg = Message::new(LLM_ATTACH);
        msg.cap = mem as u64;
        let r = Self::call_on(ep, &mut msg);
        let _ = ipc::cap_close(mem);
        r?;
        // SAFETY: the buffer object of BUF_SIZE bytes stays mapped at
        // `buf_addr` for the life of the client, and only it uses the range.
        let buf = unsafe { core::slice::from_raw_parts_mut(buf_addr as *mut u8, BUF_SIZE) };
        Ok(LocalModels { ep, buf, answer: 0 })
    }

    fn call_on(ep: Handle, msg: &mut Message) -> Result<(), i64> {
        ipc::call(ep, msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        Ok(())
    }

    fn call(&self, msg: &mut Message) -> Result<(), i64> {
        Self::call_on(self.ep, msg)
    }

    /// The shared buffer (text of the last reply, or room for a request).
    pub fn buffer(&mut self) -> &mut [u8] {
        self.buf
    }

    /// The models on the disk as `name<TAB>bytes` lines; returns the count
    /// and the bytes of the list in the buffer.
    pub fn models(&mut self) -> Result<(usize, &str), i64> {
        let mut msg = Message::new(LLM_MODELS);
        self.call(&mut msg)?;
        let n = (msg.data[1] as usize).min(BUF_SIZE);
        Ok((msg.data[0] as usize, core::str::from_utf8(&self.buf[..n]).unwrap_or("")))
    }

    pub fn load(&mut self, name: &str) -> Result<ModelInfo, i64> {
        self.load_as(name, false)
    }

    /// Loads a model, for the user or for background work.
    pub fn load_as(&mut self, name: &str, background: bool) -> Result<ModelInfo, i64> {
        let n = name.len().min(BUF_SIZE);
        self.buf[..n].copy_from_slice(&name.as_bytes()[..n]);
        let mut msg = Message::new(LLM_LOAD);
        msg.data[0] = n as u64;
        msg.data[1] = background as u64;
        self.call(&mut msg)?;
        let d = msg.data;
        Ok(ModelInfo {
            layers: d[0],
            dim: d[1],
            vocab: d[2],
            ctx: d[3],
            load_ms: d[4],
            params_m: d[5],
        })
    }

    /// Starts an answer to the conversation already written into the
    /// buffer with [`put_record`] (`len` bytes). Returns the prompt tokens
    /// and how many of them were cached.
    pub fn chat(
        &mut self,
        len: usize,
        temperature_milli: u64,
        max_tokens: u64,
        seed: u64,
    ) -> Result<(u64, u64), i64> {
        self.chat_as(len, temperature_milli, max_tokens, seed, false)
    }

    /// Like [`LocalModels::chat`], for the user or for background work.
    pub fn chat_as(
        &mut self,
        len: usize,
        temperature_milli: u64,
        max_tokens: u64,
        seed: u64,
        background: bool,
    ) -> Result<(u64, u64), i64> {
        let mut msg = Message::new(LLM_CHAT);
        msg.data[..5].copy_from_slice(&[
            len as u64,
            temperature_milli,
            max_tokens,
            seed,
            background as u64,
        ]);
        self.call(&mut msg)?;
        self.answer = msg.data[2];
        Ok((msg.data[0], msg.data[1]))
    }

    /// The number of the answer started last.
    pub fn answer(&self) -> u64 {
        self.answer
    }

    /// The next slice of work; the new text is `&buffer()[..text_len]`.
    pub fn next(&mut self) -> Result<Progress, i64> {
        self.next_of(self.answer)
    }

    /// The next slice of work on one answer.
    pub fn next_of(&mut self, answer: u64) -> Result<Progress, i64> {
        let mut msg = Message::new(LLM_NEXT);
        msg.data[0] = answer;
        self.call(&mut msg)?;
        let d = msg.data;
        Ok(Progress {
            text_len: (d[0] as usize).min(BUF_SIZE),
            state: d[1],
            prompt_done: d[2],
            prompt_total: d[3],
            tokens: d[4],
            writing_ms: d[5],
        })
    }

    /// Starts (or resumes) a download.
    pub fn download(&mut self, url: &str, sha256: &str, size: u64, name: &str) -> Result<(), i64> {
        let mut at = 0;
        for part in [url, "\n", sha256, "\n"] {
            let b = part.as_bytes();
            self.buf.get_mut(at..at + b.len()).ok_or(crate::syscall::EINVAL)?.copy_from_slice(b);
            at += b.len();
        }
        let mut num = [0u8; 20];
        let mut v = size;
        let mut i = num.len();
        loop {
            i -= 1;
            num[i] = b'0' + (v % 10) as u8;
            v /= 10;
            if v == 0 {
                break;
            }
        }
        for b in [&num[i..], b"\n", name.as_bytes()] {
            self.buf.get_mut(at..at + b.len()).ok_or(crate::syscall::EINVAL)?.copy_from_slice(b);
            at += b.len();
        }
        let mut msg = Message::new(LLM_DOWNLOAD);
        msg.data[0] = at as u64;
        self.call(&mut msg)
    }

    /// The next slice of the download: (bytes so far, size, outcome, error).
    pub fn download_next(&mut self) -> Result<(u64, u64, u64, i64), i64> {
        let mut msg = Message::new(LLM_DOWNLOAD_NEXT);
        self.call(&mut msg)?;
        Ok((msg.data[0], msg.data[1], msg.data[2], msg.data[3] as i64))
    }

    pub fn download_cancel(&mut self) -> Result<(), i64> {
        self.call(&mut Message::new(LLM_DOWNLOAD_CANCEL))
    }

    pub fn delete(&mut self, name: &str) -> Result<(), i64> {
        let n = name.len().min(BUF_SIZE);
        self.buf[..n].copy_from_slice(&name.as_bytes()[..n]);
        let mut msg = Message::new(LLM_DELETE);
        msg.data[0] = n as u64;
        self.call(&mut msg)
    }

    /// Whether the API for other programs is on; `Some` changes it.
    pub fn api(&self, set: Option<bool>) -> Result<bool, i64> {
        let mut msg = Message::new(LLM_API);
        msg.data[0] = set.map_or(0, |on| 1 + on as u64);
        self.call(&mut msg)?;
        Ok(msg.data[0] == 1)
    }

    pub fn stop(&mut self) -> Result<(), i64> {
        self.stop_of(self.answer)
    }

    pub fn stop_of(&mut self, answer: u64) -> Result<(), i64> {
        let mut msg = Message::new(LLM_STOP);
        msg.data[0] = answer;
        self.call(&mut msg)
    }

    /// The loaded model's file name (empty: none).
    pub fn status(&mut self) -> Result<&str, i64> {
        let mut msg = Message::new(LLM_STATUS);
        self.call(&mut msg)?;
        let n = (msg.data[0] as usize).min(BUF_SIZE);
        Ok(core::str::from_utf8(&self.buf[..n]).unwrap_or(""))
    }
}
