//! The key store: the API keys of the agents, encrypted on the disk
//! (`FoddiOS/agent-keys.bin`, ADR-0064 step 3).
//!
//! Each key is sealed on its own with ChaCha20-Poly1305 (RFC 8439) under
//! the device key, a random 32-byte value kept in `FoddiOS/device-key`.
//! The slot number is authenticated with the key, so a record cannot be
//! moved to another agent.
//!
//! What this protects: the keys are not readable in the store file, in a
//! copy or backup of it, or by a program that is shown that one file.
//! What it does not protect: someone who has the whole disk has the
//! device key too. That changes when the device key can be derived from
//! the user's password or kept in a TPM.
//!
//! The file is `FAK1`, then one record per key:
//! slot (1 byte), key length (2 bytes, little endian), nonce (12 bytes),
//! the sealed key, tag (16 bytes).

use foddi_crypto::chacha;

/// The longest key kept.
pub const KEY_MAX: usize = 256;
/// The size of the device key.
pub const DEVICE_KEY: usize = 32;
const MAGIC: &[u8; 4] = b"FAK1";
const HEAD: usize = 1 + 2 + 12;
const TAG: usize = 16;
/// Room for a key of every provider slot.
pub const STORE_MAX: usize = MAGIC.len() + crate::route::PROVIDERS * (HEAD + KEY_MAX + TAG);

/// The keys, as they are on the disk.
pub struct Store {
    buf: [u8; STORE_MAX],
    len: usize,
}

impl Default for Store {
    fn default() -> Store {
        Store::new()
    }
}

/// What a record's key is bound to.
fn aad(slot: u8) -> [u8; 5] {
    [MAGIC[0], MAGIC[1], MAGIC[2], MAGIC[3], slot]
}

impl Store {
    /// A store with no key.
    pub const fn new() -> Store {
        let mut buf = [0; STORE_MAX];
        buf[0] = MAGIC[0];
        buf[1] = MAGIC[1];
        buf[2] = MAGIC[2];
        buf[3] = MAGIC[3];
        Store { buf, len: MAGIC.len() }
    }

    /// Reads the file's bytes; `None` when they are not a key store.
    pub fn load(bytes: &[u8]) -> Option<Store> {
        if bytes.len() > STORE_MAX || !bytes.starts_with(MAGIC) {
            return None;
        }
        let mut s = Store::new();
        s.buf[..bytes.len()].copy_from_slice(bytes);
        s.len = bytes.len();
        // Every record must be whole.
        let mut at = MAGIC.len();
        while at < s.len {
            at = s.record_end(at)?;
        }
        Some(s)
    }

    /// The bytes to save.
    pub fn as_bytes(&self) -> &[u8] {
        &self.buf[..self.len]
    }

    /// The end of the record that starts at `at`.
    fn record_end(&self, at: usize) -> Option<usize> {
        if at + HEAD > self.len {
            return None;
        }
        let n = u16::from_le_bytes([self.buf[at + 1], self.buf[at + 2]]) as usize;
        let end = at + HEAD + n + TAG;
        (n <= KEY_MAX && end <= self.len).then_some(end)
    }

    /// Where the record of `slot` starts and ends.
    fn find(&self, slot: u8) -> Option<(usize, usize)> {
        let mut at = MAGIC.len();
        while at < self.len {
            let end = self.record_end(at)?;
            if self.buf[at] == slot {
                return Some((at, end));
            }
            at = end;
        }
        None
    }

    /// Whether a key is kept for `slot`.
    pub fn has(&self, slot: u8) -> bool {
        self.find(slot).is_some()
    }

    /// Forgets the key of `slot`; whether there was one.
    pub fn remove(&mut self, slot: u8) -> bool {
        let Some((at, end)) = self.find(slot) else { return false };
        self.buf.copy_within(end..self.len, at);
        let new_len = self.len - (end - at);
        foddi_crypto::wipe(&mut self.buf[new_len..self.len]);
        self.len = new_len;
        true
    }

    /// Keeps `key` for `slot`, replacing an earlier one. `nonce` must be
    /// fresh random bytes: never the same twice under one device key.
    /// `false` when the key is empty or too long.
    pub fn set(
        &mut self,
        device: &[u8; DEVICE_KEY],
        slot: u8,
        key: &[u8],
        nonce: [u8; 12],
    ) -> bool {
        if key.is_empty() || key.len() > KEY_MAX {
            return false;
        }
        self.remove(slot);
        let at = self.len;
        let end = at + HEAD + key.len() + TAG;
        if end > self.buf.len() {
            return false;
        }
        self.buf[at] = slot;
        self.buf[at + 1..at + 3].copy_from_slice(&(key.len() as u16).to_le_bytes());
        self.buf[at + 3..at + HEAD].copy_from_slice(&nonce);
        let body = at + HEAD;
        self.buf[body..body + key.len()].copy_from_slice(key);
        let tag = chacha::seal(device, &nonce, &aad(slot), &mut self.buf[body..body + key.len()]);
        self.buf[body + key.len()..end].copy_from_slice(&tag);
        self.len = end;
        true
    }

