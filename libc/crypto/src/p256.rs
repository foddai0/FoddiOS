//! Elliptic-curve Diffie-Hellman over P-256 (secp256r1, SEC 1 and FIPS
//! 186-5 domain parameters), for TLS key exchange (RFC 8446 section
//! 4.2.8.2). The secret scalar is handled in constant time: field
//! arithmetic has no branches or table lookups on secret data, and the
//! scalar multiplication does the same work for every bit, with the
//! complete addition formulas of Renes, Costello and Batina ("Complete
//! addition formulas for prime order elliptic curves", 2016, algorithm 4
//! for a = -3), which also hold for doubling and for the point at
//! infinity.
//!
//! Field elements are little-endian 64-bit limbs in Montgomery form
//! (times 2^256 mod p).

type Fe = [u64; 4];

/// p = 2^256 - 2^224 + 2^192 + 2^96 - 1.
const P: Fe = [0xffff_ffff_ffff_ffff, 0x0000_0000_ffff_ffff, 0, 0xffff_ffff_0000_0001];
/// 2^512 mod p, to enter Montgomery form.
const R2: Fe = [3, 0xffff_fffb_ffff_ffff, 0xffff_ffff_ffff_fffe, 0x0000_0004_ffff_fffd];
/// The curve's b, in Montgomery form.
const B: Fe =
    [0xd89c_df62_29c4_bddf, 0xacf0_05cd_7884_3090, 0xe5a2_20ab_f721_2ed6, 0xdc30_061d_0487_4834];
/// The group order n.
const N: Fe =
    [0xf3b9_cac2_fc63_2551, 0xbce6_faad_a717_9e84, 0xffff_ffff_ffff_ffff, 0xffff_ffff_0000_0000];
/// The base point G (affine, big-endian).
const GX: [u8; 32] = [
    0x6b, 0x17, 0xd1, 0xf2, 0xe1, 0x2c, 0x42, 0x47, 0xf8, 0xbc, 0xe6, 0xe5, 0x63, 0xa4, 0x40, 0xf2,
    0x77, 0x03, 0x7d, 0x81, 0x2d, 0xeb, 0x33, 0xa0, 0xf4, 0xa1, 0x39, 0x45, 0xd8, 0x98, 0xc2, 0x96,
];
const GY: [u8; 32] = [
    0x4f, 0xe3, 0x42, 0xe2, 0xfe, 0x1a, 0x7f, 0x9b, 0x8e, 0xe7, 0xeb, 0x4a, 0x7c, 0x0f, 0x9e, 0x16,
    0x2b, 0xce, 0x33, 0x57, 0x6b, 0x31, 0x5e, 0xce, 0xcb, 0xb6, 0x40, 0x68, 0x37, 0xbf, 0x51, 0xf5,
];

fn adc(a: u64, b: u64, carry: u64) -> (u64, u64) {
    let t = a as u128 + b as u128 + carry as u128;
    (t as u64, (t >> 64) as u64)
}

fn sbb(a: u64, b: u64, borrow: u64) -> (u64, u64) {
    let t = (a as u128).wrapping_sub(b as u128 + borrow as u128);
    (t as u64, (t >> 127) as u64)
}

/// `a - p` if `a` (with an extra top word `hi`) is at least p, else `a`,
/// chosen with a mask.
fn reduce(a: Fe, hi: u64) -> Fe {
    let mut d = [0u64; 4];
    let mut borrow = 0;
    for i in 0..4 {
        (d[i], borrow) = sbb(a[i], P[i], borrow);
    }
    let (_, borrow) = sbb(hi, 0, borrow);
    // borrow = 1: a < p, keep a.
    let keep = borrow.wrapping_neg();
    let mut out = [0u64; 4];
    for i in 0..4 {
        out[i] = (a[i] & keep) | (d[i] & !keep);
    }
    out
}

fn add(a: &Fe, b: &Fe) -> Fe {
    let mut s = [0u64; 4];
    let mut carry = 0;
    for i in 0..4 {
        (s[i], carry) = adc(a[i], b[i], carry);
    }
    reduce(s, carry)
}

