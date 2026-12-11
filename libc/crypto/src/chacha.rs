//! ChaCha20, Poly1305 and the ChaCha20-Poly1305 AEAD (RFC 8439).

fn quarter(s: &mut [u32; 16], a: usize, b: usize, c: usize, d: usize) {
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(16);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(12);
    s[a] = s[a].wrapping_add(s[b]);
    s[d] = (s[d] ^ s[a]).rotate_left(8);
    s[c] = s[c].wrapping_add(s[d]);
    s[b] = (s[b] ^ s[c]).rotate_left(7);
}

fn word(b: &[u8]) -> u32 {
    u32::from_le_bytes([b[0], b[1], b[2], b[3]])
}

/// One 64-byte ChaCha20 block for `key`, `counter` and `nonce`.
pub fn chacha20_block(key: &[u8; 32], counter: u32, nonce: &[u8; 12], out: &mut [u8; 64]) {
    let mut init = [0u32; 16];
    init[0] = 0x61707865;
    init[1] = 0x3320646e;
    init[2] = 0x79622d32;
    init[3] = 0x6b206574;
    for i in 0..8 {
        init[4 + i] = word(&key[i * 4..]);
    }
    init[12] = counter;
    for i in 0..3 {
        init[13 + i] = word(&nonce[i * 4..]);
    }
    let mut s = init;
    for _ in 0..10 {
        quarter(&mut s, 0, 4, 8, 12);
        quarter(&mut s, 1, 5, 9, 13);
        quarter(&mut s, 2, 6, 10, 14);
        quarter(&mut s, 3, 7, 11, 15);
        quarter(&mut s, 0, 5, 10, 15);
        quarter(&mut s, 1, 6, 11, 12);
        quarter(&mut s, 2, 7, 8, 13);
        quarter(&mut s, 3, 4, 9, 14);
    }
    for i in 0..16 {
        out[i * 4..i * 4 + 4].copy_from_slice(&s[i].wrapping_add(init[i]).to_le_bytes());
    }
}

/// XORs `data` with the ChaCha20 key stream starting at block `counter`.
pub fn chacha20_xor(key: &[u8; 32], mut counter: u32, nonce: &[u8; 12], data: &mut [u8]) {
    let mut stream = [0u8; 64];
    for chunk in data.chunks_mut(64) {
        chacha20_block(key, counter, nonce, &mut stream);
        for (d, k) in chunk.iter_mut().zip(stream.iter()) {
            *d ^= k;
        }
        counter = counter.wrapping_add(1);
    }
    crate::wipe(&mut stream);
}

/// Poly1305 one-time authenticator, with 26-bit limbs.
pub struct Poly1305 {
    r: [u32; 5],
    s: [u32; 4],
    h: [u32; 5],
    buf: [u8; 16],
    used: usize,
}

impl Poly1305 {
    pub fn new(key: &[u8; 32]) -> Self {
        // r is clamped: some bits of it must be zero (RFC 8439 2.5).
        let r = [
            word(&key[0..]) & 0x03ff_ffff,
            (word(&key[3..]) >> 2) & 0x03ff_ff03,
            (word(&key[6..]) >> 4) & 0x03ff_c0ff,
            (word(&key[9..]) >> 6) & 0x03f0_3fff,
            (word(&key[12..]) >> 8) & 0x000f_ffff,
        ];
        let s = [word(&key[16..]), word(&key[20..]), word(&key[24..]), word(&key[28..])];
        Poly1305 { r, s, h: [0; 5], buf: [0; 16], used: 0 }
    }

    /// Adds one 16-byte block; `hibit` is 1 << 24 for full blocks (the
    /// 2^128 bit) and 0 for the padded last block.
    fn block(&mut self, m: &[u8; 16], hibit: u32) {
        let [r0, r1, r2, r3, r4] = self.r.map(u64::from);
        let (s1, s2, s3, s4) = (r1 * 5, r2 * 5, r3 * 5, r4 * 5);
        let mut h0 = self.h[0] as u64 + (word(&m[0..]) & 0x03ff_ffff) as u64;
        let mut h1 = self.h[1] as u64 + ((word(&m[3..]) >> 2) & 0x03ff_ffff) as u64;
        let mut h2 = self.h[2] as u64 + ((word(&m[6..]) >> 4) & 0x03ff_ffff) as u64;
        let mut h3 = self.h[3] as u64 + ((word(&m[9..]) >> 6) & 0x03ff_ffff) as u64;
        let mut h4 = self.h[4] as u64 + ((word(&m[12..]) >> 8) | hibit) as u64;

        let d0 = h0 * r0 + h1 * s4 + h2 * s3 + h3 * s2 + h4 * s1;
        let mut d1 = h0 * r1 + h1 * r0 + h2 * s4 + h3 * s3 + h4 * s2;
        let mut d2 = h0 * r2 + h1 * r1 + h2 * r0 + h3 * s4 + h4 * s3;
        let mut d3 = h0 * r3 + h1 * r2 + h2 * r1 + h3 * r0 + h4 * s4;
        let mut d4 = h0 * r4 + h1 * r3 + h2 * r2 + h3 * r1 + h4 * r0;

        let mut c = d0 >> 26;
        h0 = d0 & 0x03ff_ffff;
        d1 += c;
        c = d1 >> 26;
        h1 = d1 & 0x03ff_ffff;
        d2 += c;
        c = d2 >> 26;
        h2 = d2 & 0x03ff_ffff;
        d3 += c;
        c = d3 >> 26;
        h3 = d3 & 0x03ff_ffff;
        d4 += c;
        c = d4 >> 26;
        h4 = d4 & 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;
        self.h = [h0 as u32, h1 as u32, h2 as u32, h3 as u32, h4 as u32];
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            let n = (16 - self.used).min(data.len());
            self.buf[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 16 {
                let b = self.buf;
                self.block(&b, 1 << 24);
                self.used = 0;
            }
        }
    }

