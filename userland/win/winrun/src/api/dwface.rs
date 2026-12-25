//! `IDWriteFontFace1`, `IDWriteFontFace2` and `IDWriteFontFace3` on the
//! bundled faces (`dwrite::Face`), written from Microsoft's public
//! documentation of these interfaces. Skia's DirectWrite typeface asks a
//! face for its weight, width and style through `IDWriteFontFace3` when
//! it has no `IDWriteFont` (Chromium's renderers make their typefaces
//! that way).
//!
//! The faces are bitmaps: no kerning, no colour glyphs, no vertical
//! variants; every glyph is local.

use super::com::guarded;
use super::com::{E_INVALIDARG, Guid, HRESULT, S_OK};
use super::dwrite::{
    self, FAMILY_NAMES, SIMULATION_OBLIQUE, english, face, ffnt, font_info, glyph_list,
    glyph_metrics, info_string, metrics, put_u32, style_name, wr16,
};
use super::dxgi::{self, make, put};
use alloc::vec::Vec;

const IID_FACE1: Guid =
    Guid::new(0xa71efdb4, 0x9fdb, 0x4838, [0xad, 0x90, 0xcf, 0xc3, 0xbe, 0x8c, 0x3d, 0xaf]);
const IID_FACE2: Guid =
    Guid::new(0xd8b768ff, 0x64bc, 0x4e66, [0x98, 0x2b, 0xec, 0x8e, 0x87, 0xf6, 0x93, 0xf7]);
const IID_FACE3: Guid =
    Guid::new(0xd37d7598, 0x09be, 0x4222, [0xa2, 0x36, 0x20, 0x81, 0x34, 0x1c, 0xc1, 0xf2]);

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as i32;
const DWRITE_E_NOCOLOR: HRESULT = 0x8898_500c_u32 as i32;

/// Whether `iid` is one of the later font face interfaces.
pub(super) fn is_later_face(iid: &Guid) -> bool {
    [IID_FACE1, IID_FACE2, IID_FACE3].contains(iid)
}

/// The methods that answer FALSE (or 0): `HasKerningPairs`,
/// `HasVerticalGlyphVariants`, `IsColorFont`, `GetColorPaletteCount`,
/// `GetPaletteEntryCount`.
pub(super) extern "win64" fn no(_this: u64) -> u32 {
    0
}

/// `IsCharacterLocal` and `IsGlyphLocal`: everything is on the machine.
pub(super) extern "win64" fn yes(_this: u64, _what: u32) -> u32 {
    1
}

/// `DWRITE_FONT_METRICS1`: `DWRITE_FONT_METRICS`, then the glyph box,
/// the subscript and superscript positions and sizes, and whether the
/// typographic metrics are to be used.
fn metrics1(n: usize, out: u64) {
    let f = ffnt(n);
    metrics(f, out);
    let em = dwrite::em(f) as i32;
    let (asc, desc) = (f.ascent * 64, f.descent * 64);
    let fields: [i32; 12] = [
        // glyphBoxLeft, Top, Right, Bottom
        0,
        asc,
        em,
        -desc,
        // subscriptPositionX, Y, subscriptSizeX, Y
        0,
        em / 7,
        em * 2 / 3,
        em * 2 / 3,
        // superscriptPositionX, Y, superscriptSizeX, Y
        0,
        em * 2 / 5,
        em * 2 / 3,
        em * 2 / 3,
    ];
    for (i, v) in fields.iter().enumerate() {
        wr16(out, 20 + 2 * i as u64, *v as i16 as u16);
    }
    dxgi::wr32(out, 44, 0);
}

/// `GetMetrics(DWRITE_FONT_METRICS1*)`.
pub(super) extern "win64" fn f1_metrics(this: u64, out: u64) {
    if out != 0 {
        guarded(|| metrics1(face(this).font, out));
    }
}

/// `GetGdiCompatibleMetrics(emSize, pixelsPerDip, transform, out)`: the
/// bitmaps are already whole pixels; the design metrics.
pub(super) extern "win64" fn f1_gdi_metrics(
    this: u64,
    _em: u32,
    _ppd: u32,
    _transform: u64,
    out: u64,
) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| metrics1(face(this).font, out));
    S_OK
}

