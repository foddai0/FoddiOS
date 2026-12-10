//! Signature verification: RSA PKCS#1 v1.5 and PSS (RFC 8017) and ECDSA
//! over P-256 and P-384 (FIPS 186-5). Public data only.

use crate::bignum::{self, Mont};
use crate::hash::{Hash, MAX_OUT, Sha256, Sha384, Sha512};

/// The hash a signature scheme uses.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum HashAlg {
    Sha256,
    Sha384,
    Sha512,
}

impl HashAlg {
    pub fn output_len(self) -> usize {
        match self {
            HashAlg::Sha256 => 32,
            HashAlg::Sha384 => 48,
            HashAlg::Sha512 => 64,
        }
    }

    /// Hashes the concatenation of `parts` into `out`, returning the length.
    pub fn digest(self, parts: &[&[u8]], out: &mut [u8; MAX_OUT]) -> usize {
        fn run<H: Hash>(parts: &[&[u8]], out: &mut [u8]) {
            let mut h = H::new();
            for p in parts {
                h.update(p);
            }
            h.finish(out);
        }
        match self {
            HashAlg::Sha256 => run::<Sha256>(parts, out),
            HashAlg::Sha384 => run::<Sha384>(parts, out),
            HashAlg::Sha512 => run::<Sha512>(parts, out),
        }
        self.output_len()
    }

    /// DER prefix of the DigestInfo structure for PKCS#1 v1.5.
    fn digest_info(self) -> &'static [u8] {
        match self {
            HashAlg::Sha256 => &[
                0x30, 0x31, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x01, 0x05, 0x00, 0x04, 0x20,
            ],
            HashAlg::Sha384 => &[
                0x30, 0x41, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x02, 0x05, 0x00, 0x04, 0x30,
            ],
            HashAlg::Sha512 => &[
                0x30, 0x51, 0x30, 0x0d, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02,
                0x03, 0x05, 0x00, 0x04, 0x40,
            ],
        }
    }
}

// ------------------------------------------------------------------- RSA

/// Largest RSA modulus: 4096 bits.
const RSA_LIMBS: usize = 64;
const RSA_MAX: usize = RSA_LIMBS * 8;

/// RSA public operation: s^e mod n, written big-endian into `out` (the
/// modulus length). `None` when the inputs are malformed.
fn rsa_public(
    modulus: &[u8],
    exponent: &[u8],
    sig: &[u8],
    out: &mut [u8; RSA_MAX],
) -> Option<usize> {
    let ctx = Mont::<RSA_LIMBS>::new(modulus)?;
    let k = bignum::bits(&ctx.m).div_ceil(8);
    if k < 256 || sig.len() != k || exponent.is_empty() || exponent.len() > 8 {
        // RSA keys below 2048 bits are refused.
        return None;
    }
    let s = bignum::from_be::<RSA_LIMBS>(sig)?;
    if bignum::ge(&s, &ctx.m, ctx.n) {
        return None;
    }
    let m = ctx.from_mont(&ctx.pow(&ctx.to_mont(&s), exponent));
    bignum::to_be(&m, &mut out[..k]);
    Some(k)
}

/// RSASSA-PKCS1-v1_5 verification of `msg` (hashed here).
pub fn rsa_pkcs1_verify(
    modulus: &[u8],
    exponent: &[u8],
    hash: HashAlg,
    msg: &[u8],
    sig: &[u8],
) -> bool {
    let mut em = [0u8; RSA_MAX];
    let Some(k) = rsa_public(modulus, exponent, sig, &mut em) else {
        return false;
    };
    let mut digest = [0u8; MAX_OUT];
    let hlen = hash.digest(&[msg], &mut digest);
    let info = hash.digest_info();
    let tlen = info.len() + hlen;
    if k < tlen + 11 {
        return false;
    }
    let em = &em[..k];
    let pad_end = k - tlen - 1;
    em[0] == 0
        && em[1] == 1
        && em[2..pad_end].iter().all(|&b| b == 0xff)
        && em[pad_end] == 0
        && &em[pad_end + 1..pad_end + 1 + info.len()] == info
        && em[k - hlen..] == digest[..hlen]
}