    /// Opens the key of `slot` into `out`; its length. `None` when there
    /// is none, or when it was not sealed under this device key for this
    /// slot (`out` is wiped then).
    pub fn get(&self, device: &[u8; DEVICE_KEY], slot: u8, out: &mut [u8]) -> Option<usize> {
        let (at, end) = self.find(slot)?;
        let n = end - at - HEAD - TAG;
        if n > out.len() {
            return None;
        }
        let mut nonce = [0u8; 12];
        nonce.copy_from_slice(&self.buf[at + 3..at + HEAD]);
        let body = at + HEAD;
        out[..n].copy_from_slice(&self.buf[body..body + n]);
        if chacha::open(device, &nonce, &aad(slot), &mut out[..n], &self.buf[body + n..end]) {
            Some(n)
        } else {
            foddi_crypto::wipe(&mut out[..n]);
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Read;

    /// Random bytes of this run: no key is written in the repository.
    fn random<const N: usize>() -> [u8; N] {
        let mut out = [0u8; N];
        std::fs::File::open("/dev/urandom").unwrap().read_exact(&mut out).unwrap();
        out
    }

    fn made_up_key(n: usize) -> Vec<u8> {
        let raw: [u8; KEY_MAX] = random();
        raw[..n].iter().map(|b| b'a' + b % 26).collect()
    }

    #[test]
    fn keys_come_back_and_are_not_in_the_file() {
        let device: [u8; 32] = random();
        let (k0, k3) = (made_up_key(108), made_up_key(51));
        let mut s = Store::new();
        assert!(!s.has(0));
        assert!(s.set(&device, 0, &k0, random()));
        assert!(s.set(&device, 3, &k3, random()));
        let file = s.as_bytes().to_vec();
        for k in [&k0, &k3] {
            assert!(!file.windows(k.len()).any(|w| w == &k[..]), "a key is readable in the file");
            assert!(!file.windows(12).any(|w| w == &k[..12]));
        }
        let s = Store::load(&file).unwrap();
        let mut out = [0u8; KEY_MAX];
        assert_eq!(s.get(&device, 0, &mut out).map(|n| out[..n].to_vec()), Some(k0.clone()));
        assert_eq!(s.get(&device, 3, &mut out).map(|n| out[..n].to_vec()), Some(k3));
        assert_eq!(s.get(&device, 1, &mut out), None);
        // Too small a buffer gives nothing.
        assert_eq!(s.get(&device, 0, &mut out[..50]), None);
    }

    #[test]
    fn replace_and_remove() {
        let device: [u8; 32] = random();
        let (a, b, c) = (made_up_key(40), made_up_key(200), made_up_key(64));
        let mut s = Store::new();
        assert!(s.set(&device, 1, &a, random()));
        assert!(s.set(&device, 2, &c, random()));
        assert!(s.set(&device, 1, &b, random()));
        let mut out = [0u8; KEY_MAX];
        assert_eq!(s.get(&device, 1, &mut out).map(|n| out[..n].to_vec()), Some(b));
        assert_eq!(s.get(&device, 2, &mut out).map(|n| out[..n].to_vec()), Some(c.clone()));
        assert!(s.remove(1));
        assert!(!s.remove(1));
        assert!(!s.has(1));
        assert_eq!(s.get(&device, 2, &mut out).map(|n| out[..n].to_vec()), Some(c));
        assert!(s.remove(2));
        assert_eq!(s.as_bytes(), MAGIC);
        assert!(!s.set(&device, 0, &[], random()));
        assert!(!s.set(&device, 0, &[b'x'; KEY_MAX + 1], random()));
        // Every slot can hold the longest key.
        let long = made_up_key(KEY_MAX);
        for slot in 0..crate::route::PROVIDERS as u8 {
            assert!(s.set(&device, slot, &long, random()));
        }
        assert_eq!(s.as_bytes().len(), STORE_MAX);
    }

    #[test]
    fn wrong_device_key_moved_record_and_damage() {
        let device: [u8; 32] = random();
        let other: [u8; 32] = random();
        let key = made_up_key(80);
        let mut s = Store::new();
        assert!(s.set(&device, 2, &key, random()));
        let mut out = [0u8; KEY_MAX];
        assert_eq!(s.get(&other, 2, &mut out), None);
        assert!(out.iter().all(|&b| b == 0), "a failed open leaves nothing behind");
        let good = s.as_bytes().to_vec();
        // The record moved to another slot does not open.
        let mut moved = good.clone();
        moved[MAGIC.len()] = 5;
        assert_eq!(Store::load(&moved).unwrap().get(&device, 5, &mut out), None);
        // A changed byte does not open.
        let mut bad = good.clone();
        let last = bad.len() - TAG - 1;
        bad[last] ^= 1;
        assert_eq!(Store::load(&bad).unwrap().get(&device, 2, &mut out), None);
        // Cut or foreign files are refused.
        assert!(Store::load(&good[..good.len() - 1]).is_none());
        assert!(Store::load(b"hello").is_none());
        assert!(Store::load(MAGIC).is_some());
    }
}
