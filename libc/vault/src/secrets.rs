//! The store for an app's secrets: mail passwords, account tokens. Each app
//! has a file of its own (`FoddiOS/secrets/<app>.bin`), sealed under a key
//! derived from the device key and the app's number.
//!
//! The file is `FVS1` and then one record per secret: name length (1 byte),
//! value length (2 bytes, little endian), nonce (12 bytes), the sealed name
//! and value, tag (16 bytes). The lengths are authenticated.

use alloc::vec::Vec;
use foddi_crypto::hash::{Sha256, hkdf_expand, hkdf_extract};
use foddi_crypto::{chacha, wipe};

const MAGIC: &[u8; 4] = b"FVS1";
const HEAD: usize = 1 + 2 + 12;
const TAG: usize = 16;

/// The longest name and value, and how many secrets an app may keep.
pub const NAME_MAX: usize = 64;
pub const VALUE_MAX: usize = 8 * 1024;
pub const COUNT_MAX: usize = 32;
/// The longest file.
pub const FILE_MAX: usize = MAGIC.len() + COUNT_MAX * (HEAD + NAME_MAX + VALUE_MAX + TAG);

struct Entry {
    name: Vec<u8>,
    value: Vec<u8>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        wipe(&mut self.value);
    }
}

/// An app's secrets, opened.
#[derive(Default)]
pub struct Secrets {
    entries: Vec<Entry>,
}

/// The key of app `app`'s file.
pub fn app_key(device: &[u8; crate::KEY], app: u64) -> [u8; 32] {
    let (mut prk, mut key) = ([0; 32], [0; 32]);
    hkdf_extract::<Sha256>(b"foddios app secrets", device, &mut prk);
    hkdf_expand::<Sha256>(&prk, &[&app.to_le_bytes()], &mut key);
    wipe(&mut prk);
    key
}

fn aad(name: usize, value: usize) -> [u8; 7] {
    let v = (value as u16).to_le_bytes();
    [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], name as u8, v[0], v[1]]
}

impl Secrets {
    /// Opens a file; `None` when it is damaged or not sealed under `key`.
    pub fn open(key: &[u8; 32], file: &[u8]) -> Option<Secrets> {
        let mut rest = file.strip_prefix(MAGIC)?;
        let mut entries: Vec<Entry> = Vec::new();
        while !rest.is_empty() {
            let (head, tail) = rest.split_at_checked(HEAD)?;
            let (n, v) = (head[0] as usize, u16::from_le_bytes([head[1], head[2]]) as usize);
            let (body, tail) = tail.split_at_checked(n + v)?;
            let (tag, tail) = tail.split_at_checked(TAG)?;
            let nonce = head[3..].try_into().ok()?;
            let mut value = body.to_vec();
            if !chacha::open(key, &nonce, &aad(n, v), &mut value, tag) {
                wipe(&mut value);
                return None;
            }
            // A copy, so that the value has a buffer of its own to wipe.
            entries.push(Entry { name: value[..n].to_vec(), value: value[n..].to_vec() });
            wipe(&mut value);
            rest = tail;
        }
        Some(Secrets { entries })
    }

    /// The file's bytes, with a new nonce for each record.
    pub fn seal(&self, key: &[u8; 32], random: &mut dyn FnMut(&mut [u8])) -> Vec<u8> {
        let size: usize = self.entries.iter().map(|e| e.name.len() + e.value.len()).sum();
        // In one piece: growing would leave opened values behind.
        let mut out =
            Vec::with_capacity(MAGIC.len() + size + self.entries.len() * (HEAD + TAG));
        out.extend_from_slice(MAGIC);
        for e in &self.entries {
            let (n, v) = (e.name.len(), e.value.len());
            let mut nonce = [0; 12];
            random(&mut nonce);
            out.push(n as u8);
            out.extend_from_slice(&(v as u16).to_le_bytes());
            out.extend_from_slice(&nonce);
            let at = out.len();
            out.extend_from_slice(&e.name);
            out.extend_from_slice(&e.value);
            let tag = chacha::seal(key, &nonce, &aad(n, v), &mut out[at..]);
            out.extend_from_slice(&tag);
        }
        out
    }

    pub fn get(&self, name: &[u8]) -> Option<&[u8]> {
        self.entries.iter().find(|e| e.name == name).map(|e| &e.value[..])
    }

    /// Keeps `value` under `name`, replacing an earlier one; `false` when
    /// it is too long or there is no room.
    pub fn put(&mut self, name: &[u8], value: &[u8]) -> bool {
        if name.is_empty() || name.len() > NAME_MAX || value.len() > VALUE_MAX {
            return false;
        }
        if self.get(name).is_none() && self.entries.len() == COUNT_MAX {
            return false;
        }
        self.delete(name);
        self.entries.push(Entry { name: name.to_vec(), value: value.to_vec() });
        true
    }

    /// Forgets `name`; whether it was there.
    pub fn delete(&mut self, name: &[u8]) -> bool {
        let before = self.entries.len();
        self.entries.retain(|e| e.name != name);
        self.entries.len() != before
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }
}
