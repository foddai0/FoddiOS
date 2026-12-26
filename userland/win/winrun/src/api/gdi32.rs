//! GDI32.dll: device contexts, pens, brushes, fonts, bitmaps and drawing,
//! from Microsoft's public documentation of each function. The state and
//! the rasterizer live in `gdi`.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::exports;
use super::user32::text_arg;
use crate::gdi::{self, Bitmap, Dc, LogFont, Object, Pen, Target};
use crate::user;
use alloc::vec::Vec;
use foddi_gfx::Rect;
use libfoddi::println;

exports! {
    BitBlt, CreateBitmap, CreateBrushIndirect, CreateCompatibleBitmap, CreateCompatibleDC,
    CreateDIBSection, CreateFontA, CreateFontIndirectA, CreateFontIndirectW, CreateFontW,
    CreateHatchBrush, CreatePen, CreateSolidBrush, DeleteDC, DeleteObject, Ellipse, ExtTextOutA,
    ExtTextOutW, GdiFlush, GetBkColor, GetBkMode, GetClipBox, GetCurrentObject,
    GetCurrentPositionEx, GetDCBrushColor, GetDCPenColor, GetDIBits, GetDeviceCaps, GetObjectA,
    GetObjectType, GetObjectW, GetPixel, GetStockObject, GetTextAlign, GetTextColor,
    GetTextExtentPoint32A, GetTextExtentPoint32W, GetTextExtentPointA, GetTextExtentPointW,
    GetTextFaceA, GetTextFaceW, GetTextMetricsA, GetTextMetricsW, GetViewportOrgEx,
    GetWindowOrgEx, IntersectClipRect, LineTo, MoveToEx, OffsetViewportOrgEx, PatBlt, Polygon,
    Polyline, Rectangle, RestoreDC, RoundRect, SaveDC, SelectClipRgn, SelectObject, SetBkColor,
    SetBkMode, SetDCBrushColor, SetDCPenColor, SetDIBitsToDevice, SetMapMode, SetPixel,
    SetPixelV, SetROP2, SetStretchBltMode, SetTextAlign, SetTextColor, SetViewportOrgEx,
    SetWindowOrgEx, StretchBlt, StretchDIBits, TextOutA, TextOutW,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const CLR_INVALID: u32 = 0xffff_ffff;

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

fn rd8(p: u64, off: u64) -> u8 {
    // SAFETY: as for `rd32`.
    unsafe { *((p + off) as *const u8) }
}

/// Writes the old point to an optional `POINT` out-parameter.
fn put_point(p: u64, (x, y): (i32, i32)) {
    if p != 0 {
        wr32(p, 0, x as u32);
        wr32(p, 4, y as u32);
    }
}

fn with_dc<R>(h: u64, default: R, f: impl FnOnce(&mut Dc) -> R) -> R {
    match gdi::dc(h) {
        Some(d) => f(d),
        None => default,
    }
}

// ---- Objects -----------------------------------------------------------------

extern "win64" fn GetStockObject(i: i32) -> u64 {
    gdi::stock(i as u32)
}

extern "win64" fn CreateSolidBrush(colour: u32) -> u64 {
    gdi::add(Object::Brush(Some(gdi::pixel(colour))))
}

/// Hatched brushes are drawn solid.
extern "win64" fn CreateHatchBrush(_hatch: i32, colour: u32) -> u64 {
    CreateSolidBrush(colour)
}

/// `LOGBRUSH`: style (`BS_NULL` 1), colour, hatch.
extern "win64" fn CreateBrushIndirect(lb: u64) -> u64 {
    if rd32(lb, 0) == 1 {
        return gdi::add(Object::Brush(None));
    }
    CreateSolidBrush(rd32(lb, 4))
}

pub(super) extern "win64" fn CreatePen(style: i32, width: i32, colour: u32) -> u64 {
    gdi::add(Object::Pen(Pen { style: style as u32 & 0xf, width, colour: gdi::pixel(colour) }))
}

extern "win64" fn DeleteObject(h: u64) -> BOOL {
    match gdi::get(h) {
        Some(Object::Dc(_)) | None => FALSE,
        Some(_) => gdi::delete(h) as BOOL,
    }
}

extern "win64" fn GetObjectType(h: u64) -> u32 {
    gdi::get(h).map_or(0, |o| o.kind())
}

extern "win64" fn SelectObject(dc: u64, obj: u64) -> u64 {
    let Some(kind) = gdi::get(obj).map(|o| o.kind()) else { return 0 };
    let Some(d) = gdi::dc(dc) else { return 0 };
    match kind {
        gdi::kind::PEN => core::mem::replace(&mut d.pen, obj),
        gdi::kind::BRUSH => core::mem::replace(&mut d.brush, obj),
        gdi::kind::FONT => core::mem::replace(&mut d.font, obj),
        gdi::kind::BITMAP => {
            if d.target != Target::Memory {
                return 0;
            }
            let old = core::mem::replace(&mut d.bitmap, obj);
            if let Some(Object::Bitmap(b)) = gdi::get(old) {
                b.selected = false;
            }
            if let Some(Object::Bitmap(b)) = gdi::get(obj) {
                b.selected = true;
            }
            old
        }
        _ => 0,
    }
}

extern "win64" fn GetCurrentObject(dc: u64, kind: u32) -> u64 {
    with_dc(dc, 0, |d| match kind {
        gdi::kind::PEN => d.pen,
        gdi::kind::BRUSH => d.brush,
        gdi::kind::FONT => d.font,
        gdi::kind::BITMAP => d.bitmap,
        _ => 0,
    })
}

/// `GetObject`: `BITMAP` (or `DIBSECTION`), `LOGPEN`, `LOGBRUSH` or
/// `LOGFONT`. Returns the bytes written (or needed, without a buffer).
fn get_object(h: u64, size: i32, out: u64, unicode: bool) -> i32 {
    let Some(o) = gdi::get(h) else { return 0 };
    let size = size.max(0) as u64;
    match o {
        Object::Bitmap(b) => {
            let need = if b.dib && size >= 104 { 104 } else { 32 };
            if out == 0 {
                return need;
            }
            if size < 32 {
                return 0;
            }
            wr32(out, 0, 0);
            wr32(out, 4, b.width as u32);
            wr32(out, 8, b.height as u32);
            wr32(out, 12, (b.width * 4) as u32);
            wr32(out, 16, 1 | (b.bpp as u32) << 16);
            wr32(out, 20, 0);
            wr64(out, 24, if b.dib { b.bits() as u64 } else { 0 });
            if need == 104 {
                // DIBSECTION: then its BITMAPINFOHEADER.
                // SAFETY: the program's buffer of at least 104 bytes.
                unsafe { core::ptr::write_bytes((out + 32) as *mut u8, 0, 72) };
                wr32(out, 32, 40);
                wr32(out, 36, b.width as u32);
                wr32(out, 40, b.height as u32);
                wr32(out, 44, 1 | 32 << 16);
                wr32(out, 52, (b.width * b.height * 4) as u32);
            }
            need
        }
        Object::Pen(p) => {
            if out != 0 && size >= 16 {
                wr32(out, 0, p.style);
                wr32(out, 4, p.width as u32);
                wr32(out, 8, 0);
                wr32(out, 12, gdi::colorref(p.colour));
            }
            16
        }
        Object::Brush(c) => {
            if out != 0 && size >= 16 {
                wr32(out, 0, if c.is_some() { 0 } else { 1 });
                wr32(out, 4, c.map_or(0, gdi::colorref));
                wr64(out, 8, 0);
            }
            16
        }
        Object::Font { log, .. } => {
            let need = if unicode { 92 } else { 60 };
            if out != 0 && size >= need {
                put_logfont(out, log, unicode);
            }
            need as i32
        }
        Object::Dc(_) | Object::Region(_) => 0,
    }
}

extern "win64" fn GetObjectA(h: u64, size: i32, out: u64) -> i32 {
    get_object(h, size, out, false)
}

extern "win64" fn GetObjectW(h: u64, size: i32, out: u64) -> i32 {
    get_object(h, size, out, true)
}

// ---- Fonts ---------------------------------------------------------------------

pub(crate) fn put_logfont(out: u64, log: &LogFont, unicode: bool) {
    let total = if unicode { 92 } else { 60 };
    // SAFETY: the program's LOGFONT.
    unsafe { core::ptr::write_bytes(out as *mut u8, 0, total) };
    wr32(out, 0, log.height as u32);
    wr32(out, 16, log.weight);
    // SAFETY: inside the LOGFONT.
    unsafe {
        *((out + 20) as *mut u8) = log.italic as u8;
        *((out + 21) as *mut u8) = log.underline as u8;
        *((out + 22) as *mut u8) = log.strike as u8;
        *((out + 27) as *mut u8) = if log.fixed { 1 } else { 2 };
    }
    let name = face_name(log);
    user::write_text(&name, out + 28, 32, unicode);
}

pub(crate) fn face_name(log: &LogFont) -> alloc::string::String {
    let n = log.face_name.iter().position(|&c| c == 0).unwrap_or(32);
    if n == 0 {
        return if log.fixed { "Geist Mono".into() } else { "Geist".into() };
    }
    super::utf16_to_string(&log.face_name[..n])
}

fn make_font(log: LogFont) -> u64 {
    let name = face_name(&log).to_ascii_lowercase();
    let fixed = log.fixed
        || ["courier", "consolas", "mono", "lucida console", "fixedsys", "terminal"]
            .iter()
            .any(|n| name.contains(n));
    let face = gdi::match_face(log.height, log.weight, fixed);
    gdi::add(Object::Font { face, log: LogFont { fixed, ..log } })
}

/// A `LOGFONTA`/`LOGFONTW`.
pub(crate) fn read_logfont(p: u64, unicode: bool) -> LogFont {
    let mut face_name = [0u16; 32];
    let name = user::read_text(p + 28, unicode);
    for (d, s) in face_name.iter_mut().zip(name.encode_utf16().take(31)) {
        *d = s;
    }
    let pitch = rd8(p, 27);
    LogFont {
        height: rd32(p, 0) as i32,
        weight: rd32(p, 16),
        italic: rd8(p, 20) != 0,
        underline: rd8(p, 21) != 0,
        strike: rd8(p, 22) != 0,
        fixed: pitch & 3 == 1 || pitch & 0xf0 == 0x30,
        face_name,
    }
}

extern "win64" fn CreateFontIndirectA(p: u64) -> u64 {
    if p == 0 {
        return 0;
    }
    make_font(read_logfont(p, false))
}

extern "win64" fn CreateFontIndirectW(p: u64) -> u64 {
    if p == 0 {
        return 0;
    }
    make_font(read_logfont(p, true))
}

fn create_font(
    height: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike: u32,
    pitch: u32,
    face: u64,
    unicode: bool,
) -> u64 {
    let mut face_name = [0u16; 32];
    if face != 0 {
        let name = user::read_text(face, unicode);
        for (d, s) in face_name.iter_mut().zip(name.encode_utf16().take(31)) {
            *d = s;
        }
    }
    make_font(LogFont {
        height,
        weight: weight.max(0) as u32,
        italic: italic != 0,
        underline: underline != 0,
        strike: strike != 0,
        fixed: pitch & 3 == 1 || pitch & 0xf0 == 0x30,
        face_name,
    })
}

extern "win64" fn CreateFontA(
    height: i32,
    _width: i32,
    _esc: i32,
    _orient: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike: u32,
    _charset: u32,
    _out: u32,
    _clip: u32,
    _quality: u32,
    pitch: u32,
    face: u64,
) -> u64 {
    create_font(height, weight, italic, underline, strike, pitch, face, false)
}

extern "win64" fn CreateFontW(
    height: i32,
    _width: i32,
    _esc: i32,
    _orient: i32,
    weight: i32,
    italic: u32,
    underline: u32,
    strike: u32,
    _charset: u32,
    _out: u32,
    _clip: u32,
    _quality: u32,
    pitch: u32,
    face: u64,
) -> u64 {
    create_font(height, weight, italic, underline, strike, pitch, face, true)
}

/// `TEXTMETRICA` (56 bytes) or `TEXTMETRICW` (60).
fn text_metrics(dc: u64, out: u64, unicode: bool) -> BOOL {
    let Some(d) = gdi::dc(dc) else { return FALSE };
    let face = d.face();
    let log = match gdi::get(d.font) {
        Some(Object::Font { log, .. }) => *log,
        _ => return FALSE,
    };
    put_text_metrics(face, &log, out, unicode);
    TRUE
}

/// Fills a `TEXTMETRICA`/`W` for bundled face `face` asked for as `log`.
pub(crate) fn put_text_metrics(face: usize, log: &LogFont, out: u64, unicode: bool) {
    let f = gdi::face(face);
    let (ascent, descent) = (f.ascent, f.descent.abs());
    // The cell is ascent plus descent; the rest of the face's line
    // spacing is external leading, as in Windows' metrics.
    let height = ascent + descent;
    let vals = [
        height,
        ascent,
        descent,
        (height - f.size).max(0),
        (f.line_height - height).max(0),
        gdi::text_width(face, "x"),
        gdi::text_width(face, "W"),
        if log.weight == 0 {
            gdi::face_style(face).map_or(400, |s| s.0 as i32)
        } else {
            log.weight as i32
        },
        0,
        96,
        96,
    ];
    for (i, v) in vals.iter().enumerate() {
        wr32(out, i as u64 * 4, *v as u32);
    }
    let mut at = 44;
    let chars: [u16; 4] = [0x20, if unicode { 0xfffc } else { 0xff }, '?' as u16, 0x20];
    for c in chars {
        if unicode {
            // SAFETY: inside the TEXTMETRICW.
            unsafe { ((out + at) as *mut u16).write_unaligned(c) };
            at += 2;
        } else {
            // SAFETY: inside the TEXTMETRICA.
            unsafe { *((out + at) as *mut u8) = c as u8 };
            at += 1;
        }
    }
    // SAFETY: inside the structure.
    unsafe {
        *((out + at) as *mut u8) = log.italic as u8;
        *((out + at + 1) as *mut u8) = log.underline as u8;
        *((out + at + 2) as *mut u8) = log.strike as u8;
        // TMPF_FIXED_PITCH set means a variable-pitch font; plus
        // TMPF_VECTOR | TMPF_TRUETYPE.
        *((out + at + 3) as *mut u8) = 6 | (!log.fixed) as u8;
        *((out + at + 4) as *mut u8) = 0;
    }
}

extern "win64" fn GetTextMetricsA(dc: u64, out: u64) -> BOOL {
    text_metrics(dc, out, false)
}

extern "win64" fn GetTextMetricsW(dc: u64, out: u64) -> BOOL {
    text_metrics(dc, out, true)
}

fn text_face(dc: u64, cap: i32, out: u64, unicode: bool) -> i32 {
    let Some(d) = gdi::dc(dc) else { return 0 };
    // As Windows names the face it drew with when the requested one is
    // missing, this is the bundled family the font was matched to.
    let fixed = gdi::face_style(d.face()).is_some_and(|s| s.1);
    let name = if fixed { "Geist Mono" } else { "Geist" };
    if out == 0 {
        return user::text_len(name, unicode) as i32 + 1;
    }
    user::write_text(name, out, cap.max(0) as usize, unicode) as i32
}

extern "win64" fn GetTextFaceA(dc: u64, cap: i32, out: u64) -> i32 {
    text_face(dc, cap, out, false)
}

extern "win64" fn GetTextFaceW(dc: u64, cap: i32, out: u64) -> i32 {
    text_face(dc, cap, out, true)
}

fn text_extent(dc: u64, text: u64, n: i32, size: u64, unicode: bool) -> BOOL {
    let Some(d) = gdi::dc(dc) else { return FALSE };
    let s = text_arg(text, n, unicode);
    let face = d.face();
    put_point(size, (gdi::text_width(face, &s), gdi::face(face).line_height));
    TRUE
}

extern "win64" fn GetTextExtentPoint32A(dc: u64, text: u64, n: i32, size: u64) -> BOOL {
    text_extent(dc, text, n, size, false)
}

extern "win64" fn GetTextExtentPoint32W(dc: u64, text: u64, n: i32, size: u64) -> BOOL {
    text_extent(dc, text, n, size, true)
}

extern "win64" fn GetTextExtentPointA(dc: u64, text: u64, n: i32, size: u64) -> BOOL {
    text_extent(dc, text, n, size, false)
}

extern "win64" fn GetTextExtentPointW(dc: u64, text: u64, n: i32, size: u64) -> BOOL {
    text_extent(dc, text, n, size, true)
}

// ---- DC state --------------------------------------------------------------------

extern "win64" fn SetTextColor(dc: u64, c: u32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| core::mem::replace(&mut d.text_colour, c & 0xffffff))
}