/// RSASSA-PSS verification with MGF1 over the same hash and a salt as long
/// as the hash (as TLS 1.3 requires).
pub fn rsa_pss_verify(
    modulus: &[u8],
    exponent: &[u8],
    hash: HashAlg,
    msg: &[u8],
    sig: &[u8],
) -> bool {
    let mut em_buf = [0u8; RSA_MAX];
    let Some(k) = rsa_public(modulus, exponent, sig, &mut em_buf) else {
        return false;
    };
    let mod_bits = {
        let m = bignum::from_be::<RSA_LIMBS>(modulus).unwrap_or([0; RSA_LIMBS]);
        bignum::bits(&m)
    };
    let em_bits = mod_bits - 1;
    let em_len = em_bits.div_ceil(8);
    // When em_bits is a multiple of 8 the encoded message is one byte
    // shorter than the modulus and the first byte must be zero.
    let em = if em_len < k {
        if em_buf[0] != 0 {
            return false;
        }
        &mut em_buf[1..k]
    } else {
        &mut em_buf[..k]
    };
    let hlen = hash.output_len();
    let slen = hlen;
    if em_len < hlen + slen + 2 || em[em_len - 1] != 0xbc {
        return false;
    }
    let db_len = em_len - hlen - 1;
    let mut h = [0u8; MAX_OUT];
    h[..hlen].copy_from_slice(&em[db_len..db_len + hlen]);
    let top_bits = 8 * em_len - em_bits;
    if top_bits > 0 && em[0] >> (8 - top_bits) != 0 {
        return false;
    }
    // DB = maskedDB xor MGF1(H, db_len).
    let mut counter = 0u32;
    let mut done = 0;
    while done < db_len {
        let mut block = [0u8; MAX_OUT];
        hash.digest(&[&h[..hlen], &counter.to_be_bytes()], &mut block);
        let n = (db_len - done).min(hlen);
        for i in 0..n {
            em[done + i] ^= block[i];
        }
        done += n;
        counter += 1;
    }
    if top_bits > 0 {
        em[0] &= 0xff >> top_bits;
    }
    let ps_len = em_len - hlen - slen - 2;
    if em[..ps_len].iter().any(|&b| b != 0) || em[ps_len] != 1 {
        return false;
    }
    let salt = &em[ps_len + 1..db_len];
    let mut m_hash = [0u8; MAX_OUT];
    hash.digest(&[msg], &mut m_hash);
    let mut expect = [0u8; MAX_OUT];
    hash.digest(&[&[0u8; 8], &m_hash[..hlen], salt], &mut expect);
    expect[..hlen] == h[..hlen]
}

// ----------------------------------------------------------------- ECDSA

/// A short Weierstrass curve y^2 = x^3 - 3x + b over a prime field.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Curve {
    P256,
    P384,
}

struct CurveParams {
    p: &'static [u8],
    n: &'static [u8],
    b: &'static [u8],
    gx: &'static [u8],
    gy: &'static [u8],
}

const P256: CurveParams = CurveParams {
    p: &hex32(b"ffffffff00000001000000000000000000000000ffffffffffffffffffffffff"),
    n: &hex32(b"ffffffff00000000ffffffffffffffffbce6faada7179e84f3b9cac2fc632551"),
    b: &hex32(b"5ac635d8aa3a93e7b3ebbd55769886bc651d06b0cc53b0f63bce3c3e27d2604b"),
    gx: &hex32(b"6b17d1f2e12c4247f8bce6e563a440f277037d812deb33a0f4a13945d898c296"),
    gy: &hex32(b"4fe342e2fe1a7f9b8ee7eb4a7c0f9e162bce33576b315ececbb6406837bf51f5"),
};

