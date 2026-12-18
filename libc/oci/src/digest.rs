//! Content digests (OCI Image Format, "Digests"): `algorithm:encoded`,
//! where we accept `sha256` (64 lowercase hex digits) and `sha512` (128).

use alloc::string::String;
use core::fmt;

use foddi_crypto::hash::{Hash, Sha256, Sha512};

use crate::Error;

/// The digest algorithms registered by the specification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Algorithm {
    Sha256,
    Sha512,
}

impl Algorithm {
    pub fn name(self) -> &'static str {
        match self {
            Algorithm::Sha256 => "sha256",
            Algorithm::Sha512 => "sha512",
        }
    }

    /// Length of the digest in bytes.
    pub fn size(self) -> usize {
        match self {
            Algorithm::Sha256 => 32,
            Algorithm::Sha512 => 64,
        }
    }
}

/// A digest: an algorithm and the digest bytes.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Digest {
    algorithm: Algorithm,
    bytes: [u8; 64],
}

fn hex_value(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    }
}

impl Digest {
    /// Parses `sha256:<64 hex>` or `sha512:<128 hex>`. Other well-formed
    /// algorithms give `UnsupportedDigest`.
    pub fn parse(s: &str) -> Result<Digest, Error> {
        let (alg, enc) = s.split_once(':').ok_or(Error::BadDigest)?;
        // algorithm ::= component ([+._-] component)*, component ::= [a-z0-9]+
        let alg_ok = !alg.is_empty()
            && alg.split(['+', '.', '_', '-']).all(|c| {
                !c.is_empty() && c.bytes().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            });
        // encoded ::= [a-zA-Z0-9=_-]+
        let enc_ok = !enc.is_empty()
            && enc.bytes().all(|b| b.is_ascii_alphanumeric() || matches!(b, b'=' | b'_' | b'-'));
        if !alg_ok || !enc_ok {
            return Err(Error::BadDigest);
        }
        let algorithm = match alg {
            "sha256" => Algorithm::Sha256,
            "sha512" => Algorithm::Sha512,
            _ => return Err(Error::UnsupportedDigest),
        };
        let enc = enc.as_bytes();
        if enc.len() != algorithm.size() * 2 {
            return Err(Error::BadDigest);
        }
        let mut bytes = [0u8; 64];
        for (i, pair) in enc.chunks_exact(2).enumerate() {
            let hi = hex_value(pair[0]).ok_or(Error::BadDigest)?;
            let lo = hex_value(pair[1]).ok_or(Error::BadDigest)?;
            bytes[i] = hi << 4 | lo;
        }
        Ok(Digest { algorithm, bytes })
    }

    /// The digest of `data`.
    pub fn of(algorithm: Algorithm, data: &[u8]) -> Digest {
        let mut v = Verifier::new(algorithm);
        v.update(data);
        v.finish()
    }

    pub fn algorithm(&self) -> Algorithm {
        self.algorithm
    }

    pub fn bytes(&self) -> &[u8] {
        &self.bytes[..self.algorithm.size()]
    }

    /// The encoded part (lowercase hex), as used for file names in a
    /// content-addressed store.
    pub fn hex(&self) -> String {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut s = String::with_capacity(self.algorithm.size() * 2);
        for &b in self.bytes() {
            s.push(HEX[usize::from(b >> 4)] as char);
            s.push(HEX[usize::from(b & 15)] as char);
        }
        s
    }

    /// True if `data` has this digest.
    pub fn matches(&self, data: &[u8]) -> bool {
        Digest::of(self.algorithm, data) == *self
    }

    /// `Ok` if `data` has this digest, `DigestMismatch` otherwise.
    pub fn check(&self, data: &[u8]) -> Result<(), Error> {
        if self.matches(data) { Ok(()) } else { Err(Error::DigestMismatch) }
    }
}

impl fmt::Display for Digest {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.algorithm.name(), self.hex())
    }
}

enum State {
    Sha256(Sha256),
    Sha512(Sha512),
}

/// Computes a digest over data that arrives in pieces (a blob being
/// downloaded).
pub struct Verifier {
    state: State,
}

impl Verifier {
    pub fn new(algorithm: Algorithm) -> Verifier {
        let state = match algorithm {
            Algorithm::Sha256 => State::Sha256(Sha256::new()),
            Algorithm::Sha512 => State::Sha512(Sha512::new()),
        };
        Verifier { state }
    }

    pub fn update(&mut self, data: &[u8]) {
        match &mut self.state {
            State::Sha256(h) => h.update(data),
            State::Sha512(h) => h.update(data),
        }
    }

    pub fn finish(self) -> Digest {
        let mut bytes = [0u8; 64];
        let algorithm = match self.state {
            State::Sha256(h) => {
                h.finish(&mut bytes);
                Algorithm::Sha256
            }
            State::Sha512(h) => {
                h.finish(&mut bytes);
                Algorithm::Sha512
            }
        };
        Digest { algorithm, bytes }
    }
}
