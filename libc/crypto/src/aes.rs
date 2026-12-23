//! AES (FIPS 197) with AES-GCM (NIST SP 800-38D), AES-CMAC (RFC 4493,
//! NIST SP 800-38B) and AES-CCM (RFC 3610, NIST SP 800-38C). GCM is used
//! by TLS; CMAC and CCM by SMB 3 signing and encryption. None of these
//! modes runs the inverse cipher; `decrypt_block` is there for CBC and ECB
//! (the Windows programs' `bcrypt`).
//!
//! No lookup tables indexed by secrets: the S-box is computed as the
//! inverse in GF(2^8) followed by the affine map, for all 16 bytes of the
//! state at once in the byte lanes of a `u128`; GHASH multiplies bit by
//! bit with masks. This is slower than table-driven AES but runs in time
//! independent of keys and data. ChaCha20-Poly1305 stays the preferred
//! suite; AES-GCM is for servers that do not offer it.

use crate::{ct_eq, wipe};

const ONES: u128 = 0x0101_0101_0101_0101_0101_0101_0101_0101;

/// Multiplies every byte lane by x in GF(2^8) (polynomial 0x11b).
fn xtime(a: u128) -> u128 {
    ((a & (ONES * 0x7f)) << 1) ^ (((a >> 7) & ONES) * 0x1b)
}

/// Multiplies the byte lanes of `a` and `b` in GF(2^8).
fn gf_mul(mut a: u128, b: u128) -> u128 {
    let mut r = 0;
    for i in 0..8 {
        r ^= a & (((b >> i) & ONES) * 0xff);
        a = xtime(a);
    }
    r
}

fn rotl_lanes(v: u128, k: u32) -> u128 {
    ((v << k) & (ONES * (0xffu128 << k & 0xff))) | ((v >> (8 - k)) & (ONES * (0xff >> (8 - k))))
}

/// The AES S-box on every byte lane: x^254 (the inverse, with 0 -> 0),
/// then the affine transformation.
fn sub_bytes(x: u128) -> u128 {
    let inv = gf_inv(x);
    inv ^ rotl_lanes(inv, 1)
        ^ rotl_lanes(inv, 2)
        ^ rotl_lanes(inv, 3)
        ^ rotl_lanes(inv, 4)
        ^ (ONES * 0x63)
}

/// The inverse S-box: the inverse affine transformation, then x^254.
fn inv_sub_bytes(x: u128) -> u128 {
    gf_inv(rotl_lanes(x, 1) ^ rotl_lanes(x, 3) ^ rotl_lanes(x, 6) ^ (ONES * 0x05))
}

/// x^254 on every byte lane: the multiplicative inverse, with 0 -> 0.
fn gf_inv(x: u128) -> u128 {
    let x2 = gf_mul(x, x);
    let x3 = gf_mul(x2, x);
    let x6 = gf_mul(x3, x3);
    let x12 = gf_mul(x6, x6);
    let x15 = gf_mul(x12, x3);
    let x30 = gf_mul(x15, x15);
    let x60 = gf_mul(x30, x30);
    let x120 = gf_mul(x60, x60);
    let x126 = gf_mul(x120, x6);
    let x127 = gf_mul(x126, x);
    gf_mul(x127, x127)
}

/// An expanded AES-128, AES-192 or AES-256 key.
pub struct Aes {
    /// Round keys as states (byte i of the block in lane i).
    round_keys: [u128; 15],
    rounds: usize,
}

impl Drop for Aes {
    fn drop(&mut self) {
        for k in self.round_keys.iter_mut() {
            // SAFETY: `k` is a valid, exclusive reference.
            unsafe { core::ptr::write_volatile(k, 0) };
        }
    }
}

