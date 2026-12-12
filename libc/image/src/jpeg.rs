//! JPEG (ITU-T T.81 | ISO/IEC 10918-1, with the JFIF and Adobe colour
//! conventions): baseline and extended sequential DCT, and progressive
//! DCT, with Huffman coding, any sampling factors, restart intervals,
//! 8-bit and 16-bit quantisation tables. Greyscale, YCbCr and RGB
//! pictures; arithmetic coding, lossless and hierarchical modes, 12-bit
//! samples and CMYK are not supported.
//!
//! Every scan's coefficients are kept until the end of the picture, so
//! sequential and progressive pictures go through the same path:
//! dequantisation, an 8x8 inverse DCT (section A.3.3), upsampling by
//! repeating samples, and the colour conversion of JFIF.

use crate::Image;
use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Error {
    NotJpeg,
    Truncated,
    Corrupt,
    /// A kind of JPEG this decoder does not handle.
    Unsupported,
    TooBig,
}

/// Where coefficient `k` of the zig-zag order sits in the 8x8 block
/// (figure A.6), row by row.
const ZIGZAG: [u8; 64] = [
    0, 1, 8, 16, 9, 2, 3, 10, 17, 24, 32, 25, 18, 11, 4, 5, 12, 19, 26, 33, 40, 48, 41, 34, 27, 20,
    13, 6, 7, 14, 21, 28, 35, 42, 49, 56, 57, 50, 43, 36, 29, 22, 15, 23, 30, 37, 44, 51, 58, 59,
    52, 45, 38, 31, 39, 46, 53, 60, 61, 54, 47, 55, 62, 63,
];

/// C(u) cos((2x + 1) u pi / 16) for x (rows) and u (columns), with
/// C(0) = 1 / sqrt(2) and C(u) = 1 otherwise (section A.3.3).
#[allow(clippy::excessive_precision, clippy::approx_constant)]
#[rustfmt::skip]
const COS: [[f32; 8]; 8] = [
    [0.707106781, 0.980785280, 0.923879533, 0.831469612, 0.707106781, 0.555570233, 0.382683432, 0.195090322],
    [0.707106781, 0.831469612, 0.382683432, -0.195090322, -0.707106781, -0.980785280, -0.923879533, -0.555570233],
    [0.707106781, 0.555570233, -0.382683432, -0.980785280, -0.707106781, 0.195090322, 0.923879533, 0.831469612],
    [0.707106781, 0.195090322, -0.923879533, -0.555570233, 0.707106781, 0.831469612, -0.382683432, -0.980785280],
    [0.707106781, -0.195090322, -0.923879533, 0.555570233, 0.707106781, -0.831469612, -0.382683432, 0.980785280],
    [0.707106781, -0.555570233, -0.382683432, 0.980785280, -0.707106781, -0.195090322, 0.923879533, -0.831469612],
    [0.707106781, -0.831469612, 0.382683432, 0.195090322, -0.707106781, 0.980785280, -0.923879533, 0.555570233],
    [0.707106781, -0.980785280, 0.923879533, -0.831469612, 0.707106781, -0.555570233, 0.382683432, -0.195090322],
];

/// A Huffman table in the form of section F.2.2.3: for each code length
/// the largest code, and where its values start.
#[derive(Clone)]
struct Huffman {
    /// Indexed by length 1..=16; -1 when no code has that length.
    max_code: [i32; 17],
    /// The first code of each length, and the index of its value.
    min_code: [i32; 17],
    val_ptr: [i32; 17],
    values: Vec<u8>,
}

