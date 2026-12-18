//! Icons and cursors (`HICON`, `HCURSOR`), written from Microsoft's
//! public documentation of the icon resource and `.ico`/`.cur` file
//! formats and of the USER32 icon functions.
//!
//! An icon is a picture of `0xAARRGGBB` pixels; a cursor is an icon with
//! a hot spot. Both come from group resources (`RT_GROUP_ICON`,
//! `RT_GROUP_CURSOR`) that list the same picture in several sizes and
//! depths, from `.ico`/`.cur` files, from bitmaps (`CreateIconIndirect`)
//! or are the standard ones (`IDI_*`, `IDC_*`), drawn here in code. Each
//! picture is a PNG or a DIB of twice the height: the colours, then a
//! 1-bit AND mask that makes pixels transparent. A 32-bit DIB with any
//! alpha uses its alpha instead of the mask.
//!
//! The display server shows one of its own pointer shapes; a standard
//! cursor maps to the matching shape, a program's own cursor to the
//! arrow (ADR-0013).
//!
//! All of this state is protected by the winrun lock (see `threads`).

use crate::comctl::Global;
use crate::gdi;
use crate::resources::{self, Id};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::display as d;

pub const RT_CURSOR: u16 = 1;
pub const RT_BITMAP: u16 = 2;
pub const RT_ICON: u16 = 3;
pub const RT_GROUP_CURSOR: u16 = 12;
pub const RT_GROUP_ICON: u16 = 14;

/// `LoadImage` flags.
pub const LR_LOADFROMFILE: u32 = 0x10;
pub const LR_DEFAULTSIZE: u32 = 0x40;
pub const LR_CREATEDIBSECTION: u32 = 0x2000;
pub const LR_SHARED: u32 = 0x8000;

/// The size programs get by default (`SM_CXICON`).
pub const ICON_SIZE: i32 = 32;

/// The first standard icon and cursor numbers (`IDI_APPLICATION`,
/// `IDC_ARROW`; both 32512).
pub const IDC_ARROW: u16 = 32512;

pub struct Icon {
    pub width: i32,
    pub height: i32,
    /// `0xAARRGGBB`, top-down.
    pub px: Vec<u32>,
    pub hot: (i32, i32),
    pub cursor: bool,
    /// The display pointer shape it shows as (`POINTER_*`).
    pub pointer: u64,
    /// Loaded with `LR_SHARED` (or by `LoadIcon`/`LoadCursor`): owned by
    /// the system, `DestroyIcon` leaves it.
    pub shared: bool,
}

/// Handles: a range of their own, apart from windows and GDI objects.
const HANDLE_BASE: u64 = 0x0007_0000;
const MAX_ICONS: usize = 0x4000;

struct State {
    icons: Vec<Option<Icon>>,
    /// Shared icons by where they came from: module, cursor, name, size.
    shared: BTreeMap<(u64, bool, String, i32, i32), u64>,
    /// `SetCursor` and `ShowCursor`.
    current: u64,
    show_count: i32,
    /// The pointer shape last sent for each top-level window.
    sent: BTreeMap<u64, u64>,
    /// The top-level window whose `WM_SETCURSOR` chose the cursor last.
    hint: u64,
    /// `WM_SETICON`: big and small icon of each window.
    window_icons: BTreeMap<u64, (u64, u64)>,
}

static STATE: Global<State> = Global::new(State {
    icons: Vec::new(),
    shared: BTreeMap::new(),
    current: 0,
    show_count: 0,
    sent: BTreeMap::new(),
    hint: 0,
    window_icons: BTreeMap::new(),
});

fn state() -> &'static mut State {
    STATE.get()
}

pub fn add(icon: Icon) -> u64 {
    let s = state();
    let i = match s.icons.iter().position(Option::is_none) {
        Some(i) => i,
        None if s.icons.len() < MAX_ICONS => {
            s.icons.push(None);
            s.icons.len() - 1
        }
        None => return 0,
    };
    s.icons[i] = Some(icon);
    HANDLE_BASE + i as u64 * 4
}

pub fn get(h: u64) -> Option<&'static mut Icon> {
    let off = h.checked_sub(HANDLE_BASE)?;
    if off % 4 != 0 {
        return None;
    }
    state().icons.get_mut((off / 4) as usize)?.as_mut()
}

