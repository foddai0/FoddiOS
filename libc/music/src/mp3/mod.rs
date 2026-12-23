//! MP3: MPEG-1 and MPEG-2 audio Layer III, from ISO/IEC 11172-3 and
//! 13818-3 (and the usual extension to 8, 11.025 and 12 kHz). The patents
//! known to cover it are regarded as expired (ADR-0110).
//!
//! A frame's bits may begin in the frames before it (the "reservoir"), so
//! those are kept. A damaged frame is played as silence. The number of
//! frames and the silence that encoders add at both ends come from the
//! note most encoders leave in the first frame.

mod tables;

use alloc::vec::Vec;
use core::ops::Range;

use foddi_math::{PI, cos, pow, sin, sqrt};

use crate::{Error, Info, Source, read_exact};
use tables::{LONG, SELECT, SHORT, TABLES, WINDOW};

/// The window of the file that is kept in memory.
const READ: usize = 32 * 1024;
/// How far a frame is searched for in what is not one.
const SEARCH: u64 = 256 * 1024;
/// Frames decoded and thrown away before the place that was asked for:
/// they fill the reservoir and the overlap.
const RUN_UP: u64 = 10;
/// The delay of the decoder itself, in samples.
const DELAY: u64 = 529;

/// One `f32` for each frequency line of a granule.
type Lines = [f32; 576];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Header {
    /// 0 MPEG-1, 1 MPEG-2, 2 the extension to lower rates.
    version: u8,
    crc: bool,
    kbps: u32,
    /// 0 the highest rate of the version, 1, 2.
    rate_index: u8,
    padding: bool,
    /// 0 stereo, 1 joint, 2 two languages, 3 one channel.
    mode: u8,
    /// With mode 1: bit 0 intensity stereo, bit 1 sum and difference.
    extension: u8,
}

impl Header {
    fn parse(b: &[u8]) -> Option<Header> {
        let &[a, b, c, d, ..] = b else { return None };
        if a != 0xff || b & 0xe6 != 0xe2 {
            return None;
        }
        let version = match b >> 3 & 3 {
            3 => 0,
            2 => 1,
            0 => 2,
            _ => return None,
        };
        let kbps = if version == 0 {
            [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320, 0]
        } else {
            [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160, 0]
        }[(c >> 4) as usize];
        let rate_index = c >> 2 & 3;
        if kbps == 0 || rate_index == 3 {
            return None;
        }
        Some(Header {
            version,
            crc: b & 1 == 0,
            kbps,
            rate_index,
            padding: c & 2 != 0,
            mode: d >> 6,
            extension: if d >> 6 == 1 { d >> 4 & 3 } else { 0 },
        })
    }

    fn rate(&self) -> u32 {
        [44100, 48000, 32000][self.rate_index as usize] >> self.version
    }

    fn channels(&self) -> usize {
        if self.mode == 3 { 1 } else { 2 }
    }

    fn granules(&self) -> usize {
        if self.version == 0 { 2 } else { 1 }
    }

    fn samples(&self) -> u64 {
        self.granules() as u64 * 576
    }

    /// The bytes of the whole frame without padding, times the rate.
    fn bytes_times_rate(&self) -> u64 {
        self.samples() / 8 * self.kbps as u64 * 1000
    }

    fn size(&self) -> usize {
        (self.bytes_times_rate() / self.rate() as u64) as usize + self.padding as usize
    }

    fn side_len(&self) -> usize {
        match (self.version, self.mode) {
            (0, 3) => 17,
            (0, _) => 32,
            (_, 3) => 9,
            _ => 17,
        }
    }

    /// Where the main data starts in the frame.
    fn body(&self) -> usize {
        4 + 2 * self.crc as usize + self.side_len()
    }

    /// Frames of one file have these in common.
    fn like(&self, o: &Header) -> bool {
        (self.version, self.rate_index, self.mode == 3) == (o.version, o.rate_index, o.mode == 3)
    }

    /// In a mixed block, the lines with long blocks and their bands.
    fn mixed_lines(&self) -> usize {
        3 * SHORT[self.bands()][3] as usize
    }

    fn mixed_bands(&self) -> usize {
        if self.version == 0 { 8 } else { 6 }
    }

    /// The row of the band tables.
    fn bands(&self) -> usize {
        self.version as usize * 3 + self.rate_index as usize
    }
}

struct Bits<'a> {
    data: &'a [u8],
    at: usize,
}

impl Bits<'_> {
    /// The next `n` (at most 24) bits; zeros after the end.
    fn get(&mut self, n: u32) -> u32 {
        let first = self.at / 8;
        let word = (0..4)
            .fold(0u32, |w, i| w << 8 | self.data.get(first + i).copied().unwrap_or(0) as u32);
        let v = (word << (self.at % 8)) >> 8;
        self.at += n as usize;
        // `v` has at least 25 - 1 good bits.
        v >> (24 - n)
    }

    fn bit(&mut self) -> bool {
        self.get(1) != 0
    }
}

/// What the side information says about one channel of a granule.
#[derive(Clone, Copy, Default)]
struct Granule {
    bits: usize,
    big_values: usize,
    gain: i32,
    compress: u32,
    /// 0 long, 1 start, 2 short, 3 stop.
    block: u8,
    mixed: bool,
    tables: [u8; 3],
    subblock_gain: [i32; 3],
    /// Where the second and the third region of the pairs start.
    regions: [usize; 2],
    preflag: bool,
    scale: bool,
    quads_plain: bool,
}

