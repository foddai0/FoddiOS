//! Lossy parts (encoding 5 of the protocol document): a rectangle of at
//! most one tile as a baseline DCT picture, coded the way ITU-T T.81
//! (1992) describes and with that document's example tables, but without
//! a file around it: no markers, no table segments, no byte stuffing.
//!
//! The data is `scale: u8`, one reserved byte, then the bits. The
//! rectangle is widened to multiples of 16 by repeating its last column
//! and row, turned into Y, Cb and Cr (Cb and Cr at half the size in both
//! directions) and coded in units of 16 x 16 pixels, row by row: four Y
//! blocks (top left, top right, bottom left, bottom right), one Cb, one Cr.
//! Each 8 x 8 block is level-shifted by 128, transformed (the DCT of T.81
//! A.3.3), divided by the quantization table (T.81 tables K.1 for Y and
//! K.2 for Cb and Cr, each entry times `scale` / 100, rounded, kept in
//! 1..=255) and coded in zigzag order with the Huffman tables K.3 to K.6:
//! the DC coefficient as the difference from the same component's last
//! block, the others as runs of zeros and values, as in T.81 F.1.2. The
//! last byte is filled with 1 bits.
//!
//! Written from the text of T.81; no code of another implementation.

use crate::Error;

/// The largest side of a lossy part.
pub const MAX_SIDE: usize = 64;
/// The scale the server uses: about what is usually called quality 75.
pub const SCALE: u8 = 50;
/// The bytes before the coded bits.
pub const HEADER: usize = 2;

/// T.81 table K.1 (luminance), in row order.
const Q_Y: [u8; 64] = [
    16, 11, 10, 16, 24, 40, 51, 61, 12, 12, 14, 19, 26, 58, 60, 55, 14, 13, 16, 24, 40, 57, 69, 56,
    14, 17, 22, 29, 51, 87, 80, 62, 18, 22, 37, 56, 68, 109, 103, 77, 24, 35, 55, 64, 81, 104, 113,
    92, 49, 64, 78, 87, 103, 121, 120, 101, 72, 92, 95, 98, 112, 100, 103, 99,
];
/// T.81 table K.2 (chrominance), in row order.
const Q_C: [u8; 64] = [
    17, 18, 24, 47, 99, 99, 99, 99, 18, 21, 26, 66, 99, 99, 99, 99, 24, 26, 56, 99, 99, 99, 99, 99,
    47, 66, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
    99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99, 99,
];

/// The zigzag order of T.81 figure A.6: position in the block of each
/// coefficient in coding order.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// A Huffman table as T.81 gives it: how many codes of each length 1..=16,
/// then the values in order of their codes.
struct Table {
    bits: [u8; 16],
    values: &'static [u8],
}