/// `DestroyIcon`/`DestroyCursor`: shared ones stay (and succeed).
pub fn destroy(h: u64) -> bool {
    let Some(icon) = get(h) else { return false };
    if icon.shared {
        return true;
    }
    let s = state();
    s.icons[((h - HANDLE_BASE) / 4) as usize] = None;
    if s.current == h {
        s.current = 0;
    }
    true
}

/// A copy of `h` at `w` x `h` (0 keeps the size), not shared.
pub fn copy(h: u64, w: i32, ht: i32) -> u64 {
    let Some(src) = get(h) else { return 0 };
    let (nw, nh) = (if w > 0 { w } else { src.width }, if ht > 0 { ht } else { src.height });
    let px = scale(&src.px, src.width, src.height, nw, nh);
    let hot = (src.hot.0 * nw / src.width.max(1), src.hot.1 * nh / src.height.max(1));
    let (cursor, pointer) = (src.cursor, src.pointer);
    add(Icon { width: nw, height: nh, px, hot, cursor, pointer, shared: false })
}

/// Nearest-neighbour scaling of top-down pixels.
pub fn scale(px: &[u32], w: i32, h: i32, nw: i32, nh: i32) -> Vec<u32> {
    if (nw, nh) == (w, h) {
        return px.to_vec();
    }
    let mut out = Vec::with_capacity((nw * nh) as usize);
    for y in 0..nh {
        let sy = (y as i64 * h as i64 / nh as i64) as i32;
        for x in 0..nw {
            let sx = (x as i64 * w as i64 / nw as i64) as i32;
            out.push(px.get((sy * w + sx) as usize).copied().unwrap_or(0));
        }
    }
    out
}

// ---- Pictures ------------------------------------------------------------------

fn u16_at(b: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?))
}

fn u32_at(b: &[u8], at: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?))
}

/// One picture of an icon or cursor: a PNG, or a DIB of twice the
/// height (colours, then the AND mask). Returns the size and the
/// `0xAARRGGBB` pixels.
pub fn decode_picture(b: &[u8]) -> Option<(i32, i32, Vec<u32>)> {
    if b.starts_with(b"\x89PNG") {
        let img = foddi_image::png::decode(b, 1024 * 1024).ok()?;
        return Some((img.width as i32, img.height as i32, img.pixels));
    }
    let header = u32_at(b, 0)? as usize;
    let w = u32_at(b, 4)? as i32;
    let raw_h = u32_at(b, 8)? as i32;
    let bpp = u16_at(b, 14)? as usize;
    if header < 40 || w <= 0 || w > 1024 || raw_h <= 1 || raw_h > 2048 {
        return None;
    }
    let h = raw_h / 2;
    // The colours: the same DIB with half the height.
    let mut half = b.to_vec();
    half[8..12].copy_from_slice(&h.to_le_bytes());
    let (_, _, colours) = gdi::decode_dib(&half)?;
    let compression = u32_at(b, 16)?;
    let used = u32_at(b, 32)? as usize;
    let mut at = header;
    if compression == 3 && header == 40 {
        at += 12;
    }
    if bpp <= 8 {
        at += if used == 0 { 1usize << bpp } else { used.min(256) } * 4;
    }
    let stride = (w as usize * bpp).div_ceil(32) * 4;
    let xor = at;
    let and = xor + stride * h as usize;
    let mask_stride = (w as usize).div_ceil(32) * 4;
    let has_alpha = bpp == 32
        && (0..h as usize).any(|r| {
            (0..w as usize).any(|x| b.get(xor + r * stride + x * 4 + 3).is_some_and(|&a| a != 0))
        });
    let mut out = alloc::vec![0u32; (w * h) as usize];
    for row in 0..h as usize {
        let y = h as usize - 1 - row;
        for x in 0..w as usize {
            let alpha = if has_alpha {
                b[xor + row * stride + x * 4 + 3] as u32
            } else {
                let m = b.get(and + row * mask_stride + x / 8).copied().unwrap_or(0);
                if m & (0x80 >> (x % 8)) != 0 { 0 } else { 255 }
            };
            out[y * w as usize + x] = alpha << 24 | colours[y * w as usize + x];
        }
    }
    Some((w, h, out))
}

