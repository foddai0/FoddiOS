//! Reads NTFS volumes, the filesystem of Windows disks (ADR-0108).
//!
//! Written from published descriptions of the on-disk format (listed in the
//! ADR), never from the code of other drivers. Nothing here writes: the
//! [`Device`] a volume is read from has no write call.
//!
//! What is on the disk is not trusted: every offset, length and cluster
//! number is checked, and damaged structures give [`Error::Corrupt`]
//! instead of wrong bytes. The same goes for files whose bytes are not
//! where NTFS alone finds them (encrypted, deduplicated, in the cloud):
//! opening them is an error.
//!
//! - [`Boot`]: the boot sector, enough to recognize a volume;
//! - [`Volume`]: a mounted volume: look up a path, list, read;
//! - `record`: file records and their attributes;
//! - `runs`: where an attribute's clusters are;
//! - `index`: directories;
//! - `lznt1`: compressed files.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod boot;
mod cache;
mod index;
mod lznt1;
mod record;
mod runs;
#[cfg(test)]
mod tests;
mod volume;

pub use boot::Boot;
pub use index::{Cursor, Entry};
pub use volume::{File, LABEL_RECORD, Volume, label_of};

/// Where a volume is read from.
pub trait Device {
    /// Fills `out` from byte `offset` of the volume. Both are multiples of
    /// 512, and the range is inside the volume.
    fn read(&mut self, offset: u64, out: &mut [u8]) -> Result<(), Error>;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The disk could not be read.
    Io,
    /// A structure on the disk does not make sense.
    Corrupt,
    /// Not an NTFS volume, or a version this library does not know.
    NotNtfs,
    NotFound,
    NotDirectory,
    IsDirectory,
    /// The file is encrypted (EFS): only its owner's Windows has the key.
    Encrypted,
    /// The file is stored in a way this library does not read: a link, or
    /// data kept by another Windows component.
    Unsupported,
}

/// Little-endian numbers at a checked place.
pub(crate) fn le16(b: &[u8], at: usize) -> Result<u16, Error> {
    Ok(u16::from_le_bytes(bytes(b, at)?))
}

pub(crate) fn le32(b: &[u8], at: usize) -> Result<u32, Error> {
    Ok(u32::from_le_bytes(bytes(b, at)?))
}

pub(crate) fn le64(b: &[u8], at: usize) -> Result<u64, Error> {
    Ok(u64::from_le_bytes(bytes(b, at)?))
}

fn bytes<const N: usize>(b: &[u8], at: usize) -> Result<[u8; N], Error> {
    let part = b.get(at..).and_then(|b| b.get(..N)).ok_or(Error::Corrupt)?;
    part.try_into().map_err(|_| Error::Corrupt)
}

/// `len` bytes from `at`, if they are all there.
pub(crate) fn slice(b: &[u8], at: usize, len: usize) -> Result<&[u8], Error> {
    b.get(at..).and_then(|b| b.get(..len)).ok_or(Error::Corrupt)
}

/// Milliseconds since 1970 of an NTFS time (100 ns units since 1601).
pub(crate) fn unix_ms(time: u64) -> i64 {
    (time / 10_000) as i64 - 11_644_473_600_000
}
