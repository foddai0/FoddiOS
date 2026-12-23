//! FLAC, lossless sound, from RFC 9639.
//!
//! A frame is decoded from memory in one go. How long it is is only known
//! at its end, so the reader keeps a window of the file and widens it
//! until the frame fits. The checksums of every frame are checked: a
//! damaged one is skipped.

use alloc::vec::Vec;

use crate::{Error, Info, Source, read_exact, stereo};

/// The window of the file: its first size and the most it grows to (a
/// frame of the largest block with eight channels of 24 bits is about
/// 1.6 MB; no encoder makes one).
const WINDOW: usize = 32 * 1024;
const WINDOW_MAX: usize = 2 * 1024 * 1024;

const fn table8() -> [u8; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u8;
        let mut k = 0;
        while k < 8 {
            c = if c & 0x80 != 0 { c << 1 ^ 0x07 } else { c << 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

const fn table16() -> [u16; 256] {
    let mut t = [0; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            c = if c & 0x8000 != 0 { c << 1 ^ 0x8005 } else { c << 1 };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC8: [u8; 256] = table8();
static CRC16: [u16; 256] = table16();

fn crc8(data: &[u8]) -> u8 {
    data.iter().fold(0, |c, b| CRC8[(c ^ b) as usize])
}

fn crc16(data: &[u8]) -> u16 {
    data.iter().fold(0, |c, b| c << 8 ^ CRC16[((c >> 8) as u8 ^ b) as usize])
}

/// Why a frame could not be decoded.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Stop {
    /// It goes on after the window.
    More,
    /// There is no frame here, or a damaged one.
    Bad,
}

struct Bits<'a> {
    data: &'a [u8],
    /// The next bit.
    at: usize,
}

impl Bits<'_> {
    /// The next bits, the first one highest, zeros after the end.
    fn peek(&self) -> u64 {
        let i = self.at / 8;
        let mut b = [0u8; 8];
        if let Some(d) = self.data.get(i..i + 8) {
            b.copy_from_slice(d);
        } else {
            let d = self.data.get(i..).unwrap_or(&[]);
            b[..d.len()].copy_from_slice(d);
        }
        u64::from_be_bytes(b) << (self.at % 8)
    }

    /// `n` bits, at most 56.
    fn get(&mut self, n: u32) -> Result<u64, Stop> {
        if n == 0 {
            return Ok(0);
        }
        let v = self.peek() >> (64 - n);
        self.at += n as usize;
        if self.at > self.data.len() * 8 { Err(Stop::More) } else { Ok(v) }
    }

    fn signed(&mut self, n: u32) -> Result<i64, Stop> {
        if n == 0 {
            return Ok(0);
        }
        Ok(((self.get(n)? << (64 - n)) as i64) >> (64 - n))
    }

    /// The number of zeros before the next one, which is taken too.
    fn unary(&mut self) -> Result<u32, Stop> {
        let mut n = 0;
        loop {
            let v = self.peek();
            // At least 57 of the bits are the file's.
            let z = v.leading_zeros().min(56);
            if self.at + z as usize >= self.data.len() * 8 {
                return Err(Stop::More);
            }
            n += z;
            self.at += z as usize;
            if z < 56 {
                self.at += 1;
                return Ok(n);
            }
        }
    }
}

struct Header {
    /// Number of the frame's first sample, or of the frame when blocks
    /// have one size.
    number: u64,
    /// `number` counts samples.
    samples: bool,
    block: usize,
    rate: u32,
    /// 0 to 7: channels - 1; 8 left and side, 9 side and right, 10 mid
    /// and side.
    layout: u32,
    bits: u32,
    /// Its length in bytes.
    len: usize,
}

impl Header {
    /// `info` gives what the header leaves to the start of the file.
    fn parse(data: &[u8], info: &Info, bits: u32) -> Result<Header, Stop> {
        let mut r = Bits { data, at: 0 };
        if r.get(15)? != 0x7ffc {
            return Err(Stop::Bad);
        }
        let samples = r.get(1)? == 1;
        let (size, rate) = (r.get(4)? as u32, r.get(4)? as u32);
        let (layout, depth) = (r.get(4)? as u32, r.get(3)?);
        if r.get(1)? != 0 || layout > 10 || size == 0 || rate == 15 {
            return Err(Stop::Bad);
        }
        let bits = match depth {
            0 => bits,
            1 => 8,
            2 => 12,
            4 => 16,
            5 => 20,
            6 => 24,
            _ => return Err(Stop::Bad),
        };
        // The number is written like a UTF-8 character of up to 7 bytes.
        let first = r.get(8)? as u8;
        let extra = match first.leading_ones() {
            0 => 0,
            n @ 2..=7 => n - 1,
            _ => return Err(Stop::Bad),
        };
        let mut number = if extra == 0 { first as u64 } else { first as u64 & (0x3f >> extra) };
        for _ in 0..extra {
            let b = r.get(8)?;
            if b >> 6 != 2 {
                return Err(Stop::Bad);
            }
            number = number << 6 | b & 0x3f;
        }
        let block = match size {
            1 => 192,
            2..=5 => 144 << size,
            6 => r.get(8)? as usize + 1,
            7 => r.get(16)? as usize + 1,
            _ => 1 << size,
        };
        let rate = match rate {
            0 => info.rate,
            12 => r.get(8)? as u32 * 1000,
            13 => r.get(16)? as u32,
            14 => r.get(16)? as u32 * 10,
            n => [88200, 176400, 192000, 8000, 16000, 22050, 24000, 32000, 44100, 48000, 96000]
                [n as usize - 1],
        };
        let len = r.at / 8;
        if r.get(8)? as u8 != crc8(&data[..len]) {
            return Err(Stop::Bad);
        }
        Ok(Header { number, samples, block, rate, layout, bits, len: len + 1 })
    }

    fn channels(&self) -> usize {
        if self.layout < 8 { self.layout as usize + 1 } else { 2 }
    }
}

/// Adds the coded differences to `out`, after its `order` first samples.
fn residual(r: &mut Bits, out: &mut [i64], order: usize) -> Result<(), Stop> {
    let method = r.get(2)?;
    if method > 1 {
        return Err(Stop::Bad);
    }
    let (width, escape) = if method == 0 { (4, 15) } else { (5, 31) };
    let parts = 1usize << r.get(4)?;
    let each = out.len() / parts;
    if !out.len().is_multiple_of(parts) || each < order {
        return Err(Stop::Bad);
    }
    for (k, part) in out.chunks_exact_mut(each).enumerate() {
        let part = if k == 0 { &mut part[order..] } else { part };
        let p = r.get(width)? as u32;
        if p == escape {
            let n = r.get(5)? as u32;
            for v in part {
                *v = r.signed(n)?;
            }
            continue;
        }
        for v in part {
            let high = r.unary()? as u64;
            let u = high << p | r.get(p)?;
            *v = (u >> 1) as i64 ^ -((u & 1) as i64);
        }
    }
    Ok(())
}

fn subframe(r: &mut Bits, out: &mut [i64], bits: u32) -> Result<(), Stop> {
    let head = r.get(8)?;
    if head & 0x80 != 0 {
        return Err(Stop::Bad);
    }
    let wasted = if head & 1 != 0 { r.unary()? + 1 } else { 0 };
    if wasted >= bits {
        return Err(Stop::Bad);
    }
    let bits = bits - wasted;
    match (head >> 1) as usize {
        0 => {
            let v = r.signed(bits)?;
            out.fill(v);
        }
        1 => {
            for v in out.iter_mut() {
                *v = r.signed(bits)?;
            }
        }
        n @ 8..=12 => {
            let order = n - 8;
            start(r, out, order, bits)?;
            residual(r, out, order)?;
            for i in order..out.len() {
                let p = |k: usize| out[i - k];
                let guess = match order {
                    0 => 0,
                    1 => p(1),
                    2 => p(1).wrapping_mul(2).wrapping_sub(p(2)),
                    3 => p(1).wrapping_sub(p(2)).wrapping_mul(3).wrapping_add(p(3)),
                    _ => p(1)
                        .wrapping_add(p(3))
                        .wrapping_mul(4)
                        .wrapping_sub(p(2).wrapping_mul(6))
                        .wrapping_sub(p(4)),
                };
                out[i] = out[i].wrapping_add(guess);
            }
        }
        n @ 32.. => {
            let order = n - 31;
            start(r, out, order, bits)?;
            let precision = r.get(4)? as u32 + 1;
            let shift = r.signed(5)?;
            if precision == 16 || shift < 0 {
                return Err(Stop::Bad);
            }
            // The first coefficient goes with the nearest sample.
            let mut coef = [0i64; 32];
            for c in coef[..order].iter_mut().rev() {
                *c = r.signed(precision)?;
            }
            residual(r, out, order)?;
            for i in order..out.len() {
                let (past, rest) = out.split_at_mut(i);
                let past = &past[i - order..];
                let sum = past
                    .iter()
                    .zip(&coef[..order])
                    .fold(0i64, |s, (a, c)| s.wrapping_add(a.wrapping_mul(*c)));
                rest[0] = rest[0].wrapping_add(sum >> shift);
            }
        }
        _ => return Err(Stop::Bad),
    }
    if wasted > 0 {
        for v in out.iter_mut() {
            *v = v.wrapping_shl(wasted);
        }
    }
    Ok(())
}

/// The first samples, which are not guessed.
fn start(r: &mut Bits, out: &mut [i64], order: usize, bits: u32) -> Result<(), Stop> {
    for v in out.get_mut(..order).ok_or(Stop::Bad)? {
        *v = r.signed(bits)?;
    }
    Ok(())
}

/// Decodes the frame at the start of `data` into `work` (one channel
/// after the other). Returns its header and length in bytes.
fn frame(
    data: &[u8],
    info: &Info,
    bits: u32,
    work: &mut Vec<i64>,
) -> Result<(Header, usize), Stop> {
    let h = Header::parse(data, info, bits)?;
    if h.channels() as u32 != info.channels {
        return Err(Stop::Bad);
    }
    let mut r = Bits { data, at: h.len * 8 };
    work.clear();
    work.resize(h.block * h.channels(), 0);
    for (k, out) in work.chunks_exact_mut(h.block).enumerate() {
        // The difference of two channels needs one bit more.
        let side = matches!((h.layout, k), (8 | 10, 1) | (9, 0));
        subframe(&mut r, out, h.bits + side as u32)?;
    }
    let end = r.at.div_ceil(8);
    let sum = data.get(end..end + 2).ok_or(Stop::More)?;
    if crc16(&data[..end]) != u16::from_be_bytes([sum[0], sum[1]]) {
        return Err(Stop::Bad);
    }
    if h.layout >= 8 {
        let (a, b) = work.split_at_mut(h.block);
        for (a, b) in a.iter_mut().zip(b) {
            (*a, *b) = match h.layout {
                8 => (*a, a.wrapping_sub(*b)),
                9 => (a.wrapping_add(*b), *b),
                _ => {
                    let mid = a.wrapping_mul(2) | (*b & 1);
                    (mid.wrapping_add(*b) >> 1, mid.wrapping_sub(*b) >> 1)
                }
            };
        }
    }
    Ok((h, end + 2))
}

pub struct Flac {
    pub info: Info,
    bits: u32,
    /// The size of blocks when they all have one.
    block: u64,
    /// Where the frames start.
    first: u64,
    /// The window of the file and where it starts; `at` is the next byte.
    window: Vec<u8>,
    base: u64,
    at: usize,
    work: Vec<i64>,
}

/// Calls `visit(kind, offset, size)` for each block of metadata after the
/// mark at `start`; returns where the frames start.
pub(crate) fn metadata(
    s: &mut dyn Source,
    start: u64,
    mut visit: impl FnMut(&mut dyn Source, u8, u64, usize),
) -> Option<u64> {
    let mut at = start + 4;
    loop {
        let mut h = [0u8; 4];
        read_exact(s, at, &mut h)?;
        let size = u32::from_be_bytes([0, h[1], h[2], h[3]]);
        visit(s, h[0] & 0x7f, at + 4, size as usize);
        at += 4 + size as u64;
        if h[0] & 0x80 != 0 {
            return Some(at);
        }
    }
}

impl Flac {
    pub fn open(s: &mut dyn Source, start: u64) -> Result<Flac, Error> {
        let mut found = None;
        let first = metadata(s, start, |s, kind, at, size| {
            let mut b = [0u8; 18];
            if kind == 0 && size >= 34 && read_exact(s, at, &mut b).is_some() {
                found = Some(b);
            }
        });
        let (Some(b), Some(first)) = (found, first) else { return Err(Error::Damaged) };
        let v = u64::from_be_bytes([b[10], b[11], b[12], b[13], b[14], b[15], b[16], b[17]]);
        let info = Info {
            rate: (v >> 44) as u32,
            channels: (v >> 41 & 7) as u32 + 1,
            frames: v & 0xf_ffff_ffff,
        };
        let bits = (v >> 36 & 31) as u32 + 1;
        // 25 to 32 bits exist in the format, but not in the music people
        // have.
        if !(4000..=384_000).contains(&info.rate) || !(4..=24).contains(&bits) {
            return Err(Error::Unsupported);
        }
        let block = u16::from_be_bytes([b[2], b[3]]) as u64;
        let (window, work) = (Vec::new(), Vec::new());
        Ok(Flac { info, bits, block, first, window, base: first, at: 0, work })
    }

    /// Moves the window to the next byte and reads up to `size` bytes.
    /// Returns false when there is nothing more to read.
    fn fill(&mut self, s: &mut dyn Source, size: usize) -> bool {
        self.window.drain(..self.at);
        self.base += self.at as u64;
        self.at = 0;
        let have = self.window.len();
        if have >= size {
            return true;
        }
        self.window.resize(size, 0);
        let mut done = have;
        while done < size {
            match s.read_at(self.base + done as u64, &mut self.window[done..]) {
                0 => break,
                n => done += n,
            }
        }
        self.window.truncate(done);
        done > have
    }

    /// Decodes the next frame into `work`, skipping damaged ones; `None`
    /// at the end.
    fn frame(&mut self, s: &mut dyn Source) -> Option<Header> {
        let mut size = WINDOW;
        loop {
            if self.window.len() - self.at < WINDOW / 2 {
                self.fill(s, size);
            }
            match frame(&self.window[self.at..], &self.info, self.bits, &mut self.work) {
                Ok((h, n)) => {
                    self.at += n;
                    return Some(h);
                }
                Err(Stop::More) if size < WINDOW_MAX => {
                    size *= 2;
                    if self.fill(s, size) {
                        continue;
                    }
                    // The file ends: a header that is not one can claim a
                    // longer frame than there is.
                    self.at += 1;
                }
                Err(_) => self.at += 1,
            }
            size = WINDOW;
            // Look for the next mark of a frame.
            loop {
                let rest = &self.window[self.at.min(self.window.len())..];
                if let Some(n) = rest.windows(2).position(|w| w[0] == 0xff && w[1] & 0xfe == 0xf8) {
                    self.at += n;
                    break;
                }
                self.at = self.window.len().saturating_sub(1);
                let more = self.fill(s, WINDOW);
                if !more {
                    return None;
                }
            }
        }
    }

    pub fn next(&mut self, s: &mut dyn Source, out: &mut Vec<i16>) -> bool {
        // Frames may change the rate or the depth; players do not follow
        // the rate, and neither do we.
        let Some(h) = self.frame(s) else { return false };
        let _ = h.rate;
        let n = self.info.channels as usize;
        out.reserve(h.block * 2);
        for i in 0..h.block {
            let mut ch = [0i32; 8];
            for (k, v) in ch[..n].iter_mut().enumerate() {
                let x = self.work[k * h.block + i];
                *v = if h.bits >= 16 { x >> (h.bits - 16) } else { x << (16 - h.bits) }
                    .clamp(-32768, 32767) as i32;
            }
            out.extend(stereo(&ch[..n]));
        }
        true
    }

    fn place(&mut self, at: u64) {
        self.window.clear();
        (self.base, self.at) = (at, 0);
    }

    /// The first sample of a frame.
    fn sample(&self, h: &Header) -> u64 {
        if h.samples { h.number } else { h.number * self.block }
    }

    /// Goes to the frame that holds sample `target`, by halving the part
    /// of the file where it can be; returns the frame's first sample.
    pub fn seek(&mut self, s: &mut dyn Source, target: u64) -> u64 {
        let (mut low, mut high) = (self.first, s.size());
        let mut best = (self.first, 0);
        while high.saturating_sub(low) > 1 {
            let mid = low + (high - low) / 2;
            self.place(mid);
            let Some(h) = self.frame(s) else {
                high = mid;
                continue;
            };
            let sample = self.sample(&h);
            // Where that frame starts is not needed: `mid` finds it again.
            if sample > target {
                high = mid;
            } else if sample + h.block as u64 > target {
                best = (mid, sample);
                break;
            } else {
                best = (mid, sample);
                low = mid;
            }
        }
        self.place(best.0);
        best.1
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::Decoder;

    struct W(Vec<u8>, u32);
    impl W {
        fn put(&mut self, v: u64, n: u32) {
            for i in (0..n).rev() {
                if self.1 == 0 {
                    self.0.push(0);
                }
                *self.0.last_mut().unwrap() |= ((v >> i & 1) as u8) << (7 - self.1);
                self.1 = (self.1 + 1) % 8;
            }
        }
        fn rice(&mut self, v: i64, p: u32) {
            let u = (v << 1 ^ v >> 63) as u64;
            self.put(0, (u >> p) as u32);
            self.put(1, 1);
            self.put(u, p);
        }
    }

    /// Stereo sound, 16 bits, as mid and side with a fixed guess of the
    /// second order (what a simple encoder does), in blocks of 256.
    pub fn file(samples: &[[i16; 2]], tags: &[u8]) -> Vec<u8> {
        let mut f = b"fLaC\0\0\0\x22".to_vec();
        f.extend([1, 0, 1, 0, 0, 0, 0, 0, 0, 0]);
        let v = 44100u64 << 44 | 1 << 41 | 15 << 36 | samples.len() as u64;
        f.extend(v.to_be_bytes());
        f.extend([0; 16]);
        f.push(0x84);
        f.extend(&(tags.len() as u32).to_be_bytes()[1..]);
        f.extend(tags);
        for (n, block) in samples.chunks(256).enumerate() {
            let mut w = W(Vec::new(), 0);
            w.put(0x7ffc, 15);
            w.put(0, 1);
            w.put(0x79a8, 16);
            if n < 128 {
                w.put(n as u64, 8);
            } else {
                w.put(0xc0 | n as u64 >> 6, 8);
                w.put(0x80 | n as u64 & 63, 8);
            }
            w.put(block.len() as u64 - 1, 16);
            let c = crc8(&w.0);
            w.put(c as u64, 8);
            for side in [false, true] {
                let v: Vec<i64> = block
                    .iter()
                    .map(|s| (s[0] as i64, s[1] as i64))
                    .map(|(l, r)| if side { l - r } else { (l + r) >> 1 })
                    .collect();
                let bits = 16 + side as u32;
                if v.len() < 2 {
                    w.put(1 << 1, 8);
                    v.iter().for_each(|x| w.put(*x as u64, bits));
                    continue;
                }
                w.put(10 << 1, 8);
                w.put(v[0] as u64, bits);
                w.put(v[1] as u64, bits);
                w.put(0, 6);
                w.put(6, 4);
                for i in 2..v.len() {
                    w.rice(v[i] - 2 * v[i - 1] + v[i - 2], 6);
                }
            }
            w.1 = 0;
            let c = crc16(&w.0);
            w.0.extend(c.to_be_bytes());
            f.extend(w.0);
        }
        f
    }

    fn song(n: usize) -> Vec<[i16; 2]> {
        (0..n as i32).map(|i| [(i * 37 % 2001 - 1000) as i16, (i * i % 997) as i16]).collect()
    }

    fn all(d: &mut Decoder, s: &mut &[u8]) -> Vec<i16> {
        let mut out = Vec::new();
        while d.next(s, &mut out) {}
        out
    }

    #[test]
    fn decodes_and_seeks() {
        let song = song(70_001);
        let f = file(&song, b"");
        let mut s = &f[..];
        let mut d = Decoder::open(&mut s).unwrap();
        assert_eq!(d.info(), Info { rate: 44100, channels: 2, frames: 70_001 });
        assert_eq!(all(&mut d, &mut s), song.as_flattened());
        for at in [0u64, 1, 255, 256, 30_000, 69_999, 70_000] {
            let from = d.seek(&mut s, at);
            assert_eq!(from, at / 256 * 256);
            assert_eq!(all(&mut d, &mut s), song[from as usize..].as_flattened());
        }
    }

    #[test]
    fn skips_damage() {
        let song = song(2560);
        let good = file(&song, b"");
        let mut bad = good.clone();
        let middle = bad.len() / 2;
        bad[middle] ^= 0x10;
        let mut s = &bad[..];
        let mut d = Decoder::open(&mut s).unwrap();
        // One block of ten is lost, the rest is right.
        assert_eq!(all(&mut d, &mut s).len(), 2 * (2560 - 256));
        // Any cut and any wrong byte is handled.
        for n in (0..good.len()).step_by(7) {
            let mut s = &good[..n];
            if let Ok(mut d) = Decoder::open(&mut s) {
                all(&mut d, &mut s);
            }
            let mut f = good.clone();
            f[n] = !f[n];
            let mut s = &f[..];
            if let Ok(mut d) = Decoder::open(&mut s) {
                all(&mut d, &mut s);
                d.seek(&mut s, 1000);
            }
        }
    }

    /// Compares with a file made by another encoder and its samples, when
    /// `FODDI_MUSIC_SAMPLES` names a folder with `*.flac` and `*.raw`
    /// (16-bit stereo) pairs. Not part of the normal tests.
    #[test]
    fn other_encoders() {
        let Ok(dir) = std::env::var("FODDI_MUSIC_SAMPLES") else { return };
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_none_or(|x| x != "flac") {
                continue;
            }
            let f = std::fs::read(&p).unwrap();
            let raw = std::fs::read(p.with_extension("raw")).unwrap();
            let want: Vec<i16> =
                raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]])).collect();
            let mut s = &f[..];
            let mut d = Decoder::open(&mut s).unwrap();
            assert!(all(&mut d, &mut s) == want, "{p:?}");
        }
    }
}
