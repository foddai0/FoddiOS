//! DEFLATE (RFC 1951) for compressed parts: one stream per screen, cut
//! into pieces that each end on a byte boundary, so every part can be
//! read as soon as it arrives while back-references still reach into the
//! 32 KiB before it.
//!
//! A piece is a run of whole blocks, none marked final, ending with an
//! empty stored block (which is what pads it to a byte boundary).
//!
//! The compressor here writes blocks with the fixed codes only and finds
//! repeats with the chained hash table over three-byte sequences that
//! RFC 1951 section 4 describes (inside its own byte stream; it does not
//! look at the screen); the
//! decompressor reads every kind of block. Written from the RFC.

use crate::Error;

/// How far back a repeat may reach.
pub const WINDOW: usize = 32 * 1024;
/// The largest input of one `Deflater::compress` call.
pub const MAX_PIECE: usize = 16 * 1024;
const MIN_MATCH: usize = 3;
const MAX_MATCH: usize = 258;
/// How many earlier places with the same start are tried.
const CHAIN: usize = 24;
/// A repeat this long is taken without looking further.
const GOOD: usize = 64;

/// Base length and extra bits of length codes 257..=285.
const LENGTHS: [(u16, u8); 29] = [
    (3, 0),
    (4, 0),
    (5, 0),
    (6, 0),
    (7, 0),
    (8, 0),
    (9, 0),
    (10, 0),
    (11, 1),
    (13, 1),
    (15, 1),
    (17, 1),
    (19, 2),
    (23, 2),
    (27, 2),
    (31, 2),
    (35, 3),
    (43, 3),
    (51, 3),
    (59, 3),
    (67, 4),
    (83, 4),
    (99, 4),
    (115, 4),
    (131, 5),
    (163, 5),
    (195, 5),
    (227, 5),
    (258, 0),
];

/// Base distance and extra bits of distance codes 0..=29.
const DISTANCES: [(u16, u8); 30] = [
    (1, 0),
    (2, 0),
    (3, 0),
    (4, 0),
    (5, 1),
    (7, 1),
    (9, 2),
    (13, 2),
    (17, 3),
    (25, 3),
    (33, 4),
    (49, 4),
    (65, 5),
    (97, 5),
    (129, 6),
    (193, 6),
    (257, 7),
    (385, 7),
    (513, 8),
    (769, 8),
    (1025, 9),
    (1537, 9),
    (2049, 10),
    (3073, 10),
    (4097, 11),
    (6145, 11),
    (8193, 12),
    (12289, 12),
    (16385, 13),
    (24577, 13),
];

// ---------------------------------------------------------------- writing

struct BitWriter<'a> {
    out: &'a mut [u8],
    len: usize,
    bits: u32,
    count: u32,
    full: bool,
}

impl BitWriter<'_> {
    /// Appends the low `n` bits of `v`, lowest first.
    fn put(&mut self, v: u32, n: u32) {
        self.bits |= v << self.count;
        self.count += n;
        while self.count >= 8 {
            self.byte(self.bits as u8);
            self.bits >>= 8;
            self.count -= 8;
        }
    }

    /// Appends a Huffman code of `n` bits, which travels highest bit first.
    fn code(&mut self, code: u32, n: u32) {
        self.put(code.reverse_bits() >> (32 - n), n);
    }

    fn byte(&mut self, b: u8) {
        match self.out.get_mut(self.len) {
            Some(o) => {
                *o = b;
                self.len += 1;
            }
            None => self.full = true,
        }
    }

    /// A literal or the end of block (256) in the fixed code.
    fn symbol(&mut self, s: u32) {
        match s {
            0..=143 => self.code(0x30 + s, 8),
            144..=255 => self.code(0x190 + s - 144, 9),
            256..=279 => self.code(s - 256, 7),
            _ => self.code(0xc0 + s - 280, 8),
        }
    }

    /// A repeat of `len` bytes from `dist` bytes back, in the fixed codes.
    fn repeat(&mut self, len: usize, dist: usize) {
        let i = LENGTHS.iter().rposition(|&(base, _)| base as usize <= len).unwrap_or(0);
        let (base, extra) = LENGTHS[i];
        self.symbol(257 + i as u32);
        self.put((len - base as usize) as u32, extra as u32);
        let i = DISTANCES.iter().rposition(|&(base, _)| base as usize <= dist).unwrap_or(0);
        let (base, extra) = DISTANCES[i];
        self.code(i as u32, 5);
        self.put((dist - base as usize) as u32, extra as u32);
    }
}

