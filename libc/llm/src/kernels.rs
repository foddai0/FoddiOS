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
//!
//! Processors with AVX2 use [`crate::avx2`] instead ([`level`]).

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

// Superblock kernels (Q4_K, Q5_K, Q6_K): one assembly block per 256
// values, so the accumulators stay in XMM8 and XMM9 and the constants in
// registers. Register use: RSI activations, RDX the 16 scales (two per
// group), RDI weights, R8 high bits, R9 the constants, RCX the loop;
// XMM1 and XMM2 a group's 32 weights as bytes, XMM3-XMM6 the products,
// XMM10 the low-nibble mask, XMM12 sixteen-bit ones.

/// End of a group, shared by the tails: XMM1 and XMM2 hold four 32-bit
/// sums each, scaled by the floats at RDX and RDX + 4 and added to the
/// accumulators; RSI and RDX move to the next group.
macro_rules! tail_end {
    () => {
        concat!(
            "cvtdq2ps xmm1, xmm1\n",
            "cvtdq2ps xmm2, xmm2\n",
            "movss xmm5, [rdx]\n",
            "shufps xmm5, xmm5, 0\n",
            "mulps xmm1, xmm5\n",
            "movss xmm6, [rdx + 4]\n",
            "shufps xmm6, xmm6, 0\n",
            "mulps xmm2, xmm6\n",
            "addps xmm8, xmm1\n",
            "addps xmm9, xmm2\n",
            "add rsi, 32\n",
            "add rdx, 8\n",
        )
    };
}

/// Group products with SSSE3 for unsigned weights (0-31): PMADDUBSW takes
/// them as they are.
macro_rules! tail_ssse3_u {
    () => {
        concat!(
            "movdqu xmm3, [rsi]\n",
            "movdqu xmm4, [rsi + 16]\n",
            "pmaddubsw xmm1, xmm3\n",
            "pmaddubsw xmm2, xmm4\n",
            "pmaddwd xmm1, xmm12\n",
            "pmaddwd xmm2, xmm12\n",
            tail_end!(),
        )
    };
}

/// Group products with SSSE3 for signed weights: the activations take the
/// weights' signs and the weights their absolute values.
macro_rules! tail_ssse3_s {
    () => {
        concat!(
            "movdqu xmm3, [rsi]\n",
            "movdqu xmm4, [rsi + 16]\n",
            "psignb xmm3, xmm1\n",
            "psignb xmm4, xmm2\n",
            "pabsb xmm1, xmm1\n",
            "pabsb xmm2, xmm2\n",
            "pmaddubsw xmm1, xmm3\n",
            "pmaddubsw xmm2, xmm4\n",
            "pmaddwd xmm1, xmm12\n",
            "pmaddwd xmm2, xmm12\n",
            tail_end!(),
        )
    };
}

/// Group products with SSE2 only: both sides sign-extended to 16 bits.
macro_rules! tail_sse2 {
    () => {
        concat!(
            "movdqu xmm3, [rsi]\n",
            "movdqu xmm4, [rsi + 16]\n",
            "pxor xmm5, xmm5\n",
            "pcmpgtb xmm5, xmm1\n",
            "movdqa xmm6, xmm1\n",
            "punpcklbw xmm1, xmm5\n",
            "punpckhbw xmm6, xmm5\n",
            "pxor xmm5, xmm5\n",
            "pcmpgtb xmm5, xmm3\n",
            "movdqa xmm0, xmm3\n",
            "punpcklbw xmm3, xmm5\n",
            "punpckhbw xmm0, xmm5\n",
            "pmaddwd xmm1, xmm3\n",
            "pmaddwd xmm6, xmm0\n",
            "paddd xmm1, xmm6\n",
            "pxor xmm5, xmm5\n",
            "pcmpgtb xmm5, xmm2\n",
            "movdqa xmm6, xmm2\n",
            "punpcklbw xmm2, xmm5\n",
            "punpckhbw xmm6, xmm5\n",
            "pxor xmm5, xmm5\n",
            "pcmpgtb xmm5, xmm4\n",
            "movdqa xmm0, xmm4\n",
            "punpcklbw xmm4, xmm5\n",
            "punpckhbw xmm0, xmm5\n",
            "pmaddwd xmm2, xmm4\n",
            "pmaddwd xmm6, xmm0\n",
            "paddd xmm2, xmm6\n",
            tail_end!(),
        )
    };
}