impl Huffman {
    /// Builds the table from the number of codes of each length and the
    /// values (sections C.2 and F.2.2.3).
    fn new(counts: &[u8], values: &[u8]) -> Result<Huffman, Error> {
        let mut h = Huffman {
            max_code: [-1; 17],
            min_code: [0; 17],
            val_ptr: [0; 17],
            values: Vec::from(values),
        };
        let mut code = 0i32;
        let mut k = 0i32;
        for len in 1..=16 {
            let n = counts[len - 1] as i32;
            if n > 0 {
                h.val_ptr[len] = k;
                h.min_code[len] = code;
                code += n;
                k += n;
                h.max_code[len] = code - 1;
            }
            // More codes than the length allows.
            if code > 1 << len {
                return Err(Error::Corrupt);
            }
            code <<= 1;
        }
        Ok(h)
    }
}

/// Reads the entropy-coded data of a scan: bytes 0xFF are followed by a
/// stuffed 0x00; any other byte after 0xFF is a marker, where the data
/// ends (reading on gives zero bits).
struct Bits<'a> {
    data: &'a [u8],
    pos: usize,
    acc: u32,
    count: u32,
    /// A marker was reached.
    marker: bool,
}

impl Bits<'_> {
    fn fill(&mut self) {
        while self.count <= 24 {
            let mut b = 0;
            if !self.marker && self.pos < self.data.len() {
                b = self.data[self.pos];
                if b == 0xff {
                    match self.data.get(self.pos + 1) {
                        Some(0) => self.pos += 2,
                        _ => {
                            self.marker = true;
                            b = 0;
                        }
                    }
                } else {
                    self.pos += 1;
                }
            }
            self.acc |= (b as u32) << (24 - self.count);
            self.count += 8;
        }
    }

    fn bit(&mut self) -> u32 {
        self.bits(1)
    }

    fn bits(&mut self, n: u32) -> u32 {
        if n == 0 {
            return 0;
        }
        self.fill();
        let v = self.acc >> (32 - n);
        self.acc <<= n;
        self.count -= n;
        v
    }

    /// A value of `n` bits as a signed difference (section F.2.2.1,
    /// EXTEND).
    fn receive_extend(&mut self, n: u32) -> i32 {
        if n == 0 {
            return 0;
        }
        if n > 16 {
            return 0;
        }
        let v = self.bits(n) as i32;
        if v < 1 << (n - 1) { v - (1 << n) + 1 } else { v }
    }

    /// One Huffman-coded value (section F.2.2.3, DECODE).
    fn decode(&mut self, h: &Huffman) -> Result<u8, Error> {
        let mut code = 0i32;
        for len in 1..=16 {
            code = (code << 1) | self.bit() as i32;
            if code <= h.max_code[len] {
                let i = h.val_ptr[len] + code - h.min_code[len];
                return h.values.get(i as usize).copied().ok_or(Error::Corrupt);
            }
        }
        Err(Error::Corrupt)
    }

    /// Moves to the restart marker expected next, after the bits of the
    /// current interval. Returns whether it was there.
    fn restart(&mut self) -> bool {
        self.acc = 0;
        self.count = 0;
        self.marker = false;
        // Skip padding and look for RSTn.
        while self.pos + 1 < self.data.len() {
            if self.data[self.pos] == 0xff && (0xd0..=0xd7).contains(&self.data[self.pos + 1]) {
                self.pos += 2;
                return true;
            }
            if self.data[self.pos] == 0xff && self.data[self.pos + 1] != 0 {
                return false;
            }
            self.pos += 1;
        }
        false
    }
}

struct Component {
    id: u8,
    h: usize,
    v: usize,
    quant: usize,
    /// Blocks per row and rows of blocks, padded to whole MCUs.
    bw: usize,
    bh: usize,
    /// Blocks that hold picture data (for non-interleaved scans).
    used_w: usize,
    used_h: usize,
    /// Coefficients in natural (row by row) order, 64 per block.
    coef: Vec<i32>,
    dc_table: usize,
    ac_table: usize,
    dc_pred: i32,
}

struct Frame {
    progressive: bool,
    width: usize,
    height: usize,
    comps: Vec<Component>,
    hmax: usize,
    vmax: usize,
    mcus_x: usize,
    mcus_y: usize,
}

