//! MD4 (RFC 1320), MD5 (RFC 1321) and SHA-1 (FIPS 180-4).
//!
//! All three are broken as general-purpose hashes. MD4 and MD5 exist
//! because NTLM, the authentication Windows file sharing (SMB) still
//! uses, is built on them: the NT password hash is MD4, and NTLMv2 uses
//! HMAC-MD5. SHA-1 exists for Windows programs that ask `bcrypt` for it
//! (file checksums, HMAC-SHA1 in older protocols). Do not use them for
//! anything new.

use crate::hash::Hash;

/// The common Merkle–Damgård framing of MD4 and MD5: 64-byte blocks,
/// little-endian length and state.
#[derive(Clone)]
struct Md {
    state: [u32; 4],
    block: [u8; 64],
    used: usize,
    total: u64,
}

impl Md {
    const fn new() -> Md {
        Md {
            state: [0x67452301, 0xefcdab89, 0x98badcfe, 0x10325476],
            block: [0; 64],
            used: 0,
            total: 0,
        }
    }

    fn update(&mut self, mut data: &[u8], compress: fn(&mut [u32; 4], &[u8; 64])) {
        self.total += data.len() as u64;
        while !data.is_empty() {
            let n = (64 - self.used).min(data.len());
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 64 {
                compress(&mut self.state, &self.block);
                self.used = 0;
            }
        }
    }

    fn finish(mut self, out: &mut [u8], compress: fn(&mut [u32; 4], &[u8; 64])) {
        let bits = self.total.wrapping_mul(8);
        let total = self.total;
        self.update(&[0x80], compress);
        while self.used != 56 {
            self.update(&[0], compress);
        }
        self.update(&bits.to_le_bytes(), compress);
        self.total = total;
        for (chunk, s) in out[..16].chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&s.to_le_bytes());
        }
    }
}

fn words(block: &[u8; 64]) -> [u32; 16] {
    let mut x = [0u32; 16];
    for (w, c) in x.iter_mut().zip(block.chunks_exact(4)) {
        *w = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
    }
    x
}

// -------------------------------------------------------------------- MD4

