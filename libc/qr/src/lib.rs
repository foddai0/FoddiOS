//! QR code encoder, written from ISO/IEC 18004: byte mode, error
//! correction level M (about 15% of the symbol can be damaged), versions
//! 1 to 12 (up to 287 bytes, enough for a link). No heap.

#![no_std]

const VERSIONS: usize = 12;
/// Largest symbol: version 12 is 65 modules wide.
pub const MAX_SIZE: usize = 17 + 4 * VERSIONS;

/// Per version (index 0 = version 1), level M: error correction
/// codewords per block, then (blocks, data codewords) for the two groups.
const BLOCKS: [(usize, usize, usize, usize, usize); VERSIONS] = [
    (10, 1, 16, 0, 0),
    (16, 1, 28, 0, 0),
    (26, 1, 44, 0, 0),
    (18, 2, 32, 0, 0),
    (24, 2, 43, 0, 0),
    (16, 4, 27, 0, 0),
    (18, 4, 31, 0, 0),
    (22, 2, 38, 2, 39),
    (22, 3, 36, 2, 37),
    (26, 4, 43, 1, 44),
    (30, 1, 50, 4, 51),
    (22, 6, 36, 2, 37),
];

/// Centres of alignment patterns, per version.
const ALIGN: [&[usize]; VERSIONS] = [
    &[],
    &[6, 18],
    &[6, 22],
    &[6, 26],
    &[6, 30],
    &[6, 34],
    &[6, 22, 38],
    &[6, 24, 42],
    &[6, 26, 46],
    &[6, 28, 50],
    &[6, 30, 54],
    &[6, 32, 58],
];

/// A finished symbol: `size` x `size` modules, true = dark.
pub struct QrCode {
    pub size: usize,
    modules: [[bool; MAX_SIZE]; MAX_SIZE],
    function: [[bool; MAX_SIZE]; MAX_SIZE],
}

/// Arithmetic in GF(2^8) with the polynomial x^8 + x^4 + x^3 + x^2 + 1.
fn gf_mul(mut a: u8, mut b: u8) -> u8 {
    let mut r = 0u8;
    while b != 0 {
        if b & 1 != 0 {
            r ^= a;
        }
        let carry = a & 0x80 != 0;
        a <<= 1;
        if carry {
            a ^= 0x1d;
        }
        b >>= 1;
    }
    r
}

/// Reed-Solomon error correction codewords for `data` (`ec.len()` of them).
fn reed_solomon(data: &[u8], ec: &mut [u8]) {
    let n = ec.len();
    // Generator polynomial (x - a^0)(x - a^1)...(x - a^(n-1)), highest
    // coefficient (always 1) left out.
    let mut poly = [0u8; 32];
    poly[n - 1] = 1;
    let mut root = 1u8;
    for _ in 0..n {
        for j in 0..n {
            poly[j] = gf_mul(poly[j], root);
            if j + 1 < n {
                poly[j] ^= poly[j + 1];
            }
        }
        root = gf_mul(root, 2);
    }
    ec.fill(0);
    for &b in data {
        let factor = b ^ ec[0];
        ec.copy_within(1.., 0);
        ec[n - 1] = 0;
        for j in 0..n {
            ec[j] ^= gf_mul(poly[j], factor);
        }
    }
}

/// Appends bits to a byte buffer.
struct Bits<'a> {
    buf: &'a mut [u8],
    len: usize,
}

impl Bits<'_> {
    fn push(&mut self, value: u32, count: usize) {
        for i in (0..count).rev() {
            if (value >> i) & 1 != 0 {
                self.buf[self.len / 8] |= 0x80 >> (self.len % 8);
            }
            self.len += 1;
        }
    }
}