extern "win64" fn GetTextColor(dc: u64) -> u32 {
    with_dc(dc, CLR_INVALID, |d| d.text_colour)
}

extern "win64" fn SetBkColor(dc: u64, c: u32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| core::mem::replace(&mut d.bk_colour, c & 0xffffff))
}

extern "win64" fn GetBkColor(dc: u64) -> u32 {
    with_dc(dc, CLR_INVALID, |d| d.bk_colour)
}

extern "win64" fn SetBkMode(dc: u64, mode: i32) -> i32 {
    if !(1..=2).contains(&mode) {
        return 0;
    }
    with_dc(dc, 0, |d| core::mem::replace(&mut d.bk_mode, mode))
}

extern "win64" fn GetBkMode(dc: u64) -> i32 {
    with_dc(dc, 0, |d| d.bk_mode)
}

extern "win64" fn SetTextAlign(dc: u64, align: u32) -> u32 {
    with_dc(dc, 0xffff_ffff, |d| core::mem::replace(&mut d.text_align, align))
}

extern "win64" fn GetTextAlign(dc: u64) -> u32 {
    with_dc(dc, 0xffff_ffff, |d| d.text_align)
}

extern "win64" fn SetDCBrushColor(dc: u64, c: u32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| core::mem::replace(&mut d.dc_brush, c & 0xffffff))
}

