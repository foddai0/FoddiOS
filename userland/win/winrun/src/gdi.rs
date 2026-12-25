//! GDI: device contexts, drawing objects (pens, brushes, fonts, bitmaps)
//! and the rasterizer behind gdi32 and the drawing parts of user32.
//!
//! Written from Microsoft's public documentation of GDI. Everything is
//! drawn by the CPU into 32-bit pixels (`0x00RRGGBB`, the layout of a
//! 32-bit DIB and of display surfaces). A device context draws either into
//! a window (the pixel buffer of its top-level window, see `user`) or into
//! the bitmap selected into a memory DC. Only the `MM_TEXT` mapping mode
//! exists: logical units are pixels, moved by the window and viewport
//! origins. Fonts are FoddiOS's bundled Geist faces at their fixed sizes;
//! a requested font gets the nearest one.
//!
//! All of this state is protected by the winrun lock (see `threads`).

use alloc::boxed::Box;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;
use foddi_gfx::font::Font;

// ---- Pixels ----------------------------------------------------------------

/// A block of 32-bit pixels: a window buffer or a bitmap. `stride` is in
/// pixels and negative for bottom-up DIBs.
#[derive(Clone, Copy)]
pub struct Pixels {
    base: *mut u32,
    pub width: i32,
    pub height: i32,
    stride: isize,
}

impl Pixels {
    /// # Safety
    /// `base` points at `height` rows of `width` pixels, `stride` apart,
    /// that stay valid while the value is used.
    pub unsafe fn new(base: *mut u32, width: i32, height: i32, stride: isize) -> Pixels {
        Pixels { base, width, height, stride }
    }

    fn at(&self, x: i32, y: i32) -> *mut u32 {
        // SAFETY (for callers that write through it): (x, y) is inside the
        // block, which `new`'s caller promised is valid.
        unsafe { self.base.offset(y as isize * self.stride + x as isize) }
    }

    fn bounds(&self) -> Rect {
        Rect::new(0, 0, self.width, self.height)
    }

    pub fn get(&self, x: i32, y: i32) -> Option<u32> {
        // SAFETY: checked to be inside the block.
        self.bounds().contains(x, y).then(|| unsafe { *self.at(x, y) } & 0x00ff_ffff)
    }

    /// One row, from `x0` (inclusive) to `x1` (exclusive), already clipped.
    /// The pixels are not owned by `Pixels` (a window buffer or bitmap),
    /// so handing out a mutable row from a shared reference is sound.
    #[allow(clippy::mut_from_ref)]
    fn row(&self, y: i32, x0: i32, x1: i32) -> &mut [u32] {
        // SAFETY: the caller clipped the span to the block.
        unsafe { core::slice::from_raw_parts_mut(self.at(x0, y), (x1 - x0) as usize) }
    }
}

/// Where a DC draws: pixels, the origin of the DC's device coordinates in
/// them, and the clip rectangle (in pixel coordinates).
#[derive(Clone, Copy)]
pub struct View {
    pub px: Pixels,
    pub org: (i32, i32),
    pub clip: Rect,
}

impl View {
    /// Fills `r` (pixel coordinates) with `colour` combined by `op`.
    fn fill(&self, r: Rect, colour: u32, op: Op) {
        let r = r.intersect(&self.clip);
        if r.is_empty() {
            return;
        }
        for y in r.y..r.bottom() {
            for p in self.px.row(y, r.x, r.right()) {
                *p = op.apply(colour, *p);
            }
        }
    }

    fn plot(&self, x: i32, y: i32, colour: u32) {
        if self.clip.contains(x, y) {
            // SAFETY: the clip is inside the pixels.
            unsafe { *self.px.at(x, y) = colour };
        }
    }

    pub(crate) fn blend(&self, x: i32, y: i32, colour: u32, alpha: u32) {
        if alpha == 0 || !self.clip.contains(x, y) {
            return;
        }
        let p = self.px.at(x, y);
        // SAFETY: the clip is inside the pixels.
        unsafe { *p = mix(colour, *p, alpha) };
    }
}

/// `a` over `b` with `alpha` (0..=255).
fn mix(a: u32, b: u32, alpha: u32) -> u32 {
    if alpha >= 255 {
        return a & 0x00ff_ffff;
    }
    let inv = 255 - alpha;
    let c = |s: u32| (((a >> s) & 0xff) * alpha + ((b >> s) & 0xff) * inv + 127) / 255;
    c(16) << 16 | c(8) << 8 | c(0)
}

/// `COLORREF` (0x00BBGGRR) to a pixel (0x00RRGGBB) and back.
pub fn pixel(colorref: u32) -> u32 {
    (colorref & 0xff) << 16 | (colorref & 0xff00) | (colorref >> 16) & 0xff
}

pub fn colorref(pixel: u32) -> u32 {
    (pixel & 0xff) << 16 | (pixel & 0xff00) | (pixel >> 16) & 0xff
}

/// How a source (or pattern) pixel combines with the destination.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Op {
    Copy,
    Or,
    And,
    Xor,
    NotCopy,
    Invert,
}

impl Op {
    fn apply(self, src: u32, dst: u32) -> u32 {
        (match self {
            Op::Copy => src,
            Op::Or => src | dst,
            Op::And => src & dst,
            Op::Xor => src ^ dst,
            Op::NotCopy => !src,
            Op::Invert => !dst,
        }) & 0x00ff_ffff
    }
}

// Raster operations (BitBlt, PatBlt).
pub const SRCCOPY: u32 = 0x00cc_0020;
pub const SRCPAINT: u32 = 0x00ee_0086;
pub const SRCAND: u32 = 0x0088_00c6;
pub const SRCINVERT: u32 = 0x0066_0046;
pub const NOTSRCCOPY: u32 = 0x0033_0008;
pub const DSTINVERT: u32 = 0x0055_0009;
pub const PATCOPY: u32 = 0x00f0_0021;
pub const PATINVERT: u32 = 0x005a_0049;
pub const BLACKNESS: u32 = 0x0000_0042;
pub const WHITENESS: u32 = 0x00ff_0062;

// ---- Fonts -----------------------------------------------------------------

macro_rules! ffnt {
    ($name:literal) => {
        include_bytes!(concat!("../../../../assets/fonts/", $name, ".ffnt"))
    };
}

