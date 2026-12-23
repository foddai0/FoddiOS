//! What one screen shows, built from the parts of frames.

use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use foddi_frd::flate::Inflater;
use foddi_frd::lossy;
use foddi_frd::screen::{Part, TILE, encoding};
use foddi_frd::tile;

/// An area of a screen, in its pixels.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Rect {
    pub x: u16,
    pub y: u16,
    pub w: u16,
    pub h: u16,
}

impl Rect {
    fn add(&mut self, x: u16, y: u16, w: u16, h: u16) {
        if self.w == 0 || self.h == 0 {
            *self = Rect { x, y, w, h };
            return;
        }
        let (right, bottom) = ((self.x + self.w).max(x + w), (self.y + self.h).max(y + h));
        (self.x, self.y) = (self.x.min(x), self.y.min(y));
        (self.w, self.h) = (right - self.x, bottom - self.y);
    }
}

/// The picture of a screen: `0x00RRGGBB` pixels, rows of `width`.
///
/// A frame is drawn apart and shown when it is complete, so a client
/// that draws [`Picture::pixels`] never shows half a frame.
pub struct Picture {
    width: u16,
    height: u16,
    /// What the screen shows.
    shown: Vec<u32>,
    /// The frame that is arriving; equal to `shown` between frames.
    next: Vec<u32>,
    stream: Box<Inflater>,
    changed: Rect,
    /// A part that is not a copy arrived in this frame: copies come first.
    copies_over: bool,
    /// Scratch for one tile.
    bytes: Vec<u8>,
}

const TILE_PIXELS: usize = TILE as usize * TILE as usize;

impl Picture {
    pub fn new(width: u16, height: u16) -> Picture {
        let count = width as usize * height as usize;
        Picture {
            width,
            height,
            shown: vec![0; count],
            next: vec![0; count],
            stream: Box::new(Inflater::new()),
            changed: Rect::default(),
            copies_over: false,
            bytes: vec![0; TILE_PIXELS * 4],
        }
    }

    pub fn width(&self) -> u16 {
        self.width
    }

    pub fn height(&self) -> u16 {
        self.height
    }

    /// The complete frame shown now.
    pub fn pixels(&self) -> &[u32] {
        &self.shown
    }

    pub(crate) fn begin(&mut self) {
        self.changed = Rect::default();
        self.copies_over = false;
    }

    /// Draws one part of the arriving frame.
    pub(crate) fn part(&mut self, p: &Part) -> Result<(), &'static str> {
        p.check(self.width, self.height).map_err(|_| "a part outside its screen")?;
        let (x, y, w, h) = (p.x as usize, p.y as usize, p.w as usize, p.h as usize);
        let stride = self.width as usize;
        match p.encoding {
            encoding::FILL => {
                let colour = pixel(p.data)?;
                for row in self.next.chunks_exact_mut(stride).skip(y).take(h) {
                    row[x..x + w].fill(colour);
                }
            }
            encoding::RAW => {
                for (row, src) in
                    self.next.chunks_exact_mut(stride).skip(y).zip(p.data.chunks_exact(w * 4))
                {
                    for (d, b) in row[x..x + w].iter_mut().zip(src.chunks_exact(4)) {
                        *d = pixel(b)?;
                    }
                }
            }
            encoding::PALETTE => {
                // Into the first row's place and on: the tile is at most
                // 64 pixels wide, so it goes through a small buffer.
                let mut tile = [0u32; TILE_PIXELS];
                tile::unpack(p.data, &mut tile[..w * h]).map_err(|_| "a bad palette tile")?;
                for (row, src) in
                    self.next.chunks_exact_mut(stride).skip(y).zip(tile[..w * h].chunks_exact(w))
                {
                    row[x..x + w].copy_from_slice(src);
                }
            }
            encoding::COMPRESSED => {
                let bytes = &mut self.bytes[..w * h * 4];
                self.stream.inflate(p.data, bytes).map_err(|_| "a bad compressed tile")?;
                for (row, src) in
                    self.next.chunks_exact_mut(stride).skip(y).zip(bytes.chunks_exact(w * 4))
                {
                    for (d, b) in row[x..x + w].iter_mut().zip(src.chunks_exact(4)) {
                        *d = pixel(b)?;
                    }
                }
            }
            encoding::COPY => {
                if self.copies_over {
                    return Err("a copy after other parts");
                }
                let (fx, fy) = p.copy_from().ok_or("a bad copy")?;
                let (fx, fy) = (fx as usize, fy as usize);
                // From what the screen showed before this frame.
                for r in 0..h {
                    let src = &self.shown[(fy + r) * stride + fx..][..w];
                    self.next[(y + r) * stride + x..][..w].copy_from_slice(src);
                }
            }
            encoding::LOSSY => {
                let mut tile = [0u32; TILE_PIXELS];
                if w * h > TILE_PIXELS {
                    return Err("a lossy part larger than a tile");
                }
                lossy::decode(p.data, w, h, &mut tile[..w * h]).map_err(|_| "a bad lossy tile")?;
                for (row, src) in
                    self.next.chunks_exact_mut(stride).skip(y).zip(tile[..w * h].chunks_exact(w))
                {
                    row[x..x + w].copy_from_slice(src);
                }
            }
            _ => return Err("a part this client did not ask for"),
        }
        if p.encoding != encoding::COPY {
            self.copies_over = true;
        }
        self.changed.add(p.x, p.y, p.w, p.h);
        Ok(())
    }

    /// The frame is complete: shows it and returns the area it changed.
    pub(crate) fn end(&mut self) -> Rect {
        let c = self.changed;
        let stride = self.width as usize;
        for r in c.y as usize..(c.y + c.h) as usize {
            let at = r * stride + c.x as usize;
            self.shown[at..at + c.w as usize].copy_from_slice(&self.next[at..at + c.w as usize]);
        }
        c
    }
}

