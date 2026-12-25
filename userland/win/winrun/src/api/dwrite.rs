//! DirectWrite (dwrite.dll), part 1: the factory, the system font
//! collection, font families, fonts and font faces, font files and their
//! loaders, rendering parameters and text formats, written from
//! Microsoft's public documentation of DirectWrite and the MinGW-w64
//! headers (day 36 of the Windows plan; ADR-0124 lists the sources).
//!
//! FoddiOS bundles its faces as bitmaps rendered at build time (FFNT,
//! `foddi_gfx::font`), not as outline fonts. The system collection shows
//! them as two families, Geist (Regular, Medium and SemiBold) and Geist
//! Mono (Regular). Each font is described by its largest bundled size: its
//! design units are 1/64 of a pixel at that size, so the advances stored
//! in the bitmaps are its design advances, exactly. Glyph `i + 1` of a
//! face is the FFNT face's glyph `i`; glyph 0 is the missing glyph.
//!
//! Font files of the bundled fonts are bitmap files (`Analyze` says so).
//! Files named by a path, or by a key and a program's own loader, are
//! read and analyzed (TrueType, OpenType with CFF outlines, collections),
//! but faces cannot be made from them yet: FoddiOS has no outline
//! rasterizer, so `CreateFontFace` answers `DWRITE_E_FILEFORMAT`. Text
//! layout, text analysis, typography and the GDI interop are later days
//! (37 and 38) and are reported as missing (ADR-0087).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{
    self, E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, HRESULT, IID_IUNKNOWN, S_OK, VTable,
    guarded, read_guid, wide_arg,
};
use super::d2d1::{float_args, float_results};
use super::dwface::ff_outline;
use super::dxgi::{self, Com, data, make, missing, put, query, release};
use super::exports;
use crate::files;
use crate::gdi;
use crate::threads::call_out;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use foddi_gfx::font::Font as Ffnt;
use libfoddi::println;

exports! {
    DWriteCreateFactory,
}

const DWRITE_E_FILEFORMAT: HRESULT = 0x8898_5000_u32 as i32;
const DWRITE_E_NOFONT: HRESULT = 0x8898_5002_u32 as i32;
const DWRITE_E_FILENOTFOUND: HRESULT = 0x8898_5003_u32 as i32;
const DWRITE_E_ALREADYREGISTERED: HRESULT = 0x8898_5006_u32 as i32;
const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as i32;
const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;

// ---- Interface identifiers -------------------------------------------------------

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

const IID_FACTORY: Guid =
    guid(0xb859ee5a, 0xd838, 0x4b5b, [0xa2, 0xe8, 0x1a, 0xdc, 0x7d, 0x93, 0xdb, 0x48]);
const IID_COLLECTION: Guid =
    guid(0xa84cee02, 0x3eea, 0x4eee, [0xa8, 0x27, 0x87, 0xc1, 0xa0, 0x2a, 0x0f, 0xcc]);
const IID_FONT_LIST: Guid =
    guid(0x1a0d8438, 0x1d97, 0x4ec1, [0xae, 0xf9, 0xa2, 0xfb, 0x86, 0xed, 0x6a, 0xcb]);
const IID_FAMILY: Guid =
    guid(0xda20d8ef, 0x812a, 0x4c43, [0x98, 0x02, 0x62, 0xec, 0x4a, 0xbd, 0x7a, 0xdd]);
const IID_FONT: Guid =
    guid(0xacd16696, 0x8c14, 0x4f5d, [0x87, 0x7e, 0xfe, 0x3f, 0xc1, 0xd3, 0x27, 0x37]);
const IID_FACE: Guid =
    guid(0x5f49804d, 0x7024, 0x4d43, [0xbf, 0xa9, 0xd2, 0x59, 0x84, 0xf5, 0x38, 0x49]);
const IID_FILE: Guid =
    guid(0x739d886a, 0xcef5, 0x47dc, [0x87, 0x69, 0x1a, 0x8b, 0x41, 0xbe, 0xbb, 0xb0]);
const IID_FILE_LOADER: Guid =
    guid(0x727cad4e, 0xd6af, 0x4c9e, [0x8a, 0x08, 0xd6, 0x95, 0xb1, 0x1c, 0xaa, 0x49]);
const IID_LOCAL_LOADER: Guid =
    guid(0xb2d9f3ec, 0xc9fe, 0x4a11, [0xa2, 0xec, 0xd8, 0x62, 0x08, 0xf7, 0xc0, 0xa2]);
const IID_FILE_STREAM: Guid =
    guid(0x6d4865fe, 0x0ab8, 0x4d91, [0x8f, 0x62, 0x5d, 0xd6, 0xbe, 0x34, 0xa3, 0xe0]);
const IID_STRINGS: Guid =
    guid(0x08256209, 0x099a, 0x4b34, [0xb8, 0x6d, 0xc2, 0x2b, 0x11, 0x0e, 0x77, 0x71]);
const IID_RENDERING_PARAMS: Guid =
    guid(0x2f0da53a, 0x2add, 0x47cd, [0x82, 0xee, 0xd9, 0xec, 0x34, 0x68, 0x8e, 0x75]);
const IID_TEXT_FORMAT: Guid =
    guid(0x9c906818, 0x31d7, 0x4fd3, [0xa1, 0x51, 0x7c, 0x5e, 0x22, 0x5d, 0xb5, 0x5a]);

const FACE_TYPE_BITMAP: u32 = 5;
const FILE_TYPE_BITMAP: u32 = 7;
pub(super) const SIMULATION_OBLIQUE: u32 = 2;

// ---- Memory of the program -------------------------------------------------------

pub(super) fn put_u32(out: *mut u32, v: u32) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a 32-bit value.
        unsafe { out.write_unaligned(v) };
    }
}

pub(super) fn wr16(p: u64, off: u64, v: u16) {
    // SAFETY: the program passed a structure that holds this field.
    unsafe { ((p + off) as *mut u16).write_unaligned(v) };
}

/// Writes `s` and its NUL into a buffer of `size` UTF-16 units.
pub(super) fn put_wide(s: &str, out: *mut u16, size: u32) -> HRESULT {
    let units: Vec<u16> = s.encode_utf16().collect();
    if out.is_null() || (size as usize) < units.len() + 1 {
        if !out.is_null() && size > 0 {
            // SAFETY: room for one unit at least.
            unsafe { out.write_unaligned(0) };
        }
        return E_NOT_SUFFICIENT_BUFFER;
    }
    for (i, u) in units.iter().chain(core::iter::once(&0)).enumerate() {
        // SAFETY: the buffer holds `size` units, checked above.
        unsafe { out.add(i).write_unaligned(*u) };
    }
    S_OK
}

pub(super) fn wide_len(s: &str) -> u32 {
    s.encode_utf16().count() as u32
}

/// Method `index` of the program's COM object `obj`.
pub(super) fn method(obj: u64, index: usize) -> u64 {
    // SAFETY: an interface pointer whose vtable has the method.
    unsafe { ((obj as *const *const u64).read()).add(index).read() }
}

// ---- Entries with float arguments and results ----------------------------------

float_args! {
    winrun_dw_custom_params => f_custom_params, 14;
    winrun_dw_set_tab_stop => tf_set_tab_stop, 2;
    winrun_dw_set_line_spacing => tf_set_line_spacing, 12;
    winrun_dw_recommended_mode => ff_recommended_mode, 6;
    winrun_dw_gdi_metrics => ff_gdi_metrics, 6;
    winrun_dw_gdi_glyph_metrics => ff_gdi_glyph_metrics, 6;
    winrun_dw_glyph_run_outline => ff_outline, 2;
}

float_results! {
    winrun_dw_gamma => rp_gamma;
    winrun_dw_contrast => rp_contrast;
    winrun_dw_cleartype => rp_cleartype;
    winrun_dw_tab_stop => tf_tab_stop;
    winrun_dw_font_size => tf_font_size;
}

// ---- The bundled fonts -----------------------------------------------------------

/// A font of the system collection.
pub(super) struct FontInfo {
    pub(super) family: usize,
    pub(super) weight: u32,
    /// The bundled face that describes it (its largest size).
    pub(super) face: usize,
}

pub(super) const FAMILY_NAMES: [&str; 2] = ["Geist", "Geist Mono"];

/// Windows fonts that programs ask for by name, and the bundled family
/// that stands in for each, the way the `FontSubstitutes` registry key
/// maps one family name to another on Windows. Browsers need one of
/// them as their last resort (Chromium's Blink tries "Sans", "Arial",
/// "Microsoft Sans Serif", "Segoe UI" and others, as its BSD-licensed
/// source shows). FoddiOS does not include those fonts; only their names
/// are answered. Monospaced families get Geist Mono.
const SUBSTITUTES: [(&str, usize); 20] = [
    ("Arial", 0),
    ("Segoe UI", 0),
    ("Segoe UI Variable", 0),
    ("Microsoft Sans Serif", 0),
    ("MS Shell Dlg", 0),
    ("MS Shell Dlg 2", 0),
    ("Tahoma", 0),
    ("Verdana", 0),
    ("Calibri", 0),
    ("Helvetica", 0),
    ("Times New Roman", 0),
    ("Georgia", 0),
    ("Cambria", 0),
    ("MS UI Gothic", 0),
    ("Courier New", 1),
    ("Courier", 1),
    ("Consolas", 1),
    ("Cascadia Mono", 1),
    ("Cascadia Code", 1),
    ("Lucida Console", 1),
];