/// The compressing end of one screen's stream.
pub struct Deflater {
    /// The last 64 KiB of the stream, by position modulo its size.
    ring: [u8; 2 * WINDOW],
    /// Per hash of three bytes: the latest position that started with them.
    head: [u32; WINDOW],
    /// Per position modulo the window: the one before it with that hash.
    prev: [u32; WINDOW],
    /// Position of the next byte of the stream (it wraps; only
    /// differences are used).
    pos: u32,
    /// How many bytes before `pos` may be referred to.
    history: usize,
}

impl Deflater {
    pub const fn new() -> Deflater {
        Deflater { ring: [0; 2 * WINDOW], head: [0; WINDOW], prev: [0; WINDOW], pos: 0, history: 0 }
    }

    /// Starts a new stream.
    pub fn reset(&mut self) {
        self.pos = 0;
        self.history = 0;
    }

    fn at(&self, pos: u32) -> u8 {
        self.ring[pos as usize % (2 * WINDOW)]
    }

    fn hash(&self, pos: u32) -> usize {
        let (a, b, c) = (self.at(pos), self.at(pos.wrapping_add(1)), self.at(pos.wrapping_add(2)));
        ((a as usize) << 10 ^ (b as usize) << 5 ^ c as usize) % WINDOW
    }

    /// Compresses `input` (at most `MAX_PIECE` bytes) as the next piece
    /// of the stream into `out`; returns its size. `None` if it does not
    /// fit `out` (or the input is too long): the stream is then as if the
    /// call had not happened, and the caller sends the data another way.
    pub fn compress(&mut self, input: &[u8], out: &mut [u8]) -> Option<usize> {
        if input.len() > MAX_PIECE {
            return None;
        }
        let start = self.pos;
        for (i, &b) in input.iter().enumerate() {
            self.ring[start.wrapping_add(i as u32) as usize % (2 * WINDOW)] = b;
        }
        let mut w = BitWriter { out, len: 0, bits: 0, count: 0, full: false };
        // Not the last block; fixed codes.
        w.put(0, 1);
        w.put(1, 2);
        let mut i = 0;
        while i < input.len() && !w.full {
            let pos = start.wrapping_add(i as u32);
            let left = input.len() - i;
            let mut best = (0usize, 0usize);
            if left >= MIN_MATCH {
                let h = self.hash(pos);
                let reach = (self.history + i).min(WINDOW);
                let limit = left.min(MAX_MATCH);
                let mut cand = self.head[h];
                let mut last = 0usize;
                for _ in 0..CHAIN {
                    let dist = pos.wrapping_sub(cand) as usize;
                    // Entries left by older data, or by a piece that was
                    // taken back, point too far or not backwards.
                    if dist == 0 || dist > reach || dist <= last {
                        break;
                    }
                    last = dist;
                    let mut n = 0;
                    while n < limit && self.at(cand.wrapping_add(n as u32)) == input[i + n] {
                        n += 1;
                    }
                    if n > best.0 {
                        best = (n, dist);
                        if n >= GOOD.min(limit) {
                            break;
                        }
                    }
                    cand = self.prev[cand as usize % WINDOW];
                }
                self.prev[pos as usize % WINDOW] = self.head[h];
                self.head[h] = pos;
            }
            if best.0 >= MIN_MATCH {
                w.repeat(best.0, best.1);
                // The places inside the repeat can start later repeats.
                for k in 1..best.0 {
                    if input.len() - (i + k) >= MIN_MATCH {
                        let p = pos.wrapping_add(k as u32);
                        let h = self.hash(p);
                        self.prev[p as usize % WINDOW] = self.head[h];
                        self.head[h] = p;
                    }
                }
                i += best.0;
            } else {
                w.symbol(input[i] as u32);
                i += 1;
            }
        }
        w.symbol(256);
        // An empty stored block: three header bits, padding, two lengths.
        w.put(0, 3);
        if w.count > 0 {
            w.put(0, 8 - w.count);
        }
        for b in [0, 0, 0xff, 0xff] {
            w.byte(b);
        }
        if w.full {
            // Taken back: `pos` stays, what was noted for these positions
            // is found out by the checks above.
            return None;
        }
        self.pos = start.wrapping_add(input.len() as u32);
        self.history = (self.history + input.len()).min(WINDOW);
        Some(w.len)
    }
}

