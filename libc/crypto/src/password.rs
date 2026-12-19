//! Stored passwords: the text form FoddiOS keeps on the disk for the
//! administrator password (`pbkdf2-sha256$<iterations>$<salt>$<key>`,
//! salt and key in hex), and checking a password against it.

use crate::hash::{Sha256, pbkdf2};

/// The most iterations a stored password may ask for, so that a damaged
/// file cannot stall the program that checks it.
pub const MAX_ITERATIONS: u32 = 10_000_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Stored {
    pub iterations: u32,
    pub salt: [u8; 16],
    pub key: [u8; 32],
}

fn unhex(text: &str, out: &mut [u8]) -> Option<()> {
    let b = text.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| (c as char).to_digit(16).map(|v| v as u8);
        *o = d(b[2 * i])? << 4 | d(b[2 * i + 1])?;
    }
    Some(())
}

impl Stored {
    /// Derives the stored form of `password` with the given salt.
    pub fn new(password: &[u8], salt: [u8; 16], iterations: u32) -> Stored {
        let mut key = [0u8; 32];
        pbkdf2::<Sha256>(password, &salt, iterations, &mut key);
        Stored { iterations, salt, key }
    }

    /// Reads the text form; `None` if it is not one.
    pub fn parse(text: &str) -> Option<Stored> {
        let mut parts = text.trim().split('$');
        if parts.next()? != "pbkdf2-sha256" {
            return None;
        }
        let iterations: u32 = parts.next()?.parse().ok()?;
        if iterations == 0 || iterations > MAX_ITERATIONS {
            return None;
        }
        let mut stored = Stored { iterations, salt: [0; 16], key: [0; 32] };
        unhex(parts.next()?, &mut stored.salt)?;
        unhex(parts.next()?, &mut stored.key)?;
        if parts.next().is_some() {
            return None;
        }
        Some(stored)
    }

    /// True if `password` is the stored one. The comparison takes the
    /// same time whatever the password.
    pub fn verify(&self, password: &[u8]) -> bool {
        let mut key = [0u8; 32];
        pbkdf2::<Sha256>(password, &self.salt, self.iterations, &mut key);
        let ok = crate::ct_eq(&key, &self.key);
        crate::wipe(&mut key);
        ok
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::format;
    use std::string::String;

    fn hex(b: &[u8]) -> String {
        b.iter().map(|x| format!("{x:02x}")).collect()
    }

    /// A password made for this run: tests keep no fixed secret.
    fn made_up(seed: u64) -> [u8; 16] {
        let t = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(1);
        let mut x = t ^ seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut out = [0u8; 16];
        for o in out.iter_mut() {
            x ^= x << 13;
            x ^= x >> 7;
            x ^= x << 17;
            *o = b'a' + (x % 26) as u8;
        }
        out
    }

    #[test]
    fn round_trip() {
        let password = made_up(1);
        let stored = Stored::new(&password, made_up(2), 1000);
        let text = format!("pbkdf2-sha256$1000${}${}\n", hex(&stored.salt), hex(&stored.key));
        let read = Stored::parse(&text).unwrap();
        assert_eq!(read, stored);
        assert!(read.verify(&password));
        let mut other = password;
        other[3] ^= 1;
        assert!(!read.verify(&other));
        assert!(!read.verify(&password[..15]));
        assert!(!read.verify(b""));
    }

    #[test]
    fn refuses_other_text() {
        let salt = "00".repeat(16);
        let key = "11".repeat(32);
        assert!(Stored::parse(&format!("pbkdf2-sha256$1000${salt}${key}")).is_some());
        assert!(Stored::parse(&format!("pbkdf2-sha1$1000${salt}${key}")).is_none());
        assert!(Stored::parse(&format!("pbkdf2-sha256$0${salt}${key}")).is_none());
        assert!(Stored::parse(&format!("pbkdf2-sha256$4000000000${salt}${key}")).is_none());
        assert!(Stored::parse(&format!("pbkdf2-sha256$1000${salt}${key}$more")).is_none());
        assert!(Stored::parse(&format!("pbkdf2-sha256$1000${}${key}", &salt[2..])).is_none());
        assert!(Stored::parse(&format!("pbkdf2-sha256$1000${salt}$zz{}", &key[2..])).is_none());
        assert!(Stored::parse("").is_none());
    }
}
