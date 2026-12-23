//! Weight formats of GGUF files and the products of their rows with a
//! vector.
//!
//! Block layouts, from the ggml format description (all numbers
//! little-endian, `half` is IEEE half precision):
//!
//! | Type | Values | Bytes | Layout |
//! |------|--------|-------|--------|
//! | Q4_0 | 32 | 18 | `half d`, 16 bytes of 4-bit values (low nibbles first 16, high nibbles last 16); x = d (q - 8) |
//! | Q4_1 | 32 | 20 | `half d`, `half m`, 16 bytes as Q4_0; x = d q + m |
//! | Q5_0 | 32 | 22 | `half d`, 32 high bits, 16 bytes as Q4_0; x = d (q - 16) |
//! | Q5_1 | 32 | 24 | `half d`, `half m`, 32 high bits, 16 bytes; x = d q + m |
//! | Q8_0 | 32 | 34 | `half d`, 32 signed bytes; x = d q |
//! | Q4_K | 256 | 144 | `half d`, `half dmin`, 12 bytes of 6-bit scales and mins for 8 groups of 32, 128 bytes of 4-bit values; x = d sc q - dmin m |
//! | Q5_K | 256 | 176 | as Q4_K with 32 bytes of high bits before the 4-bit values |
//! | Q6_K | 256 | 210 | 128 bytes of low 4 bits, 64 bytes of high 2 bits, 16 signed scales for groups of 16, `half d`; x = d sc (q - 32) |
//!
//! As on other CPU engines, the vector is first quantized to 8 bits in
//! blocks of 32 ([`QVec`]), so the inner products are integer sums and
//! only one or two float operations are needed per block.

use crate::math::{bf16_to_f32, f16_to_f32, round};
use crate::simd;
use alloc::vec;
use alloc::vec::Vec;

/// A tensor element type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Type {
    F32,
    F16,
    BF16,
    Q4_0,
    Q4_1,
    Q5_0,
    Q5_1,
    Q8_0,
    Q4K,
    Q5K,
    Q6K,
}

impl Type {
    /// The type for a GGUF/ggml type id.
    pub fn from_id(id: u32) -> Option<Type> {
        Some(match id {
            0 => Type::F32,
            1 => Type::F16,
            2 => Type::Q4_0,
            3 => Type::Q4_1,
            6 => Type::Q5_0,
            7 => Type::Q5_1,
            8 => Type::Q8_0,
            12 => Type::Q4K,
            13 => Type::Q5K,
            14 => Type::Q6K,
            30 => Type::BF16,
            _ => return None,
        })
    }

    pub fn id(self) -> u32 {
        match self {
            Type::F32 => 0,
            Type::F16 => 1,
            Type::Q4_0 => 2,
            Type::Q4_1 => 3,
            Type::Q5_0 => 6,
            Type::Q5_1 => 7,
            Type::Q8_0 => 8,
            Type::Q4K => 12,
            Type::Q5K => 13,
            Type::Q6K => 14,
            Type::BF16 => 30,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Type::F32 => "F32",
            Type::F16 => "F16",
            Type::BF16 => "BF16",
            Type::Q4_0 => "Q4_0",
            Type::Q4_1 => "Q4_1",
            Type::Q5_0 => "Q5_0",
            Type::Q5_1 => "Q5_1",
            Type::Q8_0 => "Q8_0",
            Type::Q4K => "Q4_K",
            Type::Q5K => "Q5_K",
            Type::Q6K => "Q6_K",
        }
    }

    /// Values per block.
    pub fn block_len(self) -> usize {
        match self {
            Type::F32 | Type::F16 | Type::BF16 => 1,
            Type::Q4_0 | Type::Q4_1 | Type::Q5_0 | Type::Q5_1 | Type::Q8_0 => 32,
            Type::Q4K | Type::Q5K | Type::Q6K => 256,
        }
    }

    /// Bytes per block.
    pub fn block_bytes(self) -> usize {
        match self {
            Type::F32 => 4,
            Type::F16 | Type::BF16 => 2,
            Type::Q4_0 => 18,
            Type::Q4_1 => 20,
            Type::Q5_0 => 22,
            Type::Q5_1 => 24,
            Type::Q8_0 => 34,
            Type::Q4K => 144,
            Type::Q5K => 176,
            Type::Q6K => 210,
        }
    }