fn sub(a: &Fe, b: &Fe) -> Fe {
    let mut d = [0u64; 4];
    let mut borrow = 0;
    for i in 0..4 {
        (d[i], borrow) = sbb(a[i], b[i], borrow);
    }
    // Add p back when the result went below zero.
    let mask = borrow.wrapping_neg();
    let mut carry = 0;
    for i in 0..4 {
        (d[i], carry) = adc(d[i], P[i] & mask, carry);
    }
    d
}

/// Montgomery multiplication: a * b / 2^256 mod p (word-by-word, with
/// -p^-1 mod 2^64 = 1).
fn mul(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0u64; 6];
    for &bi in b {
        let mut carry = 0;
        for j in 0..4 {
            let v = t[j] as u128 + a[j] as u128 * bi as u128 + carry as u128;
            t[j] = v as u64;
            carry = (v >> 64) as u64;
        }
        let (s, c) = adc(t[4], carry, 0);
        t[4] = s;
        t[5] = c;
        let m = t[0];
        let mut carry = 0;
        for j in 0..4 {
            let v = t[j] as u128 + m as u128 * P[j] as u128 + carry as u128;
            t[j] = v as u64;
            carry = (v >> 64) as u64;
        }
        let (s, c) = adc(t[4], carry, 0);
        t[4] = s;
        t[5] += c;
        // Shift down one word (t[0] is now zero).
        t = [t[1], t[2], t[3], t[4], t[5], 0];
    }
    reduce([t[0], t[1], t[2], t[3]], t[4])
}

fn square(a: &Fe) -> Fe {
    mul(a, a)
}

/// a^(p-2): the inverse of a (zero for zero). The exponent is public.
fn invert(a: &Fe) -> Fe {
    // p - 2, most significant word first.
    let e = [P[3], P[2], P[1], P[0] - 2];
    let mut r = to_mont(&[1, 0, 0, 0]);
    for w in e {
        for bit in (0..64).rev() {
            r = square(&r);
            if (w >> bit) & 1 == 1 {
                r = mul(&r, a);
            }
        }
    }
    r
}

fn to_mont(a: &Fe) -> Fe {
    mul(a, &R2)
}

fn from_mont(a: &Fe) -> Fe {
    mul(a, &[1, 0, 0, 0])
}

fn from_be(b: &[u8]) -> Fe {
    let mut out = [0u64; 4];
    for i in 0..4 {
        let mut w = [0u8; 8];
        w.copy_from_slice(&b[24 - 8 * i..32 - 8 * i]);
        out[i] = u64::from_be_bytes(w);
    }
    out
}

fn to_be(a: &Fe) -> [u8; 32] {
    let mut out = [0u8; 32];
    for i in 0..4 {
        out[24 - 8 * i..32 - 8 * i].copy_from_slice(&a[i].to_be_bytes());
    }
    out
}

/// a < m, compared as numbers.
fn less(a: &Fe, m: &Fe) -> bool {
    let mut borrow = 0;
    for i in 0..4 {
        (_, borrow) = sbb(a[i], m[i], borrow);
    }
    borrow == 1
}

/// A point in projective coordinates (X : Y : Z), Montgomery form; the
/// point at infinity is (0 : 1 : 0).
#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
}

/// P + Q with algorithm 4 of Renes-Costello-Batina (a = -3): correct for
/// every pair of points, including P = Q and the point at infinity.
fn point_add(p: &Point, q: &Point) -> Point {
    let (x1, y1, z1) = (&p.x, &p.y, &p.z);
    let (x2, y2, z2) = (&q.x, &q.y, &q.z);
    let mut t0 = mul(x1, x2);
    let mut t1 = mul(y1, y2);
    let mut t2 = mul(z1, z2);
    let mut t3 = add(x1, y1);
    let mut t4 = add(x2, y2);
    t3 = mul(&t3, &t4);
    t4 = add(&t0, &t1);
    t3 = sub(&t3, &t4);
    t4 = add(y1, z1);
    let mut x3 = add(y2, z2);
    t4 = mul(&t4, &x3);
    x3 = add(&t1, &t2);
    t4 = sub(&t4, &x3);
    x3 = add(x1, z1);
    let mut y3 = add(x2, z2);
    x3 = mul(&x3, &y3);
    y3 = add(&t0, &t2);
    y3 = sub(&x3, &y3);
    let mut z3 = mul(&B, &t2);
    x3 = sub(&y3, &z3);
    z3 = add(&x3, &x3);
    x3 = add(&x3, &z3);
    z3 = sub(&t1, &x3);
    x3 = add(&t1, &x3);
    y3 = mul(&B, &y3);
    t1 = add(&t2, &t2);
    t2 = add(&t1, &t2);
    y3 = sub(&y3, &t2);
    y3 = sub(&y3, &t0);
    t1 = add(&y3, &y3);
    y3 = add(&t1, &y3);
    t1 = add(&t0, &t0);
    t0 = add(&t1, &t0);
    t0 = sub(&t0, &t2);
    t1 = mul(&t4, &y3);
    t2 = mul(&t0, &y3);
    y3 = mul(&x3, &z3);
    y3 = add(&y3, &t2);
    x3 = mul(&t3, &x3);
    x3 = sub(&x3, &t1);
    z3 = mul(&t4, &z3);
    t1 = mul(&t3, &t0);
    z3 = add(&z3, &t1);
    Point { x: x3, y: y3, z: z3 }
}

