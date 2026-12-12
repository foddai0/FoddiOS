//! X25519 key agreement (RFC 7748), in constant time.
//!
//! Field elements mod p = 2^255 - 19 are five 51-bit limbs.

#[derive(Clone, Copy)]
pub(crate) struct Fe(pub(crate) [u64; 5]);

const MASK: u64 = (1 << 51) - 1;

impl Fe {
    pub(crate) const ZERO: Fe = Fe([0; 5]);
    pub(crate) const ONE: Fe = Fe([1, 0, 0, 0, 0]);

    pub(crate) fn from_bytes(b: &[u8; 32]) -> Fe {
        let load = |i: usize| {
            let mut w = [0u8; 8];
            w.copy_from_slice(&b[i..i + 8]);
            u64::from_le_bytes(w)
        };
        // The top bit is ignored (RFC 7748 section 5).
        Fe([
            load(0) & MASK,
            (load(6) >> 3) & MASK,
            (load(12) >> 6) & MASK,
            (load(19) >> 1) & MASK,
            (load(24) >> 12) & MASK,
        ])
    }

    /// Carries so that every limb is below 2^51 plus a small excess in
    /// limb 1.
    pub(crate) fn carry(mut self) -> Fe {
        let h = &mut self.0;
        let mut c;
        for i in 0..4 {
            c = h[i] >> 51;
            h[i] &= MASK;
            h[i + 1] += c;
        }
        c = h[4] >> 51;
        h[4] &= MASK;
        h[0] += c * 19;
        c = h[0] >> 51;
        h[0] &= MASK;
        h[1] += c;
        self
    }

    pub(crate) fn add(self, o: Fe) -> Fe {
        let mut r = [0u64; 5];
        for (i, v) in r.iter_mut().enumerate() {
            *v = self.0[i] + o.0[i];
        }
        Fe(r).carry()
    }

    pub(crate) fn sub(self, o: Fe) -> Fe {
        // Adds 4p so that no limb underflows.
        const FOUR_P: [u64; 5] = [(MASK - 18) * 4, MASK * 4, MASK * 4, MASK * 4, MASK * 4];
        let mut r = [0u64; 5];
        for (i, v) in r.iter_mut().enumerate() {
            *v = self.0[i] + FOUR_P[i] - o.0[i];
        }
        Fe(r).carry()
    }

    pub(crate) fn mul(self, o: Fe) -> Fe {
        let a = self.0.map(u128::from);
        let b = o.0.map(u128::from);
        let b19 = [b[0], b[1] * 19, b[2] * 19, b[3] * 19, b[4] * 19];
        let t0 = a[0] * b[0] + a[1] * b19[4] + a[2] * b19[3] + a[3] * b19[2] + a[4] * b19[1];
        let t1 = a[0] * b[1] + a[1] * b[0] + a[2] * b19[4] + a[3] * b19[3] + a[4] * b19[2];
        let t2 = a[0] * b[2] + a[1] * b[1] + a[2] * b[0] + a[3] * b19[4] + a[4] * b19[3];
        let t3 = a[0] * b[3] + a[1] * b[2] + a[2] * b[1] + a[3] * b[0] + a[4] * b19[4];
        let t4 = a[0] * b[4] + a[1] * b[3] + a[2] * b[2] + a[3] * b[1] + a[4] * b[0];
        let m = MASK as u128;
        let c0 = t0 >> 51;
        let t1 = t1 + c0;
        let c1 = t1 >> 51;
        let t2 = t2 + c1;
        let c2 = t2 >> 51;
        let t3 = t3 + c2;
        let c3 = t3 >> 51;
        let t4 = t4 + c3;
        let c4 = t4 >> 51;
        let h0 = (t0 & m) + c4 * 19;
        Fe([h0 as u64, (t1 & m) as u64, (t2 & m) as u64, (t3 & m) as u64, (t4 & m) as u64]).carry()
    }

    pub(crate) fn square(self) -> Fe {
        self.mul(self)
    }

    pub(crate) fn mul_small(self, k: u64) -> Fe {
        let mut t = [0u128; 5];
        for (i, v) in t.iter_mut().enumerate() {
            *v = self.0[i] as u128 * k as u128;
        }
        let m = MASK as u128;
        let mut r = [0u64; 5];
        let mut c = 0u128;
        for i in 0..5 {
            let v = t[i] + c;
            r[i] = (v & m) as u64;
            c = v >> 51;
        }
        r[0] += (c * 19) as u64;
        Fe(r).carry()
    }

    /// self^(p - 2) = 1 / self (the exponent is public, so the sequence of
    /// operations is fixed).
    pub(crate) fn invert(self) -> Fe {
        // p - 2 = 2^255 - 21: bits 254..5 set, then 01011.
        let mut r = Fe::ONE;
        for bit in (0..255).rev() {
            r = r.square();
            let set = bit >= 5 || (0b01011 >> bit) & 1 == 1;
            if set {
                r = r.mul(self);
            }
        }
        r
    }