    /// Bytes of a row of `n` values (`n` a multiple of the block length).
    pub fn row_bytes(self, n: usize) -> usize {
        n / self.block_len() * self.block_bytes()
    }
}

#[inline(always)]
pub(crate) fn half(b: &[u8], at: usize) -> f32 {
    f16_to_f32(u16::from_le_bytes([b[at], b[at + 1]]))
}

/// A vector quantized to 8 bits in blocks of 32: `x[i] ~ d[i / 32] q[i]`,
/// with the sum of each block's `q` for the formats that have an offset.
pub struct QVec {
    pub d: Vec<f32>,
    pub q: Vec<i8>,
    pub sum: Vec<i32>,
}

impl QVec {
    pub fn new(n: usize) -> QVec {
        QVec { d: vec![0.0; n / 32], q: vec![0; n], sum: vec![0; n / 32] }
    }

    /// Quantizes `x` (its length a multiple of 32, equal to this vector's).
    pub fn set(&mut self, x: &[f32]) {
        assert_eq!(x.len(), self.q.len());
        for (b, chunk) in x.chunks_exact(32).enumerate() {
            let mut amax = 0.0f32;
            for &v in chunk {
                let a = v.abs();
                if a > amax {
                    amax = a;
                }
            }
            let d = amax / 127.0;
            let id = if d != 0.0 { 1.0 / d } else { 0.0 };
            let mut s = 0i32;
            for (i, &v) in chunk.iter().enumerate() {
                let q = round(v * id) as i32;
                self.q[b * 32 + i] = q as i8;
                s += q;
            }
            self.d[b] = d;
            self.sum[b] = s;
        }
    }
}

/// The 6-bit scale and minimum of group `j` (0..8) of a Q4_K/Q5_K block.
/// From the block description: groups 0-3 use the low 6 bits of bytes 0-3
/// (scales) and 4-7 (minimums); groups 4-7 combine the nibbles of bytes
/// 8-11 with the top 2 bits of bytes 0-7.
pub(crate) fn k_group_scale_min(j: usize, s: &[u8]) -> (i32, i32) {
    if j < 4 {
        ((s[j] & 63) as i32, (s[j + 4] & 63) as i32)
    } else {
        (
            ((s[j + 4] & 0xf) | ((s[j - 4] >> 6) << 4)) as i32,
            ((s[j + 4] >> 4) | ((s[j] >> 6) << 4)) as i32,
        )
    }
}

/// The 32 values of a 32-value block as integers, in order, and the
/// block's scale and offset: x = d q + m.
fn unpack32(ty: Type, b: &[u8], q: &mut [i8; 32]) -> (f32, f32) {
    match ty {
        Type::Q8_0 => {
            for i in 0..32 {
                q[i] = b[2 + i] as i8;
            }
            (half(b, 0), 0.0)
        }
        Type::Q4_0 | Type::Q4_1 => {
            let (qs, off, m) =
                if ty == Type::Q4_0 { (&b[2..18], 8, 0.0) } else { (&b[4..20], 0, half(b, 2)) };
            for j in 0..16 {
                q[j] = (qs[j] & 0xf) as i8 - off;
                q[j + 16] = (qs[j] >> 4) as i8 - off;
            }
            (half(b, 0), m)
        }
        Type::Q5_0 | Type::Q5_1 => {
            let (hb, qs, off, m) = if ty == Type::Q5_0 {
                (2, &b[6..22], 16, 0.0)
            } else {
                (4, &b[8..24], 0, half(b, 2))
            };
            let qh = u32::from_le_bytes([b[hb], b[hb + 1], b[hb + 2], b[hb + 3]]);
            for j in 0..16 {
                let h0 = ((qh >> j) << 4) as u8 & 0x10;
                let h1 = (qh >> (j + 12)) as u8 & 0x10;
                q[j] = ((qs[j] & 0xf) | h0) as i8 - off;
                q[j + 16] = ((qs[j] >> 4) | h1) as i8 - off;
            }
            (half(b, 0), m)
        }
        _ => unreachable!(),
    }
}