impl QrCode {
    /// Encodes `data`; `None` if it does not fit in version 12.
    pub fn encode(data: &[u8]) -> Option<QrCode> {
        let version = (1..=VERSIONS).find(|&v| {
            let (_, b1, d1, b2, d2) = BLOCKS[v - 1];
            let capacity = (b1 * d1 + b2 * d2) * 8;
            let count_bits = if v < 10 { 8 } else { 16 };
            4 + count_bits + data.len() * 8 <= capacity
        })?;
        let (ec_len, b1, d1, b2, d2) = BLOCKS[version - 1];
        let data_len = b1 * d1 + b2 * d2;

        // Data codewords: mode, length, bytes, terminator, padding.
        let mut cw = [0u8; 290];
        let mut bits = Bits { buf: &mut cw, len: 0 };
        bits.push(0b0100, 4);
        bits.push(data.len() as u32, if version < 10 { 8 } else { 16 });
        for &b in data {
            bits.push(b as u32, 8);
        }
        let capacity = data_len * 8;
        bits.push(0, (capacity - bits.len).min(4));
        let pad_to_byte = (8 - bits.len % 8) % 8;
        bits.push(0, pad_to_byte);
        let mut pad = 0xec;
        while bits.len < capacity {
            bits.push(pad, 8);
            pad ^= 0xec ^ 0x11;
        }

        // Error correction per block, then interleaving.
        let mut ec = [[0u8; 32]; 8];
        let mut starts = [0usize; 8];
        let mut lens = [0usize; 8];
        let mut pos = 0;
        for i in 0..b1 + b2 {
            let len = if i < b1 { d1 } else { d2 };
            starts[i] = pos;
            lens[i] = len;
            reed_solomon(&cw[pos..pos + len], &mut ec[i][..ec_len]);
            pos += len;
        }
        let mut all = [0u8; 466];
        let mut n = 0;
        for k in 0..d1.max(d2) {
            for i in 0..b1 + b2 {
                if k < lens[i] {
                    all[n] = cw[starts[i] + k];
                    n += 1;
                }
            }
        }
        for k in 0..ec_len {
            for block in ec.iter().take(b1 + b2) {
                all[n] = block[k];
                n += 1;
            }
        }

        let size = 17 + 4 * version;
        let mut qr = QrCode {
            size,
            modules: [[false; MAX_SIZE]; MAX_SIZE],
            function: [[false; MAX_SIZE]; MAX_SIZE],
        };
        qr.draw_function_patterns(version);
        qr.place_data(&all[..n]);

        // Pick the mask with the lowest penalty.
        let mut best = (u32::MAX, 0);
        for mask in 0..8 {
            qr.apply_mask(mask);
            qr.draw_format(mask);
            let p = qr.penalty();
            if p < best.0 {
                best = (p, mask);
            }
            qr.apply_mask(mask);
        }
        qr.apply_mask(best.1);
        qr.draw_format(best.1);
        Some(qr)
    }

    /// Whether the module at column `x`, row `y` is dark.
    pub fn get(&self, x: usize, y: usize) -> bool {
        x < self.size && y < self.size && self.modules[y][x]
    }

    fn set(&mut self, x: usize, y: usize, dark: bool) {
        self.modules[y][x] = dark;
        self.function[y][x] = true;
    }

    fn draw_function_patterns(&mut self, version: usize) {
        let size = self.size;
        // Timing patterns.
        for i in 0..size {
            self.set(6, i, i % 2 == 0);
            self.set(i, 6, i % 2 == 0);
        }
        // Finder patterns with their separators.
        for (cx, cy) in [(3, 3), (size - 4, 3), (3, size - 4)] {
            for dy in -4i32..=4 {
                for dx in -4i32..=4 {
                    let (x, y) = (cx as i32 + dx, cy as i32 + dy);
                    if x < 0 || y < 0 || x >= size as i32 || y >= size as i32 {
                        continue;
                    }
                    let d = dx.abs().max(dy.abs());
                    self.set(x as usize, y as usize, d != 2 && d != 4);
                }
            }
        }
        // Alignment patterns, except where they would cover a finder.
        let centres = ALIGN[version - 1];
        let last = centres.len().saturating_sub(1);
        for (i, &cy) in centres.iter().enumerate() {
            for (j, &cx) in centres.iter().enumerate() {
                if (i == 0 && j == 0) || (i == 0 && j == last) || (i == last && j == 0) {
                    continue;
                }
                for dy in -2i32..=2 {
                    for dx in -2i32..=2 {
                        let d = dx.abs().max(dy.abs());
                        self.set((cx as i32 + dx) as usize, (cy as i32 + dy) as usize, d != 1);
                    }
                }
            }
        }
        // Reserve the format areas (drawn for real after masking).
        self.draw_format(0);
        // Version information (versions 7 and up).
        if version >= 7 {
            let mut rem = version as u32;
            for _ in 0..12 {
                rem = (rem << 1) ^ ((rem >> 11) * 0x1f25);
            }
            let bits = (version as u32) << 12 | rem;
            for i in 0..18 {
                let dark = (bits >> i) & 1 != 0;
                let a = size - 11 + i % 3;
                let b = i / 3;
                self.set(a, b, dark);
                self.set(b, a, dark);
            }
        }
    }

