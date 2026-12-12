//! Mirror member headers (RAID1, ADR-0024).
//!
//! Each member of a mirror is a GPT partition of type [`MEMBER`]. Its first
//! sector holds a [`Header`]; the mirrored data starts at [`DATA_OFFSET`]
//! sectors into the partition. Layout (little-endian):
//!
//! | Offset | Size | Field |
//! |---|---|---|
//! | 0 | 8 | magic `FODDIMIR` |
//! | 8 | 4 | version (1) |
//! | 12 | 4 | this member's index (0 or 1) |
//! | 16 | 16 | the mirror's GUID |
//! | 32 | 8 | data size in sectors |
//! | 40 | 8 | generation (higher wins when members disagree) |
//! | 48 | 4 | state: 0 clean, 1 dirty, 2 degraded, 3 resyncing |
//! | 52 | 4 | degraded: the missing member's index |
//! | 56 | 8 | resyncing: the next sector to copy |
//! | 508 | 4 | CRC32 of bytes 0..508 |

use crate::{Guid, SECTOR, crc32};

/// GPT partition type of a mirror member:
/// `f0dd1a05-6d69-7272-6f72-6d656d626572`.
pub const MEMBER: Guid = Guid::from_fields(
    0xf0dd_1a05,
    0x6d69,
    0x7272,
    [0x6f, 0x72, 0x6d, 0x65, 0x6d, 0x62, 0x65, 0x72],
);

/// Sectors before the data: the header and room for later use (4 KiB).
pub const DATA_OFFSET: u64 = 8;

const MAGIC: &[u8; 8] = b"FODDIMIR";
const VERSION: u32 = 1;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum State {
    Clean,
    /// Writes may have been in flight when the system stopped.
    Dirty,
    /// The other member (by index) failed or is missing.
    Degraded {
        missing: u32,
    },
    /// This member is being filled from the other; sectors from `next` on
    /// are not copied yet.
    Resyncing {
        next: u64,
    },
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Header {
    pub member: u32,
    pub mirror: Guid,
    pub sectors: u64,
    pub generation: u64,
    pub state: State,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Error {
    NotAMember,
    BadChecksum,
    Unsupported,
}

fn u32_at(b: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]))
}

fn u64_at(b: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(b[at..at + 8].try_into().unwrap_or([0; 8]))
}

impl Header {
    /// The data size a member partition of `partition_sectors` holds.
    pub fn data_sectors(partition_sectors: u64) -> u64 {
        partition_sectors.saturating_sub(DATA_OFFSET)
    }

    pub fn encode(&self) -> [u8; SECTOR] {
        let mut b = [0u8; SECTOR];
        b[0..8].copy_from_slice(MAGIC);
        b[8..12].copy_from_slice(&VERSION.to_le_bytes());
        b[12..16].copy_from_slice(&self.member.to_le_bytes());
        b[16..32].copy_from_slice(&self.mirror.0);
        b[32..40].copy_from_slice(&self.sectors.to_le_bytes());
        b[40..48].copy_from_slice(&self.generation.to_le_bytes());
        let (state, missing, next) = match self.state {
            State::Clean => (0u32, 0u32, 0u64),
            State::Dirty => (1, 0, 0),
            State::Degraded { missing } => (2, missing, 0),
            State::Resyncing { next } => (3, 0, next),
        };
        b[48..52].copy_from_slice(&state.to_le_bytes());
        b[52..56].copy_from_slice(&missing.to_le_bytes());
        b[56..64].copy_from_slice(&next.to_le_bytes());
        let crc = crc32(&b[..508]);
        b[508..512].copy_from_slice(&crc.to_le_bytes());
        b
    }

    pub fn decode(b: &[u8]) -> Result<Header, Error> {
        if b.len() < SECTOR || &b[0..8] != MAGIC {
            return Err(Error::NotAMember);
        }
        if crc32(&b[..508]) != u32_at(b, 508) {
            return Err(Error::BadChecksum);
        }
        if u32_at(b, 8) != VERSION {
            return Err(Error::Unsupported);
        }
        let state = match u32_at(b, 48) {
            0 => State::Clean,
            1 => State::Dirty,
            2 => State::Degraded { missing: u32_at(b, 52) },
            3 => State::Resyncing { next: u64_at(b, 56) },
            _ => return Err(Error::Unsupported),
        };
        let mut mirror = [0u8; 16];
        mirror.copy_from_slice(&b[16..32]);
        Ok(Header {
            member: u32_at(b, 12),
            mirror: Guid(mirror),
            sectors: u64_at(b, 32),
            generation: u64_at(b, 40),
            state,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample(state: State) -> Header {
        Header { member: 1, mirror: Guid([7; 16]), sectors: 123_456, generation: 42, state }
    }

    #[test]
    fn round_trip() {
        for state in [
            State::Clean,
            State::Dirty,
            State::Degraded { missing: 0 },
            State::Resyncing { next: 99 },
        ] {
            let h = sample(state);
            assert_eq!(Header::decode(&h.encode()), Ok(h));
        }
    }

    #[test]
    fn rejects_damage() {
        let mut b = sample(State::Clean).encode();
        b[40] ^= 1;
        assert_eq!(Header::decode(&b), Err(Error::BadChecksum));
        assert_eq!(Header::decode(&[0u8; SECTOR]), Err(Error::NotAMember));
    }

    #[test]
    fn data_size() {
        assert_eq!(Header::data_sectors(2048), 2040);
        assert_eq!(Header::data_sectors(4), 0);
    }
}