/// T.81 table K.3: DC, luminance.
const DC_Y: Table = Table {
    bits: [0, 1, 5, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0, 0, 0],
    values: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
};
/// T.81 table K.4: DC, chrominance.
const DC_C: Table = Table {
    bits: [0, 3, 1, 1, 1, 1, 1, 1, 1, 1, 1, 0, 0, 0, 0, 0],
    values: &[0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11],
};
/// T.81 table K.5: AC, luminance.
const AC_Y: Table = Table {
    bits: [0, 2, 1, 3, 3, 2, 4, 3, 5, 5, 4, 4, 0, 0, 1, 0x7d],
    values: &[
        0x01, 0x02, 0x03, 0x00, 0x04, 0x11, 0x05, 0x12, 0x21, 0x31, 0x41, 0x06, 0x13, 0x51, 0x61,
        0x07, 0x22, 0x71, 0x14, 0x32, 0x81, 0x91, 0xa1, 0x08, 0x23, 0x42, 0xb1, 0xc1, 0x15, 0x52,
        0xd1, 0xf0, 0x24, 0x33, 0x62, 0x72, 0x82, 0x09, 0x0a, 0x16, 0x17, 0x18, 0x19, 0x1a, 0x25,
        0x26, 0x27, 0x28, 0x29, 0x2a, 0x34, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44, 0x45,
        0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63, 0x64,
        0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a, 0x83,
        0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97, 0x98, 0x99,
        0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4, 0xb5, 0xb6,
        0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca, 0xd2, 0xd3,
        0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe1, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7, 0xe8,
        0xe9, 0xea, 0xf1, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
};
/// T.81 table K.6: AC, chrominance.
const AC_C: Table = Table {
    bits: [0, 2, 1, 2, 4, 4, 3, 4, 7, 5, 4, 4, 0, 1, 2, 0x77],
    values: &[
        0x00, 0x01, 0x02, 0x03, 0x11, 0x04, 0x05, 0x21, 0x31, 0x06, 0x12, 0x41, 0x51, 0x07, 0x61,
        0x71, 0x13, 0x22, 0x32, 0x81, 0x08, 0x14, 0x42, 0x91, 0xa1, 0xb1, 0xc1, 0x09, 0x23, 0x33,
        0x52, 0xf0, 0x15, 0x62, 0x72, 0xd1, 0x0a, 0x16, 0x24, 0x34, 0xe1, 0x25, 0xf1, 0x17, 0x18,
        0x19, 0x1a, 0x26, 0x27, 0x28, 0x29, 0x2a, 0x35, 0x36, 0x37, 0x38, 0x39, 0x3a, 0x43, 0x44,
        0x45, 0x46, 0x47, 0x48, 0x49, 0x4a, 0x53, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5a, 0x63,
        0x64, 0x65, 0x66, 0x67, 0x68, 0x69, 0x6a, 0x73, 0x74, 0x75, 0x76, 0x77, 0x78, 0x79, 0x7a,
        0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x88, 0x89, 0x8a, 0x92, 0x93, 0x94, 0x95, 0x96, 0x97,
        0x98, 0x99, 0x9a, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xa8, 0xa9, 0xaa, 0xb2, 0xb3, 0xb4,
        0xb5, 0xb6, 0xb7, 0xb8, 0xb9, 0xba, 0xc2, 0xc3, 0xc4, 0xc5, 0xc6, 0xc7, 0xc8, 0xc9, 0xca,
        0xd2, 0xd3, 0xd4, 0xd5, 0xd6, 0xd7, 0xd8, 0xd9, 0xda, 0xe2, 0xe3, 0xe4, 0xe5, 0xe6, 0xe7,
        0xe8, 0xe9, 0xea, 0xf2, 0xf3, 0xf4, 0xf5, 0xf6, 0xf7, 0xf8, 0xf9, 0xfa,
    ],
};

/// The codes of a table by value: (code, length), as T.81 annex C
/// assigns them. Length 0: the value has no code.
struct Codes([(u16, u8); 256]);

impl Codes {
    const fn new(t: &Table) -> Codes {
        let mut codes = [(0u16, 0u8); 256];
        let mut code = 0u16;
        let mut k = 0;
        let mut len = 0;
        while len < 16 {
            let mut i = 0;
            while i < t.bits[len] {
                codes[t.values[k] as usize] = (code, len as u8 + 1);
                code += 1;
                k += 1;
                i += 1;
            }
            code <<= 1;
            len += 1;
        }
        Codes(codes)
    }
}

static ENC_DC_Y: Codes = Codes::new(&DC_Y);
static ENC_DC_C: Codes = Codes::new(&DC_C);
static ENC_AC_Y: Codes = Codes::new(&AC_Y);
static ENC_AC_C: Codes = Codes::new(&AC_C);

/// cos(k * pi / 16) * 4096 for k = 0..=8.
const COS: [i32; 9] = [4096, 4017, 3784, 3406, 2896, 2276, 1567, 799, 0];

/// cos((2x + 1) * u * pi / 16) * 4096.
const fn cosine(x: usize, u: usize) -> i32 {
    let m = (2 * x + 1) * u % 32;
    let m = if m > 16 { 32 - m } else { m };
    if m > 8 { -COS[16 - m] } else { COS[m] }
}

const fn cosines() -> [[i32; 8]; 8] {
    let mut t = [[0; 8]; 8];
    let mut u = 0;
    while u < 8 {
        let mut x = 0;
        while x < 8 {
            t[u][x] = cosine(x, u);
            x += 1;
        }
        u += 1;
    }
    t
}

/// `COSINES[u][x]`.
static COSINES: [[i32; 8]; 8] = cosines();

/// A quantization table entry at `scale`.
fn quant(table: &[u8; 64], i: usize, scale: u8) -> i32 {
    ((table[i] as i32 * scale as i32 + 50) / 100).clamp(1, 255)
}

/// Rounded division, halves away from zero.
fn div_round(a: i64, b: i64) -> i64 {
    if a >= 0 { (a + b / 2) / b } else { -((-a + b / 2) / b) }
}

/// The forward DCT of T.81 A.3.3 on samples already shifted by 128,
/// then the division by the quantization table.
fn forward(block: &[i32; 64], table: &[u8; 64], scale: u8) -> [i16; 64] {
    // Rows, then columns; each pass leaves a factor of 4096.
    let mut rows = [0i64; 64];
    for y in 0..8 {
        for u in 0..8 {
            let mut sum = 0i64;
            for x in 0..8 {
                sum += block[y * 8 + x] as i64 * COSINES[u][x] as i64;
            }
            rows[y * 8 + u] = sum;
        }
    }
    let mut out = [0i16; 64];
    for u in 0..8 {
        for (v, cos) in COSINES.iter().enumerate() {
            let mut sum = 0i64;
            for y in 0..8 {
                sum += rows[y * 8 + u] * cos[y] as i64;
            }
            // 1/4 C(u) C(v), with C(0) = 1/sqrt(2) as 2896/4096.
            let cu = if u == 0 { 2896 } else { 4096 };
            let cv = if v == 0 { 2896 } else { 4096 };
            let value = sum * cu * cv;
            let i = v * 8 + u;
            let q = quant(table, i, scale) as i64;
            // 4096^4 from the two passes and the two factors, and 4.
            out[i] = div_round(value, q << 50) as i16;
        }
    }
    out
}

/// The inverse of [`forward`]: samples, not yet shifted back.
fn inverse(coefficients: &[i16; 64], table: &[u8; 64], scale: u8) -> [i32; 64] {
    let mut cols = [0i64; 64];
    for u in 0..8 {
        for y in 0..8 {
            let mut sum = 0i64;
            for (v, cos) in COSINES.iter().enumerate() {
                let i = v * 8 + u;
                let cv = if v == 0 { 2896 } else { 4096 };
                let f = coefficients[i] as i64 * quant(table, i, scale) as i64;
                sum += f * cv * cos[y] as i64;
            }
            cols[y * 8 + u] = sum >> 12;
        }
    }
    let mut out = [0i32; 64];
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0i64;
            for u in 0..8 {
                let cu = if u == 0 { 2896 } else { 4096 };
                sum += cols[y * 8 + u] * cu * COSINES[u][x] as i64;
            }
            // 4096^3 is left, and 4.
            out[y * 8 + x] = div_round(sum, 1 << 38) as i32;
        }
    }
    out
}