    /// Pads the input with zeroes to a multiple of 16 bytes (as the AEAD
    /// construction requires between its parts).
    pub fn pad16(&mut self) {
        if self.used != 0 {
            let zeros = [0u8; 16];
            let n = 16 - self.used;
            self.update(&zeros[..n]);
        }
    }

    pub fn finish(mut self, tag: &mut [u8; 16]) {
        if self.used != 0 {
            let mut b = [0u8; 16];
            b[..self.used].copy_from_slice(&self.buf[..self.used]);
            b[self.used] = 1;
            self.block(&b, 0);
        }
        // Full carry.
        let [mut h0, mut h1, mut h2, mut h3, mut h4] = self.h;
        let mut c = h1 >> 26;
        h1 &= 0x03ff_ffff;
        h2 += c;
        c = h2 >> 26;
        h2 &= 0x03ff_ffff;
        h3 += c;
        c = h3 >> 26;
        h3 &= 0x03ff_ffff;
        h4 += c;
        c = h4 >> 26;
        h4 &= 0x03ff_ffff;
        h0 += c * 5;
        c = h0 >> 26;
        h0 &= 0x03ff_ffff;
        h1 += c;

        // g = h + 5 - 2^130; use g if it did not underflow.
        let mut g0 = h0.wrapping_add(5);
        c = g0 >> 26;
        g0 &= 0x03ff_ffff;
        let mut g1 = h1.wrapping_add(c);
        c = g1 >> 26;
        g1 &= 0x03ff_ffff;
        let mut g2 = h2.wrapping_add(c);
        c = g2 >> 26;
        g2 &= 0x03ff_ffff;
        let mut g3 = h3.wrapping_add(c);
        c = g3 >> 26;
        g3 &= 0x03ff_ffff;
        let g4 = h4.wrapping_add(c).wrapping_sub(1 << 26);
        // mask is all ones when g4 did not underflow (top bit clear).
        let mask = (g4 >> 31).wrapping_sub(1);
        h0 = (h0 & !mask) | (g0 & mask);
        h1 = (h1 & !mask) | (g1 & mask);
        h2 = (h2 & !mask) | (g2 & mask);
        h3 = (h3 & !mask) | (g3 & mask);
        h4 = (h4 & !mask) | (g4 & mask);

        // h mod 2^128, as four 32-bit words.
        let w0 = h0 | (h1 << 26);
        let w1 = (h1 >> 6) | (h2 << 20);
        let w2 = (h2 >> 12) | (h3 << 14);
        let w3 = (h3 >> 18) | (h4 << 8);

        // tag = (h + s) mod 2^128.
        let mut f = w0 as u64 + self.s[0] as u64;
        tag[0..4].copy_from_slice(&(f as u32).to_le_bytes());
        f = w1 as u64 + self.s[1] as u64 + (f >> 32);
        tag[4..8].copy_from_slice(&(f as u32).to_le_bytes());
        f = w2 as u64 + self.s[2] as u64 + (f >> 32);
        tag[8..12].copy_from_slice(&(f as u32).to_le_bytes());
        f = w3 as u64 + self.s[3] as u64 + (f >> 32);
        tag[12..16].copy_from_slice(&(f as u32).to_le_bytes());
    }
}

/// The Poly1305 key for a ChaCha20-Poly1305 message.
fn poly_key(key: &[u8; 32], nonce: &[u8; 12]) -> Poly1305 {
    let mut block = [0u8; 64];
    chacha20_block(key, 0, nonce, &mut block);
    let mut pk = [0u8; 32];
    pk.copy_from_slice(&block[..32]);
    let p = Poly1305::new(&pk);
    crate::wipe(&mut block);
    crate::wipe(&mut pk);
    p
}

