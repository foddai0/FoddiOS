//! FoddiFS: the filesystem of FoddiOS (S5, ADR-0091).
//!
//! - **Journaled**: every change is part of a transaction that happens as
//!   a whole or not at all, whatever moment the power goes away
//!   ([`store`]).
//! - **Copy-on-write**: neither data nor structures are changed in place,
//!   so a transaction never damages what the last one left, and a
//!   **snapshot** is just an old root that is kept.
//! - **Checksums** on every block, data included: damage is reported, not
//!   handed out as good data.
//! - **Large files**: 64-bit sizes; files are kept as runs of blocks.
//! - **Permissions**: owner, group, mode and an access list per file.
//!
//! The whole volume is one tree of small items ordered by (inode, kind,
//! offset): inodes, directory entries, runs of file data, snapshots.
//!
//! No I/O of its own: a [`Device`] reads and writes blocks. The `foddifs`
//! server runs it over a block driver, the tests over memory with power
//! cuts at every write.

#![cfg_attr(not(test), no_std)]

extern crate alloc;

mod check;
mod node;
mod space;
mod store;
mod sum;
#[cfg(test)]
mod tests;
mod volume;

pub use check::Report;
pub use store::{LABEL_MAX, MIN_BLOCKS, Super};
pub use volume::{
    Access, Attributes, Cursor, ENTER, Entry, Handle, Inode, MAX_ACCESS, MAX_SNAPSHOTS, OWN, READ,
    SNAPSHOT_DIR, Snapshot, User, Volume, WRITE, valid_name,
};

/// Bytes in a block, the unit of everything on the disk.
pub const BLOCK: usize = 4096;
/// Largest volume (16 TiB): its bitmap is kept in memory (32 MiB per TiB).
pub const MAX_BLOCKS: u64 = 1 << 32;
/// Largest file.
pub const MAX_FILE: u64 = 1 << 60;
/// The root directory's inode; numbers below [`FIRST_INO`] are the
/// filesystem's own.
pub const ROOT_INO: u64 = 1;
const FIRST_INO: u64 = 16;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    /// The device failed.
    Io,
    /// A block is not what was written: it is not used.
    Corrupt,
    /// The device holds no FoddiFS volume (of a version we know).
    NotFoddiFs,
    NoSpace,
    NotFound,
    Exists,
    NotDirectory,
    IsDirectory,
    NotEmpty,
    Invalid,
    NameTooLong,
    TooBig,
    /// A snapshot, or a volume that stopped after a write error.
    ReadOnly,
    /// The permissions do not let this user do it.
    Denied,
}

/// A disk (or a part of one) in blocks of [`BLOCK`] bytes. Requests are
/// whole blocks, never past the end.
pub trait Device {
    fn blocks(&self) -> u64;
    fn read(&mut self, block: u64, out: &mut [u8]) -> Result<(), Error>;
    fn write(&mut self, block: u64, data: &[u8]) -> Result<(), Error>;
    /// Returns once everything written before is on the medium and
    /// survives a power cut.
    fn flush(&mut self) -> Result<(), Error>;
    /// The blocks hold nothing any more.
    fn trim(&mut self, _block: u64, _count: u64) -> Result<(), Error> {
        Err(Error::Invalid)
    }
}

/// Sectors at the start of a volume that [`find`] looks at.
pub const PROBE_SECTORS: usize = BLOCK / 512 + 1;

/// The volume that begins with the [`PROBE_SECTORS`] sectors `start`, if it
/// is a FoddiFS one: from its first superblock, or from the second when the
/// first was lost and nothing else (a boot sector) took its place.
pub fn find(start: &[u8]) -> Option<Super> {
    Super::decode(start.get(..512)?).or_else(|| {
        let taken = start[510..512] == [0x55, 0xaa];
        if taken { None } else { Super::decode(start.get(BLOCK..BLOCK + 512)?) }
    })
}
