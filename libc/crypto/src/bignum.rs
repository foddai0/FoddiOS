//! Fixed-capacity big integers with Montgomery multiplication, for
//! signature verification. Only public values pass through here, so the
//! code is written for clarity, not constant time.
//!
//! Numbers are little-endian arrays of 64-bit limbs; a context knows how
//! many limbs (`n`) of its capacity `L` are in use.

/// Arithmetic modulo an odd number `m`, in Montgomery form (x * R mod m,
/// R = 2^(64 n)).
#[derive(Clone)]
pub struct Mont<const L: usize> {
    pub m: [u64; L],
    pub n: usize,
    minv: u64,
    r2: [u64; L],
    /// R mod m: 1 in Montgomery form.
    pub one: [u64; L],
}

/// Reads a big-endian number into limbs. `None` if it does not fit.
pub fn from_be<const L: usize>(bytes: &[u8]) -> Option<[u64; L]> {
    // Leading zero bytes do not count.
    let start = bytes.iter().position(|&b| b != 0).unwrap_or(bytes.len());
    let bytes = &bytes[start..];
    if bytes.len() > 8 * L {
        return None;
    }
    let mut r = [0u64; L];
    for (i, &b) in bytes.iter().rev().enumerate() {
        r[i / 8] |= (b as u64) << (8 * (i % 8));
    }
    Some(r)
}

/// Writes the low `out.len()` bytes of `a` big-endian.
pub fn to_be<const L: usize>(a: &[u64; L], out: &mut [u8]) {
    let len = out.len();
    for (i, b) in out.iter_mut().enumerate() {
        let k = len - 1 - i;
        *b = if k / 8 < L { (a[k / 8] >> (8 * (k % 8))) as u8 } else { 0 };
    }
}

/// a >= b over the first `n` limbs.
pub fn ge(a: &[u64], b: &[u64], n: usize) -> bool {
    for i in (0..n).rev() {
        if a[i] != b[i] {
            return a[i] > b[i];
        }
    }
    true
}

pub fn is_zero(a: &[u64], n: usize) -> bool {
    a[..n].iter().all(|&x| x == 0)
}

/// a -= b over `n` limbs; returns the borrow.
fn sub_in(a: &mut [u64], b: &[u64], n: usize) -> bool {
    let mut borrow = false;
    for i in 0..n {
        let (d1, b1) = a[i].overflowing_sub(b[i]);
        let (d2, b2) = d1.overflowing_sub(borrow as u64);
        a[i] = d2;
        borrow = b1 || b2;
    }
    borrow
}

/// a += b over `n` limbs; returns the carry.
fn add_in(a: &mut [u64], b: &[u64], n: usize) -> bool {
    let mut carry = false;
    for i in 0..n {
        let (s1, c1) = a[i].overflowing_add(b[i]);
        let (s2, c2) = s1.overflowing_add(carry as u64);
        a[i] = s2;
        carry = c1 || c2;
    }
    carry
}

/// Number of significant bits.
pub fn bits(a: &[u64]) -> usize {
    for i in (0..a.len()).rev() {
        if a[i] != 0 {
            return i * 64 + 64 - a[i].leading_zeros() as usize;
        }
    }
    0
}

impl<const L: usize> Mont<L> {
    /// A context for the odd modulus `m` (big-endian bytes).
    pub fn new(m_be: &[u8]) -> Option<Self> {
        let m = from_be::<L>(m_be)?;
        if m[0] & 1 == 0 {
            return None;
        }
        let n = bits(&m).div_ceil(64);
        // -m^-1 mod 2^64 by Newton's iteration.
        let mut inv: u64 = 1;
        for _ in 0..6 {
            inv = inv.wrapping_mul(2u64.wrapping_sub(m[0].wrapping_mul(inv)));
        }
        let mut ctx = Mont { m, n, minv: inv.wrapping_neg(), r2: [0; L], one: [0; L] };
        // R mod m and R^2 mod m by doubling 1.
        let mut x = [0u64; L];
        x[0] = 1;
        for i in 0..128 * n {
            x = ctx.add(&x, &x);
            if i + 1 == 64 * n {
                ctx.one = x;
            }
        }
        ctx.r2 = x;
        Some(ctx)
    }

