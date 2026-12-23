//! FFNT v1 fonts: anti-aliased 8-bit alpha glyphs produced at build time by
//! `tools/fontgen/gen_ffnt.py` (see its header for the format).

use crate::{Canvas, Color};

const HEADER: usize = 16;
const ENTRY: usize = 16;
/// Most glyphs a font may hold (ASCII + Latin-1 + a few signs today).
const MAX_GLYPHS: usize = 320;

/// A parsed font. Cheap to copy around by reference; keeps a table of
/// where each glyph's alpha data starts.
pub struct Font {
    data: &'static [u8],
    pub size: i32,
    pub ascent: i32,
    pub descent: i32,
    pub line_height: i32,
    count: usize,
    offsets: [u32; MAX_GLYPHS],
}

/// One glyph's metrics and alpha mask.
pub struct Glyph<'a> {
    /// Horizontal advance in 1/64 pixel.
    pub advance: i32,
    pub left: i32,
    /// Pixels above the baseline.
    pub top: i32,
    pub width: i32,
    pub height: i32,
    pub alpha: &'a [u8],
}

fn u16_at(d: &[u8], i: usize) -> u16 {
    u16::from_le_bytes([d[i], d[i + 1]])
}

fn i16_at(d: &[u8], i: usize) -> i16 {
    i16::from_le_bytes([d[i], d[i + 1]])
}

fn u32_at(d: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([d[i], d[i + 1], d[i + 2], d[i + 3]])
}

impl Font {
    /// Parses an FFNT file. Panics on a malformed file: fonts are bundled
    /// with the program, so that is a build error.
    pub fn parse(data: &'static [u8]) -> Font {
        assert!(
            data.len() >= HEADER && &data[..4] == b"FFNT" && u16_at(data, 4) == 1,
            "bad FFNT font"
        );
        let count = u16_at(data, 14) as usize;
        assert!(count <= MAX_GLYPHS && data.len() >= HEADER + count * ENTRY, "bad FFNT font");
        let mut offsets = [0u32; MAX_GLYPHS];
        let mut at = (HEADER + count * ENTRY) as u32;
        for (i, slot) in offsets.iter_mut().enumerate().take(count) {
            *slot = at;
            let e = HEADER + i * ENTRY;
            at += u16_at(data, e + 12) as u32 * u16_at(data, e + 14) as u32;
        }
        assert!(at as usize <= data.len(), "bad FFNT font");
        Font {
            data,
            size: u16_at(data, 6) as i32,
            ascent: i16_at(data, 8) as i32,
            descent: i16_at(data, 10) as i32,
            line_height: u16_at(data, 12) as i32,
            count,
            offsets,
        }
    }

    fn code_point(&self, i: usize) -> u32 {
        u32_at(self.data, HEADER + i * ENTRY)
    }

    /// Index of the glyph of code point `cp`, if the face has one.
    fn index(&self, cp: u32) -> Option<usize> {
        let (mut lo, mut hi) = (0, self.count);
        while lo < hi {
            let mid = (lo + hi) / 2;
            match self.code_point(mid).cmp(&cp) {
                core::cmp::Ordering::Less => lo = mid + 1,
                core::cmp::Ordering::Greater => hi = mid,
                core::cmp::Ordering::Equal => return Some(mid),
            }
        }
        None
    }

    /// Whether the face draws `c` itself, rather than with the `?` that
    /// `glyph` falls back to.
    pub fn has_glyph(&self, c: char) -> bool {
        self.index(c as u32).is_some()
    }