/// The bundled faces: (data, weight, fixed pitch, file name). The boot
/// image carries the same files (`Z:\boot\<name>.ffnt`), so that
/// DirectWrite can name a file for each font.
static FACES: &[(&[u8], u32, bool, &str)] = &[
    (ffnt!("geist-regular-14"), 400, false, "geist-regular-14"),
    (ffnt!("geist-regular-16"), 400, false, "geist-regular-16"),
    (ffnt!("geist-medium-14"), 500, false, "geist-medium-14"),
    (ffnt!("geist-medium-16"), 500, false, "geist-medium-16"),
    (ffnt!("geist-medium-20"), 500, false, "geist-medium-20"),
    (ffnt!("geist-medium-28"), 500, false, "geist-medium-28"),
    (ffnt!("geist-medium-44"), 500, false, "geist-medium-44"),
    (ffnt!("geist-semibold-16"), 600, false, "geist-semibold-16"),
    (ffnt!("geist-semibold-18"), 600, false, "geist-semibold-18"),
    (ffnt!("geist-mono-regular-14"), 400, true, "geist-mono-regular-14"),
];

/// The face a program gets by default (`SYSTEM_FONT`, `DEFAULT_GUI_FONT`).
pub const DEFAULT_FACE: usize = 0;

/// The parsed face number `i`.
pub fn face(i: usize) -> &'static Font {
    let s = state();
    if s.faces.is_empty() {
        s.faces = FACES.iter().map(|f| Font::parse(f.0)).collect();
    }
    &state().faces[i.min(FACES.len() - 1)]
}

/// The face closest to a `LOGFONT` request: `height` as in `lfHeight`
/// (negative: character height; positive: cell height; 0: default).
pub fn match_face(height: i32, weight: u32, fixed: bool) -> usize {
    if fixed {
        return FACES.len() - 1;
    }
    let want = match height {
        0 => return if weight >= 600 { 7 } else { DEFAULT_FACE },
        h if h < 0 => -h,
        // A cell is about 1.25 times the character height.
        h => h * 4 / 5,
    };
    let weight = if weight == 0 { 400 } else { weight };
    let mut best = (i32::MAX, DEFAULT_FACE);
    for (i, f) in FACES.iter().enumerate() {
        if f.2 {
            continue;
        }
        let size = face(i).size;
        let score = (size - want).abs() * 100 + (f.1 as i32 - weight as i32).abs() / 2;
        if score < best.0 {
            best = (score, i);
        }
    }
    best.1
}

/// The FFNT data of bundled face `i` (for DirectWrite's font files).
pub fn face_data(i: usize) -> &'static [u8] {
    FACES[i.min(FACES.len() - 1)].0
}

/// The file name of bundled face `i`, without `.ffnt`.
pub fn face_name(i: usize) -> &'static str {
    FACES[i.min(FACES.len() - 1)].3
}

/// The weight and pitch of bundled face `i`, and how many there are.
pub fn face_style(i: usize) -> Option<(u32, bool)> {
    FACES.get(i).map(|f| (f.1, f.2))
}

/// Advance of `c` in whole pixels in face `f`. As in Windows GDI, each
/// character moves the pen a whole number of pixels, so the widths of
/// the characters add up to the width of the text.
pub fn char_advance(f: usize, c: char) -> i32 {
    face(f).glyph(c).map_or(0, |g| (g.advance + 32) / 64)
}

/// Width of `text` in pixels in face `f`.
pub fn text_width(f: usize, text: &str) -> i32 {
    crate::text::composed(text).chars().map(|c| char_advance(f, c)).sum()
}

/// Draws `text` with the top-left of its first cell at (x, y) in pixel
/// coordinates; returns the x after the last character.
fn draw_text(v: &View, f: usize, x: i32, y: i32, text: &str, colour: u32) -> i32 {
    let font = face(f);
    let baseline = y + font.ascent;
    let mut pen = x;
    for c in text.chars() {
        let Some(g) = font.glyph(c) else { continue };
        let gx = pen + g.left;
        let gy = baseline - g.top;
        for row in 0..g.height {
            for col in 0..g.width {
                let a = g.alpha[(row * g.width + col) as usize] as u32;
                v.blend(gx + col, gy + row, colour, a);
            }
        }
        pen += (g.advance + 32) / 64;
    }
    pen
}

// ---- Objects ---------------------------------------------------------------

/// A bitmap's pixels: its own memory, or a view of a file mapping
/// (`CreateDIBSection` with a section handle), which other processes may
/// share: Chromium's compositor draws into one in the GPU process and the
/// browser copies it to the window.
pub(crate) struct Store {
    ptr: *mut u32,
    len: usize,
    /// The view's address, unmapped with the bitmap; 0 for owned pixels.
    view: u64,
    _owned: Box<[u32]>,
}

impl Store {
    fn owned(n: usize) -> Store {
        let mut b = alloc::vec![0u32; n].into_boxed_slice();
        Store { ptr: b.as_mut_ptr(), len: n, view: 0, _owned: b }
    }

    /// The `n` pixels at `addr`, a view that `mapping::map_view` made.
    pub(crate) fn view(addr: u64, at: u64, n: usize) -> Store {
        Store { ptr: (addr + at) as *mut u32, len: n, view: addr, _owned: Box::new([]) }
    }
}

impl core::ops::Deref for Store {
    type Target = [u32];
    fn deref(&self) -> &[u32] {
        // SAFETY: `ptr` points at `len` pixels: the owned box, or the view,
        // which stays mapped until the store is dropped.
        unsafe { core::slice::from_raw_parts(self.ptr, self.len) }
    }
}

impl core::ops::DerefMut for Store {
    fn deref_mut(&mut self) -> &mut [u32] {
        // SAFETY: as for `deref`; the store is the only owner.
        unsafe { core::slice::from_raw_parts_mut(self.ptr, self.len) }
    }
}

impl Drop for Store {
    fn drop(&mut self) {
        if self.view != 0 {
            crate::mapping::unmap_view(self.view);
        }
    }
}

pub struct Bitmap {
    pub width: i32,
    pub height: i32,
    /// Bits per pixel the program sees (32; DIB sections keep what they
    /// were created with, always 32 here).
    pub bpp: u16,
    /// Top-down storage, or bottom-up for DIB sections with a positive
    /// height.
    pub(crate) bits: Store,
    pub(crate) bottom_up: bool,
    /// Created by `CreateDIBSection`: the program writes `bits` directly.
    pub dib: bool,
    /// Selected into a memory DC (a bitmap is in at most one).
    pub selected: bool,
}