/// The 256 values of a K block as integers, in order.
fn unpack256(ty: Type, b: &[u8], q: &mut [i8; 256]) {
    match ty {
        Type::Q4K => {
            let qs = &b[16..144];
            for j in 0..4 {
                for l in 0..32 {
                    q[64 * j + l] = (qs[32 * j + l] & 0xf) as i8;
                    q[64 * j + 32 + l] = (qs[32 * j + l] >> 4) as i8;
                }
            }
        }
        Type::Q5K => {
            let qh = &b[16..48];
            let qs = &b[48..176];
            for j in 0..4 {
                for l in 0..32 {
                    let h0 = ((qh[l] >> (2 * j)) & 1) << 4;
                    let h1 = ((qh[l] >> (2 * j + 1)) & 1) << 4;
                    q[64 * j + l] = ((qs[32 * j + l] & 0xf) | h0) as i8;
                    q[64 * j + 32 + l] = ((qs[32 * j + l] >> 4) | h1) as i8;
                }
            }
        }
        Type::Q6K => {
            for n in 0..2 {
                let ql = &b[64 * n..64 * n + 64];
                let qh = &b[128 + 32 * n..128 + 32 * n + 32];
                let o = 128 * n;
                for l in 0..32 {
                    q[o + l] = ((ql[l] & 0xf) | ((qh[l] & 3) << 4)) as i8 - 32;
                    q[o + l + 32] = ((ql[l + 32] & 0xf) | (((qh[l] >> 2) & 3) << 4)) as i8 - 32;
                    q[o + l + 64] = ((ql[l] >> 4) | (((qh[l] >> 4) & 3) << 4)) as i8 - 32;
                    q[o + l + 96] = ((ql[l + 32] >> 4) | (((qh[l] >> 6) & 3) << 4)) as i8 - 32;
                }
            }
        }
        _ => unreachable!(),
    }
}

/// Writes the values of one row (`out.len()` values) as f32.
pub fn dequantize(ty: Type, row: &[u8], out: &mut [f32]) {
    let n = out.len();
    assert_eq!(row.len(), ty.row_bytes(n));
    match ty {
        Type::F32 => {
            for (i, v) in out.iter_mut().enumerate() {
                *v = f32::from_le_bytes([
                    row[4 * i],
                    row[4 * i + 1],
                    row[4 * i + 2],
                    row[4 * i + 3],
                ]);
            }
        }
        Type::F16 => {
            for (i, v) in out.iter_mut().enumerate() {
                *v = half(row, 2 * i);
            }
        }
        Type::BF16 => {
            for (i, v) in out.iter_mut().enumerate() {
                *v = bf16_to_f32(u16::from_le_bytes([row[2 * i], row[2 * i + 1]]));
            }
        }
        Type::Q4_0 | Type::Q4_1 | Type::Q5_0 | Type::Q5_1 | Type::Q8_0 => {
            let mut q = [0i8; 32];
            for (b, chunk) in out.chunks_exact_mut(32).enumerate() {
                let (d, m) =
                    unpack32(ty, &row[b * ty.block_bytes()..(b + 1) * ty.block_bytes()], &mut q);
                for i in 0..32 {
                    chunk[i] = d * q[i] as f32 + m;
                }
            }
        }
        Type::Q4K | Type::Q5K | Type::Q6K => {
            let mut q = [0i8; 256];
            for (b, chunk) in out.chunks_exact_mut(256).enumerate() {
                let blk = &row[b * ty.block_bytes()..(b + 1) * ty.block_bytes()];
                unpack256(ty, blk, &mut q);
                if ty == Type::Q6K {
                    let d = half(blk, 208);
                    for i in 0..256 {
                        chunk[i] = d * (blk[192 + i / 16] as i8) as f32 * q[i] as f32;
                    }
                } else {
                    let (d, dmin) = (half(blk, 0), half(blk, 2));
                    for g in 0..8 {
                        let (sc, m) = k_group_scale_min(g, &blk[4..16]);
                        let (ds, mm) = (d * sc as f32, dmin * m as f32);
                        for i in 32 * g..32 * g + 32 {
                            chunk[i] = ds * q[i] as f32 - mm;
                        }
                    }
                }
            }
        }
    }
}

/// The dot product of one quantized row (any block type) with the
/// quantized vector `x`.
pub fn dot_row(ty: Type, row: &[u8], x: &QVec) -> f32 {
    #[cfg(target_arch = "x86_64")]
    {
        crate::kernels::dot_row(ty, row, x)
    }
    #[cfg(not(target_arch = "x86_64"))]
    {
        dot_row_ref(ty, row, x)
    }
}