    pub(crate) fn to_bytes(self) -> [u8; 32] {
        let mut h = self.carry().carry().0;
        // Subtract p if h >= p: q is 1 exactly when h + 19 >= 2^255.
        let mut q = (h[0] + 19) >> 51;
        for limb in &h[1..] {
            q = (limb + q) >> 51;
        }
        h[0] += 19 * q;
        for i in 0..4 {
            h[i + 1] += h[i] >> 51;
            h[i] &= MASK;
        }
        h[4] &= MASK;
        let mut out = [0u8; 32];
        let mut acc: u128 = 0;
        let mut bits = 0;
        let mut pos = 0;
        for limb in h {
            acc |= (limb as u128) << bits;
            bits += 51;
            while bits >= 8 && pos < 32 {
                out[pos] = acc as u8;
                acc >>= 8;
                bits -= 8;
                pos += 1;
            }
        }
        if pos < 32 {
            out[pos] = acc as u8;
        }
        out
    }
}

/// Swaps `a` and `b` when `swap` is 1, without branching on it.
fn cswap(swap: u64, a: &mut Fe, b: &mut Fe) {
    let mask = 0u64.wrapping_sub(swap);
    for i in 0..5 {
        let t = mask & (a.0[i] ^ b.0[i]);
        a.0[i] ^= t;
        b.0[i] ^= t;
    }
}

/// X25519(scalar, u): the shared secret or, with u = 9, the public key.
pub fn x25519(scalar: &[u8; 32], u: &[u8; 32]) -> [u8; 32] {
    let mut k = *scalar;
    k[0] &= 248;
    k[31] &= 127;
    k[31] |= 64;
    let x1 = Fe::from_bytes(u);
    let mut x2 = Fe::ONE;
    let mut z2 = Fe::ZERO;
    let mut x3 = x1;
    let mut z3 = Fe::ONE;
    let mut swap = 0u64;
    for t in (0..255).rev() {
        let bit = ((k[t / 8] >> (t % 8)) & 1) as u64;
        swap ^= bit;
        cswap(swap, &mut x2, &mut x3);
        cswap(swap, &mut z2, &mut z3);
        swap = bit;
        let a = x2.add(z2);
        let aa = a.square();
        let b = x2.sub(z2);
        let bb = b.square();
        let e = aa.sub(bb);
        let c = x3.add(z3);
        let d = x3.sub(z3);
        let da = d.mul(a);
        let cb = c.mul(b);
        x3 = da.add(cb).square();
        z3 = x1.mul(da.sub(cb).square());
        x2 = aa.mul(bb);
        z2 = e.mul(aa.add(e.mul_small(121665)));
    }
    cswap(swap, &mut x2, &mut x3);
    cswap(swap, &mut z2, &mut z3);
    crate::wipe(&mut k);
    x2.mul(z2.invert()).to_bytes()
}

/// The public key for a private key.
pub fn public_key(private: &[u8; 32]) -> [u8; 32] {
    let mut base = [0u8; 32];
    base[0] = 9;
    x25519(private, &base)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::hex;

    fn arr(v: &[u8]) -> [u8; 32] {
        v.try_into().unwrap()
    }

    #[test]
    fn rfc7748_5_2() {
        let k = arr(&hex("a546e36bf0527c9d3b16154b82465edd62144c0ac1fc5a18506a2244ba449ac4"));
        let u = arr(&hex("e6db6867583030db3594c1a424b15f7c726624ec26b3353b10a903a6d0ab1c4c"));
        assert_eq!(
            x25519(&k, &u)[..],
            hex("c3da55379de9c6908e94ea4df28d084f32eccf03491c71f754b4075577a28552")[..]
        );
        let k = arr(&hex("4b66e9d4d1b4673c5ad22691957d6af5c11b6421e0ea01d42ca4169e7918ba0d"));
        let u = arr(&hex("e5210f12786811d3f4b7959d0538ae2c31dbe7106fc03c3efc4cd549c715a493"));
        assert_eq!(
            x25519(&k, &u)[..],
            hex("95cbde9476e8907d7aade45cb4b873f88b595a68799fa152e6f8f7647aac7957")[..]
        );
    }

    #[test]
    fn rfc7748_iterated() {
        let mut k = [0u8; 32];
        k[0] = 9;
        let mut u = k;
        for _ in 0..1000 {
            let r = x25519(&k, &u);
            u = k;
            k = r;
        }
        assert_eq!(
            k[..],
            hex("684cf59ba83309552800ef566f2f4d3c1c3887c49360e3875f2eb94d99532c51")[..]
        );
    }

    #[test]
    fn rfc7748_6_1() {
        let a = arr(&hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a"));
        let b = arr(&hex("5dab087e624a8a4b79e17f8b83800ee66f3bb1292618b6fd1c2f8b27ff88e0eb"));
        let pa = public_key(&a);
        assert_eq!(
            pa[..],
            hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")[..]
        );
        let pb = public_key(&b);
        assert_eq!(
            pb[..],
            hex("de9edb7d7b7dc1b4d35b61c2ece435373f8343c85b78674dadfc7e146f882b4f")[..]
        );
        let s = x25519(&a, &pb);
        assert_eq!(s, x25519(&b, &pa));
        assert_eq!(
            s[..],
            hex("4a5d9d5ba4ce2de1728e3bf480350f25e07e21c947d19e3376f09b3c1e161742")[..]
        );
    }
}
