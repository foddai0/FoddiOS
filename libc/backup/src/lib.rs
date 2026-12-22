//! foddi-backup: system backups to any storage (ADR-0058).
//!
//! A backup repository is a flat set of immutable, named objects, so the
//! same code works on a folder, WebDAV, S3 or a cloud drive: a destination
//! only implements [`store::Store`] (put, get, list, delete).
//!
//! ```text
//! config               repository id, format version, chunker parameters
//! keys/<id>            the master secret, wrapped with a passphrase or a
//!                      recovery code
//! data/<xx>/<id>       packs of encrypted chunks and trees
//! index/<id>           which pack holds which blob
//! snapshots/<id>       one per backup run
//! ```
//!
//! Every id is the SHA-256 of the stored object. Files are cut into
//! content-defined chunks ([`chunker`]); each chunk is named by a keyed
//! hash of its plain bytes and stored once ([`repo`]); every blob is
//! sealed with ChaCha20-Poly1305 under a key of its own ([`blob`]).
//! Several destinations of one plan hold the same repository and are kept
//! in line by [`replicate`].
//!
//! No standard library: the caller provides the store, the files to read
//! ([`tree::Source`]), where to restore ([`tree::Sink`]) and random bytes
//! ([`Rng`]).

#![no_std]

extern crate alloc;

use alloc::string::String;

pub mod blob;
pub mod check;
pub mod chunker;
pub mod cloud;
pub mod codec;
pub mod http;
pub mod keys;
pub mod plan;
pub mod prune;
pub mod replicate;
pub mod repo;
pub mod retention;
pub mod s3;
pub mod sealed;
pub mod smb;
pub mod store;
pub mod tree;
pub mod webdav;

#[cfg(test)]
mod cloud_tests;
#[cfg(test)]
mod smb_tests;
#[cfg(test)]
mod tests;

/// A 32-byte identifier: the SHA-256 of a stored object, or the keyed hash
/// of a blob's plain bytes.
pub type Id = [u8; 32];

/// Errors of every repository operation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Error {
    /// The store has no object with this name.
    NotFound(String),
    /// The store, the source or the sink failed; the text says why.
    Io(String),
    /// The passphrase or recovery code does not unlock any key file.
    WrongKey,
    /// An object is damaged, has been changed or is not in our format.
    Corrupt(&'static str),
    /// The cloud account has to be signed in to again.
    SignIn,
    /// `init` found a repository already there.
    Exists,
    /// The repository needs a newer FoddiOS, or a request is not possible.
    Unsupported(&'static str),
}

/// A source of random bytes (the kernel's `random` system call in FoddiOS).
pub trait Rng {
    fn fill(&mut self, out: &mut [u8]);
}

const HEX: &[u8; 16] = b"0123456789abcdef";

/// Lower-case hex of an id.
pub fn hex(id: &Id) -> String {
    let mut s = String::with_capacity(64);
    for b in id {
        s.push(HEX[(b >> 4) as usize] as char);
        s.push(HEX[(b & 15) as usize] as char);
    }
    s
}

/// Parses 64 hex digits.
pub fn parse_hex(s: &str) -> Option<Id> {
    let b = s.as_bytes();
    if b.len() != 64 {
        return None;
    }
    let digit = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    };
    let mut id = [0u8; 32];
    for (i, out) in id.iter_mut().enumerate() {
        *out = (digit(b[2 * i])? << 4) | digit(b[2 * i + 1])?;
    }
    Some(id)
}

/// SHA-256 of `data`.
pub fn sha256(data: &[u8]) -> Id {
    use foddi_crypto::hash::{Hash, Sha256};
    let mut out = [0u8; 32];
    Sha256::digest(data, &mut out);
    out
}
