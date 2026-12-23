//! foddi-vault: the user's password and what it protects (ADR-0096).
//!
//! One random 32-byte **device key** seals the keys of the AI services and
//! the apps' secrets on the disk. Without a password it is saved as it is (`device-key`), so
//! the secrets are only unreadable in a copy of their own files. With a
//! password the plain copy is removed and only wrapped copies remain
//! (`user-keys`, [`keyfile`]): one opened by the password through Argon2id,
//! one by the recovery code. A wrong password does not open the key, so no
//! password hash is kept beside it.
//!
//! [`Vault`] is the state `authd` keeps; it reaches the disk through
//! [`Files`], so the order of its writes is tested on the host by cutting
//! them short at every step. [`secrets`] is the store for apps' secrets,
//! [`files`] the key of the user's files and [`attempts`] the pause after
//! wrong passwords.

#![no_std]

extern crate alloc;
#[cfg(test)]
extern crate std;

pub mod attempts;
pub mod files;
pub mod keyfile;
pub mod secrets;

use alloc::vec::Vec;
use foddi_crypto::argon2::Cost;
use foddi_crypto::wipe;
use keyfile::KeyFile;

/// The size of the device key.
pub const KEY: usize = 32;

/// The names [`Files`] is asked for.
pub const DEVICE_KEY: &str = "device-key";
pub const USER_KEYS: &str = "user-keys";
pub const USER_KEYS_NEW: &str = "user-keys.new";
/// A second copy: with encrypted files (ADR-0112) the key is worth them all.
pub const USER_KEYS_COPY: &str = "user-keys.copy";

/// The shortest password, in characters, and the longest, in bytes.
pub const PASSWORD_MIN: usize = 8;
pub const PASSWORD_MAX: usize = 128;

/// Whether `p` may be a password: long enough, and only characters that a
/// keyboard types.
pub fn valid_password(p: &str) -> bool {
    p.len() <= PASSWORD_MAX
        && p.chars().count() >= PASSWORD_MIN
        && !p.chars().any(|c| c.is_control())
}

/// Why something was not done.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The password or the recovery code does not fit.
    Wrong,
    /// Not allowed as a password.
    Invalid,
    /// The user has not signed in yet.
    Locked,
    /// There is no password.
    NoPassword,
    /// The disk answered with this error.
    Disk(i64),
    /// The memory for Argon2id could not be had.
    Memory,
}

/// The folder where the key files are, and the random numbers.
pub trait Files {
    /// The bytes of a file; `None` when it is missing.
    fn read(&mut self, name: &str) -> Option<Vec<u8>>;
    fn write(&mut self, name: &str, data: &[u8]) -> Result<(), i64>;
    fn rename(&mut self, from: &str, to: &str) -> Result<(), i64>;
    /// Overwrites a file with zeroes and removes it.
    fn erase(&mut self, name: &str) -> Result<(), i64>;
    fn random(&mut self, out: &mut [u8]);
}

/// The device key and how it is kept.
pub struct Vault<F: Files> {
    pub files: F,
    cost: Cost,
    key: Option<[u8; KEY]>,
    wrapped: Option<KeyFile>,
    /// What [`Vault::load`] had to repair, for the log.
    pub note: Option<&'static str>,
}

impl<F: Files> Vault<F> {
    /// Reads the state from the disk and finishes a change that was cut
    /// short. New passwords are stretched with `cost`.
    pub fn load(mut files: F, cost: Cost) -> Vault<F> {
        let mut note = None;
        let mut plain = files.read(DEVICE_KEY);
        let bytes = files.read(USER_KEYS);
        let mut wrapped = bytes.as_deref().and_then(KeyFile::parse);
        if bytes.is_some() && wrapped.is_none() {
            note = Some("the file with the user's keys is damaged");
        }
        if let Some(new) = files.read(USER_KEYS_NEW) {
            // A change was cut short. The new file counts only when the old
            // one was already removed; while either old copy of the key is
            // there, the change was never confirmed to the user.
            let new = KeyFile::parse(&new);
            if wrapped.is_none() && plain.is_none() && new.is_some() {
                let _ = files.erase(USER_KEYS);
                if files.rename(USER_KEYS_NEW, USER_KEYS).is_ok() {
                    note = Some("finished a password change that was interrupted");
                }
                wrapped = new;
            } else {
                let _ = files.erase(USER_KEYS_NEW);
            }
        }
        if wrapped.is_none() && plain.as_ref().is_none_or(|p| p.len() != KEY) {
            // Neither copy of the key is left: the second file has it.
            if let Some(copy) = files.read(USER_KEYS_COPY)
                && let Some(file) = KeyFile::parse(&copy)
            {
                if files.read(USER_KEYS).is_some() {
                    let _ = files.erase(USER_KEYS);
                }
                let _ = files.write(USER_KEYS, &copy);
                note = Some("the file with the user's keys was repaired from its copy");
                wrapped = Some(file);
            }
        }
        let mut key = None;
        if let Some(p) = plain.as_mut() {
            if wrapped.is_some() {
                let _ = files.erase(DEVICE_KEY);
            } else if p.len() == KEY {
                let mut k = [0; KEY];
                k.copy_from_slice(p);
                key = Some(k);
            } else if !p.is_empty() {
                note = Some("the device key is damaged: a new one will be made");
            }
            wipe(p);
        }
        let mut vault = Vault { files, cost, key, wrapped, note };
        vault.keep_copy();
        vault
    }