fn md4_compress(state: &mut [u32; 4], block: &[u8; 64]) {
    let x = words(block);
    let [mut a, mut b, mut c, mut d] = *state;
    let f = |x: u32, y: u32, z: u32| (x & y) | (!x & z);
    let g = |x: u32, y: u32, z: u32| (x & y) | (x & z) | (y & z);
    let h = |x: u32, y: u32, z: u32| x ^ y ^ z;
    for &i in &[0usize, 4, 8, 12] {
        a = a.wrapping_add(f(b, c, d)).wrapping_add(x[i]).rotate_left(3);
        d = d.wrapping_add(f(a, b, c)).wrapping_add(x[i + 1]).rotate_left(7);
        c = c.wrapping_add(f(d, a, b)).wrapping_add(x[i + 2]).rotate_left(11);
        b = b.wrapping_add(f(c, d, a)).wrapping_add(x[i + 3]).rotate_left(19);
    }
    for &i in &[0usize, 1, 2, 3] {
        let k = 0x5a82_7999u32;
        a = a.wrapping_add(g(b, c, d)).wrapping_add(x[i]).wrapping_add(k).rotate_left(3);
        d = d.wrapping_add(g(a, b, c)).wrapping_add(x[i + 4]).wrapping_add(k).rotate_left(5);
        c = c.wrapping_add(g(d, a, b)).wrapping_add(x[i + 8]).wrapping_add(k).rotate_left(9);
        b = b.wrapping_add(g(c, d, a)).wrapping_add(x[i + 12]).wrapping_add(k).rotate_left(13);
    }
    for &i in &[0usize, 2, 1, 3] {
        let k = 0x6ed9_eba1u32;
        a = a.wrapping_add(h(b, c, d)).wrapping_add(x[i]).wrapping_add(k).rotate_left(3);
        d = d.wrapping_add(h(a, b, c)).wrapping_add(x[i + 8]).wrapping_add(k).rotate_left(9);
        c = c.wrapping_add(h(d, a, b)).wrapping_add(x[i + 4]).wrapping_add(k).rotate_left(11);
        b = b.wrapping_add(h(c, d, a)).wrapping_add(x[i + 12]).wrapping_add(k).rotate_left(15);
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

/// MD4. Only for the NT password hash of NTLM.
#[derive(Clone)]
pub struct Md4(Md);

impl Hash for Md4 {
    const OUT: usize = 16;
    const BLOCK: usize = 64;

    fn new() -> Self {
        Md4(Md::new())
    }

    fn update(&mut self, data: &[u8]) {
        self.0.update(data, md4_compress);
    }

    fn finish(self, out: &mut [u8]) {
        self.0.finish(out, md4_compress);
    }
}

// -------------------------------------------------------------------- MD5

/// Per-step left rotations, by round.
const S: [[u32; 4]; 4] = [[7, 12, 17, 22], [5, 9, 14, 20], [4, 11, 16, 23], [6, 10, 15, 21]];

/// T[i] = floor(abs(sin(i + 1)) * 2^32) (RFC 1321 3.4).
const T: [u32; 64] = [
    0xd76aa478, 0xe8c7b756, 0x242070db, 0xc1bdceee, 0xf57c0faf, 0x4787c62a, 0xa8304613, 0xfd469501,
    0x698098d8, 0x8b44f7af, 0xffff5bb1, 0x895cd7be, 0x6b901122, 0xfd987193, 0xa679438e, 0x49b40821,
    0xf61e2562, 0xc040b340, 0x265e5a51, 0xe9b6c7aa, 0xd62f105d, 0x02441453, 0xd8a1e681, 0xe7d3fbc8,
    0x21e1cde6, 0xc33707d6, 0xf4d50d87, 0x455a14ed, 0xa9e3e905, 0xfcefa3f8, 0x676f02d9, 0x8d2a4c8a,
    0xfffa3942, 0x8771f681, 0x6d9d6122, 0xfde5380c, 0xa4beea44, 0x4bdecfa9, 0xf6bb4b60, 0xbebfbc70,
    0x289b7ec6, 0xeaa127fa, 0xd4ef3085, 0x04881d05, 0xd9d4d039, 0xe6db99e5, 0x1fa27cf8, 0xc4ac5665,
    0xf4292244, 0x432aff97, 0xab9423a7, 0xfc93a039, 0x655b59c3, 0x8f0ccc92, 0xffeff47d, 0x85845dd1,
    0x6fa87e4f, 0xfe2ce6e0, 0xa3014314, 0x4e0811a1, 0xf7537e82, 0xbd3af235, 0x2ad7d2bb, 0xeb86d391,
];

fn md5_compress(state: &mut [u32; 4], block: &[u8; 64]) {
    let x = words(block);
    let [mut a, mut b, mut c, mut d] = *state;
    for i in 0..64 {
        let (f, k) = match i / 16 {
            0 => ((b & c) | (!b & d), i),
            1 => ((b & d) | (c & !d), (5 * i + 1) % 16),
            2 => (b ^ c ^ d, (3 * i + 5) % 16),
            _ => (c ^ (b | !d), (7 * i) % 16),
        };
        let sum = a.wrapping_add(f).wrapping_add(x[k]).wrapping_add(T[i]);
        let new_b = b.wrapping_add(sum.rotate_left(S[i / 16][i % 4]));
        a = d;
        d = c;
        c = b;
        b = new_b;
    }
    state[0] = state[0].wrapping_add(a);
    state[1] = state[1].wrapping_add(b);
    state[2] = state[2].wrapping_add(c);
    state[3] = state[3].wrapping_add(d);
}

/// MD5. Only for HMAC-MD5 in NTLMv2.
#[derive(Clone)]
pub struct Md5(Md);

impl Hash for Md5 {
    const OUT: usize = 16;
    const BLOCK: usize = 64;

    fn new() -> Self {
        Md5(Md::new())
    }

    fn update(&mut self, data: &[u8]) {
        self.0.update(data, md5_compress);
    }

    fn finish(self, out: &mut [u8]) {
        self.0.finish(out, md5_compress);
    }
}

/// SHA-1 (FIPS 180-4 section 6.1): 64-byte blocks, big-endian words.
#[derive(Clone)]
pub struct Sha1 {
    state: [u32; 5],
    block: [u8; 64],
    used: usize,
    total: u64,
}

fn sha1_compress(h: &mut [u32; 5], block: &[u8; 64]) {
    let mut w = [0u32; 80];
    for (i, c) in block.chunks_exact(4).enumerate() {
        w[i] = u32::from_be_bytes([c[0], c[1], c[2], c[3]]);
    }
    for t in 16..80 {
        w[t] = (w[t - 3] ^ w[t - 8] ^ w[t - 14] ^ w[t - 16]).rotate_left(1);
    }
    let [mut a, mut b, mut c, mut d, mut e] = *h;
    for (t, wt) in w.iter().enumerate() {
        let (f, k) = match t {
            0..=19 => ((b & c) | (!b & d), 0x5a82_7999),
            20..=39 => (b ^ c ^ d, 0x6ed9_eba1),
            40..=59 => ((b & c) | (b & d) | (c & d), 0x8f1b_bcdc),
            _ => (b ^ c ^ d, 0xca62_c1d6),
        };
        let tmp =
            a.rotate_left(5).wrapping_add(f).wrapping_add(e).wrapping_add(k).wrapping_add(*wt);
        e = d;
        d = c;
        c = b.rotate_left(30);
        b = a;
        a = tmp;
    }
    for (s, v) in h.iter_mut().zip([a, b, c, d, e]) {
        *s = s.wrapping_add(v);
    }
}

impl Hash for Sha1 {
    const OUT: usize = 20;
    const BLOCK: usize = 64;

    fn new() -> Self {
        Sha1 {
            state: [0x6745_2301, 0xefcd_ab89, 0x98ba_dcfe, 0x1032_5476, 0xc3d2_e1f0],
            block: [0; 64],
            used: 0,
            total: 0,
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u64;
        while !data.is_empty() {
            let n = (64 - self.used).min(data.len());
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 64 {
                sha1_compress(&mut self.state, &self.block);
                self.used = 0;
            }
        }
    }

    fn finish(mut self, out: &mut [u8]) {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.used != 56 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        for (chunk, s) in out[..20].chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&s.to_be_bytes());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sha1_hex(data: &[u8]) -> std::string::String {
        let mut h = Sha1::new();
        h.update(data);
        let mut out = [0u8; 20];
        h.finish(&mut out);
        out.iter().map(|b| std::format!("{b:02x}")).collect()
    }

    #[test]
    fn sha1_known_answers() {
        // FIPS 180-4 examples (NIST CSRC) and the million-'a' message.
        assert_eq!(sha1_hex(b"abc"), "a9993e364706816aba3e25717850c26c9cd0d89d");
        assert_eq!(
            sha1_hex(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq"),
            "84983e441c3bd26ebaae4aa1f95129e5e54670f1"
        );
        assert_eq!(sha1_hex(b""), "da39a3ee5e6b4b0d3255bfef95601890afd80709");
        assert_eq!(sha1_hex(&[b'a'; 1_000_000]), "34aa973cd4c4daa4f61eeb2bdbad27316534016f");
    }
    use crate::hash::Hmac;
    use crate::testutil::hex;
    extern crate std;
    use std::vec::Vec;

    fn digest<H: Hash>(data: &[u8]) -> Vec<u8> {
        let mut out = [0u8; 16];
        H::digest(data, &mut out);
        out.to_vec()
    }

    #[test]
    fn md4_rfc1320_vectors() {
        assert_eq!(digest::<Md4>(b""), hex("31d6cfe0d16ae931b73c59d7e0c089c0"));
        assert_eq!(digest::<Md4>(b"abc"), hex("a448017aaf21d8525fc10ae87aa6729d"));
        assert_eq!(digest::<Md4>(b"message digest"), hex("d9130a8164549fe818874806e1c7014b"));
        assert_eq!(
            digest::<Md4>(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            hex("e33b4ddc9c38f2199c3e7b164fcc0536")
        );
    }

    #[test]
    fn md5_rfc1321_vectors() {
        assert_eq!(digest::<Md5>(b""), hex("d41d8cd98f00b204e9800998ecf8427e"));
        assert_eq!(digest::<Md5>(b"abc"), hex("900150983cd24fb0d6963f7d28e17f72"));
        assert_eq!(
            digest::<Md5>(b"abcdefghijklmnopqrstuvwxyz"),
            hex("c3fcd3d76192e4007dfb496cca67e13b")
        );
        assert_eq!(
            digest::<Md5>(
                b"12345678901234567890123456789012345678901234567890123456789012345678901234567890"
            ),
            hex("57edf4a22be3c955ac49da2e2107b67a")
        );
    }

    #[test]
    fn hmac_md5_rfc2202() {
        let mut out = [0u8; 16];
        Hmac::<Md5>::mac(&[0x0b; 16], b"Hi There", &mut out);
        assert_eq!(out.to_vec(), hex("9294727a3638bb1c13f48ef8158bfc9d"));
        Hmac::<Md5>::mac(b"Jefe", b"what do ya want for nothing?", &mut out);
        assert_eq!(out.to_vec(), hex("750c783e6ab0b503eaa86e310a5db738"));
    }
}