impl Default for Deflater {
    fn default() -> Self {
        Self::new()
    }
}

// ---------------------------------------------------------------- reading

struct BitReader<'a> {
    data: &'a [u8],
    pos: usize,
    bits: u32,
    count: u32,
}

impl BitReader<'_> {
    fn bit(&mut self) -> Result<u32, Error> {
        if self.count == 0 {
            self.bits = *self.data.get(self.pos).ok_or(Error::Truncated)? as u32;
            self.pos += 1;
            self.count = 8;
        }
        let b = self.bits & 1;
        self.bits >>= 1;
        self.count -= 1;
        Ok(b)
    }

    fn take(&mut self, n: u32) -> Result<u32, Error> {
        let mut v = 0;
        for i in 0..n {
            v |= self.bit()? << i;
        }
        Ok(v)
    }

    /// Drops the rest of the byte being read.
    fn align(&mut self) {
        self.count = 0;
    }

    fn done(&self) -> bool {
        self.count == 0 && self.pos == self.data.len()
    }
}

/// A canonical Huffman code as RFC 1951 section 3.2.2 builds it: for
/// each length, how many codes there are (`bl_count` in the RFC), the
/// value of the first one (`next_code`), and where that length's symbols
/// start in `symbols`, which lists them by length and then by value.
struct Code {
    counts: [u16; 16],
    first: [u32; 16],
    offset: [u16; 16],
    symbols: [u16; 288],
}

impl Code {
    /// Builds the code from the length of each symbol's code (0: unused).
    fn new(lengths: &[u8]) -> Result<Code, Error> {
        let mut c = Code { counts: [0; 16], first: [0; 16], offset: [0; 16], symbols: [0; 288] };
        for &l in lengths {
            c.counts[l as usize] += 1;
        }
        c.counts[0] = 0;
        // Step 2 of the RFC: the first code of each length. A length whose
        // codes do not fit under 2^bits has too many of them.
        let mut next = 0u32;
        let mut at = 0u16;
        for bits in 1..16 {
            next = (next + c.counts[bits - 1] as u32) << 1;
            if next + c.counts[bits] as u32 > 1 << bits {
                return Err(Error::Invalid);
            }
            c.first[bits] = next;
            c.offset[bits] = at;
            at += c.counts[bits];
        }
        // Step 3: symbols in order take the codes of their length in order.
        let mut fill = c.offset;
        for (symbol, &l) in lengths.iter().enumerate() {
            if l != 0 {
                c.symbols[fill[l as usize] as usize] = symbol as u16;
                fill[l as usize] += 1;
            }
        }
        Ok(c)
    }

    fn read(&self, r: &mut BitReader) -> Result<u16, Error> {
        let mut code = 0u32;
        for bits in 1..16 {
            code = code << 1 | r.bit()?;
            // The codes of this length are `counts[bits]` consecutive
            // values from `first[bits]`.
            let nth = code.wrapping_sub(self.first[bits]);
            if nth < self.counts[bits] as u32 {
                return Ok(self.symbols[self.offset[bits] as usize + nth as usize]);
            }
        }
        Err(Error::Invalid)
    }
}

