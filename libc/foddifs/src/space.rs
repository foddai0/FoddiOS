//! Free space: a bitmap of the volume's blocks (1 = in use), kept whole in
//! memory, and sets of block ranges.
//!
//! On the disk each 512-byte sector of the bitmap holds 127 words and a
//! checksum: a sector is the unit a disk writes whole, so a power cut
//! leaves every sector either old or new and always valid. The journal
//! then brings old ones up to date.

use crate::BLOCK;
use crate::node::le32;
use crate::sum::crc32c;
use alloc::collections::{BTreeMap, BTreeSet};
use alloc::vec;
use alloc::vec::Vec;

const WORDS: usize = 127;
const SECTOR: usize = 512;
/// Blocks one block of the bitmap describes.
pub const PER_BLOCK: u64 = (WORDS * 32 * (BLOCK / SECTOR)) as u64;
const WORDS_PER_BLOCK: usize = WORDS * (BLOCK / SECTOR);

/// Disjoint ranges of blocks: start and length.
#[derive(Clone, Default, Debug)]
pub struct Ranges(BTreeMap<u64, u64>);

impl Ranges {
    pub fn count(&self) -> usize {
        self.0.len()
    }

    pub fn clear(&mut self) {
        self.0.clear();
    }

    pub fn iter(&self) -> impl Iterator<Item = (u64, u64)> + '_ {
        self.0.iter().map(|(&s, &n)| (s, n))
    }

    pub fn blocks(&self) -> u64 {
        self.0.values().sum()
    }

    /// Adds a range that overlaps none of the set.
    pub fn add(&mut self, mut start: u64, mut len: u64) {
        if let Some((&s, &n)) = self.0.range(..start).next_back()
            && s + n == start
        {
            self.0.remove(&s);
            start = s;
            len += n;
        }
        if let Some(n) = self.0.remove(&(start + len)) {
            len += n;
        }
        self.0.insert(start, len);
    }

    /// Takes a range out; the parts of it that are not in the set do not
    /// matter.
    pub fn cut(&mut self, start: u64, len: u64) {
        let end = start + len;
        while let Some((&s, &n)) = self.0.range(..end).next_back() {
            if s + n <= start {
                break;
            }
            self.0.remove(&s);
            if s + n > end {
                self.0.insert(end, s + n - end);
            }
            if s < start {
                self.0.insert(s, start - s);
            }
        }
    }
}

pub struct Bitmap {
    words: Vec<u32>,
    blocks: u64,
    free: u64,
    /// Blocks of the bitmap changed since they were last written.
    dirty: BTreeSet<u32>,
}

impl Bitmap {
    /// A bitmap of `blocks` free blocks.
    pub fn new(blocks: u64) -> Bitmap {
        let count = Bitmap::disk_blocks(blocks) as usize;
        let mut b = Bitmap {
            words: vec![0; count * WORDS_PER_BLOCK],
            blocks,
            free: blocks,
            dirty: BTreeSet::new(),
        };
        // What lies past the end is never free.
        let mut i = blocks;
        while !i.is_multiple_of(32) {
            b.words[(i / 32) as usize] |= 1 << (i % 32);
            i += 1;
        }
        b.words[(i / 32) as usize..].fill(!0);
        b
    }

    /// Blocks the bitmap of a volume of `blocks` blocks takes on the disk.
    pub fn disk_blocks(blocks: u64) -> u64 {
        blocks.div_ceil(PER_BLOCK)
    }

    pub fn free(&self) -> u64 {
        self.free
    }

    pub fn used(&self, block: u64) -> bool {
        self.words[(block / 32) as usize] >> (block % 32) & 1 != 0
    }

    /// Marks a range (which must lie on the volume) used or free. Blocks
    /// that already are stay so.
    pub fn set(&mut self, start: u64, len: u64, used: bool) {
        let end = start + len;
        debug_assert!(end <= self.blocks);
        let mut at = start;
        while at < end {
            let bit = (at % 32) as u32;
            let n = (32 - bit as u64).min(end - at) as u32;
            let mask = (if n == 32 { !0 } else { (1u32 << n) - 1 }) << bit;
            let w = &mut self.words[(at / 32) as usize];
            if used {
                self.free -= (!*w & mask).count_ones() as u64;
                *w |= mask;
            } else {
                self.free += (*w & mask).count_ones() as u64;
                *w &= !mask;
            }
            at += n as u64;
        }
        if len > 0 {
            for b in start / PER_BLOCK..=(end - 1) / PER_BLOCK {
                self.dirty.insert(b as u32);
            }
        }
    }

