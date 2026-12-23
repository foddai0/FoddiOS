//! Row-times-vector kernels and f32 loops for processors with AVX2, FMA
//! and F16C, in inline assembly like [`crate::kernels`].
//!
//! Beside the wider registers, everything a row needs is computed here,
//! also the scales of the blocks and the corrections for the unsigned
//! formats: FoddiOS programs use soft floats, and with these kernels the
//! function calls for the scales took longer than the products. Weights
//! and activations are multiplied by VPMADDUBSW (no 16-bit lane can
//! saturate: |w| <= 128, |x| <= 127).
//!
//! Every block ends with VZEROUPPER, so SSE code that follows does not
//! pay for the upper halves.

use crate::quant::{QVec, Type, half, k_group_scale_min};
use core::arch::asm;

#[repr(C, align(32))]
struct Consts {
    low4: [u8; 32],
    bit16: [u8; 32],
    low2: [u8; 32],
    b32: [u8; 32],
    /// The bit of each byte lane, for the high bits of Q5_0 and Q5_1.
    bits: [u8; 32],
    /// Which byte of the 32 high bits each lane tests.
    spread: [u8; 32],
    b8: [u8; 32],
    b1: [u8; 32],
}

const fn spread() -> [u8; 32] {
    let mut s = [0; 32];
    let mut i = 0;
    while i < 32 {
        s[i] = i as u8 / 8;
        i += 1;
    }
    s
}

const fn bits() -> [u8; 32] {
    let mut s = [0; 32];
    let mut i = 0;
    while i < 32 {
        s[i] = 1 << (i % 8);
        i += 1;
    }
    s
}

static C: Consts = Consts {
    low4: [0x0f; 32],
    bit16: [0x10; 32],
    low2: [0x03; 32],
    b32: [32; 32],
    bits: bits(),
    spread: spread(),
    b8: [8; 32],
    b1: [1; 32],
};

/// What a superblock kernel works on besides the row: its unpacked scales
/// and minimums, room for the 16 (or 8) group scales as floats, and the
/// sums, which stay between superblocks.
#[repr(C, align(32))]
struct Super {
    /// Offset 0: scales (Q4_K, Q5_K: 8 of 6 bits; Q6_K: 16 signed).
    scale: [u8; 16],
    /// Offset 16: minimums (Q4_K, Q5_K).
    min: [u8; 8],
    /// Offset 24 and 28: the superblock's scale and scale of the minimums.
    d: f32,
    dmin: f32,
    /// Offset 32: the group scales, written and read by the kernel.
    s: [f32; 16],
    /// Offset 96: the products' sums.
    acc: [f32; 8],
    /// Offset 128: the minimums' part.
    corr: [f32; 8],
}

/// Unsigned weights in YMM1, times the 32 activations at RSI, scaled by
/// the group's scale at RDX and added to YMM8 or YMM9.
macro_rules! group_u {
    ($acc:literal) => {
        concat!(
            "vpmaddubsw ymm1, ymm1, [rsi]\n",
            "vpmaddwd ymm1, ymm1, ymm12\n",
            "vcvtdq2ps ymm1, ymm1\n",
            "vbroadcastss ymm5, [rdx]\n",
            "vfmadd231ps ",
            $acc,
            ", ymm1, ymm5\n",
            "add rsi, 32\n",
            "add rdx, 4\n",
        )
    };
}

/// The high bit of the current Q5_K group: YMM13 holds the 32 high-bit
/// bytes, YMM15 the group's bit.
macro_rules! q5k_high {
    () => {
        concat!(
            "vpand ymm3, ymm13, ymm15\n",
            "vpcmpeqb ymm3, ymm3, ymm15\n",
            "vpand ymm3, ymm3, [r9 + 32]\n",
            "vpor ymm1, ymm1, ymm3\n",
            "vpaddb ymm15, ymm15, ymm15\n",
        )
    };
}

