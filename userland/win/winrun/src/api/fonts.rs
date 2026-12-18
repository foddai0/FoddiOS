//! GDI32 fonts beyond creating and selecting them: enumerating the
//! installed families, character widths and extents, glyph indices and
//! private font files, from Microsoft's public documentation of each
//! function.
//!
//! FoddiOS bundles two families, Geist (regular, medium and semibold) and
//! Geist Mono (regular), at fixed sizes; every font a program asks for is
//! drawn with the nearest of them (`gdi::match_face`). Enumeration lists
//! those two families with their styles, so programs that build a font
//! menu see what they will really get.
#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::exports;
use super::gdi32::{put_logfont, put_text_metrics};
use super::user32::text_arg;
use crate::gdi::{self, LogFont};
use crate::user;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::println;

exports! {
    AddFontMemResourceEx, AddFontResourceA, AddFontResourceExA, AddFontResourceExW,
    AddFontResourceW, EnumFontFamiliesA, EnumFontFamiliesExA, EnumFontFamiliesExW,
    EnumFontFamiliesW, EnumFontsA, EnumFontsW, GetCharABCWidthsA, GetCharABCWidthsW,
    GetCharWidth32A, GetCharWidth32W, GetCharWidthA, GetCharWidthW, GetFontData,
    GetFontUnicodeRanges, GetGlyphIndicesA, GetGlyphIndicesW, GetOutlineTextMetricsA,
    GetOutlineTextMetricsW, GetTextCharset, GetTextCharsetInfo, GetTextExtentExPointA,
    GetTextExtentExPointW, RemoveFontMemResourceEx, RemoveFontResourceA, RemoveFontResourceExA,
    RemoveFontResourceExW, RemoveFontResourceW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const GDI_ERROR: u32 = 0xffff_ffff;

const TRUETYPE_FONTTYPE: u32 = 4;
const ANSI_CHARSET: u8 = 0;
const DEFAULT_CHARSET: u8 = 1;

fn rd8(p: u64, off: u64) -> u8 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { *((p + off) as *const u8) }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) }
}

// ---- The families ---------------------------------------------------------------

/// A family and the bundled faces of each of its styles (one size is
/// enough to describe a style).
struct Family {
    name: &'static str,
    fixed: bool,
}

const FAMILIES: [Family; 2] =
    [Family { name: "Geist", fixed: false }, Family { name: "Geist Mono", fixed: true }];

fn style_name(weight: u32) -> &'static str {
    match weight {
        w if w >= 600 => "SemiBold",
        w if w >= 500 => "Medium",
        _ => "Regular",
    }
}

/// The styles of `family`: (weight, a face index), lightest first.
fn styles(family: &Family) -> Vec<(u32, usize)> {
    let mut out: Vec<(u32, usize)> = Vec::new();
    let mut i = 0;
    while let Some((weight, fixed)) = gdi::face_style(i) {
        if fixed == family.fixed && !out.iter().any(|s| s.0 == weight) {
            out.push((weight, i));
        }
        i += 1;
    }
    out.sort_by_key(|s| s.0);
    out
}

fn family_named(name: &str) -> Option<&'static Family> {
    FAMILIES.iter().find(|f| f.name.eq_ignore_ascii_case(name))
}

type EnumProc = extern "win64" fn(u64, u64, u32, u64) -> i32;