/// `b` if `pick` is 1, else `a`, without branching.
fn select(a: &Point, b: &Point, pick: u64) -> Point {
    let m = pick.wrapping_neg();
    let s = |u: &Fe, v: &Fe| -> Fe {
        let mut o = [0u64; 4];
        for i in 0..4 {
            o[i] = (u[i] & !m) | (v[i] & m);
        }
        o
    };
    Point { x: s(&a.x, &b.x), y: s(&a.y, &b.y), z: s(&a.z, &b.z) }
}

/// k * P for a 32-byte big-endian scalar: double and add for every bit,
/// keeping the sum only where the bit is set.
fn scalar_mul(k: &[u8; 32], p: &Point) -> Point {
    let one = to_mont(&[1, 0, 0, 0]);
    let mut r = Point { x: [0; 4], y: one, z: [0; 4] };
    for byte in k {
        for bit in (0..8).rev() {
            r = point_add(&r, &r);
            let sum = point_add(&r, p);
            r = select(&r, &sum, ((byte >> bit) & 1) as u64);
        }
    }
    r
}

/// The affine x and y of a point (big-endian), or `None` at infinity.
fn affine(p: &Point) -> Option<([u8; 32], [u8; 32])> {
    let zi = invert(&p.z);
    let x = from_mont(&mul(&p.x, &zi));
    let y = from_mont(&mul(&p.y, &zi));
    if from_mont(&p.z) == [0; 4] {
        return None;
    }
    Some((to_be(&x), to_be(&y)))
}

/// Reads an uncompressed point (0x04, x, y) and checks that it lies on
/// the curve.
fn decode_point(b: &[u8]) -> Option<Point> {
    if b.len() != 65 || b[0] != 4 {
        return None;
    }
    let (x, y) = (from_be(&b[1..33]), from_be(&b[33..65]));
    if !less(&x, &P) || !less(&y, &P) {
        return None;
    }
    let (x, y) = (to_mont(&x), to_mont(&y));
    // y^2 = x^3 - 3x + b
    let lhs = square(&y);
    let x3 = mul(&square(&x), &x);
    let three_x = add(&add(&x, &x), &x);
    let rhs = add(&sub(&x3, &three_x), &B);
    if lhs != rhs {
        return None;
    }
    Some(Point { x, y, z: to_mont(&[1, 0, 0, 0]) })
}

/// Whether 32 bytes are a valid secret scalar: 1 <= k < n.
pub fn valid_secret(k: &[u8; 32]) -> bool {
    let v = from_be(k);
    v != [0; 4] && less(&v, &N)
}

/// The public key (uncompressed point, 65 bytes) for a secret scalar,
/// which must pass [`valid_secret`].
pub fn public_key(secret: &[u8; 32]) -> [u8; 65] {
    let g =
        Point { x: to_mont(&from_be(&GX)), y: to_mont(&from_be(&GY)), z: to_mont(&[1, 0, 0, 0]) };
    let (x, y) = affine(&scalar_mul(secret, &g)).unwrap_or(([0; 32], [0; 32]));
    let mut out = [0u8; 65];
    out[0] = 4;
    out[1..33].copy_from_slice(&x);
    out[33..].copy_from_slice(&y);
    out
}

