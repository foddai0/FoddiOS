//! Image lists (`HIMAGELIST`): rows of same-sized images with an
//! optional mask, drawn into device contexts by `ImageList_Draw(Ex)`
//! and by the toolbar.
//!
//! Each image is kept as its own block of pixels with a transparency
//! flag per pixel, taken from a mask bitmap (white is transparent) or
//! from a colour (`ImageList_AddMasked`). Without `ILC_MASK` images are
//! drawn whole.

use super::{CLR_DEFAULT, CLR_NONE, Global, glyphs};
use crate::controls::ACCENT;
use crate::gdi::{self, Object};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;

pub const ILC_MASK: u32 = 0x1;

pub const ILD_TRANSPARENT: u32 = 0x1;
pub const ILD_BLEND25: u32 = 0x2;
pub const ILD_BLEND50: u32 = 0x4;
pub const ILD_MASK: u32 = 0x10;

/// Handles are small even numbers in their own range.
const HANDLE_BASE: u64 = 0x4d49_0000;

pub struct ImageList {
    pub w: i32,
    pub h: i32,
    pub flags: u32,
    pub images: Vec<glyphs::Image>,
    /// Background colour (COLORREF) or `CLR_NONE`.
    pub bk: u32,
}

struct State {
    lists: BTreeMap<u64, ImageList>,
    next: u64,
}

static STATE: Global<State> = Global::new(State { lists: BTreeMap::new(), next: 0 });

/// `ImageList_Create`.
pub fn create(w: i32, h: i32, flags: u32) -> u64 {
    if w <= 0 || h <= 0 || w > 1024 || h > 1024 {
        return 0;
    }
    let s = STATE.get();
    s.next += 1;
    let handle = HANDLE_BASE + s.next * 8;
    s.lists.insert(handle, ImageList { w, h, flags, images: Vec::new(), bk: CLR_NONE });
    handle
}

pub fn get(h: u64) -> Option<&'static mut ImageList> {
    STATE.get().lists.get_mut(&h)
}

pub fn destroy(h: u64) -> bool {
    STATE.get().lists.remove(&h).is_some()
}

/// `ImageList_Duplicate`.
pub fn duplicate(h: u64) -> u64 {
    let Some(l) = get(h) else { return 0 };
    let (w, hh, flags, images, bk) = (l.w, l.h, l.flags, l.images.clone(), l.bk);
    let n = create(w, hh, flags);
    if let Some(d) = get(n) {
        d.images = images;
        d.bk = bk;
    }
    n
}

/// The pixels of a bitmap object, top-down.
pub fn bitmap_pixels(hbm: u64) -> Option<(i32, i32, Vec<u32>)> {
    let Some(Object::Bitmap(b)) = gdi::get(hbm) else { return None };
    let px = b.pixels();
    let (w, h) = (px.width, px.height);
    let mut v = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        for x in 0..w {
            v.push(px.get(x, y).unwrap_or(0));
        }
    }
    Some((w, h, v))
}

/// How the transparent pixels of added images are found.
pub enum Mask<'a> {
    None,
    /// A mask of the same layout: non-black is transparent.
    Pixels(&'a [u32]),
    /// Pixels of this colour (0x00RRGGBB) are transparent.
    Colour(u32),
}

/// Cuts a strip of images out of `px` (`bw` by `bh`) and adds them.
/// Returns the index of the first one, or -1.
pub fn add_pixels(h: u64, bw: i32, bh: i32, px: &[u32], mask: Mask) -> i32 {
    let Some(l) = get(h) else { return -1 };
    let n = (bw / l.w).max(1);
    let first = l.images.len() as i32;
    let colour = match mask {
        Mask::Colour(c) if c == CLR_DEFAULT => Some(px.first().copied().unwrap_or(0)),
        Mask::Colour(c) => Some(c),
        _ => None,
    };
    for i in 0..n {
        let mut img = alloc::vec![0u32; (l.w * l.h) as usize];
        let mut m = alloc::vec![false; (l.w * l.h) as usize];
        for y in 0..l.h {
            for x in 0..l.w {
                let (sx, sy) = (i * l.w + x, y);
                let k = (y * l.w + x) as usize;
                if sx >= bw || sy >= bh {
                    m[k] = true;
                    continue;
                }
                let at = (sy * bw + sx) as usize;
                let p = px[at];
                img[k] = p;
                m[k] = match (&mask, colour) {
                    (_, Some(c)) => p == c,
                    (Mask::Pixels(mp), _) => mp.get(at).is_some_and(|&v| v & 0xffffff != 0),
                    _ => false,
                };
                // AddMasked turns the transparent pixels black, as the
                // documentation says.
                if colour.is_some() && m[k] {
                    img[k] = 0;
                }
            }
        }
        l.images.push((img, m));
    }
    first
}

