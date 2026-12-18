//! Fused row-times-vector kernels for the quantized formats (x86-64,
//! SSE2). Each 32-value group of a row is unpacked to bytes inside the
//! XMM registers, multiplied with the activation's 8-bit values (sign
//! extension and PMADDWD), turned into floats and scaled, all in one
//! assembly block, so no unpacked copy of the weights is written to
//! memory and nothing is summed horizontally until the row ends.
//!
//! The integer products are the same as in `quant::dot_row_ref`; only the
//! order of the float additions differs. Offsets of the unsigned formats
//! (Q4_0 and Q5_0 subtract 8 and 16, Q4_1, Q5_1, Q4_K and Q5_K add a
//! minimum) are applied once per group with the activation block's sum.

use crate::quant::{QVec, Type, half, k_group_scale_min};

#[repr(C, align(16))]
struct Consts {
    low4: [u8; 16],
    bit16: [u8; 16],
    bits: [u8; 16],
    low2: [u8; 16],
    b32: [u8; 16],
    /// `1 << g` in every byte, for the high bits of Q5_K group `g`.
    q5k: [[u8; 16]; 8],
}

static C: Consts = Consts {
    low4: [0x0f; 16],
    bit16: [0x10; 16],
    bits: [1, 2, 4, 8, 16, 32, 64, 128, 1, 2, 4, 8, 16, 32, 64, 128],
    low2: [0x03; 16],
    b32: [32; 16],
    q5k: [[1; 16], [2; 16], [4; 16], [8; 16], [16; 16], [32; 16], [64; 16], [128; 16]],
};

/// The common end of every group: XMM1 and XMM2 hold the group's 32
/// weights as signed bytes (values 0-15 and 16-31); they are multiplied
/// with the 32 activation bytes at `x`, the two halves scaled by `s[0]`
/// and `s[1]`, and added to the four floats at `acc`. With SSSE3 the
/// products are made by PMADDUBSW on the weights' absolute values and the
/// activations with the weights' signs (no 16-bit lane can saturate:
/// |w| <= 128, |x| <= 127); without it, by sign extension and PMADDWD.
macro_rules! group {
    ($ssse3:expr; $($pre:literal,)* ; $($ops:tt)*) => {
        // SAFETY (for every use): the caller passes pointers to at least
        // 32 activation bytes (`x`), two f32 scales (`s`), four f32
        // accumulators (`acc`) and the group's weight bytes; XMM0-XMM7 are
        // declared clobbered, and only `acc` is written. The SSSE3 tail
        // runs only when CPUID reports SSSE3.
        if $ssse3 {
            core::arch::asm!(
                $($pre,)*
                "movdqu xmm3, [{x}]",
                "movdqu xmm4, [{x} + 16]",
                "psignb xmm3, xmm1",
                "psignb xmm4, xmm2",
                "pabsb xmm1, xmm1",
                "pabsb xmm2, xmm2",
                "pmaddubsw xmm1, xmm3",
                "pmaddubsw xmm2, xmm4",
                "pcmpeqw xmm7, xmm7",
                "psrlw xmm7, 15",
                "pmaddwd xmm1, xmm7",
                "pmaddwd xmm2, xmm7",
                "cvtdq2ps xmm1, xmm1",
                "cvtdq2ps xmm2, xmm2",
                "movss xmm5, [{s}]",
                "shufps xmm5, xmm5, 0",
                "mulps xmm1, xmm5",
                "movss xmm6, [{s} + 4]",
                "shufps xmm6, xmm6, 0",
                "mulps xmm2, xmm6",
                "addps xmm1, xmm2",
                "movups xmm5, [{acc}]",
                "addps xmm5, xmm1",
                "movups [{acc}], xmm5",
                $($ops)*
                out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
                options(nostack),
            )
        } else {
            core::arch::asm!(
                $($pre,)*
                "movdqu xmm3, [{x}]",
                "movdqu xmm4, [{x} + 16]",
                "pxor xmm5, xmm5",
                "pcmpgtb xmm5, xmm1",
                "movdqa xmm6, xmm1",
                "punpcklbw xmm1, xmm5",
                "punpckhbw xmm6, xmm5",
                "pxor xmm5, xmm5",
                "pcmpgtb xmm5, xmm3",
                "movdqa xmm0, xmm3",
                "punpcklbw xmm3, xmm5",
                "punpckhbw xmm0, xmm5",
                "pmaddwd xmm1, xmm3",
                "pmaddwd xmm6, xmm0",
                "paddd xmm1, xmm6",
                "pxor xmm5, xmm5",
                "pcmpgtb xmm5, xmm2",
                "movdqa xmm6, xmm2",
                "punpcklbw xmm2, xmm5",
                "punpckhbw xmm6, xmm5",
                "pxor xmm5, xmm5",
                "pcmpgtb xmm5, xmm4",
                "movdqa xmm0, xmm4",
                "punpcklbw xmm4, xmm5",
                "punpckhbw xmm0, xmm5",
                "pmaddwd xmm2, xmm4",
                "pmaddwd xmm6, xmm0",
                "paddd xmm2, xmm6",
                "cvtdq2ps xmm1, xmm1",
                "cvtdq2ps xmm2, xmm2",
                "movss xmm5, [{s}]",
                "shufps xmm5, xmm5, 0",
                "mulps xmm1, xmm5",
                "movss xmm6, [{s} + 4]",
                "shufps xmm6, xmm6, 0",
                "mulps xmm2, xmm6",
                "addps xmm1, xmm2",
                "movups xmm5, [{acc}]",
                "addps xmm5, xmm1",
                "movups [{acc}], xmm5",
                $($ops)*
                out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
                out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
                options(nostack),
            )
        }
    };
}

