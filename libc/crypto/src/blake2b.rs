//! BLAKE2b (RFC 7693), unkeyed: the hash inside Argon2 (RFC 9106).

/// The longest digest, in bytes.
pub const MAX_OUT: usize = 64;
const BLOCK: usize = 128;

const IV: [u64; 8] = [
    0x6a09e667f3bcc908,
    0xbb67ae8584caa73b,
    0x3c6ef372fe94f82b,
    0xa54ff53a5f1d36f1,
    0x510e527fade682d1,
    0x9b05688c2b3e6c1f,
    0x1f83d9abfb41bd6b,
    0x5be0cd19137e2179,
];

/// The message schedule; rounds 10 and 11 use the first two rows again.
const SIGMA: [[u8; 16]; 10] = [
    [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
    [14, 10, 4, 8, 9, 15, 13, 6, 1, 12, 0, 2, 11, 7, 5, 3],
    [11, 8, 12, 0, 5, 2, 15, 13, 10, 14, 3, 6, 7, 1, 9, 4],
    [7, 9, 3, 1, 13, 12, 11, 14, 2, 6, 5, 10, 4, 0, 15, 8],
    [9, 0, 5, 7, 2, 4, 10, 15, 14, 1, 11, 12, 6, 8, 3, 13],
    [2, 12, 6, 10, 0, 11, 8, 3, 4, 13, 7, 5, 15, 14, 1, 9],
    [12, 5, 1, 15, 14, 13, 4, 10, 0, 7, 6, 3, 9, 2, 8, 11],
    [13, 11, 7, 14, 12, 1, 3, 9, 5, 0, 15, 4, 8, 6, 2, 10],
    [6, 15, 14, 9, 11, 3, 0, 8, 12, 2, 13, 7, 1, 4, 10, 5],
    [10, 2, 8, 4, 7, 6, 1, 5, 15, 11, 9, 14, 3, 12, 13, 0],
];

/// BLAKE2b with incremental input.
pub struct Blake2b {
    h: [u64; 8],
    block: [u8; BLOCK],
    used: usize,
    total: u128,
    out: usize,
}

impl Blake2b {
    /// A hash whose digest is `out` bytes (1 to 64).
    pub fn new(out: usize) -> Blake2b {
        assert!((1..=MAX_OUT).contains(&out));
        let mut h = IV;
        h[0] ^= 0x0101_0000 ^ out as u64;
        Blake2b { h, block: [0; BLOCK], used: 0, total: 0, out }
    }

    fn compress(&mut self, last: bool) {
        let mut m = [0u64; 16];
        for (w, b) in m.iter_mut().zip(self.block.chunks_exact(8)) {
            *w = u64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]);
        }
        let mut v = [0u64; 16];
        v[..8].copy_from_slice(&self.h);
        v[8..].copy_from_slice(&IV);
        v[12] ^= self.total as u64;
        v[13] ^= (self.total >> 64) as u64;
        if last {
            v[14] = !v[14];
        }
        for round in 0..12 {
            let s = &SIGMA[round % 10];
            let mut g = |a: usize, b: usize, c: usize, d: usize, i: usize| {
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[i] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(32);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(24);
                v[a] = v[a].wrapping_add(v[b]).wrapping_add(m[s[i + 1] as usize]);
                v[d] = (v[d] ^ v[a]).rotate_right(16);
                v[c] = v[c].wrapping_add(v[d]);
                v[b] = (v[b] ^ v[c]).rotate_right(63);
            };
            g(0, 4, 8, 12, 0);
            g(1, 5, 9, 13, 2);
            g(2, 6, 10, 14, 4);
            g(3, 7, 11, 15, 6);
            g(0, 5, 10, 15, 8);
            g(1, 6, 11, 12, 10);
            g(2, 7, 8, 13, 12);
            g(3, 4, 9, 14, 14);
        }
        for i in 0..8 {
            self.h[i] ^= v[i] ^ v[i + 8];
        }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            // The last block is compressed in `finish`, so a full buffer
            // waits until more input shows that it is not the last.
            if self.used == BLOCK {
                self.total += BLOCK as u128;
                self.compress(false);
                self.used = 0;
            }
            let n = data.len().min(BLOCK - self.used);
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
        }
    }

    /// Writes the digest into the first bytes of `out`.
    pub fn finish(mut self, out: &mut [u8]) {
        self.total += self.used as u128;
        self.block[self.used..].fill(0);
        self.compress(true);
        let mut full = [0u8; MAX_OUT];
        for (b, w) in full.chunks_exact_mut(8).zip(self.h) {
            b.copy_from_slice(&w.to_le_bytes());
        }
        out[..self.out].copy_from_slice(&full[..self.out]);
        crate::wipe(&mut full);
    }
}

impl Drop for Blake2b {
    fn drop(&mut self) {
        crate::wipe(&mut self.block);
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;

    fn digest(data: &[u8], out: usize, step: usize) -> std::vec::Vec<u8> {
        let mut h = Blake2b::new(out);
        for part in data.chunks(step) {
            h.update(part);
        }
        let mut d = [0u8; MAX_OUT];
        h.finish(&mut d);
        d[..out].to_vec()
    }

    #[test]
    fn rfc7693_abc() {
        assert_eq!(
            digest(b"abc", 64, 3),
            hex("ba80a53f981c4d0d6a2797b69f12f6e94c212f14685ac4b74b12bb6fdbffa2d1
                 7d87c5392aab792dc252d5de4533cc9518d38aa8dbf1925ab92386edd4009923")
        );
    }

    /// Lengths around the block size, against Python's `hashlib`.
    #[test]
    fn block_edges() {
        let data: std::vec::Vec<u8> = (0..1000).map(|i| (i % 251) as u8).collect();
        for (n, out, want) in [
            (
                0,
                64,
                "786a02f742015903c6c6fd852552d272912f4740e15847618a86e217f71f5419
                 d25e1031afee585313896444934eb04b903a685b1448b755d56f701afe9be2ce",
            ),
            (
                128,
                64,
                "2319e3789c47e2daa5fe807f61bec2a1a6537fa03f19ff32e87eecbfd64b7e0e
                 8ccff439ac333b040f19b0c4ddd11a61e24ac1fe0f10a039806c5dcc0da3d115",
            ),
            (129, 32, "f7f3c46ba2564ff4c4c162da1f5b605f9f1c4aa6a20652a9f9a337c1a2f5b9c9"),
            (256, 20, "cd885d4187d2a1bee1e536edd1a23a87f993980c"),
            (
                1000,
                64,
                "c11e1c0340bd7e5a1b275f1230c962fad215ecb1391486e74e31b960a2f29963
                 81a5fad092da06841d5f26e38f6ecfeaf441acbcd1c2de61aef121e7927175f5",
            ),
        ] {
            for step in [1, 7, 128, 1000] {
                assert_eq!(digest(&data[..n], out, step), hex(want), "{n} bytes by {step}");
            }
        }
    }
}
