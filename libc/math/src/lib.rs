//! Elementary functions on `f64` for FoddiOS programs.
//!
//! FoddiOS user programs are built without the floating-point unit
//! (`x86_64-unknown-none` uses soft floats) and `core` has no square root,
//! exponential or sine, so this crate computes them with plain arithmetic.
//! Each function reduces its argument to a small interval and sums a
//! series there:
//!
//! - `exp`: `x = k ln 2 + r` with `|r| <= ln 2 / 2`, Taylor series of
//!   `e^r`, then scaling by `2^k` through the exponent bits;
//! - `ln`: `x = m 2^e` with `m` in `[sqrt(1/2), sqrt(2))`, then
//!   `ln m = 2 atanh((m - 1) / (m + 1))`;
//! - `sin` and `cos`: `x = k pi/2 + r` with `|r| <= pi/4` (pi/2 split into
//!   three parts so that `k pi/2` is exact for `|k| < 2^20`), then the
//!   Taylor series of the quadrant's function;
//! - `atan`: `atan x = pi/2 - atan(1/x)` above 1 and
//!   `atan x = pi/6 + atan((x sqrt3 - 1) / (x + sqrt3))` above `tan(pi/12)`;
//! - `sqrt`: Newton's iteration from a guess made from the exponent bits,
//!   with a final correction to the nearest value.
//!
//! The results are within a few units in the last place of the exact
//! value over the ranges a calculator and a weather app use; the host
//! tests compare them with the standard library. Arguments of `sin`,
//! `cos` and `tan` above about 10^6 lose accuracy (no Payne-Hanek
//! reduction).

#![no_std]

pub const PI: f64 = core::f64::consts::PI;
pub const E: f64 = core::f64::consts::E;
pub const LN_2: f64 = core::f64::consts::LN_2;
pub const LN_10: f64 = core::f64::consts::LN_10;
pub const FRAC_PI_2: f64 = core::f64::consts::FRAC_PI_2;

/// ln 2 in two parts: `LN2_HI` has its low 21 bits clear, so `k * LN2_HI`
/// is exact for every exponent `k`.
const LN2_HI: f64 = 0.6931471803691238;
const LN2_LO: f64 = 1.9082149292705877e-10;
const LOG2_E: f64 = core::f64::consts::LOG2_E;
const LOG10_E: f64 = core::f64::consts::LOG10_E;
/// pi/2 in three parts with their low 21 bits clear.
const PIO2_1: f64 = 1.5707963267341256;
const PIO2_2: f64 = 6.077100506303966e-11;
const PIO2_3: f64 = 2.0222662487959506e-21;
const FRAC_2_PI: f64 = core::f64::consts::FRAC_2_PI;
const FRAC_PI_6: f64 = core::f64::consts::FRAC_PI_6;
const SQRT_3: f64 = 1.7320508075688772;
/// tan(pi/12) = 2 - sqrt(3).
const TAN_PI_12: f64 = 0.2679491924311227;

const EXP_MASK: u64 = 0x7ff0_0000_0000_0000;
const MANT_MASK: u64 = 0x000f_ffff_ffff_ffff;

pub fn is_nan(x: f64) -> bool {
    x.is_nan()
}

pub fn is_finite(x: f64) -> bool {
    x.to_bits() & EXP_MASK != EXP_MASK
}

pub fn abs(x: f64) -> f64 {
    f64::from_bits(x.to_bits() & !(1 << 63))
}

/// `x` rounded towards zero.
pub fn trunc(x: f64) -> f64 {
    let bits = x.to_bits();
    let e = ((bits >> 52) & 0x7ff) as i32 - 1023;
    if e >= 52 {
        return x; // already whole (or infinite or NaN)
    }
    if e < 0 {
        return f64::from_bits(bits & (1 << 63)); // signed zero
    }
    f64::from_bits(bits & !(MANT_MASK >> e))
}

pub fn floor(x: f64) -> f64 {
    let t = trunc(x);
    if t > x { t - 1.0 } else { t }
}

