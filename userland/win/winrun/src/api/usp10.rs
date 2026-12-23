//! Uniscribe (usp10.dll): itemizing text into runs of one script and
//! direction, shaping runs into the glyphs of the bundled faces, placing
//! and drawing them, caret positions, line-break attributes and the
//! `ScriptString` functions, written from Microsoft's public
//! documentation of Uniscribe and the MinGW-w64 header `usp10.h` (day 38
//! of the Windows plan, ADR-0125).
//!
//! Shaping is one glyph for each character, except that a letter and a
//! combining mark with a precomposed letter in the face become that
//! letter (`text::compose`). Runs of right-to-left scripts come out in
//! visual order. The bidirectional levels are those of strong runs
//! (digits follow the paragraph); the full Unicode Bidirectional
//! Algorithm is not run. Scripts the faces do not hold answer
//! `USP_E_SCRIPT_NOT_IN_FONT`, as documented, so programs can fall back.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::exports;
use crate::gdi;
use crate::text::{self, SCRIPT_COUNT, Script};
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use foddi_gfx::Rect;
use foddi_gfx::font::Font;

type HRESULT = i32;
const S_OK: HRESULT = 0;
const S_FALSE: HRESULT = 1;
const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000e_u32 as i32;
const E_PENDING: HRESULT = 0x8000_000a_u32 as i32;
const USP_E_SCRIPT_NOT_IN_FONT: HRESULT = 0x8004_0200_u32 as i32;

const SIC_COMPLEX: u32 = 1;
const SIC_ASCIIDIGIT: u32 = 2;
const SIC_NEUTRAL: u32 = 4;
const SSA_PASSWORD: u32 = 0x1;
const SSA_TAB: u32 = 0x2;
const SSA_CLIP: u32 = 0x4;
const SSA_RTL: u32 = 0x100;
const ETO_OPAQUE: u32 = 2;
const ETO_CLIPPED: u32 = 4;
const SCRIPT_JUSTIFY_CHARACTER: u16 = 2;
const SCRIPT_JUSTIFY_BLANK: u16 = 4;
const SCRIPT_DIGITSUBSTITUTE_NONE: u32 = 1;

exports! {
    ScriptApplyDigitSubstitution, ScriptBreak, ScriptCPtoX, ScriptCacheGetHeight, ScriptFreeCache,
    ScriptGetCMap, ScriptGetFontProperties, ScriptGetGlyphABCWidth, ScriptGetLogicalWidths,
    ScriptGetProperties, ScriptIsComplex, ScriptItemize, ScriptJustify, ScriptLayout, ScriptPlace,
    ScriptRecordDigitSubstitution, ScriptShape, ScriptStringAnalyse, ScriptStringCPtoX,
    ScriptStringFree, ScriptStringGetLogicalWidths, ScriptStringOut, ScriptStringValidate,
    ScriptStringXtoCP, ScriptString_pLogAttr, ScriptString_pSize, ScriptString_pcOutChars,
    ScriptTextOut, ScriptXtoCP,
}

// ---- Memory ----------------------------------------------------------------------

fn slice<'a, T>(p: *const T, n: i32) -> &'a [T] {
    if p.is_null() || n <= 0 {
        return &[];
    }
    // SAFETY: the program passed `n` elements at `p`.
    unsafe { core::slice::from_raw_parts(p, n as usize) }
}

fn slice_mut<'a, T>(p: *mut T, n: i32) -> &'a mut [T] {
    if p.is_null() || n <= 0 {
        return &mut [];
    }
    // SAFETY: the program passed room for `n` elements at `p`.
    unsafe { core::slice::from_raw_parts_mut(p, n as usize) }
}

fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        // SAFETY: an output the program passed.
        unsafe { p.write_unaligned(v) };
    }
}