/// [`dot_row`] with the weights unpacked to memory first: the plain
/// version, kept for other processors and as the tests' reference.
pub fn dot_row_ref(ty: Type, row: &[u8], x: &QVec) -> f32 {
    let n = x.q.len();
    debug_assert_eq!(row.len(), ty.row_bytes(n));
    let mut sum = 0.0f32;
    match ty {
        Type::Q8_0 => {
            for b in 0..n / 32 {
                let blk = &row[34 * b..34 * b + 34];
                // SAFETY: i8 and u8 have the same size and alignment, and
                // every bit pattern is a valid i8.
                let qs = unsafe { core::slice::from_raw_parts(blk[2..].as_ptr() as *const i8, 32) };
                let s = simd::dot_i8(qs, &x.q[32 * b..32 * b + 32]);
                sum += half(blk, 0) * x.d[b] * s as f32;
            }
        }
        Type::Q4_0 | Type::Q4_1 | Type::Q5_0 | Type::Q5_1 => {
            let mut q = [0i8; 32];
            let bb = ty.block_bytes();
            for b in 0..n / 32 {
                let (d, m) = unpack32(ty, &row[bb * b..bb * b + bb], &mut q);
                let s = simd::dot_i8(&q, &x.q[32 * b..32 * b + 32]);
                sum += x.d[b] * (d * s as f32 + m * x.sum[b] as f32);
            }
        }
        Type::Q4K | Type::Q5K => {
            let mut q = [0i8; 256];
            let bb = ty.block_bytes();
            for b in 0..n / 256 {
                let blk = &row[bb * b..bb * b + bb];
                unpack256(ty, blk, &mut q);
                let (d, dmin) = (half(blk, 0), half(blk, 2));
                let (mut acc, mut accm) = (0.0f32, 0.0f32);
                for g in 0..8 {
                    let (sc, m) = k_group_scale_min(g, &blk[4..16]);
                    let xb = 8 * b + g;
                    let s = simd::dot_i8(&q[32 * g..32 * g + 32], &x.q[32 * xb..32 * xb + 32]);
                    acc += x.d[xb] * (sc * s) as f32;
                    accm += x.d[xb] * (m * x.sum[xb]) as f32;
                }
                sum += d * acc - dmin * accm;
            }
        }
        Type::Q6K => {
            let mut q = [0i8; 256];
            for b in 0..n / 256 {
                let blk = &row[210 * b..210 * b + 210];
                unpack256(ty, blk, &mut q);
                let mut acc = 0.0f32;
                for g in 0..8 {
                    let xb = 8 * b + g;
                    let xq = &x.q[32 * xb..32 * xb + 32];
                    let s0 = simd::dot_i8(&q[32 * g..32 * g + 16], &xq[..16]);
                    let s1 = simd::dot_i8(&q[32 * g + 16..32 * g + 32], &xq[16..]);
                    let sc0 = blk[192 + 2 * g] as i8 as i32;
                    let sc1 = blk[192 + 2 * g + 1] as i8 as i32;
                    acc += x.d[xb] * (sc0 * s0 + sc1 * s1) as f32;
                }
                sum += half(blk, 208) * acc;
            }
        }
        Type::F32 | Type::F16 | Type::BF16 => unreachable!("float rows use dot_row_f32"),
    }
    sum
}