/// The shared secret (the x coordinate of secret * peer), or `None` if
/// the peer's key is not a point of the curve or the result is the point
/// at infinity.
pub fn shared_secret(secret: &[u8; 32], peer: &[u8]) -> Option<[u8; 32]> {
    let q = decode_point(peer)?;
    affine(&scalar_mul(secret, &q)).map(|(x, _)| x)
}

// ------------------------------------------------------------ ECDSA signing

/// -n^-1 mod 2^64, for Montgomery reduction modulo the group order.
const N_INV: u64 = 0xccd1_c8aa_ee00_bc4f;

/// `a - n` if `a` (with an extra top word `hi`) is at least n, else `a`,
/// chosen with a mask.
fn reduce_n(a: Fe, hi: u64) -> Fe {
    let mut d = [0u64; 4];
    let mut borrow = 0;
    for i in 0..4 {
        (d[i], borrow) = sbb(a[i], N[i], borrow);
    }
    let (_, borrow) = sbb(hi, 0, borrow);
    let keep = borrow.wrapping_neg();
    let mut out = [0u64; 4];
    for i in 0..4 {
        out[i] = (a[i] & keep) | (d[i] & !keep);
    }
    out
}

fn add_n(a: &Fe, b: &Fe) -> Fe {
    let mut s = [0u64; 4];
    let mut carry = 0;
    for i in 0..4 {
        (s[i], carry) = adc(a[i], b[i], carry);
    }
    reduce_n(s, carry)
}

/// Montgomery multiplication modulo n: a * b / 2^256 mod n.
fn mul_n(a: &Fe, b: &Fe) -> Fe {
    let mut t = [0u64; 6];
    for &bi in b {
        let mut carry = 0;
        for j in 0..4 {
            let v = t[j] as u128 + a[j] as u128 * bi as u128 + carry as u128;
            t[j] = v as u64;
            carry = (v >> 64) as u64;
        }
        let (s, c) = adc(t[4], carry, 0);
        t[4] = s;
        t[5] = c;
        let m = t[0].wrapping_mul(N_INV);
        let mut carry = 0;
        for j in 0..4 {
            let v = t[j] as u128 + m as u128 * N[j] as u128 + carry as u128;
            t[j] = v as u64;
            carry = (v >> 64) as u64;
        }
        let (s, c) = adc(t[4], carry, 0);
        t[4] = s;
        t[5] += c;
        t = [t[1], t[2], t[3], t[4], t[5], 0];
    }
    reduce_n([t[0], t[1], t[2], t[3]], t[4])
}

/// 2^512 mod n (to enter Montgomery form), from 2^256 mod n = 2^256 - n
/// doubled 256 times. Public values only.
fn r2_n() -> Fe {
    let mut r = [0u64; 4];
    let mut borrow = 0;
    for i in 0..4 {
        (r[i], borrow) = sbb(0, N[i], borrow);
    }
    for _ in 0..256 {
        r = add_n(&r, &r);
    }
    r
}

/// a^(n-2) mod n, in Montgomery form: the inverse of a. The exponent is
/// public, so the work is the same for every a.
fn invert_n(a: &Fe, one: &Fe) -> Fe {
    let e = [N[3], N[2], N[1], N[0] - 2];
    let mut r = *one;
    for w in e {
        for bit in (0..64).rev() {
            r = mul_n(&r, &r);
            let t = mul_n(&r, a);
            let m = ((w >> bit) & 1).wrapping_neg();
            for i in 0..4 {
                r[i] = (r[i] & !m) | (t[i] & m);
            }
        }
    }
    r
}

/// A number below 2^256 reduced once modulo n (enough for hashes and
/// x coordinates, which are below 2n).
fn mod_n(b: &[u8; 32]) -> Fe {
    reduce_n(from_be(b), 0)
}