/// A granule's scale factors, and the values that mean "no direction" in
/// intensity stereo.
#[derive(Clone, Copy)]
struct Scales {
    /// Long bands first, then the short ones, three windows each.
    long: [u8; 23],
    short: [[u8; 3]; 14],
    none_long: [u8; 23],
    none_short: [u8; 14],
}

const NO_SCALES: Scales =
    Scales { long: [0; 23], short: [[0; 3]; 14], none_long: [7; 23], none_short: [7; 14] };

/// The codes of a table as a binary tree: for each node what 0 and 1 lead
/// to, another node or (with [`LEAF`]) a value.
type Tree = Vec<[u16; 2]>;
const LEAF: u16 = 0x8000;
/// The place of the quads' table.
const QUADS: usize = 15;

fn tree(codes: &[u16]) -> Tree {
    let mut nodes: Tree = alloc::vec![[0; 2]];
    // The path to the code before, and the next code itself.
    let mut code = 0u32;
    for entry in codes {
        let (len, value) = (entry >> 8, entry & 0xff);
        let mut node = 0;
        for i in (0..len).rev() {
            let bit = (code >> (31 - (len - 1 - i)) & 1) as usize;
            if i == 0 {
                nodes[node][bit] = LEAF | value;
            } else if nodes[node][bit] == 0 {
                nodes[node][bit] = nodes.len() as u16;
                node = nodes.len();
                nodes.push([0; 2]);
            } else {
                node = nodes[node][bit] as usize;
            }
        }
        code = code.wrapping_add(1 << (32 - len as u32));
    }
    nodes
}

fn decode(tree: &Tree, b: &mut Bits) -> u8 {
    let mut node = 0;
    loop {
        let next = tree[node][b.bit() as usize];
        if next & LEAF != 0 {
            return next as u8;
        }
        node = next as usize;
    }
}

/// The numbers that are computed once.
struct Numbers {
    trees: Vec<Tree>,
    /// `n^(4/3)` up to 8206, the largest value there is.
    power: Vec<f32>,
    /// `2^(n/4)` for `n` from -400 to 100.
    gain: Vec<f32>,
    /// The inverse transforms, window included: for each kind of block 36
    /// outputs of 18 lines (for short blocks 12 of 6).
    transform: [[[f32; 18]; 36]; 4],
    /// Against aliases between neighbouring subbands.
    cs: [f32; 8],
    ca: [f32; 8],
    /// `cos(n (2k + 1) pi / 64)`.
    synthesis: [[f32; 16]; 32],
    window: [f32; 512],
}

impl Numbers {
    fn new() -> Numbers {
        let mut transform = [[[0.0; 18]; 36]; 4];
        for (kind, rows) in transform.iter_mut().enumerate() {
            let (n, lines) = if kind == 2 { (12, 6) } else { (36, 18) };
            for (i, row) in rows.iter_mut().enumerate().take(n) {
                let long = sin(PI / 36.0 * (i as f64 + 0.5));
                let short = |i: usize| sin(PI / 12.0 * (i as f64 + 0.5));
                let w = match (kind, i) {
                    (2, _) => short(i),
                    (1, 18..24) | (3, 12..18) => 1.0,
                    (1, 24..30) => short(i - 18),
                    (3, 6..12) => short(i - 6),
                    (1, 30..) | (3, ..6) => 0.0,
                    _ => long,
                };
                for (k, v) in row.iter_mut().enumerate().take(lines) {
                    let angle = PI / (2 * n) as f64 * ((2 * i + 1 + n / 2) * (2 * k + 1)) as f64;
                    *v = (w * cos(angle)) as f32;
                }
            }
        }
        let c = [-0.6, -0.535, -0.33, -0.185, -0.095, -0.041, -0.0142, -0.0037];
        let size = c.map(|c: f64| sqrt(1.0 + c * c));
        Numbers {
            trees: TABLES.iter().map(|t| tree(t)).collect(),
            power: (0..8207).map(|n| pow(n as f64, 4.0 / 3.0) as f32).collect(),
            gain: (-400..=100).map(|n| pow(2.0, n as f64 / 4.0) as f32).collect(),
            transform,
            cs: core::array::from_fn(|i| (1.0 / size[i]) as f32),
            ca: core::array::from_fn(|i| (c[i] / size[i]) as f32),
            synthesis: core::array::from_fn(|n| {
                core::array::from_fn(|k| cos((n * (2 * k + 1)) as f64 * PI / 64.0) as f32)
            }),
            window: core::array::from_fn(|i| {
                let v = match i {
                    0..=256 => WINDOW[i],
                    _ if i % 64 == 0 => WINDOW[512 - i],
                    _ => -WINDOW[512 - i],
                };
                v as f32 / 65536.0
            }),
        }
    }

    fn gain(&self, quarters: i32) -> f32 {
        self.gain[(quarters + 400).clamp(0, 500) as usize]
    }
}

/// What one channel keeps from granule to granule.
struct Channel {
    overlap: [[f32; 18]; 32],
    /// The last 16 outputs of the synthesis matrix, newest at `at`.
    ring: [[f32; 64]; 16],
    at: usize,
}

const NEW_CHANNEL: Channel = Channel { overlap: [[0.0; 18]; 32], ring: [[0.0; 64]; 16], at: 0 };

pub struct Mp3 {
    pub info: Info,
    numbers: Numbers,
    first: Header,
    /// Where the frames start and end, and all frames when known.
    start: u64,
    end: u64,
    count: u64,
    /// All frames have the same bit rate.
    constant: bool,
    /// From tenths of the time to 1/256 of the bytes.
    places: Option<[u8; 100]>,
    /// Samples to leave out at the start; samples to play then, if known.
    skip: u64,
    play: Option<u64>,
    /// The next frame's number and place.
    frame: u64,
    at: u64,
    /// Samples before this one are not wanted.
    from: u64,
    buf: Vec<u8>,
    buf_at: u64,
    reservoir: Vec<u8>,
    channels: [Channel; 2],
    scales: [Scales; 2],
    lines: [Lines; 2],
}