static SSSE3: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// True when the processor has SSSE3 (asked once, with CPUID). Tests can
/// turn it off with [`force_sse2`].
pub fn has_ssse3() -> bool {
    use core::sync::atomic::Ordering;
    match SSSE3.load(Ordering::Relaxed) {
        1 => false,
        2 => true,
        _ => {
            // CPUID leaf 1 exists on every x86-64 processor.
            let ecx = core::arch::x86_64::__cpuid(1).ecx;
            let yes = ecx & (1 << 9) != 0;
            SSSE3.store(if yes { 2 } else { 1 }, Ordering::Relaxed);
            yes
        }
    }
}

/// Uses the SSE2 kernels from now on (`false`) or asks CPUID again (`true`).
pub fn force_sse2(sse2: bool) {
    SSSE3.store(if sse2 { 1 } else { 0 }, core::sync::atomic::Ordering::Relaxed);
}

/// The dot product of a quantized row with `x`; the row holds `x.q.len()`
/// values of type `ty` (not a float type).
pub fn dot_row(ty: Type, row: &[u8], x: &QVec) -> f32 {
    let n = x.q.len();
    assert_eq!(row.len(), ty.row_bytes(n));
    assert!(n.is_multiple_of(32) && x.d.len() * 32 == n && x.sum.len() * 32 == n);
    // Four sets of accumulators, used in turn, so consecutive groups do
    // not wait for each other's additions.
    let mut accs = [[0.0f32; 4]; 4];
    let mut turn = 0usize;
    let mut corr = 0.0f32;
    let xq = x.q.as_ptr();
    let c = &C;
    let ss = has_ssse3();
    match ty {
        Type::Q8_0 => {
            for b in 0..n / 32 {
                let blk = &row[34 * b..34 * b + 34];
                let sd = half(blk, 0) * x.d[b];
                let s = [sd, sd];
                // SAFETY: `b < n / 32`, so the activation block at
                // `32 * b` has 32 bytes; the 32 weights follow the scale.
                unsafe {
                    group!(ss;
                        "movdqu xmm1, [{w}]",
                        "movdqu xmm2, [{w} + 16]",
                        ;
                        w = in(reg) blk.as_ptr().add(2),
                        x = in(reg) xq.add(32 * b), s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                    )
                }
            }
        }
        Type::Q4_0 | Type::Q4_1 => {
            let bb = ty.block_bytes();
            let (qs, off) = if ty == Type::Q4_0 { (2, -8.0) } else { (4, 0.0) };
            for b in 0..n / 32 {
                let blk = &row[bb * b..bb * b + bb];
                let d = half(blk, 0);
                let s = [d * x.d[b], d * x.d[b]];
                let m = if ty == Type::Q4_1 { half(blk, 2) } else { off * d };
                corr += m * x.d[b] * x.sum[b] as f32;
                // SAFETY: as for Q8_0; the 16 nibble bytes start at `qs`.
                unsafe {
                    group!(ss;
                        "movdqu xmm1, [{w}]",
                        "movdqa xmm2, xmm1",
                        "psrlw xmm2, 4",
                        "movdqa xmm7, [{c}]",
                        "pand xmm1, xmm7",
                        "pand xmm2, xmm7",
                        ;
                        w = in(reg) blk.as_ptr().add(qs), c = in(reg) c.low4.as_ptr(),
                        x = in(reg) xq.add(32 * b), s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                    )
                }
            }
        }
        Type::Q5_0 | Type::Q5_1 => {
            let bb = ty.block_bytes();
            let (hb, off) = if ty == Type::Q5_0 { (2, -16.0) } else { (4, 0.0) };
            for b in 0..n / 32 {
                let blk = &row[bb * b..bb * b + bb];
                let d = half(blk, 0);
                let s = [d * x.d[b], d * x.d[b]];
                let m = if ty == Type::Q5_1 { half(blk, 2) } else { off * d };
                corr += m * x.d[b] * x.sum[b] as f32;
                let qh = u32::from_le_bytes([blk[hb], blk[hb + 1], blk[hb + 2], blk[hb + 3]]);
                // SAFETY: as for Q8_0; the nibbles start 4 bytes after the
                // high bits.
                unsafe {
                    group!(ss;
                        "movdqu xmm1, [{w}]",
                        "movdqa xmm2, xmm1",
                        "psrlw xmm2, 4",
                        "movdqa xmm7, [{c}]",
                        "pand xmm1, xmm7",
                        "pand xmm2, xmm7",
                        // High bits: byte k of qh in 8 lanes each.
                        "movd xmm3, {qh:e}",
                        "punpcklbw xmm3, xmm3",
                        "punpcklwd xmm3, xmm3",
                        "movdqa xmm4, xmm3",
                        "punpckldq xmm3, xmm3",
                        "punpckhdq xmm4, xmm4",
                        "movdqa xmm7, [{c} + 32]",
                        "pand xmm3, xmm7",
                        "pand xmm4, xmm7",
                        "pcmpeqb xmm3, xmm7",
                        "pcmpeqb xmm4, xmm7",
                        "movdqa xmm7, [{c} + 16]",
                        "pand xmm3, xmm7",
                        "pand xmm4, xmm7",
                        "por xmm1, xmm3",
                        "por xmm2, xmm4",
                        ;
                        w = in(reg) blk.as_ptr().add(hb + 4), c = in(reg) c.low4.as_ptr(),
                        qh = in(reg) qh,
                        x = in(reg) xq.add(32 * b), s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                    )
                }
            }
        }
        Type::Q4K | Type::Q5K => {
            let bb = ty.block_bytes();
            let qs_at = if ty == Type::Q4K { 16 } else { 48 };
            for b in 0..n / 256 {
                let blk = &row[bb * b..bb * b + bb];
                let (d, dmin) = (half(blk, 0), half(blk, 2));
                for g in 0..8 {
                    let (sc, m) = k_group_scale_min(g, &blk[4..16]);
                    let xb = 8 * b + g;
                    let sd = d * sc as f32 * x.d[xb];
                    let s = [sd, sd];
                    corr -= dmin * m as f32 * x.d[xb] * x.sum[xb] as f32;
                    // SAFETY: `xb < n / 32`; the group's 32 nibble bytes
                    // (pair `g / 2`) and, for Q5_K, the 32 high-bit bytes
                    // at 16 lie inside `blk`.
                    let px = unsafe { xq.add(32 * xb) };
                    let w = unsafe { blk.as_ptr().add(qs_at + 32 * (g / 2)) };
                    let shift = 4 * (g % 2) as u64;
                    if ty == Type::Q4K {
                        unsafe {
                            group!(ss;
                                "movdqu xmm1, [{w}]",
                                "movdqu xmm2, [{w} + 16]",
                                "movq xmm7, {sh}",
                                "psrlw xmm1, xmm7",
                                "psrlw xmm2, xmm7",
                                "movdqa xmm7, [{c}]",
                                "pand xmm1, xmm7",
                                "pand xmm2, xmm7",
                                ;
                                w = in(reg) w, sh = in(reg) shift, c = in(reg) c.low4.as_ptr(),
                                x = in(reg) px, s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                            )
                        }
                    } else {
                        unsafe {
                            group!(ss;
                                "movdqu xmm1, [{w}]",
                                "movdqu xmm2, [{w} + 16]",
                                "movq xmm7, {sh}",
                                "psrlw xmm1, xmm7",
                                "psrlw xmm2, xmm7",
                                "movdqa xmm7, [{c}]",
                                "pand xmm1, xmm7",
                                "pand xmm2, xmm7",
                                "movdqu xmm3, [{h}]",
                                "movdqu xmm4, [{h} + 16]",
                                "movdqa xmm7, [{bit}]",
                                "pand xmm3, xmm7",
                                "pand xmm4, xmm7",
                                "pcmpeqb xmm3, xmm7",
                                "pcmpeqb xmm4, xmm7",
                                "movdqa xmm7, [{c} + 16]",
                                "pand xmm3, xmm7",
                                "pand xmm4, xmm7",
                                "por xmm1, xmm3",
                                "por xmm2, xmm4",
                                ;
                                w = in(reg) w, sh = in(reg) shift, c = in(reg) c.low4.as_ptr(),
                                h = in(reg) blk.as_ptr().add(16), bit = in(reg) c.q5k[g].as_ptr(),
                                x = in(reg) px, s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                            )
                        }
                    }
                }
            }
        }
        Type::Q6K => {
            for b in 0..n / 256 {
                let blk = &row[210 * b..210 * b + 210];
                let d = half(blk, 208);
                for g in 0..8 {
                    let xb = 8 * b + g;
                    let (half_n, k) = (g / 4, g % 4);
                    let sc0 = blk[192 + 2 * g] as i8 as f32;
                    let sc1 = blk[192 + 2 * g + 1] as i8 as f32;
                    let s = [d * sc0 * x.d[xb], d * sc1 * x.d[xb]];
                    let ql = 64 * half_n + 32 * (k % 2);
                    let qh = 128 + 32 * half_n;
                    let lo_shift = 4 * (k / 2) as u64;
                    let hi_shift = 2 * k as u64;
                    // SAFETY: `xb < n / 32`; the 32 low-bit bytes at `ql`
                    // and the 32 high-bit bytes at `qh` lie inside `blk`.
                    let px = unsafe { xq.add(32 * xb) };
                    unsafe {
                        group!(ss;
                            "movdqu xmm1, [{l}]",
                            "movdqu xmm2, [{l} + 16]",
                            "movq xmm7, {ls}",
                            "psrlw xmm1, xmm7",
                            "psrlw xmm2, xmm7",
                            "movdqa xmm7, [{c}]",
                            "pand xmm1, xmm7",
                            "pand xmm2, xmm7",
                            "movdqu xmm3, [{h}]",
                            "movdqu xmm4, [{h} + 16]",
                            "movq xmm7, {hs}",
                            "psrlw xmm3, xmm7",
                            "psrlw xmm4, xmm7",
                            "movdqa xmm7, [{c} + 48]",
                            "pand xmm3, xmm7",
                            "pand xmm4, xmm7",
                            "psllw xmm3, 4",
                            "psllw xmm4, 4",
                            "por xmm1, xmm3",
                            "por xmm2, xmm4",
                            "movdqa xmm7, [{c} + 64]",
                            "psubb xmm1, xmm7",
                            "psubb xmm2, xmm7",
                            ;
                            l = in(reg) blk.as_ptr().add(ql), h = in(reg) blk.as_ptr().add(qh),
                            ls = in(reg) lo_shift, hs = in(reg) hi_shift, c = in(reg) c.low4.as_ptr(),
                            x = in(reg) px, s = in(reg) s.as_ptr(), acc = in(reg) { turn = (turn + 1) & 3; accs[turn].as_mut_ptr() },
                        )
                    }
                }
            }
        }
        Type::F32 | Type::F16 | Type::BF16 => unreachable!("float rows use dot_row_f32"),
    }
    let mut sum = corr;
    for a in accs {
        sum += a[0] + a[1] + a[2] + a[3];
    }
    sum
}