/// An icon or cursor from the bytes of one `RT_ICON`/`RT_CURSOR`
/// resource (a cursor's starts with its hot spot) at `w` x `h` (0 keeps
/// the picture's size).
pub fn from_resource(b: &[u8], cursor: bool, w: i32, h: i32) -> Option<Icon> {
    let (hot, pic) = if cursor {
        ((u16_at(b, 0)? as i32, u16_at(b, 2)? as i32), b.get(4..)?)
    } else {
        ((0, 0), b)
    };
    let (pw, ph, px) = decode_picture(pic)?;
    Some(finish(pw, ph, px, hot, cursor, w, h))
}

fn finish(pw: i32, ph: i32, px: Vec<u32>, hot: (i32, i32), cursor: bool, w: i32, h: i32) -> Icon {
    let (nw, nh) = (if w > 0 { w } else { pw }, if h > 0 { h } else { ph });
    let px = scale(&px, pw, ph, nw, nh);
    let hot = (hot.0 * nw / pw.max(1), hot.1 * nh / ph.max(1));
    Icon { width: nw, height: nh, px, hot, cursor, pointer: d::POINTER_ARROW, shared: false }
}

/// A candidate picture of a directory: size, bits per pixel and where it
/// is (resource id or file offset), with its length.
#[derive(Clone, Copy)]
struct Entry {
    w: i32,
    h: i32,
    bpp: u32,
    id: u32,
    len: u32,
    hot: (i32, i32),
}

/// The best picture for `w` x `h`: the closest size (a larger one
/// rather than a smaller one at the same distance), then the most bits
/// per pixel.
fn best(entries: &[Entry], w: i32, h: i32) -> Option<Entry> {
    let (w, h) = (if w > 0 { w } else { ICON_SIZE }, if h > 0 { h } else { ICON_SIZE });
    entries.iter().copied().min_by_key(|e| {
        let dist = (e.w - w).abs() + (e.h - h).abs();
        let smaller = (e.w < w) as i32;
        (dist, smaller, u32::MAX - e.bpp)
    })
}

/// The entries of a group resource (`GRPICONDIR`: 6 bytes, then
/// 14-byte entries ending in the `RT_ICON`/`RT_CURSOR` id).
fn group_entries(b: &[u8], cursor: bool) -> Vec<Entry> {
    let count = u16_at(b, 4).unwrap_or(0) as usize;
    let mut out = Vec::new();
    for i in 0..count {
        let e = 6 + i * 14;
        let (Some(id), Some(len)) = (u16_at(b, e + 12), u32_at(b, e + 8)) else { break };
        let (w, h) = if cursor {
            // Cursor groups keep the DIB's doubled height.
            (u16_at(b, e).unwrap_or(0) as i32, u16_at(b, e + 2).unwrap_or(0) as i32 / 2)
        } else {
            let side = |v: u8| if v == 0 { 256 } else { v as i32 };
            (side(b[e]), side(b[e + 1]))
        };
        let bpp = u16_at(b, e + 6).unwrap_or(0) as u32;
        out.push(Entry { w, h, bpp, id: id as u32, len, hot: (0, 0) });
    }
    out
}

/// `LookupIconIdFromDirectoryEx`: the resource id of the best picture of
/// group resource `b` for `w` x `h`.
pub fn lookup_id(b: &[u8], cursor: bool, w: i32, h: i32) -> u32 {
    best(&group_entries(b, cursor), w, h).map_or(0, |e| e.id)
}

fn id_key(name: &Id) -> String {
    match name {
        Id::Num(n) => alloc::format!("#{n}"),
        Id::Name(s) => s.to_ascii_uppercase(),
    }
}

/// An icon or cursor of module `module` named `name`, at `w` x `h` (0:
/// the picture's own size, chosen for 32 x 32). Module 0 means the
/// system's standard ones.
pub fn load(module: u64, name: &Id, cursor: bool, w: i32, h: i32, shared: bool) -> u64 {
    let key = (module, cursor, id_key(name), w, h);
    if shared && let Some(&h) = state().shared.get(&key) {
        return h;
    }
    let found = match (module, name) {
        (0, Id::Num(n)) => standard(*n, cursor, w, h),
        (0, Id::Name(_)) => None,
        _ => load_resource(module, name, cursor, w, h),
    };
    let Some(mut icon) = found else { return 0 };
    icon.shared = shared;
    let handle = add(icon);
    if shared && handle != 0 {
        state().shared.insert(key, handle);
    }
    handle
}

