//! The boot sector: sizes, and where the file table (MFT) starts.

use crate::{Error, le16, le32, le64};

/// Largest cluster read. Windows 10 can make larger ones, but how the boot
/// sector says so is not in the published descriptions we use (ADR-0108).
const MAX_CLUSTER: u64 = 64 << 10;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Boot {
    /// Bytes per cluster.
    pub cluster: u64,
    /// Clusters of the volume.
    pub clusters: u64,
    /// Bytes per file record.
    pub record: usize,
    /// First cluster of the MFT, and of the copy of its first records.
    pub mft: u64,
    pub mirror: u64,
}

/// A record size: a number of clusters, or when negative the power of two
/// of its bytes.
fn record_size(raw: u8, cluster: u64) -> Option<usize> {
    let size = match raw as i8 {
        n @ 1.. => cluster * n as u64,
        n @ -16..=-9 => 1 << -n,
        _ => return None,
    };
    (size.is_power_of_two() && (512..=65536).contains(&size)).then_some(size as usize)
}

impl Boot {
    /// Reads the volume's first sector; `None` when it is not NTFS.
    pub fn parse(b: &[u8]) -> Option<Boot> {
        Boot::read(b).ok().flatten()
    }

    fn read(b: &[u8]) -> Result<Option<Boot>, Error> {
        if b.get(3..11) != Some(b"NTFS    ") || le16(b, 510)? != 0xaa55 {
            return Ok(None);
        }
        let sector = le16(b, 0x0b)? as u64;
        let per = match b[0x0d] {
            n @ 1..=128 if n.is_power_of_two() => n as u64,
            _ => return Ok(None),
        };
        // What FAT has here is always 0 on NTFS.
        if le16(b, 0x0e)? != 0 || b[0x10] != 0 || le16(b, 0x16)? != 0 || le32(b, 0x20)? != 0 {
            return Ok(None);
        }
        let cluster = sector * per;
        if !matches!(sector, 512 | 1024 | 2048 | 4096) || cluster > MAX_CLUSTER {
            return Ok(None);
        }
        let Some(record) = record_size(b[0x40], cluster) else { return Ok(None) };
        let clusters = le64(b, 0x28)? / per;
        let (mft, mirror) = (le64(b, 0x30)?, le64(b, 0x38)?);
        // The bound keeps every byte offset far from overflowing.
        if clusters == 0 || clusters > 1 << 40 || mft == 0 || mft >= clusters {
            return Ok(None);
        }
        Ok(Some(Boot { cluster, clusters, record, mft, mirror }))
    }

    /// Bytes of the volume.
    pub fn bytes(&self) -> u64 {
        self.clusters * self.cluster
    }

    /// Where file record `n` is, for the first 16 (they are never moved
    /// apart): enough to read the label without mounting.
    pub fn record_at(&self, n: u64) -> u64 {
        self.mft * self.cluster + n * self.record as u64
    }
}
