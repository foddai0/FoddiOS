//! The file that wraps the device key (`FoddiOS/user-keys`).
//!
//! ```text
//! "FUK1" memory:u32 passes:u32 lanes:u32
//!   password: salt[16] sealed[32] tag[16]
//!   recovery: salt[16] sealed[32] tag[16]
//! ```
//!
//! Numbers are little endian. The password goes through Argon2id with the
//! costs in the file, so they can grow; the recovery code is 128 random
//! bits, which nobody can guess, so HKDF-SHA256 is enough for it. Both keys
//! seal the device key with ChaCha20-Poly1305. A salt is never used twice,
//! so neither is a wrapping key, and the nonce can be zero. The header and
//! which of the two copies it is are authenticated.

use crate::{Error, KEY};
use alloc::vec::Vec;
use foddi_crypto::argon2::{Block, Cost, argon2id};
use foddi_crypto::hash::{Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::{chacha, wipe};

const MAGIC: &[u8; 4] = b"FUK1";
const SALT: usize = 16;
const TAG: usize = 16;
const HEAD: usize = 4 + 3 * 4;
const COPY: usize = SALT + KEY + TAG;
/// The size of the file.
pub const FILE: usize = HEAD + 2 * COPY;

/// What a new password costs to try: 32 MiB and three passes, above the
/// minimum OWASP recommends for Argon2id (19 MiB, two passes) and small
/// enough for a machine with 256 MiB of memory.
pub const DEFAULT_COST: Cost = Cost { memory: 32 * 1024, passes: 3, lanes: 1 };
/// Files that ask for more than this are damaged.
const MAX_COST: Cost = Cost { memory: 1024 * 1024, passes: 64, lanes: 16 };

#[derive(Clone, Copy)]
struct Wrapped {
    salt: [u8; SALT],
    sealed: [u8; KEY],
    tag: [u8; TAG],
}

/// A parsed key file.
#[derive(Clone, Copy)]
pub struct KeyFile {
    cost: Cost,
    password: Wrapped,
    recovery: Wrapped,
}

fn head(cost: Cost) -> [u8; HEAD] {
    let mut h = [0; HEAD];
    h[..4].copy_from_slice(MAGIC);
    for (b, v) in h[4..].chunks_exact_mut(4).zip([cost.memory, cost.passes, cost.lanes]) {
        b.copy_from_slice(&v.to_le_bytes());
    }
    h
}

/// What a copy is bound to: the header, and `P` or `R`.
fn aad(cost: Cost, which: u8) -> [u8; HEAD + 1] {
    let mut a = [which; HEAD + 1];
    a[..HEAD].copy_from_slice(&head(cost));
    a
}

fn password_key(password: &str, salt: &[u8; SALT], cost: Cost) -> Result<[u8; KEY], Error> {
    let blocks = cost.blocks().ok_or(Error::Invalid)?;
    let mut memory = Vec::new();
    memory.try_reserve_exact(blocks).map_err(|_| Error::Memory)?;
    memory.resize(blocks, Block::ZERO);
    let mut key = [0; KEY];
    if !argon2id(password.as_bytes(), salt, b"", b"", cost, &mut memory, &mut key) {
        return Err(Error::Invalid);
    }
    Ok(key)
}

fn recovery_key(code: &str, salt: &[u8; SALT]) -> [u8; KEY] {
    let (mut prk, mut key) = ([0; 32], [0; KEY]);
    hkdf_extract::<Sha256>(salt, code.as_bytes(), &mut prk);
    hkdf_expand::<Sha256>(&prk, &[b"foddios recovery code"], &mut key);
    wipe(&mut prk);
    key
}

impl Wrapped {
    fn seal(mut kek: [u8; KEY], salt: [u8; SALT], device: &[u8; KEY], aad: &[u8]) -> Wrapped {
        let mut sealed = *device;
        let tag = chacha::seal(&kek, &[0; 12], aad, &mut sealed);
        wipe(&mut kek);
        Wrapped { salt, sealed, tag }
    }

    fn open(&self, mut kek: [u8; KEY], aad: &[u8]) -> Result<[u8; KEY], Error> {
        let mut key = self.sealed;
        let ok = chacha::open(&kek, &[0; 12], aad, &mut key, &self.tag);
        wipe(&mut kek);
        if ok {
            Ok(key)
        } else {
            wipe(&mut key);
            Err(Error::Wrong)
        }
    }
}

impl KeyFile {
    /// Wraps `device` for a password and a recovery code, with fresh salts
    /// from `random`.
    pub fn make(
        device: &[u8; KEY],
        password: &str,
        recovery: &str,
        cost: Cost,
        random: &mut dyn FnMut(&mut [u8]),
    ) -> Result<KeyFile, Error> {
        let (mut s1, mut s2) = ([0; SALT], [0; SALT]);
        random(&mut s1);
        random(&mut s2);
        let kek = password_key(password, &s1, cost)?;
        Ok(KeyFile {
            cost,
            password: Wrapped::seal(kek, s1, device, &aad(cost, b'P')),
            recovery: Wrapped::seal(recovery_key(recovery, &s2), s2, device, &aad(cost, b'R')),
        })
    }

    /// Reads the file's bytes; `None` when they are not a key file.
    pub fn parse(bytes: &[u8]) -> Option<KeyFile> {
        if bytes.len() != FILE || !bytes.starts_with(MAGIC) {
            return None;
        }
        let num = |at: usize| u32::from_le_bytes(bytes[at..at + 4].try_into().unwrap());
        let cost = Cost { memory: num(4), passes: num(8), lanes: num(12) };
        cost.blocks()?;
        if cost.memory > MAX_COST.memory
            || cost.passes > MAX_COST.passes
            || cost.lanes > MAX_COST.lanes
        {
            return None;
        }
        let copy = |at: usize| Wrapped {
            salt: bytes[at..at + SALT].try_into().unwrap(),
            sealed: bytes[at + SALT..at + SALT + KEY].try_into().unwrap(),
            tag: bytes[at + SALT + KEY..at + COPY].try_into().unwrap(),
        };
        Some(KeyFile { cost, password: copy(HEAD), recovery: copy(HEAD + COPY) })
    }

    pub fn to_bytes(&self) -> [u8; FILE] {
        let mut out = [0; FILE];
        out[..HEAD].copy_from_slice(&head(self.cost));
        for (b, w) in out[HEAD..].chunks_exact_mut(COPY).zip([&self.password, &self.recovery]) {
            b[..SALT].copy_from_slice(&w.salt);
            b[SALT..SALT + KEY].copy_from_slice(&w.sealed);
            b[SALT + KEY..].copy_from_slice(&w.tag);
        }
        out
    }

    /// The device key, if the password is right.
    pub fn open_password(&self, password: &str) -> Result<[u8; KEY], Error> {
        let kek = password_key(password, &self.password.salt, self.cost)?;
        self.password.open(kek, &aad(self.cost, b'P'))
    }

    /// The device key, if the recovery code is right.
    pub fn open_recovery(&self, code: &str) -> Result<[u8; KEY], Error> {
        self.recovery.open(recovery_key(code, &self.recovery.salt), &aad(self.cost, b'R'))
    }
}
