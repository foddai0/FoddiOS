//! OpenType tables for the bundled bitmap faces, made from their FFNT
//! data when a program asks for them (`IDWriteFontFace::TryGetFontTable`),
//! following the OpenType specification's table formats.
//!
//! Text shapers read the tables rather than DirectWrite's methods:
//! HarfBuzz, which Chromium's Blink shapes text with, maps characters to
//! glyphs through `cmap` and bounds glyph numbers by `maxp`. The faces
//! give `cmap` (formats 4 and 12), `maxp` (version 0.5), `head`, `hhea`
//! and `hmtx`; they have no outlines, so no `glyf`, `CFF ` or `loca`.

use super::dwrite::{em, ffnt, glyph_metrics};
use alloc::vec::Vec;
use foddi_gfx::font::Font as Ffnt;

/// An OpenType tag as DirectWrite numbers it (first character lowest).
const fn tag(t: &[u8; 4]) -> u32 {
    u32::from_le_bytes(*t)
}

struct Be(Vec<u8>);

impl Be {
    fn u16(&mut self, v: u16) -> &mut Be {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
    fn i16(&mut self, v: i32) -> &mut Be {
        self.u16(v.clamp(i16::MIN as i32, i16::MAX as i32) as i16 as u16)
    }
    fn u32(&mut self, v: u32) -> &mut Be {
        self.0.extend_from_slice(&v.to_be_bytes());
        self
    }
}

/// The face's (code point, glyph) pairs in code point order; glyph `k + 1`
/// is the FFNT face's glyph `k`, as `GetGlyphIndices` answers.
fn mapping(f: &Ffnt) -> Vec<(u32, u32)> {
    let mut m: Vec<(u32, u32)> = (0..f.glyph_count())
        .filter_map(|k| f.code_point_at(k).map(|c| (c, k as u32 + 1)))
        .collect();
    m.sort_unstable();
    m.dedup_by_key(|p| p.0);
    m
}

/// Runs of consecutive code points mapped to consecutive glyphs: (first
/// code point, last code point, first glyph).
fn groups(m: &[(u32, u32)]) -> Vec<(u32, u32, u32)> {
    let mut out: Vec<(u32, u32, u32)> = Vec::new();
    for &(c, g) in m {
        match out.last_mut() {
            Some((first, last, glyph)) if *last + 1 == c && *glyph + (c - *first) == g => *last = c,
            _ => out.push((c, c, g)),
        }
    }
    out
}

fn cmap(f: &Ffnt) -> Vec<u8> {
    let m = mapping(f);
    let all = groups(&m);
    // Format 4: the groups in the Basic Multilingual Plane, then the
    // final 0xFFFF segment.
    let mut bmp: Vec<(u32, u32, u32)> =
        all.iter().filter(|g| g.0 < 0xffff).map(|&(a, b, g)| (a, b.min(0xfffe), g)).collect();
    bmp.push((0xffff, 0xffff, 0));
    let n = bmp.len() as u16;
    // searchRange: twice the largest power of two not above the count.
    let (mut power, mut log) = (1u16, 0u16);
    while power * 2 <= n {
        power *= 2;
        log += 1;
    }
    let search = 2 * power;
    let mut f4 = Be(Vec::new());
    f4.u16(4).u16(16 + 8 * n).u16(0).u16(2 * n).u16(search).u16(log).u16(2 * n - search);
    for s in &bmp {
        f4.u16(s.1 as u16);
    }
    f4.u16(0);
    for s in &bmp {
        f4.u16(s.0 as u16);
    }
    for s in &bmp {
        let delta = if s.0 == 0xffff { 1 } else { s.2.wrapping_sub(s.0) as u16 };
        f4.u16(delta);
    }
    for _ in &bmp {
        f4.u16(0);
    }
    // Format 12: every group.
    let mut f12 = Be(Vec::new());
    f12.u16(12).u16(0).u32(16 + 12 * all.len() as u32).u32(0).u32(all.len() as u32);
    for &(a, b, g) in &all {
        f12.u32(a).u32(b).u32(g);
    }
    // The header and two encoding records: Windows Unicode BMP (3, 1)
    // and Windows Unicode full repertoire (3, 10).
    let mut t = Be(Vec::new());
    let first = 4 + 2 * 8;
    t.u16(0).u16(2);
    t.u16(3).u16(1).u32(first);
    t.u16(3).u16(10).u32(first + f4.0.len() as u32);
    t.0.extend_from_slice(&f4.0);
    t.0.extend_from_slice(&f12.0);
    t.0
}

fn glyph_count(f: &Ffnt) -> u16 {
    (f.glyph_count() + 1).min(u16::MAX as usize) as u16
}

fn head(f: &Ffnt) -> Vec<u8> {
    let em = em(f) as i32;
    let mut t = Be(Vec::new());
    t.u32(0x0001_0000).u32(0x0001_0000).u32(0).u32(0x5f0f_3cf5);
    // Flags: baseline at y = 0, left side bearing at x = 0.
    t.u16(0x0003).u16(em as u16);
    // Created and modified: unknown.
    t.u32(0).u32(0).u32(0).u32(0);
    t.i16(0).i16(-f.descent * 64).i16(em).i16(f.ascent * 64);
    // macStyle, lowestRecPPEM, fontDirectionHint, indexToLocFormat,
    // glyphDataFormat.
    t.u16(0).u16(f.size as u16).i16(2).i16(0).i16(0);
    t.0
}

fn hhea(f: &Ffnt) -> Vec<u8> {
    let n = glyph_count(f);
    let widest = (0..n).map(|g| glyph_metrics(f, g)[1]).max().unwrap_or(0);
    let mut t = Be(Vec::new());
    t.u32(0x0001_0000).i16(f.ascent * 64).i16(-f.descent * 64);
    t.i16((f.line_height - f.ascent - f.descent).max(0) * 64);
    t.u16(widest.max(0) as u16).i16(0).i16(0).i16(widest);
    // Caret slope rise and run, caret offset, four reserved words, the
    // metric data format and the number of metrics.
    t.i16(1).i16(0).i16(0).i16(0).i16(0).i16(0).i16(0).i16(0).u16(n);
    t.0
}

fn hmtx(f: &Ffnt) -> Vec<u8> {
    let mut t = Be(Vec::new());
    for g in 0..glyph_count(f) {
        let m = glyph_metrics(f, g);
        t.u16(m[1].max(0) as u16).i16(m[0]);
    }
    t.0
}

fn maxp(f: &Ffnt) -> Vec<u8> {
    let mut t = Be(Vec::new());
    t.u32(0x0000_5000).u16(glyph_count(f));
    t.0
}

/// Table `t` of bundled font `font`, if the face has it.
pub(super) fn table(font: usize, t: u32) -> Option<Vec<u8>> {
    let f = ffnt(font);
    let data = match t {
        x if x == tag(b"cmap") => cmap(f),
        x if x == tag(b"head") => head(f),
        x if x == tag(b"hhea") => hhea(f),
        x if x == tag(b"hmtx") => hmtx(f),
        x if x == tag(b"maxp") => maxp(f),
        _ => return None,
    };
    Some(data)
}