pub fn ceil(x: f64) -> f64 {
    let t = trunc(x);
    if t < x { t + 1.0 } else { t }
}

/// Rounds half away from zero.
pub fn round(x: f64) -> f64 {
    let t = trunc(x);
    let rest = x - t;
    if rest >= 0.5 {
        t + 1.0
    } else if rest <= -0.5 {
        t - 1.0
    } else {
        t
    }
}

/// The remainder of `x / y` with the sign of `x` (as C's `fmod`), exact.
pub fn fmod(x: f64, y: f64) -> f64 {
    if is_nan(x) || is_nan(y) || !is_finite(x) || y == 0.0 {
        return f64::NAN;
    }
    let ay = abs(y);
    let mut r = abs(x);
    if !is_finite(ay) || r < ay {
        return x;
    }
    // Subtract the largest power-of-two multiple of y that fits, each step
    // exact, until the rest is below y.
    while r >= ay {
        let mut m = ay;
        while m <= r / 2.0 {
            m *= 2.0;
        }
        r -= m;
    }
    if x < 0.0 { -r } else { r }
}

/// `x * 2^n`, through the exponent bits, with overflow to infinity and
/// gradual underflow.
pub fn scale2(mut x: f64, mut n: i32) -> f64 {
    // Steps that keep each multiplication exact (powers of two).
    while n > 1023 {
        x *= f64::from_bits(0x7fe0_0000_0000_0000); // 2^1023
        n -= 1023;
        if !is_finite(x) {
            return x;
        }
    }
    while n < -1022 {
        x *= f64::from_bits(0x0010_0000_0000_0000); // 2^-1022
        n += 1022;
        if x == 0.0 {
            return x;
        }
    }
    x * f64::from_bits(((n + 1023) as u64) << 52)
}

pub fn sqrt(x: f64) -> f64 {
    if is_nan(x) || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 || !is_finite(x) {
        return x;
    }
    // x = m * 4^k with m in [1, 4): sqrt(x) = sqrt(m) * 2^k.
    let (m, e) = frexp(x); // m in [0.5, 1)
    let (m, e) = if e % 2 != 0 { (m * 2.0, e - 1) } else { (m, e) }; // m in [0.5, 2)
    let k = e / 2;
    // Linear first guess, then Newton: each step doubles the correct bits.
    let mut r = 0.41731 + 0.59016 * m;
    for _ in 0..5 {
        r = 0.5 * (r + m / r);
    }
    let r = scale2(r, k);
    // The nearest double: try the neighbours.
    let up = f64::from_bits(r.to_bits() + 1);
    let down = f64::from_bits(r.to_bits() - 1);
    let err = |c: f64| abs(square_minus(c, x));
    let mut best = r;
    if err(up) < err(best) {
        best = up;
    }
    if err(down) < err(best) {
        best = down;
    }
    best
}

/// `c * c - x` without rounding the square first (Dekker's product: `c`
/// is split into two halves whose products are exact).
fn square_minus(c: f64, x: f64) -> f64 {
    let t = c * 134217729.0; // 2^27 + 1
    let hi = t - (t - c);
    let lo = c - hi;
    let p = c * c;
    let err = ((hi * hi - p) + 2.0 * hi * lo) + lo * lo;
    (p - x) + err
}

pub fn cbrt(x: f64) -> f64 {
    if x == 0.0 || !is_finite(x) {
        return x;
    }
    let a = abs(x);
    let mut r = exp(ln(a) / 3.0);
    // Newton refinement of r^3 = a.
    r -= (r * r * r - a) / (3.0 * r * r);
    if x < 0.0 { -r } else { r }
}