impl Aes {
    /// Expands a 16-, 24- or 32-byte key. Panics on other lengths.
    pub fn new(key: &[u8]) -> Aes {
        let nk = key.len() / 4;
        assert!(matches!(key.len(), 16 | 24 | 32), "AES key must be 16, 24 or 32 bytes");
        let rounds = nk + 6;
        let mut w = [0u32; 60];
        for (i, c) in key.chunks(4).enumerate() {
            w[i] = u32::from_le_bytes([c[0], c[1], c[2], c[3]]);
        }
        let sub_word = |v: u32| sub_bytes(v as u128) as u32;
        let mut rcon = 1u32;
        for i in nk..4 * (rounds + 1) {
            let mut t = w[i - 1];
            if i % nk == 0 {
                // RotWord (bytes are little-endian in the word), SubWord, Rcon.
                t = sub_word(t.rotate_right(8)) ^ rcon;
                rcon = (rcon << 1) ^ (((rcon >> 7) & 1) * 0x11b);
            } else if nk > 6 && i % nk == 4 {
                t = sub_word(t);
            }
            w[i] = w[i - nk] ^ t;
        }
        let mut round_keys = [0u128; 15];
        for (r, rk) in round_keys.iter_mut().enumerate().take(rounds + 1) {
            for c in 0..4 {
                *rk |= (w[4 * r + c] as u128) << (32 * c);
            }
        }
        for v in w.iter_mut() {
            // SAFETY: `v` is a valid, exclusive reference.
            unsafe { core::ptr::write_volatile(v, 0) };
        }
        Aes { round_keys, rounds }
    }

    /// Round key `r`, for [`crate::xts`].
    pub(crate) fn round_key(&self, r: usize) -> [u8; 16] {
        self.round_keys[r].to_le_bytes()
    }

    /// Encrypts one block in place.
    pub fn encrypt_block(&self, block: &mut [u8; 16]) {
        let mut s = u128::from_le_bytes(*block) ^ self.round_keys[0];
        for r in 1..=self.rounds {
            s = shift_rows(sub_bytes(s));
            if r != self.rounds {
                s = mix_columns(s);
            }
            s ^= self.round_keys[r];
        }
        *block = s.to_le_bytes();
    }

    /// Decrypts one block in place (the inverse cipher, FIPS 197 section 5.3).
    pub fn decrypt_block(&self, block: &mut [u8; 16]) {
        let mut s = u128::from_le_bytes(*block) ^ self.round_keys[self.rounds];
        for r in (0..self.rounds).rev() {
            s = inv_sub_bytes(inv_shift_rows(s)) ^ self.round_keys[r];
            if r != 0 {
                s = inv_mix_columns(s);
            }
        }
        *block = s.to_le_bytes();
    }
}

/// The inverse of `shift_rows`: row r rotates right by r columns.
fn inv_shift_rows(s: u128) -> u128 {
    let row = |r: u32| (0xffu128 << (8 * r)) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    let mut out = s & row(0);
    for r in 1..4 {
        out |= (s & row(r)).rotate_left(32 * r);
    }
    out
}

/// Rotates the bytes inside each 32-bit column so that a_{i+k} is in lane i.
fn rot_col(v: u128, k: u32) -> u128 {
    let lo = (0xffff_ffffu128 >> (8 * k)) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    ((v >> (8 * k)) & lo) | ((v << (32 - 8 * k)) & !lo)
}

/// Each column becomes 14*a_i + 11*a_{i+1} + 13*a_{i+2} + 9*a_{i+3}.
fn inv_mix_columns(s: u128) -> u128 {
    gf_mul(s, ONES * 14)
        ^ gf_mul(rot_col(s, 1), ONES * 11)
        ^ gf_mul(rot_col(s, 2), ONES * 13)
        ^ gf_mul(rot_col(s, 3), ONES * 9)
}

/// Row r of the state (lanes r, r+4, r+8, r+12) rotates left by r columns.
fn shift_rows(s: u128) -> u128 {
    let row = |r: u32| (0xffu128 << (8 * r)) * 0x0000_0001_0000_0001_0000_0001_0000_0001;
    let mut out = s & row(0);
    for r in 1..4 {
        out |= (s & row(r)).rotate_right(32 * r);
    }
    out
}

/// Each column (a0, a1, a2, a3) becomes 2*a_i + 3*a_{i+1} + a_{i+2} + a_{i+3}.
fn mix_columns(s: u128) -> u128 {
    let a1 = rot_col(s, 1);
    xtime(s ^ a1) ^ a1 ^ rot_col(s, 2) ^ rot_col(s, 3)
}

/// GHASH (SP 800-38D section 6.4) over the hash key H.
struct Ghash {
    h: u128,
    y: u128,
}

impl Ghash {
    /// Multiplies `x` by H in GF(2^128) (bit 0 is the most significant
    /// bit of the first byte).
    fn mul(&self, x: u128) -> u128 {
        let mut z = 0u128;
        let mut v = self.h;
        for i in 0..128 {
            let bit = (x >> (127 - i)) & 1;
            z ^= v & bit.wrapping_neg();
            let carry = v & 1;
            v = (v >> 1) ^ (carry.wrapping_neg() & (0xe1u128 << 120));
        }
        z
    }

