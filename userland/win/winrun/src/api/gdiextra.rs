//! GDI32.dll: regions, device contexts for the display, world transforms
//! and the rest of what Chromium's content_shell asks of GDI (ADR-0133),
//! from Microsoft's public documentation of each function.
//!
//! A region is a list of disjoint rectangles, so every combination is
//! exact; selected as a clip it clips to its bounding box. Only the
//! identity world transform is kept, and OpenGL pixel formats are not
//! provided (programs then draw with Direct3D or in software).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::kernel32::fail;
use crate::gdi::{self, Object, Target};
use alloc::vec::Vec;
use foddi_gfx::Rect;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    ChoosePixelFormat, CombineRgn, CreateDCW, CreateRectRgn, CreateRectRgnIndirect,
    DescribePixelFormat, EqualRgn, GdiAlphaBlend, GetICMProfileW, GetPixelFormat, GetRgnBox,
    GetWorldTransform, ModifyWorldTransform, OffsetRgn, PtInRegion, SetArcDirection,
    SetBrushOrgEx, SetDIBits, SetGraphicsMode, SetPixelFormat, SetRectRgn, SetWorldTransform,
    SwapBuffers,
}

const NULLREGION: i32 = 1;
const SIMPLEREGION: i32 = 2;
const COMPLEXREGION: i32 = 3;
const ERROR: i32 = 0;

const RGN_AND: i32 = 1;
const RGN_OR: i32 = 2;
const RGN_XOR: i32 = 3;
const RGN_DIFF: i32 = 4;
const RGN_COPY: i32 = 5;

fn rd32(p: u64, at: u64) -> i32 {
    // SAFETY: callers pass the program's structure, large enough for `at`.
    unsafe { ((p + at) as *const i32).read_unaligned() }
}

fn wr32(p: u64, at: u64, v: i32) {
    // SAFETY: as in `rd32`.
    unsafe { ((p + at) as *mut i32).write_unaligned(v) }
}

/// A rectangle from its edges, ordered as Windows orders them.
fn from_edges(l: i32, t: i32, r: i32, b: i32) -> Rect {
    let (l, r) = (l.min(r), l.max(r));
    let (t, b) = (t.min(b), t.max(b));
    Rect::new(l, t, r - l, b - t)
}

/// The bounding box of a region.
pub(super) fn bounds(rects: &[Rect]) -> Rect {
    rects.iter().fold(Rect::new(0, 0, 0, 0), |acc, r| acc.union(r))
}

/// `a` without `b`: up to four rectangles.
fn subtract(a: &Rect, b: &Rect) -> Vec<Rect> {
    let i = a.intersect(b);
    if i.is_empty() {
        return alloc::vec![*a];
    }
    let mut out = Vec::new();
    let mut push = |r: Rect| {
        if !r.is_empty() {
            out.push(r)
        }
    };
    push(Rect::new(a.x, a.y, a.w, i.y - a.y)); // above
    push(Rect::new(a.x, i.bottom(), a.w, a.bottom() - i.bottom())); // below
    push(Rect::new(a.x, i.y, i.x - a.x, i.h)); // left
    push(Rect::new(i.right(), i.y, a.right() - i.right(), i.h)); // right
    out
}

fn diff(a: &[Rect], b: &[Rect]) -> Vec<Rect> {
    let mut out: Vec<Rect> = a.to_vec();
    for cut in b {
        out = out.iter().flat_map(|r| subtract(r, cut)).collect();
    }
    out
}

fn and(a: &[Rect], b: &[Rect]) -> Vec<Rect> {
    let mut out = Vec::new();
    for x in a {
        for y in b {
            let i = x.intersect(y);
            if !i.is_empty() {
                out.push(i);
            }
        }
    }
    out
}

fn or(a: &[Rect], b: &[Rect]) -> Vec<Rect> {
    let mut out = a.to_vec();
    out.extend(diff(b, a));
    out
}

fn complexity(rects: &[Rect]) -> i32 {
    match rects.len() {
        0 => NULLREGION,
        1 => SIMPLEREGION,
        _ => COMPLEXREGION,
    }
}

fn region(h: u64) -> Option<Vec<Rect>> {
    match gdi::get(h)? {
        Object::Region(r) => Some(r.clone()),
        _ => None,
    }
}

