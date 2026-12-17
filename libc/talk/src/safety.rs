//! The safety code: 20 digits that two people compare, in person or on a
//! call they trust, to be sure their devices hold each other's real keys
//! and nobody sits in the middle.
//!
//! The code depends only on the two long-term public keys, sorted so both
//! sides compute the same one, and stays the same for as long as neither
//! device changes its key. The keys are hashed many times over so that
//! searching for a key whose code matches someone else's is slow; 20
//! decimal digits carry about 66 bits.

use foddi_crypto::hash::{Hash, Sha512};

/// How many times the keys are hashed.
const ROUNDS: u32 = 4096;
const LABEL: &[u8] = b"FoddiOS safety code 1";

/// Length of the formatted code: five groups of four digits.
pub const LEN: usize = 24;

/// The safety code of two public keys, as `"1234 5678 9012 3456 7890"`.
pub fn code(a: &[u8; 32], b: &[u8; 32]) -> [u8; LEN] {
    let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
    let mut d = [0u8; 64];
    let mut sha = Sha512::new();
    sha.update(LABEL);
    sha.update(lo);
    sha.update(hi);
    sha.finish(&mut d);
    for _ in 1..ROUNDS {
        let mut sha = Sha512::new();
        sha.update(&d);
        sha.update(lo);
        sha.update(hi);
        sha.finish(&mut d);
    }
    let mut out = [b' '; LEN];
    for g in 0..5 {
        // Five bytes (40 bits) per group: the bias of reducing them modulo
        // 10 000 is below 2^-26.
        let mut v = 0u64;
        for &byte in &d[g * 5..g * 5 + 5] {
            v = (v << 8) | byte as u64;
        }
        let mut n = v % 10_000;
        for i in (0..4).rev() {
            out[g * 5 + i] = b'0' + (n % 10) as u8;
            n /= 10;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    #[test]
    fn symmetric_and_stable() {
        let a = [1u8; 32];
        let b = [2u8; 32];
        let c = code(&a, &b);
        assert_eq!(c, code(&b, &a));
        assert_ne!(c, code(&a, &[3u8; 32]));
        let s = core::str::from_utf8(&c).unwrap();
        let groups: Vec<&str> = s.split(' ').collect();
        assert_eq!(groups.len(), 5);
        for g in groups {
            assert_eq!(g.len(), 4);
            assert!(g.bytes().all(|b| b.is_ascii_digit()));
        }
    }
}