    /// Absorbs `data`, zero-padded to whole blocks.
    fn update(&mut self, data: &[u8]) {
        for chunk in data.chunks(16) {
            let mut block = [0u8; 16];
            block[..chunk.len()].copy_from_slice(chunk);
            self.y = self.mul(self.y ^ u128::from_be_bytes(block));
        }
    }
}

fn counter_block(nonce: &[u8; 12], counter: u32) -> [u8; 16] {
    let mut b = [0u8; 16];
    b[..12].copy_from_slice(nonce);
    b[12..].copy_from_slice(&counter.to_be_bytes());
    b
}

fn ctr_xor(aes: &Aes, nonce: &[u8; 12], data: &mut [u8]) {
    let mut counter = 2u32;
    for chunk in data.chunks_mut(16) {
        let mut ks = counter_block(nonce, counter);
        aes.encrypt_block(&mut ks);
        for (d, k) in chunk.iter_mut().zip(ks) {
            *d ^= k;
        }
        counter = counter.wrapping_add(1);
    }
}

fn tag(aes: &Aes, nonce: &[u8; 12], aad: &[u8], cipher: &[u8]) -> [u8; 16] {
    let mut h = [0u8; 16];
    aes.encrypt_block(&mut h);
    let mut g = Ghash { h: u128::from_be_bytes(h), y: 0 };
    wipe(&mut h);
    g.update(aad);
    g.update(cipher);
    let lens = ((aad.len() as u128 * 8) << 64) | (cipher.len() as u128 * 8);
    g.update(&lens.to_be_bytes());
    let mut j0 = counter_block(nonce, 1);
    aes.encrypt_block(&mut j0);
    (g.y ^ u128::from_be_bytes(j0)).to_be_bytes()
}

/// Encrypts `data` in place with AES-GCM (96-bit nonce) and returns the
/// tag. `key` is 16 or 32 bytes.
pub fn seal(key: &[u8], nonce: &[u8; 12], aad: &[u8], data: &mut [u8]) -> [u8; 16] {
    let aes = Aes::new(key);
    ctr_xor(&aes, nonce, data);
    tag(&aes, nonce, aad, data)
}

/// Checks the tag and decrypts `data` in place. Returns false, leaving
/// the ciphertext, when the tag is wrong.
pub fn open(key: &[u8], nonce: &[u8; 12], aad: &[u8], data: &mut [u8], expected: &[u8]) -> bool {
    let aes = Aes::new(key);
    // A tag may be cut to 12..16 bytes (SP 800-38D section 5.2.1.2).
    if !(12..=16).contains(&expected.len())
        || !ct_eq(&tag(&aes, nonce, aad, data)[..expected.len()], expected)
    {
        return false;
    }
    ctr_xor(&aes, nonce, data);
    true
}

/// Doubling in GF(2^128) for the CMAC subkeys.
fn double(b: &[u8; 16]) -> [u8; 16] {
    let mut out = [0u8; 16];
    let mut carry = 0;
    for i in (0..16).rev() {
        out[i] = b[i] << 1 | carry;
        carry = b[i] >> 7;
    }
    if carry != 0 {
        out[15] ^= 0x87;
    }
    out
}

/// AES-CMAC with incremental input.
pub struct Cmac {
    aes: Aes,
    state: [u8; 16],
    /// The last block seen, kept back until more data or the end.
    buf: [u8; 16],
    len: usize,
}

impl Cmac {
    pub fn new(key: &[u8; 16]) -> Cmac {
        Cmac { aes: Aes::new(key), state: [0; 16], buf: [0; 16], len: 0 }
    }

    pub fn update(&mut self, mut data: &[u8]) {
        while !data.is_empty() {
            if self.len == 16 {
                // More data follows, so the kept block is not the last.
                for (s, b) in self.state.iter_mut().zip(&self.buf) {
                    *s ^= b;
                }
                self.aes.encrypt_block(&mut self.state);
                self.len = 0;
            }
            let n = (16 - self.len).min(data.len());
            self.buf[self.len..self.len + n].copy_from_slice(&data[..n]);
            self.len += n;
            data = &data[n..];
        }
    }