fn be16(d: &[u8], at: usize) -> Result<usize, Error> {
    let b = d.get(at..at + 2).ok_or(Error::Truncated)?;
    Ok(u16::from_be_bytes([b[0], b[1]]) as usize)
}

/// The size of a JPEG picture, from its frame header.
pub fn size(data: &[u8]) -> Option<(u32, u32)> {
    if !is_jpeg(data) {
        return None;
    }
    let mut at = 2;
    while at + 4 <= data.len() {
        if data[at] != 0xff {
            return None;
        }
        let m = data[at + 1];
        if m == 0xff {
            at += 1;
            continue;
        }
        let len = be16(data, at + 2).ok()?;
        if matches!(m, 0xc0..=0xcf) && !matches!(m, 0xc4 | 0xc8 | 0xcc) {
            let h = be16(data, at + 5).ok()?;
            let w = be16(data, at + 7).ok()?;
            return Some((w as u32, h as u32));
        }
        at += 2 + len;
    }
    None
}

pub fn is_jpeg(data: &[u8]) -> bool {
    data.starts_with(&[0xff, 0xd8, 0xff])
}

/// The scan's state for progressive AC coefficients: blocks still to
/// skip in an end-of-band run (section G.1.2.2).
struct Scan<'a> {
    bits: Bits<'a>,
    ss: usize,
    se: usize,
    ah: u32,
    al: u32,
    eobrun: u32,
}

impl Scan<'_> {
    /// One block of a sequential scan (section F.2.2).
    fn sequential(
        &mut self,
        c: &mut Component,
        block: &mut [i32],
        dc: &Huffman,
        ac: &Huffman,
    ) -> Result<(), Error> {
        let t = self.bits.decode(dc)? as u32;
        if t > 16 {
            return Err(Error::Corrupt);
        }
        c.dc_pred += self.bits.receive_extend(t);
        block[0] = c.dc_pred;
        let mut k = 1;
        while k < 64 {
            let rs = self.bits.decode(ac)?;
            let (r, s) = ((rs >> 4) as usize, (rs & 15) as u32);
            if s == 0 {
                if r != 15 {
                    break;
                }
                k += 16;
                continue;
            }
            k += r;
            if k > 63 {
                return Err(Error::Corrupt);
            }
            block[ZIGZAG[k] as usize] = self.bits.receive_extend(s);
            k += 1;
        }
        Ok(())
    }

    /// The DC coefficient in a progressive scan: first pass or one more
    /// bit (section G.1.2.1).
    fn dc(
        &mut self,
        c: &mut Component,
        block: &mut [i32],
        dc: Option<&Huffman>,
    ) -> Result<(), Error> {
        if self.ah == 0 {
            let t = self.bits.decode(dc.ok_or(Error::Corrupt)?)? as u32;
            if t > 16 {
                return Err(Error::Corrupt);
            }
            c.dc_pred += self.bits.receive_extend(t);
            block[0] = c.dc_pred << self.al;
        } else if self.bits.bit() == 1 {
            block[0] |= 1 << self.al;
        }
        Ok(())
    }

    /// AC coefficients, first pass of a band (section G.1.2.2).
    fn ac_first(&mut self, block: &mut [i32], ac: &Huffman) -> Result<(), Error> {
        if self.eobrun > 0 {
            self.eobrun -= 1;
            return Ok(());
        }
        let mut k = self.ss;
        while k <= self.se {
            let rs = self.bits.decode(ac)?;
            let (r, s) = ((rs >> 4) as u32, (rs & 15) as u32);
            if s == 0 {
                if r < 15 {
                    self.eobrun = (1 << r) - 1 + self.bits.bits(r);
                    break;
                }
                k += 16;
                continue;
            }
            k += r as usize;
            if k > 63 {
                return Err(Error::Corrupt);
            }
            block[ZIGZAG[k] as usize] = self.bits.receive_extend(s) * (1 << self.al);
            k += 1;
        }
        Ok(())
    }

    /// One more bit of an already non-zero coefficient, as a refinement
    /// pass reads it.
    fn refine(&mut self, v: &mut i32) {
        if self.bits.bit() == 1 && (*v & (1 << self.al)) == 0 {
            if *v >= 0 {
                *v += 1 << self.al;
            } else {
                *v -= 1 << self.al;
            }
        }
    }

    /// AC coefficients, refinement pass (section G.1.2.3): new
    /// coefficients are +-1 at this bit; those already non-zero get one
    /// more bit each time the decoder passes over them.
    fn ac_refine(&mut self, block: &mut [i32], ac: &Huffman) -> Result<(), Error> {
        let mut k = self.ss;
        if self.eobrun == 0 {
            while k <= self.se {
                let rs = self.bits.decode(ac)?;
                let (mut r, s) = ((rs >> 4) as i32, (rs & 15) as u32);
                let mut value = 0;
                match s {
                    0 => {
                        if r < 15 {
                            self.eobrun = (1 << r) + self.bits.bits(r as u32);
                            break;
                        }
                        // ZRL: sixteen zero coefficients are passed.
                    }
                    1 => {
                        value = if self.bits.bit() == 1 { 1 << self.al } else { -(1 << self.al) };
                    }
                    _ => return Err(Error::Corrupt),
                }
                // Pass `r` zero coefficients (refining non-zero ones on
                // the way), then place the new one.
                while k <= self.se {
                    let z = ZIGZAG[k] as usize;
                    if block[z] != 0 {
                        let mut v = block[z];
                        self.refine(&mut v);
                        block[z] = v;
                    } else {
                        if r == 0 {
                            if value != 0 {
                                block[z] = value;
                            }
                            k += 1;
                            break;
                        }
                        r -= 1;
                    }
                    k += 1;
                }
            }
        }
        if self.eobrun > 0 {
            // The rest of the band: only refinement bits.
            while k <= self.se {
                let z = ZIGZAG[k] as usize;
                if block[z] != 0 {
                    let mut v = block[z];
                    self.refine(&mut v);
                    block[z] = v;
                }
                k += 1;
            }
            self.eobrun -= 1;
        }
        Ok(())
    }
}

