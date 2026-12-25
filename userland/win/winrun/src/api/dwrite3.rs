//! DirectWrite, the later factory interfaces: `IDWriteFactory1`, `2` and
//! `3` on the same factory object, font sets and their builder, font face
//! references, the system font fallback and `IDWriteFontCollection1`
//! (ADR-0133), written from Microsoft's public documentation of these
//! interfaces; the interface identifiers and method order were checked
//! against the MinGW-w64 headers.
//!
//! The system font set holds the bundled fonts (see `dwrite`), in the
//! order of the system collection. A set may also hold references to font
//! files the program names, but collections are only made of the bundled
//! fonts: FoddiOS has no outline rasterizer yet, so a font file cannot
//! become a face (`CreateFontFace` answers `DWRITE_E_FILEFORMAT`). The
//! fallback maps every character to the bundled family closest to the
//! one asked for.

use super::com::{self, E_INVALIDARG, E_POINTER, Guid, HRESULT, S_OK, VTable, guarded, wide_arg};
use super::dwrite::{self, FontObj, Source};
use super::dxgi::{self, Com, data, make, missing, put, query, release};
use alloc::vec::Vec;

/// Writes `v` through a pointer the program passed, unless it is null.
fn put32<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for the value.
        unsafe { out.write_unaligned(v) };
    }
}

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

const IID_FACTORY1: Guid =
    guid(0x30572f99, 0xdac6, 0x41db, [0xa1, 0x6e, 0x04, 0x86, 0x30, 0x7e, 0x60, 0x6a]);
const IID_FACTORY2: Guid =
    guid(0x0439fc60, 0xca44, 0x4994, [0x8d, 0xee, 0x3a, 0x9a, 0xf7, 0xb7, 0x32, 0xec]);
const IID_FACTORY3: Guid =
    guid(0x9a1b41c3, 0xd3bb, 0x466a, [0x87, 0xfc, 0xfe, 0x67, 0x55, 0x6a, 0x3b, 0x65]);
const IID_FONT_SET: Guid =
    guid(0x53585141, 0xd9f8, 0x4095, [0x83, 0x21, 0xd7, 0x3c, 0xf6, 0xbd, 0x11, 0x6b]);
const IID_SET_BUILDER: Guid =
    guid(0x2f642afe, 0x9c68, 0x4f40, [0xb8, 0xbe, 0x45, 0x74, 0x01, 0xaf, 0xcb, 0x3d]);
const IID_FACE_REFERENCE: Guid =
    guid(0x5e7fa7ca, 0xdde3, 0x424c, [0x89, 0xf0, 0x9f, 0xcd, 0x6f, 0xed, 0x58, 0xcd]);
const IID_FALLBACK: Guid =
    guid(0xefa008f9, 0xf7a1, 0x48bf, [0xb0, 0x5c, 0xf2, 0x24, 0x71, 0x3c, 0xc0, 0xff]);
pub(super) const IID_COLLECTION1: Guid =
    guid(0x53585141, 0xd9f8, 0x4095, [0x83, 0x21, 0xd7, 0x3c, 0xf6, 0xbd, 0x11, 0x6c]);

const DWRITE_E_NOCOLOR: HRESULT = 0x8898_500c_u32 as i32;

/// `IDWriteFactory1` to `3`, which the factory also is.
pub(super) fn is_later_factory(iid: &Guid) -> bool {
    *iid == IID_FACTORY1 || *iid == IID_FACTORY2 || *iid == IID_FACTORY3
}

// ---- Font face references ----------------------------------------------------------

/// A font face in a font file: the file (one reference), the face's index
/// in it and its simulations.
pub struct FaceRef {
    file: u64,
    index: u32,
    sims: u32,
}

impl Drop for FaceRef {
    fn drop(&mut self) {
        com::release(self.file);
    }
}

impl Clone for FaceRef {
    fn clone(&self) -> FaceRef {
        com::add_ref(self.file);
        FaceRef { file: self.file, index: self.index, sims: self.sims }
    }
}

impl FaceRef {
    /// A reference to bundled font `n` with simulations `sims`.
    pub(super) fn bundled_font(n: usize, sims: u32) -> FaceRef {
        FaceRef { file: dwrite::bundled_file(n), index: 0, sims: sims & 3 }
    }

    fn same(&self, o: &FaceRef) -> bool {
        let key = |f: u64| dwrite::file_of(f).map(|x| x.key.clone());
        self.index == o.index && self.sims == o.sims && key(self.file) == key(o.file)
    }

    /// The bundled font it stands for.
    fn bundled(&self) -> Option<usize> {
        match dwrite::file_of(self.file)?.source {
            Source::Bundled(n) if self.index == 0 => Some(n),
            _ => None,
        }
    }
}