struct BitWriter<'a> {
    out: &'a mut [u8],
    len: usize,
    acc: u32,
    bits: u32,
    full: bool,
}

impl BitWriter<'_> {
    fn put(&mut self, value: u32, count: u32) {
        if count == 0 {
            return;
        }
        self.acc = self.acc << count | (value & ((1 << count) - 1));
        self.bits += count;
        while self.bits >= 8 {
            let byte = (self.acc >> (self.bits - 8)) as u8;
            self.bits -= 8;
            match self.out.get_mut(self.len) {
                Some(b) => *b = byte,
                None => self.full = true,
            }
            self.len += 1;
        }
    }

    fn code(&mut self, codes: &Codes, value: u8) {
        let (code, len) = codes.0[value as usize];
        self.put(code as u32, len as u32);
    }

    /// Fills the last byte with 1 bits. `None` if the output was too small.
    fn finish(mut self) -> Option<usize> {
        if self.bits > 0 {
            let pad = 8 - self.bits;
            self.put((1 << pad) - 1, pad);
        }
        (!self.full).then_some(self.len)
    }
}

/// The size category of T.81 F.1.2.1 and the bits that follow the code.
fn magnitude(v: i32) -> (u32, u32) {
    let size = 32 - v.unsigned_abs().leading_zeros();
    let bits = if v < 0 { (v - 1) as u32 } else { v as u32 };
    (size, bits)
}