/// The dot product of an f32 row (little-endian bytes, 4-byte aligned in
/// memory) with `x`.
pub fn dot_row_f32(row: &[f32], x: &[f32]) -> f32 {
    simd::dot(row, x)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::math::f32_to_f16;

    /// A small random generator for test data.
    struct Rng(u64);
    impl Rng {
        fn next(&mut self) -> u64 {
            self.0 ^= self.0 << 13;
            self.0 ^= self.0 >> 7;
            self.0 ^= self.0 << 17;
            self.0
        }
        fn byte(&mut self) -> u8 {
            (self.next() >> 24) as u8
        }
        fn float(&mut self) -> f32 {
            (self.next() >> 40) as f32 / (1u64 << 24) as f32 * 2.0 - 1.0
        }
    }

    fn random_row(ty: Type, n: usize, rng: &mut Rng) -> Vec<u8> {
        let mut row: Vec<u8> = (0..ty.row_bytes(n)).map(|_| rng.byte()).collect();
        // Keep the half-precision scales small and finite.
        let bb = ty.block_bytes();
        for b in 0..n / ty.block_len() {
            let blk = &mut row[b * bb..(b + 1) * bb];
            let mut put =
                |at: usize, v: f32| blk[at..at + 2].copy_from_slice(&f32_to_f16(v).to_le_bytes());
            match ty {
                Type::Q6K => put(208, 0.01),
                Type::Q4_1 | Type::Q5_1 | Type::Q4K | Type::Q5K => {
                    put(0, 0.02);
                    put(2, 0.015);
                }
                _ => put(0, 0.03),
            }
        }
        row
    }

    /// The integer product equals the product of the dequantized row with
    /// the dequantized vector.
    #[test]
    fn dot_matches_dequantized() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        for ty in [
            Type::Q4_0,
            Type::Q4_1,
            Type::Q5_0,
            Type::Q5_1,
            Type::Q8_0,
            Type::Q4K,
            Type::Q5K,
            Type::Q6K,
        ] {
            let n = 512;
            let row = random_row(ty, n, &mut rng);
            let x: Vec<f32> = (0..n).map(|_| rng.float()).collect();
            let mut qx = QVec::new(n);
            qx.set(&x);
            let xd: Vec<f32> = (0..n).map(|i| qx.d[i / 32] * qx.q[i] as f32).collect();
            let mut w = vec![0.0f32; n];
            dequantize(ty, &row, &mut w);
            let want: f64 = w.iter().zip(&xd).map(|(a, b)| *a as f64 * *b as f64).sum();
            let got = dot_row(ty, &row, &qx) as f64;
            assert!(
                (got - want).abs() < 1e-3 * want.abs().max(1.0),
                "{}: {got} vs {want}",
                ty.name()
            );
        }
    }

    /// The fused kernels (SSE2 and, where the processor has them, SSSE3
    /// and AVX2) against the plain version, on rows of every block type.
    #[cfg(target_arch = "x86_64")]
    #[test]
    fn fused_kernels_match() {
        let mut rng = Rng(0x1234_5678_9abc_def1);
        use crate::kernels::Level;
        for most in [Level::Sse2, Level::Ssse3, Level::Avx2] {
            let level = crate::kernels::limit(most);
            for ty in [
                Type::Q4_0,
                Type::Q4_1,
                Type::Q5_0,
                Type::Q5_1,
                Type::Q8_0,
                Type::Q4K,
                Type::Q5K,
                Type::Q6K,
            ] {
                for _ in 0..20 {
                    let n = 768;
                    let row = random_row(ty, n, &mut rng);
                    let x: Vec<f32> = (0..n).map(|_| rng.float()).collect();
                    let mut qx = QVec::new(n);
                    qx.set(&x);
                    let want = dot_row_ref(ty, &row, &qx);
                    let got = crate::kernels::dot_row(ty, &row, &qx);
                    assert!(
                        (got - want).abs() <= 1e-4 * want.abs().max(1.0),
                        "{} ({}): {got} vs {want}",
                        ty.name(),
                        level.name()
                    );
                }
            }
        }
    }

    #[test]
    fn known_blocks() {
        // Q8_0: d = 0.5, q = 0, 1, ..., 31.
        let mut b = vec![0u8; 34];
        b[..2].copy_from_slice(&f32_to_f16(0.5).to_le_bytes());
        for i in 0..32 {
            b[2 + i] = i as u8;
        }
        let mut out = [0.0f32; 32];
        dequantize(Type::Q8_0, &b, &mut out);
        assert_eq!(out[31], 15.5);
        // Q4_0: low nibble 1, high nibble 15 -> -7 and 7 times d = 2.
        let mut b = vec![0xf1u8; 18];
        b[..2].copy_from_slice(&f32_to_f16(2.0).to_le_bytes());
        dequantize(Type::Q4_0, &b, &mut out);
        assert_eq!(out[0], -14.0);
        assert_eq!(out[16], 14.0);
        // Q5_0: all high bits set: (1 | 16) - 16 = 1 and (15 | 16) - 16 = 15.
        let mut b = vec![0xf1u8; 22];
        b[..2].copy_from_slice(&f32_to_f16(1.0).to_le_bytes());
        dequantize(Type::Q5_0, &b, &mut out);
        assert_eq!((out[0], out[16]), (1.0, 15.0));
    }

    #[test]
    fn activation_quantization() {
        let x: Vec<f32> = (0..64).map(|i| i as f32 - 32.0).collect();
        let mut q = QVec::new(64);
        q.set(&x);
        assert_eq!(q.q[0], -127);
        assert_eq!(q.d[0], 32.0 / 127.0);
        assert_eq!(q.q[63], 127);
    }
}
