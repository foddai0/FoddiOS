//! Fixed-point arithmetic. Programs are built without floating point
//! (the `x86_64-unknown-none` target), so lengths are 16.16 numbers and
//! angles are 1/65536 of a turn.

/// 1.0 as a 16.16 number.
pub const ONE: i32 = 1 << 16;
/// A full turn.
pub const TURN: i32 = 1 << 16;

/// A whole number as 16.16.
pub const fn fx(v: i32) -> i32 {
    v << 16
}

/// `a * b` in 16.16.
#[inline]
pub fn mul(a: i32, b: i32) -> i32 {
    ((a as i64 * b as i64) >> 16) as i32
}

/// `a / b` in 16.16; a zero divisor gives the largest value.
#[inline]
pub fn div(a: i32, b: i32) -> i32 {
    if b == 0 {
        return if a < 0 { i32::MIN } else { i32::MAX };
    }
    (((a as i64) << 16) / b as i64).clamp(i32::MIN as i64, i32::MAX as i64) as i32
}

const QUARTER: usize = 1024;

/// sin(x) for x in 0..=pi/2 by its Taylor series, in 2.30 fixed point.
const fn sin_q30(i: usize) -> i64 {
    // x = i/QUARTER * pi/2 in 2.30.
    const HALF_PI: i64 = 1_686_629_713; // pi/2 * 2^30
    let x = HALF_PI * i as i64 / QUARTER as i64;
    let x2 = (x * x) >> 30;
    let mut term = x;
    let mut sum = x;
    let mut k = 1;
    while k < 8 {
        term = -(((term * x2) >> 30) / ((2 * k) * (2 * k + 1)));
        sum += term;
        k += 1;
    }
    sum
}

const fn sin_table() -> [i32; QUARTER + 1] {
    let mut t = [0i32; QUARTER + 1];
    let mut i = 0;
    while i <= QUARTER {
        t[i] = ((sin_q30(i) + (1 << 13)) >> 14) as i32;
        i += 1;
    }
    t[QUARTER] = ONE;
    t
}

static SIN: [i32; QUARTER + 1] = sin_table();

/// The sine of an angle (65536 to the turn) as 16.16.
pub fn sin(a: i32) -> i32 {
    let a = a & 0xffff;
    let quadrant = a >> 14;
    let r = a & 0x3fff;
    // 16384 steps to the quarter turn, 1024 table steps: 16 between entries.
    let at = |r: i32| {
        let i = (r >> 4) as usize;
        let f = r & 15;
        SIN[i] + (((SIN[(i + 1).min(QUARTER)] - SIN[i]) * f) >> 4)
    };
    match quadrant {
        0 => at(r),
        1 => at(0x4000 - r),
        2 => -at(r),
        _ => -at(0x4000 - r),
    }
}

/// The cosine of an angle as 16.16.
pub fn cos(a: i32) -> i32 {
    sin(a + 0x4000)
}

/// The integer square root.
pub fn isqrt(v: u64) -> u64 {
    if v < 2 {
        return v;
    }
    let mut x = 1u64 << (v.ilog2() / 2 + 1);
    loop {
        let y = (x + v / x) / 2;
        if y >= x {
            return x;
        }
        x = y;
    }
}

/// The square root of a 16.16 number.
pub fn sqrt(v: i32) -> i32 {
    isqrt((v.max(0) as u64) << 16) as i32
}

/// The length of a 16.16 vector.
pub fn hypot(x: i32, y: i32) -> i32 {
    isqrt((x as i64 * x as i64 + y as i64 * y as i64) as u64) as i32
}

/// The angle of the vector (x, y), 65536 to the turn, measured from +x
/// towards +y.
pub fn atan2(y: i32, x: i32) -> i32 {
    if x == 0 && y == 0 {
        return 0;
    }
    // Reduce to the first octant, where atan(t) for t in 0..=1 is close to
    // t * (pi/4 + 0.273 * (1 - t)) (error under 0.3 degrees).
    let (ax, ay) = ((x as i64).abs(), (y as i64).abs());
    let (lo, hi) = if ax > ay { (ay, ax) } else { (ax, ay) };
    let t = (lo << 16) / hi; // 0..=65536
    // In turns: atan(t) / 2pi = t * (1/8 + 0.0434 * (1 - t)).
    let a = (t * (8192 + ((2847 * (65536 - t)) >> 16))) >> 16;
    let a = if ax > ay { a } else { 16384 - a };
    let a = if x < 0 { 32768 - a } else { a };
    (if y < 0 { -a } else { a }) as i32 & 0xffff
}

/// The signed difference between two angles, in -32768..32768.
pub fn angle_diff(a: i32, b: i32) -> i32 {
    ((a - b + 0x8000) & 0xffff) - 0x8000
}

/// A small pseudo-random generator (xorshift), for move choice among equal
/// moves and for scenery; not for anything secret.
#[derive(Clone, Copy)]
pub struct Rng(pub u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed | 1)
    }

    pub fn bits(&mut self) -> u32 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        (x >> 24) as u32
    }

    /// A number in `0..n`.
    pub fn below(&mut self, n: u32) -> u32 {
        if n == 0 { 0 } else { self.bits() % n }
    }

    /// A number in `-n..=n`.
    pub fn spread(&mut self, n: i32) -> i32 {
        if n <= 0 { 0 } else { self.below(2 * n as u32 + 1) as i32 - n }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trigonometry() {
        for deg in 0..720 {
            let a = (deg as i64 * 65536 / 360) as i32;
            let exact = (deg as f64).to_radians().sin();
            assert!((sin(a) as f64 / 65536.0 - exact).abs() < 0.0005, "sin {deg}");
            let exact = (deg as f64).to_radians().cos();
            assert!((cos(a) as f64 / 65536.0 - exact).abs() < 0.0005, "cos {deg}");
        }
    }

    #[test]
    fn roots_and_angles() {
        assert_eq!(isqrt(0), 0);
        assert_eq!(isqrt(15), 3);
        assert_eq!(isqrt(16), 4);
        assert_eq!(isqrt(u32::MAX as u64 * u32::MAX as u64), u32::MAX as u64);
        assert_eq!(sqrt(fx(9)), fx(3));
        assert_eq!(hypot(fx(3), fx(4)), fx(5));
        for deg in (-179..180).step_by(7) {
            let r = (deg as f64).to_radians();
            let a = atan2((r.sin() * 65536.0) as i32, (r.cos() * 65536.0) as i32);
            let want = ((deg as f64 / 360.0 * 65536.0) as i32) & 0xffff;
            assert!(angle_diff(a, want).abs() < 80, "atan2 {deg}: {a} vs {want}");
        }
        assert_eq!(angle_diff(100, 65500), 136);
    }
}