impl Bitmap {
    pub fn new(width: i32, height: i32, bottom_up: bool, dib: bool) -> Bitmap {
        let n = (width.max(1) as usize) * (height.max(1) as usize);
        Bitmap {
            width: width.max(1),
            height: height.max(1),
            bpp: 32,
            bits: Store::owned(n),
            bottom_up,
            dib,
            selected: false,
        }
    }

    pub fn bits(&mut self) -> *mut u32 {
        self.bits.as_mut_ptr()
    }

    /// A bitmap holding `px` (top-down, `width` per row), alpha byte kept.
    pub fn from_pixels(width: i32, height: i32, px: &[u32], dib: bool) -> Bitmap {
        let mut b = Bitmap::new(width, height, false, dib);
        let n = b.bits.len().min(px.len());
        b.bits[..n].copy_from_slice(&px[..n]);
        b
    }

    /// The pixels top-down as stored, with the alpha byte a program may
    /// have written into a 32-bit DIB section.
    pub fn top_down(&self) -> Vec<u32> {
        let w = self.width as usize;
        if !self.bottom_up {
            return self.bits.to_vec();
        }
        let mut out = Vec::with_capacity(self.bits.len());
        for row in self.bits.chunks(w).rev() {
            out.extend_from_slice(row);
        }
        out
    }

    pub fn pixels(&mut self) -> Pixels {
        let (w, h) = (self.width, self.height);
        let base = self.bits.as_mut_ptr();
        // SAFETY: `bits` holds `w * h` pixels and lives as long as the
        // bitmap, which is only deleted while no DC uses it.
        unsafe {
            if self.bottom_up {
                Pixels::new(base.add((h as usize - 1) * w as usize), w, h, -(w as isize))
            } else {
                Pixels::new(base, w, h, w as isize)
            }
        }
    }
}

#[derive(Clone, Copy)]
pub struct Pen {
    /// `PS_SOLID` 0, `PS_NULL` 5 (dashes draw solid).
    pub style: u32,
    pub width: i32,
    pub colour: u32,
}

#[derive(Clone, Copy)]
pub struct LogFont {
    pub height: i32,
    pub weight: u32,
    pub italic: bool,
    pub underline: bool,
    pub strike: bool,
    pub fixed: bool,
    pub face_name: [u16; 32],
}

pub enum Object {
    /// `None`: the hollow brush.
    Brush(Option<u32>),
    Pen(Pen),
    Font {
        face: usize,
        log: LogFont,
    },
    Bitmap(Bitmap),
    Dc(Box<Dc>),
    /// A region: the union of disjoint rectangles (`api/gdiextra.rs`).
    Region(Vec<foddi_gfx::Rect>),
}

/// Object types, as `GetObjectType` returns them.
pub mod kind {
    pub const PEN: u32 = 1;
    pub const BRUSH: u32 = 2;
    pub const DC: u32 = 3;
    pub const BITMAP: u32 = 7;
    pub const FONT: u32 = 6;
    pub const REGION: u32 = 8;
    pub const MEMDC: u32 = 10;
}

impl Object {
    pub fn kind(&self) -> u32 {
        match self {
            Object::Brush(_) => kind::BRUSH,
            Object::Pen(_) => kind::PEN,
            Object::Font { .. } => kind::FONT,
            Object::Bitmap(_) => kind::BITMAP,
            Object::Region(_) => kind::REGION,
            Object::Dc(d) => match d.target {
                Target::Window { .. } => kind::DC,
                Target::Memory => kind::MEMDC,
            },
        }
    }
}

const HANDLE_BASE: u64 = 0x0400_0000;

struct State {
    objects: Vec<Option<Object>>,
    faces: Vec<Font>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State { objects: Vec::new(), faces: Vec::new() }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; callers do not keep the reference across a
    // call out of winrun.
    unsafe { &mut *STATE.0.get() }
}

// Stock objects (`GetStockObject` index), made on first use.
#[allow(dead_code)]
mod stock_index {
    pub const WHITE_BRUSH: u32 = 0;
    pub const BLACK_BRUSH: u32 = 4;
    pub const NULL_BRUSH: u32 = 5;
    pub const WHITE_PEN: u32 = 6;
    pub const BLACK_PEN: u32 = 7;
    pub const NULL_PEN: u32 = 8;
    pub const SYSTEM_FONT: u32 = 13;
    pub const DEFAULT_GUI_FONT: u32 = 17;
    pub const DC_BRUSH: u32 = 18;
    pub const DC_PEN: u32 = 19;
}
pub use stock_index::*;
const STOCK_COUNT: u32 = 20;

fn ensure_stock() {
    let s = state();
    if !s.objects.is_empty() {
        return;
    }
    let pen = |colour, style| Object::Pen(Pen { style, width: 1, colour });
    let font = |fixed| {
        let log = LogFont {
            height: 0,
            weight: 400,
            italic: false,
            underline: false,
            strike: false,
            fixed,
            face_name: [0; 32],
        };
        Object::Font { face: if fixed { FACES.len() - 1 } else { DEFAULT_FACE }, log }
    };
    for i in 0..STOCK_COUNT {
        s.objects.push(Some(match i {
            0 => Object::Brush(Some(0xffffff)),
            1 => Object::Brush(Some(0xc0c0c0)),
            2 => Object::Brush(Some(0x808080)),
            3 => Object::Brush(Some(0x404040)),
            4 => Object::Brush(Some(0)),
            5 => Object::Brush(None),
            6 => pen(0xffffff, 0),
            7 => pen(0, 0),
            8 => pen(0, 5),
            10 | 11 | 16 => font(true),
            // The DC brush and pen take their colour from the DC.
            18 => Object::Brush(Some(0xffffff)),
            19 => pen(0, 0),
            _ => font(false),
        }));
    }
}

pub fn stock(index: u32) -> u64 {
    ensure_stock();
    if index >= STOCK_COUNT || index == 9 {
        return 0;
    }
    HANDLE_BASE + index as u64 * 4
}

fn is_stock(h: u64) -> bool {
    h >= HANDLE_BASE && h < HANDLE_BASE + STOCK_COUNT as u64 * 4
}

fn index(h: u64) -> Option<usize> {
    let off = (h & 0xffff_ffff).checked_sub(HANDLE_BASE)?;
    (off % 4 == 0).then_some((off / 4) as usize)
}

