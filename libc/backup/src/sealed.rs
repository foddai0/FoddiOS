//! The passphrase and the destinations' secrets as FoddiOS keeps them on
//! this machine: sealed with ChaCha20-Poly1305 (RFC 8439) under a random
//! device key, as the agents' keys are (ADR-0064).
//!
//! What this protects: the secrets are not readable in their files, in a
//! copy of them, or by a program shown one of them. What it does not
//! protect: someone who has the whole disk has the device key too.
//!
//! A file is the magic, the nonce (12 bytes), the sealed text and the tag
//! (16 bytes). The magic and what the file is for are authenticated, so one
//! file cannot stand in for another.

use crate::Rng;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_crypto::chacha;

/// Ends in a zero byte, which no passphrase or secrets file in plain text
/// starts with.
const MAGIC: &[u8; 5] = b"FBS1\0";
const HEAD: usize = MAGIC.len() + 12;
const TAG: usize = 16;

fn aad(what: &str) -> Vec<u8> {
    [MAGIC, what.as_bytes()].concat()
}

/// Whether `file` was made by [`seal`]; if not it is plain text from before.
pub fn is_sealed(file: &[u8]) -> bool {
    file.starts_with(MAGIC)
}

/// The bytes to save for `text`, which is the file `what`.
pub fn seal(key: &[u8; 32], what: &str, text: &str, rng: &mut dyn Rng) -> Vec<u8> {
    let mut nonce = [0u8; 12];
    rng.fill(&mut nonce);
    let mut out = Vec::with_capacity(HEAD + text.len() + TAG);
    out.extend_from_slice(MAGIC);
    out.extend_from_slice(&nonce);
    out.extend_from_slice(text.as_bytes());
    let tag = chacha::seal(key, &nonce, &aad(what), &mut out[HEAD..]);
    out.extend_from_slice(&tag);
    out
}

/// The text of a file made by [`seal`]; `None` when it was sealed under
/// another key or for another file, or is damaged.
pub fn open(key: &[u8; 32], what: &str, file: &[u8]) -> Option<String> {
    if !is_sealed(file) || file.len() < HEAD + TAG {
        return None;
    }
    let (head, rest) = file.split_at(HEAD);
    let (body, tag) = rest.split_at(rest.len() - TAG);
    let mut nonce = [0u8; 12];
    nonce.copy_from_slice(&head[MAGIC.len()..]);
    let mut text = body.to_vec();
    if !chacha::open(key, &nonce, &aad(what), &mut text, tag) {
        foddi_crypto::wipe(&mut text);
        return None;
    }
    String::from_utf8(text).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Numbers that differ at each call; the texts are made up on the spot.
    struct Count(u8);
    impl Rng for Count {
        fn fill(&mut self, out: &mut [u8]) {
            for b in out {
                self.0 = self.0.wrapping_add(1);
                *b = self.0;
            }
        }
    }

    #[test]
    fn sealed_files() {
        let mut rng = Count(7);
        let (mut key, mut other) = ([0u8; 32], [0u8; 32]);
        rng.fill(&mut key);
        rng.fill(&mut other);
        let text = "1 a made-up word\n2 another one\n";
        let file = seal(&key, "secrets", text, &mut rng);
        assert!(is_sealed(&file) && !is_sealed(text.as_bytes()));
        assert!(!file.windows(7).any(|w| w == b"made-up"));
        assert_eq!(open(&key, "secrets", &file).as_deref(), Some(text));
        assert_ne!(seal(&key, "secrets", text, &mut rng), file, "a new nonce each time");
        assert_eq!(open(&other, "secrets", &file), None);
        assert_eq!(open(&key, "passphrase", &file), None);
        for i in 0..file.len() {
            let mut bad = file.clone();
            bad[i] ^= 1;
            assert_eq!(open(&key, "secrets", &bad), None);
            assert_eq!(open(&key, "secrets", &file[..i]), None);
        }
        assert_eq!(open(&key, "x", &seal(&key, "x", "", &mut rng)).as_deref(), Some(""));
    }
}