/// A pixel from its four bytes; the fourth must be 0.
fn pixel(b: &[u8]) -> Result<u32, &'static str> {
    match b {
        [b0, b1, b2, 0] => Ok(u32::from_le_bytes([*b0, *b1, *b2, 0])),
        _ => Err("a pixel with a fourth byte"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use foddi_frd::flate::Deflater;

    fn part(encoding: u8, r: (u16, u16, u16, u16), data: &[u8]) -> Part<'_> {
        Part { encoding, x: r.0, y: r.1, w: r.2, h: r.3, data }
    }

    fn bytes(pixels: &[u32]) -> Vec<u8> {
        pixels.iter().flat_map(|p| p.to_le_bytes()).collect()
    }

    /// A picture that no encoding makes trivial.
    fn sample(w: usize, h: usize) -> Vec<u32> {
        (0..w * h).map(|i| ((i * 7919) ^ (i / w * 31)) as u32 & 0x00ff_ffff).collect()
    }

    #[test]
    fn a_lossy_part_then_the_exact_one() {
        let mut p = Picture::new(100, 80);
        p.begin();
        // A smooth picture: lossy keeps it within a few levels.
        let tile: Vec<u32> = (0..36 * 20)
            .map(|i| {
                let (x, y) = ((i % 36) as u32, (i / 36) as u32);
                (40 + x * 4) << 16 | (200 - y * 5) << 8 | ((x + y) * 3)
            })
            .collect();
        let mut data = [0u8; 4096];
        let n = lossy::encode(&tile, 36, 20, lossy::SCALE, &mut data).unwrap();
        p.part(&part(encoding::LOSSY, (64, 40, 36, 20), &data[..n])).unwrap();
        p.end();
        for (i, want) in tile.iter().enumerate() {
            let got = p.pixels()[(40 + i / 36) * 100 + 64 + i % 36];
            for shift in [0, 8, 16] {
                let d = (got >> shift & 255) as i32 - (want >> shift & 255) as i32;
                assert!(d.abs() <= 24, "pixel {i}: {got:06x} for {want:06x}");
            }
        }
        // Outside the part nothing changed.
        assert_eq!(p.pixels()[39 * 100 + 64], 0);
        p.begin();
        p.part(&part(encoding::RAW, (64, 40, 36, 20), &bytes(&tile))).unwrap();
        p.end();
        assert_eq!(p.pixels()[40 * 100 + 64], tile[0]);
        // Broken data and a part larger than a tile are refused.
        p.begin();
        assert!(p.part(&part(encoding::LOSSY, (0, 0, 36, 20), &data[..n / 2])).is_err());
        assert!(p.part(&part(encoding::LOSSY, (0, 0, 80, 20), &data[..n])).is_err());
    }

    #[test]
    fn every_encoding_draws_the_same_pixels() {
        let mut p = Picture::new(200, 150);
        let mut want = vec![0u32; 200 * 150];
        let mut stream = Box::new(Deflater::new());
        p.begin();
        // One colour, over several tiles.
        p.part(&part(encoding::FILL, (0, 0, 200, 150), &[0x10, 0x20, 0x30, 0])).unwrap();
        want.fill(0x0030_2010);
        // Raw pixels inside a tile.
        let tile = sample(20, 10);
        p.part(&part(encoding::RAW, (70, 5, 20, 10), &bytes(&tile))).unwrap();
        // A palette tile at the screen's edge (8 x 22 pixels).
        let two: Vec<u32> =
            (0..8 * 22).map(|i| if i % 5 < 2 { 0xff_0000 } else { 0x00_00ff }).collect();
        let mut packed = [0u8; 1024];
        let n = tile::pack(&two, &mut packed).unwrap();
        p.part(&part(encoding::PALETTE, (192, 128, 8, 22), &packed[..n])).unwrap();
        // Two pieces of the compressed stream; the second repeats the first.
        let rows: Vec<u32> =
            (0..64 * 64).map(|i| (i / 64 * 0x01_0203) as u32 & 0x00ff_ffff).collect();
        let mut piece = vec![0u8; 64 * 64 * 4];
        for at in [(0, 64), (64, 64)] {
            let n = stream.compress(&bytes(&rows), &mut piece).unwrap();
            p.part(&part(encoding::COMPRESSED, (at.0, at.1, 64, 64), &piece[..n])).unwrap();
        }
        for (r, row) in want.chunks_exact_mut(200).enumerate() {
            if (5..15).contains(&r) {
                row[70..90].copy_from_slice(&tile[(r - 5) * 20..][..20]);
            }
            if (128..150).contains(&r) {
                row[192..200].copy_from_slice(&two[(r - 128) * 8..][..8]);
            }
            if (64..128).contains(&r) {
                row[0..64].copy_from_slice(&rows[(r - 64) * 64..][..64]);
                row[64..128].copy_from_slice(&rows[(r - 64) * 64..][..64]);
            }
        }
        // Nothing shows before the frame is complete.
        assert!(p.pixels().iter().all(|&x| x == 0));
        assert_eq!(p.end(), Rect { x: 0, y: 0, w: 200, h: 150 });
        assert_eq!(p.pixels(), &want[..]);
    }

    #[test]
    fn a_copy_reads_the_frame_before() {
        let mut p = Picture::new(128, 64);
        let first = sample(128, 64);
        p.begin();
        for x in [0u16, 64] {
            let tile: Vec<u32> =
                first.chunks_exact(128).flat_map(|r| r[x as usize..][..64].to_vec()).collect();
            p.part(&part(encoding::RAW, (x, 0, 64, 64), &bytes(&tile))).unwrap();
        }
        p.end();
        assert_eq!(p.pixels(), &first[..]);

        // Moves 100 x 40 pixels by (20, 10): overlapping, to the right
        // and down. A tile then changes part of what was copied from;
        // the copy still shows the frame before.
        p.begin();
        p.part(&part(encoding::COPY, (20, 10, 100, 40), &[0, 0, 0, 0])).unwrap();
        p.part(&part(encoding::FILL, (0, 0, 8, 8), &[1, 2, 3, 0])).unwrap();
        // No copy after another part.
        assert!(p.part(&part(encoding::COPY, (0, 0, 8, 8), &[9, 0, 9, 0])).is_err());
        assert_eq!(p.end(), Rect { x: 0, y: 0, w: 120, h: 50 });
        let mut want = first.clone();
        for r in 0..40 {
            for c in 0..100 {
                want[(10 + r) * 128 + 20 + c] = first[r * 128 + c];
            }
        }
        for r in 0..8 {
            want[r * 128..][..8].fill(0x0003_0201);
        }
        assert_eq!(p.pixels(), &want[..]);
    }

    #[test]
    fn bad_parts_are_refused() {
        let mut p = Picture::new(100, 100);
        p.begin();
        // Outside the screen, a fourth byte, a tile across the grid, an
        // encoding that was not asked for.
        assert!(p.part(&part(encoding::FILL, (90, 0, 20, 5), &[0; 4])).is_err());
        assert!(p.part(&part(encoding::FILL, (0, 0, 5, 5), &[0, 0, 0, 1])).is_err());
        assert!(p.part(&part(encoding::RAW, (60, 0, 8, 1), &[0; 32])).is_err());
        assert!(p.part(&part(encoding::LOSSY, (0, 0, 8, 8), &[0; 8])).is_err());
        assert!(p.part(&part(encoding::PALETTE, (0, 0, 8, 8), &[1, 0, 0, 0, 0])).is_err());
        assert!(p.part(&part(encoding::COMPRESSED, (0, 0, 8, 8), &[0xff; 9])).is_err());
    }
}