    pub fn finish(mut self) -> [u8; 16] {
        let mut l = [0u8; 16];
        self.aes.encrypt_block(&mut l);
        let k1 = double(&l);
        let last = if self.len == 16 {
            k1
        } else {
            self.buf[self.len] = 0x80;
            self.buf[self.len + 1..].fill(0);
            double(&k1)
        };
        for (s, (b, l)) in self.state.iter_mut().zip(self.buf.iter().zip(&last)) {
            *s ^= b ^ l;
        }
        self.aes.encrypt_block(&mut self.state);
        self.state
    }

    /// The MAC of `data` in one call.
    pub fn mac(key: &[u8; 16], data: &[u8]) -> [u8; 16] {
        let mut c = Cmac::new(key);
        c.update(data);
        c.finish()
    }
}

/// CBC-MAC state for CCM: absorbs bytes block by block.
struct CbcMac<'a> {
    aes: &'a Aes,
    x: [u8; 16],
    fill: usize,
}

impl CbcMac<'_> {
    fn update(&mut self, data: &[u8]) {
        for &b in data {
            self.x[self.fill] ^= b;
            self.fill += 1;
            if self.fill == 16 {
                self.aes.encrypt_block(&mut self.x);
                self.fill = 0;
            }
        }
    }

    /// Zero padding up to the block boundary.
    fn pad(&mut self) {
        if self.fill != 0 {
            self.aes.encrypt_block(&mut self.x);
            self.fill = 0;
        }
    }
}

/// The CCM authentication value before it is encrypted (RFC 3610, 2.2).
fn ccm_mac(aes: &Aes, nonce: &[u8], aad: &[u8], plain: &[u8], tag_len: usize) -> [u8; 16] {
    let l = 15 - nonce.len();
    let mut b0 = [0u8; 16];
    b0[0] = (u8::from(!aad.is_empty()) << 6) | (((tag_len - 2) / 2) as u8) << 3 | (l as u8 - 1);
    b0[1..1 + nonce.len()].copy_from_slice(nonce);
    let len = (plain.len() as u64).to_be_bytes();
    b0[16 - l..].copy_from_slice(&len[8 - l..]);
    aes.encrypt_block(&mut b0);
    let mut mac = CbcMac { aes, x: b0, fill: 0 };
    if !aad.is_empty() {
        mac.update(&(aad.len() as u16).to_be_bytes());
        mac.update(aad);
        mac.pad();
    }
    mac.update(plain);
    mac.pad();
    mac.x
}

/// Applies the CCM key stream to `data` (counter blocks from 1) and
/// returns the block for counter 0, which masks the tag.
fn ccm_ctr(aes: &Aes, nonce: &[u8], data: &mut [u8]) -> [u8; 16] {
    let l = 15 - nonce.len();
    let block = |counter: u64| {
        let mut a = [0u8; 16];
        a[0] = l as u8 - 1;
        a[1..1 + nonce.len()].copy_from_slice(nonce);
        a[16 - l..].copy_from_slice(&counter.to_be_bytes()[8 - l..]);
        aes.encrypt_block(&mut a);
        a
    };
    for (i, chunk) in data.chunks_mut(16).enumerate() {
        let s = block(i as u64 + 1);
        for (d, k) in chunk.iter_mut().zip(&s) {
            *d ^= k;
        }
    }
    block(0)
}

/// AES-CCM (RFC 3610, NIST SP 800-38C): encrypts `data` in place and
/// writes the tag (4 to 16 bytes, even). The nonce is 7 to 13 bytes and
/// the associated data shorter than 0xff00 bytes.
pub fn ccm_seal(aes: &Aes, nonce: &[u8], aad: &[u8], data: &mut [u8], tag: &mut [u8]) {
    let mac = ccm_mac(aes, nonce, aad, data, tag.len());
    let s0 = ccm_ctr(aes, nonce, data);
    for (t, (m, s)) in tag.iter_mut().zip(mac.iter().zip(&s0)) {
        *t = m ^ s;
    }
}