/// The deterministic nonce of RFC 6979 (section 3.2) for HMAC-SHA-256,
/// from the secret and the reduced digest; `attempt` skips earlier
/// candidates (when one gave r = 0 or s = 0).
fn rfc6979_nonce(secret: &[u8; 32], h1: &[u8; 32], attempt: u32) -> [u8; 32] {
    use crate::hash::{Hmac, Sha256};
    let mut v = [1u8; 32];
    let mut k = [0u8; 32];
    for sep in [0u8, 1] {
        let mut h = Hmac::<Sha256>::new(&k);
        h.update(&v);
        h.update(&[sep]);
        h.update(secret);
        h.update(h1);
        h.finish(&mut k);
        Hmac::<Sha256>::mac(&k, &v.clone(), &mut v);
    }
    let mut n = 0;
    loop {
        Hmac::<Sha256>::mac(&k, &v.clone(), &mut v);
        let candidate = from_be(&v);
        if candidate != [0; 4] && less(&candidate, &N) {
            if n == attempt {
                crate::wipe(&mut k);
                return v;
            }
            n += 1;
        }
        let mut h = Hmac::<Sha256>::new(&k);
        h.update(&v);
        h.update(&[0]);
        h.finish(&mut k);
        Hmac::<Sha256>::mac(&k, &v.clone(), &mut v);
    }
}

/// Signs a SHA-256 digest with the secret scalar (which must pass
/// [`valid_secret`]): ECDSA (FIPS 186-5) with the deterministic nonce of
/// RFC 6979. Returns r and s, 32 bytes each, big-endian.
pub fn ecdsa_sign(secret: &[u8; 32], digest: &[u8; 32]) -> ([u8; 32], [u8; 32]) {
    let g =
        Point { x: to_mont(&from_be(&GX)), y: to_mont(&from_be(&GY)), z: to_mont(&[1, 0, 0, 0]) };
    let r2 = r2_n();
    let one = mul_n(&[1, 0, 0, 0], &r2);
    let z = mod_n(digest);
    let h1 = to_be(&z);
    let d = mul_n(&from_be(secret), &r2);
    let mut attempt = 0;
    loop {
        let mut kb = rfc6979_nonce(secret, &h1, attempt);
        attempt += 1;
        let Some((x, _)) = affine(&scalar_mul(&kb, &g)) else { continue };
        let r = mod_n(&x);
        if r == [0; 4] {
            continue;
        }
        // s = k^-1 (z + r d) mod n, in Montgomery form until the end.
        let k = mul_n(&from_be(&kb), &r2);
        crate::wipe(&mut kb);
        let rd = mul_n(&mul_n(&r, &r2), &d);
        let sum = add_n(&mul_n(&z, &r2), &rd);
        let s = mul_n(&mul_n(&invert_n(&k, &one), &sum), &[1, 0, 0, 0]);
        if s == [0; 4] {
            continue;
        }
        return (to_be(&r), to_be(&s));
    }
}

// --------------------------------- group operations for password sign-in

/// Operations on the P-256 group that password-authenticated key
/// exchanges need (SAE, the WPA3 sign-in: IEEE 802.11-2020 section 12.4,
/// used by `foddi-wifi`). Everything here runs in time independent of
/// the values, which come from the password.
pub mod group {
    use super::*;

    /// A point of the curve, possibly the point at infinity.
    #[derive(Clone, Copy)]
    pub struct Element(Point);

    /// 1 if a is zero, else 0.
    fn is_zero(a: &Fe) -> u64 {
        let v = a[0] | a[1] | a[2] | a[3];
        ((v | v.wrapping_neg()) >> 63) ^ 1
    }

    /// 1 if a = b, else 0 (both reduced).
    fn equal(a: &Fe, b: &Fe) -> u64 {
        is_zero(&[a[0] ^ b[0], a[1] ^ b[1], a[2] ^ b[2], a[3] ^ b[3]])
    }

    /// `b` if `pick` is 1, else `a`.
    fn choose(a: &Fe, b: &Fe, pick: u64) -> Fe {
        let m = pick.wrapping_neg();
        let mut o = [0u64; 4];
        for i in 0..4 {
            o[i] = (a[i] & !m) | (b[i] & m);
        }
        o
    }

    /// a^e for a public exponent (most significant word first).
    fn pow(a: &Fe, e: [u64; 4]) -> Fe {
        let mut r = to_mont(&[1, 0, 0, 0]);
        for w in e {
            for bit in (0..64).rev() {
                r = square(&r);
                if (w >> bit) & 1 == 1 {
                    r = mul(&r, a);
                }
            }
        }
        r
    }

    /// a^((p+1)/4): a square root of a when it has one (p = 3 mod 4).
    fn sqrt(a: &Fe) -> Fe {
        // (p + 1) / 4 = 2^254 - 2^222 + 2^190 + 2^94.
        pow(a, [0x3fff_ffff_c000_0000, 0x4000_0000_0000_0000, 0x0000_0000_4000_0000, 0])
    }