/// `ImageList_Add` and `ImageList_AddMasked` with bitmap handles.
pub fn add_bitmap(h: u64, image: u64, mask_bitmap: u64, colour: Option<u32>) -> i32 {
    let Some((bw, bh, px)) = bitmap_pixels(image) else { return -1 };
    let mask_px = if mask_bitmap != 0 { bitmap_pixels(mask_bitmap).map(|m| m.2) } else { None };
    let mask = match (colour, &mask_px) {
        (Some(c), _) => Mask::Colour(if c == CLR_DEFAULT { c } else { gdi::pixel(c) }),
        (None, Some(m)) => Mask::Pixels(m),
        (None, None) => Mask::None,
    };
    add_pixels(h, bw, bh, &px, mask)
}

/// Adds the standard images `id` (`IDB_STD_SMALL_COLOR` ...), scaled to
/// the list's size. Returns the first index.
pub fn add_standard(h: u64, id: u32) -> i32 {
    let Some((size, images)) = glyphs::standard(id) else { return -1 };
    let Some(l) = get(h) else { return -1 };
    let first = l.images.len() as i32;
    for (px, mask) in images {
        let mut img = alloc::vec![0u32; (l.w * l.h) as usize];
        let mut m = alloc::vec![true; (l.w * l.h) as usize];
        for y in 0..l.h.min(size) {
            for x in 0..l.w.min(size) {
                let (k, at) = ((y * l.w + x) as usize, (y * size + x) as usize);
                img[k] = px[at];
                m[k] = mask[at];
            }
        }
        l.images.push((img, m));
    }
    first
}

/// Adds `n` empty (transparent) images; returns the first index.
pub fn add_blank(h: u64, n: usize) -> i32 {
    let Some(l) = get(h) else { return -1 };
    let first = l.images.len() as i32;
    let size = (l.w * l.h) as usize;
    for _ in 0..n {
        l.images.push((alloc::vec![0; size], alloc::vec![true; size]));
    }
    first
}

/// `ImageList_Draw(Ex)`: `bk` and `fg` as `rgbBk`/`rgbFg`
/// (`CLR_DEFAULT` for the list's own background and the highlight
/// colour). `dim` mixes the image with the button face, as disabled
/// toolbar buttons show it.
#[allow(clippy::too_many_arguments)]
pub fn draw(
    h: u64,
    i: i32,
    dc: u64,
    x: i32,
    y: i32,
    style: u32,
    bk: u32,
    fg: u32,
    dim: bool,
) -> bool {
    let Some(l) = get(h) else { return false };
    let Some((px, mask)) = l.images.get(i.max(0) as usize).filter(|_| i >= 0) else { return false };
    let Some(d) = gdi::dc(dc) else { return false };
    let bk = if bk == CLR_DEFAULT { l.bk } else { bk };
    let masked = l.flags & ILC_MASK != 0;
    if style & ILD_MASK != 0 {
        let m: Vec<u32> = mask.iter().map(|&t| if t && masked { 0xffffff } else { 0 }).collect();
        gdi::draw_pixels(d, x, y, l.w, l.h, &m, None, None);
        return true;
    }
    let transparent = masked && (style & ILD_TRANSPARENT != 0 || bk == CLR_NONE);
    if masked && !transparent {
        d.fill_rect(x, y, x + l.w, y + l.h, gdi::pixel(bk));
    }
    let blend = if style & ILD_BLEND50 != 0 {
        Some(128)
    } else if style & ILD_BLEND25 != 0 {
        Some(64)
    } else {
        None
    };
    let tint = match (blend, dim) {
        (_, true) => Some((crate::controls::FACE, 150)),
        (Some(a), false) if fg != CLR_NONE => {
            Some((if fg == CLR_DEFAULT { ACCENT } else { gdi::pixel(fg) }, a))
        }
        _ => None,
    };
    let mask = if masked { Some(mask.as_slice()) } else { None };
    gdi::draw_pixels(d, x, y, l.w, l.h, px, mask, tint);
    true
}