/// Decodes one scan starting at `at` (just after its header).
#[allow(clippy::too_many_arguments)]
fn scan(
    f: &mut Frame,
    data: &[u8],
    at: usize,
    members: &[usize],
    spectral: (usize, usize, u32, u32),
    dc_tables: &[Option<Huffman>; 4],
    ac_tables: &[Option<Huffman>; 4],
    restart: usize,
) -> Result<usize, Error> {
    let (ss, se, ah, al) = spectral;
    let mut s = Scan {
        bits: Bits { data, pos: at, acc: 0, count: 0, marker: false },
        ss,
        se,
        ah,
        al,
        eobrun: 0,
    };
    for &i in members {
        f.comps[i].dc_pred = 0;
    }
    let table = |t: &[Option<Huffman>; 4], i: usize| t[i].clone().ok_or(Error::Corrupt);
    let dc: Vec<Option<Huffman>> = members
        .iter()
        .map(|&i| {
            if ss == 0 && ah == 0 {
                table(dc_tables, f.comps[i].dc_table).map(Some)
            } else {
                Ok(None)
            }
        })
        .collect::<Result<_, _>>()?;
    let ac: Vec<Option<Huffman>> = members
        .iter()
        .map(|&i| {
            if se > 0 && (!f.progressive || ss > 0) {
                table(ac_tables, f.comps[i].ac_table).map(Some)
            } else {
                Ok(None)
            }
        })
        .collect::<Result<_, _>>()?;
    let progressive = f.progressive;
    let block_fn =
        |s: &mut Scan, c: &mut Component, m: usize, bx: usize, by: usize| -> Result<(), Error> {
            let start = (by * c.bw + bx) * 64;
            let mut block = [0i32; 64];
            block.copy_from_slice(&c.coef[start..start + 64]);
            let r = if !progressive {
                s.sequential(c, &mut block, dc[m].as_ref().unwrap(), ac[m].as_ref().unwrap())
            } else if ss == 0 {
                s.dc(c, &mut block, dc[m].as_ref())
            } else if ah == 0 {
                s.ac_first(&mut block, ac[m].as_ref().unwrap())
            } else {
                s.ac_refine(&mut block, ac[m].as_ref().unwrap())
            };
            c.coef[start..start + 64].copy_from_slice(&block);
            r
        };
    let mut done = 0usize;
    let mut next_restart = |s: &mut Scan, f: &mut Frame| {
        done += 1;
        if restart > 0 && done.is_multiple_of(restart) {
            s.bits.restart();
            s.eobrun = 0;
            for &i in members {
                f.comps[i].dc_pred = 0;
            }
        }
    };
    if members.len() == 1 {
        // A non-interleaved scan visits the component's own blocks, row
        // by row, without the padding of whole MCUs (section A.2.2).
        let i = members[0];
        for by in 0..f.comps[i].used_h {
            for bx in 0..f.comps[i].used_w {
                if let Err(e) = block_fn(&mut s, &mut f.comps[i], 0, bx, by) {
                    return if s.bits.marker { Ok(s.bits.pos) } else { Err(e) };
                }
                next_restart(&mut s, f);
            }
        }
    } else {
        for my in 0..f.mcus_y {
            for mx in 0..f.mcus_x {
                for (m, &i) in members.iter().enumerate() {
                    let (h, v) = (f.comps[i].h, f.comps[i].v);
                    for y in 0..v {
                        for x in 0..h {
                            if let Err(e) =
                                block_fn(&mut s, &mut f.comps[i], m, mx * h + x, my * v + y)
                            {
                                return if s.bits.marker { Ok(s.bits.pos) } else { Err(e) };
                            }
                        }
                    }
                }
                next_restart(&mut s, f);
            }
        }
    }
    Ok(s.bits.pos)
}

