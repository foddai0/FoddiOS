//! The inner loops on f32 vectors, with SSE on x86-64 (and AVX2 through
//! [`crate::kernels::level`] where the processor has it).
//!
//! FoddiOS programs are compiled with soft floats (`x86_64-unknown-none`),
//! where each f32 operation is a function call. These loops carry most of
//! the float work of a model (attention, f32 weights), so on x86-64 they
//! are written with SSE instructions in inline assembly, which the kernel
//! allows in every thread (it saves the SSE registers on each switch,
//! `kernel/src/arch/x86_64/fpu.rs`). The same code runs in the host tests.

/// The dot product of `a` and `b` (same length).
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    assert_eq!(a.len(), b.len());
    #[cfg(target_arch = "x86_64")]
    if crate::kernels::level() == crate::kernels::Level::Avx2 {
        let n16 = a.len() / 16;
        // SAFETY: the level was checked; both slices hold `n16 * 16` floats.
        let sum = unsafe { crate::avx2::dot16(a, b, n16) };
        return if a.len().is_multiple_of(16) {
            sum
        } else {
            sum + dot_sse(&a[n16 * 16..], &b[n16 * 16..])
        };
    }
    dot_sse(a, b)
}

fn dot_sse(a: &[f32], b: &[f32]) -> f32 {
    let n4 = a.len() / 4;
    let mut sum = dot4(a, b, n4);
    for i in n4 * 4..a.len() {
        sum += a[i] * b[i];
    }
    sum
}

#[cfg(target_arch = "x86_64")]
fn dot4(a: &[f32], b: &[f32], n4: usize) -> f32 {
    if n4 == 0 {
        return 0.0;
    }
    let out: u32;
    // SAFETY: the loop reads `n4 * 4` floats from each slice, which the
    // caller checked are that long (`n4 = len / 4`); unaligned loads
    // (MOVUPS) are used; only XMM0-XMM3 are written and they are declared
    // clobbered; no memory is written.
    unsafe {
        core::arch::asm!(
            "xorps xmm0, xmm0",
            "xorps xmm3, xmm3",
            "2:",
            "movups xmm1, [{a}]",
            "movups xmm2, [{b}]",
            "mulps xmm1, xmm2",
            "addps xmm0, xmm1",
            "add {a}, 16",
            "add {b}, 16",
            "dec {n}",
            "jnz 2b",
            "movaps xmm1, xmm0",
            "movhlps xmm1, xmm0",
            "addps xmm0, xmm1",
            "movaps xmm1, xmm0",
            "shufps xmm1, xmm1, 0x55",
            "addss xmm0, xmm1",
            "movd {o:e}, xmm0",
            a = inout(reg) a.as_ptr() => _,
            b = inout(reg) b.as_ptr() => _,
            n = inout(reg) n4 => _,
            o = out(reg) out,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            options(nostack, readonly),
        );
    }
    f32::from_bits(out)
}

#[cfg(not(target_arch = "x86_64"))]
fn dot4(a: &[f32], b: &[f32], n4: usize) -> f32 {
    let mut s = 0.0;
    for i in 0..n4 * 4 {
        s += a[i] * b[i];
    }
    s
}

/// `y += a * x` (same length).
pub fn axpy(y: &mut [f32], a: f32, x: &[f32]) {
    assert_eq!(x.len(), y.len());
    #[cfg(target_arch = "x86_64")]
    let (y, x) = if crate::kernels::level() == crate::kernels::Level::Avx2 {
        let n8 = x.len() / 8;
        // SAFETY: the level was checked; both slices hold `n8 * 8` floats.
        unsafe { crate::avx2::axpy8(y, a, x, n8) };
        (&mut y[n8 * 8..], &x[n8 * 8..])
    } else {
        (y, x)
    };
    let n4 = x.len() / 4;
    axpy4(y, a, x, n4);
    for i in n4 * 4..x.len() {
        y[i] += a * x[i];
    }
}