fn load_resource(module: u64, name: &Id, cursor: bool, w: i32, h: i32) -> Option<Icon> {
    let (group, single) =
        if cursor { (RT_GROUP_CURSOR, RT_CURSOR) } else { (RT_GROUP_ICON, RT_ICON) };
    let hrsrc = resources::find(module, &Id::Num(group), name, None)?;
    let (at, size) = resources::data(hrsrc, module)?;
    // SAFETY: the resource's bytes in the mapped image.
    let dir = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
    let e = best(&group_entries(dir, cursor), w, h)?;
    let hrsrc = resources::find(module, &Id::Num(single), &Id::Num(e.id as u16), None)?;
    let (at, size) = resources::data(hrsrc, module)?;
    // SAFETY: as above.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
    from_resource(bytes, cursor, w, h)
}

/// An icon or cursor from the bytes of a `.ico` or `.cur` file (a 6-byte
/// header, then 16-byte entries pointing at the pictures).
pub fn from_file(b: &[u8], w: i32, h: i32) -> Option<Icon> {
    let kind = u16_at(b, 2)?;
    let cursor = kind == 2;
    if u16_at(b, 0)? != 0 || !(kind == 1 || cursor) {
        return None;
    }
    let count = u16_at(b, 4)? as usize;
    let mut entries = Vec::new();
    for i in 0..count {
        let e = 6 + i * 16;
        let side = |v: u8| if v == 0 { 256 } else { v as i32 };
        let (ew, eh) = (side(*b.get(e)?), side(*b.get(e + 1)?));
        let (p, q) = (u16_at(b, e + 4)?, u16_at(b, e + 6)?);
        let (len, offset) = (u32_at(b, e + 8)?, u32_at(b, e + 12)?);
        let (bpp, hot) = if cursor { (0, (p as i32, q as i32)) } else { (q as u32, (0, 0)) };
        entries.push(Entry { w: ew, h: eh, bpp, id: offset, len, hot });
    }
    let e = best(&entries, w, h)?;
    let pic = b.get(e.id as usize..(e.id as usize).checked_add(e.len as usize)?)?;
    let (pw, ph, px) = decode_picture(pic)?;
    Some(finish(pw, ph, px, e.hot, cursor, w, h))
}

// ---- Bitmaps --------------------------------------------------------------------

/// `CreateIconIndirect`: an icon from a colour bitmap and a mask (black
/// keeps a pixel, white makes it transparent). Without a colour bitmap
/// the mask is twice as high: AND mask on top, monochrome XOR below.
pub fn from_bitmaps(colour: u64, mask: u64, cursor: bool, hot: (i32, i32)) -> Option<Icon> {
    let bits = |h: u64| match gdi::get(h) {
        Some(gdi::Object::Bitmap(b)) => Some((b.width, b.height, b.top_down())),
        _ => None,
    };
    let (mw, mh, mpx) = bits(mask)?;
    let (w, h, px) = match bits(colour) {
        Some(c) => c,
        None => {
            let h = mh / 2;
            (mw, h, mpx[(mw * h) as usize..].to_vec())
        }
    };
    let has_alpha = px.iter().any(|p| p >> 24 != 0);
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            let c = px[(y * w + x) as usize];
            let m = if x < mw && y < mh { mpx[(y * mw + x) as usize] & 0xffffff } else { 0 };
            let alpha = if has_alpha {
                c >> 24
            } else if m != 0 {
                0
            } else {
                255
            };
            out.push(alpha << 24 | c & 0x00ff_ffff);
        }
    }
    Some(Icon {
        width: w,
        height: h,
        px: out,
        hot,
        cursor,
        pointer: d::POINTER_ARROW,
        shared: false,
    })
}