/// Decrypts `data` in place and checks the tag. On a wrong tag the data
/// is wiped and the result is false.
pub fn ccm_open(aes: &Aes, nonce: &[u8], aad: &[u8], data: &mut [u8], tag: &[u8]) -> bool {
    let s0 = ccm_ctr(aes, nonce, data);
    let mac = ccm_mac(aes, nonce, aad, data, tag.len());
    let mut expected = [0u8; 16];
    for (e, (m, s)) in expected.iter_mut().zip(mac.iter().zip(&s0)) {
        *e = m ^ s;
    }
    let ok = tag.len() <= 16 && ct_eq(&expected[..tag.len()], tag);
    if !ok {
        wipe(data);
    }
    ok
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;
    use std::vec::Vec;

    fn block(key: &str, plain: &str) -> Vec<u8> {
        let mut b: [u8; 16] = hex(plain).try_into().unwrap();
        Aes::new(&hex(key)).encrypt_block(&mut b);
        b.to_vec()
    }

    #[test]
    fn fips197_decrypt() {
        // Appendix C.1, C.2 (AES-192) and C.3, in both directions.
        for (key, cipher) in [
            ("000102030405060708090a0b0c0d0e0f", "69c4e0d86a7b0430d8cdb78070b4c55a"),
            (
                "000102030405060708090a0b0c0d0e0f1011121314151617",
                "dda97ca4864cdfe06eaf70a0ec0d7191",
            ),
            (
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "8ea2b7ca516745bfeafc49904b496089",
            ),
        ] {
            assert_eq!(block(key, "00112233445566778899aabbccddeeff"), hex(cipher));
            let mut b: [u8; 16] = hex(cipher).try_into().unwrap();
            Aes::new(&hex(key)).decrypt_block(&mut b);
            assert_eq!(b.to_vec(), hex("00112233445566778899aabbccddeeff"));
        }
    }

    #[test]
    fn sbox_values() {
        // FIPS 197 figure 7: S(00) = 63, S(01) = 7c, S(53) = ed, S(ff) = 16.
        let s = sub_bytes(0xff53_0100);
        assert_eq!(s & 0xffff_ffff, 0x16ed_7c63);
    }

    #[test]
    fn fips197_blocks() {
        // Appendix C.1 and C.3.
        assert_eq!(
            block("000102030405060708090a0b0c0d0e0f", "00112233445566778899aabbccddeeff"),
            hex("69c4e0d86a7b0430d8cdb78070b4c55a")
        );
        assert_eq!(
            block(
                "000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f",
                "00112233445566778899aabbccddeeff"
            ),
            hex("8ea2b7ca516745bfeafc49904b496089")
        );
        // Appendix B.
        assert_eq!(
            block("2b7e151628aed2a6abf7158809cf4f3c", "3243f6a8885a308d313198a2e0370734"),
            hex("3925841d02dc09fbdc118597196a0b32")
        );
    }

    /// Test cases of the GCM specification (McGrew and Viega).
    #[test]
    fn gcm_vectors() {
        // Test case 1: empty everything.
        let t = seal(&[0; 16], &[0; 12], &[], &mut []);
        assert_eq!(t.to_vec(), hex("58e2fccefa7e3061367f1d57a4e7455a"));
        // Test case 2: one zero block.
        let mut d = [0u8; 16];
        let t = seal(&[0; 16], &[0; 12], &[], &mut d);
        assert_eq!(d.to_vec(), hex("0388dace60b6a392f328c2b971b2fe78"));
        assert_eq!(t.to_vec(), hex("ab6e47d42cec13bdf53a67b21257bddf"));
        // Test case 4: AAD and a partial last block.
        let key = hex("feffe9928665731c6d6a8f9467308308");
        let nonce: [u8; 12] = hex("cafebabefacedbaddecaf888").try_into().unwrap();
        let aad = hex("feedfacedeadbeeffeedfacedeadbeefabaddad2");
        let plain = hex("d9313225f88406e5a55909c5aff5269a86a7a9531534f7da2e4c303d8a318a72
             1c3c0c95956809532fcf0e2449a6b525b16aedf5aa0de657ba637b39");
        let mut d = plain.clone();
        let t = seal(&key, &nonce, &aad, &mut d);
        assert_eq!(
            d,
            hex("42831ec2217774244b7221b784d0d49ce3aa212f2c02a4e035c17e2329aca12e
                 21d514b25466931c7d8f6a5aac84aa051ba30b396a0aac973d58e091")
        );
        assert_eq!(t.to_vec(), hex("5bc94fbc3221a5db94fae95ae7121a47"));
        assert!(open(&key, &nonce, &aad, &mut d, &t));
        assert_eq!(d, plain);
        // A changed tag, AAD or ciphertext is refused.
        let mut c = plain.clone();
        let t = seal(&key, &nonce, &aad, &mut c);
        let mut bad = t;
        bad[0] ^= 1;
        assert!(!open(&key, &nonce, &aad, &mut c.clone(), &bad));
        assert!(!open(&key, &nonce, &aad[1..], &mut c.clone(), &t));
        c[3] ^= 0x80;
        assert!(!open(&key, &nonce, &aad, &mut c, &t));
    }

    #[test]
    fn gcm_aes256() {
        // Test case 14: 256-bit zero key, one zero block.
        let mut d = [0u8; 16];
        let t = seal(&[0; 32], &[0; 12], &[], &mut d);
        assert_eq!(d.to_vec(), hex("cea7403d4d606b6e074ec5d3baf39d18"));
        assert_eq!(t.to_vec(), hex("d0d1c8a799996bf0265b98b5d48ab919"));
    }
}

#[cfg(test)]
mod cmac_ccm_tests {
    use super::*;
    use crate::testutil::hex;

    fn arr(s: &str) -> [u8; 16] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn rfc3610_ccm_vector_1() {
        extern crate std;
        let aes = Aes::new(&arr("c0c1c2c3c4c5c6c7c8c9cacbcccdcecf"));
        let nonce = hex("00000003020100a0a1a2a3a4a5");
        let aad = hex("0001020304050607");
        let plain = hex("08090a0b0c0d0e0f101112131415161718191a1b1c1d1e");
        let mut data = plain.clone();
        let mut tag = [0u8; 8];
        ccm_seal(&aes, &nonce, &aad, &mut data, &mut tag);
        assert_eq!(data, hex("588c979a61c663d2f066d0c2c0f989806d5f6b61dac384"));
        assert_eq!(tag.to_vec(), hex("17e8d12cfdf926e0"));
        assert!(ccm_open(&aes, &nonce, &aad, &mut data, &tag));
        assert_eq!(data, plain);
        // A changed byte of the associated data fails the tag.
        ccm_seal(&aes, &nonce, &aad, &mut data, &mut tag);
        let mut bad = aad.clone();
        bad[0] ^= 1;
        assert!(!ccm_open(&aes, &nonce, &bad, &mut data, &tag));
        assert!(data.iter().all(|b| *b == 0));
    }

    #[test]
    fn ccm_smb_parameters() {
        // SMB 3: 11-byte nonce, 16-byte tag, 32 bytes of associated data.
        extern crate std;
        let aes = Aes::new(&arr("000102030405060708090a0b0c0d0e0f"));
        let (nonce, aad) = ([7u8; 11], [9u8; 32]);
        let plain: std::vec::Vec<u8> = (0..100u8).collect();
        let mut data = plain.clone();
        let mut tag = [0u8; 16];
        ccm_seal(&aes, &nonce, &aad, &mut data, &mut tag);
        assert_ne!(data, plain);
        tag[15] ^= 1;
        let mut copy = data.clone();
        assert!(!ccm_open(&aes, &nonce, &aad, &mut copy, &tag));
        tag[15] ^= 1;
        assert!(ccm_open(&aes, &nonce, &aad, &mut data, &tag));
        assert_eq!(data, plain);
    }

    #[test]
    fn rfc4493_cmac() {
        let key = arr("2b7e151628aed2a6abf7158809cf4f3c");
        let msg = hex("6bc1bee22e409f96e93d7e117393172a ae2d8a571e03ac9c9eb76fac45af8e51
             30c81c46a35ce411e5fbc1191a0a52ef f69f2445df4f9b17ad2b417be66c3710");
        assert_eq!(Cmac::mac(&key, &[]), arr("bb1d6929e95937287fa37d129b756746"));
        assert_eq!(Cmac::mac(&key, &msg[..16]), arr("070a16b46b4d4144f79bdd9dd04a287c"));
        assert_eq!(Cmac::mac(&key, &msg[..40]), arr("dfa66747de9ae63030ca32611497c827"));
        assert_eq!(Cmac::mac(&key, &msg), arr("51f0bebf7e3b9d92fc49741779363cfe"));
        // Fed in pieces.
        let mut c = Cmac::new(&key);
        for part in msg[..40].chunks(7) {
            c.update(part);
        }
        assert_eq!(c.finish(), arr("dfa66747de9ae63030ca32611497c827"));
    }
}
