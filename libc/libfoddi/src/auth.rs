//! The protocol of `authd`, which keeps the user's password and the key
//! that seals every secret on the disk (ADR-0096). init gives `authd` an
//! endpoint to receive on; who may ask what depends on the caller's badge.
//! Each reply's label is 0 or a negative error code.
//!
//! Text and secrets travel in a memory object of [`PAGE`] bytes that the
//! caller passes with the request ([`Buf`]); `authd` zeroes it before it
//! answers, except for what the answer holds.

use crate::ipc::{self, Handle, Message};
use crate::syscall::{EACCES, EINVAL};

/// Reply: `data[0]` [`HAS_PASSWORD`] and [`OPEN`], `data[1]` how long
/// sign-in is paused still (ms), `data[2]` 1 when passwords can be set
/// (there is a disk to keep them), `data[3]` (known after the
/// sign-in) [`FILES_ON`] and [`FILES_DAMAGED`].
pub const AUTH_STATUS: u64 = 1;
/// Text: the password. `EACCES`: wrong; `EBUSY`: too many wrong ones, see
/// `data[1]` of the reply for the pause in ms. The first sign-in opens the
/// device key for the services.
pub const AUTH_SIGN_IN: u64 = 2;
/// Text: the password there is (empty without one) and the new one, on two
/// lines. Reply text: the new recovery code.
pub const AUTH_SET: u64 = 3;
/// Text: the password. Afterwards there is none.
pub const AUTH_REMOVE: u64 = 4;
/// Text: the recovery code and a new password, on two lines. Reply text:
/// the new recovery code.
pub const AUTH_RECOVER: u64 = 5;
/// The device key, for the services that seal files with it. Reply:
/// `data[0..4]`, little endian. `EAGAIN` before the first sign-in.
pub const AUTH_KEY: u64 = 6;
/// Passes a notification: `data[0]` are the bits to signal at a sign-in
/// that opens the device key. Reply: `data[0]` 1 if it is open already.
pub const AUTH_WATCH: u64 = 7;
/// Turns the encryption of the user's files on (`data[0]` 1) or off (0),
/// ADR-0112. Needs a password to turn on (`ENOENT`) and the sign-in
/// (`EAGAIN`); `EACCES` when there is a key of the files that the device key
/// does not open.
pub const AUTH_ENCRYPT_FILES: u64 = 8;
/// An app's own secrets: `data[0]` is the name's length, `data[1]` the
/// value's; the object holds the name and then the value. `EAGAIN` before
/// the first sign-in, `ENODEV` without a disk, `ENOSPC` when full.
pub const SECRET_PUT: u64 = 16;
/// The value of a name (`ENODEV` without a disk); reply: `data[1]` its length, the value at the
/// start of the object. `ENOENT` when there is none.
pub const SECRET_GET: u64 = 17;
/// Forgets a name; `ENOENT` when there is none.
pub const SECRET_DELETE: u64 = 18;

pub const HAS_PASSWORD: u64 = 1 << 0;
pub const OPEN: u64 = 1 << 1;
/// The user's files are encrypted.
pub const FILES_ON: u64 = 1 << 0;
/// There is a key of the encrypted files and it does not open: neither do
/// they.
pub const FILES_DAMAGED: u64 = 1 << 1;

/// The shell's capability has no badge: it signs the user in, sets the
/// first password and mints the apps' capabilities.
pub const BADGE_SHELL: u64 = 0;
/// Settings: status, setting, changing and removing the password.
pub const BADGE_SETTINGS: u64 = 1;
/// claude-d and backupd: the device key.
pub const BADGE_CLAUDE: u64 = 2;
pub const BADGE_BACKUP: u64 = 3;
/// Set in the badge of an app, which reaches only its own secrets.
pub const BADGE_APP: u64 = 1 << 62;

/// The badge of the app with this program name (FNV-1a, so an app keeps
/// its secrets when others are added).
pub fn app_badge(program: &str) -> u64 {
    let hash = program
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ b as u64).wrapping_mul(0x100_0000_01b3));
    BADGE_APP | (hash >> 3)
}

/// The size of the object.
pub const PAGE: usize = 16 * 1024;
/// The longest secret, as in `foddi_vault::secrets`.
pub const VALUE_MAX: usize = 8 * 1024;

/// An object mapped in the caller, for requests. Zeroed when dropped.
pub struct Buf {
    mem: Handle,
    addr: u64,
}

impl Buf {
    /// Makes and maps the object at `addr` (page aligned, [`PAGE`] free).
    pub fn new(addr: u64) -> Result<Buf, i64> {
        let mem = ipc::mem_create(PAGE as u64)?;
        if let Err(e) = ipc::mem_map(mem, addr) {
            let _ = ipc::cap_close(mem);
            return Err(e);
        }
        Ok(Buf { mem, addr })
    }