macro_rules! k4_asm {
    ($init:expr, $high:expr, $sb:expr, $x:expr, $xd:expr, $xsum:expr, $w:expr, $h:expr) => {
        asm!(
            concat!(
                // Group scales: d * scale * (the activations' scale).
                "vmovups ymm6, [r10]\n",
                "vpmovzxbd ymm0, [rax]\n",
                "vcvtdq2ps ymm0, ymm0\n",
                "vbroadcastss ymm1, [rax + 24]\n",
                "vmulps ymm0, ymm0, ymm1\n",
                "vmulps ymm0, ymm0, ymm6\n",
                "vmovups [rax + 32], ymm0\n",
                // Minus dmin * minimum * (the activations' sum).
                "vpmovzxbd ymm1, [rax + 16]\n",
                "vcvtdq2ps ymm1, ymm1\n",
                "vmulps ymm1, ymm1, ymm6\n",
                "vcvtdq2ps ymm2, [r11]\n",
                "vmulps ymm1, ymm1, ymm2\n",
                "vbroadcastss ymm3, [rax + 28]\n",
                "vmovups ymm4, [rax + 128]\n",
                "vfnmadd231ps ymm4, ymm1, ymm3\n",
                "vmovups [rax + 128], ymm4\n",
                "vmovups ymm8, [rax + 96]\n",
                "vxorps ymm9, ymm9, ymm9\n",
                "vmovdqa ymm10, [r9]\n",
                "vpcmpeqw ymm12, ymm12, ymm12\n",
                "vpsrlw ymm12, ymm12, 15\n",
                "lea rdx, [rax + 32]\n",
                $init,
                "mov ecx, 4\n",
                "2:\n",
                "vmovdqu ymm7, [rdi]\n",
                "vpand ymm1, ymm7, ymm10\n",
                $high,
                group_u!("ymm8"),
                "vpsrlw ymm1, ymm7, 4\n",
                "vpand ymm1, ymm1, ymm10\n",
                $high,
                group_u!("ymm9"),
                "add rdi, 32\n",
                "dec ecx\n",
                "jnz 2b\n",
                "vaddps ymm8, ymm8, ymm9\n",
                "vmovups [rax + 96], ymm8\n",
                "vzeroupper\n",
            ),
            in("rax") $sb, inout("rsi") $x => _, in("r10") $xd, in("r11") $xsum,
            inout("rdi") $w => _, in("r8") $h, in("r9") &raw const C,
            out("rcx") _, out("rdx") _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
            out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(nostack),
        )
    };
}

/// One Q6_K group: 32 low nibbles at RDI + `$off` (shifted down by
/// `$shr`), two high bits each from YMM13 (which moves on), minus 32; the
/// two halves have a scale each.
macro_rules! q6k_group {
    ($acc:literal, $off:literal, $shr:literal) => {
        concat!(
            "vmovdqu ymm1, [rdi + ",
            $off,
            "]\n",
            "vpsrlw ymm1, ymm1, ",
            $shr,
            "\n",
            "vpand ymm1, ymm1, ymm10\n",
            "vpand ymm3, ymm13, [r9 + 64]\n",
            "vpsllw ymm3, ymm3, 4\n",
            "vpor ymm1, ymm1, ymm3\n",
            "vpsubb ymm1, ymm1, ymm11\n",
            "vpsrlw ymm13, ymm13, 2\n",
            "vmovdqu ymm3, [rsi]\n",
            "vpsignb ymm3, ymm3, ymm1\n",
            "vpabsb ymm1, ymm1\n",
            "vpmaddubsw ymm1, ymm1, ymm3\n",
            "vpmaddwd ymm1, ymm1, ymm12\n",
            "vcvtdq2ps ymm1, ymm1\n",
            "vbroadcastss xmm5, [rdx]\n",
            "vbroadcastss xmm6, [rdx + 4]\n",
            "vinsertf128 ymm5, ymm5, xmm6, 1\n",
            "vfmadd231ps ",
            $acc,
            ", ymm1, ymm5\n",
            "add rsi, 32\n",
            "add rdx, 8\n",
        )
    };
}

/// A row of 32-value blocks. `$weights` leaves the block's 32 weights as
/// signed bytes in YMM1; `$corr` the block's offset in XMM4 (its scale is
/// in XMM5) or nothing for a format without one.
macro_rules! blocks_asm {
    ($bytes:literal, $weights:expr, $corr:expr, $row:expr, $x:expr, $n:expr, $out:expr) => {
        asm!(
            concat!(
                "vxorps ymm8, ymm8, ymm8\n",
                "vxorps ymm9, ymm9, ymm9\n",
                "vmovdqa ymm10, [r9]\n",
                "vpcmpeqw ymm12, ymm12, ymm12\n",
                "vpsrlw ymm12, ymm12, 15\n",
                "2:\n",
                "movzx eax, word ptr [rdi]\n",
                "vmovd xmm5, eax\n",
                "vcvtph2ps xmm5, xmm5\n",
                $weights,
                "vmovdqu ymm3, [rsi]\n",
                "vpsignb ymm3, ymm3, ymm1\n",
                "vpabsb ymm1, ymm1\n",
                "vpmaddubsw ymm1, ymm1, ymm3\n",
                "vpmaddwd ymm1, ymm1, ymm12\n",
                "vcvtdq2ps ymm1, ymm1\n",
                "vmovss xmm6, [r10]\n",
                $corr,
                "vmulss xmm5, xmm5, xmm6\n",
                "vbroadcastss ymm5, xmm5\n",
                "vfmadd231ps ymm8, ymm1, ymm5\n",
                "add rdi, ",
                $bytes,
                "\n",
                "add rsi, 32\n",
                "add r10, 4\n",
                "add r11, 4\n",
                "dec rcx\n",
                "jnz 2b\n",
                "vmovups [r8], ymm8\n",
                "vmovups [r8 + 32], ymm9\n",
                "vzeroupper\n",
            ),
            inout("rdi") $row.as_ptr() => _, inout("rsi") $x.q.as_ptr() => _,
            inout("r10") $x.d.as_ptr() => _, inout("r11") $x.sum.as_ptr() => _,
            inout("rcx") $n => _, in("r8") $out, in("r9") &raw const C,
            out("rax") _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
            out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(nostack),
        )
    };
}