impl Mp3 {
    /// Whether there are MP3 frames at `start`, or soon after it.
    pub(crate) fn is(s: &mut dyn Source, start: u64) -> bool {
        let mut buf = Vec::new();
        find(s, &mut buf, &mut 0, start, start + 4096, None).is_some()
    }

    pub fn open(s: &mut dyn Source, start: u64) -> Result<Mp3, Error> {
        let (mut buf, mut buf_at) = (Vec::new(), 0);
        let (start, first) =
            find(s, &mut buf, &mut buf_at, start, start + SEARCH, None).ok_or(Error::Damaged)?;
        let mut end = s.size();
        // An old tag at the end is no music.
        if let Some(tag) = bytes(s, &mut buf, &mut buf_at, end.saturating_sub(128), 3)
            && tag == b"TAG"
        {
            end -= 128;
        }
        let mut d = Mp3 {
            info: Info { rate: first.rate(), channels: first.channels() as u32, frames: 0 },
            numbers: Numbers::new(),
            first,
            start,
            end,
            count: 0,
            constant: true,
            places: None,
            skip: 0,
            play: None,
            frame: 0,
            at: start,
            from: 0,
            buf,
            buf_at,
            reservoir: Vec::new(),
            channels: [NEW_CHANNEL; 2],
            scales: [NO_SCALES; 2],
            lines: [[0.0; 576]; 2],
        };
        if d.note(s).is_none() {
            d.guess(s);
        }
        d.at = d.start;
        d.info.frames = d.play.unwrap_or(d.count * first.samples());
        Ok(d)
    }

    /// Reads the note of the encoder, in place of sound in the first frame:
    /// how many frames there are, where they are, and the silence at both
    /// ends.
    fn note(&mut self, s: &mut dyn Source) -> Option<()> {
        let h = self.first;
        let f = bytes(s, &mut self.buf, &mut self.buf_at, self.start, h.size())?;
        // Always where the side information without a checksum ends.
        let n = f.get(4 + h.side_len()..)?;
        self.constant = match n.get(..4)? {
            b"Info" => true,
            b"Xing" => false,
            _ => return None,
        };
        let flags = be32(n, 4)?;
        let mut at = 8;
        let mut field = |bit: u32, len: usize| {
            (flags & bit != 0).then(|| {
                at += len;
                at - len
            })
        };
        let (count, size) = (field(1, 4), field(2, 4));
        let (places, _) = (field(4, 100), field(8, 4));
        let count = be32(n, count?)? as u64;
        if let Some(p) = places {
            self.places = Some(n.get(p..p + 100)?.try_into().ok()?);
        }
        if let Some(size) = size.and_then(|p| be32(n, p))
            && size as u64 > h.size() as u64
        {
            self.end = self.end.min(self.start + size as u64);
        }
        // A name of 9 letters, 12 bytes of other things, then both delays
        // in 12 bits each.
        let samples = count * h.samples();
        if n.get(at).is_some_and(|c| c.is_ascii_alphabetic())
            && let Some(&[a, b, c]) = n.get(at + 21..at + 24)
        {
            let before = (a as u64) << 4 | b as u64 >> 4;
            let after = (b as u64 & 15) << 8 | c as u64;
            if before + after < samples {
                self.skip = before + DELAY;
                self.play = Some(samples - before - after);
            }
        }
        self.count = count;
        self.start += h.size() as u64;
        Some(())
    }

    /// Without a note: the length from the size, by the frames at the start.
    fn guess(&mut self, s: &mut dyn Source) {
        let (mut at, mut n, mut sum) = (self.start, 0u64, 0u64);
        while n < 200
            && let Some(h) = bytes(s, &mut self.buf, &mut self.buf_at, at, 4)
                .and_then(Header::parse)
                .filter(|h| h.like(&self.first))
        {
            self.constant &= h.kbps == self.first.kbps;
            sum += h.bytes_times_rate();
            at += h.size() as u64;
            n += 1;
        }
        let bytes = (self.end - self.start) * self.first.rate() as u64;
        // Half a frame more, as the last one can be short of its padding.
        let half = sum / (2 * n.max(1));
        self.count = (bytes + half) * n / sum.max(1);
    }

    /// Decodes the next frame.
    pub fn next(&mut self, s: &mut dyn Source, out: &mut Vec<i16>) -> bool {
        loop {
            let len = self.first.samples();
            let at = self.frame * len;
            let last = self.play.map_or(u64::MAX, |n| self.skip + n);
            if at >= last {
                return false;
            }
            let found =
                find(s, &mut self.buf, &mut self.buf_at, self.at, self.end, Some(self.first));
            let Some((place, h)) = found else { return false };
            let Some(f) = bytes(s, &mut self.buf, &mut self.buf_at, place, h.size()) else {
                return false;
            };
            // Borrowed apart from the rest of the decoder.
            let f = f.to_vec();
            self.at = place + h.size() as u64;
            self.frame += 1;
            let from = self.from.max(self.skip).clamp(at, at + len) - at;
            let to = last.clamp(at, at + len) - at;
            let start = out.len();
            self.frame(&h, &f, out);
            out.truncate(start + 2 * to as usize);
            out.drain(start..start + 2 * from.min(to) as usize);
            if out.len() > start {
                return true;
            }
        }
    }

