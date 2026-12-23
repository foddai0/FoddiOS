//! Mapping pairs: which clusters of the disk hold an attribute's clusters.

use crate::Error;
use alloc::vec::Vec;

/// Pieces a file may be in (24 MiB of memory): more is refused.
const MAX_RUNS: usize = 1 << 20;

/// `len` clusters of an attribute from its cluster `vcn`: at `lcn` on the
/// disk, or nowhere (they read as zeros).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Run {
    pub vcn: u64,
    pub len: u64,
    pub lcn: Option<u64>,
}

/// A little-endian signed number of up to 8 bytes.
fn signed(b: &[u8]) -> i64 {
    let mut raw = [if b.last().is_some_and(|b| b & 0x80 != 0) { 0xff } else { 0 }; 8];
    raw[..b.len()].copy_from_slice(b);
    i64::from_le_bytes(raw)
}

/// Decodes the mapping pairs in `b` for clusters `vcn` to `end` (not
/// included) and adds them to `runs`. `clusters`: the volume's size.
pub fn decode(
    mut b: &[u8],
    mut vcn: u64,
    end: u64,
    clusters: u64,
    runs: &mut Vec<Run>,
) -> Result<(), Error> {
    let mut lcn = 0i64;
    loop {
        let (&head, rest) = b.split_first().ok_or(Error::Corrupt)?;
        if head == 0 {
            break;
        }
        let (n, l) = ((head & 15) as usize, (head >> 4) as usize);
        if n == 0 || n > 8 || l > 8 || rest.len() < n + l || runs.len() >= MAX_RUNS {
            return Err(Error::Corrupt);
        }
        let len = signed(&rest[..n]);
        if len <= 0 || len as u64 > end.saturating_sub(vcn) {
            return Err(Error::Corrupt);
        }
        let len = len as u64;
        // No place at all: a hole.
        let at = if l == 0 {
            None
        } else {
            lcn = lcn.checked_add(signed(&rest[n..n + l])).ok_or(Error::Corrupt)?;
            let at = u64::try_from(lcn).map_err(|_| Error::Corrupt)?;
            if at.checked_add(len).is_none_or(|e| e > clusters) {
                return Err(Error::Corrupt);
            }
            Some(at)
        };
        runs.push(Run { vcn, len, lcn: at });
        vcn += len;
        b = &rest[n + l..];
    }
    // The pairs must describe all the clusters the record says.
    if vcn == end { Ok(()) } else { Err(Error::Corrupt) }
}

/// The run that holds cluster `vcn`.
pub fn find(runs: &[Run], vcn: u64) -> Option<&Run> {
    let i = runs.partition_point(|r| r.vcn + r.len <= vcn);
    runs.get(i).filter(|r| r.vcn <= vcn)
}