/// `GetIconInfo`: new colour and mask bitmaps of `h` (the caller owns
/// them).
pub fn to_bitmaps(icon: &Icon) -> (u64, u64) {
    let (w, h) = (icon.width, icon.height);
    let mask: Vec<u32> =
        icon.px.iter().map(|p| if p >> 24 == 0 { 0x00ff_ffff } else { 0 }).collect();
    let colour = gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(w, h, &icon.px, true)));
    let mask = gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(w, h, &mask, false)));
    (colour, mask)
}

/// A bitmap resource (`LoadBitmap`, `LoadImage` with `IMAGE_BITMAP`)
/// or the bytes of a `.bmp` file, as a GDI bitmap.
pub fn bitmap_from_dib(b: &[u8], dib_section: bool, w: i32, h: i32) -> u64 {
    let b = if b.starts_with(b"BM") { b.get(14..).unwrap_or(&[]) } else { b };
    let Some((bw, bh, px)) = gdi::decode_dib(b) else { return 0 };
    let (nw, nh) = (if w > 0 { w } else { bw }, if h > 0 { h } else { bh });
    let px = scale(&px, bw, bh, nw, nh);
    gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(nw, nh, &px, dib_section)))
}

// ---- Drawing --------------------------------------------------------------------

pub const DI_MASK: u32 = 1;
pub const DI_IMAGE: u32 = 2;
pub const DI_DEFAULTSIZE: u32 = 8;

/// `DrawIconEx`: `icon` at logical (x, y), `w` x `h` (0: its own size,
/// or the default size with `DI_DEFAULTSIZE`), over `brush` if not 0.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    dc: u64,
    x: i32,
    y: i32,
    icon: u64,
    w: i32,
    h: i32,
    brush: Option<u32>,
    flags: u32,
) -> bool {
    let (Some(icon), Some(dc)) = (get(icon), gdi::dc(dc)) else { return false };
    let size = |v: i32, own: i32| match v {
        0 if flags & DI_DEFAULTSIZE != 0 => ICON_SIZE,
        0 => own,
        v => v,
    };
    let (w, h) = (size(w, icon.width), size(h, icon.height));
    if let Some(colour) = brush {
        dc.fill_rect(x, y, x + w, y + h, colour);
    }
    let px = scale(&icon.px, icon.width, icon.height, w, h);
    let px: Vec<u32> = match flags & (DI_MASK | DI_IMAGE) {
        // The mask alone: black where the icon is, white elsewhere.
        DI_MASK => {
            px.iter().map(|p| if p >> 24 == 0 { 0xffff_ffff } else { 0xff00_0000 }).collect()
        }
        // The image alone: every pixel, opaque.
        DI_IMAGE => px.iter().map(|p| p | 0xff00_0000).collect(),
        _ => px,
    };
    gdi::draw_argb(dc, x, y, w, h, &px);
    true
}

// ---- Standard icons and cursors -----------------------------------------------------

/// The display shape for standard cursor `id` (`IDC_*`).
fn pointer_of(id: u16) -> Option<u64> {
    Some(match id {
        32512 => d::POINTER_ARROW,                // IDC_ARROW
        32513 => d::POINTER_TEXT,                 // IDC_IBEAM
        32514 | 32650 => d::POINTER_WAIT,         // IDC_WAIT, IDC_APPSTARTING
        32515 => d::POINTER_CROSS,                // IDC_CROSS
        32516 | 32651 => d::POINTER_ARROW,        // IDC_UPARROW, IDC_HELP
        32640 | 32646 => d::POINTER_MOVE,         // IDC_SIZE, IDC_SIZEALL
        32641 => d::POINTER_ARROW,                // IDC_ICON
        32642 => d::POINTER_RESIZE_NWSE,          // IDC_SIZENWSE
        32643 => d::POINTER_RESIZE_NESW,          // IDC_SIZENESW
        32644 => d::POINTER_RESIZE_EW,            // IDC_SIZEWE
        32645 => d::POINTER_RESIZE_NS,            // IDC_SIZENS
        32648 => d::POINTER_NO,                   // IDC_NO
        32649 | 32671 | 32672 => d::POINTER_HAND, // IDC_HAND, IDC_PIN, IDC_PERSON
        _ => return None,
    })
}