/// The system collection's family for `name`: a bundled family by its own
/// name, else the one that stands in for a Windows font of that name.
pub(super) fn family_index(name: &str) -> Option<usize> {
    FAMILY_NAMES
        .iter()
        .position(|f| f.eq_ignore_ascii_case(name))
        .or_else(|| SUBSTITUTES.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, f)| *f))
}

/// The first line of the bundled fonts' licence file.
const COPYRIGHT: &str = "Copyright (c) 2023 Vercel, in collaboration with basement.studio";

pub(super) fn style_name(weight: u32) -> &'static str {
    match weight {
        w if w >= 600 => "SemiBold",
        w if w >= 500 => "Medium",
        _ => "Regular",
    }
}

/// The fonts, by family and then weight.
/// How many fonts the system collection has.
pub(super) fn font_count() -> usize {
    fonts().len()
}

fn fonts() -> Vec<FontInfo> {
    let mut out: Vec<FontInfo> = Vec::new();
    let mut i = 0;
    while let Some((weight, fixed)) = gdi::face_style(i) {
        let family = fixed as usize;
        let size = gdi::face(i).size;
        match out.iter_mut().find(|f| f.family == family && f.weight == weight) {
            Some(f) if gdi::face(f.face).size < size => f.face = i,
            Some(_) => {}
            None => out.push(FontInfo { family, weight, face: i }),
        }
        i += 1;
    }
    out.sort_by_key(|f| (f.family, f.weight));
    out
}

pub(super) fn font_info(n: usize) -> FontInfo {
    let mut all = fonts();
    let n = n.min(all.len() - 1);
    all.swap_remove(n)
}

fn family_fonts(family: usize) -> Vec<usize> {
    fonts().iter().enumerate().filter(|(_, f)| f.family == family).map(|(i, _)| i).collect()
}

pub(super) fn ffnt(font: usize) -> &'static Ffnt {
    gdi::face(font_info(font).face)
}

/// Design units per em: 64 for each pixel of the describing size.
pub(super) fn em(f: &Ffnt) -> u32 {
    64 * f.size as u32
}

/// `DWRITE_FONT_METRICS` of a font, in its design units.
pub(super) fn metrics(f: &Ffnt, out: u64) {
    let em = em(f);
    let top = |c: char| f.glyph_index(c).and_then(|i| f.glyph_at(i)).map_or(0, |g| g.top);
    let cap = top('H') * 64;
    let x = top('x') * 64;
    let thickness = (em / 16).max(1) as u16;
    wr16(out, 0, em as u16);
    wr16(out, 2, (f.ascent * 64) as u16);
    wr16(out, 4, (f.descent * 64) as u16);
    wr16(out, 6, ((f.line_height - f.ascent - f.descent) * 64) as i16 as u16);
    wr16(out, 8, cap as u16);
    wr16(out, 10, x as u16);
    wr16(out, 12, (-(f.descent * 32)) as i16 as u16);
    wr16(out, 14, thickness);
    wr16(out, 16, (x / 2) as u16);
    wr16(out, 18, thickness);
}

/// `DWRITE_GLYPH_METRICS` of glyph `g` (0 is the missing glyph).
pub(super) fn glyph_metrics(f: &Ffnt, g: u16) -> [i32; 7] {
    let (asc, desc) = (f.ascent * 64, f.descent * 64);
    let glyph = if g == 0 { None } else { f.glyph_at(g as usize - 1) };
    let Some(gl) = glyph else {
        // The missing glyph: an empty box half an em wide.
        let adv = em(f) as i32 / 2;
        return [0, adv, 0, 0, asc + desc, 0, asc];
    };
    let (left, top, w, h) = (gl.left * 64, gl.top * 64, gl.width * 64, gl.height * 64);
    [
        left,
        gl.advance,
        gl.advance - left - w,
        asc - top,
        asc + desc,
        asc + desc - (asc - top) - h,
        asc,
    ]
}

fn write_glyph_metrics(out: u64, i: usize, m: [i32; 7]) {
    for (k, v) in m.iter().enumerate() {
        dxgi::wr32(out, 28 * i as u64 + 4 * k as u64, *v as u32);
    }
}

/// The font of `family` that best matches a request, as DirectWrite's
/// documentation orders them: the weight nearest in the documented
/// direction (lighter first below 400, heavier first above 500).
pub(super) fn best_match(family: usize, weight: u32) -> usize {
    let all = fonts();
    let rank = |w: u32| -> (u32, u32) {
        if weight > 500 {
            if w >= weight { (0, w - weight) } else { (1, weight - w) }
        } else if weight < 400 {
            if w <= weight { (0, weight - w) } else { (1, w - weight) }
        } else if w >= weight && w <= 500 {
            (0, w - weight)
        } else if w < weight {
            (1, weight - w)
        } else {
            (2, w - weight)
        }
    };
    family_fonts(family).into_iter().min_by_key(|&i| rank(all[i].weight)).unwrap_or(0)
}

pub(super) fn oblique(style: u32) -> u32 {
    if style != 0 { SIMULATION_OBLIQUE } else { 0 }
}

// ---- The factory -----------------------------------------------------------------

pub struct Factory {
    /// Font file loaders the program registered (references).
    loaders: Vec<u64>,
    /// Font collection loaders the program registered (references).
    collection_loaders: Vec<u64>,
}

impl Drop for Factory {
    fn drop(&mut self) {
        for l in self.loaders.drain(..).chain(self.collection_loaders.drain(..)) {
            com::release(l);
        }
    }
}

impl Com for Factory {
    const VTABLES: [*const (); 4] = [
        &FACTORY_VTABLE as *const VTable<40> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FACTORY || super::dwrite3::is_later_factory(iid)).then_some(0)
    }
}

/// `DWriteCreateFactory(type, iid, out)`: shared and isolated factories
/// are the same here. The factory is also an `IDWriteFactory1`, `2` and
/// `3` (`dwrite3`).
extern "win64" fn DWriteCreateFactory(kind: u32, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    if kind > 1 {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(iid) else { return E_POINTER };
    if g != IID_FACTORY && g != IID_IUNKNOWN && !super::dwrite3::is_later_factory(&g) {
        return E_NOINTERFACE;
    }
    let f = make(Factory { loaders: Vec::new(), collection_loaders: Vec::new() });
    let hr = query::<Factory, 0>(f, iid, out);
    release::<Factory, 0>(f);
    hr
}

static FACTORY_VTABLE: VTable<40> = VTable([
    query::<Factory, 0> as *const (),
    dxgi::add_ref::<Factory, 0> as *const (),
    release::<Factory, 0> as *const (),
    f_system_collection as *const (),
    f_custom_collection as *const (),
    f_register_collection_loader as *const (),
    f_unregister_collection_loader as *const (),
    f_file_reference as *const (),
    f_custom_file_reference as *const (),
    f_font_face as *const (),
    f_rendering_params as *const (),
    f_monitor_params as *const (),
    winrun_dw_custom_params as *const (),
    f_register_loader as *const (),
    f_unregister_loader as *const (),
    f_text_format as *const (),
    missing!("IDWriteFactory::CreateTypography"),
    missing!("IDWriteFactory::GetGdiInterop"),
    super::dwlayout::f_text_layout as *const (),
    super::dwlayout::f_gdi_text_layout as *const (),
    missing!("IDWriteFactory::CreateEllipsisTrimmingSign"),
    missing!("IDWriteFactory::CreateTextAnalyzer"),
    super::dwrite3::f_number_substitution as *const (),
    super::dwglyphs::entry(),
    // IDWriteFactory1
    missing!("IDWriteFactory1::GetEudcFontCollection"),
    missing!("IDWriteFactory1::CreateCustomRenderingParams"),
    // IDWriteFactory2
    super::dwrite3::f2_system_fallback as *const (),
    missing!("IDWriteFactory2::CreateFontFallbackBuilder"),
    super::dwrite3::f2_translate_color_run as *const (),
    missing!("IDWriteFactory2::CreateCustomRenderingParams"),
    super::dwglyphs::f2_glyph_run_analysis as *const (),
    // IDWriteFactory3
    super::dwglyphs::f2_glyph_run_analysis as *const (),
    missing!("IDWriteFactory3::CreateCustomRenderingParams"),
    super::dwrite3::f3_face_reference as *const (),
    super::dwrite3::f3_face_reference_path as *const (),
    super::dwrite3::f3_system_font_set as *const (),
    super::dwrite3::f3_set_builder as *const (),
    super::dwrite3::f3_collection_from_set as *const (),
    super::dwrite3::f3_system_collection as *const (),
    missing!("IDWriteFactory3::GetFontDownloadQueue"),
]);

/// The system collection: one object for the process, kept alive by a
/// reference of its own so that every call answers the same pointer.
static COLLECTION: AtomicU64 = AtomicU64::new(0);

pub(super) fn system_collection() -> u64 {
    let mut c = COLLECTION.load(Ordering::Relaxed);
    if c == 0 {
        c = make(Collection { families: None });
        COLLECTION.store(c, Ordering::Relaxed);
    }
    c
}

extern "win64" fn f_system_collection(_this: u64, out: *mut u64, _check: u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let c = system_collection();
        com::add_ref(c);
        put(out, c);
        S_OK
    })
}