    /// (a + b) mod m, for a, b < m.
    pub fn add(&self, a: &[u64; L], b: &[u64; L]) -> [u64; L] {
        let mut r = *a;
        let carry = add_in(&mut r, b, self.n);
        if carry || ge(&r, &self.m, self.n) {
            sub_in(&mut r, &self.m, self.n);
        }
        r
    }

    /// (a - b) mod m, for a, b < m.
    pub fn sub(&self, a: &[u64; L], b: &[u64; L]) -> [u64; L] {
        let mut r = *a;
        if sub_in(&mut r, b, self.n) {
            add_in(&mut r, &self.m, self.n);
        }
        r
    }

    /// Montgomery product a * b / R mod m (coarsely integrated operand
    /// scanning).
    pub fn mul(&self, a: &[u64; L], b: &[u64; L]) -> [u64; L] {
        let n = self.n;
        let mut t = [0u64; 130];
        for &bi in &b[..n] {
            let mut c: u128 = 0;
            for j in 0..n {
                let v = t[j] as u128 + a[j] as u128 * bi as u128 + c;
                t[j] = v as u64;
                c = v >> 64;
            }
            let v = t[n] as u128 + c;
            t[n] = v as u64;
            t[n + 1] = (v >> 64) as u64;
            let q = t[0].wrapping_mul(self.minv);
            let v = t[0] as u128 + q as u128 * self.m[0] as u128;
            let mut c = v >> 64;
            for j in 1..n {
                let v = t[j] as u128 + q as u128 * self.m[j] as u128 + c;
                t[j - 1] = v as u64;
                c = v >> 64;
            }
            let v = t[n] as u128 + c;
            t[n - 1] = v as u64;
            t[n] = t[n + 1] + (v >> 64) as u64;
            t[n + 1] = 0;
        }
        let mut r = [0u64; L];
        r[..n].copy_from_slice(&t[..n]);
        if t[n] != 0 || ge(&r, &self.m, n) {
            sub_in(&mut r, &self.m, n);
        }
        r
    }

    /// Into Montgomery form; `a` must be below m.
    pub fn to_mont(&self, a: &[u64; L]) -> [u64; L] {
        self.mul(a, &self.r2)
    }

    pub fn from_mont(&self, a: &[u64; L]) -> [u64; L] {
        let mut one = [0u64; L];
        one[0] = 1;
        self.mul(a, &one)
    }

    /// base^exp, with base and result in Montgomery form; `exp` is
    /// big-endian bytes.
    pub fn pow(&self, base: &[u64; L], exp: &[u8]) -> [u64; L] {
        let mut r = self.one;
        for &byte in exp {
            for bit in (0..8).rev() {
                r = self.mul(&r, &r);
                if (byte >> bit) & 1 == 1 {
                    r = self.mul(&r, base);
                }
            }
        }
        r
    }

    /// The inverse of `a` (Montgomery form) for a prime modulus, by
    /// Fermat's little theorem.
    pub fn invert(&self, a: &[u64; L]) -> [u64; L] {
        let mut e = self.m;
        let two = {
            let mut t = [0u64; L];
            t[0] = 2;
            t
        };
        sub_in(&mut e, &two, self.n);
        let mut bytes = [0u8; 8 * 66];
        let len = 8 * self.n;
        to_be(&e, &mut bytes[..len]);
        self.pow(a, &bytes[..len])
    }

    /// Reduces a number below 2m into [0, m).
    pub fn reduce_once(&self, a: &[u64; L]) -> [u64; L] {
        let mut r = *a;
        if ge(&r, &self.m, self.n) {
            sub_in(&mut r, &self.m, self.n);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn small_modulus() {
        // m = 2^127 - 1 (a prime), n = 2 limbs.
        let mut bytes = [0xffu8; 16];
        bytes[0] = 0x7f;
        let m = Mont::<2>::new(&bytes).unwrap();
        let a = m.to_mont(&[12345, 0]);
        let b = m.to_mont(&[67890, 0]);
        assert_eq!(m.from_mont(&m.mul(&a, &b)), [12345 * 67890, 0]);
        let inv = m.invert(&a);
        assert_eq!(m.from_mont(&m.mul(&inv, &a)), [1, 0]);
        // 3^5 = 243.
        let three = m.to_mont(&[3, 0]);
        assert_eq!(m.from_mont(&m.pow(&three, &[5])), [243, 0]);
    }
}
