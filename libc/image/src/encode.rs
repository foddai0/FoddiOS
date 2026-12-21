//! Writing pictures: PNG (W3C PNG specification, second edition) and BMP
//! (Microsoft's documentation of the bitmap file format).
//!
//! PNG files are 8-bit RGBA (colour type 6) or RGB (type 2) without
//! interlacing. Each row is filtered with the "Sub" or "Up" filter,
//! whichever leaves the smaller sum, and the rows are compressed with
//! fixed-Huffman DEFLATE blocks (RFC 1951) whose matches are found
//! through a small hash of the last positions: much smaller than stored
//! data for drawings, and simple.

use crate::inflate::{adler32, crc32};
use alloc::vec::Vec;

/// A PNG file of `width * height` pixels `0xAARRGGBB`, rows from the top.
/// `alpha` false drops the alpha channel (an opaque picture).
pub fn png(width: u32, height: u32, pixels: &[u32], alpha: bool) -> Vec<u8> {
    let bpp = if alpha { 4 } else { 3 };
    let row_len = width as usize * bpp;
    let mut raw = Vec::with_capacity((row_len + 1) * height as usize);
    let mut prev: Vec<u8> = alloc::vec![0; row_len];
    let mut row = Vec::with_capacity(row_len);
    for y in 0..height as usize {
        row.clear();
        for &p in &pixels[y * width as usize..(y + 1) * width as usize] {
            row.extend_from_slice(&[(p >> 16) as u8, (p >> 8) as u8, p as u8]);
            if alpha {
                row.push((p >> 24) as u8);
            }
        }
        let sub: Vec<u8> = (0..row_len)
            .map(|i| row[i].wrapping_sub(if i >= bpp { row[i - bpp] } else { 0 }))
            .collect();
        let up: Vec<u8> = (0..row_len).map(|i| row[i].wrapping_sub(prev[i])).collect();
        let cost = |v: &[u8]| v.iter().map(|&b| (b as i8).unsigned_abs() as u32).sum::<u32>();
        if cost(&sub) <= cost(&up) {
            raw.push(1);
            raw.extend_from_slice(&sub);
        } else {
            raw.push(2);
            raw.extend_from_slice(&up);
        }
        core::mem::swap(&mut prev, &mut row);
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"\x89PNG\r\n\x1a\n");
    let mut ihdr = Vec::with_capacity(13);
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, if alpha { 6 } else { 2 }, 0, 0, 0]);
    chunk(&mut out, b"IHDR", &ihdr);
    chunk(&mut out, b"IDAT", &zlib(&raw));
    chunk(&mut out, b"IEND", &[]);
    out
}

fn chunk(out: &mut Vec<u8>, kind: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(kind);
    out.extend_from_slice(data);
    let crc = crc32(crc32(0, kind), data);
    out.extend_from_slice(&crc.to_be_bytes());
}

/// A zlib stream (RFC 1950) of `data`.
pub fn zlib(data: &[u8]) -> Vec<u8> {
    let mut w = Bits { out: alloc::vec![0x78, 0x01], acc: 0, n: 0 };
    deflate(&mut w, data);
    w.flush();
    let mut out = w.out;
    out.extend_from_slice(&adler32(data).to_be_bytes());
    out
}

struct Bits {
    out: Vec<u8>,
    acc: u32,
    n: u32,
}