/// The inverse DCT of one dequantised block, into 8x8 samples.
fn idct(coef: &[i32], quant: &[u16; 64], out: &mut [u8; 64]) {
    let mut f = [0f32; 64];
    for i in 0..64 {
        f[i] = coef[i] as f32 * quant[i] as f32;
    }
    // Rows: g[v][x] = sum over u of COS[x][u] F[v][u].
    let mut g = [0f32; 64];
    for v in 0..8 {
        let row = &f[v * 8..v * 8 + 8];
        if row[1..].iter().all(|&c| c == 0.0) {
            let dc = row[0] * COS[0][0];
            g[v * 8..v * 8 + 8].fill(dc);
            continue;
        }
        for x in 0..8 {
            let mut sum = 0.0;
            for u in 0..8 {
                sum += COS[x][u] * row[u];
            }
            g[v * 8 + x] = sum;
        }
    }
    // Columns: f[y][x] = 1/4 sum over v of COS[y][v] g[v][x].
    for y in 0..8 {
        for x in 0..8 {
            let mut sum = 0.0;
            for v in 0..8 {
                sum += COS[y][v] * g[v * 8 + x];
            }
            let s = sum / 4.0 + 128.5;
            out[y * 8 + x] = if s <= 0.0 {
                0
            } else if s >= 255.0 {
                255
            } else {
                s as u8
            };
        }
    }
}

fn clamp(v: i32) -> u32 {
    v.clamp(0, 255) as u32
}