fn new_region(r: Rect) -> u64 {
    gdi::add(Object::Region(if r.is_empty() { Vec::new() } else { alloc::vec![r] }))
}

extern "win64" fn CreateRectRgn(l: i32, t: i32, r: i32, b: i32) -> u64 {
    new_region(from_edges(l, t, r, b))
}

extern "win64" fn CreateRectRgnIndirect(rect: u64) -> u64 {
    if rect == 0 {
        return 0;
    }
    CreateRectRgn(rd32(rect, 0), rd32(rect, 4), rd32(rect, 8), rd32(rect, 12))
}

extern "win64" fn SetRectRgn(h: u64, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    let Some(Object::Region(rects)) = gdi::get(h) else { return FALSE };
    let rect = from_edges(l, t, r, b);
    *rects = if rect.is_empty() { Vec::new() } else { alloc::vec![rect] };
    TRUE
}

extern "win64" fn CombineRgn(dst: u64, a: u64, b: u64, mode: i32) -> i32 {
    let Some(x) = region(a) else { return ERROR };
    let result = if mode == RGN_COPY {
        x
    } else {
        let Some(y) = region(b) else { return ERROR };
        match mode {
            RGN_AND => and(&x, &y),
            RGN_OR => or(&x, &y),
            RGN_DIFF => diff(&x, &y),
            RGN_XOR => {
                let mut v = diff(&x, &y);
                v.extend(diff(&y, &x));
                v
            }
            _ => return ERROR,
        }
    };
    let Some(Object::Region(target)) = gdi::get(dst) else { return ERROR };
    let c = complexity(&result);
    *target = result;
    c
}

extern "win64" fn EqualRgn(a: u64, b: u64) -> BOOL {
    match (region(a), region(b)) {
        (Some(x), Some(y)) => BOOL::from(diff(&x, &y).is_empty() && diff(&y, &x).is_empty()),
        _ => ERROR,
    }
}

extern "win64" fn GetRgnBox(h: u64, out: u64) -> i32 {
    let Some(rects) = region(h) else { return ERROR };
    let b = bounds(&rects);
    if out != 0 {
        wr32(out, 0, b.x);
        wr32(out, 4, b.y);
        wr32(out, 8, b.right());
        wr32(out, 12, b.bottom());
    }
    complexity(&rects)
}

extern "win64" fn OffsetRgn(h: u64, dx: i32, dy: i32) -> i32 {
    let Some(Object::Region(rects)) = gdi::get(h) else { return ERROR };
    for r in rects.iter_mut() {
        r.x += dx;
        r.y += dy;
    }
    complexity(rects)
}

extern "win64" fn PtInRegion(h: u64, x: i32, y: i32) -> BOOL {
    region(h).map_or(FALSE, |rects| BOOL::from(rects.iter().any(|r| r.contains(x, y))))
}

// ---- Device contexts, modes ---------------------------------------------------

/// A DC for the display ("DISPLAY" or "\\.\DISPLAY1"): the whole screen,
/// as GetDC(NULL) gives. Printers and other devices are not provided.
extern "win64" fn CreateDCW(driver: u64, device: u64, _output: u64, _mode: u64) -> u64 {
    let name = |p: u64| {
        if p == 0 { alloc::string::String::new() } else { crate::user::read_text(p, true) }
    };
    let (driver, device) = (name(driver), name(device));
    let display = driver.eq_ignore_ascii_case("DISPLAY")
        || device.eq_ignore_ascii_case("\\\\.\\DISPLAY1")
        || (driver.is_empty() && device.eq_ignore_ascii_case("DISPLAY"));
    if !display {
        return fail(2, 0); // ERROR_FILE_NOT_FOUND: no such device
    }
    gdi::new_dc(Target::Window { hwnd: 0, whole: false })
}

const GM_COMPATIBLE: i32 = 1;
const GM_ADVANCED: i32 = 2;

/// The mode is accepted; the transform stays the identity (see below).
extern "win64" fn SetGraphicsMode(dc: u64, mode: i32) -> i32 {
    if gdi::dc(dc).is_none() || !(mode == GM_COMPATIBLE || mode == GM_ADVANCED) {
        return 0;
    }
    GM_COMPATIBLE
}