    pub fn seek(&mut self, frame: u64) -> u64 {
        let len = self.first.samples();
        let want = frame.min(self.info.frames);
        self.from = want + self.skip;
        self.frame = (self.from / len).saturating_sub(RUN_UP);
        self.at = self.start + self.place(self.frame);
        self.reservoir.clear();
        self.channels = [NEW_CHANNEL; 2];
        want
    }

    /// About where frame `n` starts, never after it when all frames have
    /// the same size.
    fn place(&self, n: u64) -> u64 {
        let size = self.end - self.start;
        if n == 0 {
            return 0;
        }
        if self.constant {
            let exact = n * self.first.bytes_times_rate() / self.first.rate() as u64;
            return exact.saturating_sub(2).min(size);
        }
        let count = self.count.max(1);
        match &self.places {
            Some(p) => {
                // In 1/1000 of a hundredth.
                let t = (n * 100_000 / count).min(99_999);
                let k = (t / 1000) as usize;
                let next = p.get(k + 1).map_or(256, |v| *v as u64).max(p[k] as u64);
                let v = p[k] as u64 * 1000 + (next - p[k] as u64) * (t % 1000);
                size * v / 256_000
            }
            None => size * n.min(count) / count,
        }
    }

    // ---- a frame ----------------------------------------------------------

    /// Decodes frame `f` into `out`, as two channels.
    fn frame(&mut self, h: &Header, f: &[u8], out: &mut Vec<i16>) {
        let start = out.len();
        out.resize(start + 2 * h.samples() as usize, 0);
        let mut side =
            Bits { data: &f[..h.body().min(f.len())], at: (h.body() - h.side_len()) * 8 };
        let (granules, begin, reuse) = side_info(h, &mut side);
        // The main data starts `begin` bytes before this frame's.
        let kept = self.reservoir.len();
        let whole = begin <= kept;
        if whole {
            self.reservoir.drain(..kept - begin);
        }
        let body = f.get(h.body()..).unwrap_or(&[]);
        self.reservoir.extend_from_slice(body);
        if whole {
            let data = core::mem::take(&mut self.reservoir);
            let mut at = 0;
            for g in 0..h.granules() {
                let part = &mut out[start + 1152 * g..][..1152];
                if !self.granule(h, &granules[g], g, reuse, &data, &mut at, part) {
                    break;
                }
            }
            self.reservoir = data;
        }
        // No frame reaches further back than this.
        let more = self.reservoir.len().saturating_sub(511);
        self.reservoir.drain(..more);
    }

    /// Decodes granule `g` of a frame; false when it is damaged.
    #[allow(clippy::too_many_arguments)]
    fn granule(
        &mut self,
        h: &Header,
        info: &[Granule; 2],
        g: usize,
        reuse: [u8; 2],
        data: &[u8],
        at: &mut usize,
        out: &mut [i16],
    ) -> bool {
        let channels = h.channels();
        for (ch, i) in info.iter().enumerate().take(channels) {
            let end = *at + i.bits;
            if end > data.len() * 8 || i.big_values > 288 {
                return false;
            }
            let mut b = Bits { data, at: *at };
            let again = if g == 1 { reuse[ch] } else { 0 };
            let direction = ch == 1 && h.extension & 1 != 0;
            self.read_scales(h, i, &mut b, ch, again, direction);
            if self.read_lines(h, i, &mut b, end, ch).is_none() {
                return false;
            }
            *at = end;
        }
        if channels == 2 && h.extension != 0 {
            self.joint(h, &info[1]);
        }
        for (ch, i) in info.iter().enumerate().take(channels) {
            self.synthesis(h, i, ch, out);
        }
        if channels == 1 {
            for f in out.chunks_exact_mut(2) {
                f[1] = f[0];
            }
        }
        true
    }

