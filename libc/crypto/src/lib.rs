//! foddi-crypto: the cryptography FoddiOS needs for TLS 1.3, written from
//! the published standards and checked against their test vectors.
//!
//! - hashes: SHA-256, SHA-384, SHA-512 (FIPS 180-4), HMAC (RFC 2104) and
//!   HKDF (RFC 5869);
//! - passwords: Argon2id (RFC 9106) on BLAKE2b (RFC 7693), and PBKDF2;
//! - authenticated encryption: ChaCha20-Poly1305 (RFC 8439) and AES-GCM
//!   (FIPS 197, NIST SP 800-38D);
//! - key agreement: X25519 (RFC 7748) and ECDH over P-256;
//! - Ed25519 signature verification (RFC 8032), for update packages;
//! - signatures (verification only): ECDSA over P-256 and P-384
//!   (FIPS 186-5) and RSA PKCS#1 v1.5 and PSS (RFC 8017).
//!
//! Code that handles secrets (keys, plaintext) avoids branches and table
//! lookups that depend on them. Signature verification only handles public
//! data and is written for clarity instead.
//!
//! No heap: every function works on caller-provided buffers.

#![no_std]

pub mod aes;
pub mod argon2;
pub mod bignum;
pub mod blake2b;
pub mod chacha;
pub mod ed25519;
pub mod hash;
pub mod legacy;
pub mod p256;
pub mod password;
pub mod sig;
pub mod x25519;
pub mod xts;

/// Compares two byte strings in time that depends only on their lengths.
pub fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b) {
        diff |= x ^ y;
    }
    // Read through a volatile load so the compiler cannot turn the loop
    // into an early exit.
    // SAFETY: `diff` is a valid, initialized local.
    unsafe { core::ptr::read_volatile(&diff) == 0 }
}

/// Overwrites a buffer that held secrets with zeroes.
pub fn wipe(buf: &mut [u8]) {
    for b in buf.iter_mut() {
        // SAFETY: `b` is a valid, exclusive reference into the buffer.
        unsafe { core::ptr::write_volatile(b, 0) };
    }
}

#[cfg(test)]
pub(crate) mod testutil {
    extern crate std;
    use std::vec::Vec;

    pub fn hex(s: &str) -> Vec<u8> {
        let s: Vec<u8> = s.bytes().filter(|c| !c.is_ascii_whitespace()).collect();
        s.chunks(2)
            .map(|p| u8::from_str_radix(core::str::from_utf8(p).unwrap(), 16).unwrap())
            .collect()
    }
}
