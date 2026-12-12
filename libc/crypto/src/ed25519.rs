//! Ed25519 signature verification (RFC 8032, section 5.1.7), for signed
//! update packages. Only public data is handled, so the code favours
//! clarity over constant time.
//!
//! Points are kept in extended coordinates (X:Y:Z:T) with x = X/Z,
//! y = Y/Z and xy = T/Z, on the twisted Edwards curve
//! -x² + y² = 1 + d·x²·y² over the field of x25519.

use crate::hash::{Hash, Sha512};
use crate::x25519::Fe;

/// The group order L = 2^252 + 27742317777372353535851937790883648493,
/// little-endian 64-bit limbs.
const L: [u64; 4] = [0x5812_631a_5cf5_d3ed, 0x14de_f9de_a2f7_9cd6, 0, 0x1000_0000_0000_0000];

/// Encoding of the base point B (y = 4/5, x even).
const BASE: [u8; 32] = [
    0x58, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
    0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66, 0x66,
];

fn fe_small(n: u64) -> Fe {
    Fe([n, 0, 0, 0, 0])
}

fn eq(a: Fe, b: Fe) -> bool {
    a.to_bytes() == b.to_bytes()
}

fn is_odd(a: Fe) -> bool {
    a.to_bytes()[0] & 1 == 1
}

fn neg(a: Fe) -> Fe {
    Fe::ZERO.sub(a)
}

/// a^e for an exponent given by its bits, most significant first.
fn pow_bits(a: Fe, bits: impl Iterator<Item = bool>) -> Fe {
    let mut r = Fe::ONE;
    for bit in bits {
        r = r.square();
        if bit {
            r = r.mul(a);
        }
    }
    r
}

/// a^((p - 5) / 8) = a^(2^252 - 3): bits 251..2 set, bit 1 clear, bit 0 set.
fn pow_p58(a: Fe) -> Fe {
    pow_bits(a, (0..252).rev().map(|b| b >= 2 || b == 0))
}

/// d = -121665 / 121666.
fn d() -> Fe {
    neg(fe_small(121_665)).mul(fe_small(121_666).invert())
}

/// sqrt(-1) = 2^((p - 1) / 4); (p - 1) / 4 = 2^253 - 5: bits 252..3 set,
/// then 011.
fn sqrt_m1() -> Fe {
    pow_bits(fe_small(2), (0..253).rev().map(|b| b >= 3 || b == 1 || b == 0))
}

#[derive(Clone, Copy)]
struct Point {
    x: Fe,
    y: Fe,
    z: Fe,
    t: Fe,
}

impl Point {
    const IDENTITY: Point = Point { x: Fe::ZERO, y: Fe::ONE, z: Fe::ONE, t: Fe::ZERO };

    /// Decodes a point (RFC 8032, 5.1.3); `None` if it is not on the curve
    /// or not canonical.
    fn decode(bytes: &[u8; 32]) -> Option<Point> {
        let sign = bytes[31] >> 7;
        let mut yb = *bytes;
        yb[31] &= 0x7f;
        let y = Fe::from_bytes(&yb);
        if y.to_bytes() != yb {
            return None; // y >= p
        }
        let d = d();
        let yy = y.square();
        let u = yy.sub(Fe::ONE);
        let v = d.mul(yy).add(Fe::ONE);
        let v3 = v.square().mul(v);
        let v7 = v3.square().mul(v);
        let mut x = u.mul(v3).mul(pow_p58(u.mul(v7)));
        let vxx = v.mul(x.square());
        if eq(vxx, u) {
        } else if eq(vxx, neg(u)) {
            x = x.mul(sqrt_m1());
        } else {
            return None;
        }
        let zero = eq(x, Fe::ZERO);
        if zero && sign == 1 {
            return None;
        }
        if is_odd(x) != (sign == 1) {
            x = neg(x);
        }
        Some(Point { x, y, z: Fe::ONE, t: x.mul(y) })
    }

