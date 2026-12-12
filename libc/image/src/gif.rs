//! GIF (the GIF89a specification, CompuServe 1990): the first frame of
//! an image, with its colour tables, transparency (Graphic Control
//! Extension), interlacing and LZW-compressed pixels. Later frames of an
//! animation are ignored.

use crate::Image;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotGif,
    Truncated,
    Corrupt,
    TooBig,
}

fn le16(d: &[u8], at: usize) -> Result<u16, Error> {
    let b = d.get(at..at + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_le_bytes([b[0], b[1]]))
}

/// The logical screen size, from the header.
pub fn size(data: &[u8]) -> Option<(u32, u32)> {
    if !is_gif(data) {
        return None;
    }
    Some((le16(data, 6).ok()? as u32, le16(data, 8).ok()? as u32))
}

pub fn is_gif(data: &[u8]) -> bool {
    data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a")
}

/// Joins the data sub-blocks that start at `at` (each a length byte and
/// that many bytes, ended by a zero length). Returns the data and where
/// the next block starts.
fn sub_blocks(d: &[u8], mut at: usize, out: &mut Vec<u8>) -> Result<usize, Error> {
    loop {
        let n = *d.get(at).ok_or(Error::Truncated)? as usize;
        at += 1;
        if n == 0 {
            return Ok(at);
        }
        out.extend_from_slice(d.get(at..at + n).ok_or(Error::Truncated)?);
        at += n;
    }
}

/// Skips data sub-blocks without keeping them.
fn skip_blocks(d: &[u8], mut at: usize) -> Result<usize, Error> {
    loop {
        let n = *d.get(at).ok_or(Error::Truncated)? as usize;
        at += 1 + n;
        if n == 0 {
            return Ok(at);
        }
        if at > d.len() {
            return Err(Error::Truncated);
        }
    }
}

/// Decodes the LZW data of one frame (variable-length codes, least
/// significant bit first) into at most `max` colour indices.
fn lzw(data: &[u8], min_size: u32, max: usize) -> Result<Vec<u8>, Error> {
    if !(2..=11).contains(&min_size) {
        return Err(Error::Corrupt);
    }
    let clear = 1u32 << min_size;
    let end = clear + 1;
    // The table: for each code, the code it extends and its last byte;
    // `len` is the length of the string a code stands for.
    let mut prefix = vec![0u16; 4096];
    let mut last = vec![0u8; 4096];
    let mut len = vec![0u16; 4096];
    for c in 0..clear {
        last[c as usize] = c as u8;
        len[c as usize] = 1;
    }
    let mut next = end + 1;
    let mut width = min_size + 1;
    let mut prev: Option<u32> = None;
    let mut out = Vec::new();
    let (mut acc, mut bits, mut pos) = (0u32, 0u32, 0usize);
    let mut scratch = Vec::new();
    loop {
        while bits < width {
            let Some(&b) = data.get(pos) else {
                // Many encoders end without an end code: keep what came.
                return Ok(out);
            };
            acc |= (b as u32) << bits;
            bits += 8;
            pos += 1;
        }
        let code = acc & ((1 << width) - 1);
        acc >>= width;
        bits -= width;
        if code == clear {
            next = end + 1;
            width = min_size + 1;
            prev = None;
            continue;
        }
        if code == end {
            return Ok(out);
        }
        // The string for `code`, written back to front into `scratch`.
        let first_of = |c: u32| -> u8 {
            let mut c = c;
            while len[c as usize] > 1 {
                c = prefix[c as usize] as u32;
            }
            last[c as usize]
        };
        let known = code < next && len[code as usize] > 0;
        let new_last = match (known, prev) {
            (true, _) => first_of(code),
            // The code being defined right now: previous string plus
            // its own first byte.
            (false, Some(p)) if code == next => first_of(p),
            _ => return Err(Error::Corrupt),
        };
        if let Some(p) = prev
            && next < 4096
        {
            prefix[next as usize] = p as u16;
            last[next as usize] = new_last;
            len[next as usize] = len[p as usize] + 1;
            next += 1;
            if next == 1 << width && width < 12 {
                width += 1;
            }
        }
        let n = len[code as usize] as usize;
        if out.len() + n > max {
            return Err(Error::TooBig);
        }
        scratch.clear();
        let mut c = code;
        loop {
            scratch.push(last[c as usize]);
            if len[c as usize] <= 1 {
                break;
            }
            c = prefix[c as usize] as u32;
        }
        out.extend(scratch.iter().rev());
        prev = Some(code);
    }
}