/// `x = m * 2^e` with `m` in `[0.5, 1)`, for finite nonzero `x`.
fn frexp(x: f64) -> (f64, i32) {
    let mut bits = x.to_bits();
    let mut e = ((bits >> 52) & 0x7ff) as i32;
    let mut adjust = 0;
    if e == 0 {
        // Subnormal: normalise first.
        bits = (x * f64::from_bits(0x4350_0000_0000_0000)).to_bits(); // 2^54
        e = ((bits >> 52) & 0x7ff) as i32;
        adjust = -54;
    }
    let m = f64::from_bits((bits & !EXP_MASK) | (1022u64 << 52));
    (m, e - 1022 + adjust)
}

pub fn exp(x: f64) -> f64 {
    if is_nan(x) {
        return x;
    }
    if x > 709.8 {
        return f64::INFINITY;
    }
    if x < -745.2 {
        return 0.0;
    }
    let k = round(x * LOG2_E);
    let r = (x - k * LN2_HI) - k * LN2_LO;
    // Taylor series of e^r, |r| <= 0.347, in Horner form: the terms past
    // r^17 / 17! are far below 2^-53.
    let mut sum = 1.0;
    for n in (1..18).rev() {
        sum = 1.0 + r * sum / n as f64;
    }
    scale2(sum, k as i32)
}

/// e^x - 1, accurate near zero.
pub fn exp_m1(x: f64) -> f64 {
    if abs(x) < 0.3 {
        let mut term = x;
        let mut sum = x;
        for n in 2..20 {
            term *= x / n as f64;
            sum += term;
        }
        sum
    } else {
        exp(x) - 1.0
    }
}

pub fn ln(x: f64) -> f64 {
    if is_nan(x) || x < 0.0 {
        return f64::NAN;
    }
    if x == 0.0 {
        return f64::NEG_INFINITY;
    }
    if !is_finite(x) {
        return x;
    }
    let (mut m, mut e) = frexp(x);
    // m in [sqrt(1/2), sqrt(2)).
    if m < core::f64::consts::FRAC_1_SQRT_2 {
        m *= 2.0;
        e -= 1;
    }
    let s = (m - 1.0) / (m + 1.0); // |s| < 0.1716
    let s2 = s * s;
    let mut term = s;
    let mut sum = 0.0;
    let mut n = 1.0;
    // Odd powers up to s^31: the next term is below 1e-24.
    for _ in 0..16 {
        sum += term / n;
        term *= s2;
        n += 2.0;
    }
    let e = e as f64;
    e * LN2_HI + (2.0 * sum + e * LN2_LO)
}

pub fn log10(x: f64) -> f64 {
    // Exact for powers of ten, as a calculator user expects.
    let l = ln(x) * LOG10_E;
    let r = round(l);
    if abs(l - r) < 1e-13 && r.abs() < 300.0 && pow_int(10.0, r as i32) == x {
        return r;
    }
    l
}

pub fn log2(x: f64) -> f64 {
    let (m, e) = frexp(x);
    if x > 0.0 && is_finite(x) && m == 0.5 {
        return (e - 1) as f64;
    }
    ln(x) * LOG2_E
}

/// `x^n` by repeated squaring.
pub fn pow_int(x: f64, n: i32) -> f64 {
    let mut base = if n < 0 { 1.0 / x } else { x };
    let mut n = n.unsigned_abs();
    let mut acc = 1.0;
    while n > 0 {
        if n & 1 == 1 {
            acc *= base;
        }
        base *= base;
        n >>= 1;
    }
    acc
}

pub fn pow(x: f64, y: f64) -> f64 {
    if y == 0.0 {
        return 1.0;
    }
    if is_nan(x) || is_nan(y) {
        return f64::NAN;
    }
    let whole = trunc(y) == y;
    if whole && abs(y) <= 64.0 {
        return pow_int(x, y as i32);
    }
    if x == 0.0 {
        return if y > 0.0 { 0.0 } else { f64::INFINITY };
    }
    if x < 0.0 {
        if !whole {
            return f64::NAN;
        }
        // Odd whole powers keep the sign.
        let odd = abs(y) < 9.007199254740992e15 && fmod(y, 2.0) != 0.0;
        let r = pow(-x, y);
        return if odd { -r } else { r };
    }
    if whole && abs(y) < 2147483647.0 {
        // Exact steps where repeated squaring stays accurate.
        let r = pow_int(x, y as i32);
        if is_finite(r) && r != 0.0 {
            return r;
        }
    }
    exp(y * ln(x))
}