impl Com for FaceRef {
    const VTABLES: [*const (); 4] = [
        &REF_VTABLE as *const VTable<17> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FACE_REFERENCE).then_some(0)
    }
}

static REF_VTABLE: VTable<17> = VTable([
    query::<FaceRef, 0> as *const (),
    dxgi::add_ref::<FaceRef, 0> as *const (),
    release::<FaceRef, 0> as *const (),
    r_face as *const (),
    r_face_sims as *const (),
    r_equals as *const (),
    r_index as *const (),
    r_sims as *const (),
    r_file as *const (),
    r_local_size as *const (),
    r_local_size as *const (),
    r_file_time as *const (),
    r_locality as *const (),
    missing!("IDWriteFontFaceReference::EnqueueFontDownloadRequest"),
    missing!("IDWriteFontFaceReference::EnqueueCharacterDownloadRequest"),
    missing!("IDWriteFontFaceReference::EnqueueGlyphDownloadRequest"),
    missing!("IDWriteFontFaceReference::EnqueueFileFragmentDownloadRequest"),
]);

fn face_ref(this: u64) -> &'static FaceRef {
    data::<FaceRef, 0>(this)
}

/// The object behind an interface pointer of type `T` made here.
fn of<T: Com>(p: u64) -> Option<&'static T> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == T::VTABLES[0]).then(|| &*data::<T, 0>(p))
}

pub(super) fn face_ref_of(p: u64) -> Option<&'static FaceRef> {
    of::<FaceRef>(p)
}

fn create_face(r: &FaceRef, sims: u32, out: *mut u64) -> HRESULT {
    let file = r.file;
    dwrite::f_font_face(0, 0, 1, &file, r.index, sims, out)
}

extern "win64" fn r_face(this: u64, out: *mut u64) -> HRESULT {
    guarded(|| {
        let r = face_ref(this);
        create_face(r, r.sims, out)
    })
}

extern "win64" fn r_face_sims(this: u64, sims: u32, out: *mut u64) -> HRESULT {
    guarded(|| create_face(face_ref(this), sims, out))
}

extern "win64" fn r_equals(this: u64, other: u64) -> i32 {
    guarded(|| face_ref_of(other).is_some_and(|o| face_ref(this).same(o)) as i32)
}

extern "win64" fn r_index(this: u64) -> u32 {
    face_ref(this).index
}

extern "win64" fn r_sims(this: u64) -> u32 {
    face_ref(this).sims
}

extern "win64" fn r_file(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let f = face_ref(this).file;
        com::add_ref(f);
        put(out, f);
        S_OK
    })
}

/// Sizes are not needed by the programs seen so far: 0 (unknown).
extern "win64" fn r_local_size(_this: u64) -> u64 {
    0
}

extern "win64" fn r_file_time(_this: u64, out: *mut u64) -> HRESULT {
    put(out, 0);
    S_OK
}

/// Every font is local (DWRITE_LOCALITY_LOCAL).
extern "win64" fn r_locality(_this: u64) -> u32 {
    2
}

/// `CreateFontFaceReference(fontFile, faceIndex, simulations, out)`.
pub(super) extern "win64" fn f3_face_reference(
    _this: u64,
    file: u64,
    index: u32,
    sims: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    guarded(|| {
        if dwrite::file_of(file).is_none() {
            return E_INVALIDARG;
        }
        com::add_ref(file);
        put(out, make(FaceRef { file, index, sims: sims & 3 }));
        S_OK
    })
}

/// `CreateFontFaceReference(filePath, lastWriteTime, faceIndex,
/// simulations, out)`.
pub(super) extern "win64" fn f3_face_reference_path(
    this: u64,
    path: *const u16,
    time: u64,
    index: u32,
    sims: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let mut file = 0u64;
    let hr = dwrite::f_file_reference(this, path, time, &mut file);
    if hr != S_OK {
        return hr;
    }
    let hr = f3_face_reference(this, file, index, sims, out);
    com::release(file);
    hr
}

// ---- Font sets -----------------------------------------------------------------------

pub struct FontSet {
    refs: Vec<FaceRef>,
}

impl Com for FontSet {
    const VTABLES: [*const (); 4] = [
        &SET_VTABLE as *const VTable<13> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FONT_SET).then_some(0)
    }
}

static SET_VTABLE: VTable<13> = VTable([
    query::<FontSet, 0> as *const (),
    dxgi::add_ref::<FontSet, 0> as *const (),
    release::<FontSet, 0> as *const (),
    s_count as *const (),
    s_reference as *const (),
    s_find_reference as *const (),
    s_find_face as *const (),
    missing!("IDWriteFontSet::GetPropertyValues"),
    missing!("IDWriteFontSet::GetPropertyValues"),
    missing!("IDWriteFontSet::GetPropertyValues"),
    missing!("IDWriteFontSet::GetPropertyOccurrenceCount"),
    missing!("IDWriteFontSet::GetMatchingFonts"),
    missing!("IDWriteFontSet::GetMatchingFonts"),
]);