pub fn add(o: Object) -> u64 {
    ensure_stock();
    let s = state();
    let i = match s.objects.iter().skip(STOCK_COUNT as usize).position(Option::is_none) {
        Some(i) => i + STOCK_COUNT as usize,
        None => {
            s.objects.push(None);
            s.objects.len() - 1
        }
    };
    s.objects[i] = Some(o);
    HANDLE_BASE + i as u64 * 4
}

pub fn get(h: u64) -> Option<&'static mut Object> {
    ensure_stock();
    state().objects.get_mut(index(h)?)?.as_mut()
}

/// Deletes an object (`DeleteObject`, `DeleteDC`). Stock objects stay;
/// objects selected into a DC are deleted when deselected, as Windows
/// documents it is an error to delete them; here they simply stay.
pub fn delete(h: u64) -> bool {
    if is_stock(h) {
        return true;
    }
    let Some(i) = index(h) else { return false };
    let s = state();
    let selected = s.objects.iter().flatten().any(|o| match o {
        Object::Dc(d) => d.pen == h || d.brush == h || d.font == h || d.bitmap == h,
        _ => false,
    });
    match s.objects.get_mut(i) {
        Some(slot @ Some(_)) => {
            if !selected {
                if let Some(Object::Dc(d)) = slot.as_ref()
                    && let Some(Object::Bitmap(b)) = get_bitmap_of(d.bitmap)
                {
                    b.selected = false;
                }
                *slot = None;
            }
            true
        }
        _ => false,
    }
}

fn get_bitmap_of(h: u64) -> Option<&'static mut Object> {
    if h == 0 { None } else { get(h) }
}

pub fn dc(h: u64) -> Option<&'static mut Dc> {
    match get(h)? {
        Object::Dc(d) => Some(d),
        _ => None,
    }
}

// ---- Device contexts -------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Target {
    /// The client area (or, with `whole`, the whole window) of a window.
    Window { hwnd: u64, whole: bool },
    /// The bitmap selected into a memory DC.
    Memory,
}

#[derive(Clone)]
pub struct DcState {
    pub pen: u64,
    pub brush: u64,
    pub font: u64,
    pub bitmap: u64,
    pub text_colour: u32,
    pub bk_colour: u32,
    /// `TRANSPARENT` 1, `OPAQUE` 2.
    pub bk_mode: i32,
    pub text_align: u32,
    pub pos: (i32, i32),
    pub viewport_org: (i32, i32),
    pub window_org: (i32, i32),
    pub dc_brush: u32,
    pub dc_pen: u32,
    /// Extra clip (`IntersectClipRect`), in device coordinates.
    pub clip: Option<Rect>,
}

pub struct Dc {
    pub target: Target,
    pub s: DcState,
    saved: Vec<DcState>,
    /// The paint rectangle of a DC from `BeginPaint` (client coordinates).
    pub paint: Option<Rect>,
}

impl core::ops::Deref for Dc {
    type Target = DcState;
    fn deref(&self) -> &DcState {
        &self.s
    }
}

impl core::ops::DerefMut for Dc {
    fn deref_mut(&mut self) -> &mut DcState {
        &mut self.s
    }
}

/// A 1x1 monochrome bitmap is selected into a new memory DC on Windows;
/// here a 1x1 bitmap made once.
fn default_bitmap() -> u64 {
    let s = state();
    if let Some(i) = s.objects.iter().position(|o| matches!(o, Some(Object::Bitmap(b)) if b.width == 1 && b.height == 1 && !b.dib && b.bpp == 1)) {
        return HANDLE_BASE + i as u64 * 4;
    }
    let mut b = Bitmap::new(1, 1, false, false);
    b.bpp = 1;
    add(Object::Bitmap(b))
}

pub fn new_dc(target: Target) -> u64 {
    ensure_stock();
    let bitmap = if target == Target::Memory { default_bitmap() } else { 0 };
    add(Object::Dc(Box::new(Dc {
        target,
        s: DcState {
            pen: stock(BLACK_PEN),
            brush: stock(WHITE_BRUSH),
            font: stock(SYSTEM_FONT),
            bitmap,
            text_colour: 0,
            bk_colour: 0xffffff,
            bk_mode: 2,
            text_align: 0,
            pos: (0, 0),
            viewport_org: (0, 0),
            window_org: (0, 0),
            dc_brush: 0xffffff,
            dc_pen: 0,
            clip: None,
        },
        saved: Vec::new(),
        paint: None,
    })))
}

impl Dc {
    pub fn save(&mut self) -> i32 {
        self.saved.push(self.s.clone());
        self.saved.len() as i32
    }

    /// `RestoreDC`: `level` > 0 is an absolute level, < 0 relative.
    pub fn restore(&mut self, level: i32) -> bool {
        let n = self.saved.len() as i32;
        let target = if level < 0 { n + level } else { level - 1 };
        if target < 0 || target >= n {
            return false;
        }
        self.saved.truncate(target as usize + 1);
        self.s = self.saved.pop().unwrap_or_else(|| self.s.clone());
        true
    }

    /// Where this DC draws right now.
    pub fn view(&self) -> Option<View> {
        let mut v = match self.target {
            Target::Window { hwnd, whole } => crate::user::view(hwnd, whole)?,
            Target::Memory => match get(self.bitmap)? {
                Object::Bitmap(b) => {
                    let px = b.pixels();
                    View { px, org: (0, 0), clip: px.bounds() }
                }
                _ => return None,
            },
        };
        if let Some(c) = self.clip {
            let c = Rect::new(c.x + v.org.0, c.y + v.org.1, c.w, c.h);
            v.clip = v.clip.intersect(&c);
        }
        Some(v)
    }

    /// Logical to device coordinates.
    pub fn to_device(&self, x: i32, y: i32) -> (i32, i32) {
        (x - self.window_org.0 + self.viewport_org.0, y - self.window_org.1 + self.viewport_org.1)
    }

    pub fn to_logical(&self, x: i32, y: i32) -> (i32, i32) {
        (x + self.window_org.0 - self.viewport_org.0, y + self.window_org.1 - self.viewport_org.1)
    }