/// `GetCaretMetrics(out)`: an upright caret.
pub(super) extern "win64" fn f1_caret(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    let oblique = guarded(|| face(this).sims & SIMULATION_OBLIQUE != 0);
    // slopeRise, slopeRun, offset; the oblique simulation slants by
    // about a third.
    wr16(out, 0, if oblique { 3 } else { 1 });
    wr16(out, 2, oblique as u16);
    wr16(out, 4, 0);
}

/// `GetUnicodeRanges(max, ranges, actual)`: the runs of characters the
/// face has.
pub(super) extern "win64" fn f1_ranges(
    this: u64,
    max: u32,
    out: *mut u32,
    actual: *mut u32,
) -> HRESULT {
    if actual.is_null() {
        return E_INVALIDARG;
    }
    let ranges = guarded(|| {
        let f = ffnt(face(this).font);
        let mut r: Vec<(u32, u32)> = Vec::new();
        for cp in 0..0x3_0000u32 {
            if char::from_u32(cp).is_some_and(|c| f.has_glyph(c)) {
                match r.last_mut() {
                    Some((_, last)) if *last + 1 == cp => *last = cp,
                    _ => r.push((cp, cp)),
                }
            }
        }
        r
    });
    put_u32(actual, ranges.len() as u32);
    if ranges.len() > max as usize || (out.is_null() && !ranges.is_empty()) {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    for (i, (first, last)) in ranges.iter().enumerate() {
        // SAFETY: the program passed room for `max` ranges.
        unsafe {
            out.add(2 * i).write_unaligned(*first);
            out.add(2 * i + 1).write_unaligned(*last);
        }
    }
    S_OK
}

pub(super) extern "win64" fn f1_monospaced(this: u64) -> u32 {
    guarded(|| font_info(face(this).font).family == 1) as u32
}

fn advances(this: u64, n: u32, glyphs: *const u16, out: *mut i32) -> HRESULT {
    if n != 0 && (glyphs.is_null() || out.is_null()) {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = ffnt(face(this).font);
        for (i, g) in glyph_list(glyphs, n).iter().enumerate() {
            // SAFETY: the program passed room for `n` advances.
            unsafe { out.add(i).write_unaligned(glyph_metrics(f, *g)[1]) };
        }
    });
    S_OK
}

/// `GetDesignGlyphAdvances(count, indices, advances, sideways)`.
pub(super) extern "win64" fn f1_advances(
    this: u64,
    n: u32,
    glyphs: *const u16,
    out: *mut i32,
    _sideways: u32,
) -> HRESULT {
    advances(this, n, glyphs, out)
}

/// `GetGdiCompatibleGlyphAdvances(emSize, pixelsPerDip, transform,
/// natural, sideways, count, indices, advances)`: the bitmaps' advances
/// are whole pixels already.
#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn f1_gdi_advances(
    this: u64,
    _em: u32,
    _ppd: u32,
    _transform: u64,
    _natural: u32,
    _sideways: u32,
    n: u32,
    glyphs: *const u16,
    out: *mut i32,
) -> HRESULT {
    advances(this, n, glyphs, out)
}

/// `GetKerningPairAdjustments(count, indices, adjustments)`: none.
pub(super) extern "win64" fn f1_kerning(
    _this: u64,
    n: u32,
    glyphs: *const u16,
    out: *mut i32,
) -> HRESULT {
    if n != 0 && (glyphs.is_null() || out.is_null()) {
        return E_INVALIDARG;
    }
    for i in 0..n as usize {
        // SAFETY: the program passed room for `n` adjustments.
        unsafe { out.add(i).write_unaligned(0) };
    }
    S_OK
}

/// `GetRecommendedRenderingMode(emSize, dpiX, dpiY, transform, sideways,
/// threshold, measuring, out)`: symmetric natural, the bitmaps' own
/// grayscale anti-aliasing.
#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn f1_mode(
    _this: u64,
    _em: u32,
    _dpi_x: u32,
    _dpi_y: u32,
    _transform: u64,
    _sideways: u32,
    _threshold: u32,
    _measuring: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put_u32(out, 5);
    S_OK
}

