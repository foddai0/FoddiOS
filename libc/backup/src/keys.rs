//! The repository's master secret and the key files that wrap it.
//!
//! A key file (`keys/<sha256>`) is not encrypted as a whole: it names the
//! method and its parameters, then holds the 32-byte master secret sealed
//! with ChaCha20-Poly1305 under a key derived from a passphrase or a
//! recovery code (PBKDF2-HMAC-SHA256). Every key file has its own random
//! salt, so its wrapping key is used once and the nonce can be zero.
//!
//! ```text
//! "FDBK" version=1 kind method iterations:u32 salt[32] sealed[32] tag[16]
//! ```

use crate::codec::{Reader, Writer};
use crate::{Error, Rng};
use alloc::string::String;
use alloc::vec::Vec;
use foddi_crypto::chacha;
use foddi_crypto::hash::{Sha256, hkdf_expand, hkdf_extract, pbkdf2};

const MAGIC: &[u8; 4] = b"FDBK";
const VERSION: u8 = 1;
const METHOD_PBKDF2_SHA256: u8 = 1;

/// PBKDF2 iterations for new key files (OWASP's 2023 figure for
/// PBKDF2-HMAC-SHA256). The count is stored in the file, so it can grow.
pub const DEFAULT_ITERATIONS: u32 = 600_000;

/// What unlocks a key file.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyKind {
    Passphrase = 1,
    RecoveryCode = 2,
}

/// The keys derived from the master secret. Wiped when dropped.
#[derive(Clone)]
pub struct Keys {
    /// Seals blobs (each under a subkey of its own, see [`crate::blob`]).
    pub enc: [u8; 32],
    /// Names chunks and trees: HMAC-SHA256 of their plain bytes.
    pub id: [u8; 32],
    /// Draws the chunker's gear table.
    pub chunker: [u8; 32],
}

impl Keys {
    /// Derives the keys with HKDF-SHA256.
    pub fn derive(secret: &[u8; 32]) -> Self {
        let mut prk = [0u8; 32];
        hkdf_extract::<Sha256>(b"foddi-backup 1", secret, &mut prk);
        let mut k = Keys { enc: [0; 32], id: [0; 32], chunker: [0; 32] };
        hkdf_expand::<Sha256>(&prk, &[b"encryption"], &mut k.enc);
        hkdf_expand::<Sha256>(&prk, &[b"identity"], &mut k.id);
        hkdf_expand::<Sha256>(&prk, &[b"chunker"], &mut k.chunker);
        foddi_crypto::wipe(&mut prk);
        k
    }

    /// The id of a blob: HMAC-SHA256 with the id key over its plain bytes.
    pub fn blob_id(&self, plain: &[u8]) -> crate::Id {
        let mut out = [0u8; 32];
        foddi_crypto::hash::Hmac::<Sha256>::mac(&self.id, plain, &mut out);
        out
    }
}

impl Drop for Keys {
    fn drop(&mut self) {
        foddi_crypto::wipe(&mut self.enc);
        foddi_crypto::wipe(&mut self.id);
        foddi_crypto::wipe(&mut self.chunker);
    }
}

fn header(kind: KeyKind, iterations: u32, salt: &[u8; 32]) -> Writer {
    let mut w = Writer::new();
    w.raw(MAGIC).u8(VERSION).u8(kind as u8).u8(METHOD_PBKDF2_SHA256).u32(iterations).raw(salt);
    w
}

/// Makes a key file for `secret`, unlocked by `password`.
pub fn wrap(
    secret: &[u8; 32],
    password: &[u8],
    kind: KeyKind,
    iterations: u32,
    rng: &mut dyn Rng,
) -> Vec<u8> {
    let mut salt = [0u8; 32];
    rng.fill(&mut salt);
    let mut wk = [0u8; 32];
    pbkdf2::<Sha256>(password, &salt, iterations, &mut wk);
    let mut w = header(kind, iterations, &salt);
    let aad = w.buf.clone();
    let mut sealed = *secret;
    let tag = chacha::seal(&wk, &[0u8; 12], &aad, &mut sealed);
    foddi_crypto::wipe(&mut wk);
    w.raw(&sealed).raw(&tag);
    w.buf
}

/// What a key file says about itself, read without the password.
pub fn kind_of(file: &[u8]) -> Result<KeyKind, Error> {
    let mut r = Reader::new(file);
    if r.raw(4)? != MAGIC {
        return Err(Error::Corrupt("not a key file"));
    }
    if r.u8()? != VERSION {
        return Err(Error::Unsupported("key file version"));
    }
    match r.u8()? {
        1 => Ok(KeyKind::Passphrase),
        2 => Ok(KeyKind::RecoveryCode),
        _ => Err(Error::Unsupported("key kind")),
    }
}

/// Opens a key file with `password`: `Error::WrongKey` if it does not fit.
pub fn unwrap(file: &[u8], password: &[u8]) -> Result<[u8; 32], Error> {
    let kind = kind_of(file)?;
    let mut r = Reader::new(file);
    r.raw(6)?;
    if r.u8()? != METHOD_PBKDF2_SHA256 {
        return Err(Error::Unsupported("key derivation method"));
    }
    let iterations = r.u32()?;
    if iterations == 0 || iterations > 100_000_000 {
        return Err(Error::Corrupt("key file iterations"));
    }
    let salt = r.id()?;
    let mut sealed = [0u8; 32];
    sealed.copy_from_slice(r.raw(32)?);
    let tag = r.raw(16)?;
    r.end()?;
    let aad = header(kind, iterations, &salt).buf;
    let mut wk = [0u8; 32];
    pbkdf2::<Sha256>(password, &salt, iterations, &mut wk);
    let ok = chacha::open(&wk, &[0u8; 12], &aad, &mut sealed, tag);
    foddi_crypto::wipe(&mut wk);
    if ok { Ok(sealed) } else { Err(Error::WrongKey) }
}

const BASE32: &[u8; 32] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ234567";

/// A new recovery code: 128 random bits as 26 Base32 characters (RFC 4648
/// alphabet) in groups of five or six, such as `KQ3ZA-...`.
pub fn new_recovery_code(rng: &mut dyn Rng) -> String {
    let mut raw = [0u8; 16];
    rng.fill(&mut raw);
    let mut out = String::new();
    let mut acc: u32 = 0;
    let mut bits = 0;
    let mut n = 0;
    for b in raw.iter().copied() {
        acc = (acc << 8) | b as u32;
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            if n > 0 && n % 5 == 0 && n < 25 {
                out.push('-');
            }
            out.push(BASE32[((acc >> bits) & 31) as usize] as char);
            n += 1;
        }
    }
    // 128 bits leave 3 over: the last character carries them.
    out.push(BASE32[((acc << (5 - bits)) & 31) as usize] as char);
    foddi_crypto::wipe(&mut raw);
    out
}

/// A recovery code as typed: case, spaces and dashes do not matter, and
/// the digits 0, 1 and 8 read as the letters O, I and B they look like.
pub fn normalize_recovery_code(typed: &str) -> String {
    typed
        .chars()
        .filter(|c| !c.is_whitespace() && *c != '-')
        .map(|c| match c.to_ascii_uppercase() {
            '0' => 'O',
            '1' => 'I',
            '8' => 'B',
            c => c,
        })
        .collect()
}