    fn encode(&self) -> [u8; 32] {
        let zi = self.z.invert();
        let x = self.x.mul(zi);
        let mut out = self.y.mul(zi).to_bytes();
        out[31] |= (is_odd(x) as u8) << 7;
        out
    }

    /// Unified addition (also used for doubling), "add-2008-hwcd-3".
    fn add(&self, o: &Point, d2: Fe) -> Point {
        let a = self.y.sub(self.x).mul(o.y.sub(o.x));
        let b = self.y.add(self.x).mul(o.y.add(o.x));
        let c = self.t.mul(d2).mul(o.t);
        let dd = self.z.add(self.z).mul(o.z);
        let e = b.sub(a);
        let f = dd.sub(c);
        let g = dd.add(c);
        let h = b.add(a);
        Point { x: e.mul(f), y: g.mul(h), z: f.mul(g), t: e.mul(h) }
    }

    fn neg(&self) -> Point {
        Point { x: neg(self.x), y: self.y, z: self.z, t: neg(self.t) }
    }

    /// [k]P for a little-endian scalar.
    fn mul(&self, k: &[u8; 32], d2: Fe) -> Point {
        let mut r = Point::IDENTITY;
        for i in (0..256).rev() {
            r = r.add(&r, d2);
            if k[i / 8] >> (i % 8) & 1 == 1 {
                r = r.add(self, d2);
            }
        }
        r
    }
}

fn limbs(b: &[u8; 32]) -> [u64; 4] {
    core::array::from_fn(|i| u64::from_le_bytes(b[i * 8..i * 8 + 8].try_into().unwrap()))
}