/// `CreateFontFileReference(path, writeTime, out)`.
pub(super) extern "win64" fn f_file_reference(
    _this: u64,
    path: *const u16,
    _time: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    let Some(p) = wide_arg(path) else { return E_INVALIDARG };
    guarded(|| {
        if files::stat(&p).is_err() {
            return DWRITE_E_FILENOTFOUND;
        }
        let key: Vec<u8> = p.encode_utf16().flat_map(|u| u.to_le_bytes()).collect();
        put(out, make(FontFile { source: Source::Path(p), key }));
        S_OK
    })
}

/// `CreateCustomFontFileReference(key, size, loader, out)`: the loader
/// must have been registered.
extern "win64" fn f_custom_file_reference(
    this: u64,
    key: *const u8,
    size: u32,
    loader: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if loader == 0 || (key.is_null() && size != 0) {
        return E_INVALIDARG;
    }
    guarded(|| {
        if loader == LOCAL_LOADER_PTR.get() || loader == BUNDLED_LOADER_PTR.get() {
            // Keys of our own loaders.
            return own_key_file(loader, key, size, out);
        }
        if !data::<Factory, 0>(this).loaders.contains(&loader) {
            return E_INVALIDARG;
        }
        // SAFETY: the program passed `size` bytes of key.
        let k = if size == 0 {
            Vec::new()
        } else {
            unsafe { core::slice::from_raw_parts(key, size as usize) }.to_vec()
        };
        com::add_ref(loader);
        put(out, make(FontFile { source: Source::Custom(loader), key: k }));
        S_OK
    })
}

fn own_key_file(loader: u64, key: *const u8, size: u32, out: *mut u64) -> HRESULT {
    // SAFETY: the program passed `size` bytes of key.
    let k = if size == 0 {
        Vec::new()
    } else {
        unsafe { core::slice::from_raw_parts(key, size as usize) }.to_vec()
    };
    let source = if loader == BUNDLED_LOADER_PTR.get() {
        if k.len() != 4 {
            return E_INVALIDARG;
        }
        Source::Bundled(u32::from_le_bytes([k[0], k[1], k[2], k[3]]) as usize)
    } else {
        let units: Vec<u16> = k.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        Source::Path(String::from_utf16_lossy(&units))
    };
    put(out, make(FontFile { source, key: k }));
    S_OK
}

/// `CreateFontFace(type, count, files, index, simulations, out)`: faces of
/// the bundled font files only.
pub(super) extern "win64" fn f_font_face(
    _this: u64,
    _kind: u32,
    count: u32,
    list: *const u64,
    index: u32,
    sims: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if count == 0 || list.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program passed `count` file pointers.
    let first = unsafe { list.read_unaligned() };
    guarded(|| {
        let Some(f) = file_of(first) else { return E_INVALIDARG };
        match f.source {
            Source::Bundled(n) if index == 0 => {
                put(out, make(Face { font: n, sims: sims & 3 }));
                S_OK
            }
            Source::Bundled(_) => E_INVALIDARG,
            _ => match file_bytes(f).and_then(|b| bundled_font_of(&b)) {
                Some(n) if index == 0 => {
                    put(out, make(Face { font: n, sims: sims & 3 }));
                    S_OK
                }
                Some(_) => E_INVALIDARG,
                None => {
                    println!(
                        "winrun: DirectWrite cannot draw outline fonts yet; the font file is not used"
                    );
                    DWRITE_E_FILEFORMAT
                }
            },
        }
    })
}

fn new_params(v: RenderingParams, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| put(out, make(v)));
    S_OK
}

/// The defaults of a FoddiOS screen: grayscale anti-aliasing.
const DEFAULT_PARAMS: RenderingParams =
    RenderingParams { gamma: 1.8, contrast: 0.5, cleartype: 0.0, geometry: 0, mode: 5 };

extern "win64" fn f_rendering_params(_this: u64, out: *mut u64) -> HRESULT {
    new_params(DEFAULT_PARAMS, out)
}

extern "win64" fn f_monitor_params(_this: u64, _monitor: u64, out: *mut u64) -> HRESULT {
    new_params(DEFAULT_PARAMS, out)
}

/// `CreateCustomRenderingParams(gamma, contrast, cleartype, geometry,
/// mode, out)`.
extern "win64" fn f_custom_params(
    _this: u64,
    gamma: u32,
    contrast: u32,
    cleartype: u32,
    geometry: u32,
    mode: u32,
    out: *mut u64,
) -> HRESULT {
    let (g, c, t) = (f32::from_bits(gamma), f32::from_bits(contrast), f32::from_bits(cleartype));
    if !(g > 0.0 && g <= 256.0) || c < 0.0 || !(0.0..=1.0).contains(&t) || geometry > 2 || mode > 6
    {
        if !out.is_null() {
            put(out, 0);
        }
        return E_INVALIDARG;
    }
    new_params(RenderingParams { gamma: g, contrast: c, cleartype: t, geometry, mode }, out)
}

extern "win64" fn f_register_loader(this: u64, loader: u64) -> HRESULT {
    if loader == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = data::<Factory, 0>(this);
        if f.loaders.contains(&loader) || loader == LOCAL_LOADER_PTR.get() {
            return DWRITE_E_ALREADYREGISTERED;
        }
        com::add_ref(loader);
        f.loaders.push(loader);
        S_OK
    })
}

extern "win64" fn f_unregister_loader(this: u64, loader: u64) -> HRESULT {
    guarded(|| {
        let f = data::<Factory, 0>(this);
        let Some(i) = f.loaders.iter().position(|l| *l == loader) else { return E_INVALIDARG };
        f.loaders.remove(i);
        com::release(loader);
        S_OK
    })
}

extern "win64" fn f_register_collection_loader(this: u64, loader: u64) -> HRESULT {
    if loader == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = data::<Factory, 0>(this);
        if f.collection_loaders.contains(&loader) {
            return DWRITE_E_ALREADYREGISTERED;
        }
        com::add_ref(loader);
        f.collection_loaders.push(loader);
        S_OK
    })
}

extern "win64" fn f_unregister_collection_loader(this: u64, loader: u64) -> HRESULT {
    guarded(|| {
        let f = data::<Factory, 0>(this);
        let Some(i) = f.collection_loaders.iter().position(|l| *l == loader) else {
            return E_INVALIDARG;
        };
        f.collection_loaders.remove(i);
        com::release(loader);
        S_OK
    })
}

/// `CreateCustomFontCollection(loader, key, size, out)`: the files the
/// loader's enumerator gives (`CreateEnumeratorFromKey`, then `MoveNext`
/// and `GetCurrentFontFile`). The bundled font files are recognised by
/// their contents, wherever they come from (Chromium's renderers get
/// them as file handles from the browser); other files are skipped, as
/// outline fonts cannot be drawn yet.
extern "win64" fn f_custom_collection(
    this: u64,
    loader: u64,
    key: *const u8,
    size: u32,
    out: *mut u64,
) -> HRESULT {
    type Create = extern "win64" fn(u64, u64, *const u8, u32, *mut u64) -> HRESULT;
    type MoveNext = extern "win64" fn(u64, *mut u32) -> HRESULT;
    type Current = extern "win64" fn(u64, *mut u64) -> HRESULT;
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if loader == 0 || (key.is_null() && size != 0) {
        return E_INVALIDARG;
    }
    guarded(|| {
        if !data::<Factory, 0>(this).collection_loaders.contains(&loader) {
            return E_INVALIDARG;
        }
        // SAFETY: method 3 of an IDWriteFontCollectionLoader is
        // CreateEnumeratorFromKey.
        let create: Create = unsafe { core::mem::transmute(method(loader, 3)) };
        let mut e = 0u64;
        let hr = call_out(|| create(loader, this, key, size, &mut e));
        if hr < 0 {
            return hr;
        }
        if e == 0 {
            return E_FAIL;
        }
        // SAFETY: methods 3 and 4 of an IDWriteFontFileEnumerator.
        let (next, current): (MoveNext, Current) = unsafe {
            (
                core::mem::transmute::<u64, MoveNext>(method(e, 3)),
                core::mem::transmute::<u64, Current>(method(e, 4)),
            )
        };
        let mut families: Vec<(usize, Vec<usize>)> = Vec::new();
        let mut skipped = 0;
        loop {
            let mut has = 0u32;
            if call_out(|| next(e, &mut has)) < 0 || has == 0 {
                break;
            }
            let mut f = 0u64;
            if call_out(|| current(e, &mut f)) < 0 || f == 0 {
                break;
            }
            match file_of(f).and_then(file_bytes).and_then(|b| bundled_font_of(&b)) {
                Some(n) => {
                    let family = font_info(n).family;
                    match families.iter_mut().find(|(fam, _)| *fam == family) {
                        Some((_, fonts)) if !fonts.contains(&n) => fonts.push(n),
                        Some(_) => {}
                        None => families.push((family, vec![n])),
                    }
                }
                None => skipped += 1,
            }
            com::release(f);
        }
        com::release(e);
        if skipped > 0 {
            println!(
                "winrun: DirectWrite cannot draw outline fonts yet; {} font file(s) not used",
                skipped
            );
        }
        for (_, fonts) in families.iter_mut() {
            fonts.sort_unstable();
        }
        put(out, make(Collection { families: Some(families) }));
        S_OK
    })
}

