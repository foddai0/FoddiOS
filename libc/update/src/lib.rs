//! Update packages (ADR-0018).
//!
//! A release is a package file (the new `initrd.tar`, which carries the
//! kernel and the version) and a manifest describing it, signed with
//! Ed25519:
//!
//! ```text
//! foddios-update 1
//! version 0.19.1 1797100000 0123456789ab
//! file initrd-1797100000.tar
//! size 9154560
//! sha256 <64 hex digits>
//! signature <128 hex digits>
//! ```
//!
//! The signature covers every byte before the `signature` line. The
//! updater trusts the public keys built into it; [`Manifest::parse`]
//! checks the signature against them before it reads any field.

#![no_std]

use foddi_crypto::ed25519;
use foddi_slots::Version;

/// The key releases are signed with (its private half is kept off the
/// repository; see `tools/release.py`).
pub const RELEASE_KEY: [u8; 32] =
    hex32("dea05de30056052cafad5a990d75acc6122784961c2337736e2478bc1a1ad36a");

/// The test update key, made on each build machine by
/// `tools/mktestkeys.sh` (never committed), trusted only by systems booted
/// with `updatetest` on the kernel command line (the boot tests).
pub const TEST_KEY: [u8; 32] = hex32(include_str!("../../../build/test-keys/test-update.pub"));

const fn hex_digit(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        b'A'..=b'F' => c - b'A' + 10,
        _ => panic!("not a hex digit"),
    }
}

/// 64 hex digits to 32 bytes, at compile time.
pub const fn hex32(s: &str) -> [u8; 32] {
    let b = s.as_bytes();
    assert!(b.len() == 64);
    let mut out = [0u8; 32];
    let mut i = 0;
    while i < 32 {
        out[i] = hex_digit(b[2 * i]) << 4 | hex_digit(b[2 * i + 1]);
        i += 1;
    }
    out
}

fn parse_hex(s: &str, out: &mut [u8]) -> Option<()> {
    let b = s.as_bytes();
    if b.len() != out.len() * 2 {
        return None;
    }
    for (i, o) in out.iter_mut().enumerate() {
        let d = |c: u8| match c {
            b'0'..=b'9' => Some(c - b'0'),
            b'a'..=b'f' => Some(c - b'a' + 10),
            _ => None,
        };
        *o = d(b[2 * i])? << 4 | d(b[2 * i + 1])?;
    }
    Some(())
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// Not a manifest, or a field is missing or malformed.
    Format,
    /// The signature does not match any trusted key.
    Signature,
}

/// A verified manifest.
#[derive(Clone, Copy, Debug)]
pub struct Manifest {
    pub version: Version,
    file: [u8; 64],
    file_len: usize,
    pub size: u64,
    pub sha256: [u8; 32],
}

impl Manifest {
    /// Checks the signature with `keys`, then reads the fields.
    pub fn parse(text: &[u8], keys: &[[u8; 32]]) -> Result<Manifest, Error> {
        let text = core::str::from_utf8(text).map_err(|_| Error::Format)?;
        let at = text.find("\nsignature ").ok_or(Error::Format)? + 1;
        let (signed, sig_line) = text.split_at(at);
        let mut sig = [0u8; 64];
        parse_hex(sig_line["signature ".len()..].trim(), &mut sig).ok_or(Error::Format)?;
        if !keys.iter().any(|k| ed25519::verify(k, signed.as_bytes(), &sig)) {
            return Err(Error::Signature);
        }
        let mut lines = signed.lines();
        if lines.next() != Some("foddios-update 1") {
            return Err(Error::Format);
        }
        let (mut version, mut file, mut size, mut sha) = (None, None, None, None);
        for line in lines {
            let (key, value) = line.split_once(' ').ok_or(Error::Format)?;
            match key {
                "version" => version = Version::parse(value),
                "file" => file = Some(value),
                "size" => size = value.parse().ok(),
                "sha256" => {
                    let mut h = [0u8; 32];
                    sha = parse_hex(value, &mut h).map(|_| h);
                }
                _ => {} // later fields are ignored by older systems
            }
        }
        let file = file.ok_or(Error::Format)?;
        // A plain file name: no paths, no spaces.
        if file.is_empty()
            || file.len() > 64
            || !file.bytes().all(|c| c.is_ascii_alphanumeric() || b"-_.".contains(&c))
            || file.starts_with('.')
        {
            return Err(Error::Format);
        }
        let mut m = Manifest {
            version: version.ok_or(Error::Format)?,
            file: [0; 64],
            file_len: file.len(),
            size: size.ok_or(Error::Format)?,
            sha256: sha.ok_or(Error::Format)?,
        };
        m.file[..file.len()].copy_from_slice(file.as_bytes());
        Ok(m)
    }

    /// The package's file name, next to the manifest.
    pub fn file(&self) -> &str {
        core::str::from_utf8(&self.file[..self.file_len]).unwrap_or("")
    }
}

fn octal(field: &[u8]) -> Option<u64> {
    let mut v = 0u64;
    for &c in field {
        match c {
            b'0'..=b'7' => v = v.checked_mul(8)?.checked_add((c - b'0') as u64)?,
            b' ' | 0 => {}
            _ => return None,
        }
    }
    Some(v)
}

/// Walks the headers of a ustar archive: give it each 512-byte header in
/// turn; it says where the member's data is and where the next header is.
pub struct TarMember {
    /// Name of the member (without a leading "./").
    pub name: [u8; 100],
    pub name_len: usize,
    pub size: u64,
    /// Offset of the next header from this header's offset.
    pub next: u64,
}

impl TarMember {
    /// Reads one header; `None` at the end of the archive (a zero block)
    /// or for a damaged header.
    pub fn parse(header: &[u8; 512]) -> Option<TarMember> {
        if header.iter().all(|&b| b == 0) {
            return None;
        }
        let size = octal(&header[124..136])?;
        let len = header[..100].iter().position(|&c| c == 0).unwrap_or(100);
        let start = if header[..len].starts_with(b"./") { 2 } else { 0 };
        let mut name = [0u8; 100];
        name[..len - start].copy_from_slice(&header[start..len]);
        Some(TarMember { name, name_len: len - start, size, next: 512 + size.div_ceil(512) * 512 })
    }

    pub fn name(&self) -> &[u8] {
        &self.name[..self.name_len]
    }
}

#[cfg(test)]
mod tests;