/// a >= b for 4-limb numbers.
fn ge(a: &[u64; 4], b: &[u64; 4]) -> bool {
    for i in (0..4).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

fn sub_in_place(a: &mut [u64; 4], b: &[u64; 4]) {
    let mut borrow = 0u64;
    for i in 0..4 {
        let (v, b1) = a[i].overflowing_sub(b[i]);
        let (v, b2) = v.overflowing_sub(borrow);
        a[i] = v;
        borrow = (b1 || b2) as u64;
    }
}

/// A 512-bit little-endian number reduced mod L, one bit at a time.
fn reduce512(h: &[u8; 64]) -> [u8; 32] {
    let mut r = [0u64; 4];
    for i in (0..512).rev() {
        // r = 2r + bit; r < L < 2^253, so 2r + 1 fits in 256 bits.
        let mut carry = (h[i / 8] >> (i % 8) & 1) as u64;
        for limb in r.iter_mut() {
            let next = *limb >> 63;
            *limb = *limb << 1 | carry;
            carry = next;
        }
        if ge(&r, &L) {
            sub_in_place(&mut r, &L);
        }
    }
    let mut out = [0u8; 32];
    for (i, limb) in r.iter().enumerate() {
        out[i * 8..i * 8 + 8].copy_from_slice(&limb.to_le_bytes());
    }
    out
}

/// Verifies an Ed25519 signature of `msg` by `public_key`.
pub fn verify(public_key: &[u8; 32], msg: &[u8], signature: &[u8; 64]) -> bool {
    let r_bytes: [u8; 32] = signature[..32].try_into().unwrap();
    let s_bytes: [u8; 32] = signature[32..].try_into().unwrap();
    if ge(&limbs(&s_bytes), &L) {
        return false;
    }
    let Some(a) = Point::decode(public_key) else { return false };
    let Some(b) = Point::decode(&BASE) else { return false };
    let mut hasher = Sha512::new();
    hasher.update(&r_bytes);
    hasher.update(public_key);
    hasher.update(msg);
    let mut digest = [0u8; 64];
    hasher.finish(&mut digest);
    let h = reduce512(&digest);
    let d2 = d().add(d());
    // [S]B - [h]A must be R.
    let check = b.mul(&s_bytes, d2).add(&a.mul(&h, d2).neg(), d2);
    check.encode() == r_bytes
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use crate::testutil::hex;

    fn case(public: &str, msg: &str, sig: &str) -> ([u8; 32], std::vec::Vec<u8>, [u8; 64]) {
        (hex(public).try_into().unwrap(), hex(msg), hex(sig).try_into().unwrap())
    }

    /// RFC 8032, section 7.1, tests 1, 2, 3 and SHA(abc).
    const VECTORS: [(&str, &str, &str); 4] = [
        (
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            "",
            "e5564300c360ac729086e2cc806e828a84877f1eb8e5d974d873e065224901555fb8821590a33bacc61e39701cf9b46bd25bf5f0595bbe24655141438e7a100b",
        ),
        (
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            "72",
            "92a009a9f0d4cab8720e820b5f642540a2b27b5416503f8fb3762223ebdb69da085ac1e43e15996e458f3613d0f11d8c387b2eaeb4302aeeb00d291612bb0c00",
        ),
        (
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            "af82",
            "6291d657deec24024827e69c3abe01a30ce548a284743a445e3680d7db5ac3ac18ff9b538d16f290ae67f760984dc6594a7c15e9716ed28dc027beceea1ec40a",
        ),
        (
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f",
            "dc2a4459e7369633a52b1bf277839a00201009a3efbf3ecb69bea2186c26b58909351fc9ac90b3ecfdfbc7c66431e0303dca179c138ac17ad9bef1177331a704",
        ),
    ];

    #[test]
    fn rfc8032_vectors() {
        for (pk, msg, sig) in VECTORS {
            let (pk, msg, sig) = case(pk, msg, sig);
            assert!(verify(&pk, &msg, &sig));
        }
    }

    #[test]
    fn rejects_changes() {
        let (pk, msg, sig) = case(VECTORS[2].0, VECTORS[2].1, VECTORS[2].2);
        let mut m = msg.clone();
        m[0] ^= 1;
        assert!(!verify(&pk, &m, &sig));
        for i in [0, 31, 32, 63] {
            let mut s = sig;
            s[i] ^= 4;
            assert!(!verify(&pk, &msg, &s), "byte {i}");
        }
        let mut k = pk;
        k[5] ^= 1;
        assert!(!verify(&k, &msg, &sig));
        // S + L (non-canonical S) is refused.
        let mut s = sig;
        let mut v = limbs(&s[32..].try_into().unwrap());
        let mut carry = 0u128;
        for i in 0..4 {
            let t = v[i] as u128 + L[i] as u128 + carry;
            v[i] = t as u64;
            carry = t >> 64;
        }
        for i in 0..4 {
            s[32 + i * 8..40 + i * 8].copy_from_slice(&v[i].to_le_bytes());
        }
        assert!(!verify(&pk, &msg, &s));
    }

    /// Signatures made by Python's `cryptography` (when installed).
    #[test]
    fn against_python() {
        let script = "
import os
from cryptography.hazmat.primitives.asymmetric.ed25519 import Ed25519PrivateKey
from cryptography.hazmat.primitives import serialization as s
for n in [0, 1, 33, 100, 1000]:
    k = Ed25519PrivateKey.generate(); m = os.urandom(n)
    pk = k.public_key().public_bytes(s.Encoding.Raw, s.PublicFormat.Raw)
    print(pk.hex(), m.hex() or '-', k.sign(m).hex())
";
        let Ok(out) = std::process::Command::new("python3").args(["-c", script]).output() else {
            return;
        };
        if !out.status.success() {
            std::eprintln!("python3 cryptography not available; skipped");
            return;
        }
        let text = std::string::String::from_utf8(out.stdout).unwrap();
        let mut n = 0;
        for line in text.lines() {
            let w: std::vec::Vec<&str> = line.split(' ').collect();
            let msg = if w[1] == "-" { "" } else { w[1] };
            let (pk, msg, sig) = case(w[0], msg, w[2]);
            assert!(verify(&pk, &msg, &sig), "{line}");
            n += 1;
        }
        assert_eq!(n, 5);
    }
}