extern "win64" fn GetDCBrushColor(dc: u64) -> u32 {
    with_dc(dc, CLR_INVALID, |d| d.dc_brush)
}

extern "win64" fn SetDCPenColor(dc: u64, c: u32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| core::mem::replace(&mut d.dc_pen, c & 0xffffff))
}

extern "win64" fn GetDCPenColor(dc: u64) -> u32 {
    with_dc(dc, CLR_INVALID, |d| d.dc_pen)
}

/// Only `MM_TEXT` (1): one logical unit is one pixel.
extern "win64" fn SetMapMode(dc: u64, _mode: i32) -> i32 {
    with_dc(dc, 0, |_| 1)
}

/// Binary raster operations are not supported: everything is drawn as
/// `R2_COPYPEN` (13).
extern "win64" fn SetROP2(dc: u64, _mode: i32) -> i32 {
    with_dc(dc, 0, |_| 13)
}

extern "win64" fn SetStretchBltMode(dc: u64, _mode: i32) -> i32 {
    with_dc(dc, 0, |_| 1)
}

extern "win64" fn SetViewportOrgEx(dc: u64, x: i32, y: i32, old: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(old, core::mem::replace(&mut d.viewport_org, (x, y)));
        TRUE
    })
}

extern "win64" fn OffsetViewportOrgEx(dc: u64, x: i32, y: i32, old: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        let o = d.viewport_org;
        put_point(old, o);
        d.viewport_org = (o.0 + x, o.1 + y);
        TRUE
    })
}

