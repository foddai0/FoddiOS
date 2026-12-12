//! SHA-256, SHA-384 and SHA-512 (FIPS 180-4), HMAC (RFC 2104), HKDF
//! (RFC 5869) and PBKDF2 (RFC 8018).

/// The largest digest of any supported hash, in bytes.
pub const MAX_OUT: usize = 64;

/// A hash function with incremental input.
pub trait Hash: Clone {
    /// Digest length in bytes.
    const OUT: usize;
    /// Block length in bytes (used by HMAC).
    const BLOCK: usize;
    fn new() -> Self;
    fn update(&mut self, data: &[u8]);
    /// Writes the digest into `out[..Self::OUT]`.
    fn finish(self, out: &mut [u8]);

    /// Hashes `data` in one call.
    fn digest(data: &[u8], out: &mut [u8]) {
        let mut h = Self::new();
        h.update(data);
        h.finish(out);
    }
}

// ---------------------------------------------------------------- SHA-256

const K256: [u32; 64] = [
    0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
    0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
    0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
    0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
    0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
    0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
    0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
    0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
];

/// SHA-256.
#[derive(Clone)]
pub struct Sha256 {
    state: [u32; 8],
    block: [u8; 64],
    used: usize,
    total: u64,
}

impl Sha256 {
    fn compress(state: &mut [u32; 8], block: &[u8]) {
        let mut w = [0u32; 64];
        for (i, word) in block.chunks_exact(4).enumerate() {
            w[i] = u32::from_be_bytes([word[0], word[1], word[2], word[3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ (!e & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K256[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }
}

impl Hash for Sha256 {
    const OUT: usize = 32;
    const BLOCK: usize = 64;

    fn new() -> Self {
        Sha256 {
            state: [
                0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
                0x5be0cd19,
            ],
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
                Self::compress(&mut self.state, &self.block);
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
        for (chunk, s) in out[..32].chunks_exact_mut(4).zip(self.state) {
            chunk.copy_from_slice(&s.to_be_bytes());
        }
    }
}

// ---------------------------------------------------------- SHA-384/512

const K512: [u64; 80] = [
    0x428a2f98d728ae22,
    0x7137449123ef65cd,
    0xb5c0fbcfec4d3b2f,
    0xe9b5dba58189dbbc,
    0x3956c25bf348b538,
    0x59f111f1b605d019,
    0x923f82a4af194f9b,
    0xab1c5ed5da6d8118,
    0xd807aa98a3030242,
    0x12835b0145706fbe,
    0x243185be4ee4b28c,
    0x550c7dc3d5ffb4e2,
    0x72be5d74f27b896f,
    0x80deb1fe3b1696b1,
    0x9bdc06a725c71235,
    0xc19bf174cf692694,
    0xe49b69c19ef14ad2,
    0xefbe4786384f25e3,
    0x0fc19dc68b8cd5b5,
    0x240ca1cc77ac9c65,
    0x2de92c6f592b0275,
    0x4a7484aa6ea6e483,
    0x5cb0a9dcbd41fbd4,
    0x76f988da831153b5,
    0x983e5152ee66dfab,
    0xa831c66d2db43210,
    0xb00327c898fb213f,
    0xbf597fc7beef0ee4,
    0xc6e00bf33da88fc2,
    0xd5a79147930aa725,
    0x06ca6351e003826f,
    0x142929670a0e6e70,
    0x27b70a8546d22ffc,
    0x2e1b21385c26c926,
    0x4d2c6dfc5ac42aed,
    0x53380d139d95b3df,
    0x650a73548baf63de,
    0x766a0abb3c77b2a8,
    0x81c2c92e47edaee6,
    0x92722c851482353b,
    0xa2bfe8a14cf10364,
    0xa81a664bbc423001,
    0xc24b8b70d0f89791,
    0xc76c51a30654be30,
    0xd192e819d6ef5218,
    0xd69906245565a910,
    0xf40e35855771202a,
    0x106aa07032bbd1b8,
    0x19a4c116b8d2d0c8,
    0x1e376c085141ab53,
    0x2748774cdf8eeb99,
    0x34b0bcb5e19b48a8,
    0x391c0cb3c5c95a63,
    0x4ed8aa4ae3418acb,
    0x5b9cca4f7763e373,
    0x682e6ff3d6b2b8a3,
    0x748f82ee5defb2fc,
    0x78a5636f43172f60,
    0x84c87814a1f0ab72,
    0x8cc702081a6439ec,
    0x90befffa23631e28,
    0xa4506cebde82bde9,
    0xbef9a3f7b2c67915,
    0xc67178f2e372532b,
    0xca273eceea26619c,
    0xd186b8c721c0c207,
    0xeada7dd6cde0eb1e,
    0xf57d4f7fee6ed178,
    0x06f067aa72176fba,
    0x0a637dc5a2c898a6,
    0x113f9804bef90dae,
    0x1b710b35131c471b,
    0x28db77f523047d84,
    0x32caab7b40c72493,
    0x3c9ebe0a15c9bebc,
    0x431d67c49c100d4c,
    0x4cc5d4becb3e42b6,
    0x597f299cfc657e2a,
    0x5fcb6fab3ad6faec,
    0x6c44198c4a475817,
];

/// The SHA-512 engine, shared by SHA-384 and SHA-512.
#[derive(Clone)]
struct Sha512Core {
    state: [u64; 8],
    block: [u8; 128],
    used: usize,
    total: u128,
}

impl Sha512Core {
    fn new(iv: [u64; 8]) -> Self {
        Sha512Core { state: iv, block: [0; 128], used: 0, total: 0 }
    }

    fn compress(state: &mut [u64; 8], block: &[u8]) {
        let mut w = [0u64; 80];
        for (i, word) in block.chunks_exact(8).enumerate() {
            let mut b = [0u8; 8];
            b.copy_from_slice(word);
            w[i] = u64::from_be_bytes(b);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut h] = *state;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ (!e & g);
            let t1 = h.wrapping_add(s1).wrapping_add(ch).wrapping_add(K512[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let t2 = s0.wrapping_add(maj);
            h = g;
            g = f;
            f = e;
            e = d.wrapping_add(t1);
            d = c;
            c = b;
            b = a;
            a = t1.wrapping_add(t2);
        }
        for (s, v) in state.iter_mut().zip([a, b, c, d, e, f, g, h]) {
            *s = s.wrapping_add(v);
        }
    }

    fn update(&mut self, mut data: &[u8]) {
        self.total += data.len() as u128;
        while !data.is_empty() {
            let n = (128 - self.used).min(data.len());
            self.block[self.used..self.used + n].copy_from_slice(&data[..n]);
            self.used += n;
            data = &data[n..];
            if self.used == 128 {
                Self::compress(&mut self.state, &self.block);
                self.used = 0;
            }
        }
    }

    fn finish(mut self, out: &mut [u8], len: usize) {
        let bits = self.total.wrapping_mul(8);
        self.update(&[0x80]);
        while self.used != 112 {
            self.update(&[0]);
        }
        self.update(&bits.to_be_bytes());
        let mut full = [0u8; 64];
        for (chunk, s) in full.chunks_exact_mut(8).zip(self.state) {
            chunk.copy_from_slice(&s.to_be_bytes());
        }
        out[..len].copy_from_slice(&full[..len]);
    }
}

/// SHA-512.
#[derive(Clone)]
pub struct Sha512(Sha512Core);

impl Hash for Sha512 {
    const OUT: usize = 64;
    const BLOCK: usize = 128;

    fn new() -> Self {
        Sha512(Sha512Core::new([
            0x6a09e667f3bcc908,
            0xbb67ae8584caa73b,
            0x3c6ef372fe94f82b,
            0xa54ff53a5f1d36f1,
            0x510e527fade682d1,
            0x9b05688c2b3e6c1f,
            0x1f83d9abfb41bd6b,
            0x5be0cd19137e2179,
        ]))
    }

    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    fn finish(self, out: &mut [u8]) {
        self.0.finish(out, 64);
    }
}

/// SHA-384.
#[derive(Clone)]
pub struct Sha384(Sha512Core);

impl Hash for Sha384 {
    const OUT: usize = 48;
    const BLOCK: usize = 128;

    fn new() -> Self {
        Sha384(Sha512Core::new([
            0xcbbb9d5dc1059ed8,
            0x629a292a367cd507,
            0x9159015a3070dd17,
            0x152fecd8f70e5939,
            0x67332667ffc00b31,
            0x8eb44a8768581511,
            0xdb0c2e0d64f98fa7,
            0x47b5481dbefa4fa4,
        ]))
    }

    fn update(&mut self, data: &[u8]) {
        self.0.update(data);
    }

    fn finish(self, out: &mut [u8]) {
        self.0.finish(out, 48);
    }
}

// ------------------------------------------------------------------ HMAC

/// HMAC over the hash `H`.
#[derive(Clone)]
pub struct Hmac<H: Hash> {
    inner: H,
    outer: H,
}

impl<H: Hash> Hmac<H> {
    pub fn new(key: &[u8]) -> Self {
        let mut k = [0u8; 128];
        if key.len() > H::BLOCK {
            H::digest(key, &mut k);
        } else {
            k[..key.len()].copy_from_slice(key);
        }
        let mut pad = [0u8; 128];
        let mut inner = H::new();
        for (p, b) in pad.iter_mut().zip(&k).take(H::BLOCK) {
            *p = b ^ 0x36;
        }
        inner.update(&pad[..H::BLOCK]);
        let mut outer = H::new();
        for (p, b) in pad.iter_mut().zip(&k).take(H::BLOCK) {
            *p = b ^ 0x5c;
        }
        outer.update(&pad[..H::BLOCK]);
        crate::wipe(&mut k);
        crate::wipe(&mut pad);
        Hmac { inner, outer }
    }

    pub fn update(&mut self, data: &[u8]) {
        self.inner.update(data);
    }

    /// Writes the tag into `out[..H::OUT]`.
    pub fn finish(self, out: &mut [u8]) {
        let mut ih = [0u8; MAX_OUT];
        self.inner.finish(&mut ih);
        let mut outer = self.outer;
        outer.update(&ih[..H::OUT]);
        outer.finish(out);
    }

    /// HMAC of `data` under `key`, in one call.
    pub fn mac(key: &[u8], data: &[u8], out: &mut [u8]) {
        let mut h = Self::new(key);
        h.update(data);
        h.finish(out);
    }
}

// ------------------------------------------------------------------ HKDF

/// HKDF-Extract: `prk = HMAC(salt, ikm)`, written to `prk[..H::OUT]`.
pub fn hkdf_extract<H: Hash>(salt: &[u8], ikm: &[u8], prk: &mut [u8]) {
    Hmac::<H>::mac(salt, ikm, prk);
}

/// HKDF-Expand: fills `out` (at most 255 * `H::OUT` bytes) from `prk` and
/// `info`. `info` is given in parts that are concatenated, so callers can
/// build TLS labels without a buffer.
pub fn hkdf_expand<H: Hash>(prk: &[u8], info: &[&[u8]], out: &mut [u8]) {
    let mut t = [0u8; MAX_OUT];
    let mut t_len = 0;
    let mut counter = 1u8;
    let mut done = 0;
    while done < out.len() {
        let mut h = Hmac::<H>::new(prk);
        h.update(&t[..t_len]);
        for part in info {
            h.update(part);
        }
        h.update(&[counter]);
        h.finish(&mut t);
        t_len = H::OUT;
        let n = (out.len() - done).min(H::OUT);
        out[done..done + n].copy_from_slice(&t[..n]);
        done += n;
        counter = counter.wrapping_add(1);
    }
    crate::wipe(&mut t);
}

// ---------------------------------------------------------------- PBKDF2

/// PBKDF2 with HMAC over `H` (RFC 8018 section 5.2): fills `out` from the
/// password, the salt and the iteration count. Used to store passwords.
pub fn pbkdf2<H: Hash>(password: &[u8], salt: &[u8], iterations: u32, out: &mut [u8]) {
    let keyed = Hmac::<H>::new(password);
    for (block, chunk) in (1u32..).zip(out.chunks_mut(H::OUT)) {
        let mut mac = keyed.clone();
        mac.update(salt);
        mac.update(&block.to_be_bytes());
        let mut u = [0u8; MAX_OUT];
        mac.finish(&mut u);
        let mut t = u;
        for _ in 1..iterations {
            let mut mac = keyed.clone();
            mac.update(&u[..H::OUT]);
            mac.finish(&mut u);
            for (a, b) in t.iter_mut().zip(&u).take(H::OUT) {
                *a ^= b;
            }
        }
        chunk.copy_from_slice(&t[..chunk.len()]);
        crate::wipe(&mut u);
        crate::wipe(&mut t);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;

    #[test]
    fn pbkdf2_sha256_vectors() {
        // Published PBKDF2-HMAC-SHA256 vectors (the RFC 6070 inputs).
        let mut out = [0u8; 32];
        pbkdf2::<Sha256>(b"password", b"salt", 1, &mut out);
        assert_eq!(
            out.to_vec(),
            hex("120fb6cffcf8b32c43e7225256c4f837a86548c92ccc35480805987cb70be17b")
        );
        pbkdf2::<Sha256>(b"password", b"salt", 4096, &mut out);
        assert_eq!(
            out.to_vec(),
            hex("c5e478d59288c841aa530db6845c4c8d962893a001ce4e11a4963873aa98134a")
        );
        let mut long = [0u8; 40];
        pbkdf2::<Sha256>(
            b"passwordPASSWORDpassword",
            b"saltSALTsaltSALTsaltSALTsaltSALTsalt",
            4096,
            &mut long,
        );
        assert_eq!(
            long.to_vec(),
            hex("348c89dbcbd32b2f32d814b8116e84cf2b17347ebc1800181c4e2a1fb8dd53e1c635518c7dac47e9")
        );
    }

    fn h<H: Hash>(data: &[u8]) -> [u8; 64] {
        let mut out = [0u8; 64];
        H::digest(data, &mut out);
        out
    }

    #[test]
    fn sha256_vectors() {
        assert_eq!(
            h::<Sha256>(b"abc")[..32],
            hex("ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad")[..]
        );
        assert_eq!(
            h::<Sha256>(b"")[..32],
            hex("e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")[..]
        );
        assert_eq!(
            h::<Sha256>(b"abcdbcdecdefdefgefghfghighijhijkijkljklmklmnlmnomnopnopq")[..32],
            hex("248d6a61d20638b8e5c026930c3e6039a33ce45964ff2167f6ecedd419db06c1")[..]
        );
        // One million 'a', fed in uneven pieces.
        let mut s = Sha256::new();
        let chunk = [b'a'; 997];
        let mut left = 1_000_000;
        while left > 0 {
            let n = left.min(chunk.len());
            s.update(&chunk[..n]);
            left -= n;
        }
        let mut out = [0u8; 32];
        s.finish(&mut out);
        assert_eq!(
            out[..],
            hex("cdc76e5c9914fb9281a1c7e284d73e67f1809a48a497200e046d39ccc7112cd0")[..]
        );
    }

    #[test]
    fn sha512_vectors() {
        assert_eq!(
            h::<Sha512>(b"abc")[..],
            hex("ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a
                 2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f")[..]
        );
        assert_eq!(
            h::<Sha384>(b"abc")[..48],
            hex("cb00753f45a35e8bb5a03d699ac65007272c32ab0eded1631a8b605a43ff5bed
                 8086072ba1e7cc2358baeca134c825a7")[..]
        );
        assert_eq!(
            h::<Sha384>(b"")[..48],
            hex("38b060a751ac96384cd9327eb1b1e36a21fdb71114be07434c0cc7bf63f6e1da
                 274edebfe76f65fbd51ad2f14898b95b")[..]
        );
        let two_blocks = b"abcdefghbcdefghicdefghijdefghijkefghijklfghijklmghijklmnhijklmnoijklmnopjklmnopqklmnopqrlmnopqrsmnopqrstnopqrstu";
        assert_eq!(
            h::<Sha512>(two_blocks)[..],
            hex("8e959b75dae313da8cf4f72814fc143f8f7779c6eb9f7fa17299aeadb6889018
                 501d289e4900f7e4331b99dec4b5433ac7d329eeb6dd26545e96e55b874be909")[..]
        );
    }

    #[test]
    fn hmac_rfc4231() {
        // Test case 1.
        let key = [0x0bu8; 20];
        let mut out = [0u8; 64];
        Hmac::<Sha256>::mac(&key, b"Hi There", &mut out);
        assert_eq!(
            out[..32],
            hex("b0344c61d8db38535ca8afceaf0bf12b881dc200c9833da726e9376c2e32cff7")[..]
        );
        Hmac::<Sha384>::mac(&key, b"Hi There", &mut out);
        assert_eq!(
            out[..48],
            hex("afd03944d84895626b0825f4ab46907f15f9dadbe4101ec682aa034c7cebc59c
                 faea9ea9076ede7f4af152e8b2fa9cb6")[..]
        );
        // Test case 6: key longer than the block.
        let key = [0xaau8; 131];
        Hmac::<Sha256>::mac(
            &key,
            b"Test Using Larger Than Block-Size Key - Hash Key First",
            &mut out,
        );
        assert_eq!(
            out[..32],
            hex("60e431591ee0b67f0d8a26aacbf5b77f8e0bc6213728c5140546040f0ee37f54")[..]
        );
    }

    #[test]
    fn hkdf_rfc5869() {
        let ikm = [0x0bu8; 22];
        let salt = hex("000102030405060708090a0b0c");
        let info = hex("f0f1f2f3f4f5f6f7f8f9");
        let mut prk = [0u8; 32];
        hkdf_extract::<Sha256>(&salt, &ikm, &mut prk);
        assert_eq!(
            prk[..],
            hex("077709362c2e32df0ddc3f0dc47bba6390b6c73bb50f9c3122ec844ad7c2b3e5")[..]
        );
        let mut okm = [0u8; 42];
        hkdf_expand::<Sha256>(&prk, &[&info[..3], &info[3..]], &mut okm);
        assert_eq!(
            okm[..],
            hex(
                "3cb25f25faacd57a90434f64d0362f2a2d2d0a90cf1a5a4c5db02d56ecc4c5bf34007208d5b887185865"
            )[..]
        );
    }
}
