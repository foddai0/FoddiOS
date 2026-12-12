//! PNG decoding (W3C Portable Network Graphics specification, second
//! edition): greyscale, truecolour and palette images, with or without
//! alpha, 1 to 16 bits per sample, `tRNS` transparency, the five scanline
//! filters and Adam7 interlacing. Samples of 16 bits are reduced to 8.
//! Gamma and colour profiles are ignored (pixels are taken as sRGB).

use crate::Image;
use crate::inflate::{self, crc32};
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// Not a PNG file.
    NotPng,
    /// The file ends too early.
    Truncated,
    /// A chunk or the image data breaks the format.
    Corrupt,
    /// More pixels than the caller allows.
    TooBig,
}

impl From<inflate::Error> for Error {
    fn from(e: inflate::Error) -> Error {
        match e {
            inflate::Error::Truncated => Error::Truncated,
            inflate::Error::TooBig => Error::TooBig,
            _ => Error::Corrupt,
        }
    }
}

const SIGNATURE: [u8; 8] = [0x89, b'P', b'N', b'G', 0x0d, 0x0a, 0x1a, 0x0a];

struct Header {
    width: u32,
    height: u32,
    depth: u8,
    /// 0 grey, 2 RGB, 3 palette, 4 grey + alpha, 6 RGB + alpha.
    color: u8,
    interlaced: bool,
}

impl Header {
    fn channels(&self) -> usize {
        match self.color {
            0 | 3 => 1,
            4 => 2,
            2 => 3,
            _ => 4,
        }
    }

    /// Bytes of a row of `width` pixels, without the filter byte.
    fn row_bytes(&self, width: u32) -> usize {
        (width as usize * self.channels() * self.depth as usize).div_ceil(8)
    }
}

fn be32(b: &[u8]) -> u32 {
    u32::from_be_bytes([b[0], b[1], b[2], b[3]])
}

fn header(data: &[u8]) -> Result<Header, Error> {
    if data.len() < 8 || data[..8] != SIGNATURE {
        return Err(Error::NotPng);
    }
    let ihdr = data.get(8..33).ok_or(Error::Truncated)?;
    if be32(ihdr) != 13 || &ihdr[4..8] != b"IHDR" {
        return Err(Error::Corrupt);
    }
    let d = &ihdr[8..21];
    let h = Header {
        width: be32(d),
        height: be32(&d[4..]),
        depth: d[8],
        color: d[9],
        interlaced: d[12] == 1,
    };
    let depth_ok = match h.color {
        0 => matches!(h.depth, 1 | 2 | 4 | 8 | 16),
        3 => matches!(h.depth, 1 | 2 | 4 | 8),
        2 | 4 | 6 => matches!(h.depth, 8 | 16),
        _ => false,
    };
    if h.width == 0
        || h.height == 0
        || h.width > 1 << 24
        || h.height > 1 << 24
        || !depth_ok
        || d[10] != 0
        || d[11] != 0
        || d[12] > 1
    {
        return Err(Error::Corrupt);
    }
    Ok(h)
}

/// The size of a PNG image, from its header.
pub fn size(data: &[u8]) -> Option<(u32, u32)> {
    header(data).ok().map(|h| (h.width, h.height))
}

/// The Paeth predictor (section 9.4).
fn paeth(a: u8, b: u8, c: u8) -> u8 {
    let (ia, ib, ic) = (a as i32, b as i32, c as i32);
    let p = ia + ib - ic;
    let (pa, pb, pc) = ((p - ia).abs(), (p - ib).abs(), (p - ic).abs());
    if pa <= pb && pa <= pc {
        a
    } else if pb <= pc {
        b
    } else {
        c
    }
}

/// Undoes the filter of one row in place. `prev` is the row above after
/// its own filter was undone (zeroes for the first row); `bpp` is the
/// number of bytes per whole pixel.
fn unfilter(filter: u8, row: &mut [u8], prev: &[u8], bpp: usize) -> Result<(), Error> {
    match filter {
        0 => {}
        1 => {
            for i in bpp..row.len() {
                row[i] = row[i].wrapping_add(row[i - bpp]);
            }
        }
        2 => {
            for (r, p) in row.iter_mut().zip(prev) {
                *r = r.wrapping_add(*p);
            }
        }
        3 => {
            for i in 0..row.len() {
                let left = if i >= bpp { row[i - bpp] as u16 } else { 0 };
                row[i] = row[i].wrapping_add(((left + prev[i] as u16) / 2) as u8);
            }
        }
        4 => {
            for i in 0..row.len() {
                let (left, up_left) = if i >= bpp { (row[i - bpp], prev[i - bpp]) } else { (0, 0) };
                row[i] = row[i].wrapping_add(paeth(left, prev[i], up_left));
            }
        }
        _ => return Err(Error::Corrupt),
    }
    Ok(())
}

/// What turns samples into pixels.
struct Colors<'a> {
    h: &'a Header,
    palette: &'a [u8],
    /// Palette alphas, or the transparent grey/RGB value (16-bit samples).
    trns: &'a [u8],
}