extern "win64" fn GetViewportOrgEx(dc: u64, out: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(out, d.viewport_org);
        TRUE
    })
}

extern "win64" fn SetWindowOrgEx(dc: u64, x: i32, y: i32, old: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(old, core::mem::replace(&mut d.window_org, (x, y)));
        TRUE
    })
}

extern "win64" fn GetWindowOrgEx(dc: u64, out: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(out, d.window_org);
        TRUE
    })
}

extern "win64" fn GetCurrentPositionEx(dc: u64, out: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(out, d.pos);
        TRUE
    })
}

extern "win64" fn SaveDC(dc: u64) -> i32 {
    with_dc(dc, 0, |d| d.save())
}

extern "win64" fn RestoreDC(dc: u64, level: i32) -> BOOL {
    with_dc(dc, FALSE, |d| d.restore(level) as BOOL)
}

/// Clipping is a rectangle, in device coordinates (no regions yet).
extern "win64" fn IntersectClipRect(dc: u64, l: i32, t: i32, r: i32, b: i32) -> i32 {
    with_dc(dc, 0, |d| {
        let (l, t) = d.to_device(l, t);
        let (r, b) = d.to_device(r, b);
        let rect = Rect::new(l, t, r - l, b - t);
        d.clip = Some(d.clip.map_or(rect, |c| c.intersect(&rect)));
        // SIMPLEREGION or NULLREGION.
        if d.clip.is_some_and(|c| c.is_empty()) { 1 } else { 2 }
    })
}