fn write_block(w: &mut BitWriter, c: &[i16; 64], last_dc: &mut i32, dc: &Codes, ac: &Codes) {
    let diff = c[0] as i32 - *last_dc;
    *last_dc = c[0] as i32;
    let (size, bits) = magnitude(diff);
    w.code(dc, size as u8);
    w.put(bits, size);
    let mut run = 0;
    for &at in &ZIGZAG[1..] {
        let v = c[at as usize] as i32;
        if v == 0 {
            run += 1;
            continue;
        }
        while run > 15 {
            w.code(ac, 0xf0);
            run -= 16;
        }
        let (size, bits) = magnitude(v);
        w.code(ac, (run << 4 | size) as u8);
        w.put(bits, size);
        run = 0;
    }
    if run > 0 {
        w.code(ac, 0x00);
    }
}

/// The planes of a rectangle widened to multiples of 16.
struct Planes {
    y: [u8; MAX_SIDE * MAX_SIDE],
    cb: [u8; MAX_SIDE * MAX_SIDE / 4],
    cr: [u8; MAX_SIDE * MAX_SIDE / 4],
}

fn block_of(plane: &[u8], stride: usize, x: usize, y: usize) -> [i32; 64] {
    let mut b = [0i32; 64];
    for r in 0..8 {
        for c in 0..8 {
            b[r * 8 + c] = plane[(y + r) * stride + x + c] as i32 - 128;
        }
    }
    b
}

fn checked(w: usize, h: usize) -> Option<(usize, usize)> {
    ((1..=MAX_SIDE).contains(&w) && (1..=MAX_SIDE).contains(&h))
        .then(|| (w.div_ceil(16) * 16, h.div_ceil(16) * 16))
}

/// Writes `pixels` (`w` x `h`, rows in order, 0x00RRGGBB) as a lossy
/// part's data at `scale`; returns the size. `None` if the rectangle is
/// larger than a tile, `scale` is 0 or the result does not fit `out`.
pub fn encode(pixels: &[u32], w: usize, h: usize, scale: u8, out: &mut [u8]) -> Option<usize> {
    let (pw, ph) = checked(w, h)?;
    if pixels.len() != w * h || scale == 0 || out.len() < HEADER {
        return None;
    }
    let mut p = Planes {
        y: [0; MAX_SIDE * MAX_SIDE],
        cb: [0; MAX_SIDE * MAX_SIDE / 4],
        cr: [0; MAX_SIDE * MAX_SIDE / 4],
    };
    // Cb and Cr are the mean of each 2 x 2 pixels.
    let mut cb = [0i32; MAX_SIDE * MAX_SIDE / 4];
    let mut cr = [0i32; MAX_SIDE * MAX_SIDE / 4];
    for y in 0..ph {
        for x in 0..pw {
            let px = pixels[y.min(h - 1) * w + x.min(w - 1)];
            let (r, g, b) = ((px >> 16 & 255) as i32, (px >> 8 & 255) as i32, (px & 255) as i32);
            p.y[y * pw + x] = ((77 * r + 150 * g + 29 * b + 128) >> 8) as u8;
            let at = y / 2 * (pw / 2) + x / 2;
            cb[at] += -43 * r - 85 * g + 128 * b;
            cr[at] += 128 * r - 107 * g - 21 * b;
        }
    }
    for i in 0..pw / 2 * (ph / 2) {
        p.cb[i] = (((cb[i] + 512) >> 10) + 128).clamp(0, 255) as u8;
        p.cr[i] = (((cr[i] + 512) >> 10) + 128).clamp(0, 255) as u8;
    }
    out[0] = scale;
    out[1] = 0;
    let mut bits = BitWriter { out: &mut out[HEADER..], len: 0, acc: 0, bits: 0, full: false };
    let mut dc = [0i32; 3];
    for my in (0..ph).step_by(16) {
        for mx in (0..pw).step_by(16) {
            for (dx, dy) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
                let c = forward(&block_of(&p.y, pw, mx + dx, my + dy), &Q_Y, scale);
                write_block(&mut bits, &c, &mut dc[0], &ENC_DC_Y, &ENC_AC_Y);
            }
            let c = forward(&block_of(&p.cb, pw / 2, mx / 2, my / 2), &Q_C, scale);
            write_block(&mut bits, &c, &mut dc[1], &ENC_DC_C, &ENC_AC_C);
            let c = forward(&block_of(&p.cr, pw / 2, mx / 2, my / 2), &Q_C, scale);
            write_block(&mut bits, &c, &mut dc[2], &ENC_DC_C, &ENC_AC_C);
        }
    }
    Some(HEADER + bits.finish()?)
}

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    bits: u32,
}