    pub fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the object is mapped writable at `addr`, PAGE bytes, and
        // only this Buf refers to that range.
        unsafe { core::slice::from_raw_parts_mut(self.addr as *mut u8, PAGE) }
    }

    /// Calls `authd` with `parts` one after the other in the object. The
    /// reply comes back also when its label is an error.
    fn call(&mut self, authd: Handle, label: u64, parts: &[&[u8]]) -> Result<Message, i64> {
        let mut at = 0;
        for p in parts {
            self.bytes().get_mut(at..at + p.len()).ok_or(EINVAL)?.copy_from_slice(p);
            at += p.len();
        }
        let mut msg = Message::new(label);
        msg.data[0] = parts.first().map_or(0, |p| p.len()) as u64;
        msg.data[1] = (at as u64) - msg.data[0];
        msg.cap = self.mem as u64;
        ipc::call(authd, &mut msg)?;
        Ok(msg)
    }

    /// A request whose text is two lines and whose answer is the new
    /// recovery code.
    fn lines(&mut self, authd: Handle, label: u64, a: &str, b: &str) -> Result<&str, i64> {
        let r = checked(self.call(authd, label, &[a.as_bytes(), b.as_bytes()])?)?;
        let n = (r.data[1] as usize).min(PAGE);
        core::str::from_utf8(&self.bytes()[..n]).map_err(|_| EINVAL)
    }

    /// Checks the password. `Err((EBUSY, ms))` during a pause.
    pub fn sign_in(&mut self, authd: Handle, password: &str) -> Result<(), (i64, u64)> {
        let r = self.call(authd, AUTH_SIGN_IN, &[password.as_bytes()]).map_err(|e| (e, 0))?;
        if (r.label as i64) < 0 { Err((r.label as i64, r.data[1])) } else { Ok(()) }
    }

    /// Sets or changes the password; the new recovery code.
    pub fn set(&mut self, authd: Handle, old: &str, new: &str) -> Result<&str, i64> {
        self.lines(authd, AUTH_SET, old, new)
    }

    /// Sets a new password with the recovery code; the new recovery code.
    pub fn recover(&mut self, authd: Handle, code: &str, new: &str) -> Result<&str, i64> {
        self.lines(authd, AUTH_RECOVER, code, new)
    }

    pub fn remove(&mut self, authd: Handle, password: &str) -> Result<(), i64> {
        checked(self.call(authd, AUTH_REMOVE, &[password.as_bytes()])?).map(|_| ())
    }

    /// Keeps `value` under `name`, for the calling app only.
    pub fn secret_put(&mut self, authd: Handle, name: &str, value: &[u8]) -> Result<(), i64> {
        checked(self.call(authd, SECRET_PUT, &[name.as_bytes(), value])?).map(|_| ())
    }

    /// The value of `name`, in the object: copy it, then [`Buf::clear`].
    pub fn secret_get(&mut self, authd: Handle, name: &str) -> Result<&[u8], i64> {
        let r = checked(self.call(authd, SECRET_GET, &[name.as_bytes()])?)?;
        let n = (r.data[1] as usize).min(PAGE);
        Ok(&self.bytes()[..n])
    }

    pub fn secret_delete(&mut self, authd: Handle, name: &str) -> Result<(), i64> {
        checked(self.call(authd, SECRET_DELETE, &[name.as_bytes()])?).map(|_| ())
    }

    pub fn clear(&mut self) {
        for b in self.bytes() {
            // SAFETY: a valid, exclusive reference; volatile, so that the
            // compiler keeps the write.
            unsafe { core::ptr::write_volatile(b, 0) };
        }
    }
}

impl Drop for Buf {
    fn drop(&mut self) {
        self.clear();
        let _ = ipc::mem_unmap(self.addr);
        let _ = ipc::cap_close(self.mem);
    }
}

fn checked(msg: Message) -> Result<Message, i64> {
    if (msg.label as i64) < 0 { Err(msg.label as i64) } else { Ok(msg) }
}

/// What [`AUTH_STATUS`] says.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Status {
    pub has_password: bool,
    pub open: bool,
    /// Sign-in is paused for this long, in ms.
    pub wait_ms: u64,
    /// There is a disk to keep a password.
    pub can_set: bool,
    /// The user's files are encrypted (known after the sign-in).
    pub files: bool,
    /// The key of the encrypted files does not open.
    pub files_damaged: bool,
}

pub fn status(authd: Handle) -> Result<Status, i64> {
    let mut msg = Message::new(AUTH_STATUS);
    ipc::call(authd, &mut msg)?;
    let r = checked(msg)?;
    Ok(Status {
        has_password: r.data[0] & HAS_PASSWORD != 0,
        open: r.data[0] & OPEN != 0,
        wait_ms: r.data[1],
        can_set: r.data[2] == 1,
        files: r.data[3] & FILES_ON != 0,
        files_damaged: r.data[3] & FILES_DAMAGED != 0,
    })
}

/// Turns the encryption of the user's files on or off.
pub fn encrypt_files(authd: Handle, on: bool) -> Result<(), i64> {
    let mut msg = Message::new(AUTH_ENCRYPT_FILES);
    msg.data[0] = on as u64;
    ipc::call(authd, &mut msg)?;
    checked(msg).map(|_| ())
}

/// The device key, for a service that may have it.
pub fn device_key(authd: Handle) -> Result<[u8; 32], i64> {
    let mut msg = Message::new(AUTH_KEY);
    ipc::call(authd, &mut msg)?;
    let mut r = checked(msg)?;
    let mut key = [0u8; 32];
    for (b, w) in key.chunks_exact_mut(8).zip(&mut r.data) {
        b.copy_from_slice(&w.to_le_bytes());
        // SAFETY: a valid, exclusive reference; volatile, so that the
        // compiler keeps the write.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
    if key == [0; 32] { Err(EACCES) } else { Ok(key) }
}

/// Asks for `bits` on `n` at the sign-in that opens the device key; true if
/// it is open already.
pub fn watch(authd: Handle, n: Handle, bits: u64) -> Result<bool, i64> {
    let mut msg = Message::new(AUTH_WATCH);
    msg.cap = n as u64;
    msg.data[0] = bits;
    ipc::call(authd, &mut msg)?;
    checked(msg).map(|r| r.data[0] == 1)
}
