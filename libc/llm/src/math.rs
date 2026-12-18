//! Floating-point functions that `core` does not provide on a `no_std`
//! target: square root, exponential, logarithm, sine and cosine, and the
//! half-precision formats used by model files.
//!
//! FoddiOS programs are built for `x86_64-unknown-none`, which uses soft
//! floats, so every function here is written to need few operations. The
//! square root uses the SSE instruction directly (the kernel saves the SSE
//! registers of every thread, see `kernel/src/arch/x86_64/fpu.rs`).

/// Square root of `x` (`x` >= 0).
#[cfg(target_arch = "x86_64")]
pub fn sqrt(x: f32) -> f32 {
    let mut bits = x.to_bits();
    // SAFETY: SQRTSS only reads and writes XMM0, which is declared clobbered;
    // every x86-64 processor has SSE and the kernel enables it (CR4.OSFXSR)
    // and saves it per thread.
    unsafe {
        core::arch::asm!(
            "movd xmm0, {b:e}",
            "sqrtss xmm0, xmm0",
            "movd {b:e}, xmm0",
            b = inout(reg) bits,
            out("xmm0") _,
            options(nomem, nostack, pure),
        );
    }
    f32::from_bits(bits)
}

/// Square root of `x` (`x` >= 0), by Newton's method.
#[cfg(not(target_arch = "x86_64"))]
pub fn sqrt(x: f32) -> f32 {
    if x <= 0.0 {
        return 0.0;
    }
    let mut y = f32::from_bits((x.to_bits() >> 1) + 0x1fbd_1df5);
    for _ in 0..3 {
        y = 0.5 * (y + x / y);
    }
    y
}

/// Rounds to the nearest integer, halves away from zero (C `roundf`).
pub fn round(x: f32) -> f32 {
    if x.is_nan() || x.abs() >= 8_388_608.0 {
        return x;
    }
    let t = x.abs() + 0.5;
    let r = t as i32 as f32;
    if x < 0.0 { -r } else { r }
}

/// e^x for f32, accurate to about one unit in the last place.
pub fn exp(x: f32) -> f32 {
    if x.is_nan() {
        return x;
    }
    if x > 88.72 {
        return f32::INFINITY;
    }
    if x < -103.9 {
        return 0.0;
    }
    // x = n ln2 + r with |r| <= ln2/2.
    const LOG2E: f32 = core::f32::consts::LOG2_E;
    const LN2_HI: f32 = 0.693_145_75;
    const LN2_LO: f32 = 1.428_606_8e-6;
    let n = round(x * LOG2E);
    let r = (x - n * LN2_HI) - n * LN2_LO;
    // e^r by its Taylor polynomial up to r^7/7!.
    let p = 1.0
        + r * (1.0
            + r * (0.5
                + r * (1.0 / 6.0
                    + r * (1.0 / 24.0
                        + r * (1.0 / 120.0 + r * (1.0 / 720.0 + r * (1.0 / 5040.0)))))));
    let n = n as i32;
    // Scale by 2^n in two steps so that subnormal results are not lost.
    if n < -125 {
        p * f32::from_bits(((n + 125 + 127) as u32) << 23) * f32::from_bits(2 << 23)
    } else if n > 127 {
        p * f32::from_bits(((n - 1 + 127) as u32) << 23) * 2.0
    } else {
        p * f32::from_bits(((n + 127) as u32) << 23)
    }
}

/// Natural logarithm for f64 (`x` > 0), used for tables made once.
pub fn ln64(x: f64) -> f64 {
    if x.is_nan() || x <= 0.0 {
        return f64::NAN;
    }
    let mut bits = x.to_bits();
    let mut e: i64 = ((bits >> 52) & 0x7ff) as i64;
    if e == 0 {
        // Subnormal: normalize first.
        let y = x * (1u64 << 54) as f64;
        bits = y.to_bits();
        e = ((bits >> 52) & 0x7ff) as i64 - 54;
    }
    e -= 1023;
    // m in [1, 2), then moved to [sqrt(1/2), sqrt(2)).
    let mut m = f64::from_bits((bits & 0x000f_ffff_ffff_ffff) | 0x3ff0_0000_0000_0000);
    if m > core::f64::consts::SQRT_2 {
        m *= 0.5;
        e += 1;
    }
    // ln m = 2 atanh(s), s = (m - 1) / (m + 1), |s| < 0.172.
    let s = (m - 1.0) / (m + 1.0);
    let s2 = s * s;
    let mut term = s;
    let mut sum = 0.0;
    let mut k = 1.0;
    while k < 40.0 {
        sum += term / k;
        term *= s2;
        k += 2.0;
    }
    2.0 * sum + e as f64 * core::f64::consts::LN_2
}