fn aead_tag(mut p: Poly1305, aad: &[u8], ciphertext: &[u8], tag: &mut [u8; 16]) {
    p.update(aad);
    p.pad16();
    p.update(ciphertext);
    p.pad16();
    p.update(&(aad.len() as u64).to_le_bytes());
    p.update(&(ciphertext.len() as u64).to_le_bytes());
    p.finish(tag);
}

/// Encrypts `data` in place and returns the tag.
pub fn seal(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    let p = poly_key(key, nonce);
    chacha20_xor(key, 1, nonce, data);
    let mut tag = [0u8; 16];
    aead_tag(p, aad, data, &mut tag);
    tag
}

/// Checks the tag and decrypts `data` in place. On a bad tag the data is
/// left encrypted and `false` is returned.
pub fn open(key: &[u8; 32], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
    let p = poly_key(key, nonce);
    let mut expect = [0u8; 16];
    aead_tag(p, aad, data, &mut expect);
    if !crate::ct_eq(&expect, tag) {
        return false;
    }
    chacha20_xor(key, 1, nonce, data);
    true
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;
    use std::vec::Vec;

    fn arr<const N: usize>(v: &[u8]) -> [u8; N] {
        v.try_into().unwrap()
    }

    #[test]
    fn block_rfc8439_2_3_2() {
        let key: [u8; 32] = arr(&(0u8..32).collect::<Vec<_>>());
        let nonce: [u8; 12] = arr(&hex("000000090000004a00000000"));
        let mut out = [0u8; 64];
        chacha20_block(&key, 1, &nonce, &mut out);
        assert_eq!(
            out[..],
            hex("10f1e7e4d13b5915500fdd1fa32071c4c7d1f4c733c068030422aa9ac3d46c4e
                 d2826446079faa0914c2d705d98b02a2b5129cd1de164eb9cbd083e8a2503c4e")[..]
        );
    }

    #[test]
    fn poly1305_rfc8439_2_5_2() {
        let key: [u8; 32] =
            arr(&hex("85d6be7857556d337f4452fe42d506a80103808afb0db2fd4abff6af4149f51b"));
        let mut p = Poly1305::new(&key);
        p.update(b"Cryptographic Forum Research Group");
        let mut tag = [0u8; 16];
        p.finish(&mut tag);
        assert_eq!(tag[..], hex("a8061dc1305136c6c22b8baf0c0127a9")[..]);
    }

    #[test]
    fn poly1305_wraps() {
        // RFC 8439 A.3 test vector 5: h reaches exactly 2^130 - 5 + 1.
        let mut key = [0u8; 32];
        key[0] = 2;
        let mut p = Poly1305::new(&key);
        p.update(&[0xff; 16]);
        let mut tag = [0u8; 16];
        p.finish(&mut tag);
        assert_eq!(tag[..], hex("03000000000000000000000000000000")[..]);
        // Vector 6: s makes the sum wrap.
        let mut key = [0u8; 32];
        key[0] = 2;
        key[16..].copy_from_slice(&[0xff; 16]);
        let mut p = Poly1305::new(&key);
        p.update(&hex("02000000000000000000000000000000"));
        p.finish(&mut tag);
        assert_eq!(tag[..], hex("03000000000000000000000000000000")[..]);
    }

    #[test]
    fn aead_rfc8439_2_8_2() {
        let plain = b"Ladies and Gentlemen of the class of '99: If I could offer you only one tip for the future, sunscreen would be it.";
        let key: [u8; 32] =
            arr(&hex("808182838485868788898a8b8c8d8e8f909192939495969798999a9b9c9d9e9f"));
        let nonce: [u8; 12] = arr(&hex("070000004041424344454647"));
        let aad = hex("50515253c0c1c2c3c4c5c6c7");
        let mut data = plain.to_vec();
        let tag = seal(&key, &nonce, &aad, &mut data);
        assert_eq!(
            data[..],
            hex("d31a8d34648e60db7b86afbc53ef7ec2a4aded51296e08fea9e2b5a736ee62d6
                 3dbea45e8ca9671282fafb69da92728b1a71de0a9e060b2905d6a5b67ecd3b36
                 92ddbd7f2d778b8c9803aee328091b58fab324e4fad675945585808b4831d7bc
                 3ff4def08e4b7a9de576d26586cec64b6116")[..]
        );
        assert_eq!(tag[..], hex("1ae10b594f09e26a7e902ecbd0600691")[..]);
        assert!(open(&key, &nonce, &aad, &mut data, &tag));
        assert_eq!(&data[..], &plain[..]);
        let mut bad = tag;
        bad[0] ^= 1;
        assert!(!open(&key, &nonce, &aad, &mut data, &bad));
    }
}