    /// Logical rectangle (left, top, right, bottom) to pixels of `v`.
    fn rect_px(&self, v: &View, l: i32, t: i32, r: i32, b: i32) -> Rect {
        let (l, t) = self.to_device(l, t);
        let (r, b) = self.to_device(r, b);
        let (l, r) = (l.min(r), l.max(r));
        let (t, b) = (t.min(b), t.max(b));
        Rect::new(l + v.org.0, t + v.org.1, r - l, b - t)
    }

    pub(crate) fn point_px(&self, v: &View, x: i32, y: i32) -> (i32, i32) {
        let (x, y) = self.to_device(x, y);
        (x + v.org.0, y + v.org.1)
    }

    /// The selected brush's colour, `None` for the hollow brush.
    pub fn brush_colour(&self) -> Option<u32> {
        self.brush_of(self.brush)
    }

    pub fn brush_of(&self, h: u64) -> Option<u32> {
        if h == stock(DC_BRUSH) {
            return Some(pixel(self.dc_brush));
        }
        match get(h) {
            Some(Object::Brush(c)) => *c,
            _ => None,
        }
    }

    fn pen(&self) -> Option<Pen> {
        let mut p = match get(self.pen) {
            Some(Object::Pen(p)) => *p,
            _ => return None,
        };
        if self.pen == stock(DC_PEN) {
            p.colour = pixel(self.dc_pen);
        }
        (p.style != 5).then_some(p)
    }

    pub fn face(&self) -> usize {
        match get(self.font) {
            Some(Object::Font { face, .. }) => *face,
            _ => DEFAULT_FACE,
        }
    }

    pub(crate) fn damage(&self, v: &View, r: Rect) {
        if let Target::Window { hwnd, .. } = self.target {
            crate::user::damage(hwnd, r.intersect(&v.clip));
        }
    }

    // ---- Drawing ----

    /// `FillRect` with brush `h` (a brush handle or a system colour index
    /// + 1).
    pub fn fill_rect(&self, l: i32, t: i32, r: i32, b: i32, colour: u32) {
        let Some(v) = self.view() else { return };
        let px = self.rect_px(&v, l, t, r, b);
        v.fill(px, colour, Op::Copy);
        self.damage(&v, px);
    }

    /// `PatBlt`.
    pub fn pat_blt(&self, x: i32, y: i32, w: i32, h: i32, rop: u32) -> bool {
        let Some(v) = self.view() else { return false };
        let r = self.rect_px(&v, x, y, x + w, y + h);
        let brush = self.brush_colour().unwrap_or(0);
        let (colour, op) = match rop {
            PATCOPY => (brush, Op::Copy),
            PATINVERT => (brush, Op::Xor),
            DSTINVERT => (0, Op::Invert),
            BLACKNESS => (0, Op::Copy),
            WHITENESS => (0xffffff, Op::Copy),
            _ => return false,
        };
        v.fill(r, colour, op);
        self.damage(&v, r);
        true
    }

    pub fn set_pixel(&self, x: i32, y: i32, colour: u32) {
        let Some(v) = self.view() else { return };
        let (x, y) = self.point_px(&v, x, y);
        v.plot(x, y, colour);
        self.damage(&v, Rect::new(x, y, 1, 1));
    }

    pub fn get_pixel(&self, x: i32, y: i32) -> Option<u32> {
        let v = self.view()?;
        let (x, y) = self.point_px(&v, x, y);
        if !v.clip.contains(x, y) {
            return None;
        }
        v.px.get(x, y)
    }

    /// A line from the current position to (x, y), without its last
    /// point, with the selected pen; moves the current position.
    pub fn line_to(&mut self, x: i32, y: i32) {
        let from = self.pos;
        self.pos = (x, y);
        let Some(pen) = self.pen() else { return };
        let Some(v) = self.view() else { return };
        let (x0, y0) = self.point_px(&v, from.0, from.1);
        let (x1, y1) = self.point_px(&v, x, y);
        let w = pen.width.max(1);
        line(&v, x0, y0, x1, y1, w, pen.colour);
        let r = Rect::new(
            x0.min(x1) - w,
            y0.min(y1) - w,
            (x1 - x0).abs() + 2 * w,
            (y1 - y0).abs() + 2 * w,
        );
        self.damage(&v, r);
    }

    /// A shape drawn row by row: the pen colour on its outline (`pen`
    /// pixels wide) and the brush inside. `span(rect, y)` gives the
    /// pixels of row `y` inside the shape bounded by `rect`.
    fn shape(
        &self,
        l: i32,
        t: i32,
        r: i32,
        b: i32,
        span: impl Fn(Rect, i32) -> Option<(i32, i32)>,
    ) {
        let Some(v) = self.view() else { return };
        let outer = self.rect_px(&v, l, t, r, b);
        let pen = self.pen();
        let w = pen.map_or(0, |p| p.width.max(1));
        let inner = outer.inset(w);
        let brush = self.brush_colour();
        for y in outer.y..outer.bottom() {
            let Some((a0, a1)) = span(outer, y) else { continue };
            let inside = if y >= inner.y && y < inner.bottom() && !inner.is_empty() {
                span(inner, y)
            } else {
                None
            };
            match (inside, pen) {
                (Some((b0, b1)), _) => {
                    if let Some(p) = pen {
                        v.fill(Rect::new(a0, y, b0 - a0, 1), p.colour, Op::Copy);
                        v.fill(Rect::new(b1, y, a1 - b1, 1), p.colour, Op::Copy);
                    }
                    if let Some(c) = brush {
                        v.fill(Rect::new(b0, y, b1 - b0, 1), c, Op::Copy);
                    }
                }
                (None, Some(p)) => v.fill(Rect::new(a0, y, a1 - a0, 1), p.colour, Op::Copy),
                (None, None) => {
                    if let Some(c) = brush {
                        v.fill(Rect::new(a0, y, a1 - a0, 1), c, Op::Copy);
                    }
                }
            }
        }
        self.damage(&v, outer);
    }

    pub fn rectangle(&self, l: i32, t: i32, r: i32, b: i32) {
        self.shape(l, t, r, b, |rect, _| Some((rect.x, rect.right())));
    }

    pub fn ellipse(&self, l: i32, t: i32, r: i32, b: i32) {
        self.shape(l, t, r, b, ellipse_span);
    }

