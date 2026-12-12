//! DEFLATE decompression (RFC 1951) and the zlib (RFC 1950) and gzip
//! (RFC 1952) containers.

use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    /// The data ends too early.
    Truncated,
    /// The data breaks the format.
    Corrupt,
    /// The output would be larger than the limit given.
    TooBig,
    /// The checksum of the output does not match.
    Checksum,
}

/// Reads bits from the least significant bit of each byte on.
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    buf: u32,
    count: u32,
}

impl<'a> Bits<'a> {
    fn need(&mut self, n: u32) -> Result<(), Error> {
        while self.count < n {
            let b = *self.data.get(self.pos).ok_or(Error::Truncated)?;
            self.pos += 1;
            self.buf |= (b as u32) << self.count;
            self.count += 8;
        }
        Ok(())
    }

    /// The next `n` bits (at most 16) as a number.
    fn bits(&mut self, n: u32) -> Result<u32, Error> {
        if n == 0 {
            return Ok(0);
        }
        self.need(n)?;
        let v = self.buf & ((1 << n) - 1);
        self.buf >>= n;
        self.count -= n;
        Ok(v)
    }

    /// Drops the bits left in the current byte.
    fn align(&mut self) {
        self.buf = 0;
        self.count = 0;
    }
}

const MAX_BITS: usize = 15;

/// A canonical Huffman code, built as RFC 1951 section 3.2.2 describes:
/// codes of the same length are consecutive numbers in symbol order, and
/// the first code of each length follows from the counts of the shorter
/// lengths.
struct Huffman {
    /// Number of codes of each length.
    count: [u16; MAX_BITS + 1],
    /// The numerically first code of each length.
    first_code: [u32; MAX_BITS + 1],
    /// Where the symbols of each length start in `symbols`.
    first_symbol: [u16; MAX_BITS + 1],
    /// Symbols sorted by code length, then by value.
    symbols: [u16; 288],
}

impl Huffman {
    fn new(lengths: &[u8]) -> Result<Huffman, Error> {
        let mut h = Huffman {
            count: [0; MAX_BITS + 1],
            first_code: [0; MAX_BITS + 1],
            first_symbol: [0; MAX_BITS + 1],
            symbols: [0; 288],
        };
        for &l in lengths {
            if l != 0 {
                h.count[l as usize] += 1;
            }
        }
        // Step 2 of the RFC: the smallest code of each length. A length
        // with more codes than fit in its bits is over-subscribed.
        let mut code = 0u32;
        let mut seen = 0u16;
        for bits in 1..=MAX_BITS {
            code = (code + h.count[bits - 1] as u32) << 1;
            if code + h.count[bits] as u32 > 1 << bits {
                return Err(Error::Corrupt);
            }
            h.first_code[bits] = code;
            h.first_symbol[bits] = seen;
            seen += h.count[bits];
        }
        // Step 3: symbols take the codes of their length in order.
        let mut next = h.first_symbol;
        for (sym, &l) in lengths.iter().enumerate() {
            if l != 0 {
                h.symbols[next[l as usize] as usize] = sym as u16;
                next[l as usize] += 1;
            }
        }
        Ok(h)
    }