/// `CreateTextFormat(family, collection, weight, style, stretch, size,
/// locale, out)`.
extern "win64" fn f_text_format(
    _this: u64,
    family: *const u16,
    collection: u64,
    weight: u32,
    style: u32,
    stretch: u32,
    size: u32,
    locale: *const u16,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    let size = f32::from_bits(size);
    let (Some(family), Some(locale)) = (wide_arg(family), wide_arg(locale)) else {
        return E_INVALIDARG;
    };
    if size.is_nan()
        || size <= 0.0
        || !(1..=999).contains(&weight)
        || style > 2
        || !(1..=9).contains(&stretch)
    {
        return E_INVALIDARG;
    }
    guarded(|| {
        let collection = if collection == 0 { system_collection() } else { collection };
        com::add_ref(collection);
        put(
            out,
            make(TextFormat {
                family,
                collection,
                weight,
                style,
                stretch,
                size,
                locale,
                alignment: 0,
                paragraph: 0,
                wrapping: 0,
                reading: 0,
                flow: 0,
                tab: 4.0 * size,
                trimming: [0; 3],
                trimming_sign: 0,
                spacing: (0, 0.0, 0.0),
            }),
        );
        S_OK
    })
}

// ---- Localized strings -----------------------------------------------------------

pub struct Strings {
    /// (locale, string) pairs.
    list: Vec<(String, String)>,
}

impl Com for Strings {
    const VTABLES: [*const (); 4] = [
        &STRINGS_VTABLE as *const VTable<9> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_STRINGS).then_some(0)
    }
}

static STRINGS_VTABLE: VTable<9> = VTable([
    query::<Strings, 0> as *const (),
    dxgi::add_ref::<Strings, 0> as *const (),
    release::<Strings, 0> as *const (),
    ls_count as *const (),
    ls_find as *const (),
    ls_locale_len as *const (),
    ls_locale as *const (),
    ls_string_len as *const (),
    ls_string as *const (),
]);

/// One string in US English, as the names of the bundled fonts are.
pub(super) fn english(s: &str, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, make(Strings { list: vec![(String::from("en-us"), String::from(s))] }));
    S_OK
}

fn strings(this: u64) -> &'static Strings {
    data::<Strings, 0>(this)
}

extern "win64" fn ls_count(this: u64) -> u32 {
    guarded(|| strings(this).list.len() as u32)
}

extern "win64" fn ls_find(
    this: u64,
    locale: *const u16,
    index: *mut u32,
    exists: *mut u32,
) -> HRESULT {
    let Some(l) = wide_arg(locale) else { return E_INVALIDARG };
    guarded(|| {
        let at = strings(this).list.iter().position(|(k, _)| k.eq_ignore_ascii_case(&l));
        put_u32(index, at.map_or(u32::MAX, |i| i as u32));
        put_u32(exists, at.is_some() as u32);
        S_OK
    })
}

fn entry(this: u64, i: u32, locale: bool) -> Option<&'static str> {
    strings(this).list.get(i as usize).map(|(k, v)| if locale { k.as_str() } else { v.as_str() })
}

extern "win64" fn ls_locale_len(this: u64, i: u32, out: *mut u32) -> HRESULT {
    guarded(|| match entry(this, i, true) {
        Some(s) => {
            put_u32(out, wide_len(s));
            S_OK
        }
        None => E_INVALIDARG,
    })
}

extern "win64" fn ls_locale(this: u64, i: u32, out: *mut u16, size: u32) -> HRESULT {
    guarded(|| entry(this, i, true).map_or(E_INVALIDARG, |s| put_wide(s, out, size)))
}

extern "win64" fn ls_string_len(this: u64, i: u32, out: *mut u32) -> HRESULT {
    guarded(|| match entry(this, i, false) {
        Some(s) => {
            put_u32(out, wide_len(s));
            S_OK
        }
        None => E_INVALIDARG,
    })
}

extern "win64" fn ls_string(this: u64, i: u32, out: *mut u16, size: u32) -> HRESULT {
    guarded(|| entry(this, i, false).map_or(E_INVALIDARG, |s| put_wide(s, out, size)))
}

// ---- The collection, families and font lists -------------------------------------

/// The system collection (`families` is `None`: every bundled family),
/// or a custom one: the bundled families and fonts its files hold.
pub struct Collection {
    families: Option<Vec<(usize, Vec<usize>)>>,
}

fn collection(this: u64) -> &'static Collection {
    data::<Collection, 0>(this)
}

impl Com for Collection {
    const VTABLES: [*const (); 4] = [
        &COLLECTION_VTABLE as *const VTable<9> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_COLLECTION || *iid == super::dwrite3::IID_COLLECTION1).then_some(0)
    }
}

static COLLECTION_VTABLE: VTable<9> = VTable([
    query::<Collection, 0> as *const (),
    dxgi::add_ref::<Collection, 0> as *const (),
    release::<Collection, 0> as *const (),
    c_family_count as *const (),
    c_family as *const (),
    c_find as *const (),
    c_font_from_face as *const (),
    // IDWriteFontCollection1
    super::dwrite3::c1_font_set as *const (),
    c_family as *const (),
]);

extern "win64" fn c_family_count(this: u64) -> u32 {
    guarded(|| match &collection(this).families {
        None => FAMILY_NAMES.len() as u32,
        Some(f) => f.len() as u32,
    })
}

/// Family `i` of a collection: (bundled family, its fonts).
fn collection_family(this: u64, i: u32) -> Option<(usize, Vec<usize>)> {
    match &collection(this).families {
        None => (i < FAMILY_NAMES.len() as u32).then(|| (i as usize, family_fonts(i as usize))),
        Some(f) => f.get(i as usize).cloned(),
    }
}

pub(super) extern "win64" fn c_family(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| match collection_family(this, i) {
        Some((family, fonts)) => {
            put(out, make(FontList { family: Some(family), fonts, sims: 0 }));
            S_OK
        }
        None => {
            put(out, 0);
            E_INVALIDARG
        }
    })
}

extern "win64" fn c_find(
    this: u64,
    name: *const u16,
    index: *mut u32,
    exists: *mut u32,
) -> HRESULT {
    let Some(n) = wide_arg(name) else { return E_INVALIDARG };
    let at = guarded(|| {
        let family = family_index(&n)?;
        match &collection(this).families {
            None => Some(family),
            Some(f) => f.iter().position(|(fam, _)| *fam == family),
        }
    });
    put_u32(index, at.map_or(u32::MAX, |i| i as u32));
    put_u32(exists, at.is_some() as u32);
    S_OK
}

extern "win64" fn c_font_from_face(_this: u64, face: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    guarded(|| match face_of(face) {
        Some(f) => {
            put(out, make(FontObj { font: f.font, sims: f.sims }));
            S_OK
        }
        None => DWRITE_E_NOFONT,
    })
}

/// A family (with `family` set) or a list of matching fonts; a family is
/// also a font list.
pub struct FontList {
    family: Option<usize>,
    fonts: Vec<usize>,
    sims: u32,
}

impl Com for FontList {
    const VTABLES: [*const (); 4] = [
        &LIST_VTABLE as *const VTable<9> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_FAMILY, IID_FONT_LIST].contains(iid).then_some(0)
    }
}

static LIST_VTABLE: VTable<9> = VTable([
    query::<FontList, 0> as *const (),
    dxgi::add_ref::<FontList, 0> as *const (),
    release::<FontList, 0> as *const (),
    fl_collection as *const (),
    fl_count as *const (),
    fl_font as *const (),
    fm_names as *const (),
    fm_first as *const (),
    fm_matching as *const (),
]);

fn list(this: u64) -> &'static FontList {
    data::<FontList, 0>(this)
}

extern "win64" fn fl_collection(_this: u64, out: *mut u64) -> HRESULT {
    f_system_collection(0, out, 0)
}

extern "win64" fn fl_count(this: u64) -> u32 {
    guarded(|| list(this).fonts.len() as u32)
}

extern "win64" fn fl_font(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let l = list(this);
        match l.fonts.get(i as usize) {
            Some(&font) => {
                put(out, make(FontObj { font, sims: l.sims }));
                S_OK
            }
            None => {
                put(out, 0);
                E_INVALIDARG
            }
        }
    })
}

extern "win64" fn fm_names(this: u64, out: *mut u64) -> HRESULT {
    guarded(|| match list(this).family {
        Some(f) => english(FAMILY_NAMES[f], out),
        None => E_INVALIDARG,
    })
}

/// `GetFirstMatchingFont(weight, stretch, style, out)`: italic and
/// oblique requests get an oblique simulation (no bundled face slants).
extern "win64" fn fm_first(
    this: u64,
    weight: u32,
    _stretch: u32,
    style: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let family = list(this).family.unwrap_or(0);
        put(out, make(FontObj { font: best_match(family, weight), sims: oblique(style) }));
        S_OK
    })
}