    pub fn round_rect(&self, l: i32, t: i32, r: i32, b: i32, ew: i32, eh: i32) {
        let (ew, eh) = (ew.max(0), eh.max(0));
        self.shape(l, t, r, b, |rect, y| {
            let (ew, eh) = (ew.min(rect.w), eh.min(rect.h));
            if eh == 0 || ew == 0 {
                return Some((rect.x, rect.right()));
            }
            let top = rect.y + eh / 2;
            let bottom = rect.bottom() - eh / 2;
            if y >= top && y < bottom {
                return Some((rect.x, rect.right()));
            }
            // A row in a corner: the corner ellipse's row.
            let ey = if y < top { rect.y } else { rect.bottom() - eh };
            let (x0, _) = ellipse_span(Rect::new(rect.x, ey, ew, eh), y)?;
            let (_, x1) = ellipse_span(Rect::new(rect.right() - ew, ey, ew, eh), y)?;
            Some((x0, x1))
        });
    }

    /// `Polygon` (alternate fill) or, with `close` false, `Polyline`.
    pub fn polygon(&self, points: &[(i32, i32)], close: bool) {
        let Some(v) = self.view() else { return };
        let pts: Vec<(i32, i32)> = points.iter().map(|&(x, y)| self.point_px(&v, x, y)).collect();
        if pts.is_empty() {
            return;
        }
        let (mut min_y, mut max_y) = (i32::MAX, i32::MIN);
        let (mut min_x, mut max_x) = (i32::MAX, i32::MIN);
        for &(x, y) in &pts {
            min_y = min_y.min(y);
            max_y = max_y.max(y);
            min_x = min_x.min(x);
            max_x = max_x.max(x);
        }
        if close && let Some(c) = self.brush_colour() {
            let mut xs: Vec<i32> = Vec::new();
            for y in min_y..max_y {
                xs.clear();
                // Sample at the pixel centre: y + 0.5, in halves.
                let cy = 2 * y + 1;
                for i in 0..pts.len() {
                    let (x0, y0) = pts[i];
                    let (x1, y1) = pts[(i + 1) % pts.len()];
                    let (a, b) = (2 * y0, 2 * y1);
                    if (a <= cy && cy < b) || (b <= cy && cy < a) {
                        // x at cy on the edge, rounded.
                        let x = x0 * 2 + (2 * (x1 - x0) * (cy - a)) / (b - a);
                        xs.push((x + 1) / 2);
                    }
                }
                xs.sort_unstable();
                for pair in xs.chunks(2) {
                    if let [a, b] = pair {
                        v.fill(Rect::new(*a, y, b - a, 1), c, Op::Copy);
                    }
                }
            }
        }
        if let Some(p) = self.pen() {
            let n = if close { pts.len() } else { pts.len() - 1 };
            for i in 0..n {
                let (x0, y0) = pts[i];
                let (x1, y1) = pts[(i + 1) % pts.len()];
                line(&v, x0, y0, x1, y1, p.width.max(1), p.colour);
            }
        }
        self.damage(&v, Rect::new(min_x - 4, min_y - 4, max_x - min_x + 8, max_y - min_y + 8));
    }

    /// `TextOut`/`ExtTextOut`: draws `text` at (x, y) after the text
    /// alignment; `opaque` (or OPAQUE background mode) fills its box with
    /// the background colour first. Returns the width drawn.
    pub fn text_out(&mut self, x: i32, y: i32, text: &str, opaque: Option<Rect>) -> i32 {
        let text = &crate::text::composed(text);
        let f = self.face();
        let font = face(f);
        let width = text_width(f, text);
        let (mut x, mut y) = if self.text_align & TA_UPDATECP != 0 { self.pos } else { (x, y) };
        match self.text_align & (TA_CENTER | TA_RIGHT) {
            TA_CENTER => x -= width / 2,
            TA_RIGHT => x -= width,
            _ => {}
        }
        match self.text_align & (TA_BASELINE | TA_BOTTOM) {
            TA_BASELINE => y -= font.ascent,
            TA_BOTTOM => y -= font.line_height,
            _ => {}
        }
        if self.text_align & TA_UPDATECP != 0 {
            self.pos.0 = x + width;
        }
        let Some(v) = self.view() else { return width };
        if let Some(r) = opaque {
            let px = self.rect_px(&v, r.x, r.y, r.right(), r.bottom());
            v.fill(px, pixel(self.bk_colour), Op::Copy);
            self.damage(&v, px);
        }
        let (px, py) = self.point_px(&v, x, y);
        let cell = Rect::new(px, py, width, font.line_height);
        if self.bk_mode == 2 && opaque.is_none() {
            v.fill(cell, pixel(self.bk_colour), Op::Copy);
        }
        let colour = pixel(self.text_colour);
        draw_text(&v, f, px, py, text, colour);
        if let Some(Object::Font { log, .. }) = get(self.font) {
            if log.underline {
                v.fill(Rect::new(px, py + font.ascent + 1, width, 1), colour, Op::Copy);
            }
            if log.strike {
                v.fill(Rect::new(px, py + font.ascent * 2 / 3, width, 1), colour, Op::Copy);
            }
        }
        self.damage(&v, cell);
        width
    }
}

impl Dc {
    /// Draws glyphs of the selected face at pen offsets from (x, y), the
    /// top-left of the first cell (Uniscribe's `ScriptTextOut`): each
    /// entry is a character, its x offset and a vertical offset (pixels,
    /// up). `opaque` fills its box with the background colour first, and
    /// `clip` limits the glyphs to it (logical units).
    pub fn glyphs_out(
        &mut self,
        x: i32,
        y: i32,
        glyphs: &[(char, i32, i32)],
        opaque: Option<Rect>,
        clip: Option<Rect>,
    ) {
        let f = self.face();
        let font = face(f);
        let y = match self.text_align & (TA_BASELINE | TA_BOTTOM) {
            TA_BASELINE => y - font.ascent,
            TA_BOTTOM => y - font.line_height,
            _ => y,
        };
        let Some(v) = self.view() else { return };
        if let Some(r) = opaque {
            let px = self.rect_px(&v, r.x, r.y, r.right(), r.bottom());
            v.fill(px, pixel(self.bk_colour), Op::Copy);
            self.damage(&v, px);
        }
        let clip = clip.map(|r| self.rect_px(&v, r.x, r.y, r.right(), r.bottom()));
        let (px, py) = self.point_px(&v, x, y);
        let colour = pixel(self.text_colour);
        let baseline = py + font.ascent;
        let (mut lo, mut hi) = (px, px);
        for &(c, dx, dv) in glyphs {
            let Some(g) = font.glyph(c) else { continue };
            let gx = px + dx + g.left;
            let gy = baseline - dv - g.top;
            for row in 0..g.height {
                for col in 0..g.width {
                    let (x, y) = (gx + col, gy + row);
                    if clip.is_some_and(|r| x < r.x || y < r.y || x >= r.right() || y >= r.bottom())
                    {
                        continue;
                    }
                    let a = g.alpha[(row * g.width + col) as usize] as u32;
                    v.blend(x, y, colour, a);
                }
            }
            lo = lo.min(gx);
            hi = hi.max(gx + g.width.max((g.advance + 32) / 64));
        }
        self.damage(&v, Rect::new(lo, py, hi - lo, font.line_height));
    }
}