/// Calls `f` for each family (or each style of `only`) with an
/// `ENUMLOGFONTEX` and a `NEWTEXTMETRICEX`, as `EnumFontFamiliesEx` does;
/// `ex` false gives the shorter `ENUMLOGFONT`/`NEWTEXTMETRIC` that the
/// older functions pass (the same layout, fewer fields read). Returns
/// the last value `f` returned.
fn enumerate(only: Option<&str>, charset: u8, f: u64, param: u64, unicode: bool) -> i32 {
    if f == 0 {
        return 0;
    }
    if charset != DEFAULT_CHARSET && charset != ANSI_CHARSET {
        return 1;
    }
    // SAFETY: the program's callback.
    let callback: EnumProc = unsafe { core::mem::transmute(f) };
    let mut entries: Vec<(&'static Family, u32, usize)> = Vec::new();
    match only {
        Some(name) => {
            let Some(fam) = family_named(name) else { return 1 };
            for (w, i) in styles(fam) {
                entries.push((fam, w, i));
            }
        }
        None => {
            for fam in &FAMILIES {
                if let Some(&(w, i)) = styles(fam).first() {
                    entries.push((fam, w, i));
                }
            }
        }
    }
    let mut last = 1;
    for (fam, weight, face) in entries {
        // ENUMLOGFONTEXW: LOGFONTW (92), full name (64 WCHAR), style and
        // script (32 each); the A form has 60, 64, 32 and 32 bytes.
        let (lf_size, ch) = if unicode { (92u64, 2u64) } else { (60, 1) };
        let mut elf = alloc::vec![0u8; (lf_size + 128 * ch) as usize];
        let mut ntm = alloc::vec![0u8; 100];
        let at = elf.as_mut_ptr() as u64;
        let size = gdi::face(face).size;
        let mut face_name = [0u16; 32];
        for (d, s) in face_name.iter_mut().zip(fam.name.encode_utf16()) {
            *d = s;
        }
        let log = LogFont {
            height: -size,
            weight,
            italic: false,
            underline: false,
            strike: false,
            fixed: fam.fixed,
            face_name,
        };
        put_logfont(at, &log, unicode);
        // SAFETY: inside the LOGFONT: lfCharSet, lfOutPrecision 3
        // (OUT_STROKE_PRECIS for TrueType), lfQuality 1 (DRAFT).
        unsafe {
            *((at + 23) as *mut u8) = ANSI_CHARSET;
            *((at + 24) as *mut u8) = 3;
            *((at + 26) as *mut u8) = 1;
            // FF_MODERN (0x30) or FF_SWISS (0x20) with the pitch.
            *((at + 27) as *mut u8) = if fam.fixed { 0x31 } else { 0x22 };
        }
        let style = style_name(weight);
        let full = if style == "Regular" {
            String::from(fam.name)
        } else {
            alloc::format!("{} {style}", fam.name)
        };
        user::write_text(&full, at + lf_size, 64, unicode);
        user::write_text(style, at + lf_size + 64 * ch, 32, unicode);
        user::write_text("Western", at + lf_size + 96 * ch, 32, unicode);
        let nt = ntm.as_mut_ptr() as u64;
        put_text_metrics(face, &log, nt, unicode);
        let tm = if unicode { 60 } else { 56 };
        // ntmFlags (NTM_REGULAR 0x40 or NTM_BOLD 0x20), ntmSizeEM,
        // ntmCellHeight, ntmAvgWidth.
        wr32(nt, tm, if weight >= 600 { 0x20 } else { 0x40 });
        wr32(nt, tm + 4, 2048);
        let f = gdi::face(face);
        wr32(nt, tm + 8, (f.ascent + f.descent.abs()) as u32);
        wr32(nt, tm + 12, gdi::text_width(face, "x") as u32);
        // FONTSIGNATURE: Basic Latin, Latin-1, Latin Extended-A; code
        // page 1252.
        wr32(nt, tm + 16, 0x7);
        wr32(nt, tm + 32, 0x1);
        last = crate::threads::call_out(|| callback(at, nt, TRUETYPE_FONTTYPE, param));
        if last == 0 {
            break;
        }
    }
    last
}

fn enum_ex(lf: u64, f: u64, param: u64, unicode: bool) -> i32 {
    let (name, charset) = if lf == 0 {
        (String::new(), DEFAULT_CHARSET)
    } else {
        (user::read_text(lf + 28, unicode), rd8(lf, 23))
    };
    let only = (!name.is_empty()).then_some(name.as_str());
    enumerate(only, charset, f, param, unicode)
}

extern "win64" fn EnumFontFamiliesExW(_dc: u64, lf: u64, f: u64, param: u64, _flags: u32) -> i32 {
    enum_ex(lf, f, param, true)
}

extern "win64" fn EnumFontFamiliesExA(_dc: u64, lf: u64, f: u64, param: u64, _flags: u32) -> i32 {
    enum_ex(lf, f, param, false)
}

fn enum_named(family: u64, f: u64, param: u64, unicode: bool) -> i32 {
    let name = if family == 0 { String::new() } else { user::read_text(family, unicode) };
    let only = (!name.is_empty()).then_some(name.as_str());
    enumerate(only, DEFAULT_CHARSET, f, param, unicode)
}

extern "win64" fn EnumFontFamiliesW(_dc: u64, family: u64, f: u64, param: u64) -> i32 {
    enum_named(family, f, param, true)
}

extern "win64" fn EnumFontFamiliesA(_dc: u64, family: u64, f: u64, param: u64) -> i32 {
    enum_named(family, f, param, false)
}

extern "win64" fn EnumFontsW(_dc: u64, face: u64, f: u64, param: u64) -> i32 {
    enum_named(face, f, param, true)
}

extern "win64" fn EnumFontsA(_dc: u64, face: u64, f: u64, param: u64) -> i32 {
    enum_named(face, f, param, false)
}

// ---- Widths and extents --------------------------------------------------------------

/// The face selected into `dc`.
fn dc_face(dc: u64) -> Option<usize> {
    gdi::dc(dc).map(|d| d.face())
}

/// Advance of `c` in 1/64 pixels (0 for characters the face lacks).
fn advance(face: usize, c: char) -> i32 {
    gdi::face(face).glyph(c).map_or(0, |g| g.advance)
}

/// `GetTextExtentExPoint`: the extent of the string, how many characters
/// fit in `max` pixels (`fit`), and the extent after each character
/// (`dx`).
fn extent_ex(
    dc: u64,
    text: u64,
    n: i32,
    max: i32,
    fit: u64,
    dx: u64,
    size: u64,
    unicode: bool,
) -> BOOL {
    let Some(face) = dc_face(dc) else { return FALSE };
    if text == 0 || n < 0 {
        return FALSE;
    }
    let s = text_arg(text, n, unicode);
    let mut pen = 0;
    let mut fits = 0;
    let mut i = 0u64;
    for c in s.chars() {
        pen += advance(face, c);
        let px = (pen + 63) / 64;
        if px <= max || fit == 0 {
            fits += 1;
        }
        // UTF-16 strings count surrogate pairs as two characters.
        let units = if unicode { c.len_utf16() as u64 } else { c.len_utf8() as u64 };
        for _ in 0..units {
            if dx != 0 {
                wr32(dx, i * 4, px as u32);
            }
            i += 1;
        }
    }
    if fit != 0 {
        wr32(fit, 0, fits);
    }
    if size != 0 {
        let f = gdi::face(face);
        wr32(size, 0, ((pen + 63) / 64) as u32);
        wr32(size, 4, f.line_height as u32);
    }
    TRUE
}

extern "win64" fn GetTextExtentExPointW(
    dc: u64,
    text: u64,
    n: i32,
    max: i32,
    fit: u64,
    dx: u64,
    size: u64,
) -> BOOL {
    extent_ex(dc, text, n, max, fit, dx, size, true)
}

extern "win64" fn GetTextExtentExPointA(
    dc: u64,
    text: u64,
    n: i32,
    max: i32,
    fit: u64,
    dx: u64,
    size: u64,
) -> BOOL {
    extent_ex(dc, text, n, max, fit, dx, size, false)
}

/// The characters from `first` to `last` (code points; the A forms
/// take code page 1252 bytes, which match Latin-1 except 0x80..0x9f).
fn char_range(first: u32, last: u32) -> impl Iterator<Item = char> {
    (first..=last).map(|c| char::from_u32(c).unwrap_or('?'))
}

fn char_widths(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    let Some(face) = dc_face(dc) else { return FALSE };
    if out == 0 || last < first || last - first > 0x10000 {
        return FALSE;
    }
    for (i, c) in char_range(first, last).enumerate() {
        wr32(out, i as u64 * 4, ((advance(face, c) + 32) / 64) as u32);
    }
    TRUE
}

extern "win64" fn GetCharWidth32W(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    char_widths(dc, first, last, out)
}

extern "win64" fn GetCharWidth32A(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    char_widths(dc, first, last, out)
}

extern "win64" fn GetCharWidthW(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    char_widths(dc, first, last, out)
}

extern "win64" fn GetCharWidthA(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    char_widths(dc, first, last, out)
}

/// `ABC` widths: the space before the glyph (A), its ink (B) and the
/// space after it (C); A + B + C is the advance.
fn abc_widths(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    let Some(face) = dc_face(dc) else { return FALSE };
    if out == 0 || last < first || last - first > 0x10000 {
        return FALSE;
    }
    for (i, c) in char_range(first, last).enumerate() {
        let (a, b, adv) = match gdi::face(face).glyph(c) {
            Some(g) if g.width > 0 => (g.left, g.width, (g.advance + 32) / 64),
            Some(g) => (0, 0, (g.advance + 32) / 64),
            None => (0, 0, 0),
        };
        let at = i as u64 * 12;
        wr32(out, at, a as u32);
        wr32(out, at + 4, b as u32);
        wr32(out, at + 8, (adv - a - b) as u32);
    }
    TRUE
}

extern "win64" fn GetCharABCWidthsW(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    abc_widths(dc, first, last, out)
}

extern "win64" fn GetCharABCWidthsA(dc: u64, first: u32, last: u32, out: u64) -> BOOL {
    abc_widths(dc, first, last, out)
}

/// `GetGlyphIndices`: FoddiOS faces are indexed by character, so a
/// glyph's index is its code point; missing ones are 0xffff with
/// `GGI_MARK_NONEXISTING_GLYPHS`, else 0 (the default glyph).
fn glyph_indices(dc: u64, text: u64, n: i32, out: u64, flags: u32, unicode: bool) -> u32 {
    let Some(face) = dc_face(dc) else { return GDI_ERROR };
    if text == 0 || n < 0 || out == 0 {
        return GDI_ERROR;
    }
    let s = text_arg(text, n, unicode);
    let mut i = 0u64;
    for c in s.chars() {
        let present = gdi::face(face).glyph(c).is_some();
        let index = if present {
            (c as u32).min(0xfffe) as u16
        } else if flags & 1 != 0 {
            0xffff
        } else {
            0
        };
        wr16(out, i * 2, index);
        i += 1;
    }
    i as u32
}

extern "win64" fn GetGlyphIndicesW(dc: u64, text: u64, n: i32, out: u64, flags: u32) -> u32 {
    glyph_indices(dc, text, n, out, flags, true)
}

extern "win64" fn GetGlyphIndicesA(dc: u64, text: u64, n: i32, out: u64, flags: u32) -> u32 {
    glyph_indices(dc, text, n, out, flags, false)
}

extern "win64" fn GetTextCharset(dc: u64) -> i32 {
    if gdi::dc(dc).is_some() { ANSI_CHARSET as i32 } else { DEFAULT_CHARSET as i32 }
}

extern "win64" fn GetTextCharsetInfo(dc: u64, sig: u64, _flags: u32) -> i32 {
    if sig != 0 {
        // SAFETY: the program's FONTSIGNATURE (24 bytes).
        unsafe { core::ptr::write_bytes(sig as *mut u8, 0, 24) };
        wr32(sig, 0, 0x7);
        wr32(sig, 16, 0x1);
    }
    GetTextCharset(dc)
}

/// `GetFontUnicodeRanges`: one range, Basic Latin to Latin Extended-A
/// (U+0020..U+017F), which the bundled faces cover.
extern "win64" fn GetFontUnicodeRanges(dc: u64, out: u64) -> u32 {
    if gdi::dc(dc).is_none() {
        return 0;
    }
    // GLYPHSET: cbThis, flAccel, cGlyphsSupported, cRanges, then WCRANGE
    // (wcLow, cGlyphs).
    let size = 16 + 4;
    if out != 0 {
        wr32(out, 0, size);
        wr32(out, 4, 0);
        wr32(out, 8, 0x160);
        wr32(out, 12, 1);
        wr16(out, 16, 0x20);
        wr16(out, 18, 0x160);
    }
    size
}

/// The bundled faces have no TrueType tables to hand out.
extern "win64" fn GetFontData(_dc: u64, _table: u32, _offset: u32, _out: u64, _size: u32) -> u32 {
    GDI_ERROR
}

/// `OUTLINETEXTMETRIC` is not provided: programs fall back to
/// `GetTextMetrics`.
extern "win64" fn GetOutlineTextMetricsW(_dc: u64, _size: u32, _out: u64) -> u32 {
    0
}

extern "win64" fn GetOutlineTextMetricsA(_dc: u64, _size: u32, _out: u64) -> u32 {
    0
}

// ---- Private fonts ----------------------------------------------------------------

/// `AddFontResource(Ex)`: the font file is accepted (one font) but not
/// read; text in it is drawn with the nearest bundled face.
fn add_font(path: u64, unicode: bool) -> i32 {
    let name = if path == 0 { String::new() } else { user::read_text(path, unicode) };
    println!("winrun: font file '{name}' accepted, drawn with the bundled faces");
    1
}

extern "win64" fn AddFontResourceExW(path: u64, _flags: u32, _res: u64) -> i32 {
    add_font(path, true)
}

extern "win64" fn AddFontResourceExA(path: u64, _flags: u32, _res: u64) -> i32 {
    add_font(path, false)
}

extern "win64" fn AddFontResourceW(path: u64) -> i32 {
    add_font(path, true)
}

extern "win64" fn AddFontResourceA(path: u64) -> i32 {
    add_font(path, false)
}

extern "win64" fn RemoveFontResourceExW(_path: u64, _flags: u32, _res: u64) -> BOOL {
    TRUE
}

extern "win64" fn RemoveFontResourceExA(_path: u64, _flags: u32, _res: u64) -> BOOL {
    TRUE
}

extern "win64" fn RemoveFontResourceW(_path: u64) -> BOOL {
    TRUE
}

extern "win64" fn RemoveFontResourceA(_path: u64) -> BOOL {
    TRUE
}

/// `AddFontMemResourceEx`: as for font files; returns a handle and the
/// number of fonts (one).
extern "win64" fn AddFontMemResourceEx(data: u64, _size: u32, _res: u64, count: u64) -> u64 {
    if data == 0 {
        return 0;
    }
    if count != 0 {
        wr32(count, 0, 1);
    }
    0x464f_4e54 // any non-zero handle
}

extern "win64" fn RemoveFontMemResourceEx(h: u64) -> BOOL {
    (h != 0) as BOOL
}