    /// Reads the scale factors into `self.scales[ch]`. `reuse` has a bit for
    /// each group of bands that is as in the granule before; `direction`:
    /// this is the right channel of intensity stereo.
    fn read_scales(
        &mut self,
        h: &Header,
        i: &Granule,
        b: &mut Bits,
        ch: usize,
        reuse: u8,
        direction: bool,
    ) {
        let c = i.compress;
        // How many values each of the four groups has, and their bits.
        let (counts, sizes) = if h.version == 0 {
            let (a, b) = [
                (0, 0),
                (0, 1),
                (0, 2),
                (0, 3),
                (3, 0),
                (1, 1),
                (1, 2),
                (1, 3),
                (2, 1),
                (2, 2),
                (2, 3),
                (3, 1),
                (3, 2),
                (3, 3),
                (4, 2),
                (4, 3),
            ][(c & 15) as usize];
            let counts = match (i.block, i.mixed) {
                (2, false) => [18, 18, 0, 0],
                (2, true) => [17, 18, 0, 0],
                _ => [6, 5, 5, 5],
            };
            (counts, if i.block == 2 { [a, b, 0, 0] } else { [a, a, b, b] })
        } else {
            let (row, sizes) = if direction {
                let c = c >> 1;
                match c {
                    0..180 => (3, [c / 36, c % 36 / 6, c % 6, 0]),
                    180..244 => (4, [(c - 180) >> 4, (c - 180) >> 2 & 3, (c - 180) & 3, 0]),
                    _ => (5, [(c - 244) / 3, (c - 244) % 3, 0, 0]),
                }
            } else {
                match c {
                    0..400 => (0, [(c >> 4) / 5, (c >> 4) % 5, c >> 2 & 3, c & 3]),
                    400..500 => (1, [((c - 400) >> 2) / 5, ((c - 400) >> 2) % 5, c & 3, 0]),
                    _ => (2, [(c - 500) / 3, (c - 500) % 3, 0, 0]),
                }
            };
            let column = if i.block != 2 { 0 } else { 1 + i.mixed as usize };
            #[rustfmt::skip]
            const COUNTS: [[[usize; 4]; 3]; 6] = [
                [[6, 5, 5, 5], [9, 9, 9, 9], [6, 9, 9, 9]],
                [[6, 5, 7, 3], [9, 9, 12, 6], [6, 9, 12, 6]],
                [[11, 10, 0, 0], [18, 18, 0, 0], [15, 18, 0, 0]],
                [[7, 7, 7, 0], [12, 12, 12, 0], [6, 15, 12, 0]],
                [[6, 6, 6, 3], [12, 9, 9, 6], [6, 12, 9, 6]],
                [[8, 8, 5, 0], [15, 12, 9, 0], [6, 18, 9, 0]],
            ];
            (COUNTS[row][column], sizes)
        };
        let scales = &mut self.scales[ch];
        let long_bands = match (i.block, i.mixed) {
            (2, false) => 0,
            (2, true) => h.mixed_bands(),
            _ => 21,
        };
        if i.block == 2 {
            *scales = NO_SCALES;
        }
        let mut slot = 0;
        for (group, (count, size)) in counts.into_iter().zip(sizes).enumerate() {
            let same = i.block != 2 && reuse >> (3 - group) & 1 != 0;
            let none = match (h.version, size) {
                (0, _) => 7,
                (_, 0) => u8::MAX,
                _ => (1 << size) - 1,
            };
            for _ in 0..count {
                if !same {
                    let v = b.get(size) as u8;
                    if slot < long_bands {
                        (scales.long[slot], scales.none_long[slot]) = (v, none);
                    } else {
                        let k = slot - long_bands + if i.mixed { 9 } else { 0 };
                        (scales.short[k / 3][k % 3], scales.none_short[k / 3]) = (v, none);
                    }
                }
                slot += 1;
            }
        }
        // The last band has no value of its own: 0, and in intensity stereo
        // the direction of the band before.
        scales.long[21] = 0;
        scales.short[12] = [0; 3];
    }

    /// Reads the lines that end at bit `end`, and brings them to size.
    fn read_lines(
        &mut self,
        h: &Header,
        i: &Granule,
        b: &mut Bits,
        end: usize,
        ch: usize,
    ) -> Option<()> {
        let lines = &mut self.lines[ch];
        lines.fill(0.0);
        let pairs = 2 * i.big_values;
        for region in 0..3 {
            let from = if region == 0 { 0 } else { i.regions[region - 1] };
            let to = if region == 2 { pairs } else { i.regions[region].min(pairs) };
            let (table, more) = SELECT[i.tables[region] as usize];
            if from >= to || i.tables[region] == 0 {
                continue;
            }
            let tree = self.numbers.trees.get(table as usize)?;
            for k in (from..to).step_by(2) {
                let v = decode(tree, b);
                for (line, v) in [(k, v >> 4), (k + 1, v & 15)] {
                    if v != 0 {
                        let extra = if v == 15 { b.get(more as u32) } else { 0 };
                        let size = self.numbers.power[v as usize + extra as usize];
                        lines[line] = if b.bit() { -size } else { size };
                    }
                }
                if b.at > end {
                    return None;
                }
            }
        }
        let mut k = pairs;
        while b.at < end && k + 4 <= 576 {
            let v = if i.quads_plain {
                b.get(4) as u8 ^ 15
            } else {
                decode(&self.numbers.trees[QUADS], b)
            };
            for n in 0..4 {
                if v >> (3 - n) & 1 != 0 {
                    lines[k + n] = if b.bit() { -1.0 } else { 1.0 };
                }
            }
            if b.at > end {
                // Not a whole one: what is left over is no sound.
                lines[k..k + 4].fill(0.0);
            }
            k += 4;
        }

        let numbers = &self.numbers;
        let scales = &self.scales[ch];
        let step = 2 + 2 * i.scale as i32;
        spans(h, i, |range, band, window| {
            let less = match window {
                Some(w) => 8 * i.subblock_gain[w] + step * scales.short[band][w] as i32,
                None => {
                    // The highest bands start with a little more.
                    const MORE: [i32; 22] =
                        [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 3, 3, 3, 2, 0];
                    let more = if i.preflag { MORE[band] } else { 0 };
                    step * (scales.long[band] as i32 + more)
                }
            };
            let gain = numbers.gain(i.gain - 210 - less);
            for v in &mut lines[range] {
                *v *= gain;
            }
        });
        Some(())
    }