/// sin and cos of the reduced argument, |r| <= pi/4 (plus a little).
fn sin_kernel(r: f64) -> f64 {
    let r2 = r * r;
    let mut term = r;
    let mut sum = r;
    let mut n = 1.0;
    for _ in 0..10 {
        term *= -r2 / ((n + 1.0) * (n + 2.0));
        sum += term;
        n += 2.0;
    }
    sum
}

fn cos_kernel(r: f64) -> f64 {
    let r2 = r * r;
    let mut term = 1.0;
    let mut sum = 1.0;
    let mut n = 0.0;
    for _ in 0..10 {
        term *= -r2 / ((n + 1.0) * (n + 2.0));
        sum += term;
        n += 2.0;
    }
    sum
}

/// `x = k pi/2 + r`: returns `(k mod 4, r)`.
fn reduce(x: f64) -> (u32, f64) {
    if abs(x) <= core::f64::consts::FRAC_PI_4 {
        return (0, x);
    }
    let k = round(x * FRAC_2_PI);
    let r = ((x - k * PIO2_1) - k * PIO2_2) - k * PIO2_3;
    let q = fmod(k, 4.0);
    let q = if q < 0.0 { q + 4.0 } else { q };
    (q as u32, r)
}

pub fn sin(x: f64) -> f64 {
    if !is_finite(x) {
        return f64::NAN;
    }
    match reduce(x) {
        (0, r) => sin_kernel(r),
        (1, r) => cos_kernel(r),
        (2, r) => -sin_kernel(r),
        (_, r) => -cos_kernel(r),
    }
}

pub fn cos(x: f64) -> f64 {
    if !is_finite(x) {
        return f64::NAN;
    }
    match reduce(x) {
        (0, r) => cos_kernel(r),
        (1, r) => -sin_kernel(r),
        (2, r) => -cos_kernel(r),
        (_, r) => sin_kernel(r),
    }
}

pub fn tan(x: f64) -> f64 {
    if !is_finite(x) {
        return f64::NAN;
    }
    let (q, r) = reduce(x);
    let (s, c) = (sin_kernel(r), cos_kernel(r));
    if q % 2 == 0 { s / c } else { -c / s }
}

pub fn atan(x: f64) -> f64 {
    if is_nan(x) {
        return x;
    }
    let neg = x < 0.0;
    let mut a = abs(x);
    let mut offset = 0.0;
    let mut flip = false;
    if a > 1.0 {
        a = 1.0 / a;
        flip = true;
    }
    if a > TAN_PI_12 {
        a = (a * SQRT_3 - 1.0) / (a + SQRT_3);
        offset = FRAC_PI_6;
    }
    // Series for |a| <= 0.268: odd powers to a^41.
    let a2 = a * a;
    let mut term = a;
    let mut sum = 0.0;
    let mut n = 1.0;
    for _ in 0..21 {
        sum += term / n;
        term *= -a2;
        n += 2.0;
    }
    let mut r = offset + sum;
    if flip {
        r = FRAC_PI_2 - r;
    }
    if neg { -r } else { r }
}

/// The angle of the point (x, y), in `(-pi, pi]`.
pub fn atan2(y: f64, x: f64) -> f64 {
    if is_nan(x) || is_nan(y) {
        return f64::NAN;
    }
    if x == 0.0 {
        return if y > 0.0 {
            FRAC_PI_2
        } else if y < 0.0 {
            -FRAC_PI_2
        } else {
            0.0
        };
    }
    let a = atan(y / x);
    if x > 0.0 {
        a
    } else if y >= 0.0 {
        a + PI
    } else {
        a - PI
    }
}

