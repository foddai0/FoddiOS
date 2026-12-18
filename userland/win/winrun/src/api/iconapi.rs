//! USER32 icons, cursors and bitmap images: loading them from resources
//! and files, making them from bitmaps, drawing them and choosing the
//! mouse cursor, from Microsoft's public documentation of each function.
//! The pictures live in `icons`.
#![allow(non_snake_case, clippy::upper_case_acronyms, clippy::too_many_arguments)]

use super::exports;
use crate::gdi;
use crate::icons::{
    self, ICON_SIZE, LR_CREATEDIBSECTION, LR_DEFAULTSIZE, LR_LOADFROMFILE, LR_SHARED,
};
use crate::resources::{self, Id};
use crate::user::{self, read_text};

exports! {
    CopyIcon, CopyImage, CreateCursor, CreateIcon, CreateIconFromResource,
    CreateIconFromResourceEx, CreateIconIndirect, DestroyCursor, DestroyIcon, DrawIcon, DrawIconEx,
    GetCursor, GetCursorInfo, GetIconInfo, LoadBitmapA, LoadBitmapW, LoadCursorA,
    LoadCursorFromFileA, LoadCursorFromFileW, LoadCursorW, LoadIconA, LoadIconW, LoadImageA,
    LoadImageW, LookupIconIdFromDirectory, LookupIconIdFromDirectoryEx, SetCursor, ShowCursor,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const IMAGE_BITMAP: u32 = 0;
const IMAGE_ICON: u32 = 1;
const IMAGE_CURSOR: u32 = 2;

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd32`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

/// `size` bytes of the program at `p`.
fn bytes(p: u64, size: u32) -> &'static [u8] {
    if p == 0 {
        return &[];
    }
    // SAFETY: memory of the program that it says holds `size` bytes.
    unsafe { core::slice::from_raw_parts(p as *const u8, size as usize) }
}

// ---- Loading ----------------------------------------------------------------------

fn load_icon(instance: u64, name: u64, unicode: bool) -> u64 {
    let id = Id::from_arg(name, unicode);
    icons::load(instance, &id, false, ICON_SIZE, ICON_SIZE, true)
}

fn load_cursor(instance: u64, name: u64, unicode: bool) -> u64 {
    let id = Id::from_arg(name, unicode);
    icons::load(instance, &id, true, ICON_SIZE, ICON_SIZE, true)
}

extern "win64" fn LoadIconA(instance: u64, name: u64) -> u64 {
    load_icon(instance, name, false)
}

extern "win64" fn LoadIconW(instance: u64, name: u64) -> u64 {
    load_icon(instance, name, true)
}

extern "win64" fn LoadCursorA(instance: u64, name: u64) -> u64 {
    load_cursor(instance, name, false)
}

extern "win64" fn LoadCursorW(instance: u64, name: u64) -> u64 {
    load_cursor(instance, name, true)
}

fn icon_file(path: u64, unicode: bool, w: i32, h: i32) -> u64 {
    let path = read_text(path, unicode);
    let Ok(data) = crate::files::read_all(&path) else { return 0 };
    icons::from_file(&data, w, h).map_or(0, icons::add)
}

extern "win64" fn LoadCursorFromFileA(path: u64) -> u64 {
    icon_file(path, false, 0, 0)
}

extern "win64" fn LoadCursorFromFileW(path: u64) -> u64 {
    icon_file(path, true, 0, 0)
}

fn bitmap_resource(instance: u64, name: &Id, dib: bool, w: i32, h: i32) -> u64 {
    let Some(hrsrc) = resources::find(instance, &Id::Num(icons::RT_BITMAP), name, None) else {
        return 0;
    };
    let Some((at, size)) = resources::data(hrsrc, instance) else { return 0 };
    icons::bitmap_from_dib(bytes(at, size), dib, w, h)
}

fn load_bitmap(instance: u64, name: u64, unicode: bool) -> u64 {
    if instance == 0 {
        // The system's OBM_* bitmaps (old 3D frame parts): none here.
        return 0;
    }
    bitmap_resource(instance, &Id::from_arg(name, unicode), false, 0, 0)
}

extern "win64" fn LoadBitmapA(instance: u64, name: u64) -> u64 {
    load_bitmap(instance, name, false)
}

extern "win64" fn LoadBitmapW(instance: u64, name: u64) -> u64 {
    load_bitmap(instance, name, true)
}

fn load_image(
    instance: u64,
    name: u64,
    kind: u32,
    w: i32,
    h: i32,
    flags: u32,
    unicode: bool,
) -> u64 {
    let (w, h) = if flags & LR_DEFAULTSIZE != 0 && kind != IMAGE_BITMAP {
        (if w == 0 { ICON_SIZE } else { w }, if h == 0 { ICON_SIZE } else { h })
    } else {
        (w, h)
    };
    if flags & LR_LOADFROMFILE != 0 {
        let path = read_text(name, unicode);
        let Ok(data) = crate::files::read_all(&path) else { return 0 };
        return match kind {
            IMAGE_BITMAP => icons::bitmap_from_dib(&data, flags & LR_CREATEDIBSECTION != 0, w, h),
            IMAGE_ICON | IMAGE_CURSOR => icons::from_file(&data, w, h).map_or(0, icons::add),
            _ => 0,
        };
    }
    let id = Id::from_arg(name, unicode);
    match kind {
        IMAGE_BITMAP if instance != 0 => {
            bitmap_resource(instance, &id, flags & LR_CREATEDIBSECTION != 0, w, h)
        }
        IMAGE_ICON | IMAGE_CURSOR => {
            icons::load(instance, &id, kind == IMAGE_CURSOR, w, h, flags & LR_SHARED != 0)
        }
        _ => 0,
    }
}

extern "win64" fn LoadImageA(
    instance: u64,
    name: u64,
    kind: u32,
    w: i32,
    h: i32,
    flags: u32,
) -> u64 {
    load_image(instance, name, kind, w, h, flags, false)
}

extern "win64" fn LoadImageW(
    instance: u64,
    name: u64,
    kind: u32,
    w: i32,
    h: i32,
    flags: u32,
) -> u64 {
    load_image(instance, name, kind, w, h, flags, true)
}

extern "win64" fn LookupIconIdFromDirectoryEx(
    dir: u64,
    is_icon: BOOL,
    w: i32,
    h: i32,
    _flags: u32,
) -> i32 {
    if dir == 0 {
        return 0;
    }
    let count = bytes(dir + 4, 2);
    let n = u16::from_le_bytes([count[0], count[1]]) as u32;
    icons::lookup_id(bytes(dir, 6 + n * 14), is_icon == 0, w, h) as i32
}

extern "win64" fn LookupIconIdFromDirectory(dir: u64, is_icon: BOOL) -> i32 {
    LookupIconIdFromDirectoryEx(dir, is_icon, 0, 0, LR_DEFAULTSIZE)
}

extern "win64" fn CreateIconFromResourceEx(
    bits: u64,
    size: u32,
    is_icon: BOOL,
    _version: u32,
    w: i32,
    h: i32,
    flags: u32,
) -> u64 {
    let (w, h) = if flags & LR_DEFAULTSIZE != 0 {
        (if w == 0 { ICON_SIZE } else { w }, if h == 0 { ICON_SIZE } else { h })
    } else {
        (w, h)
    };
    icons::from_resource(bytes(bits, size), is_icon == 0, w, h).map_or(0, icons::add)
}

extern "win64" fn CreateIconFromResource(bits: u64, size: u32, is_icon: BOOL, version: u32) -> u64 {
    CreateIconFromResourceEx(bits, size, is_icon, version, 0, 0, LR_DEFAULTSIZE)
}

// ---- Making, copying and destroying -----------------------------------------------------

/// `ICONINFO`: fIcon, xHotspot, yHotspot, then hbmMask (16) and
/// hbmColor (24).
extern "win64" fn CreateIconIndirect(info: u64) -> u64 {
    if info == 0 {
        return 0;
    }
    let cursor = rd32(info, 0) == 0;
    let hot = (rd32(info, 4) as i32, rd32(info, 8) as i32);
    let (mask, colour) = (rd64(info, 16), rd64(info, 24));
    let Some(mut icon) = icons::from_bitmaps(colour, mask, cursor, hot) else { return 0 };
    if !cursor {
        icon.hot = (icon.width / 2, icon.height / 2);
    }
    icons::add(icon)
}

extern "win64" fn GetIconInfo(h: u64, info: u64) -> BOOL {
    let Some(icon) = icons::get(h) else { return FALSE };
    if info == 0 {
        return FALSE;
    }
    let (colour, mask) = icons::to_bitmaps(icon);
    let icon = icons::get(h).unwrap();
    wr32(info, 0, (!icon.cursor) as u32);
    let hot = if icon.cursor { icon.hot } else { (icon.width / 2, icon.height / 2) };
    wr32(info, 4, hot.0 as u32);
    wr32(info, 8, hot.1 as u32);
    wr32(info, 12, 0);
    wr64(info, 16, mask);
    wr64(info, 24, colour);
    TRUE
}

/// Rows of a monochrome or 32-bit picture as `CreateIcon` takes them:
/// top-down, each padded to 16 bits.
fn rows(p: u64, w: i32, h: i32, bpp: u32) -> alloc::vec::Vec<u32> {
    let stride = (w as usize * bpp as usize).div_ceil(16) * 2;
    let data = bytes(p, (stride * h as usize) as u32);
    let mut out = alloc::vec::Vec::with_capacity((w * h) as usize);
    for y in 0..h as usize {
        let line = &data[y * stride..(y + 1) * stride];
        for x in 0..w as usize {
            out.push(match bpp {
                1 => {
                    if line[x / 8] & (0x80 >> (x % 8)) != 0 {
                        0xffffff
                    } else {
                        0
                    }
                }
                _ => u32::from_le_bytes(line[x * 4..x * 4 + 4].try_into().unwrap()),
            });
        }
    }
    out
}

fn make(w: i32, h: i32, bpp: u32, and: u64, xor: u64, cursor: bool, hot: (i32, i32)) -> u64 {
    if w <= 0 || h <= 0 || w > 256 || h > 256 || and == 0 || xor == 0 || !(bpp == 1 || bpp == 32) {
        return 0;
    }
    let mask = rows(and, w, h, 1);
    let colours = rows(xor, w, h, bpp);
    let mbits = gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(w, h, &mask, false)));
    let cbits = gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(w, h, &colours, false)));
    let icon = icons::from_bitmaps(cbits, mbits, cursor, hot).map_or(0, icons::add);
    gdi::delete(mbits);
    gdi::delete(cbits);
    icon
}

extern "win64" fn CreateIcon(
    _instance: u64,
    w: i32,
    h: i32,
    planes: u8,
    bits_pixel: u8,
    and: u64,
    xor: u64,
) -> u64 {
    make(w, h, planes as u32 * bits_pixel as u32, and, xor, false, (w / 2, h / 2))
}

extern "win64" fn CreateCursor(
    _instance: u64,
    hot_x: i32,
    hot_y: i32,
    w: i32,
    h: i32,
    and: u64,
    xor: u64,
) -> u64 {
    make(w, h, 1, and, xor, true, (hot_x, hot_y))
}

extern "win64" fn CopyIcon(h: u64) -> u64 {
    icons::copy(h, 0, 0)
}

extern "win64" fn CopyImage(h: u64, kind: u32, w: i32, ht: i32, flags: u32) -> u64 {
    match kind {
        IMAGE_ICON | IMAGE_CURSOR => {
            let (w, ht) = if flags & LR_DEFAULTSIZE != 0 {
                (if w == 0 { ICON_SIZE } else { w }, if ht == 0 { ICON_SIZE } else { ht })
            } else {
                (w, ht)
            };
            icons::copy(h, w, ht)
        }
        IMAGE_BITMAP => {
            let Some(gdi::Object::Bitmap(b)) = gdi::get(h) else { return 0 };
            let (bw, bh, px) = (b.width, b.height, b.top_down());
            let (nw, nh) = (if w > 0 { w } else { bw }, if ht > 0 { ht } else { bh });
            let px = icons::scale(&px, bw, bh, nw, nh);
            let dib = flags & LR_CREATEDIBSECTION != 0;
            gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(nw, nh, &px, dib)))
        }
        _ => 0,
    }
}

extern "win64" fn DestroyIcon(h: u64) -> BOOL {
    icons::destroy(h) as BOOL
}

extern "win64" fn DestroyCursor(h: u64) -> BOOL {
    icons::destroy(h) as BOOL
}

// ---- Drawing ----------------------------------------------------------------------

extern "win64" fn DrawIconEx(
    dc: u64,
    x: i32,
    y: i32,
    icon: u64,
    w: i32,
    h: i32,
    _step: u32,
    brush: u64,
    flags: u32,
) -> BOOL {
    let brush = if brush != 0 { super::user32::brush_colour(brush) } else { None };
    icons::draw(dc, x, y, icon, w, h, brush, flags) as BOOL
}

extern "win64" fn DrawIcon(dc: u64, x: i32, y: i32, icon: u64) -> BOOL {
    // DI_NORMAL | DI_COMPAT | DI_DEFAULTSIZE
    icons::draw(dc, x, y, icon, 0, 0, None, 3 | 4 | icons::DI_DEFAULTSIZE) as BOOL
}

// ---- The cursor ----------------------------------------------------------------------

extern "win64" fn SetCursor(h: u64) -> u64 {
    icons::set_cursor(h)
}

extern "win64" fn GetCursor() -> u64 {
    icons::current()
}

extern "win64" fn ShowCursor(show: BOOL) -> i32 {
    icons::show_cursor(show != 0)
}

/// `CURSORINFO`: cbSize, flags (`CURSOR_SHOWING` 1), hCursor (8) and
/// the position (16).
extern "win64" fn GetCursorInfo(info: u64) -> BOOL {
    if info == 0 {
        return FALSE;
    }
    let showing = icons::show_count() >= 0;
    wr32(info, 4, showing as u32);
    wr64(info, 8, icons::current());
    let (x, y) = user::cursor();
    wr32(info, 16, x as u32);
    wr32(info, 20, y as u32);
    TRUE
}

/// `DefWindowProc` for `WM_SETCURSOR`: a child asks its parent first;
/// over the client area the class cursor of the window under the
/// pointer is set. A parent asked for a child (`wparam` is the child)
/// only passes the question on up. Returns TRUE when the cursor was
/// chosen.
pub(crate) fn def_set_cursor(h: u64, wparam: u64, lparam: u64) -> i64 {
    let Some(w) = user::window(h) else { return 0 };
    let (parent, class, child) = (w.parent, w.class, w.style & crate::user::ws::CHILD != 0);
    if child && parent != 0 {
        let u = user::window(parent).is_some_and(|p| p.unicode);
        if user::send(parent, crate::user::wm::SETCURSOR, wparam, lparam, u) != 0 {
            return 1;
        }
    }
    if wparam != h {
        return 0;
    }
    icons::choosing_for(user::top_of(h).unwrap_or(h));
    let hit = (lparam & 0xffff) as i16;
    if hit == 1 {
        // HTCLIENT
        let cursor = user::class(class).map_or(0, |c| c.cursor);
        if cursor != 0 {
            icons::set_cursor(cursor);
            return 1;
        }
        return 0;
    }
    if hit >= 0 {
        // The frame and the title bar: the arrow.
        icons::set_cursor(icons::load(
            0,
            &Id::Num(icons::IDC_ARROW),
            true,
            ICON_SIZE,
            ICON_SIZE,
            true,
        ));
    }
    0
}