fn get<T: Copy>(p: *const T) -> Option<T> {
    // SAFETY: an input the program passed, when not null.
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

// ---- Analyses ----------------------------------------------------------------------

/// `SCRIPT_ANALYSIS` as its two words.
#[derive(Clone, Copy, Default)]
#[repr(C)]
struct Analysis {
    bits: u16,
    state: u16,
}

impl Analysis {
    fn script(self) -> Script {
        match self.bits & 0x3ff {
            1 => Script::Latin,
            2 => Script::Digits,
            3 => Script::Greek,
            4 => Script::Cyrillic,
            5 => Script::Hebrew,
            6 => Script::Arabic,
            7 => Script::Cjk,
            8 => Script::Complex,
            _ => Script::Neutral,
        }
    }
    fn rtl(self) -> bool {
        self.bits & 0x400 != 0
    }
    fn logical_order(self) -> bool {
        self.bits & 0x4000 != 0
    }
    fn no_glyph_index(self) -> bool {
        self.bits & 0x8000 != 0
    }
    /// Glyphs come out right to left.
    fn reversed(self) -> bool {
        self.rtl() && !self.logical_order()
    }
}

/// `SCRIPT_VISATTR` fields.
const VA_CLUSTER_START: u16 = 0x10;
const VA_DIACRITIC: u16 = 0x20;
const VA_ZERO_WIDTH: u16 = 0x40;

/// One item: start, script, bidi level.
struct Item {
    start: usize,
    script: Script,
    level: u8,
}

fn itemize(text: &[u16], base: u8) -> Vec<Item> {
    let chars: Vec<(usize, char)> = char_positions(text);
    let mut out: Vec<Item> = Vec::new();
    for &(pos, c) in &chars {
        let s = Script::of(c);
        let joins = s == Script::Neutral || text::is_mark(c);
        if let Some(last) = out.last_mut() {
            if joins {
                continue;
            }
            if last.script == Script::Neutral {
                // Leading neutrals take the first strong script.
                last.script = s;
                last.level = level(s, base);
                continue;
            }
            if last.script == s {
                continue;
            }
        }
        let s = if joins { Script::Neutral } else { s };
        out.push(Item { start: pos, script: s, level: level(s, base) });
    }
    out
}

fn level(s: Script, base: u8) -> u8 {
    match (s.rtl(), base & 1 == 1) {
        (true, _) => base | 1,
        (false, false) => base,
        (false, true) if s == Script::Neutral => base,
        (false, true) => base + 1,
    }
}

/// The characters of UTF-16 text with their positions.
fn char_positions(text: &[u16]) -> Vec<(usize, char)> {
    let mut out = Vec::new();
    let mut i = 0;
    for c in char::decode_utf16(text.iter().copied()) {
        let c = c.unwrap_or('\u{fffd}');
        out.push((i, c));
        i += c.len_utf16();
    }
    out
}

// ---- Caches ------------------------------------------------------------------------

/// What a `SCRIPT_CACHE` points to: the bundled face of the font.
struct Cache {
    face: usize,
}

/// The face for `hdc`, or the one the cache remembers.
fn face_of(hdc: u64, psc: *mut u64) -> Result<usize, HRESULT> {
    if psc.is_null() {
        return Err(E_INVALIDARG);
    }
    // SAFETY: `psc` points to the program's SCRIPT_CACHE.
    let cache = unsafe { psc.read_unaligned() } as *mut Cache;
    if hdc != 0 {
        let face = gdi::dc(hdc).map(|d| d.face()).ok_or(E_INVALIDARG)?;
        if cache.is_null() {
            put(psc, Box::into_raw(Box::new(Cache { face })) as u64);
        } else {
            // SAFETY: a cache this module made.
            unsafe { (*cache).face = face };
        }
        return Ok(face);
    }
    if cache.is_null() {
        return Err(E_PENDING);
    }
    // SAFETY: as above.
    Ok(unsafe { (*cache).face })
}

extern "win64" fn ScriptFreeCache(psc: *mut u64) -> HRESULT {
    if psc.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: `psc` points to the program's SCRIPT_CACHE.
    let cache = unsafe { psc.read_unaligned() } as *mut Cache;
    if !cache.is_null() {
        // SAFETY: made by `face_of` with `Box::into_raw`, freed once.
        drop(unsafe { Box::from_raw(cache) });
        put(psc, 0);
    }
    S_OK
}

fn glyph_of(f: &Font, c: char) -> u16 {
    f.glyph_index(c).map_or(0, |i| i as u16 + 1)
}

fn char_of(f: &Font, g: u16) -> Option<char> {
    g.checked_sub(1).and_then(|i| f.code_point_at(i as usize)).and_then(char::from_u32)
}

/// The advance in pixels of glyph `g` (0 is the default glyph).
fn advance(f: &Font, g: u16) -> i32 {
    if g == 0 {
        return f.size / 2;
    }
    f.glyph_at(g as usize - 1).map_or(0, |gl| (gl.advance + 32) / 64)
}

// ---- Itemizing -------------------------------------------------------------------

extern "win64" fn ScriptItemize(
    chars: *const u16,
    n: i32,
    max: i32,
    _control: *const u32,
    state: *const u16,
    items: *mut [u16; 4],
    count: *mut i32,
) -> HRESULT {
    if chars.is_null() || n <= 0 || max < 2 || items.is_null() {
        return E_INVALIDARG;
    }
    let st = get(state).unwrap_or(0);
    let base = (st & 0x1f) as u8;
    let found = itemize(slice(chars, n), base);
    if found.len() + 1 > max as usize {
        return E_OUTOFMEMORY;
    }
    let out = slice_mut(items, max);
    for (i, it) in found.iter().enumerate() {
        out[i] = item_words(it.start as i32, analysis(it, st));
    }
    out[found.len()] = item_words(n, Analysis::default());
    put(count, found.len() as i32);
    S_OK
}

fn analysis(it: &Item, state: u16) -> Analysis {
    let rtl = (it.level & 1) as u16;
    Analysis {
        bits: it.script as u16 | rtl << 10 | rtl << 11,
        state: (state & !0x1f) | it.level as u16,
    }
}

/// A `SCRIPT_ITEM`: `iCharPos` and the analysis.
fn item_words(pos: i32, a: Analysis) -> [u16; 4] {
    [pos as u16, (pos as u32 >> 16) as u16, a.bits, a.state]
}

extern "win64" fn ScriptLayout(
    runs: i32,
    levels: *const u8,
    v2l: *mut i32,
    l2v: *mut i32,
) -> HRESULT {
    if levels.is_null() || runs < 0 {
        return E_INVALIDARG;
    }
    let order = visual_order(slice(levels, runs));
    if !v2l.is_null() {
        let out = slice_mut(v2l, runs);
        for (v, &l) in order.iter().enumerate() {
            out[v] = l as i32;
        }
    }
    if !l2v.is_null() {
        let out = slice_mut(l2v, runs);
        for (v, &l) in order.iter().enumerate() {
            out[l] = v as i32;
        }
    }
    S_OK
}

/// The logical index of each visual position (rule L2 of the Unicode
/// Bidirectional Algorithm): from the highest level down to the lowest
/// odd one, each sequence at that level or above is reversed.
fn visual_order(levels: &[u8]) -> Vec<usize> {
    let mut order: Vec<usize> = (0..levels.len()).collect();
    let Some(&high) = levels.iter().max() else { return order };
    let low_odd = levels.iter().copied().filter(|l| l & 1 == 1).min().unwrap_or(high + 1);
    let mut lv = high;
    while lv >= low_odd && lv > 0 {
        let mut i = 0;
        while i < order.len() {
            if levels[order[i]] >= lv {
                let mut j = i;
                while j < order.len() && levels[order[j]] >= lv {
                    j += 1;
                }
                order[i..j].reverse();
                i = j;
            } else {
                i += 1;
            }
        }
        lv -= 1;
    }
    order
}

extern "win64" fn ScriptIsComplex(chars: *const u16, n: i32, flags: u32) -> HRESULT {
    if chars.is_null() || n <= 0 {
        return E_INVALIDARG;
    }
    let complex = char_positions(slice(chars, n)).iter().any(|&(_, c)| {
        let s = Script::of(c);
        (flags & SIC_COMPLEX != 0 && (s.complex() || text::is_mark(c)))
            || (flags & SIC_ASCIIDIGIT != 0 && c.is_ascii_digit())
            || (flags & SIC_NEUTRAL != 0 && s == Script::Neutral)
    });
    if complex { S_OK } else { S_FALSE }
}

// ---- Script properties ------------------------------------------------------------

/// `SCRIPT_PROPERTIES` of each script: language, flags, character set.
/// (fNumeric, fComplex and fNeedsCaretInfo, bCharSet from bit 20.)
const fn props(lang: u32, numeric: bool, complex: bool, charset: u32) -> [u32; 2] {
    let c = complex as u32;
    [lang | (numeric as u32) << 16 | c << 17 | c << 19 | charset << 20, 0]
}

static PROPERTIES: [[u32; 2]; SCRIPT_COUNT] = [
    props(0, false, false, 0),
    props(0x09, false, false, 0),
    props(0x09, true, false, 0),
    props(0x08, false, false, 161),
    props(0x19, false, false, 204),
    props(0x0d, false, true, 177),
    props(0x01, false, true, 178),
    props(0x04, false, false, 134),
    props(0, false, true, 1),
];

static PROPERTY_LIST: [&[u32; 2]; SCRIPT_COUNT] = [
    &PROPERTIES[0],
    &PROPERTIES[1],
    &PROPERTIES[2],
    &PROPERTIES[3],
    &PROPERTIES[4],
    &PROPERTIES[5],
    &PROPERTIES[6],
    &PROPERTIES[7],
    &PROPERTIES[8],
];

extern "win64" fn ScriptGetProperties(list: *mut u64, count: *mut i32) -> HRESULT {
    if list.is_null() && count.is_null() {
        return E_INVALIDARG;
    }
    put(list, PROPERTY_LIST.as_ptr() as u64);
    put(count, SCRIPT_COUNT as i32);
    S_OK
}

extern "win64" fn ScriptRecordDigitSubstitution(lcid: u32, out: *mut [u32; 2]) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let lang = lcid & 0x3ff;
    put(out, [lang | lang << 16, SCRIPT_DIGITSUBSTITUTE_NONE]);
    S_OK
}

