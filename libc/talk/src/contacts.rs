//! The contact list as saved on the disk (`/disk/FoddiOS/talk/contacts`),
//! one contact per line:
//!
//! ```text
//! <public key, 64 hex digits> <0 or 1: safety code checked> <name>
//! ```
//!
//! Lines starting with `#` and empty lines are skipped. A contact is a
//! person's device, known by its long-term public key; the name is the one
//! the user gave it.

use crate::msg::{MAX_NAME, valid_text};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Contact<'a> {
    pub key: [u8; 32],
    /// The user compared the safety code with this person.
    pub verified: bool,
    pub name: &'a str,
}

fn hex_digit(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

/// Parses 64 hex digits into a key.
pub fn parse_key(s: &str) -> Option<[u8; 32]> {
    let s = s.as_bytes();
    if s.len() != 64 {
        return None;
    }
    let mut key = [0u8; 32];
    for (i, k) in key.iter_mut().enumerate() {
        *k = (hex_digit(s[2 * i])? << 4) | hex_digit(s[2 * i + 1])?;
    }
    Some(key)
}

/// Writes a key as 64 lowercase hex digits.
pub fn write_key(key: &[u8; 32], out: &mut [u8; 64]) {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for (i, b) in key.iter().enumerate() {
        out[2 * i] = HEX[(b >> 4) as usize];
        out[2 * i + 1] = HEX[(b & 15) as usize];
    }
}

impl<'a> Contact<'a> {
    /// Parses one line; `None` for a comment, an empty line or a line that
    /// is not a valid contact (it is skipped, not fatal).
    pub fn parse(line: &'a str) -> Option<Self> {
        let line = line.trim_end_matches('\r');
        if line.is_empty() || line.starts_with('#') {
            return None;
        }
        let (key, rest) = line.split_once(' ')?;
        let (verified, name) = rest.split_once(' ')?;
        let verified = match verified {
            "0" => false,
            "1" => true,
            _ => return None,
        };
        if !valid_text(name, MAX_NAME, false) {
            return None;
        }
        Some(Contact { key: parse_key(key)?, verified, name })
    }

    /// Writes the contact as one line with its line break; returns the
    /// length, or `None` if `out` is too small or the name is not valid.
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        if !valid_text(self.name, MAX_NAME, false) {
            return None;
        }
        let len = 64 + 3 + self.name.len() + 1;
        let out = out.get_mut(..len)?;
        let mut hex = [0u8; 64];
        write_key(&self.key, &mut hex);
        out[..64].copy_from_slice(&hex);
        out[64] = b' ';
        out[65] = if self.verified { b'1' } else { b'0' };
        out[66] = b' ';
        out[67..len - 1].copy_from_slice(self.name.as_bytes());
        out[len - 1] = b'\n';
        Some(len)
    }
}

/// The contacts in a saved list, in file order.
pub fn parse_all(text: &str) -> impl Iterator<Item = Contact<'_>> {
    text.split('\n').filter_map(Contact::parse)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn contacts_round_trip() {
        let c = Contact { key: [0xab; 32], verified: true, name: "Mario Rossi" };
        let mut buf = [0u8; 160];
        let n = c.write(&mut buf).unwrap();
        let line = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(line.starts_with("abababab"));
        assert!(line.ends_with(" 1 Mario Rossi\n"));
        assert_eq!(Contact::parse(line.trim_end()), Some(c));
    }

    #[test]
    fn list_skips_bad_lines() {
        let k = "00".repeat(32);
        let text = std::format!(
            "# contacts\n\n{k} 0 Anna\r\nzz 1 Bad key\n{k} 2 Bad flag\n{k} 1 Luca\n{k} 1\n"
        );
        let v: std::vec::Vec<_> = parse_all(&text).collect();
        assert_eq!(v.len(), 2);
        assert_eq!((v[0].name, v[0].verified), ("Anna", false));
        assert_eq!((v[1].name, v[1].verified), ("Luca", true));
    }

    extern crate std;
}