/// `GetMatchingFonts(weight, stretch, style, out)`: every font of the
/// family, the best match first.
extern "win64" fn fm_matching(
    this: u64,
    weight: u32,
    _stretch: u32,
    style: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let family = list(this).family.unwrap_or(0);
        let best = best_match(family, weight);
        let mut fonts = vec![best];
        let all = fonts_by_distance(family, weight);
        fonts.extend(all.into_iter().filter(|f| *f != best));
        put(out, make(FontList { family: None, fonts, sims: oblique(style) }));
        S_OK
    })
}

fn fonts_by_distance(family: usize, weight: u32) -> Vec<usize> {
    let all = fonts();
    let mut list = family_fonts(family);
    list.sort_by_key(|&i| all[i].weight.abs_diff(weight));
    list
}

// ---- Fonts ---------------------------------------------------------------------

pub struct FontObj {
    pub(super) font: usize,
    pub(super) sims: u32,
}

impl Com for FontObj {
    const VTABLES: [*const (); 4] = [
        &FONT_VTABLE as *const VTable<14> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FONT).then_some(0)
    }
}

static FONT_VTABLE: VTable<14> = VTable([
    query::<FontObj, 0> as *const (),
    dxgi::add_ref::<FontObj, 0> as *const (),
    release::<FontObj, 0> as *const (),
    fo_family as *const (),
    fo_weight as *const (),
    fo_stretch as *const (),
    fo_style as *const (),
    fo_symbol as *const (),
    fo_face_names as *const (),
    fo_info as *const (),
    fo_sims as *const (),
    fo_metrics as *const (),
    fo_has as *const (),
    fo_face as *const (),
]);

fn font(this: u64) -> &'static FontObj {
    data::<FontObj, 0>(this)
}

extern "win64" fn fo_family(this: u64, out: *mut u64) -> HRESULT {
    let family = guarded(|| font_info(font(this).font).family);
    c_family(guarded(system_collection), family as u32, out)
}

extern "win64" fn fo_weight(this: u64) -> u32 {
    guarded(|| font_info(font(this).font).weight)
}

/// Every bundled font is of normal width (`DWRITE_FONT_STRETCH_NORMAL`).
extern "win64" fn fo_stretch(_this: u64) -> u32 {
    5
}

extern "win64" fn fo_style(this: u64) -> u32 {
    guarded(|| if font(this).sims & SIMULATION_OBLIQUE != 0 { 1 } else { 0 })
}

extern "win64" fn fo_symbol(_this: u64) -> u32 {
    0
}

extern "win64" fn fo_face_names(this: u64, out: *mut u64) -> HRESULT {
    guarded(|| english(style_name(font_info(font(this).font).weight), out))
}

/// `GetInformationalStrings(id, out, exists)`: the names the bundled
/// fonts have (family, subfamily, full and PostScript names), their
/// copyright notice and their licence.
extern "win64" fn fo_info(this: u64, id: u32, out: *mut u64, exists: *mut u32) -> HRESULT {
    if out.is_null() || exists.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let text = info_string(font(this).font, id);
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

/// Informational string `id` of bundled font `n`, if it has one.
pub(super) fn info_string(n: usize, id: u32) -> Option<String> {
    {
        let f = font_info(n);
        let (family, style) = (FAMILY_NAMES[f.family], style_name(f.weight));
        match id {
            11 | 13 => Some(String::from(family)),
            12 | 14 => Some(String::from(style)),
            16 => Some(alloc::format!("{family} {style}")),
            17 => Some(alloc::format!("{}-{style}", family.replace(' ', ""))),
            // The fonts' notice and licence, as assets/fonts/OFL.txt
            // gives them.
            1 => Some(String::from(COPYRIGHT)),
            9 => Some(String::from("SIL Open Font License, Version 1.1")),
            10 => Some(String::from("https://openfontlicense.org")),
            _ => None,
        }
    }
}

extern "win64" fn fo_sims(this: u64) -> u32 {
    guarded(|| font(this).sims)
}

extern "win64" fn fo_metrics(this: u64, out: u64) {
    if out != 0 {
        guarded(|| metrics(ffnt(font(this).font), out));
    }
}

extern "win64" fn fo_has(this: u64, cp: u32, exists: *mut u32) -> HRESULT {
    if exists.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let has = char::from_u32(cp).is_some_and(|c| ffnt(font(this).font).has_glyph(c));
        put_u32(exists, has as u32);
        S_OK
    })
}

extern "win64" fn fo_face(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = font(this);
        put(out, make(Face { font: f.font, sims: f.sims }));
        S_OK
    })
}

// ---- Font faces ------------------------------------------------------------------

pub struct Face {
    pub(super) font: usize,
    pub(super) sims: u32,
}

impl Com for Face {
    const VTABLES: [*const (); 4] = [
        &FACE_VTABLE as *const VTable<49> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FACE || super::dwface::is_later_face(iid)).then_some(0)
    }
}

/// `IDWriteFontFace`, and `IDWriteFontFace1` to `3` after it (`dwface`).
static FACE_VTABLE: VTable<49> = VTable([
    query::<Face, 0> as *const (),
    dxgi::add_ref::<Face, 0> as *const (),
    release::<Face, 0> as *const (),
    ff_type as *const (),
    ff_files as *const (),
    ff_index as *const (),
    ff_sims as *const (),
    fo_symbol as *const (),
    ff_metrics as *const (),
    ff_glyph_count as *const (),
    ff_design_metrics as *const (),
    ff_indices as *const (),
    ff_table as *const (),
    ff_release_table as *const (),
    winrun_dw_glyph_run_outline as *const (),
    winrun_dw_recommended_mode as *const (),
    winrun_dw_gdi_metrics as *const (),
    winrun_dw_gdi_glyph_metrics as *const (),
    // IDWriteFontFace1
    super::dwface::f1_metrics as *const (),
    super::dwface::f1_gdi_metrics as *const (),
    super::dwface::f1_caret as *const (),
    super::dwface::f1_ranges as *const (),
    super::dwface::f1_monospaced as *const (),
    super::dwface::f1_advances as *const (),
    super::dwface::f1_gdi_advances as *const (),
    super::dwface::f1_kerning as *const (),
    super::dwface::no as *const (),
    super::dwface::f1_mode as *const (),
    super::dwface::f1_vertical as *const (),
    super::dwface::no as *const (),
    // IDWriteFontFace2
    super::dwface::no as *const (),
    super::dwface::no as *const (),
    super::dwface::no as *const (),
    super::dwface::f2_palette as *const (),
    super::dwface::f2_mode as *const (),
    // IDWriteFontFace3
    super::dwface::f3_reference as *const (),
    super::dwface::f3_panose as *const (),
    super::dwface::f3_weight as *const (),
    fo_stretch as *const (),
    super::dwface::f3_style as *const (),
    super::dwface::f3_family_names as *const (),
    super::dwface::f3_face_names as *const (),
    super::dwface::f3_info as *const (),
    super::dwface::f3_has as *const (),
    super::dwface::f2_mode as *const (),
    super::dwface::yes as *const (),
    super::dwface::yes as *const (),
    super::dwface::f3_all_local as *const (),
    super::dwface::f3_all_local as *const (),
]);

/// Our font face behind `p`, if it is one.
pub(super) fn face_of(p: u64) -> Option<&'static Face> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == Face::VTABLES[0])
        .then(|| &*data::<Face, 0>(p))
}

pub(super) fn face(this: u64) -> &'static Face {
    data::<Face, 0>(this)
}

extern "win64" fn ff_type(_this: u64) -> u32 {
    FACE_TYPE_BITMAP
}

/// A font file object for bundled font `n` (one reference).
pub(super) fn bundled_file(n: usize) -> u64 {
    make(FontFile { source: Source::Bundled(n), key: (n as u32).to_le_bytes().to_vec() })
}

extern "win64" fn ff_files(this: u64, count: *mut u32, out: *mut u64) -> HRESULT {
    if count.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        if !out.is_null() {
            // SAFETY: the program says how many file pointers fit.
            if unsafe { count.read_unaligned() } < 1 {
                return E_INVALIDARG;
            }
            let n = face(this).font;
            put(
                out,
                make(FontFile {
                    source: Source::Bundled(n),
                    key: (n as u32).to_le_bytes().to_vec(),
                }),
            );
        }
        put_u32(count, 1);
        S_OK
    })
}

extern "win64" fn ff_index(_this: u64) -> u32 {
    0
}

extern "win64" fn ff_sims(this: u64) -> u32 {
    guarded(|| face(this).sims)
}

extern "win64" fn ff_metrics(this: u64, out: u64) {
    if out != 0 {
        guarded(|| metrics(ffnt(face(this).font), out));
    }
}

extern "win64" fn ff_glyph_count(this: u64) -> u16 {
    guarded(|| (ffnt(face(this).font).glyph_count() + 1) as u16)
}

pub(super) fn glyph_list(p: *const u16, n: u32) -> &'static [u16] {
    // SAFETY: the program passed `n` glyph indices.
    unsafe { core::slice::from_raw_parts(p, n as usize) }
}