#[cfg(target_arch = "x86_64")]
fn axpy4(y: &mut [f32], a: f32, x: &[f32], n4: usize) {
    if n4 == 0 {
        return;
    }
    // SAFETY: reads `n4 * 4` floats of `x` and reads and writes as many of
    // `y`, both checked to be at least that long by the caller; `y` is a
    // unique borrow, so nothing else sees the writes; only XMM0-XMM2 are
    // used and declared clobbered.
    unsafe {
        core::arch::asm!(
            "movd xmm0, {a:e}",
            "shufps xmm0, xmm0, 0",
            "2:",
            "movups xmm1, [{x}]",
            "mulps xmm1, xmm0",
            "movups xmm2, [{y}]",
            "addps xmm2, xmm1",
            "movups [{y}], xmm2",
            "add {x}, 16",
            "add {y}, 16",
            "dec {n}",
            "jnz 2b",
            a = in(reg) a.to_bits(),
            x = inout(reg) x.as_ptr() => _,
            y = inout(reg) y.as_mut_ptr() => _,
            n = inout(reg) n4 => _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _,
            options(nostack),
        );
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn axpy4(y: &mut [f32], a: f32, x: &[f32], n4: usize) {
    for i in 0..n4 * 4 {
        y[i] += a * x[i];
    }
}

/// `y[i] *= a`.
pub fn scale(y: &mut [f32], a: f32) {
    let n4 = y.len() / 4;
    mul4(y, a, n4);
    for v in &mut y[n4 * 4..] {
        *v *= a;
    }
}

#[cfg(target_arch = "x86_64")]
fn mul4(y: &mut [f32], a: f32, n4: usize) {
    if n4 == 0 {
        return;
    }
    // SAFETY: reads and writes `n4 * 4` floats of the uniquely borrowed `y`,
    // which is that long; XMM0 and XMM1 are declared clobbered.
    unsafe {
        core::arch::asm!(
            "movd xmm0, {a:e}",
            "shufps xmm0, xmm0, 0",
            "2:",
            "movups xmm1, [{y}]",
            "mulps xmm1, xmm0",
            "movups [{y}], xmm1",
            "add {y}, 16",
            "dec {n}",
            "jnz 2b",
            a = in(reg) a.to_bits(),
            y = inout(reg) y.as_mut_ptr() => _,
            n = inout(reg) n4 => _,
            out("xmm0") _, out("xmm1") _,
            options(nostack),
        );
    }
}

#[cfg(not(target_arch = "x86_64"))]
fn mul4(y: &mut [f32], a: f32, n4: usize) {
    for v in &mut y[..n4 * 4] {
        *v *= a;
    }
}

/// The dot product of two i8 vectors of the same length, with SSE2 on
/// x86-64 (sign extension to 16 bits and PMADDWD).
pub fn dot_i8(a: &[i8], b: &[i8]) -> i32 {
    assert_eq!(a.len(), b.len());
    let n16 = a.len() / 16;
    let mut sum = dot_i8_16(a, b, n16);
    for i in n16 * 16..a.len() {
        sum += a[i] as i32 * b[i] as i32;
    }
    sum
}

#[cfg(target_arch = "x86_64")]
fn dot_i8_16(a: &[i8], b: &[i8], n16: usize) -> i32 {
    if n16 == 0 {
        return 0;
    }
    let out: u32;
    // SAFETY: reads `n16 * 16` bytes from each slice, which are that long
    // (`n16 = len / 16`), with unaligned loads; XMM0-XMM6 are declared
    // clobbered; no memory is written. Each PMADDWD lane sums two products
    // of at most 128 * 128, and the 32-bit lanes cannot overflow for any
    // vector shorter than 2^16 elements, far beyond a model's rows.
    unsafe {
        core::arch::asm!(
            "pxor xmm0, xmm0",
            "2:",
            "movdqu xmm1, [{a}]",
            "movdqu xmm2, [{b}]",
            // Sign-extend the low and high 8 bytes of each to 16 bits.
            "pxor xmm3, xmm3",
            "pcmpgtb xmm3, xmm1",
            "movdqa xmm4, xmm1",
            "punpcklbw xmm1, xmm3",
            "punpckhbw xmm4, xmm3",
            "pxor xmm5, xmm5",
            "pcmpgtb xmm5, xmm2",
            "movdqa xmm6, xmm2",
            "punpcklbw xmm2, xmm5",
            "punpckhbw xmm6, xmm5",
            "pmaddwd xmm1, xmm2",
            "pmaddwd xmm4, xmm6",
            "paddd xmm0, xmm1",
            "paddd xmm0, xmm4",
            "add {a}, 16",
            "add {b}, 16",
            "dec {n}",
            "jnz 2b",
            "pshufd xmm1, xmm0, 0x4e",
            "paddd xmm0, xmm1",
            "pshufd xmm1, xmm0, 0xb1",
            "paddd xmm0, xmm1",
            "movd {o:e}, xmm0",
            a = inout(reg) a.as_ptr() => _,
            b = inout(reg) b.as_ptr() => _,
            n = inout(reg) n16 => _,
            o = out(reg) out,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _,
            options(nostack, readonly),
        );
    }
    out as i32
}

#[cfg(not(target_arch = "x86_64"))]
fn dot_i8_16(a: &[i8], b: &[i8], n16: usize) -> i32 {
    let mut s = 0;
    for i in 0..n16 * 16 {
        s += a[i] as i32 * b[i] as i32;
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec::Vec;

    fn data(n: usize, seed: u32) -> Vec<f32> {
        let mut s = seed;
        (0..n)
            .map(|_| {
                s = s.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                (s >> 8) as f32 / (1u32 << 24) as f32 - 0.5
            })
            .collect()
    }

    #[test]
    fn float_loops() {
        for n in [0, 1, 3, 4, 7, 64, 129] {
            let a = data(n, 1);
            let b = data(n, 2);
            let want: f64 = a.iter().zip(&b).map(|(x, y)| *x as f64 * *y as f64).sum();
            assert!((dot(&a, &b) as f64 - want).abs() < 1e-4, "dot {n}");
            let mut y = b.clone();
            axpy(&mut y, 0.75, &a);
            for i in 0..n {
                assert!((y[i] - (b[i] + 0.75 * a[i])).abs() < 1e-6);
            }
            scale(&mut y, 2.0);
            for i in 0..n {
                assert!((y[i] - 2.0 * (b[i] + 0.75 * a[i])).abs() < 1e-5);
            }
        }
    }

    #[test]
    fn int_dot() {
        for n in [0, 5, 16, 32, 47, 256] {
            let a: Vec<i8> = (0..n).map(|i| ((i * 37 + 11) % 256) as u8 as i8).collect();
            let b: Vec<i8> = (0..n).map(|i| ((i * 91 + 200) % 256) as u8 as i8).collect();
            let want: i32 = a.iter().zip(&b).map(|(x, y)| *x as i32 * *y as i32).sum();
            assert_eq!(dot_i8(&a, &b), want, "{n}");
        }
        let a = [-128i8; 64];
        assert_eq!(dot_i8(&a, &a), 64 * 128 * 128);
    }
}