pub fn asin(x: f64) -> f64 {
    if !(-1.0..=1.0).contains(&x) {
        return f64::NAN;
    }
    atan2(x, sqrt((1.0 - x) * (1.0 + x)))
}

pub fn acos(x: f64) -> f64 {
    if !(-1.0..=1.0).contains(&x) {
        return f64::NAN;
    }
    atan2(sqrt((1.0 - x) * (1.0 + x)), x)
}

pub fn sinh(x: f64) -> f64 {
    if abs(x) < 1.0 {
        let e = exp_m1(x);
        // (e^x - e^-x)/2 = (e + e/(e+1)) / 2 with e = e^x - 1.
        return (e + e / (e + 1.0)) / 2.0;
    }
    let e = exp(x);
    (e - 1.0 / e) / 2.0
}

pub fn cosh(x: f64) -> f64 {
    let e = exp(abs(x));
    (e + 1.0 / e) / 2.0
}

pub fn tanh(x: f64) -> f64 {
    if abs(x) > 20.0 {
        return if x > 0.0 { 1.0 } else { -1.0 };
    }
    let e = exp_m1(2.0 * x);
    e / (e + 2.0)
}

/// `n!` for whole `n` from 0 to 170; `None` otherwise.
pub fn factorial(n: f64) -> Option<f64> {
    if !(0.0..=170.0).contains(&n) || trunc(n) != n {
        return None;
    }
    let mut acc = 1.0;
    let mut i = 2.0;
    while i <= n {
        acc *= i;
        i += 1.0;
    }
    Some(acc)
}

pub fn hypot(x: f64, y: f64) -> f64 {
    let (a, b) = (abs(x), abs(y));
    let (big, small) = if a > b { (a, b) } else { (b, a) };
    if big == 0.0 {
        return 0.0;
    }
    let q = small / big;
    big * sqrt(1.0 + q * q)
}

pub fn to_radians(deg: f64) -> f64 {
    deg * (PI / 180.0)
}