// Text alignment flags.
pub const TA_UPDATECP: u32 = 1;
pub const TA_RIGHT: u32 = 2;
pub const TA_CENTER: u32 = 6;
pub const TA_BOTTOM: u32 = 8;
pub const TA_BASELINE: u32 = 24;

/// The pixels of row `y` inside the ellipse bounded by `r`, as a span.
fn ellipse_span(r: Rect, y: i32) -> Option<(i32, i32)> {
    if r.w <= 0 || r.h <= 0 || y < r.y || y >= r.bottom() {
        return None;
    }
    // In doubled coordinates, so that centres are integers: the row's
    // centre is 2y + 1, the ellipse's centre (2x + w, 2y + h).
    let (rx, ry) = (r.w as i64, r.h as i64);
    let dy = (2 * y as i64 + 1) - (2 * r.y as i64 + ry);
    let inside = ry * ry - dy * dy;
    if inside < 0 {
        return None;
    }
    // dx^2 / rx^2 + dy^2 / ry^2 <= 1  =>  dx <= rx * sqrt(ry^2 - dy^2) / ry
    let dx = isqrt(rx * rx * inside) / ry;
    let cx = 2 * r.x as i64 + rx;
    // Pixel x is inside when its centre 2x + 1 is within cx +- dx.
    let x0 = (cx - dx + 1).div_euclid(2) as i32;
    let x1 = ((cx + dx - 1).div_euclid(2) + 1) as i32;
    (x1 > x0).then_some((x0, x1))
}

fn isqrt(n: i64) -> i64 {
    if n <= 0 {
        return 0;
    }
    let mut x = n;
    let mut y = (x + 1) / 2;
    while y < x {
        x = y;
        y = (x + n / x) / 2;
    }
    x
}