const IDENTITY: [f32; 6] = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];
const MWT_IDENTITY: u32 = 1;

fn read_xform(p: u64) -> [f32; 6] {
    // SAFETY: the program's XFORM (six floats).
    unsafe { (p as *const [f32; 6]).read_unaligned() }
}

extern "win64" fn GetWorldTransform(dc: u64, out: u64) -> BOOL {
    if gdi::dc(dc).is_none() || out == 0 {
        return FALSE;
    }
    // SAFETY: the program's XFORM.
    unsafe { (out as *mut [f32; 6]).write_unaligned(IDENTITY) };
    TRUE
}

/// Only the identity transform is supported.
extern "win64" fn SetWorldTransform(dc: u64, x: u64) -> BOOL {
    if gdi::dc(dc).is_none() || x == 0 {
        return FALSE;
    }
    BOOL::from(read_xform(x) == IDENTITY)
}

extern "win64" fn ModifyWorldTransform(dc: u64, x: u64, mode: u32) -> BOOL {
    if gdi::dc(dc).is_none() {
        return FALSE;
    }
    BOOL::from(mode == MWT_IDENTITY || (x != 0 && read_xform(x) == IDENTITY))
}

/// Arcs are drawn counter-clockwise, the default.
extern "win64" fn SetArcDirection(dc: u64, _direction: i32) -> i32 {
    if gdi::dc(dc).is_none() { 0 } else { 1 }
}

/// Brush patterns are solid colours here, so the origin does not matter.
extern "win64" fn SetBrushOrgEx(dc: u64, _x: i32, _y: i32, old: u64) -> BOOL {
    if gdi::dc(dc).is_none() {
        return FALSE;
    }
    if old != 0 {
        wr32(old, 0, 0);
        wr32(old, 4, 0);
    }
    TRUE
}

extern "win64" fn GetICMProfileW(_dc: u64, _size: *mut u32, _name: u64) -> BOOL {
    FALSE
}

/// Sets a bitmap's pixels from a DIB. Only the whole image at once (the
/// usual call: from line 0, all lines) is supported.
extern "win64" fn SetDIBits(
    _dc: u64,
    bm: u64,
    start: u32,
    lines: u32,
    bits: u64,
    bmi: u64,
    _usage: u32,
) -> i32 {
    if bmi == 0 || start != 0 || (lines as i32) < rd32(bmi, 8).abs() {
        return 0;
    }
    // Rows come back top-down.
    let Some((px, w, h)) = super::gdi32::dib_pixels(bmi, bits) else { return 0 };
    let Some(Object::Bitmap(b)) = gdi::get(bm) else { return 0 };
    let (bw, bh) = (b.width, b.height);
    let n = w.min(bw) as usize;
    let rows = h.min(bh);
    for y in 0..rows {
        let stored = if b.bottom_up { bh - 1 - y } else { y } as usize;
        let src = &px[y as usize * w as usize..][..n];
        b.bits[stored * bw as usize..][..n].copy_from_slice(src);
    }
    rows
}

// ---- What is not provided --------------------------------------------------------

// OpenGL pixel formats: none.
extern "win64" fn ChoosePixelFormat(_dc: u64, _pfd: u64) -> i32 {
    0
}

extern "win64" fn DescribePixelFormat(_dc: u64, _format: i32, _size: u32, _pfd: u64) -> i32 {
    0
}

extern "win64" fn GetPixelFormat(_dc: u64) -> i32 {
    0
}

extern "win64" fn SetPixelFormat(_dc: u64, _format: i32, _pfd: u64) -> BOOL {
    FALSE
}

extern "win64" fn SwapBuffers(_dc: u64) -> BOOL {
    FALSE
}

/// Per-pixel alpha blending between DCs is not provided yet.
#[allow(clippy::too_many_arguments)]
extern "win64" fn GdiAlphaBlend(
    _dst: u64,
    _x: i32,
    _y: i32,
    _w: i32,
    _h: i32,
    _src: u64,
    _sx: i32,
    _sy: i32,
    _sw: i32,
    _sh: i32,
    _blend: u32,
) -> BOOL {
    FALSE
}