/// 16 bytes at RDI + `$at` as 32 nibbles in YMM1, the low ones first.
macro_rules! nibbles {
    ($at:literal) => {
        concat!(
            "vmovdqu xmm1, [rdi + ",
            $at,
            "]\n",
            "vpsrlw xmm2, xmm1, 4\n",
            "vinserti128 ymm1, ymm1, xmm2, 1\n",
            "vpand ymm1, ymm1, ymm10\n",
        )
    };
}

/// Adds 16 to the weights whose bit is set in the 32 bits at RDI + `$at`.
macro_rules! fifth_bit {
    ($at:literal) => {
        concat!(
            "vpbroadcastd ymm3, [rdi + ",
            $at,
            "]\n",
            "vpshufb ymm3, ymm3, [r9 + 160]\n",
            "vpand ymm3, ymm3, [r9 + 128]\n",
            "vpcmpeqb ymm3, ymm3, [r9 + 128]\n",
            "vpand ymm3, ymm3, [r9 + 32]\n",
            "vpor ymm1, ymm1, ymm3\n",
        )
    };
}

/// The block's own minimum (a half at RDI + 2) times the sum of the
/// activations, added to XMM9.
macro_rules! minimum {
    () => {
        concat!(
            "movzx eax, word ptr [rdi + 2]\n",
            "vmovd xmm4, eax\n",
            "vcvtph2ps xmm4, xmm4\n",
            "vmulss xmm4, xmm4, xmm6\n",
            "vpxor xmm7, xmm7, xmm7\n",
            "vcvtsi2ss xmm7, xmm7, dword ptr [r11]\n",
            "vfmadd231ss xmm9, xmm4, xmm7\n",
        )
    };
}

/// The sum of sixteen floats.
fn sum16(v: &[[f32; 8]; 2]) -> f32 {
    let out: u32;
    // SAFETY: reads the 64 bytes of `v`; the registers used are declared.
    unsafe {
        asm!(
            "vmovups ymm0, [{v}]",
            "vaddps ymm0, ymm0, [{v} + 32]",
            "vextractf128 xmm1, ymm0, 1",
            "vaddps xmm0, xmm0, xmm1",
            "vmovhlps xmm1, xmm0, xmm0",
            "vaddps xmm0, xmm0, xmm1",
            "vmovshdup xmm1, xmm0",
            "vaddss xmm0, xmm0, xmm1",
            "vmovd {o:e}, xmm0",
            "vzeroupper",
            v = in(reg) v.as_ptr(),
            o = out(reg) out,
            out("xmm0") _, out("xmm1") _,
            options(nostack, readonly),
        );
    }
    f32::from_bits(out)
}