/// A null region removes the clip; a region clips to its bounding box
/// (exact for the rectangular regions programs mostly use).
extern "win64" fn SelectClipRgn(dc: u64, region: u64) -> i32 {
    let bounds = if region == 0 {
        None
    } else {
        match gdi::get(region) {
            Some(Object::Region(rects)) => Some(super::gdiextra::bounds(rects)),
            _ => return 0,
        }
    };
    with_dc(dc, 0, |d| {
        d.clip = bounds;
        match bounds {
            Some(b) if b.is_empty() => 1,
            _ => 2,
        }
    })
}

extern "win64" fn GetClipBox(dc: u64, out: u64) -> i32 {
    with_dc(dc, 0, |d| {
        let Some(v) = d.view() else { return 0 };
        let c = v.clip;
        let (l, t) = d.to_logical(c.x - v.org.0, c.y - v.org.1);
        wr32(out, 0, l as u32);
        wr32(out, 4, t as u32);
        wr32(out, 8, (l + c.w) as u32);
        wr32(out, 12, (t + c.h) as u32);
        if c.is_empty() { 1 } else { 2 }
    })
}

extern "win64" fn GetDeviceCaps(dc: u64, index: i32) -> i32 {
    // A memory DC has the size of its bitmap; others the screen's.
    let (w, h) = match gdi::dc(dc).filter(|d| d.target == Target::Memory) {
        Some(d) => match gdi::get(d.bitmap) {
            Some(Object::Bitmap(b)) => (b.width, b.height),
            _ => user::screen_size(),
        },
        None => user::screen_size(),
    };
    match index {
        2 => 1,             // TECHNOLOGY: DT_RASDISPLAY
        4 => w * 254 / 960, // HORZSIZE (mm)
        6 => h * 254 / 960, // VERTSIZE
        8 | 118 => w,       // HORZRES, DESKTOPHORZRES
        10 | 117 => h,      // VERTRES, DESKTOPVERTRES
        12 => 32,           // BITSPIXEL
        14 => 1,            // PLANES
        24 => -1,           // NUMCOLORS
        38 => 0x7e99,       // RASTERCAPS: blits, DIBs, stretching
        88 | 90 => 96,      // LOGPIXELSX, LOGPIXELSY
        104 => 0,           // SIZEPALETTE
        108 => 24,          // COLORRES
        116 => 60,          // VREFRESH
        _ => 0,
    }
}