    /// Decodes one symbol. Huffman codes arrive most significant bit
    /// first: read a bit at a time until the bits form a code of the
    /// current length.
    fn decode(&self, b: &mut Bits) -> Result<u16, Error> {
        let mut code = 0u32;
        for bits in 1..=MAX_BITS {
            code = code << 1 | b.bits(1)?;
            let nth = code.wrapping_sub(self.first_code[bits]);
            if nth < self.count[bits] as u32 {
                return Ok(self.symbols[self.first_symbol[bits] as usize + nth as usize]);
            }
        }
        // An unused code of an incomplete set.
        Err(Error::Corrupt)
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
/// The order in which code length code lengths are stored.
const CLEN_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn block(
    b: &mut Bits,
    lit: &Huffman,
    dist: &Huffman,
    out: &mut Vec<u8>,
    max: usize,
) -> Result<(), Error> {
    loop {
        let sym = lit.decode(b)? as usize;
        if sym < 256 {
            if out.len() >= max {
                return Err(Error::TooBig);
            }
            out.push(sym as u8);
        } else if sym == 256 {
            return Ok(());
        } else {
            let i = sym - 257;
            if i >= 29 {
                return Err(Error::Corrupt);
            }
            let len = LENGTH_BASE[i] as usize + b.bits(LENGTH_EXTRA[i] as u32)? as usize;
            let d = dist.decode(b)? as usize;
            if d >= 30 {
                return Err(Error::Corrupt);
            }
            let distance = DIST_BASE[d] as usize + b.bits(DIST_EXTRA[d] as u32)? as usize;
            if distance > out.len() {
                return Err(Error::Corrupt);
            }
            if out.len() + len > max {
                return Err(Error::TooBig);
            }
            // The copy may overlap what it writes (a run).
            let start = out.len() - distance;
            for k in 0..len {
                let v = out[start + k];
                out.push(v);
            }
        }
    }
}

fn fixed_codes() -> (Huffman, Huffman) {
    let mut l = [0u8; 288];
    for (i, v) in l.iter_mut().enumerate() {
        *v = match i {
            0..=143 => 8,
            144..=255 => 9,
            256..=279 => 7,
            _ => 8,
        };
    }
    // Both tables are valid by construction.
    (
        Huffman::new(&l).unwrap_or_else(|_| unreachable!()),
        Huffman::new(&[5; 30]).unwrap_or_else(|_| unreachable!()),
    )
}

fn dynamic_codes(b: &mut Bits) -> Result<(Huffman, Huffman), Error> {
    let nlen = b.bits(5)? as usize + 257;
    let ndist = b.bits(5)? as usize + 1;
    let ncode = b.bits(4)? as usize + 4;
    if nlen > 286 || ndist > 30 {
        return Err(Error::Corrupt);
    }
    let mut cl = [0u8; 19];
    for &i in CLEN_ORDER.iter().take(ncode) {
        cl[i] = b.bits(3)? as u8;
    }
    let clen = Huffman::new(&cl)?;
    let mut lengths = [0u8; 286 + 30];
    let mut i = 0;
    while i < nlen + ndist {
        let sym = clen.decode(b)?;
        let (value, repeat) = match sym {
            0..=15 => (sym as u8, 1),
            16 => {
                if i == 0 {
                    return Err(Error::Corrupt);
                }
                (lengths[i - 1], 3 + b.bits(2)? as usize)
            }
            17 => (0, 3 + b.bits(3)? as usize),
            _ => (0, 11 + b.bits(7)? as usize),
        };
        if i + repeat > nlen + ndist {
            return Err(Error::Corrupt);
        }
        lengths[i..i + repeat].fill(value);
        i += repeat;
    }
    // The end-of-block code must exist.
    if lengths[256] == 0 {
        return Err(Error::Corrupt);
    }
    Ok((Huffman::new(&lengths[..nlen])?, Huffman::new(&lengths[nlen..nlen + ndist])?))
}

/// Decompresses a raw DEFLATE stream, appending to `out`, which may grow
/// to `max` bytes. Returns how many input bytes were used.
pub fn inflate_into(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<usize, Error> {
    let mut b = Bits { data, pos: 0, buf: 0, count: 0 };
    loop {
        let last = b.bits(1)? == 1;
        match b.bits(2)? {
            0 => {
                b.align();
                let head = data.get(b.pos..b.pos + 4).ok_or(Error::Truncated)?;
                let len = u16::from_le_bytes([head[0], head[1]]);
                let nlen = u16::from_le_bytes([head[2], head[3]]);
                if len != !nlen {
                    return Err(Error::Corrupt);
                }
                b.pos += 4;
                let stored = data.get(b.pos..b.pos + len as usize).ok_or(Error::Truncated)?;
                if out.len() + stored.len() > max {
                    return Err(Error::TooBig);
                }
                out.extend_from_slice(stored);
                b.pos += len as usize;
            }
            1 => {
                let (lit, dist) = fixed_codes();
                block(&mut b, &lit, &dist, out, max)?;
            }
            2 => {
                let (lit, dist) = dynamic_codes(&mut b)?;
                block(&mut b, &lit, &dist, out, max)?;
            }
            _ => return Err(Error::Corrupt),
        }
        if last {
            // Whole bytes still in the bit buffer were not used.
            return Ok(b.pos - (b.count / 8) as usize);
        }
    }
}

/// Adler-32 (RFC 1950 section 8.2).
pub fn adler32(data: &[u8]) -> u32 {
    let (mut a, mut b) = (1u32, 0u32);
    for chunk in data.chunks(5552) {
        for &x in chunk {
            a += x as u32;
            b += a;
        }
        a %= 65521;
        b %= 65521;
    }
    b << 16 | a
}

const fn crc_table() -> [u32; 256] {
    let mut t = [0u32; 256];
    let mut n = 0;
    while n < 256 {
        let mut c = n as u32;
        let mut k = 0;
        while k < 8 {
            c = if c & 1 != 0 { 0xedb8_8320 ^ (c >> 1) } else { c >> 1 };
            k += 1;
        }
        t[n] = c;
        n += 1;
    }
    t
}

static CRC_TABLE: [u32; 256] = crc_table();

/// CRC-32 (the one of gzip and PNG), continuing from `crc` (0 to start).
pub fn crc32(crc: u32, data: &[u8]) -> u32 {
    let mut c = !crc;
    for &b in data {
        c = CRC_TABLE[((c ^ b as u32) & 0xff) as usize] ^ (c >> 8);
    }
    !c
}

/// Decompresses a zlib stream (RFC 1950) of at most `max` output bytes.
pub fn zlib(data: &[u8], max: usize) -> Result<Vec<u8>, Error> {
    let head = data.get(..2).ok_or(Error::Truncated)?;
    let cmf_flg = u16::from_be_bytes([head[0], head[1]]);
    if head[0] & 0x0f != 8 || head[0] >> 4 > 7 || cmf_flg % 31 != 0 || head[1] & 0x20 != 0 {
        return Err(Error::Corrupt);
    }
    let mut out = Vec::new();
    let used = inflate_into(&data[2..], &mut out, max)?;
    let sum = data.get(2 + used..2 + used + 4).ok_or(Error::Truncated)?;
    if u32::from_be_bytes([sum[0], sum[1], sum[2], sum[3]]) != adler32(&out) {
        return Err(Error::Checksum);
    }
    Ok(out)
}

/// Whether `data` starts like a gzip file.
pub fn is_gzip(data: &[u8]) -> bool {
    data.starts_with(&[0x1f, 0x8b, 8])
}

/// Decompresses a gzip file (RFC 1952; the first member) of at most `max`
/// output bytes.
pub fn gzip(data: &[u8], max: usize) -> Result<Vec<u8>, Error> {
    let mut out = Vec::new();
    gzip_into(data, &mut out, max)?;
    Ok(out)
}

/// Like [`gzip`], appending to `out` (which starts empty). After an
/// error `out` keeps what was decompressed until then, so a body that
/// was cut short can still be shown in part.
pub fn gzip_into(data: &[u8], out: &mut Vec<u8>, max: usize) -> Result<(), Error> {
    if data.len() < 10 {
        return Err(Error::Truncated);
    }
    if !is_gzip(data) || data[3] & 0xe0 != 0 {
        return Err(Error::Corrupt);
    }
    let flags = data[3];
    let mut at = 10;
    if flags & 4 != 0 {
        let x = data.get(at..at + 2).ok_or(Error::Truncated)?;
        at += 2 + u16::from_le_bytes([x[0], x[1]]) as usize;
    }
    // File name and comment: zero-terminated.
    for bit in [8, 16] {
        if flags & bit != 0 {
            let rest = data.get(at..).ok_or(Error::Truncated)?;
            at += rest.iter().position(|&c| c == 0).ok_or(Error::Truncated)? + 1;
        }
    }
    if flags & 2 != 0 {
        at += 2;
    }
    let body = data.get(at..).ok_or(Error::Truncated)?;
    let used = inflate_into(body, out, max)?;
    let tail = body.get(used..used + 8).ok_or(Error::Truncated)?;
    let crc = u32::from_le_bytes([tail[0], tail[1], tail[2], tail[3]]);
    let size = u32::from_le_bytes([tail[4], tail[5], tail[6], tail[7]]);
    if crc != crc32(0, out) || size != out.len() as u32 {
        return Err(Error::Checksum);
    }
    Ok(())
}