/// The dot product of a quantized row with `x`, as
/// [`crate::kernels::dot_row`], which checked the lengths.
///
/// # Safety
/// The processor and the system must support AVX2, FMA and F16C, and
/// `row` must hold `x.q.len()` values of type `ty`, a multiple of the
/// type's block (`x.d` and `x.sum` one entry per 32).
pub(crate) unsafe fn dot_row(ty: Type, row: &[u8], x: &QVec) -> f32 {
    let n = x.q.len();
    if n == 0 {
        return 0.0;
    }
    match ty {
        Type::Q8_0 | Type::Q4_0 | Type::Q4_1 | Type::Q5_0 | Type::Q5_1 => {
            let mut out = [[0.0f32; 8]; 2];
            let (o, n) = (out.as_mut_ptr(), n / 32);
            // SAFETY: the caller checked that `row` holds `n` blocks and
            // `x` 32 values, a scale and a sum for each; each block's
            // reads stay inside its bytes (the widest, 16 nibble bytes
            // after the header, ends at the block's end) and only `out`
            // is written.
            unsafe {
                match ty {
                    Type::Q8_0 => {
                        blocks_asm!("34", "vmovdqu ymm1, [rdi + 2]\n", "", row, x, n, o)
                    }
                    // Q4_0 and Q5_0 store unsigned values 8 and 16 too
                    // high: taken off before the products.
                    Type::Q4_0 => blocks_asm!(
                        "18",
                        concat!(nibbles!("2"), "vpsubb ymm1, ymm1, [r9 + 192]\n"),
                        "",
                        row,
                        x,
                        n,
                        o
                    ),
                    Type::Q4_1 => {
                        blocks_asm!("20", nibbles!("4"), minimum!(), row, x, n, o)
                    }
                    Type::Q5_0 => blocks_asm!(
                        "22",
                        concat!(nibbles!("6"), fifth_bit!("2"), "vpsubb ymm1, ymm1, [r9 + 32]\n",),
                        "",
                        row,
                        x,
                        n,
                        o
                    ),
                    _ => blocks_asm!(
                        "24",
                        concat!(nibbles!("8"), fifth_bit!("4")),
                        minimum!(),
                        row,
                        x,
                        n,
                        o
                    ),
                }
            }
            sum16(&out)
        }
        Type::Q4K | Type::Q5K | Type::Q6K => {
            let mut sb = Super {
                scale: [0; 16],
                min: [0; 8],
                d: 0.0,
                dmin: 0.0,
                s: [0.0; 16],
                acc: [0.0; 8],
                corr: [0.0; 8],
            };
            let bb = ty.block_bytes();
            for (b, blk) in row.chunks_exact(bb).enumerate() {
                if ty == Type::Q6K {
                    sb.d = half(blk, 208);
                    sb.scale.copy_from_slice(&blk[192..208]);
                } else {
                    sb.d = half(blk, 0);
                    sb.dmin = half(blk, 2);
                    for g in 0..8 {
                        let (s, m) = k_group_scale_min(g, &blk[4..16]);
                        sb.scale[g] = s as u8;
                        sb.min[g] = m as u8;
                    }
                }
                let s = &raw mut sb;
                // SAFETY: the caller checked that `x` has 256 values,
                // eight scales and eight sums for each superblock of
                // `row`; the kernels read those, the superblock's own
                // bytes (Q4_K: 128 at 16; Q5_K: 32 at 16 and 128 at 48;
                // Q6_K: 128 at 0 and 64 at 128) and `sb`, and write only
                // `sb`, at the offsets its fields document.
                unsafe {
                    let (px, xd, xsum) = (
                        x.q.as_ptr().add(256 * b),
                        x.d.as_ptr().add(8 * b),
                        x.sum.as_ptr().add(8 * b),
                    );
                    let p = blk.as_ptr();
                    match ty {
                        Type::Q4K => k4_asm!("", "", s, px, xd, xsum, p.add(16), p),
                        Type::Q5K => k4_asm!(
                            "vmovdqu ymm13, [r8]\nvmovdqa ymm15, [r9 + 224]\n",
                            q5k_high!(),
                            s,
                            px,
                            xd,
                            xsum,
                            p.add(48),
                            p.add(16)
                        ),
                        _ => q6k(s, px, xd, p),
                    }
                }
            }
            sum16(&[sb.acc, sb.corr])
        }
        Type::F32 | Type::F16 | Type::BF16 => unreachable!("float rows use dot_row_f32"),
    }
}