    /// Format information: level M (bits 00) and the mask, BCH coded.
    fn draw_format(&mut self, mask: u8) {
        let data = mask as u32; // level M = 00
        let mut rem = data;
        for _ in 0..10 {
            rem = (rem << 1) ^ ((rem >> 9) * 0x537);
        }
        let bits = (data << 10 | rem) ^ 0x5412;
        let bit = |i: usize| (bits >> i) & 1 != 0;
        let size = self.size;
        for i in 0..6 {
            self.set(8, i, bit(i));
        }
        self.set(8, 7, bit(6));
        self.set(8, 8, bit(7));
        self.set(7, 8, bit(8));
        for i in 9..15 {
            self.set(14 - i, 8, bit(i));
        }
        for i in 0..8 {
            self.set(size - 1 - i, 8, bit(i));
        }
        for i in 8..15 {
            self.set(8, size - 15 + i, bit(i));
        }
        self.set(8, size - 8, true); // the dark module
    }

    /// Places the codewords in the zigzag order of the standard.
    fn place_data(&mut self, data: &[u8]) {
        let size = self.size;
        let mut i = 0;
        let mut right = size - 1;
        loop {
            if right == 6 {
                right = 5;
            }
            for vert in 0..size {
                for j in 0..2 {
                    let x = right - j;
                    let upward = (right + 1) & 2 == 0;
                    let y = if upward { size - 1 - vert } else { vert };
                    if !self.function[y][x] && i < data.len() * 8 {
                        self.modules[y][x] = (data[i / 8] >> (7 - i % 8)) & 1 != 0;
                        i += 1;
                    }
                }
            }
            if right < 2 {
                break;
            }
            right -= 2;
        }
    }

    /// XORs the data modules with mask pattern `mask` (applying twice
    /// undoes it).
    fn apply_mask(&mut self, mask: u8) {
        for y in 0..self.size {
            for x in 0..self.size {
                if self.function[y][x] {
                    continue;
                }
                let flip = match mask {
                    0 => (x + y) % 2 == 0,
                    1 => y % 2 == 0,
                    2 => x % 3 == 0,
                    3 => (x + y) % 3 == 0,
                    4 => (x / 3 + y / 2) % 2 == 0,
                    5 => x * y % 2 + x * y % 3 == 0,
                    6 => (x * y % 2 + x * y % 3) % 2 == 0,
                    _ => ((x + y) % 2 + x * y % 3) % 2 == 0,
                };
                self.modules[y][x] ^= flip;
            }
        }
    }