/// Decodes the first frame of a GIF of at most `max_pixels` pixels
/// (logical screen size). Pixels the frame does not cover, and
/// transparent ones, are fully transparent.
pub fn decode(data: &[u8], max_pixels: usize) -> Result<Image, Error> {
    if !is_gif(data) {
        return Err(Error::NotGif);
    }
    let (sw, sh) = (le16(data, 6)? as usize, le16(data, 8)? as usize);
    let flags = *data.get(10).ok_or(Error::Truncated)?;
    let mut at = 13;
    let mut global: &[u8] = &[];
    if flags & 0x80 != 0 {
        let n = 3 << ((flags & 7) + 1);
        global = data.get(at..at + n).ok_or(Error::Truncated)?;
        at += n;
    }
    let mut transparent: Option<u8> = None;
    loop {
        match *data.get(at).ok_or(Error::Truncated)? {
            // Extension: the Graphic Control Extension gives transparency.
            0x21 => {
                let label = *data.get(at + 1).ok_or(Error::Truncated)?;
                if label == 0xf9 {
                    let b = data.get(at + 2..at + 7).ok_or(Error::Truncated)?;
                    transparent = (b[0] == 4 && b[1] & 1 != 0).then_some(b[4]);
                }
                at = skip_blocks(data, at + 2)?;
            }
            0x2c => break,
            0x3b => return Err(Error::Corrupt),
            _ => return Err(Error::Corrupt),
        }
    }
    // Image descriptor.
    let (fx, fy) = (le16(data, at + 1)? as usize, le16(data, at + 3)? as usize);
    let (fw, fh) = (le16(data, at + 5)? as usize, le16(data, at + 7)? as usize);
    let iflags = *data.get(at + 9).ok_or(Error::Truncated)?;
    at += 10;
    // Some files give a zero screen size: use the frame's.
    let (w, h) = if sw == 0 || sh == 0 { (fx + fw, fy + fh) } else { (sw, sh) };
    let pixels = w.checked_mul(h).ok_or(Error::TooBig)?;
    if pixels > max_pixels || fw.checked_mul(fh).ok_or(Error::TooBig)? > max_pixels {
        return Err(Error::TooBig);
    }
    let mut table = global;
    if iflags & 0x80 != 0 {
        let n = 3 << ((iflags & 7) + 1);
        table = data.get(at..at + n).ok_or(Error::Truncated)?;
        at += n;
    }
    let min_size = *data.get(at).ok_or(Error::Truncated)? as u32;
    let mut packed = Vec::new();
    // A cut file still shows the rows that arrived.
    let _ = sub_blocks(data, at + 1, &mut packed);
    let indices = lzw(&packed, min_size, fw * fh)?;
    drop(packed);
    // Rows in the order they are stored.
    let order: Vec<usize> = if iflags & 0x40 != 0 {
        let mut o = Vec::with_capacity(fh);
        for (start, step) in [(0, 8), (4, 8), (2, 4), (1, 2)] {
            o.extend((start..fh).step_by(step));
        }
        o
    } else {
        (0..fh).collect()
    };
    let mut out = vec![0u32; pixels];
    for (i, &i_px) in indices.iter().enumerate() {
        let (row, x) = (order[i / fw], i % fw);
        let (px, py) = (fx + x, fy + row);
        if px >= w || py >= h || Some(i_px) == transparent {
            continue;
        }
        let Some(c) = table.get(3 * i_px as usize..3 * i_px as usize + 3) else { continue };
        out[py * w + px] = 0xff00_0000 | (c[0] as u32) << 16 | (c[1] as u32) << 8 | c[2] as u32;
    }
    Ok(Image { width: w as u32, height: h as u32, pixels: out })
}