    /// Brings the second copy in step with the file. Without it everything
    /// still works, so an error is left for the next start.
    fn keep_copy(&mut self) {
        let f = &mut self.files;
        let copy = f.read(USER_KEYS_COPY);
        match f.read(USER_KEYS).filter(|b| KeyFile::parse(b).is_some()) {
            Some(bytes) if copy.as_deref() != Some(&bytes[..]) => {
                let _ = f.write(USER_KEYS_COPY, &bytes);
            }
            None if self.wrapped.is_none() && copy.is_some() => {
                let _ = f.erase(USER_KEYS_COPY);
            }
            _ => {}
        }
    }

    pub fn has_password(&self) -> bool {
        self.wrapped.is_some()
    }

    /// Whether the device key is at hand: always without a password, after
    /// the first sign-in with one.
    pub fn is_open(&self) -> bool {
        self.wrapped.is_none() || self.key.is_some()
    }

    /// The device key, made now if there is none. Without a disk it lives
    /// until the machine is turned off.
    pub fn key(&mut self) -> Result<[u8; KEY], Error> {
        if let Some(k) = self.key {
            return Ok(k);
        }
        if self.wrapped.is_some() {
            return Err(Error::Locked);
        }
        let mut k = [0; KEY];
        self.files.random(&mut k);
        match self.files.write(DEVICE_KEY, &k) {
            Ok(()) | Err(NO_DISK) => {}
            Err(e) => return Err(Error::Disk(e)),
        }
        self.key = Some(k);
        Ok(k)
    }

    /// Checks the password and opens the vault.
    pub fn sign_in(&mut self, password: &str) -> Result<(), Error> {
        let file = self.wrapped.as_ref().ok_or(Error::NoPassword)?;
        self.key = Some(file.open_password(password)?);
        Ok(())
    }

    /// Sets the first password (`old` is then ignored) or replaces the one
    /// there is. `recovery` is the new recovery code, which replaces the
    /// earlier one.
    pub fn set_password(&mut self, old: &str, new: &str, recovery: &str) -> Result<(), Error> {
        if !valid_password(new) {
            return Err(Error::Invalid);
        }
        let key = match &self.wrapped {
            Some(file) => file.open_password(old)?,
            None => self.key()?,
        };
        self.wrap(key, new, recovery)
    }

    /// Sets a new password with the recovery code, for a forgotten one.
    pub fn recover(&mut self, code: &str, new: &str, recovery: &str) -> Result<(), Error> {
        if !valid_password(new) {
            return Err(Error::Invalid);
        }
        let file = self.wrapped.as_ref().ok_or(Error::NoPassword)?;
        let key = file.open_recovery(code)?;
        self.wrap(key, new, recovery)
    }

    fn wrap(&mut self, key: [u8; KEY], password: &str, recovery: &str) -> Result<(), Error> {
        let f = &mut self.files;
        let file = KeyFile::make(&key, password, recovery, self.cost, &mut |b| f.random(b))?;
        let bytes = file.to_bytes();
        if self.wrapped.is_some() && f.read(USER_KEYS).is_none() {
            // An earlier change could not rename its file, which is now the
            // only one with the key: do not write over it.
            f.rename(USER_KEYS_NEW, USER_KEYS).map_err(Error::Disk)?;
        }
        // The new file is on the disk and read back before the old copy of
        // the key goes: a power cut leaves at least one that opens.
        f.write(USER_KEYS_NEW, &bytes).map_err(Error::Disk)?;
        if f.read(USER_KEYS_NEW).as_deref() != Some(&bytes[..]) {
            let _ = f.erase(USER_KEYS_NEW);
            return Err(Error::Disk(IO));
        }
        if f.read(USER_KEYS).is_some() {
            f.erase(USER_KEYS).map_err(Error::Disk)?;
        }
        // From here on the change counts, whatever the disk says next: the
        // next start finishes it.
        let renamed = f.rename(USER_KEYS_NEW, USER_KEYS);
        if f.read(DEVICE_KEY).is_some() {
            renamed.and_then(|()| f.erase(DEVICE_KEY)).map_err(Error::Disk)?;
        }
        self.wrapped = Some(file);
        self.key = Some(key);
        self.keep_copy();
        Ok(())
    }

    /// Goes back to no password: the device key is saved as it is.
    pub fn remove_password(&mut self, password: &str) -> Result<(), Error> {
        let file = self.wrapped.as_ref().ok_or(Error::NoPassword)?;
        let key = file.open_password(password)?;
        self.files.write(DEVICE_KEY, &key).map_err(Error::Disk)?;
        if self.files.read(DEVICE_KEY).as_deref() != Some(&key[..]) {
            let _ = self.files.erase(DEVICE_KEY);
            return Err(Error::Disk(IO));
        }
        self.files.erase(USER_KEYS).map_err(Error::Disk)?;
        self.wrapped = None;
        self.key = Some(key);
        self.keep_copy();
        Ok(())
    }
}

impl<F: Files> Drop for Vault<F> {
    fn drop(&mut self) {
        if let Some(k) = self.key.as_mut() {
            wipe(k);
        }
    }
}

/// The kernel's error codes for "no such device" and "input/output error"
/// (`libfoddi::syscall`).
pub const NO_DISK: i64 = -19;
const IO: i64 = -5;

#[cfg(test)]
mod tests;