/// Q5_K: the 32 high-bit bytes in XMM13 and XMM14, the bit of the current
/// group (1 in every byte at first) in XMM15.
macro_rules! q5k_init {
    () => {
        concat!("movdqu xmm13, [r8]\n", "movdqu xmm14, [r8 + 16]\n", "movdqa xmm15, [r9 + 80]\n",)
    };
}

/// Q5_K: adds 16 to the weights whose high bit for this group is set,
/// then moves to the next group's bit.
macro_rules! q5k_high {
    () => {
        concat!(
            "movdqa xmm3, xmm13\n",
            "movdqa xmm4, xmm14\n",
            "pand xmm3, xmm15\n",
            "pand xmm4, xmm15\n",
            "pcmpeqb xmm3, xmm15\n",
            "pcmpeqb xmm4, xmm15\n",
            "pand xmm3, [r9 + 16]\n",
            "pand xmm4, [r9 + 16]\n",
            "por xmm1, xmm3\n",
            "por xmm2, xmm4\n",
            "paddb xmm15, xmm15\n",
        )
    };
}

/// Q4_K and Q5_K superblock: four pairs of groups; a pair shares 32
/// nibble bytes (low nibbles first). The raw bytes wait in XMM7 and XMM11.
macro_rules! k4_asm {
    ($tail:ident, $high:expr, $init:expr, $px:expr, $w:expr, $h:expr, $s:expr, $acc:expr, $c:expr) => {
        core::arch::asm!(
            concat!(
                "movups xmm8, [rax]\n",
                "xorps xmm9, xmm9\n",
                "movdqa xmm10, [r9]\n",
                "pcmpeqw xmm12, xmm12\n",
                "psrlw xmm12, 15\n",
                $init,
                "mov ecx, 4\n",
                "2:\n",
                "movdqu xmm7, [rdi]\n",
                "movdqu xmm11, [rdi + 16]\n",
                "movdqa xmm1, xmm7\n",
                "movdqa xmm2, xmm11\n",
                "pand xmm1, xmm10\n",
                "pand xmm2, xmm10\n",
                $high,
                $tail!(),
                "movdqa xmm1, xmm7\n",
                "movdqa xmm2, xmm11\n",
                "psrlw xmm1, 4\n",
                "psrlw xmm2, 4\n",
                "pand xmm1, xmm10\n",
                "pand xmm2, xmm10\n",
                $high,
                $tail!(),
                "add rdi, 32\n",
                "dec ecx\n",
                "jnz 2b\n",
                "addps xmm8, xmm9\n",
                "movups [rax], xmm8\n",
            ),
            inout("rsi") $px => _, inout("rdx") $s.as_ptr() => _, inout("rdi") $w => _,
            in("r8") $h, in("r9") $c, in("rax") $acc.as_mut_ptr(), out("rcx") _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
            out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(nostack),
        )
    };
}

/// One Q6_K group: low nibbles at RDI + `$off` (shifted down by `$shr`),
/// two high bits from XMM13/XMM14 (which then move on by two bits), minus
/// 32.
macro_rules! q6k_group {
    ($tail:ident, $off:literal, $shr:literal) => {
        concat!(
            "movdqu xmm1, [rdi + ",
            $off,
            "]\n",
            "movdqu xmm2, [rdi + ",
            $off,
            " + 16]\n",
            "psrlw xmm1, ",
            $shr,
            "\n",
            "psrlw xmm2, ",
            $shr,
            "\n",
            "pand xmm1, xmm10\n",
            "pand xmm2, xmm10\n",
            "movdqa xmm3, xmm13\n",
            "movdqa xmm4, xmm14\n",
            "pand xmm3, [r9 + 48]\n",
            "pand xmm4, [r9 + 48]\n",
            "psllw xmm3, 4\n",
            "psllw xmm4, 4\n",
            "por xmm1, xmm3\n",
            "por xmm2, xmm4\n",
            "psubb xmm1, [r9 + 64]\n",
            "psubb xmm2, [r9 + 64]\n",
            "psrlw xmm13, 2\n",
            "psrlw xmm14, 2\n",
            $tail!(),
        )
    };
}