extern "win64" fn GdiFlush() -> BOOL {
    user::flush();
    TRUE
}

// ---- Drawing -----------------------------------------------------------------------

extern "win64" fn MoveToEx(dc: u64, x: i32, y: i32, old: u64) -> BOOL {
    with_dc(dc, FALSE, |d| {
        put_point(old, core::mem::replace(&mut d.pos, (x, y)));
        TRUE
    })
}

extern "win64" fn LineTo(dc: u64, x: i32, y: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.line_to(x, y);
        TRUE
    })
}

extern "win64" fn Rectangle(dc: u64, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.rectangle(l, t, r, b);
        TRUE
    })
}

extern "win64" fn Ellipse(dc: u64, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.ellipse(l, t, r, b);
        TRUE
    })
}

extern "win64" fn RoundRect(dc: u64, l: i32, t: i32, r: i32, b: i32, w: i32, h: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.round_rect(l, t, r, b, w, h);
        TRUE
    })
}

fn points(p: u64, n: i32) -> Vec<(i32, i32)> {
    (0..n.max(0) as u64).map(|i| (rd32(p, i * 8) as i32, rd32(p, i * 8 + 4) as i32)).collect()
}

extern "win64" fn Polygon(dc: u64, p: u64, n: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.polygon(&points(p, n), true);
        TRUE
    })
}

extern "win64" fn Polyline(dc: u64, p: u64, n: i32) -> BOOL {
    with_dc(dc, FALSE, |d| {
        d.polygon(&points(p, n), false);
        TRUE
    })
}

extern "win64" fn SetPixel(dc: u64, x: i32, y: i32, c: u32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| {
        d.set_pixel(x, y, gdi::pixel(c));
        c & 0xffffff
    })
}

extern "win64" fn SetPixelV(dc: u64, x: i32, y: i32, c: u32) -> BOOL {
    (SetPixel(dc, x, y, c) != CLR_INVALID) as BOOL
}

extern "win64" fn GetPixel(dc: u64, x: i32, y: i32) -> u32 {
    with_dc(dc, CLR_INVALID, |d| d.get_pixel(x, y).map_or(CLR_INVALID, gdi::colorref))
}

pub(super) extern "win64" fn PatBlt(dc: u64, x: i32, y: i32, w: i32, h: i32, rop: u32) -> BOOL {
    with_dc(dc, FALSE, |d| d.pat_blt(x, y, w, h, rop) as BOOL)
}

extern "win64" fn TextOutA(dc: u64, x: i32, y: i32, text: u64, n: i32) -> BOOL {
    ext_text_out(dc, x, y, 0, 0, text, n.max(0) as u32, false)
}

extern "win64" fn TextOutW(dc: u64, x: i32, y: i32, text: u64, n: i32) -> BOOL {
    ext_text_out(dc, x, y, 0, 0, text, n.max(0) as u32, true)
}

extern "win64" fn ExtTextOutW(
    dc: u64,
    x: i32,
    y: i32,
    options: u32,
    r: u64,
    text: u64,
    n: u32,
    _dx: u64,
) -> BOOL {
    ext_text_out(dc, x, y, options, r, text, n, true)
}

extern "win64" fn ExtTextOutA(
    dc: u64,
    x: i32,
    y: i32,
    options: u32,
    r: u64,
    text: u64,
    n: u32,
    _dx: u64,
) -> BOOL {
    ext_text_out(dc, x, y, options, r, text, n, false)
}

/// `ExtTextOut`: `ETO_OPAQUE` (2) fills the rectangle with the background
/// colour; `ETO_CLIPPED` (4) is not applied.
fn ext_text_out(
    dc: u64,
    x: i32,
    y: i32,
    options: u32,
    r: u64,
    text: u64,
    n: u32,
    unicode: bool,
) -> BOOL {
    let opaque = if options & 2 != 0 && r != 0 {
        let (l, t) = (rd32(r, 0) as i32, rd32(r, 4) as i32);
        let (rr, b) = (rd32(r, 8) as i32, rd32(r, 12) as i32);
        Some(Rect::new(l, t, rr - l, b - t))
    } else {
        None
    };
    let s =
        if text == 0 { alloc::string::String::new() } else { text_arg(text, n as i32, unicode) };
    with_dc(dc, FALSE, |d| {
        if s.is_empty() {
            if let Some(o) = opaque {
                d.fill_rect(o.x, o.y, o.right(), o.bottom(), gdi::pixel(d.bk_colour));
            }
            return TRUE;
        }
        // With an opaque rectangle, the text itself is drawn transparent.
        let mode = d.bk_mode;
        if opaque.is_some() {
            d.bk_mode = 1;
        }
        d.text_out(x, y, &s, opaque);
        d.bk_mode = mode;
        TRUE
    })
}