    /// x^3 - 3x + b.
    fn curve(x: &Fe) -> Fe {
        let x3 = mul(&square(x), x);
        let three_x = add(&add(x, x), x);
        add(&sub(&x3, &three_x), &B)
    }

    impl Element {
        /// Reads x and y (big-endian) and checks that the point is on the
        /// curve.
        pub fn from_xy(xy: &[u8; 64]) -> Option<Element> {
            let mut b = [4u8; 65];
            b[1..].copy_from_slice(xy);
            decode_point(&b).map(Element)
        }

        /// x and y, or `None` for the point at infinity.
        pub fn to_xy(&self) -> Option<[u8; 64]> {
            let (x, y) = affine(&self.0)?;
            let mut out = [0u8; 64];
            out[..32].copy_from_slice(&x);
            out[32..].copy_from_slice(&y);
            Some(out)
        }

        /// Overwrites the point, for one that depends on a password.
        pub fn wipe(&mut self) {
            for w in [&mut self.0.x, &mut self.0.y, &mut self.0.z].into_iter().flatten() {
                // SAFETY: `w` is a valid, exclusive reference.
                unsafe { core::ptr::write_volatile(w, 0) };
            }
        }

        pub fn add(&self, other: &Element) -> Element {
            Element(point_add(&self.0, &other.0))
        }

        pub fn negate(&self) -> Element {
            Element(Point { x: self.0.x, y: sub(&[0; 4], &self.0.y), z: self.0.z })
        }

        /// `k` times the point (big-endian scalar).
        pub fn times(&self, k: &[u8; 32]) -> Element {
            Element(scalar_mul(k, &self.0))
        }

        /// The point with this x whose y has the parity `odd` (0 or 1).
        /// Only for an x that [`on_curve_x`] accepted.
        pub fn lift_x(x: &[u8; 32], odd: u8) -> Element {
            let x = to_mont(&reduce(from_be(x), 0));
            let y = sqrt(&curve(&x));
            let flip = (from_mont(&y)[0] & 1) ^ (odd & 1) as u64;
            let y = choose(&y, &sub(&[0; 4], &y), flip);
            Element(Point { x, y, z: to_mont(&[1, 0, 0, 0]) })
        }

        /// The simplified Shallue-van de Woestijne-Ulas map (RFC 9380
        /// section 6.6.2, Z = -10) of a 48-byte number reduced modulo p.
        pub fn map(u: &[u8; 48]) -> Element {
            // u mod p, in Montgomery form: high * 2^256 + low.
            let mut hi = [0u8; 32];
            hi[16..].copy_from_slice(&u[..16]);
            let u = to_mont(&add(&to_mont(&from_be(&hi)), &reduce(from_be(&u[16..]), 0)));
            let one = to_mont(&[1, 0, 0, 0]);
            let small = |v: u64| to_mont(&[v, 0, 0, 0]);
            let z = sub(&[0; 4], &small(10));
            let a = sub(&[0; 4], &small(3));
            let zu2 = mul(&z, &square(&u));
            // t = 1 / (z^2 u^4 + z u^2), or 0.
            let m = add(&square(&zu2), &zu2);
            let t = invert(&m);
            // x1 = (-b / a) (1 + t), or b / (z a) when m = 0.
            let minus_b_a = mul(&sub(&[0; 4], &B), &invert(&a));
            let general = mul(&minus_b_a, &add(&one, &t));
            let special = mul(&B, &invert(&mul(&z, &a)));
            let x1 = choose(&general, &special, is_zero(&m));
            let gx1 = curve(&x1);
            let x2 = mul(&zu2, &x1);
            let gx2 = curve(&x2);
            let y1 = sqrt(&gx1);
            let first = equal(&square(&y1), &gx1);
            let x = choose(&x2, &x1, first);
            let y = choose(&sqrt(&gx2), &y1, first);
            let flip = (from_mont(&u)[0] ^ from_mont(&y)[0]) & 1;
            let y = choose(&y, &sub(&[0; 4], &y), flip);
            Element(Point { x, y, z: one })
        }
    }