/// Decodes a JPEG picture of at most `max_pixels` pixels.
pub fn decode(data: &[u8], max_pixels: usize) -> Result<Image, Error> {
    if !is_jpeg(data) {
        return Err(Error::NotJpeg);
    }
    let mut quant = [[1u16; 64]; 4];
    let mut dc_tables: [Option<Huffman>; 4] = [None, None, None, None];
    let mut ac_tables: [Option<Huffman>; 4] = [None, None, None, None];
    let mut frame: Option<Frame> = None;
    let mut restart = 0;
    // Adobe's APP14 says whether three components are RGB or YCbCr.
    let mut adobe: Option<u8> = None;
    let mut jfif = false;
    let mut at = 2;
    let mut scans = 0;
    loop {
        // Find the next marker (skipping fill bytes).
        while at < data.len() && data[at] != 0xff {
            at += 1;
        }
        while at < data.len() && data[at] == 0xff {
            at += 1;
        }
        let Some(&m) = data.get(at) else { break };
        at += 1;
        match m {
            // Stuffed bytes and restart markers left after a scan, too.
            0x00 | 0xd8 | 0x01 | 0xd0..=0xd7 => continue,
            0xd9 => break,
            _ => {}
        }
        let len = be16(data, at)?;
        if len < 2 {
            return Err(Error::Corrupt);
        }
        let seg = data.get(at + 2..at + len).ok_or(Error::Truncated)?;
        match m {
            0xdb => {
                let mut p = 0;
                while p < seg.len() {
                    let (pq, tq) = ((seg[p] >> 4) as usize, (seg[p] & 15) as usize);
                    if tq > 3 || pq > 1 {
                        return Err(Error::Corrupt);
                    }
                    p += 1;
                    let n = 64 * (pq + 1);
                    let t = seg.get(p..p + n).ok_or(Error::Truncated)?;
                    for k in 0..64 {
                        let v = if pq == 0 {
                            t[k] as u16
                        } else {
                            u16::from_be_bytes([t[2 * k], t[2 * k + 1]])
                        };
                        quant[tq][ZIGZAG[k] as usize] = v;
                    }
                    p += n;
                }
            }
            0xc4 => {
                let mut p = 0;
                while p < seg.len() {
                    let (tc, th) = ((seg[p] >> 4) as usize, (seg[p] & 15) as usize);
                    if tc > 1 || th > 3 {
                        return Err(Error::Corrupt);
                    }
                    let counts = seg.get(p + 1..p + 17).ok_or(Error::Truncated)?;
                    let n: usize = counts.iter().map(|&c| c as usize).sum();
                    let values = seg.get(p + 17..p + 17 + n).ok_or(Error::Truncated)?;
                    let h = Huffman::new(counts, values)?;
                    if tc == 0 {
                        dc_tables[th] = Some(h);
                    } else {
                        ac_tables[th] = Some(h);
                    }
                    p += 17 + n;
                }
            }
            0xdd => restart = be16(seg, 0)?,
            0xe0 => jfif |= seg.starts_with(b"JFIF\0"),
            0xee => {
                if seg.starts_with(b"Adobe") && seg.len() >= 12 {
                    adobe = Some(seg[11]);
                }
            }
            0xc0..=0xc2 => {
                if frame.is_some() {
                    return Err(Error::Corrupt);
                }
                if seg.len() < 6 || seg[0] != 8 {
                    return Err(Error::Unsupported);
                }
                let height = be16(seg, 1)?;
                let width = be16(seg, 3)?;
                let n = seg[5] as usize;
                if width == 0 || height == 0 {
                    // A height given later by a DNL marker: not handled.
                    return Err(Error::Unsupported);
                }
                if width.checked_mul(height).is_none_or(|p| p > max_pixels) {
                    return Err(Error::TooBig);
                }
                if !(n == 1 || n == 3) {
                    return Err(Error::Unsupported);
                }
                let spec = seg.get(6..6 + 3 * n).ok_or(Error::Truncated)?;
                let mut comps = Vec::new();
                for c in spec.chunks(3) {
                    let (h, v) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
                    if !(1..=4).contains(&h) || !(1..=4).contains(&v) || c[2] > 3 {
                        return Err(Error::Corrupt);
                    }
                    comps.push(Component {
                        id: c[0],
                        h,
                        v,
                        quant: c[2] as usize,
                        bw: 0,
                        bh: 0,
                        used_w: 0,
                        used_h: 0,
                        coef: Vec::new(),
                        dc_table: 0,
                        ac_table: 0,
                        dc_pred: 0,
                    });
                }
                // A single component is never interleaved: its MCU is one
                // block, whatever its sampling factors say.
                if n == 1 {
                    comps[0].h = 1;
                    comps[0].v = 1;
                }
                let hmax = comps.iter().map(|c| c.h).max().unwrap();
                let vmax = comps.iter().map(|c| c.v).max().unwrap();
                let mcus_x = width.div_ceil(8 * hmax);
                let mcus_y = height.div_ceil(8 * vmax);
                let mut total = 0usize;
                for c in &mut comps {
                    c.bw = mcus_x * c.h;
                    c.bh = mcus_y * c.v;
                    c.used_w = (width * c.h).div_ceil(hmax).div_ceil(8);
                    c.used_h = (height * c.v).div_ceil(vmax).div_ceil(8);
                    total += c.bw * c.bh * 64;
                }
                // Coefficients take 4 bytes each: allow some room over
                // the pixels for padding and subsampling.
                if total > max_pixels.saturating_mul(4).max(1 << 16) {
                    return Err(Error::TooBig);
                }
                for c in &mut comps {
                    c.coef = vec![0; c.bw * c.bh * 64];
                }
                frame = Some(Frame {
                    progressive: m == 0xc2,
                    width,
                    height,
                    comps,
                    hmax,
                    vmax,
                    mcus_x,
                    mcus_y,
                });
            }
            0xc3 | 0xc5..=0xc7 | 0xc9..=0xcb | 0xcd..=0xcf => return Err(Error::Unsupported),
            0xda => {
                let f = frame.as_mut().ok_or(Error::Corrupt)?;
                let n = *seg.first().ok_or(Error::Truncated)? as usize;
                let spec = seg.get(1..1 + 2 * n).ok_or(Error::Truncated)?;
                let tail = seg.get(1 + 2 * n..4 + 2 * n).ok_or(Error::Truncated)?;
                let mut members = Vec::new();
                for c in spec.chunks(2) {
                    let i = f.comps.iter().position(|x| x.id == c[0]).ok_or(Error::Corrupt)?;
                    let (td, ta) = ((c[1] >> 4) as usize, (c[1] & 15) as usize);
                    if td > 3 || ta > 3 || members.contains(&i) {
                        return Err(Error::Corrupt);
                    }
                    f.comps[i].dc_table = td;
                    f.comps[i].ac_table = ta;
                    members.push(i);
                }
                if members.is_empty() {
                    return Err(Error::Corrupt);
                }
                let (ss, se) = (tail[0] as usize, tail[1] as usize);
                let (ah, al) = ((tail[2] >> 4) as u32, (tail[2] & 15) as u32);
                if f.progressive {
                    let bad_band = ss > se
                        || se > 63
                        || (ss == 0 && se != 0)
                        || (ss > 0 && members.len() != 1);
                    if bad_band || al > 13 || ah > 13 {
                        return Err(Error::Corrupt);
                    }
                } else if ss != 0 || se != 63 || ah != 0 || al != 0 {
                    return Err(Error::Corrupt);
                }
                let end = scan(
                    f,
                    data,
                    at + len,
                    &members,
                    (ss, se, ah, al),
                    &dc_tables,
                    &ac_tables,
                    restart,
                );
                scans += 1;
                match end {
                    Ok(p) => {
                        at = p;
                        continue;
                    }
                    // A damaged later scan of a progressive picture still
                    // leaves a coarser picture.
                    Err(_) if f.progressive && scans > 1 => break,
                    Err(e) => return Err(e),
                }
            }
            _ => {}
        }
        at += len;
    }
    let f = frame.ok_or(Error::Truncated)?;
    if scans == 0 {
        return Err(Error::Truncated);
    }
    // Samples of each component, block by block.
    let mut planes: Vec<(Vec<u8>, usize)> = Vec::new();
    for c in &f.comps {
        let stride = c.bw * 8;
        let mut plane = vec![0u8; stride * c.bh * 8];
        let mut out = [0u8; 64];
        for by in 0..c.bh {
            for bx in 0..c.bw {
                let start = (by * c.bw + bx) * 64;
                idct(&c.coef[start..start + 64], &quant[c.quant], &mut out);
                for y in 0..8 {
                    let row = (by * 8 + y) * stride + bx * 8;
                    plane[row..row + 8].copy_from_slice(&out[y * 8..y * 8 + 8]);
                }
            }
        }
        planes.push((plane, stride));
    }
    let (w, h) = (f.width, f.height);
    let mut pixels = vec![0u32; w * h];
    // A component's sample at picture pixel (x, y). Subsampled
    // components are interpolated between the centres of their samples
    // (bilinear, so 2:1 gives the weights 3/4 and 1/4), in fixed point.
    let sample = |i: usize, x: usize, y: usize| -> i32 {
        let c = &f.comps[i];
        let (plane, stride) = &planes[i];
        if c.h == f.hmax && c.v == f.vmax {
            return plane[y * stride + x] as i32;
        }
        let cw = (w * c.h).div_ceil(f.hmax) as i32;
        let ch = (h * c.v).div_ceil(f.vmax) as i32;
        // Position in the component's samples, in 1/256 (centres at .5).
        let pos = |p: usize, num: usize, den: usize, n: i32| -> (usize, usize, i32) {
            let v = ((2 * p as i32 + 1) * 256 * num as i32 / den as i32 - 256) / 2;
            let v = v.clamp(0, (n - 1) * 256);
            let a = (v >> 8) as usize;
            ((a), (a + 1).min(n as usize - 1), v & 255)
        };
        let (x0, x1, fx) = pos(x, c.h, f.hmax, cw);
        let (y0, y1, fy) = pos(y, c.v, f.vmax, ch);
        let at = |xx: usize, yy: usize| plane[yy * stride + xx] as i32;
        let top = at(x0, y0) * (256 - fx) + at(x1, y0) * fx;
        let bottom = at(x0, y1) * (256 - fx) + at(x1, y1) * fx;
        (top * (256 - fy) + bottom * fy + (1 << 15)) >> 16
    };
    let rgb = adobe == Some(0) && !jfif;
    for y in 0..h {
        for x in 0..w {
            pixels[y * w + x] = if f.comps.len() == 1 {
                let g = sample(0, x, y) as u32;
                0xff00_0000 | g << 16 | g << 8 | g
            } else if rgb {
                0xff00_0000
                    | (sample(0, x, y) as u32) << 16
                    | (sample(1, x, y) as u32) << 8
                    | sample(2, x, y) as u32
            } else {
                // JFIF YCbCr to RGB, in fixed point (16 fractional bits).
                let (yy, cb, cr) =
                    (sample(0, x, y) << 16, sample(1, x, y) - 128, sample(2, x, y) - 128);
                let r = (yy + 91881 * cr + 32768) >> 16;
                let g = (yy - 22554 * cb - 46802 * cr + 32768) >> 16;
                let b = (yy + 116130 * cb + 32768) >> 16;
                0xff00_0000 | clamp(r) << 16 | clamp(g) << 8 | clamp(b)
            };
        }
    }
    Ok(Image { width: w as u32, height: h as u32, pixels })
}