    /// The first free (or used) block in `from..to`.
    fn next(&self, from: u64, to: u64, used: bool) -> Option<u64> {
        let mut at = from;
        while at < to {
            let w = self.words[(at / 32) as usize];
            let w = (if used { w } else { !w }) >> (at % 32);
            if w != 0 {
                return Some(at + w.trailing_zeros() as u64).filter(|&b| b < to);
            }
            at = (at / 32 + 1) * 32;
        }
        None
    }

    /// A free run of up to `want` blocks, looked for from `hint` on and
    /// then from the start: the first that is long enough, or the longest
    /// of the first runs seen.
    pub fn find(&self, hint: u64, want: u64) -> Option<(u64, u64)> {
        const TRIES: usize = 256;
        let hint = hint.min(self.blocks);
        let mut best: Option<(u64, u64)> = None;
        let mut tries = 0;
        for (from, to) in [(hint, self.blocks), (0, hint)] {
            let mut at = from;
            while let Some(s) = self.next(at, to, false) {
                let e = self.next(s, to.min(s + want), true).unwrap_or(to.min(s + want));
                if e - s >= want {
                    return Some((s, want));
                }
                if best.is_none_or(|(_, n)| e - s > n) {
                    best = Some((s, e - s));
                }
                tries += 1;
                if tries >= TRIES {
                    return best;
                }
                at = e;
            }
        }
        best
    }

    /// Calls `f` with every free run.
    pub fn free_runs(&self, mut f: impl FnMut(u64, u64)) {
        let mut at = 0;
        while let Some(s) = self.next(at, self.blocks, false) {
            at = self.next(s, self.blocks, true).unwrap_or(self.blocks);
            f(s, at - s);
        }
    }

    /// The runs that are used here and free in `other`, at most `max`.
    pub fn used_but_not(&self, other: &Bitmap, max: usize) -> Vec<(u64, u64)> {
        let mut out: Vec<(u64, u64)> = Vec::new();
        for (i, (a, b)) in self.words.iter().zip(&other.words).enumerate() {
            let mut w = a & !b;
            while w != 0 {
                let bit = w.trailing_zeros();
                let n = (!(w >> bit)).trailing_zeros().min(32 - bit);
                let s = i as u64 * 32 + bit as u64;
                let count = out.len();
                match out.last_mut() {
                    Some(l) if l.0 + l.1 == s => l.1 += n as u64,
                    _ if count == max => return out,
                    _ => out.push((s, n as u64)),
                }
                w = if bit + n == 32 { 0 } else { w >> (bit + n) << (bit + n) };
            }
        }
        out
    }

    /// One block of the bitmap as it is on the disk.
    pub fn encode(&self, index: u32) -> Vec<u8> {
        let first = index as usize * WORDS_PER_BLOCK;
        let mut out = Vec::with_capacity(BLOCK);
        for sector in self.words[first..first + WORDS_PER_BLOCK].chunks_exact(WORDS) {
            let at = out.len();
            for w in sector {
                out.extend_from_slice(&w.to_le_bytes());
            }
            let crc = crc32c(&out[at..]);
            out.extend_from_slice(&crc.to_le_bytes());
        }
        out
    }

    /// Takes one block read from the disk; false if a sector of it is
    /// damaged.
    pub fn decode(&mut self, index: u32, data: &[u8]) -> bool {
        let first = index as usize * WORDS_PER_BLOCK;
        for (i, sector) in data.chunks_exact(SECTOR).enumerate() {
            if crc32c(&sector[..WORDS * 4]) != le32(sector, WORDS * 4) {
                return false;
            }
            for k in 0..WORDS {
                let w = &mut self.words[first + i * WORDS + k];
                let new = le32(sector, k * 4);
                self.free = self.free + w.count_ones() as u64 - new.count_ones() as u64;
                *w = new;
            }
        }
        true
    }

    pub fn dirty(&self) -> Vec<u32> {
        self.dirty.iter().copied().collect()
    }

    pub fn written(&mut self) {
        self.dirty.clear();
    }

    /// Everything has to be written again (the bitmap was made anew).
    pub fn all_dirty(&mut self) {
        self.dirty = (0..Bitmap::disk_blocks(self.blocks) as u32).collect();
    }
}
