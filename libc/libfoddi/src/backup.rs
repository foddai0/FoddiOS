//! The protocol of `backupd`, the backup service (ADR-0058). init gives
//! `backupd` an endpoint to receive on; Settings (through the shell) and
//! the boot test call it. Each reply's label is 0 or a negative error
//! code. Text goes both ways in a memory object of [`PAGE`] bytes that the
//! caller passes with the request; `data[0]` of the request and of the
//! reply is the length of the text in it.

use crate::ipc::{self, Handle, Message};
use crate::syscall::EINVAL;

/// Status. Reply: `data[0]` the state ([`STATE_NO_PLAN`]...), `data[1]`
/// the number of snapshots after the last run, `data[2]` when the last run
/// ended (Unix ms, 0: never), `data[3]` its result (0 or an error code),
/// `data[4]` the number of destinations, `data[5]` their outcomes in the
/// last run, two bits each ([`OUT_UNREACHABLE`]...).
pub const BK_STATUS: u64 = 1;
/// Sets up the plan. Text: the passphrase on the first line, then the
/// plan (`foddi_backup::plan`). The repository is made on the first
/// destination (or joined, if one is already there with this passphrase).
/// Reply text: the new recovery code, empty when the repository existed.
pub const BK_SETUP: u64 = 2;
/// Runs the plan now. Reply: `data[1]` files, `data[2]` bytes, `data[3]`
/// new bytes stored, `data[4]` files left out, `data[5]` the outcomes as
/// in [`BK_STATUS`].
pub const BK_RUN: u64 = 3;
/// The snapshots, oldest first. Reply text: one line per snapshot:
/// `time-ms files bytes errors`.
pub const BK_SNAPSHOTS: u64 = 4;
/// Restores. Text: the snapshot's position (0 = oldest), the path inside
/// it (empty: everything) and the target folder, one per line. When it is
/// everything, what was in `/disk/FoddiOS` goes to a folder with the
/// target's name in `/disk/FoddiOS/restored`. Reply: `data[1]` files,
/// `data[2]` bytes, `data[3]` files that went there.
pub const BK_RESTORE: u64 = 5;
/// Forgets the plan and the saved passphrase (the backups stay where they
/// are).
pub const BK_FORGET: u64 = 6;
/// The plan. Reply text: the plan as saved, empty without one.
pub const BK_PLAN: u64 = 7;
/// The cloud drives. Reply: `data[1]` a bit for each one this build can
/// sign in to ([`CLOUDS`] order), `data[2]` a bit for each destination of
/// the plan whose account needs a new sign-in.
pub const BK_CLOUDS: u64 = 8;
/// Starts a sign-in. Text: the cloud's name ([`CLOUDS`]). Reply text: the
/// address the user opens and, on a second line, the code to type there.
/// That line is empty when the page shows a code to bring back instead
/// ([`BK_SIGNIN_POLL`]). `data[1]` is the pause between two polls in
/// seconds.
pub const BK_SIGNIN: u64 = 9;
/// Asks how the sign-in stands. Text: the code the page showed, if any.
/// Reply: `data[1]` [`SIGNIN_PENDING`] or [`SIGNIN_DONE`], `data[2]` the
/// pause before the next poll in seconds. Errors: EACCES (refused),
/// ETIMEDOUT (the code is too old), ENOENT (no sign-in under way).
/// backupd keeps the account's token: a [`BK_SETUP`] whose plan names the
/// cloud uses it, and a plan that waits for a new sign-in gets it at once.
pub const BK_SIGNIN_POLL: u64 = 10;
/// Drops the sign-in under way and the accounts no plan uses.
pub const BK_SIGNIN_CANCEL: u64 = 11;

pub const SIGNIN_PENDING: u64 = 0;
pub const SIGNIN_DONE: u64 = 1;

/// The cloud drives' names, as in a plan.
pub const CLOUDS: [&str; 3] = ["dropbox", "gdrive", "onedrive"];

pub const STATE_NO_PLAN: u64 = 0;
pub const STATE_READY: u64 = 1;

pub const OUT_UNREACHABLE: u64 = 0;
pub const OUT_WRITTEN: u64 = 1;
pub const OUT_MIRRORED: u64 = 2;
pub const OUT_FAILED: u64 = 3;

/// The size of the text object.
pub const PAGE: usize = 16 * 1024;

/// The badge of claude-d's capability: it may only read ([`BK_STATUS`],
/// [`BK_SNAPSHOTS`], [`BK_PLAN`]); everything else is refused.
pub const BADGE_CLAUDE: u64 = 1;

/// The outcome of destination `i` in a `data[5]` word.
pub fn outcome(word: u64, i: usize) -> u64 {
    (word >> (2 * i)) & 3
}

/// A text object mapped in the caller, for requests.
pub struct TextBuf {
    mem: Handle,
    addr: u64,
}

impl TextBuf {
    /// Makes and maps the object at `addr` (page aligned, [`PAGE`] free).
    pub fn new(addr: u64) -> Result<TextBuf, i64> {
        let mem = ipc::mem_create(PAGE as u64)?;
        if let Err(e) = ipc::mem_map(mem, addr) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        Ok(TextBuf { mem, addr })
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the object is mapped writable at `addr`, PAGE bytes, and
        // only this TextBuf refers to that range.
        unsafe { core::slice::from_raw_parts_mut(self.addr as *mut u8, PAGE) }
    }

    /// Calls `backupd` with `text` in the object; returns the reply, whose
    /// text is then `bytes()[..reply.data[0]]`.
    pub fn call(&mut self, backupd: Handle, label: u64, text: &str) -> Result<Message, i64> {
        if text.len() > PAGE {
            return Err(EINVAL);
        }
        self.bytes()[..text.len()].copy_from_slice(text.as_bytes());
        // The kernel gives backupd a copy of the handle.
        let mut msg = Message::new(label);
        msg.data[0] = text.len() as u64;
        msg.cap = self.mem as u64;
        ipc::call(backupd, &mut msg)?;
        if (msg.label as i64) < 0 {
            return Err(msg.label as i64);
        }
        if msg.data[0] as usize > PAGE {
            return Err(EINVAL);
        }
        Ok(msg)
    }

    /// Zeroes the object (after a request that carried the passphrase).
    pub fn clear(&mut self) {
        self.bytes().fill(0);
    }

    /// The reply's text.
    pub fn text(&mut self, reply: &Message) -> &str {
        let n = (reply.data[0] as usize).min(PAGE);
        core::str::from_utf8(&self.bytes()[..n]).unwrap_or("")
    }
}

impl Drop for TextBuf {
    fn drop(&mut self) {
        let _ = ipc::mem_unmap(self.addr);
        let _ = ipc::cap_close(self.mem);
    }
}

/// A request without text.
pub fn call(backupd: Handle, label: u64) -> Result<Message, i64> {
    let mut msg = Message::new(label);
    ipc::call(backupd, &mut msg)?;
    if (msg.label as i64) < 0 {
        return Err(msg.label as i64);
    }
    Ok(msg)
}