const P384: CurveParams = CurveParams {
    p: &hex48(b"fffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffffeffffffff0000000000000000ffffffff"),
    n: &hex48(b"ffffffffffffffffffffffffffffffffffffffffffffffffc7634d81f4372ddf581a0db248b0a77aecec196accc52973"),
    b: &hex48(b"b3312fa7e23ee7e4988e056be3f82d19181d9c6efe8141120314088f5013875ac656398d8a2ed19d2a85c8edd3ec2aef"),
    gx: &hex48(b"aa87ca22be8b05378eb1c71ef320ad746e1d3b628ba79b9859f741e082542a385502f25dbf55296c3a545e3872760ab7"),
    gy: &hex48(b"3617de4a96262c6f5d9e98bf9292dc29f8f41dbd289a147ce9da3113b5f0b8c00a60b1ce1d7e819d7a431d7c90ea0e5f"),
};

const fn nibble(c: u8) -> u8 {
    match c {
        b'0'..=b'9' => c - b'0',
        b'a'..=b'f' => c - b'a' + 10,
        _ => panic!("bad hex digit"),
    }
}

const fn hex_n<const N: usize>(s: &[u8]) -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = nibble(s[2 * i]) << 4 | nibble(s[2 * i + 1]);
        i += 1;
    }
    out
}

const fn hex32(s: &[u8]) -> [u8; 32] {
    hex_n::<32>(s)
}

const fn hex48(s: &[u8]) -> [u8; 48] {
    hex_n::<48>(s)
}

const EC_LIMBS: usize = 6;
type Fe = [u64; EC_LIMBS];

/// A point in Jacobian coordinates (X/Z^2, Y/Z^3), Montgomery form;
/// Z = 0 is the point at infinity.
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
}

struct Ec {
    f: Mont<EC_LIMBS>,
    b: Fe,
}

impl Ec {
    fn infinity(&self) -> Point {
        Point { x: self.f.one, y: self.f.one, z: [0; EC_LIMBS] }
    }

    fn is_inf(&self, p: &Point) -> bool {
        bignum::is_zero(&p.z, self.f.n)
    }

    /// Point doubling for a = -3.
    fn double(&self, p: &Point) -> Point {
        let f = &self.f;
        if self.is_inf(p) || bignum::is_zero(&p.y, f.n) {
            return self.infinity();
        }
        let zz = f.mul(&p.z, &p.z);
        // M = 3 (X - Z^2)(X + Z^2)
        let t = f.mul(&f.sub(&p.x, &zz), &f.add(&p.x, &zz));
        let m = f.add(&f.add(&t, &t), &t);
        let yy = f.mul(&p.y, &p.y);
        // S = 4 X Y^2
        let s = f.mul(&p.x, &yy);
        let s = f.add(&s, &s);
        let s = f.add(&s, &s);
        let x3 = f.sub(&f.mul(&m, &m), &f.add(&s, &s));
        // Y3 = M (S - X3) - 8 Y^4
        let y4 = f.mul(&yy, &yy);
        let y4_2 = f.add(&y4, &y4);
        let y4_4 = f.add(&y4_2, &y4_2);
        let y4_8 = f.add(&y4_4, &y4_4);
        let y3 = f.sub(&f.mul(&m, &f.sub(&s, &x3)), &y4_8);
        let yz = f.mul(&p.y, &p.z);
        let z3 = f.add(&yz, &yz);
        Point { x: x3, y: y3, z: z3 }
    }

    fn add(&self, p: &Point, q: &Point) -> Point {
        let f = &self.f;
        if self.is_inf(p) {
            return *q;
        }
        if self.is_inf(q) {
            return *p;
        }
        let z1z1 = f.mul(&p.z, &p.z);
        let z2z2 = f.mul(&q.z, &q.z);
        let u1 = f.mul(&p.x, &z2z2);
        let u2 = f.mul(&q.x, &z1z1);
        let s1 = f.mul(&p.y, &f.mul(&q.z, &z2z2));
        let s2 = f.mul(&q.y, &f.mul(&p.z, &z1z1));
        let h = f.sub(&u2, &u1);
        let r = f.sub(&s2, &s1);
        if bignum::is_zero(&h, f.n) {
            return if bignum::is_zero(&r, f.n) { self.double(p) } else { self.infinity() };
        }
        let hh = f.mul(&h, &h);
        let hhh = f.mul(&h, &hh);
        let v = f.mul(&u1, &hh);
        // X3 = R^2 - H^3 - 2 V
        let x3 = f.sub(&f.sub(&f.mul(&r, &r), &hhh), &f.add(&v, &v));
        // Y3 = R (V - X3) - S1 H^3
        let y3 = f.sub(&f.mul(&r, &f.sub(&v, &x3)), &f.mul(&s1, &hhh));
        let z3 = f.mul(&f.mul(&p.z, &q.z), &h);
        Point { x: x3, y: y3, z: z3 }
    }