/// Q6_K superblock: two halves of 128 values, each with 64 low-bit bytes
/// and 32 high-bit bytes holding four groups.
macro_rules! q6k_asm {
    ($tail:ident, $px:expr, $l:expr, $h:expr, $s:expr, $acc:expr, $c:expr) => {
        core::arch::asm!(
            concat!(
                "movups xmm8, [rax]\n",
                "xorps xmm9, xmm9\n",
                "movdqa xmm10, [r9]\n",
                "pcmpeqw xmm12, xmm12\n",
                "psrlw xmm12, 15\n",
                "mov ecx, 2\n",
                "2:\n",
                "movdqu xmm13, [r8]\n",
                "movdqu xmm14, [r8 + 16]\n",
                q6k_group!($tail, "0", "0"),
                q6k_group!($tail, "32", "0"),
                q6k_group!($tail, "0", "4"),
                q6k_group!($tail, "32", "4"),
                "add rdi, 64\n",
                "add r8, 32\n",
                "dec ecx\n",
                "jnz 2b\n",
                "addps xmm8, xmm9\n",
                "movups [rax], xmm8\n",
            ),
            inout("rsi") $px => _, inout("rdx") $s.as_ptr() => _, inout("rdi") $l => _,
            inout("r8") $h => _, in("r9") $c, in("rax") $acc.as_mut_ptr(), out("rcx") _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
            out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(nostack),
        )
    };
}

/// The instruction sets the kernels can use, in growing order.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
#[repr(u8)]
pub enum Level {
    Sse2 = 1,
    Ssse3 = 2,
    /// AVX2 with FMA and F16C, and a system that keeps the wide registers.
    Avx2 = 3,
}

impl Level {
    pub fn name(self) -> &'static str {
        match self {
            Level::Sse2 => "SSE2",
            Level::Ssse3 => "SSSE3",
            Level::Avx2 => "AVX2",
        }
    }
}

static LEVEL: core::sync::atomic::AtomicU8 = core::sync::atomic::AtomicU8::new(0);

/// The best level of this processor and system (asked once, with CPUID).
/// Tests can lower it with [`limit`].
pub fn level() -> Level {
    match LEVEL.load(core::sync::atomic::Ordering::Relaxed) {
        1 => Level::Sse2,
        2 => Level::Ssse3,
        3 => Level::Avx2,
        _ => limit(Level::Avx2),
    }
}

/// Uses at most `most` from now on; returns what is used.
pub fn limit(most: Level) -> Level {
    let l = detect().min(most);
    LEVEL.store(l as u8, core::sync::atomic::Ordering::Relaxed);
    l
}

fn detect() -> Level {
    use core::arch::x86_64::{__cpuid, __cpuid_count};
    // CPUID leaves 0 and 1 exist on every x86-64 processor.
    let c = __cpuid(1).ecx;
    if c & (1 << 9) == 0 {
        return Level::Sse2;
    }
    // FMA, OSXSAVE, AVX, F16C; then AVX2 in leaf 7.
    let need = 1 << 12 | 1 << 27 | 1 << 28 | 1 << 29;
    if c & need != need || __cpuid(0).eax < 7 || __cpuid_count(7, 0).ebx & (1 << 5) == 0 {
        return Level::Ssse3;
    }
    let xcr0: u32;
    // SAFETY: OSXSAVE is set, so XGETBV exists; it only reads XCR0.
    unsafe {
        core::arch::asm!("xgetbv", in("ecx") 0, out("eax") xcr0, out("edx") _, options(nomem, nostack));
    }
    if xcr0 & 0b110 == 0b110 { Level::Avx2 } else { Level::Ssse3 }
}