pub fn to_degrees(rad: f64) -> f64 {
    rad * (180.0 / PI)
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;

    /// Distance in units in the last place.
    fn ulps(a: f64, b: f64) -> u64 {
        if a == b {
            return 0;
        }
        if is_nan(a) && is_nan(b) {
            return 0;
        }
        let key = |v: f64| {
            let bits = v.to_bits() as i64;
            if bits < 0 { i64::MIN - bits } else { bits }
        };
        key(a).abs_diff(key(b))
    }

    fn sweep(lo: f64, hi: f64, n: usize) -> impl Iterator<Item = f64> {
        (0..=n).map(move |i| lo + (hi - lo) * i as f64 / n as f64)
    }

    fn check(name: &str, ours: fn(f64) -> f64, std: fn(f64) -> f64, xs: &[f64], max: u64) {
        let mut worst = (0, 0.0);
        for &x in xs {
            let (a, b) = (ours(x), std(x));
            // Near zero crossings compare absolutely.
            let u = if abs(a - b) <= 1e-15 { 0 } else { ulps(a, b) };
            if u > worst.0 {
                worst = (u, x);
            }
        }
        std::println!("{name}: worst {} ulps at {:e}", worst.0, worst.1);
        assert!(worst.0 <= max, "{name}({:e}) is {} ulps off", worst.1, worst.0);
    }

    fn values(lo: f64, hi: f64) -> std::vec::Vec<f64> {
        sweep(lo, hi, 20000).collect()
    }

    fn logspace(lo: i32, hi: i32) -> std::vec::Vec<f64> {
        let mut v = std::vec::Vec::new();
        for e in lo..hi {
            for k in 1..100 {
                v.push((1.0 + k as f64 * 0.0913) * 10f64.powi(e));
            }
        }
        v
    }

    #[test]
    fn rounding() {
        for x in [-2.5, -1.5, -0.5, -0.2, 0.0, 0.2, 0.5, 1.5, 2.5, 1e20, -3.7, 4503599627370497.0] {
            assert_eq!(trunc(x), x.trunc(), "trunc {x}");
            assert_eq!(floor(x), x.floor(), "floor {x}");
            assert_eq!(ceil(x), x.ceil(), "ceil {x}");
            assert_eq!(round(x), x.round(), "round {x}");
        }
        assert_eq!(fmod(7.5, 2.0), 1.5);
        assert_eq!(fmod(-7.5, 2.0), -1.5);
        assert_eq!(fmod(1e17, 3.0), 1e17f64 % 3.0);
    }

    #[test]
    fn roots() {
        let xs = logspace(-300, 300);
        check("sqrt", sqrt, f64::sqrt, &xs, 0);
        check("cbrt", cbrt, f64::cbrt, &xs, 2);
        assert!(is_nan(sqrt(-1.0)));
        assert_eq!(sqrt(4.0), 2.0);
        assert_eq!(sqrt(5e-324), 5e-324f64.sqrt());
    }

    #[test]
    fn exponentials() {
        check("exp", exp, f64::exp, &values(-700.0, 700.0), 4);
        check("exp", exp, f64::exp, &values(-1.0, 1.0), 2);
        check("exp_m1", exp_m1, f64::exp_m1, &values(-1.0, 1.0), 2);
        let xs = logspace(-300, 300);
        check("ln", ln, f64::ln, &xs, 1);
        check("log10", log10, f64::log10, &xs, 2);
        check("log2", log2, f64::log2, &xs, 2);
        assert_eq!(log10(1000.0), 3.0);
        assert_eq!(log10(1e-5), -5.0);
        assert_eq!(exp(0.0), 1.0);
        assert_eq!(ln(1.0), 0.0);
    }

    #[test]
    fn powers() {
        for &x in &[0.5, 1.5, 2.0, 3.7, 10.0, 123.456] {
            for &y in &[-3.0, -0.5, 0.25, 1.0 / 3.0, 2.0, 7.5, 30.0, 100.0] {
                let (a, b) = (pow(x, y), x.powf(y));
                assert!(ulps(a, b) <= 64, "pow({x}, {y}) = {a}, expected {b}");
            }
        }
        assert_eq!(pow(2.0, 10.0), 1024.0);
        assert_eq!(pow(-2.0, 3.0), -8.0);
        assert!(is_nan(pow(-2.0, 0.5)));
        assert_eq!(pow(0.0, -1.0), f64::INFINITY);
    }

    #[test]
    fn trigonometry() {
        let xs = values(-1000.0, 1000.0);
        check("sin", sin, f64::sin, &xs, 2);
        check("cos", cos, f64::cos, &xs, 2);
        check("tan", tan, f64::tan, &values(-10.0, 10.0), 8);
        check("atan", atan, f64::atan, &values(-50.0, 50.0), 2);
        check("asin", asin, f64::asin, &values(-1.0, 1.0), 4);
        check("acos", acos, f64::acos, &values(-1.0, 1.0), 4);
        for &(y, x) in
            &[(1.0, 1.0), (1.0, -1.0), (-1.0, -1.0), (-1.0, 1.0), (0.0, -1.0), (3.0, 0.5)]
        {
            let (a, b) = (atan2(y, x), f64::atan2(y, x));
            assert!(ulps(a, b) <= 2, "atan2({y}, {x}) = {a}, expected {b}");
        }
    }

    #[test]
    fn hyperbolic() {
        let xs = values(-20.0, 20.0);
        check("sinh", sinh, f64::sinh, &xs, 8);
        check("cosh", cosh, f64::cosh, &xs, 8);
        check("tanh", tanh, f64::tanh, &xs, 8);
    }

    #[test]
    fn factorials() {
        assert_eq!(factorial(0.0), Some(1.0));
        assert_eq!(factorial(10.0), Some(3628800.0));
        assert!(factorial(170.0).unwrap().is_finite());
        assert_eq!(factorial(171.0), None);
        assert_eq!(factorial(2.5), None);
        assert_eq!(hypot(3.0, 4.0), 5.0);
    }
}