    /// u1 G + u2 Q, scanning both scalars together (Shamir's trick).
    fn double_mul(&self, u1: &Fe, g: &Point, u2: &Fe, q: &Point) -> Point {
        let gq = self.add(g, q);
        let mut r = self.infinity();
        let top = bignum::bits(u1).max(bignum::bits(u2));
        for i in (0..top).rev() {
            r = self.double(&r);
            let b1 = (u1[i / 64] >> (i % 64)) & 1;
            let b2 = (u2[i / 64] >> (i % 64)) & 1;
            match (b1, b2) {
                (1, 1) => r = self.add(&r, &gq),
                (1, 0) => r = self.add(&r, g),
                (0, 1) => r = self.add(&r, q),
                _ => {}
            }
        }
        r
    }

    /// Whether the affine point (x, y), in Montgomery form, is on the curve.
    fn on_curve(&self, x: &Fe, y: &Fe) -> bool {
        let f = &self.f;
        let x3 = f.mul(&f.mul(x, x), x);
        let three_x = f.add(&f.add(x, x), x);
        let rhs = f.add(&f.sub(&x3, &three_x), &self.b);
        f.mul(y, y) == rhs
    }
}

/// ECDSA verification. `public` is the uncompressed point (0x04 || X ||
/// Y), `sig` the DER `ECDSA-Sig-Value` (SEQUENCE of two INTEGERs), and
/// `hash` the hash used over `msg`.
pub fn ecdsa_verify(curve: Curve, public: &[u8], hash: HashAlg, msg: &[u8], sig: &[u8]) -> bool {
    let Some((r, s)) = parse_ecdsa_sig(sig) else {
        return false;
    };
    let mut digest = [0u8; MAX_OUT];
    let hlen = hash.digest(&[msg], &mut digest);
    ecdsa_verify_digest(curve, public, &digest[..hlen], r, s)
}

/// Splits a DER ECDSA signature into its two integers (big-endian).
fn parse_ecdsa_sig(sig: &[u8]) -> Option<(&[u8], &[u8])> {
    fn int(b: &[u8]) -> Option<(&[u8], &[u8])> {
        if b.len() < 2 || b[0] != 0x02 || b[1] as usize > b.len() - 2 || b[1] >= 0x80 {
            return None;
        }
        let len = b[1] as usize;
        Some((&b[2..2 + len], &b[2 + len..]))
    }
    if sig.len() < 2 || sig[0] != 0x30 {
        return None;
    }
    let (body, rest) = if sig[1] < 0x80 {
        (sig.get(2..2 + sig[1] as usize)?, sig.get(2 + sig[1] as usize..)?)
    } else if sig[1] == 0x81 {
        let len = *sig.get(2)? as usize;
        (sig.get(3..3 + len)?, sig.get(3 + len..)?)
    } else {
        return None;
    };
    if !rest.is_empty() {
        return None;
    }
    let (r, body) = int(body)?;
    let (s, body) = int(body)?;
    if !body.is_empty() {
        return None;
    }
    Some((r, s))
}