/// Bresenham line from (x0, y0) to (x1, y1), excluding the last point,
/// `w` pixels wide (a square per point).
fn line(v: &View, x0: i32, y0: i32, x1: i32, y1: i32, w: i32, colour: u32) {
    let (dx, dy) = ((x1 - x0).abs(), -(y1 - y0).abs());
    let (sx, sy) = (if x0 < x1 { 1 } else { -1 }, if y0 < y1 { 1 } else { -1 });
    let (mut x, mut y, mut err) = (x0, y0, dx + dy);
    while (x, y) != (x1, y1) {
        if w == 1 {
            v.plot(x, y, colour);
        } else {
            v.fill(Rect::new(x - w / 2, y - w / 2, w, w), colour, Op::Copy);
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

// ---- Blits -----------------------------------------------------------------

/// `StretchBlt`/`BitBlt` between two DCs (logical coordinates of each);
/// nearest-neighbour scaling, negative sizes mirror.
#[allow(clippy::too_many_arguments)]
pub fn blit(
    dst: &Dc,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    src: Option<&Dc>,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> bool {
    let op = match rop {
        SRCCOPY => Op::Copy,
        SRCPAINT => Op::Or,
        SRCAND => Op::And,
        SRCINVERT => Op::Xor,
        NOTSRCCOPY => Op::NotCopy,
        _ => return dst.pat_blt(dx, dy, dw, dh, rop),
    };
    let Some(src) = src else { return false };
    let (Some(dv), Some(sv)) = (dst.view(), src.view()) else { return false };
    let (dx, dy) = dst.point_px(&dv, dx, dy);
    let (sx, sy) = src.point_px(&sv, sx, sy);
    if dw == 0 || dh == 0 || sw == 0 || sh == 0 {
        return true;
    }
    // Read the source first: it may be the same pixels.
    let (aw, ah) = (dw.abs(), dh.abs());
    let mut rows: Vec<u32> = Vec::with_capacity((aw * ah) as usize);
    for j in 0..ah {
        let jj = if dh < 0 { ah - 1 - j } else { j };
        let syy = sy + (jj as i64 * sh as i64 / dh.abs() as i64) as i32;
        for i in 0..aw {
            let ii = if dw < 0 { aw - 1 - i } else { i };
            let sxx = sx + (ii as i64 * sw as i64 / dw.abs() as i64) as i32;
            rows.push(sv.px.get(sxx, syy).unwrap_or(0));
        }
    }
    let (ox, oy) = (if dw < 0 { dx + dw } else { dx }, if dh < 0 { dy + dh } else { dy });
    let target = Rect::new(ox, oy, aw, ah);
    let clipped = target.intersect(&dv.clip);
    for y in clipped.y..clipped.bottom() {
        let row = &rows[((y - oy) * aw) as usize..];
        for (k, p) in dv.px.row(y, clipped.x, clipped.right()).iter_mut().enumerate() {
            *p = op.apply(row[(clipped.x - ox) as usize + k], *p);
        }
    }
    dst.damage(&dv, clipped);
    true
}

/// Decodes a device-independent bitmap as it is stored in a `BITMAP`
/// resource or after a `.bmp` file's header: a `BITMAPINFOHEADER`, the
/// colour table and the rows. 1, 4, 8, 16, 24 and 32 bits per pixel,
/// uncompressed or with bit fields. Returns the size and the pixels,
/// top-down, as 0x00RRGGBB.
pub fn decode_dib(b: &[u8]) -> Option<(i32, i32, Vec<u32>)> {
    let u16_at = |at: usize| Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?));
    let u32_at = |at: usize| Some(u32::from_le_bytes(b.get(at..at + 4)?.try_into().ok()?));
    let size = u32_at(0)? as usize;
    if size < 40 {
        return None;
    }
    let w = u32_at(4)? as i32;
    let raw_h = u32_at(8)? as i32;
    let bpp = u16_at(14)? as u32;
    let compression = u32_at(16)?;
    let used = u32_at(32)? as usize;
    if w <= 0 || raw_h == 0 || w > 16384 || raw_h.unsigned_abs() > 16384 {
        return None;
    }
    let h = raw_h.abs();
    let mut at = size;
    let masks = if compression == 3 {
        let m = (u32_at(at)?, u32_at(at + 4)?, u32_at(at + 8)?);
        if size == 40 {
            at += 12;
        }
        Some(m)
    } else if compression == 0 {
        None
    } else {
        return None;
    };
    let mut palette = Vec::new();
    if bpp <= 8 {
        let n = if used == 0 { 1usize << bpp } else { used.min(256) };
        for i in 0..n {
            let q = b.get(at + i * 4..at + i * 4 + 4)?;
            palette.push((q[2] as u32) << 16 | (q[1] as u32) << 8 | q[0] as u32);
        }
        at += n * 4;
    }
    let stride = ((w as usize * bpp as usize).div_ceil(32)) * 4;
    let channel = |v: u32, m: u32| -> u32 {
        if m == 0 {
            return 0;
        }
        let shift = m.trailing_zeros();
        let max = m >> shift;
        ((v & m) >> shift) * 255 / max.max(1)
    };
    let mut out = alloc::vec![0u32; (w * h) as usize];
    for row in 0..h as usize {
        let src = at + row * stride;
        let line = b.get(src..src + stride)?;
        let y = if raw_h > 0 { h as usize - 1 - row } else { row };
        for x in 0..w as usize {
            let p = match bpp {
                1 | 4 | 8 => {
                    let bit = x * bpp as usize;
                    let byte = line[bit / 8];
                    let v = (byte >> (8 - bpp as usize - bit % 8)) & ((1u16 << bpp) - 1) as u8;
                    palette.get(v as usize).copied().unwrap_or(0)
                }
                16 => {
                    let v = u16::from_le_bytes([line[x * 2], line[x * 2 + 1]]) as u32;
                    let (r, g, bl) = masks.unwrap_or((0x7c00, 0x03e0, 0x001f));
                    channel(v, r) << 16 | channel(v, g) << 8 | channel(v, bl)
                }
                24 => {
                    let q = &line[x * 3..x * 3 + 3];
                    (q[2] as u32) << 16 | (q[1] as u32) << 8 | q[0] as u32
                }
                32 => {
                    let v = u32::from_le_bytes(line[x * 4..x * 4 + 4].try_into().ok()?);
                    match masks {
                        Some((r, g, bl)) => {
                            channel(v, r) << 16 | channel(v, g) << 8 | channel(v, bl)
                        }
                        None => v & 0x00ff_ffff,
                    }
                }
                _ => return None,
            };
            out[y * w as usize + x] = p;
        }
    }
    Some((w, h, out))
}

/// Draws a `w` x `h` block of pixels (top-down, `w` per row) at logical
/// (x, y): the pixels whose `mask` entry is true are left alone. With
/// `tint`, every pixel drawn is mixed with that colour by `alpha`
/// (0..=255), as image lists draw selected or disabled images.
#[allow(clippy::too_many_arguments)]
pub fn draw_pixels(
    dst: &Dc,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    px: &[u32],
    mask: Option<&[bool]>,
    tint: Option<(u32, u32)>,
) {
    let Some(dv) = dst.view() else { return };
    let (dx, dy) = dst.point_px(&dv, x, y);
    if w <= 0 || h <= 0 || px.len() < (w * h) as usize {
        return;
    }
    let target = Rect::new(dx, dy, w, h).intersect(&dv.clip);
    for yy in target.y..target.bottom() {
        let row = ((yy - dy) * w) as usize;
        for (k, p) in dv.px.row(yy, target.x, target.right()).iter_mut().enumerate() {
            let i = row + (target.x - dx) as usize + k;
            if mask.is_some_and(|m| m.get(i).copied().unwrap_or(false)) {
                continue;
            }
            let c = px[i] & 0x00ff_ffff;
            *p = match tint {
                Some((colour, alpha)) => mix(colour, c, alpha),
                None => c,
            };
        }
    }
    dst.damage(&dv, target);
}

/// Draws a `w` x `h` block of `0xAARRGGBB` pixels (top-down) at logical
/// (x, y), each blended over what is there by its alpha.
pub fn draw_argb(dst: &Dc, x: i32, y: i32, w: i32, h: i32, px: &[u32]) {
    let Some(dv) = dst.view() else { return };
    let (dx, dy) = dst.point_px(&dv, x, y);
    if w <= 0 || h <= 0 || px.len() < (w * h) as usize {
        return;
    }
    let target = Rect::new(dx, dy, w, h).intersect(&dv.clip);
    for yy in target.y..target.bottom() {
        for xx in target.x..target.right() {
            let p = px[((yy - dy) * w + (xx - dx)) as usize];
            dv.blend(xx, yy, p, p >> 24);
        }
    }
    dst.damage(&dv, target);
}

/// Draws rows of 32-bit pixels from the program (`SetDIBitsToDevice`,
/// `StretchDIBits`): `src` is a top-down view of the source bits.
#[allow(clippy::too_many_arguments)]
pub fn draw_bits(
    dst: &Dc,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    src: &Pixels,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    rop: u32,
) -> bool {
    let op = match rop {
        SRCCOPY => Op::Copy,
        SRCPAINT => Op::Or,
        SRCAND => Op::And,
        SRCINVERT => Op::Xor,
        NOTSRCCOPY => Op::NotCopy,
        _ => return false,
    };
    let Some(dv) = dst.view() else { return false };
    let (dx, dy) = dst.point_px(&dv, dx, dy);
    if dw <= 0 || dh <= 0 || sw <= 0 || sh <= 0 {
        return true;
    }
    let target = Rect::new(dx, dy, dw, dh).intersect(&dv.clip);
    for y in target.y..target.bottom() {
        let syy = sy + ((y - dy) as i64 * sh as i64 / dh as i64) as i32;
        for (k, p) in dv.px.row(y, target.x, target.right()).iter_mut().enumerate() {
            let x = target.x + k as i32;
            let sxx = sx + ((x - dx) as i64 * sw as i64 / dw as i64) as i32;
            *p = op.apply(src.get(sxx, syy).unwrap_or(0), *p);
        }
    }
    dst.damage(&dv, target);
    true
}