impl BitReader<'_> {
    fn bit(&mut self) -> Result<u32, Error> {
        if self.bits == 0 {
            self.acc = *self.data.get(self.pos).ok_or(Error::Truncated)? as u32;
            self.pos += 1;
            self.bits = 8;
        }
        self.bits -= 1;
        Ok(self.acc >> self.bits & 1)
    }

    fn take(&mut self, count: u32) -> Result<u32, Error> {
        let mut v = 0;
        for _ in 0..count {
            v = v << 1 | self.bit()?;
        }
        Ok(v)
    }

    /// The next value of a Huffman table (T.81 F.2.2.3).
    fn value(&mut self, t: &Table) -> Result<u8, Error> {
        let (mut code, mut first, mut index) = (0u32, 0u32, 0usize);
        for &count in &t.bits {
            code = code << 1 | self.bit()?;
            let count = count as u32;
            if code - first < count {
                return Ok(t.values[index + (code - first) as usize]);
            }
            index += count as usize;
            first = (first + count) << 1;
        }
        Err(Error::Invalid)
    }

    /// The value after a code of size category `size` (T.81 F.2.2.1).
    fn extend(&mut self, size: u32) -> Result<i32, Error> {
        if size == 0 {
            return Ok(0);
        }
        let v = self.take(size)? as i32;
        Ok(if v < 1 << (size - 1) { v - (1 << size) + 1 } else { v })
    }
}

fn read_block(
    r: &mut BitReader,
    last_dc: &mut i32,
    dc: &Table,
    ac: &Table,
) -> Result<[i16; 64], Error> {
    let mut c = [0i16; 64];
    let size = r.value(dc)? as u32;
    if size > 11 {
        return Err(Error::Invalid);
    }
    *last_dc += r.extend(size)?;
    c[0] = i16::try_from(*last_dc).map_err(|_| Error::Invalid)?;
    let mut k = 1;
    while k < 64 {
        let symbol = r.value(ac)?;
        let (run, size) = ((symbol >> 4) as usize, (symbol & 15) as u32);
        if size == 0 {
            if run == 15 {
                k += 16;
                continue;
            }
            // End of block (a run with size 0 other than 15 means nothing
            // else in these tables).
            if run != 0 {
                return Err(Error::Invalid);
            }
            break;
        }
        k += run;
        if k > 63 {
            return Err(Error::Invalid);
        }
        c[ZIGZAG[k] as usize] = r.extend(size)? as i16;
        k += 1;
    }
    Ok(c)
}

fn put_block(plane: &mut [u8], stride: usize, x: usize, y: usize, samples: &[i32; 64]) {
    for r in 0..8 {
        for c in 0..8 {
            plane[(y + r) * stride + x + c] = (samples[r * 8 + c] + 128).clamp(0, 255) as u8;
        }
    }
}