/// `GetDesignGlyphMetrics(indices, count, out, sideways)`.
extern "win64" fn ff_design_metrics(
    this: u64,
    glyphs: *const u16,
    n: u32,
    out: u64,
    _side: u32,
) -> HRESULT {
    if (glyphs.is_null() || out == 0) && n != 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = ffnt(face(this).font);
        let count = f.glyph_count() + 1;
        let list = glyph_list(glyphs, n);
        if list.iter().any(|g| *g as usize >= count) {
            return E_INVALIDARG;
        }
        for (i, g) in list.iter().enumerate() {
            write_glyph_metrics(out, i, glyph_metrics(f, *g));
        }
        S_OK
    })
}

/// `GetGlyphIndices(codepoints, count, out)`: 0 for characters the face
/// lacks.
extern "win64" fn ff_indices(this: u64, cps: *const u32, n: u32, out: *mut u16) -> HRESULT {
    if (cps.is_null() || out.is_null()) && n != 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = ffnt(face(this).font);
        for i in 0..n as usize {
            // SAFETY: the program passed `n` code points and room for `n`
            // indices.
            let cp = unsafe { cps.add(i).read_unaligned() };
            let g = char::from_u32(cp).and_then(|c| f.glyph_index(c)).map_or(0, |g| g as u16 + 1);
            // SAFETY: as above.
            unsafe { out.add(i).write_unaligned(g) };
        }
        S_OK
    })
}

/// `TryGetFontTable(tag, data, size, context, exists)`: the tables made
/// for the bitmap faces (`dwtables`); the context is the table's memory,
/// which `ReleaseFontTable` frees.
extern "win64" fn ff_table(
    this: u64,
    tag: u32,
    table: *mut u64,
    size: *mut u32,
    context: *mut u64,
    exists: *mut u32,
) -> HRESULT {
    if table.is_null() || size.is_null() || context.is_null() || exists.is_null() {
        return E_INVALIDARG;
    }
    match guarded(|| super::dwtables::table(face(this).font, tag).map(alloc::boxed::Box::new)) {
        Some(t) => {
            put(table, t.as_ptr() as u64);
            put_u32(size, t.len() as u32);
            put(context, alloc::boxed::Box::into_raw(t) as u64);
            put_u32(exists, 1);
        }
        None => {
            put(table, 0);
            put_u32(size, 0);
            put(context, 0);
            put_u32(exists, 0);
        }
    }
    S_OK
}

extern "win64" fn ff_release_table(_this: u64, context: u64) {
    if context != 0 {
        // SAFETY: the context `ff_table` gave: a table it boxed.
        guarded(|| drop(unsafe { alloc::boxed::Box::from_raw(context as *mut Vec<u8>) }));
    }
}

/// `GetRecommendedRenderingMode(emSize, pixelsPerDip, measuring, params,
/// out)`: the program's choice if it gave one, else symmetric natural
/// (grayscale anti-aliasing, the bitmaps' own).
extern "win64" fn ff_recommended_mode(
    _this: u64,
    _em: u32,
    _ppd: u32,
    _measuring: u32,
    params: u64,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mode = guarded(|| params_of(params).map_or(5, |p| p.mode));
    put_u32(out, if mode == 0 { 5 } else { mode });
    S_OK
}

/// Rounds a length in design units to whole pixels at `ppem` pixels per
/// em, back in design units.
fn snap(v: i32, em: u32, ppem: f32) -> i32 {
    if ppem <= 0.0 {
        return v;
    }
    let px = v as f32 * ppem / em as f32;
    let px = if px >= 0.0 { (px + 0.5) as i32 } else { -((-px + 0.5) as i32) };
    (px as f32 * em as f32 / ppem) as i32
}

/// `GetGdiCompatibleMetrics(emSize, pixelsPerDip, transform, out)`: the
/// design metrics with the vertical ones rounded to whole pixels.
extern "win64" fn ff_gdi_metrics(this: u64, em_size: u32, ppd: u32, _m: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    let ppem = f32::from_bits(em_size) * f32::from_bits(ppd);
    guarded(|| {
        let f = ffnt(face(this).font);
        metrics(f, out);
        let em = em(f);
        for off in [2, 4, 6, 8, 10] {
            // SAFETY: the metrics structure just written.
            let v = unsafe { ((out + off) as *const i16).read_unaligned() } as i32;
            let v = if off == 6 { v } else { v as u16 as i32 };
            wr16(out, off, snap(v, em, ppem) as u16);
        }
        S_OK
    })
}

/// `GetGdiCompatibleGlyphMetrics(emSize, pixelsPerDip, transform, natural,
/// indices, count, out, sideways)`: advances rounded to whole pixels.
extern "win64" fn ff_gdi_glyph_metrics(
    this: u64,
    em_size: u32,
    ppd: u32,
    _m: u64,
    _natural: u32,
    glyphs: *const u16,
    n: u32,
    out: u64,
    _side: u32,
) -> HRESULT {
    if (glyphs.is_null() || out == 0) && n != 0 {
        return E_INVALIDARG;
    }
    let ppem = f32::from_bits(em_size) * f32::from_bits(ppd);
    guarded(|| {
        let f = ffnt(face(this).font);
        let em = em(f);
        let count = f.glyph_count() + 1;
        let list = glyph_list(glyphs, n);
        if list.iter().any(|g| *g as usize >= count) {
            return E_INVALIDARG;
        }
        for (i, g) in list.iter().enumerate() {
            let mut m = glyph_metrics(f, *g);
            let adv = snap(m[1], em, ppem);
            m[2] += adv - m[1];
            m[1] = adv;
            write_glyph_metrics(out, i, m);
        }
        S_OK
    })
}

// ---- Font files, loaders and streams --------------------------------------------

pub(super) enum Source {
    /// A bundled font, by number.
    Bundled(usize),
    /// A file by path (the local loader's).
    Path(String),
    /// A key of the program's loader (a reference).
    Custom(u64),
}

pub struct FontFile {
    pub(super) source: Source,
    pub(super) key: Vec<u8>,
}

impl Drop for FontFile {
    fn drop(&mut self) {
        if let Source::Custom(l) = self.source {
            com::release(l);
        }
    }
}

impl Com for FontFile {
    const VTABLES: [*const (); 4] = [
        &FILE_VTABLE as *const VTable<6> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FILE).then_some(0)
    }
}

static FILE_VTABLE: VTable<6> = VTable([
    query::<FontFile, 0> as *const (),
    dxgi::add_ref::<FontFile, 0> as *const (),
    release::<FontFile, 0> as *const (),
    file_key as *const (),
    file_loader as *const (),
    file_analyze as *const (),
]);

pub(super) fn file_of(p: u64) -> Option<&'static FontFile> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == FontFile::VTABLES[0])
        .then(|| &*data::<FontFile, 0>(p))
}

fn file(this: u64) -> &'static FontFile {
    data::<FontFile, 0>(this)
}

extern "win64" fn file_key(this: u64, key: *mut u64, size: *mut u32) -> HRESULT {
    if key.is_null() || size.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let k = &file(this).key;
        put(key, k.as_ptr() as u64);
        put_u32(size, k.len() as u32);
        S_OK
    })
}

extern "win64" fn file_loader(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let l = match file(this).source {
            Source::Bundled(_) => BUNDLED_LOADER_PTR.get(),
            Source::Path(_) => LOCAL_LOADER_PTR.get(),
            Source::Custom(l) => l,
        };
        com::add_ref(l);
        put(out, l);
        S_OK
    })
}

/// What the first bytes of a font file say: (supported, file type, face
/// type, faces), from the OpenType specification's file headers.
fn analyze_bytes(b: &[u8]) -> (bool, u32, u32, u32) {
    if b.len() < 12 {
        return (false, 0, 6, 0);
    }
    let tag = u32::from_be_bytes([b[0], b[1], b[2], b[3]]);
    match tag {
        // 'true' and 0x00010000: TrueType outlines.
        0x0001_0000 | 0x7472_7565 => (true, 2, 1, 1),
        // 'OTTO': CFF outlines.
        0x4f54_544f => (true, 1, 0, 1),
        // 'ttcf': a collection.
        0x7474_6366 => (true, 3, 2, u32::from_be_bytes([b[8], b[9], b[10], b[11]])),
        // 'FFNT': a bundled bitmap face.
        0x4646_4e54 => (true, FILE_TYPE_BITMAP, FACE_TYPE_BITMAP, 1),
        _ => (false, 0, 6, 0),
    }
}

/// The first bytes of a program's font file, through its loader and
/// stream (`CreateStreamFromKey`, `GetFileSize`, `ReadFileFragment`).
fn custom_head(loader: u64, key: &[u8]) -> Option<Vec<u8>> {
    custom_bytes(loader, key, 12)
}

/// The bundled font whose file holds exactly `b`.
fn bundled_font_of(b: &[u8]) -> Option<usize> {
    if !b.starts_with(b"FFNT") {
        return None;
    }
    (0..font_count()).find(|&n| gdi::face_data(font_info(n).face) == b)
}

/// The whole contents of a font file that is not a bundled one (at most
/// 1 MiB: the bundled faces are far smaller).
fn file_bytes(f: &FontFile) -> Option<Vec<u8>> {
    match &f.source {
        Source::Bundled(n) => Some(gdi::face_data(font_info(*n).face).to_vec()),
        Source::Path(p) => files::read_all(p).ok().filter(|b| b.len() <= 1 << 20),
        Source::Custom(l) => custom_bytes(*l, &f.key, 1 << 20),
    }
}