    /// 1 if `x` is below p and is the x coordinate of a point, else 0.
    pub fn on_curve_x(x: &[u8; 32]) -> u8 {
        let v = from_be(x);
        let mut borrow = 0;
        for i in 0..4 {
            (_, borrow) = sbb(v[i], P[i], borrow);
        }
        let y2 = curve(&to_mont(&reduce(v, 0)));
        (borrow & equal(&square(&sqrt(&y2)), &y2)) as u8
    }

    /// (a + b) mod n, for a and b below n.
    pub fn scalar_add(a: &[u8; 32], b: &[u8; 32]) -> [u8; 32] {
        to_be(&add_n(&from_be(a), &from_be(b)))
    }

    /// (v mod (n - 1)) + 1: any 32 bytes to a scalar from 1 to n - 1.
    pub fn scalar_from(v: &[u8; 32]) -> [u8; 32] {
        let v = from_be(v);
        let mut m = N;
        m[0] -= 1;
        let mut d = [0u64; 4];
        let mut borrow = 0;
        for i in 0..4 {
            (d[i], borrow) = sbb(v[i], m[i], borrow);
        }
        to_be(&add_n(&choose(&d, &v, borrow), &[1, 0, 0, 0]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;

    fn arr(s: &str) -> [u8; 32] {
        hex(s).try_into().unwrap()
    }

    #[test]
    fn field() {
        let a = to_mont(&from_be(&GX));
        assert_eq!(to_be(&from_mont(&a)), GX);
        let inv = invert(&a);
        assert_eq!(from_mont(&mul(&a, &inv)), [1, 0, 0, 0]);
        assert_eq!(sub(&[0; 4], &to_mont(&[1, 0, 0, 0])), to_mont(&[P[0] - 1, P[1], P[2], P[3]]));
    }

    #[test]
    fn base_point_multiples() {
        // 1 * G = G and n * G = infinity.
        let mut one = [0u8; 32];
        one[31] = 1;
        let k = public_key(&one);
        assert_eq!(&k[1..33], &GX);
        assert_eq!(&k[33..], &GY);
        let g = decode_point(&k).unwrap();
        assert!(affine(&scalar_mul(&to_be(&N), &g)).is_none());
        // (n - 1) * G = -G: same x.
        let mut n1 = N;
        n1[0] -= 1;
        assert_eq!(&public_key(&to_be(&n1))[1..33], &GX);
        assert!(!valid_secret(&[0; 32]));
        assert!(!valid_secret(&to_be(&N)));
        assert!(valid_secret(&to_be(&n1)));
    }

    /// Vectors from Python's `cryptography` package (OpenSSL).
    #[test]
    fn ecdh_vectors() {
        let a = arr(VECTOR.0);
        let b = arr(VECTOR.1);
        let pa = public_key(&a);
        let pb = public_key(&b);
        assert_eq!(pa.to_vec(), hex(VECTOR.2));
        assert_eq!(pb.to_vec(), hex(VECTOR.3));
        assert_eq!(shared_secret(&a, &pb).unwrap().to_vec(), hex(VECTOR.4));
        assert_eq!(shared_secret(&b, &pa).unwrap().to_vec(), hex(VECTOR.4));
        // A point off the curve is refused.
        let mut bad = pb;
        bad[64] ^= 1;
        assert!(shared_secret(&a, &bad).is_none());
        assert!(shared_secret(&a, &pb[..64]).is_none());
    }

    /// RFC 6979, appendix A.2.5 (P-256 with SHA-256).
    #[test]
    fn ecdsa_rfc6979() {
        use crate::hash::{Hash, Sha256};
        let x = arr("c9afa9d845ba75166b5c215767b1d6934e50c3db36e89b127b8a622b120f6721");
        let cases = [
            (
                &b"sample"[..],
                "efd48b2aacb6a8fd1140dd9cd45e81d69d2c877b56aaf991c34d0ea84eaf3716",
                "f7cb1c942d657c41d436c7a1b6e29f65f3e900dbb9aff4064dc4ab2f843acda8",
            ),
            (
                &b"test"[..],
                "f1abb023518351cd71d881567b1ea663ed3efcf6c5132b354f28d3b0b7d38367",
                "019f4113742a2b14bd25926b49c649155f267e60d3814b4c0cc84250e46f0083",
            ),
        ];
        let public = public_key(&x);
        for (msg, r, s) in cases {
            let mut digest = [0u8; 32];
            Sha256::digest(msg, &mut digest);
            let (sr, ss) = ecdsa_sign(&x, &digest);
            assert_eq!(sr, arr(r));
            assert_eq!(ss, arr(s));
            assert!(crate::sig::ecdsa_verify_digest(
                crate::sig::Curve::P256,
                &public,
                &digest,
                &sr,
                &ss
            ));
        }
    }

    /// The curve map against RFC 9380 appendix J.1.1 (the message "abc" of
    /// P256_XMD:SHA-256_SSWU_RO_): Q0 and Q1 from u[0] and u[1], and P.
    #[test]
    fn sswu_rfc9380() {
        use group::Element;
        let wide = |s: &str| -> [u8; 48] {
            let mut w = [0u8; 48];
            w[16..].copy_from_slice(&hex(s));
            w
        };
        let q0 =
            Element::map(&wide("afe47f2ea2b10465cc26ac403194dfb68b7f5ee865cda61e9f3e07a537220af1"));
        let q1 =
            Element::map(&wide("379a27833b0bfe6f7bdca08e1e83c760bf9a338ab335542704edcd69ce9e46e0"));
        let x = |e: &Element| e.to_xy().unwrap()[..32].to_vec();
        assert_eq!(x(&q0), hex("5219ad0ddef3cc49b714145e91b2f7de6ce0a7a7dc7406c7726c7e373c58cb48"));
        assert_eq!(x(&q1), hex("019b7cb4efcfeaf39f738fe638e31d375ad6837f58a852d032ff60c69ee3875f"));
        let y = |e: &Element| e.to_xy().unwrap()[32..].to_vec();
        assert_eq!(y(&q0), hex("7950144e52d30acbec7b624c203b1996c99617d0b61c2442354301b191d93ecf"));
        assert_eq!(y(&q1), hex("589a62d2b22357fed5449bc38065b760095ebe6aeac84b01156ee4252715446e"));
        let p = q0.add(&q1);
        assert_eq!(x(&p), hex("0bb8b87485551aa43ed54f009230450b492fead5f1cc91658775dac4a3388a0f"));
        assert_eq!(y(&p), hex("5c41b3d0731a27a7b14bc0bf0ccded2d8751f83493404c84a88e71ffd424212e"));
    }

    #[test]
    fn group_scalars_and_lifting() {
        use group::{Element, on_curve_x, scalar_add, scalar_from};
        let mut n1 = N;
        n1[0] -= 1;
        let one = to_be(&[1, 0, 0, 0]);
        assert_eq!(scalar_from(&[0; 32]), one);
        assert_eq!(scalar_from(&to_be(&n1)), one);
        assert_eq!(scalar_add(&to_be(&n1), &one), [0; 32]);
        assert_eq!(on_curve_x(&GX), 1);
        // Not a coordinate below p.
        assert_eq!(on_curve_x(&[0xff; 32]), 0);
        let g = Element::lift_x(&GX, GY[31] & 1);
        assert_eq!(g.to_xy().unwrap()[32..], GY);
        let minus = Element::lift_x(&GX, 1 ^ GY[31] & 1);
        assert_eq!(minus.to_xy(), g.negate().to_xy());
        assert!(g.add(&minus).to_xy().is_none());
        // About half of all numbers are x coordinates.
        let hits: u32 = (0..64u8).map(|i| on_curve_x(&[i; 32]) as u32).sum();
        assert!((16..48).contains(&hits), "{hits}");
    }

    const VECTOR: (&str, &str, &str, &str, &str) = (
        "1c2b3a4958677685a4b3c2d1e0f0e1d2c3b4a5968778695a4b3c2d1e0f1a2b3c",
        "7e8f9a0b1c2d3e4f5061728394a5b6c7d8e9fa0b1c2d3e4f5061728394a5b6c7",
        "0493b995b40fae98d5ae490b9b23a40d0c2ed8f8ef9c7f3c167a426b4f767bc11283db114ed4b4115641c2251efc401509f991d7d80088d5b18b01b3dd528d3dca",
        "041d55a4d02e66d4e8b3aa7c86d7d085abf1862638a1797736e853460180c3c1796dc02c5fd98074f0289c62603e381af142d99d6ecfdad6e9d03de4b9582bb9eb",
        "68581231bcf4ee0bce5ddcf44ba07d79383498fc696cad38099b9228bb3e3dc3",
    );
}
