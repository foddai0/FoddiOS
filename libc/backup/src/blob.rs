//! Sealed blobs. Every chunk, tree, pack header, index and snapshot is
//! stored as
//!
//! ```text
//! salt[32] ciphertext tag[16]
//! ```
//!
//! sealed with ChaCha20-Poly1305 under `HKDF-Expand(enc, "blob" || salt)`,
//! so each blob has a key of its own and the nonce (zero) is never reused
//! with a key. The additional data is the blob's kind and, for chunks and
//! trees, its id, so a blob cannot be passed off as another.

use crate::keys::Keys;
use crate::{Error, Rng};
use alloc::vec::Vec;
use foddi_crypto::chacha;
use foddi_crypto::hash::{Sha256, hkdf_expand};

/// Bytes a sealed blob adds to its plain bytes.
pub const OVERHEAD: usize = 32 + 16;

/// What a blob holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Kind {
    Data = 1,
    Tree = 2,
    PackHeader = 3,
    Index = 4,
    Snapshot = 5,
}

impl Kind {
    pub fn from_u8(v: u8) -> Option<Kind> {
        Some(match v {
            1 => Kind::Data,
            2 => Kind::Tree,
            3 => Kind::PackHeader,
            4 => Kind::Index,
            5 => Kind::Snapshot,
            _ => return None,
        })
    }
}

fn subkey(keys: &Keys, salt: &[u8]) -> [u8; 32] {
    let mut k = [0u8; 32];
    hkdf_expand::<Sha256>(&keys.enc, &[b"blob", salt], &mut k);
    k
}

fn aad(kind: Kind, id: &[u8]) -> Vec<u8> {
    let mut a = Vec::with_capacity(1 + id.len());
    a.push(kind as u8);
    a.extend_from_slice(id);
    a
}

/// Seals `plain`. `id` is the blob's id for chunks and trees, empty for the
/// others.
pub fn seal(keys: &Keys, kind: Kind, id: &[u8], plain: &[u8], rng: &mut dyn Rng) -> Vec<u8> {
    let mut out = Vec::with_capacity(plain.len() + OVERHEAD);
    let mut salt = [0u8; 32];
    rng.fill(&mut salt);
    out.extend_from_slice(&salt);
    out.extend_from_slice(plain);
    let mut k = subkey(keys, &salt);
    let tag = chacha::seal(&k, &[0u8; 12], &aad(kind, id), &mut out[32..]);
    foddi_crypto::wipe(&mut k);
    out.extend_from_slice(&tag);
    out
}

/// Opens a sealed blob; `Corrupt` if it was changed or is not this kind
/// and id. Chunks and trees are also checked against their id.
pub fn open(keys: &Keys, kind: Kind, id: &[u8], sealed: &[u8]) -> Result<Vec<u8>, Error> {
    if sealed.len() < OVERHEAD {
        return Err(Error::Corrupt("blob too short"));
    }
    let (salt, rest) = sealed.split_at(32);
    let (body, tag) = rest.split_at(rest.len() - 16);
    let mut plain = Vec::from(body);
    let mut k = subkey(keys, salt);
    let ok = chacha::open(&k, &[0u8; 12], &aad(kind, id), &mut plain, tag);
    foddi_crypto::wipe(&mut k);
    if !ok {
        return Err(Error::Corrupt("blob does not authenticate"));
    }
    if matches!(kind, Kind::Data | Kind::Tree) && keys.blob_id(&plain)[..] != *id {
        return Err(Error::Corrupt("blob id does not match its contents"));
    }
    Ok(plain)
}