// ---- Bitmaps and blits ------------------------------------------------------------

extern "win64" fn CreateCompatibleDC(_dc: u64) -> u64 {
    gdi::new_dc(Target::Memory)
}

extern "win64" fn DeleteDC(dc: u64) -> BOOL {
    match gdi::dc(dc) {
        Some(_) => gdi::delete(dc) as BOOL,
        None => FALSE,
    }
}

extern "win64" fn CreateCompatibleBitmap(_dc: u64, w: i32, h: i32) -> u64 {
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return 0;
    }
    gdi::add(Object::Bitmap(Bitmap::new(w, h, false, false)))
}

/// `CreateBitmap`: 32-bit bits are copied; other depths give a blank
/// bitmap of the right size.
extern "win64" fn CreateBitmap(w: i32, h: i32, _planes: u32, bpp: u32, bits: *const u32) -> u64 {
    if w <= 0 || h <= 0 || w > 16384 || h > 16384 {
        return 0;
    }
    let mut b = Bitmap::new(w, h, false, false);
    if bpp == 32 && !bits.is_null() {
        // SAFETY: the program's w * h pixels.
        unsafe { core::ptr::copy_nonoverlapping(bits, b.bits(), (w * h) as usize) };
    }
    gdi::add(Object::Bitmap(b))
}

extern "win64" fn CreateDIBSection(
    _dc: u64,
    bmi: u64,
    _usage: u32,
    bits_out: *mut u64,
    section: u64,
    offset: u32,
) -> u64 {
    if bmi == 0 {
        return 0;
    }
    let w = rd32(bmi, 4) as i32;
    let h = rd32(bmi, 8) as i32;
    let bpp = (rd32(bmi, 12) >> 16) as u16;
    if w <= 0 || h == 0 || w > 16384 || h.abs() > 16384 {
        return 0;
    }
    if bpp != 32 {
        println!("winrun: CreateDIBSection with {bpp} bits per pixel is not supported yet");
        return 0;
    }
    let mut b = Bitmap::new(w, h.abs(), h > 0, true);
    if section != 0 {
        // The pixels live in the file mapping, from `offset` (a multiple of
        // 4): map the view that holds them.
        let Some(crate::files::Object::Mapping(m)) = crate::files::get(section) else {
            return 0;
        };
        let m = m.clone();
        let n = w as usize * h.unsigned_abs() as usize;
        let start = offset as u64 & !(crate::layout::GRANULE - 1);
        let need = offset as u64 + n as u64 * 4;
        if !offset.is_multiple_of(4) || need > m.size {
            return 0;
        }
        // Read-only sections give a view the program only reads.
        let view = crate::mapping::map_view(&m, start, need - start, true, false)
            .or_else(|_| crate::mapping::map_view(&m, start, need - start, false, false));
        let Ok(addr) = view else { return 0 };
        b.bits = crate::gdi::Store::view(addr, offset as u64 - start, n);
    }
    if !bits_out.is_null() {
        // SAFETY: the program's out-parameter.
        unsafe { *bits_out = b.bits() as u64 };
    }
    gdi::add(Object::Bitmap(b))
}

extern "win64" fn BitBlt(
    dst: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: u64,
    sx: i32,
    sy: i32,
    rop: u32,
) -> BOOL {
    StretchBlt(dst, x, y, w, h, src, sx, sy, w, h, rop)
}