fn set(this: u64) -> &'static FontSet {
    data::<FontSet, 0>(this)
}

fn set_of(p: u64) -> Option<&'static FontSet> {
    of::<FontSet>(p)
}

/// The system font set: the bundled fonts.
fn system_set() -> FontSet {
    let refs = (0..dwrite::font_count())
        .map(|n| FaceRef { file: dwrite::bundled_file(n), index: 0, sims: 0 })
        .collect();
    FontSet { refs }
}

extern "win64" fn s_count(this: u64) -> u32 {
    set(this).refs.len() as u32
}

extern "win64" fn s_reference(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    guarded(|| match set(this).refs.get(i as usize) {
        Some(r) => {
            put(out, make(r.clone()));
            S_OK
        }
        None => E_INVALIDARG,
    })
}

fn put_found(at: Option<usize>, index: *mut u32, exists: *mut i32) -> HRESULT {
    put32(index, at.map_or(u32::MAX, |i| i as u32));
    put32(exists, at.is_some() as i32);
    S_OK
}

extern "win64" fn s_find_reference(
    this: u64,
    r: u64,
    index: *mut u32,
    exists: *mut i32,
) -> HRESULT {
    guarded(|| {
        let Some(r) = face_ref_of(r) else { return E_INVALIDARG };
        put_found(set(this).refs.iter().position(|x| x.same(r)), index, exists)
    })
}

extern "win64" fn s_find_face(this: u64, face: u64, index: *mut u32, exists: *mut i32) -> HRESULT {
    guarded(|| {
        let Some(f) = dwrite::face_of(face) else { return E_INVALIDARG };
        let at =
            set(this).refs.iter().position(|x| x.bundled() == Some(f.font) && x.sims == f.sims);
        put_found(at, index, exists)
    })
}

pub(super) extern "win64" fn f3_system_font_set(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| put(out, make(system_set())));
    S_OK
}

// ---- The font set builder -------------------------------------------------------------

pub struct Builder {
    refs: Vec<FaceRef>,
}

impl Com for Builder {
    const VTABLES: [*const (); 4] = [
        &BUILDER_VTABLE as *const VTable<7> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_SET_BUILDER).then_some(0)
    }
}

static BUILDER_VTABLE: VTable<7> = VTable([
    query::<Builder, 0> as *const (),
    dxgi::add_ref::<Builder, 0> as *const (),
    release::<Builder, 0> as *const (),
    b_add_with_properties as *const (),
    b_add as *const (),
    b_add_set as *const (),
    b_create as *const (),
]);

fn builder(this: u64) -> &'static mut Builder {
    data::<Builder, 0>(this)
}

pub(super) extern "win64" fn f3_set_builder(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| put(out, make(Builder { refs: Vec::new() })));
    S_OK
}

/// The properties given with the reference are not kept (the bundled
/// fonts describe themselves).
extern "win64" fn b_add_with_properties(this: u64, r: u64, _props: u64, _count: u32) -> HRESULT {
    b_add(this, r)
}

extern "win64" fn b_add(this: u64, r: u64) -> HRESULT {
    guarded(|| {
        let Some(r) = face_ref_of(r) else { return E_INVALIDARG };
        let r = r.clone();
        builder(this).refs.push(r);
        S_OK
    })
}

extern "win64" fn b_add_set(this: u64, s: u64) -> HRESULT {
    guarded(|| {
        let Some(s) = set_of(s) else { return E_INVALIDARG };
        let refs: Vec<FaceRef> = s.refs.to_vec();
        builder(this).refs.extend(refs);
        S_OK
    })
}

extern "win64" fn b_create(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let refs = builder(this).refs.to_vec();
        put(out, make(FontSet { refs }));
        S_OK
    })
}

// ---- Collections -------------------------------------------------------------------------

/// `CreateFontCollectionFromFontSet(set, out)`: the system collection,
/// which holds every font that can be drawn (see the module comment).
pub(super) extern "win64" fn f3_collection_from_set(_this: u64, s: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    guarded(|| {
        let Some(s) = set_of(s) else { return E_INVALIDARG };
        let others = s.refs.iter().filter(|r| r.bundled().is_none()).count();
        if others > 0 {
            libfoddi::println!(
                "winrun: DirectWrite cannot draw outline fonts yet; {others} font(s) of a font set are not used"
            );
        }
        let c = dwrite::system_collection();
        com::add_ref(c);
        put(out, c);
        S_OK
    })
}