/// The first `max` bytes of a program's font file, through its loader
/// and stream.
fn custom_bytes(loader: u64, key: &[u8], max: u64) -> Option<Vec<u8>> {
    type Create = extern "win64" fn(u64, *const u8, u32, *mut u64) -> HRESULT;
    type Read = extern "win64" fn(u64, *mut u64, u64, u64, *mut u64) -> HRESULT;
    type ReleaseFragment = extern "win64" fn(u64, u64);
    type Size = extern "win64" fn(u64, *mut u64) -> HRESULT;
    // SAFETY: method 3 of an IDWriteFontFileLoader is CreateStreamFromKey.
    let create: Create = unsafe { core::mem::transmute(method(loader, 3)) };
    let mut stream = 0u64;
    if call_out(|| create(loader, key.as_ptr(), key.len() as u32, &mut stream)) < 0 || stream == 0 {
        return None;
    }
    // SAFETY: methods 3 to 5 of an IDWriteFontFileStream.
    let (read, release_fragment, size): (Read, ReleaseFragment, Size) = unsafe {
        (
            core::mem::transmute::<u64, Read>(method(stream, 3)),
            core::mem::transmute::<u64, ReleaseFragment>(method(stream, 4)),
            core::mem::transmute::<u64, Size>(method(stream, 5)),
        )
    };
    let mut total = 0u64;
    let mut out = None;
    if call_out(|| size(stream, &mut total)) >= 0 {
        let n = total.min(max);
        let (mut start, mut context) = (0u64, 0u64);
        if call_out(|| read(stream, &mut start, 0, n, &mut context)) >= 0 && start != 0 {
            // SAFETY: the stream gave `n` readable bytes at `start`.
            out = Some(
                unsafe { core::slice::from_raw_parts(start as *const u8, n as usize) }.to_vec(),
            );
            call_out(|| release_fragment(stream, context));
        }
    }
    com::release(stream);
    out
}

/// `Analyze(supported, fileType, faceType, faces)`.
extern "win64" fn file_analyze(
    this: u64,
    supported: *mut u32,
    file_type: *mut u32,
    face_type: *mut u32,
    faces: *mut u32,
) -> HRESULT {
    if supported.is_null() || file_type.is_null() || faces.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let r = match &file(this).source {
            Source::Bundled(_) => (true, FILE_TYPE_BITMAP, FACE_TYPE_BITMAP, 1),
            Source::Path(p) => match files::read_all(p) {
                Ok(b) => analyze_bytes(&b),
                Err(_) => return DWRITE_E_FILENOTFOUND,
            },
            Source::Custom(l) => match custom_head(*l, &file(this).key) {
                Some(b) => analyze_bytes(&b),
                None => return E_FAIL,
            },
        };
        put_u32(supported, r.0 as u32);
        put_u32(file_type, r.1);
        put_u32(face_type, r.2);
        put_u32(faces, r.3);
        S_OK
    })
}

/// FoddiOS's two loaders: the bundled fonts' (keys are font numbers) and
/// the local file loader (keys are UTF-16 paths). Each is one object.
pub struct Loader {
    local: bool,
}

impl Com for Loader {
    const VTABLES: [*const (); 4] = [
        &LOADER_VTABLE as *const VTable<7> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_FILE_LOADER, IID_LOCAL_LOADER].contains(iid).then_some(0)
    }
}

static LOADER_VTABLE: VTable<7> = VTable([
    query::<Loader, 0> as *const (),
    dxgi::add_ref::<Loader, 0> as *const (),
    release::<Loader, 0> as *const (),
    ld_stream as *const (),
    ld_path_len as *const (),
    ld_path as *const (),
    ld_time as *const (),
]);

/// A loader made on first use and kept for the process.
struct LoaderPtr(AtomicU64, bool);

impl LoaderPtr {
    fn get(&self) -> u64 {
        let mut p = self.0.load(Ordering::Relaxed);
        if p == 0 {
            p = make(Loader { local: self.1 });
            self.0.store(p, Ordering::Relaxed);
        }
        p
    }
}

static BUNDLED_LOADER_PTR: LoaderPtr = LoaderPtr(AtomicU64::new(0), false);
static LOCAL_LOADER_PTR: LoaderPtr = LoaderPtr(AtomicU64::new(0), true);

fn key_bytes(key: *const u8, size: u32) -> &'static [u8] {
    if key.is_null() || size == 0 {
        return &[];
    }
    // SAFETY: the program passed `size` bytes of key.
    unsafe { core::slice::from_raw_parts(key, size as usize) }
}

fn key_path(key: *const u8, size: u32) -> String {
    let units: Vec<u16> =
        key_bytes(key, size).chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    String::from_utf16_lossy(&units)
}

extern "win64" fn ld_stream(this: u64, key: *const u8, size: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    guarded(|| {
        let bytes: Vec<u8> = if data::<Loader, 0>(this).local {
            match files::read_all(&key_path(key, size)) {
                Ok(b) => b,
                Err(_) => return DWRITE_E_FILENOTFOUND,
            }
        } else {
            let k = key_bytes(key, size);
            if k.len() != 4 {
                return E_INVALIDARG;
            }
            let n = u32::from_le_bytes([k[0], k[1], k[2], k[3]]) as usize;
            gdi::face_data(font_info(n).face).to_vec()
        };
        put(out, make(Stream { bytes }));
        S_OK
    })
}

/// The path of a key: the local loader's keys are paths; the bundled
/// loader's are font numbers, whose files the boot image carries.
fn loader_path(this: u64, key: *const u8, size: u32) -> Option<String> {
    if data::<Loader, 0>(this).local {
        return Some(key_path(key, size));
    }
    let k = key_bytes(key, size);
    let n = u32::from_le_bytes(k.try_into().ok()?) as usize;
    (n < font_count())
        .then(|| alloc::format!("Z:\\boot\\{}.ffnt", gdi::face_name(font_info(n).face)))
}

extern "win64" fn ld_path_len(this: u64, key: *const u8, size: u32, out: *mut u32) -> HRESULT {
    guarded(|| match loader_path(this, key, size) {
        Some(p) => {
            put_u32(out, wide_len(&p));
            S_OK
        }
        None => E_INVALIDARG,
    })
}

extern "win64" fn ld_path(
    this: u64,
    key: *const u8,
    size: u32,
    out: *mut u16,
    len: u32,
) -> HRESULT {
    guarded(|| match loader_path(this, key, size) {
        Some(p) => put_wide(&p, out, len),
        None => E_INVALIDARG,
    })
}

/// `GetLastWriteTimeFromKey`: FoddiOS keeps no write times FAT gives to
/// programs here; the time is zero.
extern "win64" fn ld_time(_this: u64, _key: *const u8, _size: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    S_OK
}

pub struct Stream {
    bytes: Vec<u8>,
}

impl Com for Stream {
    const VTABLES: [*const (); 4] = [
        &STREAM_VTABLE as *const VTable<7> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FILE_STREAM).then_some(0)
    }
}

static STREAM_VTABLE: VTable<7> = VTable([
    query::<Stream, 0> as *const (),
    dxgi::add_ref::<Stream, 0> as *const (),
    release::<Stream, 0> as *const (),
    st_read as *const (),
    st_release as *const (),
    st_size as *const (),
    st_time as *const (),
]);

extern "win64" fn st_read(
    this: u64,
    start: *mut u64,
    offset: u64,
    size: u64,
    context: *mut u64,
) -> HRESULT {
    if start.is_null() || context.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let b = &data::<Stream, 0>(this).bytes;
        put(context, 0);
        match offset.checked_add(size) {
            Some(end) if end <= b.len() as u64 => {
                put(start, b.as_ptr() as u64 + offset);
                S_OK
            }
            _ => {
                put(start, 0);
                E_FAIL
            }
        }
    })
}

extern "win64" fn st_release(_this: u64, _context: u64) {}

extern "win64" fn st_size(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| put(out, data::<Stream, 0>(this).bytes.len() as u64));
    S_OK
}

extern "win64" fn st_time(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    S_OK
}

// ---- Rendering parameters --------------------------------------------------------

#[derive(Clone, Copy)]
pub struct RenderingParams {
    gamma: f32,
    contrast: f32,
    cleartype: f32,
    geometry: u32,
    pub(super) mode: u32,
}

impl Com for RenderingParams {
    const VTABLES: [*const (); 4] = [
        &PARAMS_VTABLE as *const VTable<8> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_RENDERING_PARAMS).then_some(0)
    }
}

static PARAMS_VTABLE: VTable<8> = VTable([
    query::<RenderingParams, 0> as *const (),
    dxgi::add_ref::<RenderingParams, 0> as *const (),
    release::<RenderingParams, 0> as *const (),
    winrun_dw_gamma as *const (),
    winrun_dw_contrast as *const (),
    winrun_dw_cleartype as *const (),
    rp_geometry as *const (),
    rp_mode as *const (),
]);

pub(super) fn params_of(p: u64) -> Option<RenderingParams> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == RenderingParams::VTABLES[0])
        .then(|| *data::<RenderingParams, 0>(p))
}