/// `GetVerticalGlyphVariants(count, nominal, vertical)`: the same glyphs.
pub(super) extern "win64" fn f1_vertical(
    _this: u64,
    n: u32,
    nominal: *const u16,
    out: *mut u16,
) -> HRESULT {
    if n != 0 && (nominal.is_null() || out.is_null()) {
        return E_INVALIDARG;
    }
    for (i, g) in glyph_list(nominal, n).iter().enumerate() {
        // SAFETY: the program passed room for `n` glyphs.
        unsafe { out.add(i).write_unaligned(*g) };
    }
    S_OK
}

/// `GetPaletteEntries`: the faces have no colour palettes.
pub(super) extern "win64" fn f2_palette(
    _this: u64,
    _palette: u32,
    _first: u32,
    _n: u32,
    _out: u64,
) -> HRESULT {
    DWRITE_E_NOCOLOR
}

/// `GetRecommendedRenderingMode(emSize, dpiX, dpiY, transform, sideways,
/// threshold, measuring, params, mode, gridFit)` of `IDWriteFontFace2`
/// and `3`: the program's choice if it gave one, else symmetric natural;
/// no grid fitting (`DWRITE_GRID_FIT_MODE_DISABLED`).
#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn f2_mode(
    _this: u64,
    _em: u32,
    _dpi_x: u32,
    _dpi_y: u32,
    _transform: u64,
    _sideways: u32,
    _threshold: u32,
    _measuring: u32,
    params: u64,
    out: *mut u32,
    grid: *mut u32,
) -> HRESULT {
    if out.is_null() || grid.is_null() {
        return E_INVALIDARG;
    }
    let mode = guarded(|| dwrite::params_of(params).map_or(5, |p| p.mode));
    put_u32(out, if mode == 0 { 5 } else { mode });
    put_u32(grid, 1);
    S_OK
}

/// `GetFontFaceReference(out)`.
pub(super) extern "win64" fn f3_reference(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = face(this);
        put(out, make(super::dwrite3::FaceRef::bundled_font(f.font, f.sims)));
    });
    S_OK
}

/// `GetPanose(out)`: Latin text; the rest "any", and monospaced
/// proportion for Geist Mono.
pub(super) extern "win64" fn f3_panose(this: u64, out: *mut u8) {
    if out.is_null() {
        return;
    }
    let mono = guarded(|| font_info(face(this).font).family == 1);
    let mut p = [0u8; 10];
    p[0] = 2;
    if mono {
        p[3] = 9;
    }
    // SAFETY: the program passed a DWRITE_PANOSE (10 bytes).
    unsafe { core::ptr::copy_nonoverlapping(p.as_ptr(), out, 10) };
}

pub(super) extern "win64" fn f3_weight(this: u64) -> u32 {
    guarded(|| font_info(face(this).font).weight)
}

pub(super) extern "win64" fn f3_style(this: u64) -> u32 {
    guarded(|| (face(this).sims & SIMULATION_OBLIQUE != 0) as u32)
}

pub(super) extern "win64" fn f3_family_names(this: u64, out: *mut u64) -> HRESULT {
    guarded(|| english(FAMILY_NAMES[font_info(face(this).font).family], out))
}

pub(super) extern "win64" fn f3_face_names(this: u64, out: *mut u64) -> HRESULT {
    guarded(|| english(style_name(font_info(face(this).font).weight), out))
}

/// `GetInformationalStrings(id, out, exists)`, as the face's font has them.
pub(super) extern "win64" fn f3_info(
    this: u64,
    id: u32,
    out: *mut u64,
    exists: *mut u32,
) -> HRESULT {
    if out.is_null() || exists.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let text = info_string(face(this).font, id);
        put_u32(exists, text.is_some() as u32);
        match text {
            Some(t) => english(&t, out),
            None => {
                put(out, 0);
                S_OK
            }
        }
    })
}

pub(super) extern "win64" fn f3_has(this: u64, cp: u32) -> u32 {
    guarded(|| char::from_u32(cp).is_some_and(|c| ffnt(face(this).font).has_glyph(c))) as u32
}

/// `AreCharactersLocal(chars, count, enqueue, out)` and `AreGlyphsLocal`.
pub(super) extern "win64" fn f3_all_local(
    _this: u64,
    _what: u64,
    _n: u32,
    _enqueue: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put_u32(out, 1);
    S_OK
}