/// `GetSystemFontCollection(includeDownloadableFonts, out, checkForUpdates)`.
pub(super) extern "win64" fn f3_system_collection(
    _this: u64,
    _downloadable: i32,
    out: *mut u64,
    _check: i32,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let c = dwrite::system_collection();
        com::add_ref(c);
        put(out, c);
        S_OK
    })
}

/// `IDWriteFontCollection1::GetFontSet(out)`.
pub(super) extern "win64" fn c1_font_set(_this: u64, out: *mut u64) -> HRESULT {
    f3_system_font_set(0, out)
}

// ---- Font fallback ------------------------------------------------------------------------

pub struct Fallback;

impl Com for Fallback {
    const VTABLES: [*const (); 4] = [
        &FALLBACK_VTABLE as *const VTable<4> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FALLBACK).then_some(0)
    }
}

static FALLBACK_VTABLE: VTable<4> = VTable([
    query::<Fallback, 0> as *const (),
    dxgi::add_ref::<Fallback, 0> as *const (),
    release::<Fallback, 0> as *const (),
    fb_map as *const (),
]);

pub(super) extern "win64" fn f2_system_fallback(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| put(out, make(Fallback)));
    S_OK
}

/// `MapCharacters(analysisSource, textPosition, textLength,
/// baseFontCollection, baseFamilyName, baseWeight, baseStyle,
/// baseStretch, mappedLength, mappedFont, scale)`: the whole range goes
/// to the bundled family named, else to Geist (or Geist Mono for a
/// family whose name says monospace), at the nearest weight.
#[allow(clippy::too_many_arguments)]
extern "win64" fn fb_map(
    _this: u64,
    source: u64,
    _position: u32,
    length: u32,
    _collection: u64,
    family: *const u16,
    weight: u32,
    style: u32,
    _stretch: u32,
    mapped_length: *mut u32,
    mapped_font: *mut u64,
    scale: *mut u32,
) -> HRESULT {
    if mapped_length.is_null() || mapped_font.is_null() || scale.is_null() {
        return E_POINTER;
    }
    put(mapped_font, 0);
    put32(mapped_length, 0);
    put32(scale, 1.0f32.to_bits());
    if source == 0 {
        return E_INVALIDARG;
    }
    let name = if family.is_null() { None } else { wide_arg(family) };
    let fam = match name {
        Some(n) => dwrite::family_index(&n).unwrap_or_else(|| {
            let l = n.to_ascii_lowercase();
            (l.contains("mono") || l.contains("courier") || l.contains("consol")) as usize
        }),
        None => 0,
    };
    guarded(|| {
        let font = dwrite::best_match(fam, weight);
        put(mapped_font, make(FontObj { font, sims: dwrite::oblique(style) }));
        put32(mapped_length, length);
        S_OK
    })
}

/// Colour glyphs (emoji) are not provided: no run has colour layers.
pub(super) extern "win64" fn f2_translate_color_run(
    _this: u64,
    _x: u32,
    _y: u32,
    _run: u64,
    _description: u64,
    _mode: u32,
    _transform: u64,
    _palette: u32,
    out: *mut u64,
) -> HRESULT {
    put(out, 0);
    DWRITE_E_NOCOLOR
}

// ---- Number substitution ----------------------------------------------------------------

const IID_NUMBER_SUBSTITUTION: Guid =
    guid(0x14885cc9, 0xbab0, 0x4f90, [0xb6, 0xed, 0x5c, 0x36, 0x6a, 0x2c, 0xd0, 0x3d]);

/// An `IDWriteNumberSubstitution`: the interface has no methods of its own,
/// so the object only remembers the method it was made with. Digits are
/// never substituted when text is drawn.
#[derive(Clone, Copy)]
pub struct NumberSubstitution {
    _method: u32,
}

impl Com for NumberSubstitution {
    const VTABLES: [*const (); 4] = [
        &NUMBER_SUBSTITUTION_VTABLE as *const VTable<3> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_NUMBER_SUBSTITUTION).then_some(0)
    }
}

static NUMBER_SUBSTITUTION_VTABLE: VTable<3> = VTable([
    query::<NumberSubstitution, 0> as *const (),
    dxgi::add_ref::<NumberSubstitution, 0> as *const (),
    release::<NumberSubstitution, 0> as *const (),
]);

/// `IDWriteFactory::CreateNumberSubstitution(method, locale,
/// ignoreUserOverride, out)`. Methods above 4 (traditional) are invalid.
pub(super) extern "win64" fn f_number_substitution(
    _this: u64,
    method: u32,
    _locale: u64,
    _ignore_user_override: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if method > 4 {
        put(out, 0);
        return E_INVALIDARG;
    }
    guarded(|| put(out, make(NumberSubstitution { _method: method })));
    S_OK
}