impl Bits {
    /// `count` bits of `value`, least significant first.
    fn put(&mut self, value: u32, count: u32) {
        self.acc |= value << self.n;
        self.n += count;
        while self.n >= 8 {
            self.out.push(self.acc as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }

    /// A Huffman code: most significant bit first.
    fn code(&mut self, code: u32, len: u32) {
        let mut rev = 0;
        for i in 0..len {
            rev |= (code >> i & 1) << (len - 1 - i);
        }
        self.put(rev, len);
    }

    fn flush(&mut self) {
        if self.n > 0 {
            self.out.push(self.acc as u8);
            self.acc = 0;
            self.n = 0;
        }
    }
}

/// A literal or length symbol (0..=285) in the fixed Huffman code.
fn fixed(w: &mut Bits, sym: u32) {
    match sym {
        0..=143 => w.code(0x30 + sym, 8),
        144..=255 => w.code(0x190 + sym - 144, 9),
        256..=279 => w.code(sym - 256, 7),
        _ => w.code(0xc0 + sym - 280, 8),
    }
}

const LENGTH_BASE: [u16; 29] = [
    3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131,
    163, 195, 227, 258,
];
const LENGTH_EXTRA: [u8; 29] =
    [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
    2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [
    0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13,
    13,
];

const WINDOW: usize = 32 * 1024;
const HASH: usize = 1 << 14;

/// One final block with the fixed codes; matches of 3 to 258 bytes up
/// to 32 KiB back, found through a hash of three bytes.
fn deflate(w: &mut Bits, data: &[u8]) {
    w.put(1, 1); // final block
    w.put(1, 2); // fixed Huffman codes
    let mut head = alloc::vec![usize::MAX; HASH];
    let hash = |i: usize| {
        ((data[i] as usize) << 10 ^ (data[i + 1] as usize) << 5 ^ data[i + 2] as usize) & (HASH - 1)
    };
    let mut i = 0;
    while i < data.len() {
        let mut best = (0, 0);
        if i + 3 <= data.len() {
            let h = hash(i);
            let cand = head[h];
            head[h] = i;
            if cand != usize::MAX && i - cand <= WINDOW {
                let max = (data.len() - i).min(258);
                let mut n = 0;
                while n < max && data[cand + n] == data[i + n] {
                    n += 1;
                }
                if n >= 3 {
                    best = (n, i - cand);
                }
            }
        }
        if best.0 == 0 {
            fixed(w, data[i] as u32);
            i += 1;
            continue;
        }
        let (len, dist) = best;
        let li = LENGTH_BASE.iter().rposition(|&b| b as usize <= len).unwrap_or(0);
        fixed(w, 257 + li as u32);
        w.put((len - LENGTH_BASE[li] as usize) as u32, LENGTH_EXTRA[li] as u32);
        let di = DIST_BASE.iter().rposition(|&b| b as usize <= dist).unwrap_or(0);
        w.code(di as u32, 5);
        w.put((dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
        // Remember the positions inside the match too.
        for j in i + 1..(i + len).min(data.len().saturating_sub(2)) {
            head[hash(j)] = j;
        }
        i += len;
    }
    fixed(w, 256);
}

/// A BMP file with a `BITMAPINFOHEADER`, rows from the bottom: 32 bits
/// per pixel (the fourth byte is alpha, as most readers take it) when
/// `alpha`, else 24 bits.
pub fn bmp(width: u32, height: u32, pixels: &[u32], alpha: bool) -> Vec<u8> {
    let bpp = if alpha { 4usize } else { 3 };
    let row = (width as usize * bpp).div_ceil(4) * 4;
    let offset = 14 + 40u32;
    let size = offset as usize + row * height as usize;
    let mut out = Vec::with_capacity(size);
    out.extend_from_slice(b"BM");
    out.extend_from_slice(&(size as u32).to_le_bytes());
    out.extend_from_slice(&[0; 4]);
    out.extend_from_slice(&offset.to_le_bytes());
    out.extend_from_slice(&40u32.to_le_bytes());
    out.extend_from_slice(&(width as i32).to_le_bytes());
    out.extend_from_slice(&(height as i32).to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&((bpp * 8) as u16).to_le_bytes());
    // BI_RGB.
    out.extend_from_slice(&0u32.to_le_bytes());
    out.extend_from_slice(&((row * height as usize) as u32).to_le_bytes());
    // 96 DPI in pixels per metre.
    out.extend_from_slice(&3780u32.to_le_bytes());
    out.extend_from_slice(&3780u32.to_le_bytes());
    out.extend_from_slice(&[0; 8]);
    for y in (0..height as usize).rev() {
        let start = out.len();
        for &p in &pixels[y * width as usize..(y + 1) * width as usize] {
            out.extend_from_slice(&[p as u8, (p >> 8) as u8, (p >> 16) as u8]);
            if alpha {
                out.push((p >> 24) as u8);
            }
        }
        out.resize(start + row, 0);
    }
    out
}