/// `GetGlyphRunOutline(emSize, indices, advances, offsets, count,
/// sideways, rightToLeft, sink)`: the outline of the bitmap glyphs, a
/// rectangle for each run of covered pixels in a row (coverage of at
/// least one half), drawn into the program's `ID2D1SimplifiedGeometrySink`
/// in DIPs, the baseline at y = 0 and y growing downwards. The program
/// closes the sink.
#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn ff_outline(
    this: u64,
    em_size: u32,
    glyphs: *const u16,
    given_advances: *const f32,
    offsets: *const f32,
    n: u32,
    _sideways: u32,
    rtl: u32,
    sink: u64,
) -> HRESULT {
    type Begin = extern "win64" fn(u64, u64, u32);
    type Lines = extern "win64" fn(u64, *const [f32; 2], u32);
    type End = extern "win64" fn(u64, u32);
    let em_size = f32::from_bits(em_size);
    if sink == 0 || (n != 0 && glyphs.is_null()) || em_size.is_nan() || em_size <= 0.0 {
        return E_INVALIDARG;
    }
    // SAFETY: methods 5, 6 and 8 of an ID2D1SimplifiedGeometrySink are
    // BeginFigure, AddLines and EndFigure.
    let (begin, lines, end): (Begin, Lines, End) = unsafe {
        (
            core::mem::transmute::<u64, Begin>(dwrite::method(sink, 5)),
            core::mem::transmute::<u64, Lines>(dwrite::method(sink, 6)),
            core::mem::transmute::<u64, End>(dwrite::method(sink, 8)),
        )
    };
    // The rectangles, in DIPs, gathered under the lock and drawn after.
    let rects: Vec<[f32; 4]> = guarded(|| {
        let f = ffnt(face(this).font);
        let px = em_size / f.size as f32;
        let mut pen = 0.0f32;
        let mut out = Vec::new();
        for (i, g) in glyph_list(glyphs, n).iter().enumerate() {
            let advance = if given_advances.is_null() {
                glyph_metrics(f, *g)[1] as f32 / 64.0 * px
            } else {
                // SAFETY: the program passed `n` advances.
                unsafe { given_advances.add(i).read_unaligned() }
            };
            let (dx, dy) = if offsets.is_null() {
                (0.0, 0.0)
            } else {
                // SAFETY: the program passed `n` DWRITE_GLYPH_OFFSETs
                // (advanceOffset, ascenderOffset).
                unsafe {
                    (offsets.add(2 * i).read_unaligned(), offsets.add(2 * i + 1).read_unaligned())
                }
            };
            if rtl != 0 {
                pen -= advance;
            }
            let x0 = pen + if rtl != 0 { -dx } else { dx };
            if let Some(gl) = (*g != 0).then(|| f.glyph_at(*g as usize - 1)).flatten() {
                for row in 0..gl.height {
                    let line =
                        &gl.alpha[(row * gl.width) as usize..((row + 1) * gl.width) as usize];
                    let mut col = 0;
                    while col < gl.width {
                        if line[col as usize] < 128 {
                            col += 1;
                            continue;
                        }
                        let start = col;
                        while col < gl.width && line[col as usize] >= 128 {
                            col += 1;
                        }
                        let top = (row - gl.top) as f32 * px - dy;
                        out.push([
                            x0 + (gl.left + start) as f32 * px,
                            top,
                            x0 + (gl.left + col) as f32 * px,
                            top + px,
                        ]);
                    }
                }
            }
            if rtl == 0 {
                pen += advance;
            }
        }
        out
    });
    guarded(|| {
        for [l, t, r, b] in rects {
            let point = |x: f32, y: f32| x.to_bits() as u64 | (y.to_bits() as u64) << 32;
            let rest = [[r, t], [r, b], [l, b]];
            // D2D1_FIGURE_BEGIN_FILLED, then D2D1_FIGURE_END_CLOSED.
            crate::threads::call_out(|| {
                begin(sink, point(l, t), 0);
                lines(sink, rest.as_ptr(), 3);
                end(sink, 1);
            });
        }
    });
    S_OK
}