/// Reads a lossy part's data into `out` (`w` x `h` pixels, 0x00RRGGBB).
pub fn decode(data: &[u8], w: usize, h: usize, out: &mut [u32]) -> Result<(), Error> {
    let (pw, ph) = checked(w, h).ok_or(Error::Invalid)?;
    if out.len() != w * h {
        return Err(Error::Invalid);
    }
    let (&scale, rest) = data.split_first().ok_or(Error::Truncated)?;
    if scale == 0 || rest.is_empty() {
        return Err(if scale == 0 { Error::Invalid } else { Error::Truncated });
    }
    let mut p = Planes {
        y: [0; MAX_SIDE * MAX_SIDE],
        cb: [0; MAX_SIDE * MAX_SIDE / 4],
        cr: [0; MAX_SIDE * MAX_SIDE / 4],
    };
    let mut r = BitReader { data: &rest[1..], pos: 0, acc: 0, bits: 0 };
    let mut dc = [0i32; 3];
    for my in (0..ph).step_by(16) {
        for mx in (0..pw).step_by(16) {
            for (dx, dy) in [(0, 0), (8, 0), (0, 8), (8, 8)] {
                let c = read_block(&mut r, &mut dc[0], &DC_Y, &AC_Y)?;
                put_block(&mut p.y, pw, mx + dx, my + dy, &inverse(&c, &Q_Y, scale));
            }
            let c = read_block(&mut r, &mut dc[1], &DC_C, &AC_C)?;
            put_block(&mut p.cb, pw / 2, mx / 2, my / 2, &inverse(&c, &Q_C, scale));
            let c = read_block(&mut r, &mut dc[2], &DC_C, &AC_C)?;
            put_block(&mut p.cr, pw / 2, mx / 2, my / 2, &inverse(&c, &Q_C, scale));
        }
    }
    // Nothing but the fill of the last byte may follow.
    if r.pos != r.data.len() {
        return Err(Error::Invalid);
    }
    for y in 0..h {
        for x in 0..w {
            let l = p.y[y * pw + x] as i32;
            let at = y / 2 * (pw / 2) + x / 2;
            let (cb, cr) = (p.cb[at] as i32 - 128, p.cr[at] as i32 - 128);
            let red = (l + ((359 * cr + 128) >> 8)).clamp(0, 255) as u32;
            let green = (l - ((88 * cb + 183 * cr + 128) >> 8)).clamp(0, 255) as u32;
            let blue = (l + ((454 * cb + 128) >> 8)).clamp(0, 255) as u32;
            out[y * w + x] = red << 16 | green << 8 | blue;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec;
    use std::vec::Vec;

    /// A picture like a photograph: smooth shapes in three channels and
    /// a little noise, from a fixed seed.
    fn photo(w: usize, h: usize) -> Vec<u32> {
        let mut seed = 0x2545_f491u32;
        let mut out = Vec::new();
        for y in 0..h {
            for x in 0..w {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = (seed % 7) as i32 - 3;
                let (fx, fy) = (x as i32, y as i32);
                let r = 128 + (fx * 3 + fy) % 97 * 127 / 97 - 60 + noise;
                let g = 60 + fy * 150 / h as i32 + ((fx - 30) * (fx - 30) / 40) % 40 + noise;
                let b = 200 - fx * 120 / w as i32 + noise;
                let c = |v: i32| v.clamp(0, 255) as u32;
                out.push(c(r) << 16 | c(g) << 8 | c(b));
            }
        }
        out
    }

    fn error(a: &[u32], b: &[u32]) -> u32 {
        let mut sum = 0;
        for (p, q) in a.iter().zip(b) {
            for shift in [0, 8, 16] {
                sum += ((p >> shift & 255) as i32 - (q >> shift & 255) as i32).unsigned_abs();
            }
        }
        sum / (a.len() as u32 * 3)
    }

    #[test]
    fn tables_are_whole() {
        for t in [&DC_Y, &DC_C, &AC_Y, &AC_C] {
            let count: usize = t.bits.iter().map(|&b| b as usize).sum();
            assert_eq!(count, t.values.len());
            // No value twice, and the codes fit (Kraft).
            let mut seen = [false; 256];
            for &v in t.values {
                assert!(!seen[v as usize]);
                seen[v as usize] = true;
            }
            let kraft: u32 = t.bits.iter().enumerate().map(|(i, &b)| (b as u32) << (15 - i)).sum();
            assert!(kraft <= 1 << 16);
        }
        let mut seen = [false; 64];
        for &z in &ZIGZAG {
            assert!(!seen[z as usize]);
            seen[z as usize] = true;
        }
    }

    #[test]
    fn a_flat_block_is_only_dc() {
        let block = [50i32; 64];
        let c = forward(&block, &Q_Y, 100);
        assert_eq!(c[0], 25); // 8 * 50 / 16
        assert!(c[1..].iter().all(|&v| v == 0));
        let back = inverse(&c, &Q_Y, 100);
        assert!(back.iter().all(|&v| v == 50));
    }

    #[test]
    fn transform_round_trip() {
        let mut block = [0i32; 64];
        for (i, b) in block.iter_mut().enumerate() {
            *b = ((i * 37 + i / 8 * 11) % 200) as i32 - 100;
        }
        // With every divisor 1 only rounding is lost.
        let ones = [1u8; 64];
        let back = inverse(&forward(&block, &ones, 100), &ones, 100);
        for (a, b) in block.iter().zip(&back) {
            assert!((a - b).abs() <= 1, "{a} became {b}");
        }
    }

    #[test]
    fn a_photo_comes_back_close_and_small() {
        let pixels = photo(64, 64);
        let mut data = [0u8; 16384];
        let n = encode(&pixels, 64, 64, SCALE, &mut data).unwrap();
        assert!(n * 8 < 64 * 64 * 4, "{n} bytes is not an eighth of the pixels");
        let mut back = vec![0u32; 64 * 64];
        decode(&data[..n], 64, 64, &mut back).unwrap();
        let e = error(&pixels, &back);
        assert!(e <= 6, "mean error {e}");
    }

    #[test]
    fn odd_sizes() {
        for (w, h) in [(1, 1), (7, 3), (17, 64), (64, 33), (40, 40)] {
            let all = photo(64, 64);
            let mut pixels = Vec::new();
            for y in 0..h {
                pixels.extend_from_slice(&all[y * 64..y * 64 + w]);
            }
            let mut data = [0u8; 16384];
            let n = encode(&pixels, w, h, SCALE, &mut data).unwrap();
            let mut back = vec![0u32; w * h];
            decode(&data[..n], w, h, &mut back).unwrap();
            assert!(error(&pixels, &back) <= 12, "{w} x {h}");
        }
    }

    #[test]
    fn extremes_do_not_overflow() {
        // The sharpest picture there is: single pixels black and white.
        let pixels: Vec<u32> =
            (0..64 * 64).map(|i| if (i + i / 64) % 2 == 0 { 0xff_ffff } else { 0 }).collect();
        let mut data = [0u8; 32768];
        for scale in [1, SCALE, 255] {
            let n = encode(&pixels, 64, 64, scale, &mut data).unwrap();
            let mut back = vec![0u32; 64 * 64];
            decode(&data[..n], 64, 64, &mut back).unwrap();
        }
    }

    #[test]
    fn refusals() {
        let pixels = photo(64, 64);
        let mut data = [0u8; 16384];
        assert!(encode(&pixels, 65, 64, SCALE, &mut data).is_none());
        assert!(encode(&pixels, 64, 64, 0, &mut data).is_none());
        assert!(encode(&pixels, 64, 64, SCALE, &mut data[..100]).is_none());
        let n = encode(&pixels, 64, 64, SCALE, &mut data).unwrap();
        let mut back = vec![0u32; 64 * 64];
        // Cut short, with bytes after the end, with scale 0.
        assert_eq!(decode(&data[..n / 2], 64, 64, &mut back), Err(Error::Truncated));
        assert_eq!(decode(&data[..n + 1], 64, 64, &mut back), Err(Error::Invalid));
        assert_eq!(decode(&[0, 0, 0xff], 64, 64, &mut back), Err(Error::Invalid));
        assert_eq!(decode(&[], 64, 64, &mut back), Err(Error::Truncated));
        // Any bytes: an error or a picture, never a panic.
        let mut seed = 99u32;
        for _ in 0..200 {
            let mut junk = [0u8; 300];
            for b in junk.iter_mut() {
                seed = seed.wrapping_mul(1_103_515_245).wrapping_add(12345);
                *b = (seed >> 16) as u8;
            }
            junk[0] |= 1;
            let _ = decode(&junk, 64, 64, &mut back);
        }
    }
}