/// An arrow for the pictures of the standard cursors (`DrawIcon` of an
/// `IDC_*` cursor): B outline, W fill.
const ARROW: [&[u8]; 16] = [
    b"B          ",
    b"BB         ",
    b"BWB        ",
    b"BWWB       ",
    b"BWWWB      ",
    b"BWWWWB     ",
    b"BWWWWWB    ",
    b"BWWWWWWB   ",
    b"BWWWWWWWB  ",
    b"BWWWWWWWWB ",
    b"BWWWWWBBBBB",
    b"BWWBWWB    ",
    b"BWB BWWB   ",
    b"BB  BWWB   ",
    b"B    BWWB  ",
    b"     BBBB  ",
];

/// A glyph drawn on the standard icons: `#` is the mark.
const QUESTION: [&[u8]; 12] = [
    b" #### ", b"##  ##", b"    ##", b"   ## ", b"  ##  ", b"  ##  ", b"  ##  ", b"      ",
    b"  ##  ", b"  ##  ", b"      ", b"      ",
];
const EXCLAIM: [&[u8]; 12] = [
    b"  ##  ", b"  ##  ", b"  ##  ", b"  ##  ", b"  ##  ", b"  ##  ", b"  ##  ", b"      ",
    b"  ##  ", b"  ##  ", b"      ", b"      ",
];
const INFO: [&[u8]; 12] = [
    b"  ##  ", b"  ##  ", b"      ", b" ###  ", b"  ##  ", b"  ##  ", b"  ##  ", b"  ##  ",
    b"  ##  ", b" #### ", b"      ", b"      ",
];

/// Standard icon `id` (`IDI_*`) or cursor (`IDC_*`) at `w` x `h`.
pub fn standard(id: u16, cursor: bool, w: i32, h: i32) -> Option<Icon> {
    let n = ICON_SIZE;
    let mut px = alloc::vec![0u32; (n * n) as usize];
    let mut put = |x: i32, y: i32, c: u32| {
        if (0..n).contains(&x) && (0..n).contains(&y) {
            px[(y * n + x) as usize] = 0xff00_0000 | c;
        }
    };
    let (pointer, hot) = if cursor {
        let pointer = pointer_of(id)?;
        for (y, row) in ARROW.iter().enumerate() {
            for (x, &c) in row.iter().enumerate() {
                match c {
                    b'B' => put(x as i32, y as i32, 0x0f1115),
                    b'W' => put(x as i32, y as i32, 0xffffff),
                    _ => {}
                }
            }
        }
        (pointer, (0, 0))
    } else {
        // Circles and a triangle with a mark, in the colours of the
        // message box icons; the application icon is a small window.
        let disc = |put: &mut dyn FnMut(i32, i32, u32), colour: u32| {
            for y in 0..n {
                for x in 0..n {
                    let (dx, dy) = (x * 2 - n + 1, y * 2 - n + 1);
                    if dx * dx + dy * dy <= (n - 2) * (n - 2) {
                        put(x, y, colour);
                    }
                }
            }
        };
        let glyph = |put: &mut dyn FnMut(i32, i32, u32), g: &[&[u8]; 12], colour: u32, top: i32| {
            for (y, row) in g.iter().enumerate() {
                for (x, &c) in row.iter().enumerate() {
                    if c == b'#' {
                        for (ox, oy) in [(0, 0), (1, 0), (0, 1), (1, 1)] {
                            put(10 + x as i32 * 2 + ox, top + y as i32 * 2 + oy, colour);
                        }
                    }
                }
            }
        };
        match id {
            32513 => {
                // IDI_HAND (IDI_ERROR): a red disc with a white cross.
                disc(&mut put, 0xd13438);
                for i in 9..23 {
                    for t in 0..3 {
                        put(i + t - 1, i, 0xffffff);
                        put(n - i + t - 2, i, 0xffffff);
                    }
                }
            }
            32514 => {
                disc(&mut put, 0x0063b1); // IDI_QUESTION
                glyph(&mut put, &QUESTION, 0xffffff, 5);
            }
            32515 => {
                // IDI_EXCLAMATION (IDI_WARNING): a yellow triangle.
                for y in 2..30 {
                    let half = (y - 2) / 2 + 1;
                    for x in 16 - half..16 + half {
                        put(x, y, 0xfcd116);
                    }
                }
                glyph(&mut put, &EXCLAIM, 0x000000, 7);
            }
            32516 => {
                disc(&mut put, 0x0063b1); // IDI_ASTERISK (IDI_INFORMATION)
                glyph(&mut put, &INFO, 0xffffff, 5);
            }
            32512 | 32517 | 32518 => {
                // IDI_APPLICATION, IDI_WINLOGO, IDI_SHIELD: a window.
                for y in 4..28 {
                    for x in 2..30 {
                        let edge = x == 2 || x == 29 || y == 4 || y == 27;
                        put(
                            x,
                            y,
                            if edge {
                                0x505050
                            } else if y < 10 {
                                0x0063b1
                            } else {
                                0xffffff
                            },
                        );
                    }
                }
            }
            _ => return None,
        }
        (d::POINTER_ARROW, (0, 0))
    };
    let mut icon = finish(n, n, px, hot, cursor, w, h);
    icon.pointer = pointer;
    Some(icon)
}