    /// Two channels from what joint stereo stores: a sum and a difference,
    /// or (in the high bands where the right channel is empty) one channel
    /// and a direction.
    fn joint(&mut self, h: &Header, right: &Granule) {
        let (sum, intensity) = (h.extension & 2 != 0, h.extension & 1 != 0);
        let [l, r] = &mut self.lines;
        // The bands of the right channel that are empty up to the top, for
        // the long blocks and each of the three short ones.
        let mut last = [0; 4];
        spans(h, right, |range, band, window| {
            if r[range].iter().any(|v| *v != 0.0) {
                last[window.map_or(3, |w| w)] = band + 1;
            }
        });
        // Long bands below short ones are empty only if those are too.
        let short_used = right.block == 2 && last[..3].iter().any(|b| *b > 0);
        let scales = &self.scales[1];
        let numbers = &self.numbers;
        spans(h, right, |range, band, window| {
            let empty = match window {
                Some(w) => band >= last[w],
                None => band >= last[3] && !short_used,
            };
            let (place, none) = match window {
                Some(w) => (scales.short[band.min(11)][w], scales.none_short[band.min(11)]),
                None => (scales.long[band.min(20)], scales.none_long[band.min(20)]),
            };
            let (l, r) = (&mut l[range.clone()], &mut r[range]);
            if intensity && empty && place < none {
                let (a, b) = if h.version == 0 {
                    let angle = PI / 12.0 * place as f64;
                    let (s, c) = (sin(angle), cos(angle));
                    ((s / (s + c)) as f32, (c / (s + c)) as f32)
                } else {
                    // Steps of a quarter or half of the size's double.
                    let step = if right.compress & 1 != 0 { 2 } else { 1 };
                    let less = numbers.gain(-step * (place as i32 + 1).div_euclid(2));
                    if place % 2 == 1 { (less, 1.0) } else { (1.0, less) }
                };
                for (l, r) in l.iter_mut().zip(r) {
                    (*l, *r) = (*l * a, *l * b);
                }
            } else if sum {
                let half = core::f32::consts::FRAC_1_SQRT_2;
                for (l, r) in l.iter_mut().zip(r) {
                    (*l, *r) = ((*l + *r) * half, (*l - *r) * half);
                }
            }
        });
    }

    /// Lines to samples: every second value of `out` from `ch`.
    fn synthesis(&mut self, h: &Header, i: &Granule, ch: usize, out: &mut [i16]) {
        let n = &self.numbers;
        let lines = &mut self.lines[ch];
        // How many subbands have long blocks although the others are short.
        let long = if i.mixed { h.mixed_lines() / 18 } else { 0 };
        if i.block == 2 {
            // The three blocks are stored one after the other in each band.
            let old = *lines;
            let row = &SHORT[h.bands()];
            for band in if i.mixed { 3 } else { 0 }..13 {
                let (from, to) = (row[band] as usize, row[band + 1] as usize);
                for k in 0..3 * (to - from) {
                    let (w, f) = (k / (to - from), k % (to - from));
                    lines[3 * (from + f) + w] = old[3 * from + k];
                }
            }
        }
        let borders = if i.block == 2 { long } else { 32 };
        for sb in 1..borders {
            for k in 0..8 {
                let (a, b) = (18 * sb - 1 - k, 18 * sb + k);
                let (x, y) = (lines[a], lines[b]);
                lines[a] = x * n.cs[k] - y * n.ca[k];
                lines[b] = y * n.cs[k] + x * n.ca[k];
            }
        }
        // Each subband's 18 lines to 18 samples.
        let channel = &mut self.channels[ch];
        let mut bands = [[0f32; 32]; 18];
        for (sb, x) in lines.chunks_exact(18).enumerate() {
            let mut y = [0f32; 36];
            if x.iter().any(|v| *v != 0.0) {
                let kind = if sb < long { 0 } else { i.block as usize };
                if kind == 2 {
                    for w in 0..3 {
                        for (k, row) in n.transform[2].iter().enumerate().take(12) {
                            y[6 + 6 * w + k] += (0..6).map(|f| row[f] * x[3 * f + w]).sum::<f32>();
                        }
                    }
                } else {
                    for (y, row) in y.iter_mut().zip(&n.transform[kind]) {
                        *y = row.iter().zip(x).map(|(a, b)| a * b).sum();
                    }
                }
            }
            let overlap = &mut channel.overlap[sb];
            for t in 0..18 {
                let v = y[t] + overlap[t];
                bands[t][sb] = if sb % 2 == 1 && t % 2 == 1 { -v } else { v };
                overlap[t] = y[18 + t];
            }
        }
        for (t, x) in bands.iter().enumerate() {
            // The cosines of the upper half of the subbands are those of
            // the lower half, with a sign.
            let sums: [[f32; 16]; 2] = [
                core::array::from_fn(|k| x[k] + x[31 - k]),
                core::array::from_fn(|k| x[k] - x[31 - k]),
            ];
            let c: [f32; 32] = core::array::from_fn(|m| {
                n.synthesis[m].iter().zip(&sums[m % 2]).map(|(a, b)| a * b).sum()
            });
            channel.at = (channel.at + 15) % 16;
            channel.ring[channel.at] = core::array::from_fn(|k| match k {
                0..16 => c[16 + k],
                16 => 0.0,
                17..=48 => -c[48 - k],
                _ => -c[k - 48],
            });
            for j in 0..32 {
                let mut v = 0.0;
                for k in 0..8 {
                    let a = &channel.ring[(channel.at + 2 * k) % 16];
                    let b = &channel.ring[(channel.at + 2 * k + 1) % 16];
                    v += a[j] * n.window[64 * k + j] + b[32 + j] * n.window[64 * k + 32 + j];
                }
                let v = v * 32768.0;
                // The cast keeps the range.
                out[2 * (32 * t + j) + ch] = (v + if v < 0.0 { -0.5 } else { 0.5 }) as i16;
            }
        }
    }
}

/// Visits the bands of a granule as they are stored: their lines, their
/// number and, for short blocks, which of the three.
fn spans(h: &Header, i: &Granule, mut visit: impl FnMut(Range<usize>, usize, Option<usize>)) {
    let long = match (i.block, i.mixed) {
        (2, false) => 0,
        (2, true) => h.mixed_bands(),
        _ => 22,
    };
    let row = &LONG[h.bands()];
    for b in 0..long {
        visit(row[b] as usize..row[b + 1] as usize, b, None);
    }
    if i.block == 2 {
        let row = &SHORT[h.bands()];
        for b in if i.mixed { 3 } else { 0 }..13 {
            let (from, to) = (row[b] as usize, row[b + 1] as usize);
            for w in 0..3 {
                let start = 3 * from + w * (to - from);
                visit(start..start + to - from, b, Some(w));
            }
        }
    }
}