fn params(this: u64) -> RenderingParams {
    *data::<RenderingParams, 0>(this)
}

extern "win64" fn rp_gamma(this: u64) -> u32 {
    guarded(|| params(this).gamma.to_bits())
}

extern "win64" fn rp_contrast(this: u64) -> u32 {
    guarded(|| params(this).contrast.to_bits())
}

extern "win64" fn rp_cleartype(this: u64) -> u32 {
    guarded(|| params(this).cleartype.to_bits())
}

extern "win64" fn rp_geometry(this: u64) -> u32 {
    guarded(|| params(this).geometry)
}

extern "win64" fn rp_mode(this: u64) -> u32 {
    guarded(|| params(this).mode)
}

// ---- Text formats ----------------------------------------------------------------

pub struct TextFormat {
    pub(super) family: String,
    /// The font collection (a reference).
    pub(super) collection: u64,
    pub(super) weight: u32,
    pub(super) style: u32,
    pub(super) stretch: u32,
    pub(super) size: f32,
    pub(super) locale: String,
    pub(super) alignment: u32,
    pub(super) paragraph: u32,
    pub(super) wrapping: u32,
    pub(super) reading: u32,
    pub(super) flow: u32,
    pub(super) tab: f32,
    /// `DWRITE_TRIMMING`: granularity, delimiter, delimiter count.
    pub(super) trimming: [u32; 3],
    /// The trimming sign (a reference, or 0).
    pub(super) trimming_sign: u64,
    /// The line spacing method, spacing and baseline.
    pub(super) spacing: (u32, f32, f32),
}

impl Drop for TextFormat {
    fn drop(&mut self) {
        com::release(self.collection);
        if self.trimming_sign != 0 {
            com::release(self.trimming_sign);
        }
    }
}

impl Com for TextFormat {
    const VTABLES: [*const (); 4] = [
        &FORMAT_VTABLE as *const VTable<28> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_TEXT_FORMAT).then_some(0)
    }
}

static FORMAT_VTABLE: VTable<28> = VTable([
    query::<TextFormat, 0> as *const (),
    dxgi::add_ref::<TextFormat, 0> as *const (),
    release::<TextFormat, 0> as *const (),
    tf_set_alignment as *const (),
    tf_set_paragraph as *const (),
    tf_set_wrapping as *const (),
    tf_set_reading as *const (),
    tf_set_flow as *const (),
    winrun_dw_set_tab_stop as *const (),
    tf_set_trimming as *const (),
    winrun_dw_set_line_spacing as *const (),
    tf_alignment as *const (),
    tf_paragraph as *const (),
    tf_wrapping as *const (),
    tf_reading as *const (),
    tf_flow as *const (),
    winrun_dw_tab_stop as *const (),
    tf_trimming as *const (),
    tf_line_spacing as *const (),
    tf_collection as *const (),
    tf_family_len as *const (),
    tf_family as *const (),
    tf_weight as *const (),
    tf_style as *const (),
    tf_stretch as *const (),
    winrun_dw_font_size as *const (),
    tf_locale_len as *const (),
    tf_locale as *const (),
]);

/// The format of a text format or of a text layout (whose paragraph
/// properties are a format of its own).
fn format(this: u64) -> &'static mut TextFormat {
    // SAFETY: an interface pointer: its first word is its vtable.
    if unsafe { *(this as *const *const ()) } == super::dwlayout::TextLayout::VTABLES[0] {
        &mut data::<super::dwlayout::TextLayout, 0>(this).fmt
    } else {
        data::<TextFormat, 0>(this)
    }
}

/// Sets a field if `v` is at most `max` (the values each enumeration has
/// in DirectWrite 1.0 and its later additions).
fn set_enum(this: u64, v: u32, max: u32, field: fn(&mut TextFormat) -> &mut u32) -> HRESULT {
    if v > max {
        return E_INVALIDARG;
    }
    guarded(|| *field(format(this)) = v);
    S_OK
}

pub(super) extern "win64" fn tf_set_alignment(this: u64, v: u32) -> HRESULT {
    set_enum(this, v, 3, |f| &mut f.alignment)
}

pub(super) extern "win64" fn tf_set_paragraph(this: u64, v: u32) -> HRESULT {
    set_enum(this, v, 2, |f| &mut f.paragraph)
}

pub(super) extern "win64" fn tf_set_wrapping(this: u64, v: u32) -> HRESULT {
    set_enum(this, v, 4, |f| &mut f.wrapping)
}

pub(super) extern "win64" fn tf_set_reading(this: u64, v: u32) -> HRESULT {
    set_enum(this, v, 3, |f| &mut f.reading)
}

pub(super) extern "win64" fn tf_set_flow(this: u64, v: u32) -> HRESULT {
    set_enum(this, v, 3, |f| &mut f.flow)
}

pub(super) extern "win64" fn tf_set_tab_stop(this: u64, v: u32) -> HRESULT {
    let v = f32::from_bits(v);
    if v.is_nan() || v <= 0.0 {
        return E_INVALIDARG;
    }
    guarded(|| format(this).tab = v);
    S_OK
}

pub(super) extern "win64" fn tf_set_trimming(this: u64, t: u64, sign: u64) -> HRESULT {
    if t == 0 {
        return E_INVALIDARG;
    }
    let v = [dxgi::rd32(t, 0), dxgi::rd32(t, 4), dxgi::rd32(t, 8)];
    if v[0] > 2 {
        return E_INVALIDARG;
    }
    guarded(|| {
        if sign != 0 {
            com::add_ref(sign);
        }
        let f = format(this);
        f.trimming = v;
        let old = core::mem::replace(&mut f.trimming_sign, sign);
        if old != 0 {
            com::release(old);
        }
        S_OK
    })
}

pub(super) extern "win64" fn tf_set_line_spacing(
    this: u64,
    method: u32,
    spacing: u32,
    baseline: u32,
) -> HRESULT {
    let (s, b) = (f32::from_bits(spacing), f32::from_bits(baseline));
    if method > 2 || (method == 1 && (s.is_nan() || s <= 0.0)) || s < 0.0 || b.is_nan() {
        return E_INVALIDARG;
    }
    guarded(|| format(this).spacing = (method, s, b));
    S_OK
}

pub(super) extern "win64" fn tf_alignment(this: u64) -> u32 {
    guarded(|| format(this).alignment)
}

pub(super) extern "win64" fn tf_paragraph(this: u64) -> u32 {
    guarded(|| format(this).paragraph)
}

pub(super) extern "win64" fn tf_wrapping(this: u64) -> u32 {
    guarded(|| format(this).wrapping)
}

pub(super) extern "win64" fn tf_reading(this: u64) -> u32 {
    guarded(|| format(this).reading)
}

pub(super) extern "win64" fn tf_flow(this: u64) -> u32 {
    guarded(|| format(this).flow)
}

pub(super) extern "win64" fn tf_tab_stop(this: u64) -> u32 {
    guarded(|| format(this).tab.to_bits())
}

pub(super) extern "win64" fn tf_trimming(this: u64, t: u64, sign: *mut u64) -> HRESULT {
    if t == 0 || sign.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let f = format(this);
        for (i, v) in f.trimming.iter().enumerate() {
            dxgi::wr32(t, 4 * i as u64, *v);
        }
        if f.trimming_sign != 0 {
            com::add_ref(f.trimming_sign);
        }
        put(sign, f.trimming_sign);
        S_OK
    })
}

pub(super) extern "win64" fn tf_line_spacing(
    this: u64,
    method: *mut u32,
    spacing: *mut u32,
    baseline: *mut u32,
) -> HRESULT {
    if method.is_null() || spacing.is_null() || baseline.is_null() {
        return E_INVALIDARG;
    }
    let (m, s, b) = guarded(|| format(this).spacing);
    put_u32(method, m);
    put_u32(spacing, s.to_bits());
    put_u32(baseline, b.to_bits());
    S_OK
}

pub(super) extern "win64" fn tf_collection(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let c = format(this).collection;
        com::add_ref(c);
        put(out, c);
        S_OK
    })
}

pub(super) extern "win64" fn tf_family_len(this: u64) -> u32 {
    guarded(|| wide_len(&format(this).family))
}

pub(super) extern "win64" fn tf_family(this: u64, out: *mut u16, size: u32) -> HRESULT {
    guarded(|| put_wide(&format(this).family, out, size))
}

pub(super) extern "win64" fn tf_weight(this: u64) -> u32 {
    guarded(|| format(this).weight)
}

pub(super) extern "win64" fn tf_style(this: u64) -> u32 {
    guarded(|| format(this).style)
}

pub(super) extern "win64" fn tf_stretch(this: u64) -> u32 {
    guarded(|| format(this).stretch)
}

pub(super) extern "win64" fn tf_font_size(this: u64) -> u32 {
    guarded(|| format(this).size.to_bits())
}

pub(super) extern "win64" fn tf_locale_len(this: u64) -> u32 {
    guarded(|| wide_len(&format(this).locale))
}

pub(super) extern "win64" fn tf_locale(this: u64, out: *mut u16, size: u32) -> HRESULT {
    guarded(|| put_wide(&format(this).locale, out, size))
}