// ---- The cursor ----------------------------------------------------------------------

/// `SetCursor`: makes `h` the cursor (0 hides it) and returns the one
/// before. The display shows it over the window holding the pointer.
pub fn set_cursor(h: u64) -> u64 {
    let s = state();
    let old = s.current;
    s.current = h;
    apply();
    old
}

pub fn current() -> u64 {
    state().current
}

/// `ShowCursor`: the display counter, shown while it is not negative.
pub fn show_cursor(show: bool) -> i32 {
    let s = state();
    s.show_count += if show { 1 } else { -1 };
    let n = s.show_count;
    apply();
    n
}

/// Sends the shape of the current cursor to the display for the window
/// holding the pointer, when it changed.
fn apply() {
    let s = state();
    let pointer = if s.show_count < 0 || s.current == 0 {
        d::POINTER_NONE
    } else {
        get(s.current).map_or(d::POINTER_ARROW, |i| i.pointer)
    };
    // The window under the pointer; before the pointer reached one, the
    // window that last chose the cursor, or the active window.
    let top = match crate::user::pointer_window() {
        0 if s.hint != 0 && crate::user::window(s.hint).is_some() => s.hint,
        0 => crate::user::active(),
        h => h,
    };
    if top == 0 || s.sent.get(&top) == Some(&pointer) {
        return;
    }
    s.sent.insert(top, pointer);
    crate::user::set_pointer(top, pointer);
}

/// `WM_SETCURSOR` for a window of top-level window `top`: the cursor it
/// chooses shows there.
pub fn choosing_for(top: u64) {
    state().hint = top;
}

/// A window went away: forget what was sent for it and its icons.
pub fn window_gone(h: u64) {
    let s = state();
    s.sent.remove(&h);
    s.window_icons.remove(&h);
    if s.hint == h {
        s.hint = 0;
    }
}

/// `WM_SETICON`: `which` 0 small, 1 big; returns the icon before.
pub fn set_window_icon(hwnd: u64, which: u64, icon: u64) -> u64 {
    let e = state().window_icons.entry(hwnd).or_insert((0, 0));
    let slot = if which == 1 { &mut e.0 } else { &mut e.1 };
    core::mem::replace(slot, icon)
}

/// `WM_GETICON`: `which` 0 small, 1 big, 2 small or else the big one.
pub fn window_icon(hwnd: u64, which: u64) -> u64 {
    let (big, small) = state().window_icons.get(&hwnd).copied().unwrap_or((0, 0));
    match which {
        1 => big,
        0 => small,
        _ => {
            if small != 0 {
                small
            } else {
                big
            }
        }
    }
}

/// The `ShowCursor` counter.
pub fn show_count() -> i32 {
    state().show_count
}

/// An icon from `0xAARRGGBB` pixels (image lists' `ImageList_GetIcon`).
pub fn from_pixels(w: i32, h: i32, px: Vec<u32>) -> u64 {
    let hot = (w / 2, h / 2);
    add(Icon {
        width: w,
        height: h,
        px,
        hot,
        cursor: false,
        pointer: d::POINTER_ARROW,
        shared: false,
    })
}