/// The dot product of a quantized row with `x`; the row holds `x.q.len()`
/// values of type `ty` (not a float type).
pub fn dot_row(ty: Type, row: &[u8], x: &QVec) -> f32 {
    let n = x.q.len();
    assert_eq!(row.len(), ty.row_bytes(n));
    assert!(n.is_multiple_of(32) && x.d.len() * 32 == n && x.sum.len() * 32 == n);
    let level = level();
    if level == Level::Avx2 {
        // SAFETY: `level` checked the processor and the system, and the
        // lengths were checked above (`row_bytes` takes whole blocks only).
        return unsafe { crate::avx2::dot_row(ty, row, x) };
    }
    // Four sets of accumulators, used in turn, so consecutive groups do
    // not wait for each other's additions.
    let mut accs = [[0.0f32; 4]; 4];
    let mut turn = 0usize;
    let mut corr = 0.0f32;
    let xq = x.q.as_ptr();
    let c = &C;
    let ss = level == Level::Ssse3;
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
            let mut acc = [0.0f32; 4];
            for b in 0..n / 256 {
                let blk = &row[bb * b..bb * b + bb];
                let (d, dmin) = (half(blk, 0), half(blk, 2));
                let mut s = [0.0f32; 16];
                for g in 0..8 {
                    let (sc, m) = k_group_scale_min(g, &blk[4..16]);
                    let xb = 8 * b + g;
                    let sd = d * sc as f32 * x.d[xb];
                    s[2 * g] = sd;
                    s[2 * g + 1] = sd;
                    corr -= dmin * m as f32 * x.d[xb] * x.sum[xb] as f32;
                }
                // SAFETY: the superblock's 256 activation bytes start at
                // `256 * b` (`b < n / 256`); its 128 nibble bytes at
                // `qs_at` and, for Q5_K, its 32 high-bit bytes at 16 lie
                // inside `blk`; `s` holds 16 scales, `acc` four floats.
                unsafe {
                    let (px, w, h) =
                        (xq.add(256 * b), blk.as_ptr().add(qs_at), blk.as_ptr().add(16));
                    match (ty == Type::Q5K, ss) {
                        (false, true) => {
                            k4_asm!(tail_ssse3_u, "", "", px, w, h, s, acc, c.low4.as_ptr())
                        }
                        (false, false) => {
                            k4_asm!(tail_sse2, "", "", px, w, h, s, acc, c.low4.as_ptr())
                        }
                        (true, true) => k4_asm!(
                            tail_ssse3_u,
                            q5k_high!(),
                            q5k_init!(),
                            px,
                            w,
                            h,
                            s,
                            acc,
                            c.low4.as_ptr()
                        ),
                        (true, false) => k4_asm!(
                            tail_sse2,
                            q5k_high!(),
                            q5k_init!(),
                            px,
                            w,
                            h,
                            s,
                            acc,
                            c.low4.as_ptr()
                        ),
                    }
                }
            }
            accs[0] = acc;
        }
        Type::Q6K => {
            let mut acc = [0.0f32; 4];
            for b in 0..n / 256 {
                let blk = &row[210 * b..210 * b + 210];
                let d = half(blk, 208);
                let mut s = [0.0f32; 16];
                for g in 0..8 {
                    let xd = d * x.d[8 * b + g];
                    s[2 * g] = xd * blk[192 + 2 * g] as i8 as f32;
                    s[2 * g + 1] = xd * blk[192 + 2 * g + 1] as i8 as f32;
                }
                // SAFETY: the superblock's 256 activation bytes start at
                // `256 * b`; the 128 low-bit bytes at 0 and the 64
                // high-bit bytes at 128 lie inside `blk`; `s` holds 16
                // scales, `acc` four floats.
                unsafe {
                    let (px, l, h) = (xq.add(256 * b), blk.as_ptr(), blk.as_ptr().add(128));
                    if ss {
                        q6k_asm!(tail_ssse3_s, px, l, h, s, acc, c.low4.as_ptr())
                    } else {
                        q6k_asm!(tail_sse2, px, l, h, s, acc, c.low4.as_ptr())
                    }
                }
            }
            accs[0] = acc;
        }
        Type::F32 | Type::F16 | Type::BF16 => unreachable!("float rows use dot_row_f32"),
    }
    let mut sum = corr;
    for a in accs {
        sum += a[0] + a[1] + a[2] + a[3];
    }
    sum
}
