//! The protocol of `consentd`, which puts a question of a service to the
//! user on the desktop and keeps the answer (ADR-0101).
//!
//! The service that asks and the shell that shows the question never
//! wait for each other: both only call `consentd`, which always answers
//! at once. One question is open at a time. Who may do what follows from
//! the badge init gives: [`BADGE_ASKER`] (`claude-d`) asks,
//! [`BADGE_SHELL`] shows and answers. A reply's label is 0 or a negative
//! error code.

use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

pub const BADGE_ASKER: u64 = 1;
pub const BADGE_SHELL: u64 = 2;

/// Shares a buffer of [`TEXT_MAX`] bytes (`cap`), one per badge.
pub const CONSENT_ATTACH: u64 = 1;
/// Asker: opens the question in the buffer (`data[0]` bytes) for
/// `data[1]` milliseconds. Reply: `data[0]` its ticket. `EAGAIN` while
/// another one is open, `ENODEV` when no desktop shows questions.
pub const CONSENT_ASK: u64 = 2;
/// Asker: what became of ticket `data[0]`. Reply: `data[0]` = `ANSWER_*`.
pub const CONSENT_ANSWER: u64 = 3;
/// Asker: takes back ticket `data[0]`.
pub const CONSENT_WITHDRAW: u64 = 4;
/// Asker: `ENODEV` when no desktop shows questions: before the first
/// sign-in and while the screens are locked.
pub const CONSENT_PRESENT: u64 = 5;
/// Shell: signals `data[0]` bits on the notification `cap` whenever the
/// open question changes. Until the first call nobody can ask.
pub const CONSENT_WATCH: u64 = 6;
/// Shell: copies the open question into the buffer. Reply: `data[0]` its
/// ticket (0: none is open), `data[1]` its length.
pub const CONSENT_SHOWN: u64 = 7;
/// Shell: the user's answer to ticket `data[0]`: `data[1]` = 1 allows.
pub const CONSENT_DECIDE: u64 = 8;
/// Shell: the screens are locked (`data[0]` = 1) or unlocked again. While
/// locked nobody can ask, and the open question ends unanswered.
pub const CONSENT_LOCKED: u64 = 9;

pub const ANSWER_WAITING: u64 = 0;
pub const ANSWER_ALLOWED: u64 = 1;
pub const ANSWER_REFUSED: u64 = 2;
/// Nobody answered in time, or the ticket is not known.
pub const ANSWER_NONE: u64 = 3;

/// Room for a question.
pub const TEXT_MAX: usize = 4096;

fn call(ep: Handle, msg: &mut Message) -> Result<(), i64> {
    ipc::call(ep, msg)?;
    crate::fs::check(msg)
}

/// Shell: the screens are locked, or unlocked again.
pub fn locked(ep: Handle, locked: bool) -> Result<(), i64> {
    let mut msg = Message::new(CONSENT_LOCKED);
    msg.data[0] = locked as u64;
    call(ep, &mut msg)
}

/// A connection with a buffer.
pub struct Consent {
    ep: Handle,
    buf: &'static mut [u8],
}

impl Consent {
    /// Connects, with a buffer mapped at `addr` (a free page).
    pub fn connect(ep: Handle, addr: u64) -> Result<Consent, i64> {
        let mem = ipc::mem_create(TEXT_MAX as u64)?;
        ipc::mem_map(mem, addr)?;
        let mut msg = Message::new(CONSENT_ATTACH);
        msg.cap = mem as u64;
        let r = call(ep, &mut msg);
        let _ = ipc::cap_close(mem);
        r?;
        // SAFETY: the object was just mapped there, writable, TEXT_MAX
        // bytes, and only this connection uses the mapping.
        let buf = unsafe { core::slice::from_raw_parts_mut(addr as *mut u8, TEXT_MAX) };
        Ok(Consent { ep, buf })
    }

    /// Opens a question; returns its ticket.
    pub fn ask(&mut self, text: &str, ms: u64) -> Result<u64, i64> {
        self.buf.get_mut(..text.len()).ok_or(EINVAL)?.copy_from_slice(text.as_bytes());
        let mut msg = Message::new(CONSENT_ASK);
        msg.data[0] = text.len() as u64;
        msg.data[1] = ms;
        call(self.ep, &mut msg)?;
        Ok(msg.data[0])
    }

    pub fn answer(&mut self, ticket: u64) -> Result<u64, i64> {
        let mut msg = Message::new(CONSENT_ANSWER);
        msg.data[0] = ticket;
        call(self.ep, &mut msg)?;
        Ok(msg.data[0])
    }

    pub fn withdraw(&mut self, ticket: u64) {
        let mut msg = Message::new(CONSENT_WITHDRAW);
        msg.data[0] = ticket;
        let _ = call(self.ep, &mut msg);
    }

    /// Whether the user is signed in, with the screens unlocked.
    pub fn present(&mut self) -> bool {
        call(self.ep, &mut Message::new(CONSENT_PRESENT)).is_ok()
    }

    pub fn watch(&mut self, notification: Handle, bits: u64) -> Result<(), i64> {
        let send = ipc::cap_dup(notification, ipc::rights::SEND | ipc::rights::GRANT)?;
        let mut msg = Message::new(CONSENT_WATCH);
        msg.cap = send as u64;
        msg.data[0] = bits;
        let r = call(self.ep, &mut msg);
        let _ = ipc::cap_close(send);
        r
    }

    pub fn locked(&mut self, locked: bool) -> Result<(), i64> {
        self::locked(self.ep, locked)
    }

    /// The open question: its ticket and text.
    pub fn shown(&mut self) -> Result<Option<(u64, &str)>, i64> {
        let mut msg = Message::new(CONSENT_SHOWN);
        call(self.ep, &mut msg)?;
        let len = (msg.data[1] as usize).min(self.buf.len());
        let text = core::str::from_utf8(&self.buf[..len]).unwrap_or("");
        Ok((msg.data[0] != 0).then_some((msg.data[0], text)))
    }

    pub fn decide(&mut self, ticket: u64, allow: bool) -> Result<(), i64> {
        let mut msg = Message::new(CONSENT_DECIDE);
        msg.data[0] = ticket;
        msg.data[1] = allow as u64;
        call(self.ep, &mut msg)
    }
}