    /// The glyph for `c`, or for '?' when the font lacks it.
    pub fn glyph(&self, c: char) -> Option<Glyph<'_>> {
        let i = self.index(c as u32).or_else(|| self.index('?' as u32))?;
        self.glyph_at(i)
    }

    /// How many glyphs the face holds.
    pub fn glyph_count(&self) -> usize {
        self.count
    }

    /// The position of `c`'s glyph in the face (sorted by code point).
    pub fn glyph_index(&self, c: char) -> Option<usize> {
        self.index(c as u32)
    }

    /// The code point of glyph `i`.
    pub fn code_point_at(&self, i: usize) -> Option<u32> {
        (i < self.count).then(|| self.code_point(i))
    }

    /// Glyph number `i` of the face.
    pub fn glyph_at(&self, i: usize) -> Option<Glyph<'_>> {
        if i >= self.count {
            return None;
        }
        let e = HEADER + i * ENTRY;
        let (width, height) = (u16_at(self.data, e + 12) as i32, u16_at(self.data, e + 14) as i32);
        let start = self.offsets[i] as usize;
        Some(Glyph {
            advance: u32_at(self.data, e + 4) as i32,
            left: i16_at(self.data, e + 8) as i32,
            top: i16_at(self.data, e + 10) as i32,
            width,
            height,
            alpha: &self.data[start..start + (width * height) as usize],
        })
    }

    /// Width of `text` in pixels.
    pub fn width(&self, text: &str) -> i32 {
        let w: i32 = text.chars().filter_map(|c| self.glyph(c)).map(|g| g.advance).sum();
        (w + 63) / 64
    }

    /// Height of a line of text from its top to the baseline.
    pub fn baseline(&self) -> i32 {
        self.ascent
    }

    /// Draws `text` with its baseline at `y`, starting at `x`. Returns the
    /// x after the last character.
    pub fn draw(&self, canvas: &mut Canvas, x: i32, y: i32, text: &str, color: Color) -> i32 {
        let mut pen = x * 64;
        for c in text.chars() {
            let Some(g) = self.glyph(c) else { continue };
            if g.width > 0 {
                let gx = (pen + 32) / 64 + g.left;
                canvas.draw_mask(gx, y - g.top, g.width, g.height, g.alpha, color);
            }
            pen += g.advance;
        }
        (pen + 63) / 64
    }

    /// Splits `text` into lines no wider than `max_w` (breaking at spaces)
    /// and calls `f` with each line.
    pub fn wrap<'t>(&self, text: &'t str, max_w: i32, mut f: impl FnMut(&'t str)) {
        let mut rest = text.trim();
        while !rest.is_empty() {
            let mut end = rest.len();
            if self.width(rest) > max_w {
                // Take as many words as fit; a word wider than the line is
                // broken where the line ends.
                let mut fit = None;
                for (i, _) in rest.match_indices(' ') {
                    if self.width(&rest[..i]) > max_w {
                        break;
                    }
                    fit = Some(i);
                }
                end = fit.unwrap_or_else(|| {
                    let word = rest.find(' ').unwrap_or(rest.len());
                    // At least one character, whatever the width.
                    let ends = rest[..word].char_indices().map(|(i, ch)| i + ch.len_utf8());
                    let fits = ends
                        .enumerate()
                        .take_while(|&(n, i)| n == 0 || self.width(&rest[..i]) <= max_w);
                    fits.last().map_or(word, |(_, i)| i)
                });
            }
            f(&rest[..end]);
            rest = rest[end..].trim_start();
        }
    }

    /// Number of lines `text` takes when wrapped at `max_w`.
    pub fn line_count(&self, text: &str, max_w: i32) -> i32 {
        let mut n = 0;
        self.wrap(text, max_w, |_| n += 1);
        n.max(1)
    }

    /// Draws `text` wrapped at `max_w`, the first baseline at `y`, lines
    /// `line_height` apart. Returns the baseline of the last line.
    #[allow(clippy::too_many_arguments)]
    pub fn draw_wrapped(
        &self,
        canvas: &mut Canvas,
        x: i32,
        y: i32,
        max_w: i32,
        line_height: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        let mut baseline = y - line_height;
        self.wrap(text, max_w, |line| {
            baseline += line_height;
            self.draw(canvas, x, baseline, line, color);
        });
        baseline.max(y)
    }

    /// Draws `text` vertically centred in a box of height `h` at `top`.
    pub fn draw_centered_v(
        &self,
        canvas: &mut Canvas,
        x: i32,
        top: i32,
        h: i32,
        text: &str,
        color: Color,
    ) -> i32 {
        // Centre the cap height (about 0.7 em for Geist) in the box.
        let cap = self.size * 7 / 10;
        let baseline = top + (h + cap) / 2;
        self.draw(canvas, x, baseline, text, color)
    }
}
