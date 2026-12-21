//! Argon2id (RFC 9106): turns a password into a key, slowly and with a lot
//! of memory, so guessing passwords on graphics cards is expensive.
//!
//! The caller provides the memory (one [`Block`] per KiB); this crate has
//! no heap. Lanes are filled one after the other: the result is the same
//! as with one thread per lane.

use crate::blake2b::{self, Blake2b};

/// One KiB of Argon2's memory.
#[derive(Clone, Copy)]
#[repr(C, align(64))]
pub struct Block([u64; WORDS]);

const WORDS: usize = 128;
const BYTES: usize = WORDS * 8;
const VERSION: u32 = 0x13;
/// Argon2id.
const TYPE: u32 = 2;
/// A pass over a lane is cut in this many slices.
const SLICES: u32 = 4;

impl Block {
    pub const ZERO: Block = Block([0; WORDS]);

    fn read(&mut self, bytes: &[u8; BYTES]) {
        for (w, b) in self.0.iter_mut().zip(bytes.chunks_exact(8)) {
            *w = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
    }

    fn write(&self, bytes: &mut [u8; BYTES]) {
        for (b, w) in bytes.chunks_exact_mut(8).zip(&self.0) {
            b.copy_from_slice(&w.to_le_bytes());
        }
    }
}

/// What a hash costs.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Cost {
    /// Memory in KiB, at least 8 per lane.
    pub memory: u32,
    /// Passes over the memory, at least 1.
    pub passes: u32,
    /// Lanes, at least 1.
    pub lanes: u32,
}

impl Cost {
    /// How many blocks of memory [`argon2id`] needs, or `None` when the
    /// values are not allowed.
    pub fn blocks(&self) -> Option<usize> {
        if self.passes == 0 || self.lanes == 0 || self.lanes > 0xff_ffff {
            return None;
        }
        (self.memory >= self.lanes.checked_mul(8)?)
            .then(|| (self.memory / (SLICES * self.lanes) * SLICES * self.lanes) as usize)
    }
}

/// The variable-length hash H' (RFC 9106 section 3.3) of `input`, given in
/// parts.
fn long_hash(input: &[&[u8]], out: &mut [u8]) {
    let start = |n: usize| {
        let mut h = Blake2b::new(n);
        h.update(&(out.len() as u32).to_le_bytes());
        for part in input {
            h.update(part);
        }
        h
    };
    if out.len() <= blake2b::MAX_OUT {
        start(out.len()).finish(out);
        return;
    }
    let mut v = [0u8; blake2b::MAX_OUT];
    start(v.len()).finish(&mut v);
    let mut rest = out;
    loop {
        // Half of each hash goes out, except for the last one.
        rest[..32].copy_from_slice(&v[..32]);
        rest = &mut rest[32..];
        let n = rest.len().min(blake2b::MAX_OUT);
        let mut h = Blake2b::new(n);
        h.update(&v);
        h.finish(&mut v);
        if rest.len() <= blake2b::MAX_OUT {
            rest.copy_from_slice(&v[..n]);
            break;
        }
    }
    crate::wipe(&mut v);
}