/// The order in which a dynamic block lists the lengths of its length
/// code (RFC 1951 section 3.2.7).
const ORDER: [u8; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

/// The decompressing end of one screen's stream.
pub struct Inflater {
    /// The last 32 KiB of what the stream produced.
    window: [u8; WINDOW],
    /// How many bytes the stream produced, modulo the window (where the
    /// next one goes) and in all up to the window's size.
    pos: usize,
    filled: usize,
}

impl Inflater {
    pub const fn new() -> Inflater {
        Inflater { window: [0; WINDOW], pos: 0, filled: 0 }
    }

    /// Starts a new stream.
    pub fn reset(&mut self) {
        self.pos = 0;
        self.filled = 0;
    }

    /// Reads the next piece of the stream; it must produce exactly
    /// `out.len()` bytes. After an error the stream cannot go on.
    pub fn inflate(&mut self, data: &[u8], out: &mut [u8]) -> Result<(), Error> {
        let mut r = BitReader { data, pos: 0, bits: 0, count: 0 };
        let mut n = 0;
        loop {
            if r.take(1)? != 0 {
                // A final block would end the stream.
                return Err(Error::Invalid);
            }
            match r.take(2)? {
                0 => {
                    r.align();
                    let len = r.take(16)?;
                    if r.take(16)? != len ^ 0xffff {
                        return Err(Error::Invalid);
                    }
                    for _ in 0..len {
                        let b = r.take(8)? as u8;
                        self.push(b, out, &mut n)?;
                    }
                    // A piece ends after a stored block, where the bytes
                    // run out.
                    if r.done() {
                        break;
                    }
                }
                1 => {
                    let mut lengths = [8u8; 288];
                    lengths[144..256].fill(9);
                    lengths[256..280].fill(7);
                    let literals = Code::new(&lengths)?;
                    let distances = Code::new(&[5u8; 30])?;
                    self.block(&mut r, &literals, &distances, out, &mut n)?;
                }
                2 => {
                    let hlit = r.take(5)? as usize + 257;
                    let hdist = r.take(5)? as usize + 1;
                    let hclen = r.take(4)? as usize + 4;
                    if hlit > 286 || hdist > 30 {
                        return Err(Error::Invalid);
                    }
                    let mut small = [0u8; 19];
                    for &o in ORDER.iter().take(hclen) {
                        small[o as usize] = r.take(3)? as u8;
                    }
                    let small = Code::new(&small)?;
                    let mut lengths = [0u8; 286 + 30];
                    let mut i = 0;
                    while i < hlit + hdist {
                        let s = small.read(&mut r)?;
                        let (value, times) = match s {
                            0..=15 => (s as u8, 1),
                            16 if i > 0 => (lengths[i - 1], 3 + r.take(2)? as usize),
                            17 => (0, 3 + r.take(3)? as usize),
                            18 => (0, 11 + r.take(7)? as usize),
                            _ => return Err(Error::Invalid),
                        };
                        if i + times > hlit + hdist {
                            return Err(Error::Invalid);
                        }
                        lengths[i..i + times].fill(value);
                        i += times;
                    }
                    // Without an end-of-block code the block never ends.
                    if lengths[256] == 0 {
                        return Err(Error::Invalid);
                    }
                    let literals = Code::new(&lengths[..hlit])?;
                    let distances = Code::new(&lengths[hlit..hlit + hdist])?;
                    self.block(&mut r, &literals, &distances, out, &mut n)?;
                }
                _ => return Err(Error::Invalid),
            }
        }
        if n == out.len() { Ok(()) } else { Err(Error::Invalid) }
    }

    fn push(&mut self, b: u8, out: &mut [u8], n: &mut usize) -> Result<(), Error> {
        *out.get_mut(*n).ok_or(Error::Invalid)? = b;
        *n += 1;
        self.window[self.pos] = b;
        self.pos = (self.pos + 1) % WINDOW;
        self.filled = (self.filled + 1).min(WINDOW);
        Ok(())
    }

    /// The literals and repeats of one block, up to its end code.
    fn block(
        &mut self,
        r: &mut BitReader,
        literals: &Code,
        distances: &Code,
        out: &mut [u8],
        n: &mut usize,
    ) -> Result<(), Error> {
        loop {
            let s = literals.read(r)? as usize;
            match s {
                0..=255 => self.push(s as u8, out, n)?,
                256 => return Ok(()),
                257..=285 => {
                    let (base, extra) = LENGTHS[s - 257];
                    let len = base as usize + r.take(extra as u32)? as usize;
                    let d = distances.read(r)? as usize;
                    let (base, extra) = *DISTANCES.get(d).ok_or(Error::Invalid)?;
                    let dist = base as usize + r.take(extra as u32)? as usize;
                    if dist > self.filled {
                        return Err(Error::Invalid);
                    }
                    for _ in 0..len {
                        let b = self.window[(self.pos + WINDOW - dist) % WINDOW];
                        self.push(b, out, n)?;
                    }
                }
                _ => return Err(Error::Invalid),
            }
        }
    }
}

impl Default for Inflater {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::boxed::Box;
    use std::vec;
    use std::vec::Vec;

    fn deflater() -> Box<Deflater> {
        // Too large for a test thread's stack.
        // SAFETY: a `Deflater` is arrays of integers and two integers, for
        // which all zeroes is a valid value.
        let mut d: Box<Deflater> = unsafe { Box::new_zeroed().assume_init() };
        d.reset();
        d
    }

    fn noise(seed: u32, n: usize) -> Vec<u8> {
        let mut x = seed | 1;
        (0..n)
            .map(|_| {
                x ^= x << 13;
                x ^= x >> 17;
                x ^= x << 5;
                (x >> 8) as u8
            })
            .collect()
    }

    /// A tile of pixels as a screen has them: flat areas, a few rows of
    /// "text" and a gradient.
    fn tile(seed: u32) -> Vec<u8> {
        let mut out = Vec::new();
        let ink = noise(seed, 64 * 64);
        for y in 0..64u32 {
            for x in 0..64u32 {
                let p: u32 = if y < 20 {
                    0x00202028
                } else if y < 40 {
                    if ink[(y * 64 + x) as usize] < 60 { 0x00f0f0f0 } else { 0x00202028 }
                } else {
                    0x00300000 + (x * 3) + (y << 8)
                };
                out.extend_from_slice(&p.to_le_bytes());
            }
        }
        out
    }

    #[test]
    fn round_trip_over_pieces() {
        let mut d = deflater();
        let mut i = Box::new(Inflater::new());
        let mut total = (0, 0);
        // Enough pieces for the window to wrap several times; every third
        // one repeats an earlier tile, which the window still holds.
        for k in 0..40u32 {
            let input = tile(if k % 3 == 2 { 2 * k - 1 } else { 2 * k + 1 });
            let mut packed = vec![0u8; input.len()];
            let n = d.compress(&input, &mut packed).expect("a tile compresses");
            let mut back = vec![0u8; input.len()];
            i.inflate(&packed[..n], &mut back).unwrap();
            assert_eq!(back, input, "piece {k}");
            total = (total.0 + input.len(), total.1 + n);
            if k % 3 == 2 {
                assert!(n < 700, "a repeated tile took {n} bytes");
            }
        }
        assert!(total.1 * 4 < total.0, "{} bytes became {}", total.0, total.1);
    }

    #[test]
    fn taken_back_when_it_does_not_fit() {
        let mut d = deflater();
        let mut i = Box::new(Inflater::new());
        let mut back = vec![0u8; MAX_PIECE];
        let mut packed = vec![0u8; MAX_PIECE];
        let first = tile(1);
        let n = d.compress(&first, &mut packed).unwrap();
        i.inflate(&packed[..n], &mut back).unwrap();
        // Noise does not get smaller: refused, and the stream is as before.
        let junk = noise(7, MAX_PIECE);
        assert_eq!(d.compress(&junk, &mut packed), None);
        assert_eq!(d.compress(&[0; MAX_PIECE + 1], &mut packed), None);
        for k in 2..4 {
            let input = tile(k);
            let n = d.compress(&input, &mut packed).unwrap();
            i.inflate(&packed[..n], &mut back).unwrap();
            assert_eq!(back, input);
        }
        // The first tile again: the stream still works.
        let n = d.compress(&first, &mut packed).unwrap();
        i.inflate(&packed[..n], &mut back).unwrap();
        assert_eq!(back, first);
    }

    #[test]
    fn short_and_empty_pieces() {
        let mut d = deflater();
        let mut i = Box::new(Inflater::new());
        let mut packed = [0u8; 64];
        for input in
            [&b""[..], b"a", b"ab", b"abc", b"abcabcabcabcabcabc", b"aaaaaaaaaaaaaaaaaaaaaaa"]
        {
            let n = d.compress(input, &mut packed).unwrap();
            let mut back = vec![0u8; input.len()];
            i.inflate(&packed[..n], &mut back).unwrap();
            assert_eq!(back, input);
        }
    }

    #[test]
    fn reads_dynamic_and_stored_blocks() {
        // `tests/text.bin` packed by another DEFLATE implementation (zlib
        // with a sync flush, at level 9 and at level 0): a block with
        // dynamic codes and a stored one.
        let text = include_bytes!("../tests/text.bin");
        let dynamic = include_bytes!("../tests/dynamic.bin");
        let stored = include_bytes!("../tests/stored.bin");
        let mut i = Box::new(Inflater::new());
        let mut back = vec![0u8; text.len()];
        i.inflate(dynamic, &mut back).unwrap();
        assert_eq!(&back[..], &text[..]);
        assert_eq!(dynamic[0] >> 1 & 3, 2, "the vector has no dynamic block");
        back.fill(0);
        i.inflate(stored, &mut back).unwrap();
        assert_eq!(&back[..], &text[..]);
    }

    #[test]
    fn refuses_damaged_pieces() {
        let mut d = deflater();
        let input = tile(3);
        let mut packed = vec![0u8; input.len()];
        let n = d.compress(&input, &mut packed).unwrap();
        let mut back = vec![0u8; input.len()];
        // Cut anywhere: an error, never a panic or a read past the end.
        for cut in 0..n {
            assert!(Inflater::new().inflate(&packed[..cut], &mut back).is_err(), "cut at {cut}");
        }
        // The wrong size of output, either way.
        assert!(Inflater::new().inflate(&packed[..n], &mut back[..100]).is_err());
        let mut more = vec![0u8; input.len() + 1];
        assert!(Inflater::new().inflate(&packed[..n], &mut more).is_err());
        // A repeat that reaches before the start of the stream.
        let mut i = Box::new(Inflater::new());
        let mut d = deflater();
        let n = d.compress(&input, &mut packed).unwrap();
        i.inflate(&packed[..n], &mut back).unwrap();
        let n = d.compress(&input, &mut packed).unwrap();
        assert!(Inflater::new().inflate(&packed[..n], &mut back).is_err());
        // A final block, and a block type that does not exist.
        assert!(Inflater::new().inflate(&[0x01, 0, 0, 0xff, 0xff], &mut []).is_err());
        assert!(Inflater::new().inflate(&[0x06, 0, 0, 0xff, 0xff], &mut []).is_err());
        // Flipped bits: any answer but a panic.
        for k in 0..n.min(300) {
            let mut bad = packed[..n].to_vec();
            bad[k] ^= 0x55;
            let _ = Inflater::new().inflate(&bad, &mut back);
        }
    }
}