extern "win64" fn ScriptApplyDigitSubstitution(
    sds: *const [u32; 2],
    control: *mut u32,
    state: *mut u16,
) -> HRESULT {
    let Some(sds) = get(sds) else { return E_INVALIDARG };
    if let Some(c) = get(control) {
        put(control, (c & !0x1_ffff) | (sds[0] & 0xffff));
    }
    if let Some(s) = get(state) {
        put(state, s & !0x100);
    }
    S_OK
}

// ---- Shaping and placing ------------------------------------------------------------

/// Glyphs, cluster map and visual attributes of a run, in visual order.
struct Shaped {
    glyphs: Vec<u16>,
    clusters: Vec<u16>,
    attrs: Vec<u16>,
}

fn shape(f: &Font, run: &[u16], a: Analysis) -> Result<Shaped, HRESULT> {
    let chars = char_positions(run);
    let mut glyphs: Vec<u16> = Vec::new();
    let mut attrs: Vec<u16> = Vec::new();
    let mut clusters = vec![0u16; run.len()];
    let mut found = false;
    let mut k = 0;
    while k < chars.len() {
        let (pos, c) = chars[k];
        let mut used = 1;
        let mut ch = c;
        if let Some(p) =
            chars.get(k + 1).and_then(|&(_, m)| text::compose(c, m)).filter(|&p| f.has_glyph(p))
        {
            ch = p;
            used = 2;
        }
        let first = glyphs.len() as u16;
        let control =
            (c as u32) < 0x20 || matches!(c as u32, 0x200b..=0x200f | 0x202a..=0x202e | 0x2060);
        let mark = used == 1 && text::is_mark(c);
        let g = if a.no_glyph_index() {
            ch as u32 as u16
        } else if control {
            glyph_of(f, ' ')
        } else {
            glyph_of(f, ch)
        };
        found |= g != 0 && !control && Script::of(ch) != Script::Neutral;
        let mut va =
            if text::is_space(ch) { SCRIPT_JUSTIFY_BLANK } else { SCRIPT_JUSTIFY_CHARACTER };
        if control || mark {
            va |= VA_ZERO_WIDTH;
        }
        if mark {
            va |= VA_DIACRITIC;
        }
        // A mark joins the cluster before it.
        let cluster = if mark && k > 0 { clusters[pos - 1] } else { first };
        if !mark || k == 0 {
            va |= VA_CLUSTER_START;
        }
        glyphs.push(g);
        attrs.push(va);
        let end = chars.get(k + used).map_or(run.len(), |&(p, _)| p);
        clusters[pos..end].fill(cluster);
        k += used;
    }
    let s = a.script();
    if !a.no_glyph_index() && !found && s != Script::Neutral && s != Script::Digits {
        return Err(USP_E_SCRIPT_NOT_IN_FONT);
    }
    if a.reversed() {
        let n = glyphs.len() as u16;
        glyphs.reverse();
        attrs.reverse();
        // The cluster's glyph is now at the mirrored position.
        for c in &mut clusters {
            *c = n - 1 - *c;
        }
    }
    Ok(Shaped { glyphs, clusters, attrs })
}