/// Reads the side information: for each granule and channel what it says,
/// how far back the main data starts, and which scale factors the second
/// granule shares with the first.
fn side_info(h: &Header, b: &mut Bits) -> ([[Granule; 2]; 2], usize, [u8; 2]) {
    let mut all = [[Granule::default(); 2]; 2];
    let mut reuse = [0; 2];
    let channels = h.channels();
    let begin = if h.version == 0 {
        let begin = b.get(9);
        b.get(if channels == 1 { 5 } else { 3 });
        for r in &mut reuse[..channels] {
            *r = b.get(4) as u8;
        }
        begin
    } else {
        let begin = b.get(8);
        b.get(channels as u32);
        begin
    };
    let (long, short) = (&LONG[h.bands()], &SHORT[h.bands()]);
    for granule in &mut all[..h.granules()] {
        for (ch, i) in granule[..channels].iter_mut().enumerate() {
            i.bits = b.get(12) as usize;
            i.big_values = b.get(9) as usize;
            i.gain = b.get(8) as i32;
            i.compress = b.get(if h.version == 0 { 4 } else { 9 });
            if b.bit() {
                i.block = b.get(2) as u8;
                i.mixed = b.bit();
                i.tables = [b.get(5) as u8, b.get(5) as u8, 0];
                i.subblock_gain = [(); 3].map(|_| b.get(3) as i32);
                // Two regions; the first is as long as eight long bands or
                // three short ones.
                let first = if i.block == 2 { 3 * short[3] } else { long[8] };
                i.regions = [first as usize, 576];
            } else {
                i.tables = [(); 3].map(|_| b.get(5) as u8);
                let first = b.get(4) as usize + 1;
                let second = first + b.get(3) as usize + 1;
                i.regions = [long[first.min(22)] as usize, long[second.min(22)] as usize];
            }
            i.preflag = if h.version == 0 {
                b.bit()
            } else {
                i.compress >= 500 && !(ch == 1 && h.extension & 1 != 0)
            };
            i.scale = b.bit();
            i.quads_plain = b.bit();
        }
    }
    (all, begin as usize, reuse)
}

fn be32(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_be_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// `len` bytes of the file at `at`, through the window `buf` that starts at
/// `buf_at`.
fn bytes<'a>(
    s: &mut dyn Source,
    buf: &'a mut Vec<u8>,
    buf_at: &mut u64,
    at: u64,
    len: usize,
) -> Option<&'a [u8]> {
    if at < *buf_at || at + len as u64 > *buf_at + buf.len() as u64 {
        let size = (s.size().checked_sub(at)?).min(READ as u64) as usize;
        if size < len {
            return None;
        }
        buf.resize(size, 0);
        *buf_at = at;
        if read_exact(s, at, buf).is_none() {
            buf.clear();
            return None;
        }
    }
    let i = (at - *buf_at) as usize;
    buf.get(i..i + len)
}