/// e^x for f64, used for tables made once.
pub fn exp64(x: f64) -> f64 {
    if x.is_nan() {
        return x;
    }
    if x > 709.0 {
        return f64::INFINITY;
    }
    if x < -745.0 {
        return 0.0;
    }
    let n = (x * core::f64::consts::LOG2_E + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let r = x - n as f64 * core::f64::consts::LN_2;
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut k = 1.0;
    while k < 30.0 {
        term *= r / k;
        sum += term;
        k += 1.0;
    }
    // 2^n, split in two for large magnitudes.
    let half = n / 2;
    let pow = |e: i64| f64::from_bits(((e + 1023) as u64) << 52);
    sum * pow(half) * pow(n - half)
}

/// a^b for f64 (`a` > 0).
pub fn pow64(a: f64, b: f64) -> f64 {
    exp64(b * ln64(a))
}

/// Sine and cosine of `x` (f64), with the argument reduced modulo 2 pi.
pub fn sin_cos64(x: f64) -> (f64, f64) {
    use core::f64::consts::{FRAC_PI_2, PI, TAU};
    // Reduce to [-pi, pi].
    let k = (x / TAU + if x < 0.0 { -0.5 } else { 0.5 }) as i64;
    let mut r = x - k as f64 * TAU;
    // Reduce further to [-pi/2, pi/2], remembering the sign of the cosine.
    let mut csign = 1.0;
    if r > FRAC_PI_2 {
        r = PI - r;
        csign = -1.0;
    } else if r < -FRAC_PI_2 {
        r = -PI - r;
        csign = -1.0;
    }
    let r2 = r * r;
    // Taylor series, enough terms for |r| <= pi/2.
    let mut s = 0.0;
    let mut c = 0.0;
    let mut ts = r;
    let mut tc = 1.0;
    let mut n = 0.0;
    while n < 22.0 {
        s += ts;
        c += tc;
        ts *= -r2 / ((n + 2.0) * (n + 3.0));
        tc *= -r2 / ((n + 1.0) * (n + 2.0));
        n += 2.0;
    }
    (s, csign * c)
}

/// IEEE 754 half precision to f32 (integer operations only).
#[inline]
pub fn f16_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            // Subnormal: shift the mantissa up until its leading bit is the
            // implicit one.
            let mut e: u32 = 127 - 15 + 1;
            let mut m = man;
            while m & 0x400 == 0 {
                m <<= 1;
                e -= 1;
            }
            sign | (e << 23) | ((m & 0x3ff) << 13)
        }
    } else if exp == 0x1f {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 127 - 15) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

/// f32 to IEEE 754 half precision, rounding to nearest even.
pub fn f32_to_f16(x: f32) -> u16 {
    let b = x.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let half = 1u32 << (shift - 1);
        let rest = m & ((1 << shift) - 1);
        let mut r = m >> shift;
        if rest > half || (rest == half && r & 1 == 1) {
            r += 1;
        }
        return sign | r as u16;
    }
    let mut r = ((e as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    if rest > 0x1000 || (rest == 0x1000 && r & 1 == 1) {
        r += 1;
    }
    sign | r as u16
}

/// bfloat16 to f32.
pub fn bf16_to_f32(h: u16) -> f32 {
    f32::from_bits((h as u32) << 16)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn close(a: f64, b: f64, tol: f64) -> bool {
        (a - b).abs() <= tol * b.abs().max(1e-30)
    }

    #[test]
    fn exp_matches_std() {
        let mut x = -100.0f32;
        while x < 88.0 {
            let want = (x as f64).exp();
            assert!(close(exp(x) as f64, want, 3e-7), "exp({x}) = {} want {want}", exp(x));
            x += 0.137;
        }
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(exp(-200.0), 0.0);
    }

    #[test]
    fn sqrt_matches_std() {
        for i in 0..10_000 {
            let x = i as f32 * 0.731 + 1e-3;
            assert_eq!(sqrt(x), x.sqrt());
        }
    }

    #[test]
    fn f64_functions() {
        for i in 1..2000 {
            let x = i as f64 * 0.917;
            assert!(close(ln64(x), x.ln(), 1e-14), "ln {x}");
            assert!(close(exp64(x / 10.0), (x / 10.0).exp(), 1e-13));
            assert!(close(
                pow64(10000.0, -(i as f64) / 2000.0),
                10000f64.powf(-(i as f64) / 2000.0),
                1e-13
            ));
        }
        for i in -5000..5000 {
            let x = i as f64 * 1.37;
            let (s, c) = sin_cos64(x);
            assert!((s - x.sin()).abs() < 1e-11, "sin {x}");
            assert!((c - x.cos()).abs() < 1e-11, "cos {x}");
        }
    }

    #[test]
    fn rounding() {
        assert_eq!(round(2.5), 3.0);
        assert_eq!(round(-2.5), -3.0);
        assert_eq!(round(2.49), 2.0);
        assert_eq!(round(-0.4), -0.0);
    }

    #[test]
    fn half_precision_round_trip() {
        for h in 0..=u16::MAX {
            let f = f16_to_f32(h);
            if f.is_nan() {
                continue;
            }
            assert_eq!(f32_to_f16(f), h, "{h:#x}");
        }
        assert_eq!(f16_to_f32(0x3c00), 1.0);
        assert_eq!(f16_to_f32(0xc000), -2.0);
        assert_eq!(f16_to_f32(0x0001), 5.960_464_5e-8);
        assert_eq!(bf16_to_f32(0x3f80), 1.0);
    }
}