extern "win64" fn StretchBlt(
    dst: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    src: u64,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> BOOL {
    let Some(d) = gdi::dc(dst) else { return FALSE };
    // The source may be the same DC: borrow it separately.
    let s: Option<&Dc> = if src == 0 { None } else { gdi::dc(src).map(|s| &*s) };
    gdi::blit(d, x, y, w, h, s, sx, sy, sw, sh, rop) as BOOL
}

/// The pixels of a DIB the program passes (`BITMAPINFO` and bits), as a
/// top-down 32-bit image: 32, 24, 8, 4 and 1 bits per pixel, uncompressed.
pub(super) fn dib_pixels(bmi: u64, bits: u64) -> Option<(Vec<u32>, i32, i32)> {
    let header = rd32(bmi, 0) as u64;
    let w = rd32(bmi, 4) as i32;
    let h = rd32(bmi, 8) as i32;
    let bpp = rd32(bmi, 12) >> 16;
    let compression = rd32(bmi, 16);
    if w <= 0
        || h == 0
        || w > 16384
        || h.abs() > 16384
        || bits == 0
        || !matches!(compression, 0 | 3)
    {
        return None;
    }
    let (ah, bottom_up) = (h.abs(), h > 0);
    let stride = (w as u64 * bpp as u64).div_ceil(32) * 4;
    let used = rd32(bmi, 32);
    let palette = bmi + header + if compression == 3 { 12 } else { 0 };
    let colours = if used == 0 && bpp <= 8 { 1 << bpp } else { used };
    let pal = |i: u32| if i < colours.max(1) { rd32(palette, i as u64 * 4) & 0xffffff } else { 0 };
    let mut out = Vec::with_capacity((w * ah) as usize);
    for y in 0..ah {
        let row = bits + stride * if bottom_up { (ah - 1 - y) as u64 } else { y as u64 };
        for x in 0..w as u64 {
            let v = match bpp {
                32 => rd32(row, x * 4) & 0xffffff,
                24 => {
                    let (b, g, r) = (rd8(row, x * 3), rd8(row, x * 3 + 1), rd8(row, x * 3 + 2));
                    (r as u32) << 16 | (g as u32) << 8 | b as u32
                }
                8 => pal(rd8(row, x) as u32),
                4 => pal(((rd8(row, x / 2) >> if x % 2 == 0 { 4 } else { 0 }) & 0xf) as u32),
                1 => pal(((rd8(row, x / 8) >> (7 - x % 8)) & 1) as u32),
                _ => return None,
            };
            out.push(v);
        }
    }
    Some((out, w, ah))
}

extern "win64" fn StretchDIBits(
    dc: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    bits: u64,
    bmi: u64,
    _usage: u32,
    rop: u32,
) -> i32 {
    let Some(d) = gdi::dc(dc) else { return 0 };
    let Some((mut px, iw, ih)) = dib_pixels(bmi, bits) else { return 0 };
    // For a bottom-up DIB the source y counts from the bottom row.
    let sy = if (rd32(bmi, 8) as i32) > 0 { ih - sy - sh } else { sy };
    // SAFETY: `px` holds iw * ih pixels and outlives the call.
    let src = unsafe { gdi::Pixels::new(px.as_mut_ptr(), iw, ih, iw as isize) };
    gdi::draw_bits(d, x, y, w, h, &src, sx, sy, sw, sh, rop);
    sh
}

extern "win64" fn SetDIBitsToDevice(
    dc: u64,
    x: i32,
    y: i32,
    w: u32,
    h: u32,
    sx: i32,
    sy: i32,
    _start: u32,
    lines: u32,
    bits: u64,
    bmi: u64,
    usage: u32,
) -> i32 {
    StretchDIBits(
        dc,
        x,
        y,
        w as i32,
        h as i32,
        sx,
        sy,
        w as i32,
        h as i32,
        bits,
        bmi,
        usage,
        gdi::SRCCOPY,
    );
    lines as i32
}

/// `GetDIBits`: 32-bit pixels of a bitmap into the program's buffer, or,
/// without one, the bitmap's format into its `BITMAPINFOHEADER`.
extern "win64" fn GetDIBits(
    _dc: u64,
    bm: u64,
    start: u32,
    lines: u32,
    bits: u64,
    bmi: u64,
    _usage: u32,
) -> i32 {
    let Some(Object::Bitmap(b)) = gdi::get(bm) else { return 0 };
    let (w, h) = (b.width, b.height);
    if bits == 0 {
        wr32(bmi, 4, w as u32);
        wr32(bmi, 8, h as u32);
        wr32(bmi, 12, 1 | 32 << 16);
        wr32(bmi, 16, 0);
        wr32(bmi, 20, (w * h * 4) as u32);
        return h;
    }
    if rd32(bmi, 12) >> 16 != 32 {
        return 0;
    }
    let bottom_up = (rd32(bmi, 8) as i32) > 0;
    let px = b.pixels();
    let mut done = 0;
    for i in 0..lines.min(h as u32 - start.min(h as u32)) {
        // Line `start + i` counted in the buffer's own order.
        let line = (start + i) as i32;
        let y = if bottom_up { h - 1 - line } else { line };
        for x in 0..w {
            wr32(bits, (i as u64 * w as u64 + x as u64) * 4, px.get(x, y).unwrap_or(0));
        }
        done += 1;
    }
    done
}