impl Colors<'_> {
    /// Pixel `x` of an unfiltered row.
    fn pixel(&self, row: &[u8], x: usize) -> u32 {
        let depth = self.h.depth as usize;
        // Sample `i` of the pixel, as stored (not scaled).
        let sample = |i: usize| -> u32 {
            let n = x * self.h.channels() + i;
            match depth {
                8 => row[n] as u32,
                16 => (row[2 * n] as u32) << 8 | row[2 * n + 1] as u32,
                _ => {
                    let bit = n * depth;
                    let shift = 8 - depth - (bit % 8);
                    (row[bit / 8] as u32 >> shift) & ((1 << depth) - 1)
                }
            }
        };
        // A sample scaled to 8 bits.
        let to8 = |v: u32| -> u32 {
            match depth {
                16 => v >> 8,
                8 => v,
                _ => v * 255 / ((1 << depth) - 1),
            }
        };
        let trns16 = |i: usize| (self.trns[2 * i] as u32) << 8 | self.trns[2 * i + 1] as u32;
        match self.h.color {
            0 => {
                let v = sample(0);
                let a = if self.trns.len() >= 2 && trns16(0) == v { 0 } else { 255 };
                let g = to8(v);
                a << 24 | g << 16 | g << 8 | g
            }
            2 => {
                let (r, g, b) = (sample(0), sample(1), sample(2));
                let clear =
                    self.trns.len() >= 6 && trns16(0) == r && trns16(1) == g && trns16(2) == b;
                let a = if clear { 0 } else { 255 };
                a << 24 | to8(r) << 16 | to8(g) << 8 | to8(b)
            }
            3 => {
                let i = sample(0) as usize;
                let Some(c) = self.palette.get(3 * i..3 * i + 3) else { return 0xff00_0000 };
                let a = self.trns.get(i).copied().unwrap_or(255) as u32;
                a << 24 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32
            }
            4 => {
                let g = to8(sample(0));
                to8(sample(1)) << 24 | g << 16 | g << 8 | g
            }
            _ => to8(sample(3)) << 24 | to8(sample(0)) << 16 | to8(sample(1)) << 8 | to8(sample(2)),
        }
    }
}

/// The Adam7 passes: first column, first row, column step, row step.
const ADAM7: [(u32, u32, u32, u32); 7] = [
    (0, 0, 8, 8),
    (4, 0, 8, 8),
    (0, 4, 4, 8),
    (2, 0, 4, 4),
    (0, 2, 2, 4),
    (1, 0, 2, 2),
    (0, 1, 1, 2),
];

/// Decodes a PNG image of at most `max_pixels` pixels.
pub fn decode(data: &[u8], max_pixels: usize) -> Result<Image, Error> {
    let h = header(data)?;
    let pixels = (h.width as usize).checked_mul(h.height as usize).ok_or(Error::TooBig)?;
    if pixels > max_pixels {
        return Err(Error::TooBig);
    }
    // Walk the chunks.
    let mut palette: &[u8] = &[];
    let mut trns: &[u8] = &[];
    let mut idat: Vec<u8> = Vec::new();
    let mut at = 8;
    let mut ended = false;
    while at < data.len() {
        let head = data.get(at..at + 8).ok_or(Error::Truncated)?;
        let len = be32(head) as usize;
        let kind = &head[4..8];
        let body = data.get(at + 8..at + 8 + len).ok_or(Error::Truncated)?;
        let crc = data.get(at + 8 + len..at + 12 + len).ok_or(Error::Truncated)?;
        if crc32(crc32(0, kind), body) != be32(crc) {
            return Err(Error::Corrupt);
        }
        match kind {
            b"PLTE" => {
                if !len.is_multiple_of(3) || len > 768 {
                    return Err(Error::Corrupt);
                }
                palette = body;
            }
            b"tRNS" => trns = body,
            b"IDAT" => idat.extend_from_slice(body),
            b"IEND" => {
                ended = true;
                break;
            }
            // An unknown critical chunk (upper-case first letter) means
            // the image cannot be shown correctly.
            _ if kind[0] & 0x20 == 0 && kind != b"IHDR" => return Err(Error::Corrupt),
            _ => {}
        }
        at += 12 + len;
    }
    if !ended {
        return Err(Error::Truncated);
    }
    if h.color == 3 && palette.is_empty() {
        return Err(Error::Corrupt);
    }
    // The passes: one for a plain image, seven for Adam7.
    let passes: Vec<(u32, u32, u32, u32)> =
        if h.interlaced { ADAM7.to_vec() } else { vec![(0, 0, 1, 1)] };
    let pass_size = |&(x0, y0, dx, dy): &(u32, u32, u32, u32)| {
        (
            (h.width + dx - 1 - x0.min(h.width + dx - 1)) / dx,
            (h.height + dy - 1 - y0.min(h.height + dy - 1)) / dy,
        )
    };
    let mut total = 0usize;
    for p in &passes {
        let (w, rows) = pass_size(p);
        if w > 0 {
            total += rows as usize * (1 + h.row_bytes(w));
        }
    }
    let mut raw = inflate::zlib(&idat, total)?;
    drop(idat);
    if raw.len() < total {
        return Err(Error::Truncated);
    }
    let colors = Colors { h: &h, palette, trns };
    let bpp = (h.channels() * h.depth as usize).div_ceil(8);
    let mut out = vec![0u32; pixels];
    let mut pos = 0;
    for p in &passes {
        let (w, rows) = pass_size(p);
        if w == 0 || rows == 0 {
            continue;
        }
        let rb = h.row_bytes(w);
        let mut prev = vec![0u8; rb];
        for r in 0..rows {
            let filter = raw[pos];
            let row = &mut raw[pos + 1..pos + 1 + rb];
            unfilter(filter, row, &prev, bpp)?;
            let y = (p.1 + r * p.3) as usize;
            for x in 0..w as usize {
                out[y * h.width as usize + p.0 as usize + x * p.2 as usize] = colors.pixel(row, x);
            }
            prev.copy_from_slice(row);
            pos += 1 + rb;
        }
    }
    Ok(Image { width: h.width, height: h.height, pixels: out })
}