extern "win64" fn ScriptShape(
    hdc: u64,
    psc: *mut u64,
    chars: *const u16,
    n: i32,
    max: i32,
    psa: *mut Analysis,
    out: *mut u16,
    clusters: *mut u16,
    attrs: *mut u16,
    count: *mut i32,
) -> HRESULT {
    if chars.is_null()
        || n <= 0
        || psa.is_null()
        || out.is_null()
        || clusters.is_null()
        || attrs.is_null()
    {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let a = get(psa).unwrap_or_default();
    let s = match shape(gdi::face(face), slice(chars, n), a) {
        Ok(s) => s,
        Err(e) => return e,
    };
    if s.glyphs.len() > max.max(0) as usize {
        return E_OUTOFMEMORY;
    }
    slice_mut(out, max)[..s.glyphs.len()].copy_from_slice(&s.glyphs);
    slice_mut(attrs, max)[..s.attrs.len()].copy_from_slice(&s.attrs);
    slice_mut(clusters, n).copy_from_slice(&s.clusters);
    put(count, s.glyphs.len() as i32);
    S_OK
}

fn place(f: &Font, glyphs: &[u16], attrs: &[u16], no_index: bool) -> Vec<i32> {
    glyphs
        .iter()
        .enumerate()
        .map(|(i, &g)| {
            if attrs.get(i).is_some_and(|a| a & VA_ZERO_WIDTH != 0) {
                0
            } else if no_index {
                char::from_u32(g as u32).map_or(0, |c| advance(f, glyph_of(f, c)))
            } else {
                advance(f, g)
            }
        })
        .collect()
}

extern "win64" fn ScriptPlace(
    hdc: u64,
    psc: *mut u64,
    glyphs: *const u16,
    n: i32,
    attrs: *const u16,
    psa: *mut Analysis,
    advances: *mut i32,
    offsets: *mut [i32; 2],
    abc: *mut [i32; 3],
) -> HRESULT {
    if glyphs.is_null() || n <= 0 || attrs.is_null() || advances.is_null() || psa.is_null() {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let a = get(psa).unwrap_or_default();
    let adv = place(gdi::face(face), slice(glyphs, n), slice(attrs, n), a.no_glyph_index());
    slice_mut(advances, n).copy_from_slice(&adv);
    slice_mut(offsets, n).fill([0, 0]);
    put(abc, [0, adv.iter().sum(), 0]);
    S_OK
}

extern "win64" fn ScriptGetCMap(
    hdc: u64,
    psc: *mut u64,
    chars: *const u16,
    n: i32,
    _flags: u32,
    out: *mut u16,
) -> HRESULT {
    if chars.is_null() || n <= 0 || out.is_null() {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let f = gdi::face(face);
    let out = slice_mut(out, n);
    let mut all = true;
    let mut i = 0;
    for c in char::decode_utf16(slice(chars, n).iter().copied()) {
        let c = c.ok();
        let g = c.map_or(0, |c| glyph_of(f, c));
        all &= g != 0;
        let units = c.map_or(1, |c| c.len_utf16());
        out[i..i + units].fill(g);
        i += units;
    }
    if all { S_OK } else { S_FALSE }
}

extern "win64" fn ScriptGetFontProperties(hdc: u64, psc: *mut u64, out: *mut i32) -> HRESULT {
    let Some(size) = get(out) else { return E_INVALIDARG };
    if size != 16 {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let blank = glyph_of(gdi::face(face), ' ');
    // SAFETY: a SCRIPT_FONTPROPERTIES of 16 bytes, as cBytes says.
    let words = unsafe { core::slice::from_raw_parts_mut(out.add(1) as *mut u16, 4) };
    words.copy_from_slice(&[blank, 0, 0, 0xffff]);
    // SAFETY: as above.
    unsafe { out.add(3).write_unaligned(0) };
    S_OK
}

extern "win64" fn ScriptCacheGetHeight(hdc: u64, psc: *mut u64, height: *mut i32) -> HRESULT {
    if height.is_null() {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let f = gdi::face(face);
    put(height, f.ascent + f.descent.abs());
    S_OK
}

extern "win64" fn ScriptGetGlyphABCWidth(
    hdc: u64,
    psc: *mut u64,
    glyph: u16,
    abc: *mut [i32; 3],
) -> HRESULT {
    if abc.is_null() {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let f = gdi::face(face);
    let adv = advance(f, glyph);
    let (left, w) = glyph
        .checked_sub(1)
        .and_then(|i| f.glyph_at(i as usize))
        .map_or((0, adv), |g| (g.left, g.width));
    put(abc, [left, w, adv - left - w]);
    S_OK
}

// ---- Drawing ----------------------------------------------------------------------

fn rect_at(p: *const [i32; 4]) -> Option<Rect> {
    get(p).map(|[l, t, r, b]| Rect::new(l, t, r - l, b - t))
}

/// Draws a run's glyphs from (x, y) with `advances`.
fn draw(
    hdc: u64,
    face: usize,
    x: i32,
    y: i32,
    glyphs: &[(u16, i32, [i32; 2])],
    no_index: bool,
    opaque: Option<Rect>,
    clip: Option<Rect>,
) {
    let f = gdi::face(face);
    let mut pen = 0;
    let mut out = Vec::with_capacity(glyphs.len());
    for &(g, adv, [du, dv]) in glyphs {
        let c = if no_index { char::from_u32(g as u32) } else { char_of(f, g) };
        if let Some(c) = c {
            out.push((c, pen + du, dv));
        }
        pen += adv;
    }
    if let Some(d) = gdi::dc(hdc) {
        d.glyphs_out(x, y, &out, opaque, clip);
    }
}

extern "win64" fn ScriptTextOut(
    hdc: u64,
    psc: *mut u64,
    x: i32,
    y: i32,
    options: u32,
    rect: *const [i32; 4],
    psa: *const Analysis,
    _reserved: u64,
    _ireserved: i32,
    glyphs: *const u16,
    n: i32,
    advances: *const i32,
    justify: *const i32,
    offsets: *const [i32; 2],
) -> HRESULT {
    if hdc == 0 || psa.is_null() || glyphs.is_null() || n <= 0 || advances.is_null() {
        return E_INVALIDARG;
    }
    let face = match face_of(hdc, psc) {
        Ok(f) => f,
        Err(e) => return e,
    };
    let a = get(psa).unwrap_or_default();
    let adv = if justify.is_null() { slice(advances, n) } else { slice(justify, n) };
    let offs = slice(offsets, n);
    let list: Vec<(u16, i32, [i32; 2])> = slice(glyphs, n)
        .iter()
        .enumerate()
        .map(|(i, &g)| (g, adv[i], offs.get(i).copied().unwrap_or([0, 0])))
        .collect();
    let r = rect_at(rect);
    let opaque = r.filter(|_| options & ETO_OPAQUE != 0);
    let clip = r.filter(|_| options & ETO_CLIPPED != 0);
    draw(hdc, face, x, y, &list, a.no_glyph_index(), opaque, clip);
    S_OK
}

extern "win64" fn ScriptJustify(
    attrs: *const u16,
    advances: *const i32,
    n: i32,
    dx: i32,
    _min_kashida: i32,
    out: *mut i32,
) -> HRESULT {
    if attrs.is_null() || advances.is_null() || out.is_null() || n <= 0 {
        return E_INVALIDARG;
    }
    let (attrs, adv) = (slice(attrs, n), slice(advances, n));
    let out = slice_mut(out, n);
    out.copy_from_slice(adv);
    let extra = dx - adv.iter().sum::<i32>();
    if extra <= 0 {
        return S_OK;
    }
    // Blanks take the extra width; without blanks, every cluster but the
    // last does.
    let mut slots: Vec<usize> =
        (0..attrs.len()).filter(|&i| attrs[i] & 0xf == SCRIPT_JUSTIFY_BLANK).collect();
    if slots.is_empty() {
        slots = (0..attrs.len().saturating_sub(1))
            .filter(|&i| attrs[i] & VA_CLUSTER_START != 0)
            .collect();
    }
    if slots.is_empty() {
        return S_OK;
    }
    let (each, rest) = (extra / slots.len() as i32, extra % slots.len() as i32);
    for (k, &i) in slots.iter().enumerate() {
        out[i] += each + (k < rest as usize) as i32;
    }
    S_OK
}

// ---- Breaks and carets --------------------------------------------------------------

extern "win64" fn ScriptBreak(
    chars: *const u16,
    n: i32,
    psa: *const Analysis,
    out: *mut u8,
) -> HRESULT {
    if chars.is_null() || n <= 0 || psa.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    let attrs = log_attrs(slice(chars, n));
    slice_mut(out, n).copy_from_slice(&attrs);
    S_OK
}

/// `SCRIPT_LOGATTR` of each unit: soft breaks before words (and between
/// ideographs), whitespace, character stops at cluster starts and word
/// stops at the starts of words.
fn log_attrs(text: &[u16]) -> Vec<u8> {
    let mut out = vec![0u8; text.len()];
    let chars = char_positions(text);
    let mut prev: Option<char> = None;
    for &(pos, c) in &chars {
        let mut a = 0u8;
        let space = text::is_space(c);
        if space {
            a |= 2;
        }
        if !text::is_mark(c) {
            a |= 4;
        }
        if let Some(p) = prev {
            let after_space = text::is_space(p) && !space;
            let after_hyphen = (p == '-' || p == '\u{2010}') && !space;
            let ideographs = Script::of(c) == Script::Cjk || Script::of(p) == Script::Cjk;
            if after_space || after_hyphen || (ideographs && !space && !text::is_mark(c)) {
                a |= 1;
            }
            if after_space || (ideographs && !space) {
                a |= 8;
            }
        } else if !space {
            a |= 8;
        }
        out[pos] = a;
        prev = Some(c);
    }
    out
}

/// The width of each character: each cluster's glyph advances shared
/// among its characters.
fn logical_widths(clusters: &[u16], advances: &[i32], reversed: bool) -> Vec<i32> {
    let n = clusters.len();
    let mut out = vec![0; n];
    let mut a = 0;
    while a < n {
        let mut b = a + 1;
        while b < n && clusters[b] == clusters[a] {
            b += 1;
        }
        let g = clusters[a] as usize;
        let range = if reversed {
            let lo = if b < n { clusters[b] as usize + 1 } else { 0 };
            lo..g + 1
        } else {
            let hi = if b < n { clusters[b] as usize } else { advances.len() };
            g..hi
        };
        let w: i32 = advances.get(range).map_or(0, |s| s.iter().sum());
        let k = (b - a) as i32;
        for (i, o) in out[a..b].iter_mut().enumerate() {
            *o = w / k + ((i as i32) < w % k) as i32;
        }
        a = b;
    }
    out
}

extern "win64" fn ScriptGetLogicalWidths(
    psa: *const Analysis,
    n: i32,
    glyphs: i32,
    widths: *const i32,
    clusters: *const u16,
    _attrs: *const u16,
    out: *mut i32,
) -> HRESULT {
    if psa.is_null() || widths.is_null() || clusters.is_null() || out.is_null() || n <= 0 {
        return E_INVALIDARG;
    }
    let a = get(psa).unwrap_or_default();
    let w = logical_widths(slice(clusters, n), slice(widths, glyphs), a.reversed());
    slice_mut(out, n).copy_from_slice(&w);
    S_OK
}

/// The x of the leading or trailing edge of character `cp`.
fn cp_to_x(widths: &[i32], cp: i32, trailing: bool, rtl: bool) -> i32 {
    let total: i32 = widths.iter().sum();
    let x = if cp < 0 {
        0
    } else if cp as usize >= widths.len() {
        total
    } else {
        let before: i32 = widths[..cp as usize].iter().sum();
        before + if trailing { widths[cp as usize] } else { 0 }
    };
    if rtl { total - x } else { x }
}

/// The character at `x`, and whether `x` is in its trailing half.
fn x_to_cp(widths: &[i32], x: i32, rtl: bool) -> (i32, bool) {
    let total: i32 = widths.iter().sum();
    let x = if rtl { total - 1 - x } else { x };
    if x < 0 {
        return (-1, true);
    }
    let mut pos = 0;
    for (i, &w) in widths.iter().enumerate() {
        if x < pos + w {
            return (i as i32, x - pos >= w / 2 + w % 2);
        }
        pos += w;
    }
    (widths.len() as i32, false)
}

extern "win64" fn ScriptCPtoX(
    cp: i32,
    trailing: i32,
    n: i32,
    glyphs: i32,
    clusters: *const u16,
    _attrs: *const u16,
    advances: *const i32,
    psa: *const Analysis,
    out: *mut i32,
) -> HRESULT {
    if clusters.is_null() || advances.is_null() || psa.is_null() || out.is_null() || n <= 0 {
        return E_INVALIDARG;
    }
    let a = get(psa).unwrap_or_default();
    let w = logical_widths(slice(clusters, n), slice(advances, glyphs), a.reversed());
    put(out, cp_to_x(&w, cp, trailing != 0, a.rtl()));
    S_OK
}

extern "win64" fn ScriptXtoCP(
    x: i32,
    n: i32,
    glyphs: i32,
    clusters: *const u16,
    _attrs: *const u16,
    advances: *const i32,
    psa: *const Analysis,
    cp: *mut i32,
    trailing: *mut i32,
) -> HRESULT {
    if clusters.is_null()
        || advances.is_null()
        || psa.is_null()
        || cp.is_null()
        || trailing.is_null()
        || n <= 0
    {
        return E_INVALIDARG;
    }
    let a = get(psa).unwrap_or_default();
    let w = logical_widths(slice(clusters, n), slice(advances, glyphs), a.reversed());
    let (c, t) = x_to_cp(&w, x, a.rtl());
    put(cp, c);
    put(trailing, t as i32);
    S_OK
}

// ---- ScriptString -------------------------------------------------------------------

struct Run {
    start: usize,
    len: usize,
    analysis: Analysis,
    level: u8,
    glyphs: Vec<u16>,
    clusters: Vec<u16>,
    advances: Vec<i32>,
    widths: Vec<i32>,
    /// The run's left edge in the line.
    x: i32,
}

pub struct StringAnalysis {
    hdc: u64,
    face: usize,
    text: Vec<u16>,
    runs: Vec<Run>,
    /// `SIZE` of the line, as `ScriptString_pSize` returns it.
    size: [i32; 2],
    out_chars: i32,
    attrs: Vec<u8>,
}

fn analyse(
    hdc: u64,
    face: usize,
    text: Vec<u16>,
    flags: u32,
    req_width: i32,
    tab: i32,
) -> StringAnalysis {
    let f = gdi::face(face);
    let base = (flags & SSA_RTL != 0) as u8;
    let mut runs: Vec<Run> = Vec::new();
    let items = if text.is_empty() { Vec::new() } else { itemize(&text, base) };
    for (k, it) in items.iter().enumerate() {
        let end = items.get(k + 1).map_or(text.len(), |n| n.start);
        let a = analysis(it, it.level as u16);
        let run = &text[it.start..end];
        // A script the face lacks is still drawn, with default glyphs.
        let s = shape(f, run, a).unwrap_or_else(|_| {
            shape(f, run, Analysis { bits: a.bits & !0x3ff, ..a }).unwrap_or(Shaped {
                glyphs: Vec::new(),
                clusters: vec![0; run.len()],
                attrs: Vec::new(),
            })
        });
        let mut advances = place(f, &s.glyphs, &s.attrs, false);
        if flags & SSA_TAB != 0 {
            for (i, &u) in run.iter().enumerate() {
                if u == 9 {
                    advances[s.clusters[i] as usize] = tab;
                }
            }
        }
        let widths = logical_widths(&s.clusters, &advances, a.reversed());
        runs.push(Run {
            start: it.start,
            len: end - it.start,
            analysis: a,
            level: it.level,
            glyphs: s.glyphs,
            clusters: s.clusters,
            advances,
            widths,
            x: 0,
        });
    }
    // Clipping to the requested width drops the characters past it.
    let mut out_chars = text.len() as i32;
    if flags & SSA_CLIP != 0 && req_width > 0 {
        let mut x = 0;
        'all: for r in &runs {
            for (i, &w) in r.widths.iter().enumerate() {
                if x + w > req_width {
                    out_chars = (r.start + i) as i32;
                    break 'all;
                }
                x += w;
            }
        }
        for r in &mut runs {
            let keep = (out_chars as usize).saturating_sub(r.start).min(r.len);
            for w in &mut r.widths[keep..] {
                *w = 0;
            }
        }
    }
    let order = visual_order(&runs.iter().map(|r| r.level).collect::<Vec<_>>());
    let mut x = 0;
    for &i in &order {
        runs[i].x = x;
        x += runs[i].widths.iter().sum::<i32>();
    }
    let attrs = log_attrs(&text);
    StringAnalysis {
        hdc,
        face,
        text,
        runs,
        size: [x, f.ascent + f.descent.abs()],
        out_chars,
        attrs,
    }
}

extern "win64" fn ScriptStringAnalyse(
    hdc: u64,
    string: *const u8,
    n: i32,
    _glyphs: i32,
    charset: i32,
    flags: u32,
    req_width: i32,
    _control: *const u32,
    _state: *const u16,
    _dx: *const i32,
    tabdef: *const [i32; 2],
    _classes: *const u8,
    out: *mut u64,
) -> HRESULT {
    if hdc == 0 || string.is_null() || n <= 0 || out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    let Some(face) = gdi::dc(hdc).map(|d| d.face()) else { return E_INVALIDARG };
    let mut text: Vec<u16> = if charset == -1 {
        slice(string as *const u16, n).to_vec()
    } else {
        slice(string, n).iter().map(|&b| b as u16).collect()
    };
    if flags & SSA_PASSWORD != 0 {
        text.fill('*' as u16);
    }
    // Tabs: the first stop of the definition, or eight average widths.
    let avg = gdi::char_advance(face, 'x').max(1);
    let tab = get(tabdef)
        .filter(|t| t[0] > 0)
        .and_then(|_| {
            // SAFETY: SCRIPT_TABDEF: cTabStops, iScale, pTabStops.
            let stops = unsafe { ((tabdef as *const u8).add(8) as *const u64).read_unaligned() }
                as *const i32;
            get(stops)
        })
        .unwrap_or(avg * 8);
    let ssa = analyse(hdc, face, text, flags, req_width, tab);
    put(out, Box::into_raw(Box::new(ssa)) as u64);
    S_OK
}

fn ssa<'a>(p: u64) -> Option<&'a mut StringAnalysis> {
    // SAFETY: a SCRIPT_STRING_ANALYSIS this module made.
    (p != 0).then(|| unsafe { &mut *(p as *mut StringAnalysis) })
}

extern "win64" fn ScriptStringFree(p: *mut u64) -> HRESULT {
    let Some(v) = get(p).filter(|&v| v != 0) else { return E_INVALIDARG };
    // SAFETY: made by `ScriptStringAnalyse` with `Box::into_raw`.
    drop(unsafe { Box::from_raw(v as *mut StringAnalysis) });
    put(p, 0);
    S_OK
}

extern "win64" fn ScriptString_pSize(p: u64) -> *const [i32; 2] {
    ssa(p).map_or(core::ptr::null(), |s| &s.size as *const _)
}

extern "win64" fn ScriptString_pcOutChars(p: u64) -> *const i32 {
    ssa(p).map_or(core::ptr::null(), |s| &s.out_chars as *const _)
}

extern "win64" fn ScriptString_pLogAttr(p: u64) -> *const u8 {
    ssa(p).map_or(core::ptr::null(), |s| s.attrs.as_ptr())
}

extern "win64" fn ScriptStringValidate(p: u64) -> HRESULT {
    if ssa(p).is_none() { E_INVALIDARG } else { S_FALSE }
}

extern "win64" fn ScriptStringGetLogicalWidths(p: u64, out: *mut i32) -> HRESULT {
    let (Some(s), false) = (ssa(p), out.is_null()) else { return E_INVALIDARG };
    let out = slice_mut(out, s.text.len() as i32);
    for r in &s.runs {
        out[r.start..r.start + r.len].copy_from_slice(&r.widths);
    }
    S_OK
}

fn run_at(s: &StringAnalysis, cp: usize) -> Option<&Run> {
    s.runs.iter().find(|r| cp >= r.start && cp < r.start + r.len)
}

extern "win64" fn ScriptStringCPtoX(p: u64, cp: i32, trailing: i32, x: *mut i32) -> HRESULT {
    let (Some(s), false) = (ssa(p), x.is_null()) else { return E_INVALIDARG };
    if cp < 0 || cp as usize >= s.text.len() {
        return E_INVALIDARG;
    }
    let r = run_at(s, cp as usize).expect("every character is in a run");
    put(x, r.x + cp_to_x(&r.widths, cp - r.start as i32, trailing != 0, r.analysis.rtl()));
    S_OK
}

extern "win64" fn ScriptStringXtoCP(p: u64, x: i32, cp: *mut i32, trailing: *mut i32) -> HRESULT {
    let (Some(s), false, false) = (ssa(p), cp.is_null(), trailing.is_null()) else {
        return E_INVALIDARG;
    };
    let mut runs: Vec<&Run> = s.runs.iter().collect();
    runs.sort_by_key(|r| r.x);
    let (c, t) = match runs.iter().find(|r| x < r.x + r.widths.iter().sum::<i32>()) {
        _ if x < 0 => {
            let first = runs.first();
            (
                first.map_or(-1, |r| if r.analysis.rtl() { (r.start + r.len) as i32 } else { -1 }),
                true,
            )
        }
        Some(r) => {
            let (c, t) = x_to_cp(&r.widths, x - r.x, r.analysis.rtl());
            (r.start as i32 + c, t)
        }
        None => (s.text.len() as i32, false),
    };
    put(cp, c);
    put(trailing, t as i32);
    S_OK
}

/// The Windows default selection colours (`COLOR_HIGHLIGHT`,
/// `COLOR_HIGHLIGHTTEXT`) as COLORREFs.
const HIGHLIGHT: u32 = 0x00d7_7800;
const HIGHLIGHT_TEXT: u32 = 0x00ff_ffff;

extern "win64" fn ScriptStringOut(
    p: u64,
    x: i32,
    y: i32,
    options: u32,
    rect: *const [i32; 4],
    min_sel: i32,
    max_sel: i32,
    _disabled: i32,
) -> HRESULT {
    let Some(s) = ssa(p) else { return E_INVALIDARG };
    let r = rect_at(rect);
    let opaque = r.filter(|_| options & ETO_OPAQUE != 0);
    let clip = r.filter(|_| options & ETO_CLIPPED != 0);
    let f = gdi::face(s.face);
    let height = f.ascent + f.descent.abs();
    let mut first = true;
    for run in &s.runs {
        let visible = (s.out_chars as usize).saturating_sub(run.start).min(run.len);
        if visible == 0 {
            continue;
        }
        // The glyphs of the visible clusters.
        let keep: Vec<bool> = (0..run.glyphs.len())
            .map(|g| visible == run.len || run.clusters[..visible].contains(&(g as u16)))
            .collect();
        let list: Vec<(u16, i32, [i32; 2])> = run
            .glyphs
            .iter()
            .zip(&run.advances)
            .zip(&keep)
            .map(|((&g, &a), &k)| (if k { g } else { 0 }, a, [0, 0]))
            .collect();
        draw(s.hdc, s.face, x + run.x, y, &list, false, if first { opaque } else { None }, clip);
        first = false;
    }
    // The selection: highlighted cells, then their text again.
    if min_sel < max_sel {
        let (a, b) = (min_sel.max(0) as usize, (max_sel as usize).min(s.out_chars as usize));
        for run in &s.runs {
            for i in a.max(run.start)..b.min(run.start + run.len) {
                let k = i - run.start;
                let l = run.x + cp_to_x(&run.widths, k as i32, false, run.analysis.rtl());
                let rr = run.x + cp_to_x(&run.widths, k as i32, true, run.analysis.rtl());
                let (l, rr) = (l.min(rr), l.max(rr));
                let Some(d) = gdi::dc(s.hdc) else { return S_OK };
                d.fill_rect(x + l, y, x + rr, y + height, gdi::pixel(HIGHLIGHT));
                let g = run.clusters[k] as usize;
                let c = char_of(f, run.glyphs[g]);
                let old = core::mem::replace(&mut d.text_colour, HIGHLIGHT_TEXT);
                if let Some(c) =
                    c.filter(|_| run.clusters.iter().position(|&x| x as usize == g) == Some(k))
                {
                    d.glyphs_out(x + l, y, &[(c, 0, 0)], None, clip);
                }
                d.text_colour = old;
            }
        }
    }
    S_OK
}