/// ECDSA verification over a precomputed digest.
pub fn ecdsa_verify_digest(curve: Curve, public: &[u8], digest: &[u8], r: &[u8], s: &[u8]) -> bool {
    let params = match curve {
        Curve::P256 => &P256,
        Curve::P384 => &P384,
    };
    let size = params.p.len();
    if public.len() != 1 + 2 * size || public[0] != 4 {
        return false;
    }
    let (Some(f), Some(nm)) = (Mont::<EC_LIMBS>::new(params.p), Mont::<EC_LIMBS>::new(params.n))
    else {
        return false;
    };
    let order = nm.m;
    // r and s must be in [1, n - 1].
    let (Some(r), Some(s)) = (bignum::from_be::<EC_LIMBS>(r), bignum::from_be::<EC_LIMBS>(s))
    else {
        return false;
    };
    for v in [&r, &s] {
        if bignum::is_zero(v, nm.n) || bignum::ge(v, &order, nm.n) || bignum::bits(v) > 64 * nm.n {
            return false;
        }
    }
    // e: the leftmost bits of the digest, as many as the order has.
    let n_bits = bignum::bits(&order);
    let take = digest.len().min(n_bits.div_ceil(8));
    let Some(mut e) = bignum::from_be::<EC_LIMBS>(&digest[..take]) else {
        return false;
    };
    if take * 8 > n_bits {
        let shift = take * 8 - n_bits;
        for i in 0..EC_LIMBS {
            let hi = if i + 1 < EC_LIMBS { e[i + 1] << (64 - shift) } else { 0 };
            e[i] = (e[i] >> shift) | hi;
        }
    }
    let e = nm.reduce_once(&e);

    let ec =
        Ec { b: f.to_mont(&bignum::from_be::<EC_LIMBS>(params.b).unwrap_or([0; EC_LIMBS])), f };
    let (Some(qx), Some(qy)) = (
        bignum::from_be::<EC_LIMBS>(&public[1..1 + size]),
        bignum::from_be::<EC_LIMBS>(&public[1 + size..]),
    ) else {
        return false;
    };
    if bignum::ge(&qx, &ec.f.m, ec.f.n) || bignum::ge(&qy, &ec.f.m, ec.f.n) {
        return false;
    }
    let q = Point { x: ec.f.to_mont(&qx), y: ec.f.to_mont(&qy), z: ec.f.one };
    if !ec.on_curve(&q.x, &q.y) {
        return false;
    }
    let gx = bignum::from_be::<EC_LIMBS>(params.gx).unwrap_or([0; EC_LIMBS]);
    let gy = bignum::from_be::<EC_LIMBS>(params.gy).unwrap_or([0; EC_LIMBS]);
    let g = Point { x: ec.f.to_mont(&gx), y: ec.f.to_mont(&gy), z: ec.f.one };

    // w = s^-1, u1 = e w, u2 = r w (mod n).
    let w = nm.invert(&nm.to_mont(&s));
    let u1 = nm.from_mont(&nm.mul(&nm.to_mont(&e), &w));
    let u2 = nm.from_mont(&nm.mul(&nm.to_mont(&r), &w));
    let p = ec.double_mul(&u1, &g, &u2, &q);
    if ec.is_inf(&p) {
        return false;
    }
    // Affine x = X / Z^2, then compare x mod n with r.
    let zinv = ec.f.invert(&p.z);
    let x = ec.f.from_mont(&ec.f.mul(&p.x, &ec.f.mul(&zinv, &zinv)));
    nm.reduce_once(&x) == r
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;
    use std::process::Command;
    use std::vec::Vec;

    /// Signs with Python's `cryptography` package (test vectors only; the
    /// tests are skipped when it is missing).
    fn python(script: &str) -> Option<Vec<Vec<u8>>> {
        let out = Command::new("python3").arg("-c").arg(script).output().ok()?;
        if !out.status.success() {
            return None;
        }
        let text = std::string::String::from_utf8(out.stdout).ok()?;
        Some(text.lines().map(hex).collect())
    }

    const MSG: &[u8] = b"FoddiOS signs nothing, it only checks.";

    #[test]
    fn ecdsa_against_reference() {
        for (curve, name, hash, pyhash) in [
            (Curve::P256, "SECP256R1", HashAlg::Sha256, "SHA256"),
            (Curve::P384, "SECP384R1", HashAlg::Sha384, "SHA384"),
            (Curve::P256, "SECP256R1", HashAlg::Sha384, "SHA384"),
        ] {
            let script = std::format!(
                "from cryptography.hazmat.primitives.asymmetric import ec\n\
                 from cryptography.hazmat.primitives import hashes, serialization\n\
                 k = ec.generate_private_key(ec.{name}())\n\
                 for i in range(4):\n\
                 \x20   print(k.sign(b'{msg}', ec.ECDSA(hashes.{pyhash}())).hex())\n\
                 print(k.public_key().public_bytes(serialization.Encoding.X962, serialization.PublicFormat.UncompressedPoint).hex())",
                msg = core::str::from_utf8(MSG).unwrap()
            );
            let Some(v) = python(&script) else {
                std::eprintln!("python3 cryptography missing: ECDSA test skipped");
                return;
            };
            let public = &v[4];
            for sig in &v[..4] {
                assert!(ecdsa_verify(curve, public, hash, MSG, sig), "{name} {pyhash}");
                assert!(!ecdsa_verify(curve, public, hash, b"another message", sig));
                let mut bad = sig.clone();
                let last = bad.len() - 1;
                bad[last] ^= 1;
                assert!(!ecdsa_verify(curve, public, hash, MSG, &bad));
            }
        }
    }

    #[test]
    fn rsa_against_reference() {
        for bits in [2048, 3072, 4096] {
            let script = std::format!(
                "from cryptography.hazmat.primitives.asymmetric import rsa, padding\n\
                 from cryptography.hazmat.primitives import hashes\n\
                 k = rsa.generate_private_key(public_exponent=65537, key_size={bits})\n\
                 n = k.public_key().public_numbers().n\n\
                 print(n.to_bytes((n.bit_length() + 7) // 8, 'big').hex())\n\
                 print(k.sign(b'{msg}', padding.PKCS1v15(), hashes.SHA256()).hex())\n\
                 print(k.sign(b'{msg}', padding.PKCS1v15(), hashes.SHA384()).hex())\n\
                 print(k.sign(b'{msg}', padding.PSS(mgf=padding.MGF1(hashes.SHA256()), salt_length=32), hashes.SHA256()).hex())\n\
                 print(k.sign(b'{msg}', padding.PSS(mgf=padding.MGF1(hashes.SHA512()), salt_length=64), hashes.SHA512()).hex())",
                msg = core::str::from_utf8(MSG).unwrap()
            );
            let Some(v) = python(&script) else {
                std::eprintln!("python3 cryptography missing: RSA test skipped");
                return;
            };
            let (n, e) = (&v[0], &[1u8, 0, 1][..]);
            assert!(rsa_pkcs1_verify(n, e, HashAlg::Sha256, MSG, &v[1]), "{bits}");
            assert!(rsa_pkcs1_verify(n, e, HashAlg::Sha384, MSG, &v[2]));
            assert!(!rsa_pkcs1_verify(n, e, HashAlg::Sha256, MSG, &v[2]));
            assert!(rsa_pss_verify(n, e, HashAlg::Sha256, MSG, &v[3]));
            assert!(rsa_pss_verify(n, e, HashAlg::Sha512, MSG, &v[4]));
            assert!(!rsa_pss_verify(n, e, HashAlg::Sha256, b"x", &v[3]));
            let mut bad = v[3].clone();
            bad[10] ^= 0x40;
            assert!(!rsa_pss_verify(n, e, HashAlg::Sha256, MSG, &bad));
        }
    }

    #[test]
    fn ecdsa_fixed_vector() {
        // A fixed P-256 signature, so the test runs without Python too
        // (made with OpenSSL).
        let public = hex("04 60fed4ba255a9d31c961eb74c6356d68c049b8923b61fa6ce669622e60f29fb6
                7903fe1008b8bc99a41ae9e95628bc64f2f1b20c2d7e9f5177a3c294d4462299");
        let digest = hex("af2bdbe1aa9b6ec1e2ade1d694f41fc71a831d0268e9891562113d8a62add1bf");
        let r = hex("efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716");
        let s = hex("f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8");
        assert!(ecdsa_verify_digest(Curve::P256, &public, &digest, &r, &s));
        let mut bad = s.clone();
        bad[31] ^= 1;
        assert!(!ecdsa_verify_digest(Curve::P256, &public, &digest, &r, &bad));
    }
}