    /// Penalty score of the standard (lower is easier to scan).
    fn penalty(&self) -> u32 {
        let size = self.size;
        let mut p = 0u32;
        // Runs of five or more same-colour modules, in rows and columns.
        for horizontal in [true, false] {
            for a in 0..size {
                let mut run = 0;
                let mut last = false;
                for b in 0..size {
                    let m = if horizontal { self.modules[a][b] } else { self.modules[b][a] };
                    if b > 0 && m == last {
                        run += 1;
                    } else {
                        if run >= 5 {
                            p += run - 2;
                        }
                        run = 1;
                        last = m;
                    }
                }
                if run >= 5 {
                    p += run - 2;
                }
            }
        }
        // 2x2 blocks of one colour.
        for y in 0..size - 1 {
            for x in 0..size - 1 {
                let m = self.modules[y][x];
                if m == self.modules[y][x + 1]
                    && m == self.modules[y + 1][x]
                    && m == self.modules[y + 1][x + 1]
                {
                    p += 3;
                }
            }
        }
        // Finder-like patterns 1:1:3:1:1 with light space on one side.
        const PATTERN: [bool; 11] =
            [true, false, true, true, true, false, true, false, false, false, false];
        for horizontal in [true, false] {
            for a in 0..size {
                for b in 0..size.saturating_sub(10) {
                    let at = |k: usize| {
                        if horizontal { self.modules[a][b + k] } else { self.modules[b + k][a] }
                    };
                    let fwd = (0..11).all(|k| at(k) == PATTERN[k]);
                    let back = (0..11).all(|k| at(k) == PATTERN[10 - k]);
                    if fwd || back {
                        p += 40;
                    }
                }
            }
        }
        // Balance of dark and light.
        let dark =
            (0..size).map(|y| (0..size).filter(|&x| self.modules[y][x]).count()).sum::<usize>();
        let total = size * size;
        let k = (dark * 20).abs_diff(total * 10) / total;
        p + k as u32 * 10
    }
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::process::Command;
    use std::string::String;

    fn decode(qr: &QrCode) -> Option<String> {
        let scale = 4;
        let border = 4;
        let n = (qr.size + 2 * border) * scale;
        let mut pbm = std::format!("P1\n{n} {n}\n").into_bytes();
        for y in 0..n {
            for x in 0..n {
                let (mx, my) = (
                    (x / scale) as isize - border as isize,
                    (y / scale) as isize - border as isize,
                );
                let dark = mx >= 0 && my >= 0 && qr.get(mx as usize, my as usize);
                pbm.push(if dark { b'1' } else { b'0' });
                pbm.push(b' ');
            }
            pbm.push(b'\n');
        }
        let path = std::env::temp_dir().join(std::format!(
            "foddi-qr-{}-{}.pbm",
            std::process::id(),
            qr.size
        ));
        std::fs::write(&path, pbm).ok()?;
        let out = Command::new("zbarimg").args(["-q", "--raw"]).arg(&path).output().ok()?;
        let _ = std::fs::remove_file(&path);
        String::from_utf8(out.stdout).ok().map(|s| s.trim_end_matches('\n').into())
    }

    #[test]
    fn round_trip_every_version() {
        if Command::new("zbarimg").arg("--version").output().is_err() {
            std::eprintln!("zbarimg missing: QR test skipped");
            return;
        }
        let text = "https://console.anthropic.com/settings/keys?from=foddios&padding=";
        for len in [5, 20, 30, 50, 70, 100, 120, 150, 180, 210, 250, 287] {
            let mut s = String::from(text);
            while s.len() < len {
                s.push((b'a' + (s.len() % 26) as u8) as char);
            }
            s.truncate(len);
            let qr = QrCode::encode(s.as_bytes()).expect("fits");
            assert_eq!(decode(&qr).as_deref(), Some(s.as_str()), "length {len}, size {}", qr.size);
        }
        assert!(QrCode::encode(&[b'x'; 288]).is_none());
    }

    #[test]
    fn reed_solomon_known() {
        // ISO/IEC 18004 Annex I example ("01234567", version 1-M).
        let data = [
            0x10, 0x20, 0x0c, 0x56, 0x61, 0x80, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11, 0xec, 0x11,
            0xec, 0x11,
        ];
        let mut ec = [0u8; 10];
        reed_solomon(&data, &mut ec);
        assert_eq!(ec, [0xa5, 0x24, 0xd4, 0xc1, 0xed, 0x36, 0xc7, 0x87, 0x2c, 0x55]);
    }
}