/// Looks for a frame from `at` on, before `end`: one like `like`, or else
/// any that two more follow.
fn find(
    s: &mut dyn Source,
    buf: &mut Vec<u8>,
    buf_at: &mut u64,
    at: u64,
    end: u64,
    like: Option<Header>,
) -> Option<(u64, Header)> {
    let end = end.min(s.size());
    for place in at..end.min(at + SEARCH) {
        let h = Header::parse(bytes(s, buf, buf_at, place, 4)?);
        let Some(h) = h.filter(|h| like.is_none_or(|l| h.like(&l))) else { continue };
        // In what is not sound, four bytes can look like a frame.
        let more = match like {
            None => 2,
            Some(_) if place > at => 1,
            Some(_) => 0,
        };
        let mut next = place + h.size() as u64;
        let mut good = true;
        for _ in 0..more {
            // At the end there is nothing left to compare.
            let Some(b) = bytes(s, buf, buf_at, next, 4) else { break };
            match Header::parse(b).filter(|n| n.like(&h)) {
                Some(n) => next += n.size() as u64,
                None => good = &b[..3] == b"TAG",
            }
            if !good {
                break;
            }
        }
        if good {
            return Some((place, h));
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Decoder;

    fn all(d: &mut Decoder, s: &mut &[u8]) -> Vec<i16> {
        let mut out = Vec::new();
        while d.next(s, &mut out) {}
        out
    }

    /// One frame, 48 kHz and 128 kbit/s, one channel, with a single line at
    /// the same size in both granules: repeated, that is a tone of 1000 Hz.
    fn tone(line: u32) -> Vec<u8> {
        let mut bits = std::string::String::new();
        let mut put = |v: u32, n: usize| bits += &std::format!("{v:0n$b}");
        put(0xfffb_94c0, 32);
        put(0, 9 + 5 + 4);
        let len = line / 4 * 4 + 5;
        for _ in 0..2 {
            // Length, no pairs, gain, no scale factors, long blocks, tables
            // and regions, then: the plain table of the quads.
            put(len, 12);
            put(0, 9);
            put(202, 8);
            put(0, 4 + 1);
            put(0, 15 + 4 + 3 + 2);
            put(1, 1);
        }
        for _ in 0..2 {
            for _ in 0..line / 4 {
                put(15, 4);
            }
            put(15 & !(8 >> (line % 4)), 4);
            put(0, 1);
        }
        let mut f: Vec<u8> = bits
            .as_bytes()
            .chunks(8)
            .map(|b| b.iter().enumerate().fold(0, |v, (i, c)| v | (c - b'0') << (7 - i)))
            .collect();
        f.resize(384, 0);
        f
    }

    #[test]
    fn codes_are_complete() {
        for (n, t) in TABLES.iter().enumerate() {
            let sum: u32 = t.iter().map(|c| 1 << (24 - (c >> 8))).sum();
            assert_eq!(sum, 1 << 24, "table {n}");
            let mut values: Vec<u8> = t.iter().map(|c| *c as u8).collect();
            values.sort();
            values.dedup();
            assert_eq!(values.len(), t.len());
        }
    }

    /// How much of `hz` the left channel has, as an amplitude.
    fn level(s: &[i16], hz: f64) -> f64 {
        let n = s.len() / 2;
        let (mut a, mut b) = (0.0, 0.0);
        for i in 0..n {
            let w = 2.0 * PI * hz * i as f64 / 48000.0;
            a += s[2 * i] as f64 * cos(w);
            b += s[2 * i] as f64 * sin(w);
        }
        2.0 * sqrt(a * a + b * b) / n as f64
    }

    #[test]
    fn plays_a_tone() {
        let f = tone(24).repeat(50);
        let mut s = &f[..];
        let mut d = Decoder::open(&mut s).unwrap();
        assert_eq!(d.info(), Info { rate: 48000, channels: 1, frames: 50 * 1152 });
        let out = all(&mut d, &mut s);
        assert_eq!(out.len(), 100 * 1152);
        // After the start, a clean tone, the same in both channels.
        let part = &out[4608..4608 + 9600];
        assert!((level(part, 1000.0) - 8192.0).abs() < 40.0, "{}", level(part, 1000.0));
        assert!(level(part, 1500.0) < 80.0 && level(part, 500.0) < 80.0);
        assert!(out.chunks_exact(2).all(|f| f[0] == f[1]));
        // From any place on, the same samples as when played from the start.
        for at in [0, 1, 1152, 20_000, 57_599] {
            assert_eq!(d.seek(&mut s, at), at);
            assert!(all(&mut d, &mut s) == out[2 * at as usize..], "from {at}");
        }
        d.seek(&mut s, u64::MAX);
        assert!(all(&mut d, &mut s).is_empty());
    }

    #[test]
    fn encoders_note() {
        // A first frame with the note: 50 frames, 576 samples of silence
        // in front and 1000 behind.
        let mut note = tone(24);
        note[4..].fill(0);
        note[21..25].copy_from_slice(b"Info");
        note[28] = 1;
        note[32] = 50;
        note[33..42].copy_from_slice(b"FoddiOS  ");
        note[54..57].copy_from_slice(&[0x24, 0x03, 0xe8]);
        // An ID3 tag and rubbish in front, and an old tag behind.
        let mut f = b"ID3\x03\0\0\0\0\0\x05\0\0\0\0\0\xff\xfb\x94".to_vec();
        f.extend(&note);
        f.extend(tone(24).repeat(50));
        f.extend(b"TAG");
        f.extend([b' '; 125]);
        let mut s = &f[..];
        let mut d = Decoder::open(&mut s).unwrap();
        assert_eq!(d.info().frames, 50 * 1152 - 1576);
        assert_eq!(all(&mut d, &mut s).len(), 2 * (50 * 1152 - 1576));
    }

    #[test]
    fn damaged_files() {
        let good = tone(24).repeat(6);
        let mut seed = 1u32;
        let mut next = || {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as usize
        };
        for _ in 0..400 {
            let mut f = good.clone();
            for _ in 0..next() % 60 {
                let at = next() % f.len();
                // The headers mostly stay, so that the rest is looked at.
                if at % 384 > 3 || next() % 8 == 0 {
                    f[at] = next() as u8;
                }
            }
            f.truncate(f.len() - next() % 500);
            let mut s = &f[..];
            if let Ok(mut d) = Decoder::open(&mut s) {
                all(&mut d, &mut s);
                d.seek(&mut s, next() as u64 % 8000);
                all(&mut d, &mut s);
            }
        }
    }

    /// Compares with what another decoder makes of the same files, when
    /// `FODDI_MP3_SAMPLES` names a folder with `*.mp3` and `*.raw` (32-bit
    /// floating point stereo) pairs. Not part of the normal tests.
    #[test]
    fn other_decoder() {
        let Ok(dir) = std::env::var("FODDI_MP3_SAMPLES") else { return };
        let mut bad = 0;
        let mut names: Vec<_> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().path()).collect();
        names.sort();
        for p in names.into_iter().filter(|p| p.extension().is_some_and(|x| x == "mp3")) {
            let f = std::fs::read(&p).unwrap();
            let raw = std::fs::read(p.with_extension("raw")).unwrap();
            let want: Vec<f32> =
                raw.chunks_exact(4).map(|b| f32::from_le_bytes(b.try_into().unwrap())).collect();
            let mut s = &f[..];
            let mut d = Decoder::open(&mut s).unwrap();
            let (info, got) = (d.info(), all(&mut d, &mut s));
            let off = |a: &i16, b: &f32| (*a as f32 - (b * 32768.0).clamp(-32768.0, 32767.0)).abs();
            let worst = got.iter().zip(&want).map(|(a, b)| off(a, b)).fold(0.0, f32::max);
            let first = got.iter().zip(&want).position(|(a, b)| off(a, b) > 1.5);
            let same = got.len() == want.len() && worst < 1.5;
            bad += !same as u32;
            std::println!(
                "{} {:?} {info:?} {} of {} values, off by {worst}, from {first:?}",
                if same { "ok " } else { "BAD" },
                p.file_name().unwrap(),
                got.len(),
                want.len(),
            );
        }
        assert_eq!(bad, 0);
    }
}
