//! DirectWrite glyph run analysis: `IDWriteFactory::CreateGlyphRunAnalysis`
//! and `IDWriteGlyphRunAnalysis`, the alpha textures that renderers such
//! as Skia draw text from (ADR-0133), written from Microsoft's public
//! documentation of these interfaces.
//!
//! The coverage comes from the bundled bitmap face closest to the
//! requested pixel size, as `ID2D1RenderTarget::DrawGlyphRun` draws it.
//! An aliased run gives the 1x1 texture (one byte a pixel, 0 or 255), and
//! so does a greyscale one (`IDWriteFactory2` and later); any other gives
//! the ClearType 3x1 texture, the same coverage in each of its three bytes
//! (FoddiOS renders text in greyscale).

use super::com::{E_INVALIDARG, E_POINTER, Guid, HRESULT, S_OK, VTable, guarded};
use super::d2d1::float_args;
use super::dwrite::{self, font_info};
use super::dxgi::{self, Com, make, put, query, release};
use crate::gdi;
use crate::raster;
use alloc::vec::Vec;

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as i32;

const IID_GLYPH_RUN_ANALYSIS: Guid =
    Guid::new(0x7d97dbf7, 0xe085, 0x42d4, [0x81, 0xe3, 0x6a, 0x88, 0x3b, 0xde, 0xd1, 0x18]);

float_args! {
    winrun_dw_glyph_run_analysis => f_glyph_run_analysis, 4;
}

/// The factory's entry: `pixelsPerDip` comes in XMM2.
pub(super) const fn entry() -> *const () {
    winrun_dw_glyph_run_analysis as *const ()
}

const RENDERING_MODE_ALIASED: u32 = 1;
const ANTIALIAS_GRAYSCALE: u32 = 1;
const TEXTURE_ALIASED_1X1: u32 = 0;
const TEXTURE_CLEARTYPE_3X1: u32 = 1;

struct Glyph {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    alpha: Vec<u8>,
}

pub struct Analysis {
    /// The texture it has is the 1x1 one (aliased or greyscale runs).
    one_byte: bool,
    /// left, top, right, bottom of all coverage, in pixels.
    bounds: [i32; 4],
    glyphs: Vec<Glyph>,
}

impl Com for Analysis {
    const VTABLES: [*const (); 4] = [
        &VTABLE as *const VTable<6> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_GLYPH_RUN_ANALYSIS).then_some(0)
    }
}

static VTABLE: VTable<6> = VTable([
    query::<Analysis, 0> as *const (),
    dxgi::add_ref::<Analysis, 0> as *const (),
    release::<Analysis, 0> as *const (),
    texture_bounds as *const (),
    alpha_texture as *const (),
    blend_params as *const (),
]);

fn round_i(v: f32) -> i32 {
    raster::floor(v + 0.5)
}

fn rf(p: u64, at: u64) -> f32 {
    f32::from_bits(dxgi::rd32(p, at))
}

/// `CreateGlyphRunAnalysis(glyphRun, pixelsPerDip, transform, renderingMode,
/// measuringMode, baselineOriginX, baselineOriginY, out)` (the floats as
/// their bits).
#[allow(clippy::too_many_arguments)]
extern "win64" fn f_glyph_run_analysis(
    _this: u64,
    run: u64,
    pixels_per_dip: u32,
    transform: u64,
    mode: u32,
    _measuring: u32,
    ox: u32,
    oy: u32,
    out: *mut u64,
) -> HRESULT {
    let (ppd, ox, oy) = (f32::from_bits(pixels_per_dip), f32::from_bits(ox), f32::from_bits(oy));
    let aliased = mode == RENDERING_MODE_ALIASED;
    analyze(run, ppd, transform, aliased, aliased, ox, oy, out)
}

/// `IDWriteFactory2::CreateGlyphRunAnalysis(glyphRun, transform,
/// renderingMode, measuringMode, gridFitMode, antialiasMode, originX,
/// originY, out)`, and the same in `IDWriteFactory3` (whose rendering
/// modes number aliased the same). A greyscale run has the 1x1 texture.
#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn f2_glyph_run_analysis(
    _this: u64,
    run: u64,
    transform: u64,
    mode: u32,
    _measuring: u32,
    _grid_fit: u32,
    antialias: u32,
    ox: u32,
    oy: u32,
    out: *mut u64,
) -> HRESULT {
    let aliased = mode == RENDERING_MODE_ALIASED;
    let one_byte = aliased || antialias == ANTIALIAS_GRAYSCALE;
    analyze(run, 1.0, transform, aliased, one_byte, f32::from_bits(ox), f32::from_bits(oy), out)
}