/// BLAKE2b's mixing step with a multiplication added.
#[inline(always)]
fn mix(v: &mut [u64; 16], a: usize, b: usize, c: usize, d: usize) {
    #[inline(always)]
    fn add(x: u64, y: u64) -> u64 {
        let product = (x & 0xffff_ffff).wrapping_mul(y & 0xffff_ffff);
        x.wrapping_add(y).wrapping_add(product.wrapping_mul(2))
    }
    v[a] = add(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(32);
    v[c] = add(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(24);
    v[a] = add(v[a], v[b]);
    v[d] = (v[d] ^ v[a]).rotate_right(16);
    v[c] = add(v[c], v[d]);
    v[b] = (v[b] ^ v[c]).rotate_right(63);
}

/// The permutation P on the 16 words of `z` that `at` names.
#[inline(always)]
fn permute(z: &mut Block, at: impl Fn(usize) -> usize) {
    let mut v = [0u64; 16];
    for (i, w) in v.iter_mut().enumerate() {
        *w = z.0[at(i)];
    }
    mix(&mut v, 0, 4, 8, 12);
    mix(&mut v, 1, 5, 9, 13);
    mix(&mut v, 2, 6, 10, 14);
    mix(&mut v, 3, 7, 11, 15);
    mix(&mut v, 0, 5, 10, 15);
    mix(&mut v, 1, 6, 11, 12);
    mix(&mut v, 2, 7, 8, 13);
    mix(&mut v, 3, 4, 9, 14);
    for (i, w) in v.iter().enumerate() {
        z.0[at(i)] = *w;
    }
}

/// The compression function G (section 3.5). From the second pass on, the
/// block's old content is mixed in (`over`).
fn compress(x: &Block, y: &Block, out: &mut Block, over: bool) {
    let mut r = *x;
    for (a, b) in r.0.iter_mut().zip(&y.0) {
        *a ^= b;
    }
    let mut z = r;
    for row in 0..8 {
        permute(&mut z, |i| row * 16 + i);
    }
    for col in 0..8 {
        permute(&mut z, |i| (i / 2) * 16 + col * 2 + i % 2);
    }
    for ((o, a), b) in out.0.iter_mut().zip(&z.0).zip(&r.0) {
        *o = a ^ b ^ if over { *o } else { 0 };
    }
}

/// Derives `out` (at least 4 bytes) from the password. `memory` must hold
/// [`Cost::blocks`] blocks; it is overwritten with zeroes before returning.
/// `false`, with `out` untouched, when a size is not allowed (the salt must
/// have at least 8 bytes).
pub fn argon2id(
    password: &[u8],
    salt: &[u8],
    secret: &[u8],
    data: &[u8],
    cost: Cost,
    memory: &mut [Block],
    out: &mut [u8],
) -> bool {
    let Some(blocks) = cost.blocks() else { return false };
    if memory.len() < blocks || salt.len() < 8 || out.len() < 4 {
        return false;
    }
    let memory = &mut memory[..blocks];
    let lanes = cost.lanes as usize;
    let lane_len = blocks / lanes;
    let slice_len = lane_len / SLICES as usize;

    let mut h0 = [0u8; 64];
    let mut h = Blake2b::new(64);
    for n in [cost.lanes, out.len() as u32, cost.memory, cost.passes, VERSION, TYPE] {
        h.update(&n.to_le_bytes());
    }
    for part in [password, salt, secret, data] {
        h.update(&(part.len() as u32).to_le_bytes());
        h.update(part);
    }
    h.finish(&mut h0);

    let mut bytes = [0u8; BYTES];
    for lane in 0..lanes {
        for col in 0..2usize {
            let at = [(col as u32).to_le_bytes(), (lane as u32).to_le_bytes()];
            long_hash(&[&h0, &at[0], &at[1]], &mut bytes);
            memory[lane * lane_len + col].read(&bytes);
        }
    }
    crate::wipe(&mut h0);

    for pass in 0..cost.passes as usize {
        for slice in 0..SLICES as usize {
            // The first half of the first pass picks its blocks without
            // looking at the password (no timing trace), the rest by the
            // data (hard to shortcut).
            let independent = pass == 0 && slice < 2;
            for lane in 0..lanes {
                let mut input = Block::ZERO;
                let mut addresses = Block::ZERO;
                let first = if pass == 0 && slice == 0 { 2 } else { 0 };
                if independent {
                    let head = [pass, lane, slice, blocks, cost.passes as usize, TYPE as usize];
                    for (w, v) in input.0.iter_mut().zip(head) {
                        *w = v as u64;
                    }
                }
                for i in first..slice_len {
                    let col = slice * slice_len + i;
                    let at = lane * lane_len + col;
                    let prev = lane * lane_len + (col + lane_len - 1) % lane_len;
                    let rand = if independent {
                        if i % WORDS == 0 || i == first {
                            input.0[6] += 1;
                            let mut t = Block::ZERO;
                            compress(&Block::ZERO, &input, &mut t, false);
                            compress(&Block::ZERO, &t, &mut addresses, false);
                        }
                        addresses.0[i % WORDS]
                    } else {
                        memory[prev].0[0]
                    };
                    let ref_lane = if pass == 0 && slice == 0 {
                        lane
                    } else {
                        (rand >> 32) as usize % lanes
                    };
                    // How many finished blocks may be used (section 3.4.1.2):
                    // the other slices, and this one's own blocks in the
                    // same lane; never the block just before.
                    let done = if pass == 0 { slice * slice_len } else { lane_len - slice_len };
                    let area = if ref_lane == lane {
                        done + i - 1
                    } else {
                        done - (i == 0) as usize
                    };
                    let x = (rand & 0xffff_ffff).pow(2) >> 32;
                    let back = (area as u64 * x) >> 32;
                    let rel = area - 1 - back as usize;
                    let start = if pass == 0 { 0 } else { (slice + 1) * slice_len };
                    let from = ref_lane * lane_len + (start + rel) % lane_len;
                    let (a, b) = (memory[prev], memory[from]);
                    compress(&a, &b, &mut memory[at], pass > 0);
                }
            }
        }
    }

    let mut last = memory[lane_len - 1];
    for lane in 1..lanes {
        for (a, b) in last.0.iter_mut().zip(&memory[(lane + 1) * lane_len - 1].0) {
            *a ^= b;
        }
    }
    last.write(&mut bytes);
    long_hash(&[&bytes], out);
    crate::wipe(&mut bytes);
    for w in memory.iter_mut().flat_map(|b| b.0.iter_mut()).chain(&mut last.0) {
        // SAFETY: `w` is a valid, exclusive reference; the volatile write
        // keeps the compiler from dropping the wipe.
        unsafe { core::ptr::write_volatile(w, 0) };
    }
    true
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;
    use std::vec::Vec;

    fn run(p: &[u8], s: &[u8], k: &[u8], x: &[u8], c: (u32, u32, u32), n: usize) -> Vec<u8> {
        let cost = Cost { memory: c.0, passes: c.1, lanes: c.2 };
        let mut memory = std::vec![Block::ZERO; cost.blocks().unwrap()];
        let mut out = std::vec![0u8; n];
        assert!(argon2id(p, s, k, x, cost, &mut memory, &mut out));
        assert!(memory.iter().all(|b| b.0.iter().all(|&w| w == 0)), "the memory is wiped");
        out
    }

    /// RFC 9106 section 5.3.
    #[test]
    fn rfc9106() {
        assert_eq!(
            run(&[1; 32], &[2; 16], &[3; 8], &[4; 12], (32, 3, 4), 32),
            hex("0d640df58d78766c08c037a34a8b53c9d01ef0452d75b65eb52520e96b01e659")
        );
    }

    /// Against Python's `cryptography` (OpenSSL): one lane, more than one
    /// block of addresses, a memory size that is not a multiple of the
    /// slices, a long output.
    #[test]
    fn other_sizes() {
        let (p, s) = (b"correct horse", b"somesalt-16bytes");
        for (cost, n, want) in [
            ((64, 1, 1), 32, "9f7f12eb1f753e34d63ac5958bd6250157c4415cea6d19b82596e980305ec4aa"),
            ((1024, 3, 1), 32, "7db599763ef36487d14c5ff8a80af5a3c648a856abf2ba2bcf8a7a180cf6022b"),
            (
                (333, 2, 2),
                80,
                "422bcf461268e1e110acd1860f5cc489e4ec38fe80c112f3bc2c51b428b6b9f7
                 692087b534fb793c5dd1dd2555bd4884c78ed3359db9fc7cd95f95a7f5136c27
                 60469938cecd46d38915995648ff6b6a",
            ),
        ] {
            assert_eq!(run(p, s, b"", b"", cost, n), hex(want), "{cost:?}");
        }
    }

    #[test]
    fn refused_sizes() {
        let mut memory = [Block::ZERO; 8];
        let mut out = [7u8; 32];
        let mut go = |memory_kib, passes, lanes, salt: &[u8], n: usize| {
            let cost = Cost { memory: memory_kib, passes, lanes };
            argon2id(b"p", salt, b"", b"", cost, &mut memory, &mut out[..n])
        };
        assert!(!go(7, 1, 1, b"12345678", 32));
        assert!(!go(8, 0, 1, b"12345678", 32));
        assert!(!go(8, 1, 0, b"12345678", 32));
        assert!(!go(16, 1, 1, b"12345678", 32), "more memory than given");
        assert!(!go(8, 1, 1, b"1234567", 32));
        assert!(!go(8, 1, 1, b"12345678", 3));
        assert!(go(8, 1, 1, b"12345678", 4));
        assert_eq!(out[4..], [7u8; 28]);
    }
}