/// A Q6_K superblock.
///
/// # Safety
/// As for [`dot_row`]; `x` points to 256 activations, `xd` to their eight
/// scales, `p` to the 210 bytes of the superblock.
unsafe fn q6k(sb: *mut Super, x: *const i8, xd: *const f32, p: *const u8) {
    // SAFETY: see above; only `sb` is written.
    unsafe {
        asm!(
            concat!(
                // Two scales per group: d * scale * (activations' scale).
                "vmovups ymm6, [r10]\n",
                "vunpcklps ymm2, ymm6, ymm6\n",
                "vunpckhps ymm3, ymm6, ymm6\n",
                "vperm2f128 ymm4, ymm2, ymm3, 0x20\n",
                "vperm2f128 ymm5, ymm2, ymm3, 0x31\n",
                "vbroadcastss ymm7, [rax + 24]\n",
                "vpmovsxbd ymm0, [rax]\n",
                "vpmovsxbd ymm1, [rax + 8]\n",
                "vcvtdq2ps ymm0, ymm0\n",
                "vcvtdq2ps ymm1, ymm1\n",
                "vmulps ymm0, ymm0, ymm7\n",
                "vmulps ymm1, ymm1, ymm7\n",
                "vmulps ymm0, ymm0, ymm4\n",
                "vmulps ymm1, ymm1, ymm5\n",
                "vmovups [rax + 32], ymm0\n",
                "vmovups [rax + 64], ymm1\n",
                "vmovups ymm8, [rax + 96]\n",
                "vxorps ymm9, ymm9, ymm9\n",
                "vmovdqa ymm10, [r9]\n",
                "vmovdqa ymm11, [r9 + 96]\n",
                "vpcmpeqw ymm12, ymm12, ymm12\n",
                "vpsrlw ymm12, ymm12, 15\n",
                "lea rdx, [rax + 32]\n",
                "mov ecx, 2\n",
                "2:\n",
                "vmovdqu ymm13, [r8]\n",
                q6k_group!("ymm8", "0", "0"),
                q6k_group!("ymm9", "32", "0"),
                q6k_group!("ymm8", "0", "4"),
                q6k_group!("ymm9", "32", "4"),
                "add rdi, 64\n",
                "add r8, 32\n",
                "dec ecx\n",
                "jnz 2b\n",
                "vaddps ymm8, ymm8, ymm9\n",
                "vmovups [rax + 96], ymm8\n",
                "vzeroupper\n",
            ),
            in("rax") sb, inout("rsi") x => _, in("r10") xd,
            inout("rdi") p => _, inout("r8") p.add(128) => _, in("r9") &raw const C,
            out("rcx") _, out("rdx") _,
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            out("xmm4") _, out("xmm5") _, out("xmm6") _, out("xmm7") _,
            out("xmm8") _, out("xmm9") _, out("xmm10") _, out("xmm11") _,
            out("xmm12") _, out("xmm13") _, out("xmm14") _, out("xmm15") _,
            options(nostack),
        );
    }
}

/// The dot product of the first `n16 * 16` floats of `a` and `b`.
///
/// # Safety
/// As for [`dot_row`]; both slices hold at least that many floats.
pub(crate) unsafe fn dot16(a: &[f32], b: &[f32], n16: usize) -> f32 {
    if n16 == 0 {
        return 0.0;
    }
    let mut out = [[0.0f32; 8]; 2];
    // SAFETY: reads `n16 * 16` floats of each slice, writes `out`.
    unsafe {
        asm!(
            "vxorps ymm0, ymm0, ymm0",
            "vxorps ymm1, ymm1, ymm1",
            "2:",
            "vmovups ymm2, [{a}]",
            "vmovups ymm3, [{a} + 32]",
            "vfmadd231ps ymm0, ymm2, [{b}]",
            "vfmadd231ps ymm1, ymm3, [{b} + 32]",
            "add {a}, 64",
            "add {b}, 64",
            "dec {n}",
            "jnz 2b",
            "vmovups [{o}], ymm0",
            "vmovups [{o} + 32], ymm1",
            "vzeroupper",
            a = inout(reg) a.as_ptr() => _,
            b = inout(reg) b.as_ptr() => _,
            n = inout(reg) n16 => _,
            o = in(reg) out.as_mut_ptr(),
            out("xmm0") _, out("xmm1") _, out("xmm2") _, out("xmm3") _,
            options(nostack),
        );
    }
    sum16(&out)
}

/// `y += a * x` for the first `n8 * 8` floats.
///
/// # Safety
/// As for [`dot16`].
pub(crate) unsafe fn axpy8(y: &mut [f32], a: f32, x: &[f32], n8: usize) {
    if n8 == 0 {
        return;
    }
    // SAFETY: reads `n8 * 8` floats of `x` and reads and writes as many of
    // the uniquely borrowed `y`.
    unsafe {
        asm!(
            "vmovd xmm0, {a:e}",
            "vbroadcastss ymm0, xmm0",
            "2:",
            "vmovups ymm1, [{y}]",
            "vfmadd231ps ymm1, ymm0, [{x}]",
            "vmovups [{y}], ymm1",
            "add {x}, 32",
            "add {y}, 32",
            "dec {n}",
            "jnz 2b",
            "vzeroupper",
            a = in(reg) a.to_bits(),
            x = inout(reg) x.as_ptr() => _,
            y = inout(reg) y.as_mut_ptr() => _,
            n = inout(reg) n8 => _,
            out("xmm0") _, out("xmm1") _,
            options(nostack),
        );
    }
}