#[allow(clippy::too_many_arguments)]
fn analyze(
    run: u64,
    pixels_per_dip: f32,
    transform: u64,
    aliased: bool,
    one_byte: bool,
    ox: f32,
    oy: f32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    if run == 0 || pixels_per_dip <= 0.0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let Some(face) = dwrite::face_of(dxgi::rd64(run, 0)) else { return E_INVALIDARG };
        // The transform, then pixels per DIP.
        let m = if transform == 0 {
            [1.0, 0.0, 0.0, 1.0, 0.0, 0.0]
        } else {
            core::array::from_fn(|i| rf(transform, 4 * i as u64))
        };
        let apply = |x: f32, y: f32| {
            (
                (x * m[0] + y * m[2] + m[4]) * pixels_per_dip,
                (x * m[1] + y * m[3] + m[5]) * pixels_per_dip,
            )
        };
        let scale = raster::sqrt(m[2] * m[2] + m[3] * m[3]) * pixels_per_dip;
        let size = rf(run, 8);
        let count = dxgi::rd32(run, 12) as u64;
        let (indices, advances, offsets) =
            (dxgi::rd64(run, 16), dxgi::rd64(run, 24), dxgi::rd64(run, 32));
        if count != 0 && indices == 0 {
            return E_INVALIDARG;
        }
        let info = font_info(face.font);
        let described = gdi::face(info.face);
        let drawn =
            gdi::face(gdi::match_face(-round_i(size * scale), info.weight, info.family == 1));
        let mut glyphs = Vec::new();
        let mut bounds = [i32::MAX, i32::MAX, i32::MIN, i32::MIN];
        let mut pen = ox;
        for i in 0..count {
            // SAFETY: the run has `count` glyph indices.
            let g = unsafe { *((indices + 2 * i) as *const u16) } as usize;
            let c =
                g.checked_sub(1).and_then(|k| described.code_point_at(k)).and_then(char::from_u32);
            let adv = if advances != 0 {
                rf(advances, 4 * i)
            } else {
                c.and_then(|c| described.glyph(c))
                    .map_or(0.0, |gl| gl.advance as f32 / 64.0 * size / described.size as f32)
            };
            let (dx, dy) = if offsets != 0 {
                (rf(offsets, 8 * i), rf(offsets, 8 * i + 4))
            } else {
                (0.0, 0.0)
            };
            if let Some(gl) = c.and_then(|c| drawn.glyph(c)).filter(|g| g.width > 0 && g.height > 0)
            {
                let (px, py) = apply(pen + dx, oy - dy);
                let (x, y) = (round_i(px) + gl.left, round_i(py) - gl.top);
                let alpha = if aliased {
                    gl.alpha.iter().map(|&v| if v >= 128 { 255 } else { 0 }).collect()
                } else {
                    gl.alpha.to_vec()
                };
                bounds = [
                    bounds[0].min(x),
                    bounds[1].min(y),
                    bounds[2].max(x + gl.width),
                    bounds[3].max(y + gl.height),
                ];
                glyphs.push(Glyph { x, y, w: gl.width, h: gl.height, alpha });
            }
            pen += adv;
        }
        if glyphs.is_empty() {
            bounds = [0; 4];
        }
        put(out, make(Analysis { one_byte, bounds, glyphs }));
        S_OK
    })
}

fn analysis(this: u64) -> &'static Analysis {
    dxgi::data::<Analysis, 0>(this)
}

fn has(a: &Analysis, kind: u32) -> bool {
    kind == if a.one_byte { TEXTURE_ALIASED_1X1 } else { TEXTURE_CLEARTYPE_3X1 }
}

fn write_rect(out: u64, r: [i32; 4]) {
    for (i, v) in r.iter().enumerate() {
        // SAFETY: the program's RECT.
        unsafe { ((out + 4 * i as u64) as *mut i32).write_unaligned(*v) };
    }
}

/// `GetAlphaTextureBounds(textureType, bounds)`: empty for the texture
/// type this run does not have.
extern "win64" fn texture_bounds(this: u64, kind: u32, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    if kind > TEXTURE_CLEARTYPE_3X1 {
        return E_INVALIDARG;
    }
    let a = analysis(this);
    write_rect(out, if has(a, kind) { a.bounds } else { [0; 4] });
    S_OK
}

/// `CreateAlphaTexture(textureType, bounds, buffer, size)`: the coverage
/// inside `bounds`, one byte a pixel (1x1) or three (3x1).
extern "win64" fn alpha_texture(
    this: u64,
    kind: u32,
    rect: u64,
    buffer: *mut u8,
    size: u32,
) -> HRESULT {
    if rect == 0 || buffer.is_null() || kind > TEXTURE_CLEARTYPE_3X1 {
        return E_INVALIDARG;
    }
    let r: [i32; 4] = core::array::from_fn(|i| dxgi::rd32(rect, 4 * i as u64) as i32);
    let (w, h) = ((r[2] - r[0]).max(0) as usize, (r[3] - r[1]).max(0) as usize);
    let bpp = if kind == TEXTURE_CLEARTYPE_3X1 { 3 } else { 1 };
    let need = w * h * bpp;
    if (size as usize) < need {
        return E_NOT_SUFFICIENT_BUFFER;
    }
    // SAFETY: the program's buffer holds at least `need` bytes (checked).
    let out = unsafe { core::slice::from_raw_parts_mut(buffer, need) };
    out.fill(0);
    let a = analysis(this);
    if !has(a, kind) {
        return S_OK;
    }
    for g in &a.glyphs {
        for row in 0..g.h {
            let y = g.y + row - r[1];
            if y < 0 || y as usize >= h {
                continue;
            }
            for col in 0..g.w {
                let x = g.x + col - r[0];
                if x < 0 || x as usize >= w {
                    continue;
                }
                let v = g.alpha[(row * g.w + col) as usize];
                let at = (y as usize * w + x as usize) * bpp;
                for b in &mut out[at..at + bpp] {
                    *b = (*b).max(v);
                }
            }
        }
    }
    S_OK
}

/// `GetAlphaBlendParams(renderingParams, gamma, enhancedContrast,
/// clearTypeLevel)`: DirectWrite's defaults, with no ClearType (the
/// coverage is greyscale).
extern "win64" fn blend_params(
    _this: u64,
    _params: u64,
    gamma: *mut f32,
    contrast: *mut f32,
    level: *mut f32,
) -> HRESULT {
    if gamma.is_null() || contrast.is_null() || level.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's three floats (checked for null).
    unsafe {
        gamma.write_unaligned(1.8);
        contrast.write_unaligned(0.5);
        level.write_unaligned(0.0);
    }
    S_OK
}
