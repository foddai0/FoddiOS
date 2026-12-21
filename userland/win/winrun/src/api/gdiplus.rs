//! gdiplus.dll: the GDI+ flat API (ADR-0085), written from Microsoft's
//! public documentation of the flat functions and of the GDI+ classes
//! they implement.
//!
//! Objects (graphics, pens, brushes, paths, images, fonts, string formats,
//! matrices) live in one table; programs get opaque handles. Drawing goes
//! through `crate::raster`: anti-aliased polygons with the world
//! transform, page scale and pixel offset mode applied. A graphics draws
//! into a GDI device context (through its pixels, like gdi32) or into a
//! GDI+ bitmap, which keeps 32-bit ARGB pixels, either its own or the
//! program's (`GdipCreateBitmapFromScan0` with a buffer). Pictures are
//! read with foddi-image (PNG, JPEG, GIF) and gdi's DIB reader (BMP), and
//! saved as PNG or BMP. Text uses FoddiOS's bundled faces, the nearest
//! size: its position follows the world transform, its glyphs are not
//! rotated or scaled.
//!
//! Many flat functions take `REAL` (32-bit float) arguments, which the
//! Windows x64 convention passes in XMM0-XMM3 for the first four
//! arguments. winrun's Rust code is built without SSE, so each of those
//! exports is a small assembly entry (`float_entries!`) that moves the
//! XMM registers of the float arguments into the matching integer
//! registers before jumping to the Rust function, which takes every
//! argument as a 64-bit integer and reads floats from its low 32 bits
//! (floats passed on the stack arrive the same way).

#![allow(non_snake_case, clippy::too_many_arguments)]

use super::{exports, wstr};
use crate::files;
use crate::gdi;
use crate::raster::{self, Cap, Figure, Matrix, Pt, Stroke, ceil, floor};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;

type Status = i32;
const OK: Status = 0;
const INVALID_PARAMETER: Status = 2;
const OUT_OF_MEMORY: Status = 3;
const INSUFFICIENT_BUFFER: Status = 5;
const NOT_IMPLEMENTED: Status = 6;
const WRONG_STATE: Status = 8;
const FILE_NOT_FOUND: Status = 10;
const UNKNOWN_IMAGE_FORMAT: Status = 13;

// Pixel formats.
const PF_24RGB: i32 = 0x0002_1808;
const PF_32RGB: i32 = 0x0002_2009;
const PF_32ARGB: i32 = 0x0026_200a;
const PF_32PARGB: i32 = 0x000e_200b;
const PF_8INDEXED: i32 = 0x0003_0803;

#[derive(Clone, Copy, PartialEq, Eq)]
#[repr(C)]
struct Guid(u32, u16, u16, [u8; 8]);

const fn codec(n: u32) -> Guid {
    Guid(0x557c_f400 + n, 0x1a04, 0x11d3, [0x9a, 0x73, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e])
}

const fn format(n: u32) -> Guid {
    Guid(0xb96b_3caa + n, 0x0728, 0x11d3, [0x9d, 0x7b, 0x00, 0x00, 0xf8, 0x1e, 0xf3, 0x2e])
}

const ENCODER_BMP: Guid = codec(0);
const ENCODER_JPEG: Guid = codec(1);
const ENCODER_GIF: Guid = codec(2);
const ENCODER_PNG: Guid = codec(6);
const FORMAT_MEMORY_BMP: Guid = format(0);
const FORMAT_BMP: Guid = format(1);
const FORMAT_JPEG: Guid = format(4);
const FORMAT_PNG: Guid = format(5);
const FORMAT_GIF: Guid = format(6);
/// `FrameDimensionPage`.
const DIMENSION_PAGE: Guid =
    Guid(0x7462_dc86, 0x6180, 0x4c7e, [0x8e, 0x3f, 0xee, 0x73, 0x33, 0xa7, 0xa4, 0x83]);

// ---- Objects ---------------------------------------------------------------

#[derive(Clone, Copy)]
enum Target {
    Dc(u64),
    Image(u64),
}

/// A clip rectangle in device pixels (x0, y0, x1, y1).
type Clip = (i32, i32, i32, i32);

#[derive(Clone)]
struct Graphics {
    target: Target,
    /// A DC that GdipCreateFromHWND made and the graphics releases.
    own_dc: bool,
    world: Matrix,
    /// Clip rectangle in device pixels (x0, y0, x1, y1).
    clip: Option<(i32, i32, i32, i32)>,
    smoothing: i32,
    text_hint: i32,
    pixel_offset: i32,
    compositing_mode: i32,
    compositing_quality: i32,
    interpolation: i32,
    page_unit: i32,
    page_scale: f32,
    saved: Vec<(u32, Matrix, Option<Clip>)>,
    next_state: u32,
}

impl Graphics {
    fn new(target: Target) -> Graphics {
        Graphics {
            target,
            own_dc: false,
            world: Matrix::IDENTITY,
            clip: None,
            smoothing: 0,
            text_hint: 0,
            pixel_offset: 0,
            compositing_mode: 0,
            compositing_quality: 0,
            interpolation: 0,
            page_unit: 1,
            page_scale: 1.0,
            saved: Vec::new(),
            next_state: 1,
        }
    }

    /// World to device pixels of the raster (pixel i covers [i, i+1)).
    fn device(&self) -> Matrix {
        let unit = unit_pixels(self.page_unit) * self.page_scale;
        let mut m = self.world.then(&Matrix::scaling(unit, unit));
        // Without a half-pixel offset, pixel centres are at whole
        // coordinates (PixelOffsetModeHalf and HighQuality move them).
        if !matches!(self.pixel_offset, 2 | 4) {
            m = m.then(&Matrix::translation(0.5, 0.5));
        }
        m
    }

    fn aa(&self) -> bool {
        matches!(self.smoothing, 2 | 4 | 5 | 6)
    }
}

/// Pixels in one unit (`Unit`: World 0, Display 1, Pixel 2, Point 3,
/// Inch 4, Document 5, Millimeter 6) at 96 DPI.
fn unit_pixels(unit: i32) -> f32 {
    match unit {
        3 => 96.0 / 72.0,
        4 => 96.0,
        5 => 96.0 / 300.0,
        6 => 96.0 / 25.4,
        _ => 1.0,
    }
}

#[derive(Clone)]
enum Brush {
    Solid(u32),
    Linear { p0: Pt, p1: Pt, c0: u32, c1: u32, wrap: i32 },
    Hatch { style: i32, fore: u32, back: u32 },
    Texture { image: Box<Image>, wrap: i32, transform: Matrix },
}

#[derive(Clone)]
struct Pen {
    brush: Brush,
    width: f32,
    unit: i32,
    dash: i32,
    start: Cap,
    end: Cap,
    join: i32,
    miter: f32,
}

#[derive(Clone, Default)]
struct Path {
    figs: Vec<Figure>,
    alternate: bool,
    /// The next point starts a new figure.
    new_figure: bool,
}

impl Path {
    fn add(&mut self, pts: &[Pt], close: bool) {
        if pts.is_empty() {
            return;
        }
        let connect = !self.new_figure && self.figs.last().is_some_and(|f| !f.closed);
        if connect {
            let f = self.figs.last_mut().unwrap();
            if f.pts.last() != Some(&pts[0]) {
                f.pts.push(pts[0]);
            }
            f.pts.extend_from_slice(&pts[1..]);
            f.closed = close;
        } else {
            self.figs.push(Figure { pts: pts.to_vec(), closed: close });
        }
        self.new_figure = close;
    }

    /// A shape that is a figure of its own (rectangle, ellipse, polygon).
    fn add_closed(&mut self, f: Figure) {
        self.figs.push(f);
        self.new_figure = true;
    }

    fn count(&self) -> usize {
        self.figs.iter().map(|f| f.pts.len()).sum()
    }
}

#[derive(Clone)]
enum Store {
    Owned(Vec<u32>),
    /// The program's pixels (`GdipCreateBitmapFromScan0` with a buffer).
    External {
        base: u64,
        stride: isize,
    },
}

#[derive(Clone)]
struct Lock {
    rect: (i32, i32, i32, i32),
    flags: u32,
    format: i32,
    buf: Option<Vec<u8>>,
    scan0: u64,
    stride: isize,
}

#[derive(Clone)]
struct Image {
    width: i32,
    height: i32,
    format: i32,
    raw: Guid,
    store: Store,
    lock: Option<Lock>,
}

impl Image {
    fn new(width: i32, height: i32, format: i32) -> Image {
        let n = (width.max(0) * height.max(0)) as usize;
        let fill = if format == PF_32ARGB || format == PF_32PARGB { 0 } else { 0xff00_0000 };
        Image {
            width,
            height,
            format,
            raw: FORMAT_MEMORY_BMP,
            store: Store::Owned(vec![fill; n]),
            lock: None,
        }
    }

    fn from_pixels(width: i32, height: i32, px: Vec<u32>, format: i32, raw: Guid) -> Image {
        Image { width, height, format, raw, store: Store::Owned(px), lock: None }
    }

    fn opaque(&self) -> bool {
        self.format != PF_32ARGB && self.format != PF_32PARGB
    }

    fn slot(&self, x: i32, y: i32) -> *mut u32 {
        match &self.store {
            Store::Owned(v) => v.as_ptr().wrapping_add((y * self.width + x) as usize) as *mut u32,
            Store::External { base, stride } => {
                (*base as *mut u32).wrapping_offset(y as isize * stride + x as isize)
            }
        }
    }

    /// The pixel at (x, y) as straight ARGB.
    fn get(&self, x: i32, y: i32) -> u32 {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return 0;
        }
        // SAFETY: (x, y) is inside the picture, whose storage (our vector
        // or the program's buffer of `height` rows) holds it.
        let p = unsafe { self.slot(x, y).read_unaligned() };
        match self.format {
            PF_32PARGB => unpremultiply(p),
            f if f == PF_32ARGB => p,
            _ => p | 0xff00_0000,
        }
    }

    fn set(&mut self, x: i32, y: i32, p: u32) {
        if x < 0 || y < 0 || x >= self.width || y >= self.height {
            return;
        }
        let v = match self.format {
            PF_32PARGB => premultiply(p),
            PF_32ARGB => p,
            _ => p | 0xff00_0000,
        };
        // SAFETY: as in `get`.
        unsafe { self.slot(x, y).write_unaligned(v) };
    }

    fn pixels(&self) -> Vec<u32> {
        let mut out = Vec::with_capacity((self.width * self.height) as usize);
        for y in 0..self.height {
            for x in 0..self.width {
                out.push(self.get(x, y));
            }
        }
        out
    }

    /// An image with its own copy of the pixels.
    fn copy(&self) -> Image {
        let mut c = self.clone();
        c.store = Store::Owned(self.pixels());
        if self.format == PF_32PARGB {
            c.format = PF_32ARGB;
        }
        c.lock = None;
        c
    }
}

fn premultiply(p: u32) -> u32 {
    let a = p >> 24;
    let m = |c: u32| (c * a + 127) / 255;
    a << 24 | m(p >> 16 & 0xff) << 16 | m(p >> 8 & 0xff) << 8 | m(p & 0xff)
}

fn unpremultiply(p: u32) -> u32 {
    let a = p >> 24;
    if a == 0 {
        return 0;
    }
    let m = |c: u32| (c * 255 / a).min(255);
    a << 24 | m(p >> 16 & 0xff) << 16 | m(p >> 8 & 0xff) << 8 | m(p & 0xff)
}

#[derive(Clone)]
struct Family {
    name: Vec<u16>,
    mono: bool,
}

#[derive(Clone)]
struct Font {
    family: Family,
    size: f32,
    style: i32,
    unit: i32,
}

impl Font {
    fn pixels(&self) -> f32 {
        self.size * unit_pixels(self.unit)
    }

    /// The bundled face that stands for this font.
    fn face(&self) -> usize {
        let px = (self.pixels() + 0.5) as i32;
        gdi::match_face(-px.max(1), if self.style & 1 != 0 { 700 } else { 400 }, self.family.mono)
    }
}

#[derive(Clone, Copy, Default)]
struct Format {
    flags: i32,
    align: i32,
    line_align: i32,
    trimming: i32,
}

const NO_WRAP: i32 = 0x1000;
const NO_CLIP: i32 = 0x4000;

#[derive(Clone, Default)]
struct Attributes {
    key: Option<(u32, u32)>,
    matrix: Option<[[f32; 5]; 5]>,
}

#[derive(Clone)]
enum Obj {
    Graphics(Graphics),
    Pen(Pen),
    Brush(Brush),
    Path(Path),
    Image(Image),
    Family(Family),
    Font(Font),
    Format(Format),
    Matrix(Matrix),
    Attributes(Attributes),
}

struct State {
    objects: Vec<Option<Obj>>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State { objects: Vec::new() }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no reference is kept across a call out.
    unsafe { &mut *STATE.0.get() }
}

/// Handles are small multiples of 16 above this base: never real memory
/// the program could mistake for its own, never null.
const HANDLE_BASE: u64 = 0x6d70_0000;

fn add(o: Obj) -> u64 {
    let s = state();
    let i = match s.objects.iter().position(|o| o.is_none()) {
        Some(i) => i,
        None => {
            s.objects.push(None);
            s.objects.len() - 1
        }
    };
    s.objects[i] = Some(o);
    HANDLE_BASE + i as u64 * 16
}

fn obj(h: u64) -> Option<&'static mut Obj> {
    let i = h.checked_sub(HANDLE_BASE)?;
    if i % 16 != 0 {
        return None;
    }
    state().objects.get_mut((i / 16) as usize)?.as_mut()
}

fn remove(h: u64) -> Option<Obj> {
    let i = h.checked_sub(HANDLE_BASE)?;
    if i % 16 != 0 {
        return None;
    }
    state().objects.get_mut((i / 16) as usize)?.take()
}

macro_rules! getter {
    ($name:ident, $variant:ident, $t:ty) => {
        fn $name(h: u64) -> Option<&'static mut $t> {
            match obj(h) {
                Some(Obj::$variant(x)) => Some(x),
                _ => None,
            }
        }
    };
}

getter!(graphics, Graphics, Graphics);
getter!(pen, Pen, Pen);
getter!(brush, Brush, Brush);
getter!(path, Path, Path);
getter!(image, Image, Image);
getter!(family, Family, Family);
getter!(font, Font, Font);
getter!(string_format, Format, Format);
getter!(matrix, Matrix, Matrix);
getter!(attributes, Attributes, Attributes);

// ---- Reading and writing the program's memory -------------------------------

fn fl(v: u64) -> f32 {
    f32::from_bits(v as u32)
}

/// # Safety
/// `p` is null or points at a `T` the program owns.
unsafe fn put<T>(p: *mut T, v: T) -> Status {
    if p.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: the caller's promise.
    unsafe { p.write_unaligned(v) };
    OK
}

fn out<T>(p: *mut T, v: T) -> Status {
    // SAFETY: GDI+ output parameters are pointers to the program's
    // variables of that type (null is refused).
    unsafe { put(p, v) }
}

fn new_handle(o: Obj, p: *mut u64) -> Status {
    if p.is_null() {
        return INVALID_PARAMETER;
    }
    out(p, add(o))
}

fn points_f(p: u64, n: i32) -> Option<Vec<Pt>> {
    if p == 0 || n <= 0 || n > 1 << 20 {
        return None;
    }
    // SAFETY: the program passed an array of `n` PointF (two floats).
    Some(
        (0..n as usize)
            .map(|i| unsafe { (p as *const (f32, f32)).add(i).read_unaligned() })
            .collect(),
    )
}

fn points_i(p: u64, n: i32) -> Option<Vec<Pt>> {
    if p == 0 || n <= 0 || n > 1 << 20 {
        return None;
    }
    // SAFETY: the program passed an array of `n` Point (two ints).
    Some(
        (0..n as usize)
            .map(|i| unsafe { (p as *const (i32, i32)).add(i).read_unaligned() })
            .map(|(x, y)| (x as f32, y as f32))
            .collect(),
    )
}

fn rects_f(p: u64, n: i32) -> Option<Vec<[f32; 4]>> {
    if p == 0 || n <= 0 || n > 1 << 20 {
        return None;
    }
    // SAFETY: the program passed an array of `n` RectF.
    Some(
        (0..n as usize)
            .map(|i| unsafe { (p as *const [f32; 4]).add(i).read_unaligned() })
            .collect(),
    )
}

fn rects_i(p: u64, n: i32) -> Option<Vec<[f32; 4]>> {
    if p == 0 || n <= 0 || n > 1 << 20 {
        return None;
    }
    // SAFETY: the program passed an array of `n` Rect.
    Some(
        (0..n as usize)
            .map(|i| unsafe { (p as *const [i32; 4]).add(i).read_unaligned() })
            .map(|r| [r[0] as f32, r[1] as f32, r[2] as f32, r[3] as f32])
            .collect(),
    )
}

fn text(p: *const u16, len: i32) -> Vec<u16> {
    if p.is_null() {
        return Vec::new();
    }
    if len < 0 {
        // SAFETY: a negative length means a NUL-terminated string.
        return unsafe { wstr(p) }.to_vec();
    }
    // SAFETY: the program passed `len` UTF-16 units.
    unsafe { core::slice::from_raw_parts(p, len as usize) }.to_vec()
}

// ---- Drawing surfaces -------------------------------------------------------

/// Where one drawing call puts its pixels: a DC's pixels or a bitmap.
enum Surface {
    Dc { dc: u64, view: gdi::View, org: (i32, i32) },
    Image(&'static mut Image),
}

struct Canvas {
    surface: Surface,
    /// Device pixels that may change (x0, y0, x1, y1).
    clip: (i32, i32, i32, i32),
    copy: bool,
    damage: (i32, i32, i32, i32),
}

impl Canvas {
    fn open(g: &Graphics) -> Option<Canvas> {
        let (surface, bounds) = match g.target {
            Target::Dc(h) => {
                let d = gdi::dc(h)?;
                let view = d.view()?;
                let org = d.point_px(&view, 0, 0);
                let c = view.clip;
                let b = (c.x - org.0, c.y - org.1, c.right() - org.0, c.bottom() - org.1);
                (Surface::Dc { dc: h, view, org }, b)
            }
            Target::Image(h) => {
                let img = image(h)?;
                let b = (0, 0, img.width, img.height);
                (Surface::Image(img), b)
            }
        };
        let clip = match g.clip {
            Some(c) => (bounds.0.max(c.0), bounds.1.max(c.1), bounds.2.min(c.2), bounds.3.min(c.3)),
            None => bounds,
        };
        Some(Canvas {
            surface,
            clip,
            copy: g.compositing_mode == 1,
            damage: (i32::MAX, i32::MAX, i32::MIN, i32::MIN),
        })
    }

    /// Puts `argb` at (x, y) with `cover` (0..=255).
    fn put(&mut self, x: i32, y: i32, argb: u32, cover: u32) {
        let c = self.clip;
        if x < c.0 || y < c.1 || x >= c.2 || y >= c.3 || cover == 0 {
            return;
        }
        let d = &mut self.damage;
        d.0 = d.0.min(x);
        d.1 = d.1.min(y);
        d.2 = d.2.max(x + 1);
        d.3 = d.3.max(y + 1);
        let a = (argb >> 24) * cover / 255;
        match &mut self.surface {
            Surface::Dc { view, org, .. } => {
                let alpha = if self.copy { cover } else { a };
                view.blend(x + org.0, y + org.1, argb & 0x00ff_ffff, alpha);
            }
            Surface::Image(img) => {
                let dst = img.get(x, y);
                let p = if self.copy {
                    lerp(dst, argb, cover)
                } else {
                    over(argb & 0x00ff_ffff | a << 24, dst)
                };
                img.set(x, y, p);
            }
        }
    }

    fn close(self) {
        if let Surface::Dc { dc, view, org } = self.surface {
            let d = self.damage;
            if d.0 < d.2
                && let Some(dc) = gdi::dc(dc)
            {
                dc.damage(&view, Rect::new(d.0 + org.0, d.1 + org.1, d.2 - d.0, d.3 - d.1));
            }
        }
    }
}

/// `src` over `dst`, both straight ARGB.
fn over(src: u32, dst: u32) -> u32 {
    let sa = src >> 24;
    if sa == 255 {
        return src;
    }
    if sa == 0 {
        return dst;
    }
    let da = dst >> 24;
    let oa = sa + da * (255 - sa) / 255;
    if oa == 0 {
        return 0;
    }
    let ch = |s: u32, d: u32| (s * sa + d * da * (255 - sa) / 255) / oa;
    oa << 24
        | ch(src >> 16 & 0xff, dst >> 16 & 0xff) << 16
        | ch(src >> 8 & 0xff, dst >> 8 & 0xff) << 8
        | ch(src & 0xff, dst & 0xff)
}

/// From `a` towards `b` by `t` (0..=255), every channel.
fn lerp(a: u32, b: u32, t: u32) -> u32 {
    let mut out = 0;
    for shift in [0, 8, 16, 24] {
        let (x, y) = ((a >> shift & 0xff) as i32, (b >> shift & 0xff) as i32);
        out |= ((x + (y - x) * t as i32 / 255) as u32) << shift;
    }
    out
}

/// The brush's colour at device pixel (x, y); `inv` maps device to
/// world coordinates.
fn brush_at(b: &Brush, inv: &Matrix, x: i32, y: i32) -> u32 {
    match b {
        Brush::Solid(c) => *c,
        Brush::Linear { p0, p1, c0, c1, wrap } => {
            let (wx, wy) = inv.apply((x as f32 + 0.5, y as f32 + 0.5));
            let (dx, dy) = (p1.0 - p0.0, p1.1 - p0.1);
            let len = dx * dx + dy * dy;
            let mut t = if len > 0.0 { ((wx - p0.0) * dx + (wy - p0.1) * dy) / len } else { 0.0 };
            t = match wrap {
                // Tile, the default.
                0 => t - floor(t) as f32,
                // TileFlipX/Y/XY: every other tile mirrored.
                1..=3 => {
                    let k = floor(t);
                    let f = t - k as f32;
                    if k & 1 != 0 { 1.0 - f } else { f }
                }
                _ => t.clamp(0.0, 1.0),
            };
            lerp(*c0, *c1, (t * 255.0 + 0.5) as u32)
        }
        Brush::Hatch { style, fore, back } => {
            let (u, v) = (x & 7, y & 7);
            let on = match style {
                0 => v == 0,
                1 => u == 0,
                2 => (u - v) & 7 == 0,
                3 => (u + v) & 7 == 7,
                4 => u == 0 || v == 0,
                5 => (u - v) & 7 == 0 || (u + v) & 7 == 7,
                _ => (u + v) & 1 == 0,
            };
            if on { *fore } else { *back }
        }
        Brush::Texture { image, wrap, transform } => {
            let world = inv.apply((x as f32 + 0.5, y as f32 + 0.5));
            let (u, v) = transform.invert().unwrap_or(Matrix::IDENTITY).apply(world);
            let (w, h) = (image.width.max(1), image.height.max(1));
            let (mut iu, mut iv) = (floor(u), floor(v));
            if *wrap == 4 && (iu < 0 || iv < 0 || iu >= w || iv >= h) {
                return 0;
            }
            iu = iu.rem_euclid(w);
            iv = iv.rem_euclid(h);
            image.get(iu, iv)
        }
    }
}

/// Fills device polygons with a brush.
fn fill_polys(g: &Graphics, polys: &[Vec<Pt>], even_odd: bool, b: &Brush) -> Status {
    let Some(mut canvas) = Canvas::open(g) else { return WRONG_STATE };
    let inv = g.device().invert().unwrap_or(Matrix::IDENTITY);
    let clip = canvas.clip;
    raster::fill(polys, even_odd, g.aa(), clip, |y, x0, cov| {
        for (i, &c) in cov.iter().enumerate() {
            let x = x0 + i as i32;
            canvas.put(x, y, brush_at(b, &inv, x, y), c as u32);
        }
    });
    canvas.close();
    OK
}

fn device_figs(g: &Graphics, figs: &[Figure]) -> Vec<Figure> {
    let m = g.device();
    figs.iter()
        .map(|f| Figure { pts: f.pts.iter().map(|&p| m.apply(p)).collect(), closed: f.closed })
        .collect()
}

fn fill_figs(g: &Graphics, figs: &[Figure], even_odd: bool, b: &Brush) -> Status {
    let polys: Vec<Vec<Pt>> = device_figs(g, figs).into_iter().map(|f| f.pts).collect();
    fill_polys(g, &polys, even_odd, b)
}

fn dash_pattern(style: i32) -> Vec<f32> {
    match style {
        1 => vec![3.0, 1.0],
        2 => vec![1.0, 1.0],
        3 => vec![3.0, 1.0, 1.0, 1.0],
        4 => vec![3.0, 1.0, 1.0, 1.0, 1.0, 1.0],
        _ => Vec::new(),
    }
}

fn draw_figs(g: &Graphics, figs: &[Figure], p: &Pen) -> Status {
    let m = g.device();
    // A pen in world units scales with the transform; GDI+'s pixel
    // pens of width 0 or 1 stay one pixel wide.
    let width = if p.unit == 2 && p.width <= 1.0 {
        p.width
    } else {
        p.width * m.scale() * unit_pixels(p.unit).max(if p.unit == 0 { 1.0 } else { 0.0 })
    };
    let s = Stroke { width, start: p.start, end: p.end, dashes: dash_pattern(p.dash) };
    let mut polys = Vec::new();
    for f in device_figs(g, figs) {
        raster::stroke(&f, &s, &mut polys);
    }
    fill_polys(g, &polys, false, &p.brush)
}

fn cap(c: i32) -> Cap {
    match c {
        1 => Cap::Square,
        2 | 0x12 => Cap::Round,
        _ => Cap::Flat,
    }
}

// ---- Start-up --------------------------------------------------------------

extern "win64" fn GdiplusStartup(
    token: *mut u64,
    input: *const u32,
    output: *mut [u64; 2],
) -> Status {
    if token.is_null() || input.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: GdiplusStartupInput: version (u32), callback, then two BOOLs.
    let (version, suppress) = unsafe { (*input, *(input as *const u8).add(16).cast::<i32>()) };
    if !(1..=3).contains(&version) {
        return 17; // UnsupportedGdiplusVersion
    }
    if suppress != 0 && !output.is_null() {
        out(output, [hook as *const () as u64, unhook as *const () as u64]);
    }
    out(token, 1)
}

extern "win64" fn hook(token: *mut u64) -> Status {
    out(token, 2)
}

extern "win64" fn unhook(_token: u64) {}

extern "win64" fn GdiplusShutdown(_token: u64) {}

extern "win64" fn GdipAlloc(size: usize) -> *mut u8 {
    super::ole32::CoTaskMemAlloc(size)
}

extern "win64" fn GdipFree(p: *mut u8) {
    super::ole32::CoTaskMemFree(p)
}

// ---- Graphics ----------------------------------------------------------------

extern "win64" fn GdipCreateFromHDC(hdc: u64, g: *mut u64) -> Status {
    if gdi::dc(hdc).is_none() {
        return INVALID_PARAMETER;
    }
    new_handle(Obj::Graphics(Graphics::new(Target::Dc(hdc))), g)
}

extern "win64" fn GdipCreateFromHDC2(hdc: u64, _device: u64, g: *mut u64) -> Status {
    GdipCreateFromHDC(hdc, g)
}

extern "win64" fn GdipCreateFromHWND(hwnd: u64, g: *mut u64) -> Status {
    let dc = gdi::new_dc(gdi::Target::Window { hwnd, whole: false });
    let mut gr = Graphics::new(Target::Dc(dc));
    gr.own_dc = true;
    new_handle(Obj::Graphics(gr), g)
}

extern "win64" fn GdipGetImageGraphicsContext(img: u64, g: *mut u64) -> Status {
    if image(img).is_none() {
        return INVALID_PARAMETER;
    }
    new_handle(Obj::Graphics(Graphics::new(Target::Image(img))), g)
}

extern "win64" fn GdipDeleteGraphics(g: u64) -> Status {
    match remove(g) {
        Some(Obj::Graphics(gr)) => {
            if let (true, Target::Dc(dc)) = (gr.own_dc, gr.target) {
                gdi::delete(dc);
            }
            OK
        }
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetDC(g: u64, hdc: *mut u64) -> Status {
    match graphics(g) {
        Some(Graphics { target: Target::Dc(dc), .. }) => out(hdc, *dc),
        Some(_) => NOT_IMPLEMENTED,
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipReleaseDC(g: u64, _hdc: u64) -> Status {
    if graphics(g).is_some() { OK } else { INVALID_PARAMETER }
}

extern "win64" fn GdipFlush(_g: u64, _intention: i32) -> Status {
    OK
}

extern "win64" fn GdipGraphicsClear(g: u64, colour: u32) -> Status {
    let Some(gr) = graphics(g) else { return INVALID_PARAMETER };
    let Some(mut c) = Canvas::open(gr) else { return WRONG_STATE };
    c.copy = true;
    let (x0, y0, x1, y1) = c.clip;
    for y in y0..y1 {
        for x in x0..x1 {
            c.put(x, y, colour, 255);
        }
    }
    c.close();
    OK
}

macro_rules! graphics_setting {
    ($set:ident, $get:ident, $field:ident) => {
        extern "win64" fn $set(g: u64, v: i32) -> Status {
            match graphics(g) {
                Some(gr) => {
                    gr.$field = v;
                    OK
                }
                None => INVALID_PARAMETER,
            }
        }

        extern "win64" fn $get(g: u64, v: *mut i32) -> Status {
            match graphics(g) {
                Some(gr) => out(v, gr.$field),
                None => INVALID_PARAMETER,
            }
        }
    };
}

graphics_setting!(GdipSetSmoothingMode, GdipGetSmoothingMode, smoothing);
graphics_setting!(GdipSetTextRenderingHint, GdipGetTextRenderingHint, text_hint);
graphics_setting!(GdipSetPixelOffsetMode, GdipGetPixelOffsetMode, pixel_offset);
graphics_setting!(GdipSetCompositingMode, GdipGetCompositingMode, compositing_mode);
graphics_setting!(GdipSetCompositingQuality, GdipGetCompositingQuality, compositing_quality);
graphics_setting!(GdipSetInterpolationMode, GdipGetInterpolationMode, interpolation);
graphics_setting!(GdipSetPageUnit, GdipGetPageUnit, page_unit);

extern "win64" fn set_page_scale(g: u64, scale: u64) -> Status {
    match graphics(g) {
        Some(gr) if fl(scale) > 0.0 => {
            gr.page_scale = fl(scale);
            OK
        }
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetPageScale(g: u64, v: *mut f32) -> Status {
    graphics(g).map_or(INVALID_PARAMETER, |gr| out(v, gr.page_scale))
}

extern "win64" fn GdipGetDpiX(g: u64, v: *mut f32) -> Status {
    graphics(g).map_or(INVALID_PARAMETER, |_| out(v, 96.0))
}

extern "win64" fn GdipGetDpiY(g: u64, v: *mut f32) -> Status {
    GdipGetDpiX(g, v)
}

fn with_world(g: u64, f: impl FnOnce(&mut Matrix)) -> Status {
    match graphics(g) {
        Some(gr) => {
            f(&mut gr.world);
            OK
        }
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn translate_world(g: u64, dx: u64, dy: u64, order: i32) -> Status {
    with_world(g, |m| m.combine(&Matrix::translation(fl(dx), fl(dy)), order == 1))
}

extern "win64" fn scale_world(g: u64, sx: u64, sy: u64, order: i32) -> Status {
    with_world(g, |m| m.combine(&Matrix::scaling(fl(sx), fl(sy)), order == 1))
}

extern "win64" fn rotate_world(g: u64, angle: u64, order: i32) -> Status {
    with_world(g, |m| m.combine(&Matrix::rotation(fl(angle)), order == 1))
}

extern "win64" fn GdipResetWorldTransform(g: u64) -> Status {
    with_world(g, |m| *m = Matrix::IDENTITY)
}

extern "win64" fn GdipSetWorldTransform(g: u64, m: u64) -> Status {
    let Some(&mut mm) = matrix(m) else { return INVALID_PARAMETER };
    with_world(g, |w| *w = mm)
}

extern "win64" fn GdipGetWorldTransform(g: u64, m: u64) -> Status {
    let (Some(gr), Some(mm)) = (graphics(g), matrix(m)) else { return INVALID_PARAMETER };
    *mm = gr.world;
    OK
}

extern "win64" fn GdipMultiplyWorldTransform(g: u64, m: u64, order: i32) -> Status {
    let Some(&mut mm) = matrix(m) else { return INVALID_PARAMETER };
    with_world(g, |w| w.combine(&mm, order == 1))
}

/// The device clip box of a world rectangle.
fn clip_box(gr: &Graphics, r: [f32; 4]) -> (i32, i32, i32, i32) {
    let m = gr.device();
    let corners =
        [(r[0], r[1]), (r[0] + r[2], r[1]), (r[0], r[1] + r[3]), (r[0] + r[2], r[1] + r[3])];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for c in corners {
        let (x, y) = m.apply(c);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    // Pixels whose centres are inside.
    (ceil(x0 - 0.5), ceil(y0 - 0.5), ceil(x1 - 0.5), ceil(y1 - 0.5))
}

fn set_clip(g: u64, r: [f32; 4], mode: i32) -> Status {
    let Some(gr) = graphics(g) else { return INVALID_PARAMETER };
    let b = clip_box(gr, r);
    gr.clip = match (mode, gr.clip) {
        // CombineModeIntersect with an existing clip.
        (1, Some(c)) => Some((c.0.max(b.0), c.1.max(b.1), c.2.min(b.2), c.3.min(b.3))),
        _ => Some(b),
    };
    OK
}

extern "win64" fn set_clip_rect(g: u64, x: u64, y: u64, w: u64, h: u64, mode: i32) -> Status {
    set_clip(g, [fl(x), fl(y), fl(w), fl(h)], mode)
}

extern "win64" fn GdipSetClipRectI(g: u64, x: i32, y: i32, w: i32, h: i32, mode: i32) -> Status {
    set_clip(g, [x as f32, y as f32, w as f32, h as f32], mode)
}

extern "win64" fn GdipResetClip(g: u64) -> Status {
    match graphics(g) {
        Some(gr) => {
            gr.clip = None;
            OK
        }
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipSaveGraphics(g: u64, st: *mut u32) -> Status {
    let Some(gr) = graphics(g) else { return INVALID_PARAMETER };
    let id = gr.next_state;
    gr.next_state += 1;
    gr.saved.push((id, gr.world, gr.clip));
    out(st, id)
}

extern "win64" fn GdipRestoreGraphics(g: u64, st: u32) -> Status {
    let Some(gr) = graphics(g) else { return INVALID_PARAMETER };
    if let Some(i) = gr.saved.iter().position(|s| s.0 == st) {
        let (_, w, c) = gr.saved[i];
        gr.world = w;
        gr.clip = c;
        gr.saved.truncate(i);
    }
    OK
}

// ---- Matrices ----------------------------------------------------------------

extern "win64" fn GdipCreateMatrix(m: *mut u64) -> Status {
    new_handle(Obj::Matrix(Matrix::IDENTITY), m)
}

extern "win64" fn create_matrix2(
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    dx: u64,
    dy: u64,
    m: *mut u64,
) -> Status {
    new_handle(Obj::Matrix(Matrix([fl(a), fl(b), fl(c), fl(d), fl(dx), fl(dy)])), m)
}

extern "win64" fn GdipCloneMatrix(m: u64, out_m: *mut u64) -> Status {
    let Some(&mut mm) = matrix(m) else { return INVALID_PARAMETER };
    new_handle(Obj::Matrix(mm), out_m)
}

extern "win64" fn GdipDeleteMatrix(m: u64) -> Status {
    match remove(m) {
        Some(Obj::Matrix(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn set_matrix_elements(
    m: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    dx: u64,
    dy: u64,
) -> Status {
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    *mm = Matrix([fl(a), fl(b), fl(c), fl(d), fl(dx), fl(dy)]);
    OK
}

extern "win64" fn GdipGetMatrixElements(m: u64, v: *mut [f32; 6]) -> Status {
    matrix(m).map_or(INVALID_PARAMETER, |mm| out(v, mm.0))
}

extern "win64" fn translate_matrix(m: u64, dx: u64, dy: u64, order: i32) -> Status {
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    mm.combine(&Matrix::translation(fl(dx), fl(dy)), order == 1);
    OK
}

extern "win64" fn scale_matrix(m: u64, sx: u64, sy: u64, order: i32) -> Status {
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    mm.combine(&Matrix::scaling(fl(sx), fl(sy)), order == 1);
    OK
}

extern "win64" fn rotate_matrix(m: u64, angle: u64, order: i32) -> Status {
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    mm.combine(&Matrix::rotation(fl(angle)), order == 1);
    OK
}

extern "win64" fn GdipMultiplyMatrix(m: u64, by: u64, order: i32) -> Status {
    let Some(&mut b) = matrix(by) else { return INVALID_PARAMETER };
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    mm.combine(&b, order == 1);
    OK
}

extern "win64" fn GdipInvertMatrix(m: u64) -> Status {
    let Some(mm) = matrix(m) else { return INVALID_PARAMETER };
    match mm.invert() {
        Some(i) => {
            *mm = i;
            OK
        }
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipIsMatrixIdentity(m: u64, v: *mut i32) -> Status {
    matrix(m).map_or(INVALID_PARAMETER, |mm| out(v, mm.is_identity() as i32))
}

extern "win64" fn GdipTransformMatrixPoints(m: u64, pts: *mut (f32, f32), n: i32) -> Status {
    let Some(&mut mm) = matrix(m) else { return INVALID_PARAMETER };
    if pts.is_null() || n <= 0 {
        return INVALID_PARAMETER;
    }
    for i in 0..n as usize {
        // SAFETY: the program passed `n` PointF.
        unsafe {
            let p = pts.add(i);
            p.write_unaligned(mm.apply(p.read_unaligned()));
        }
    }
    OK
}

// ---- Pens and brushes ----------------------------------------------------------

fn new_pen(brush: Brush, width: f32, unit: i32) -> Pen {
    Pen { brush, width, unit, dash: 0, start: Cap::Flat, end: Cap::Flat, join: 0, miter: 10.0 }
}

extern "win64" fn create_pen1(colour: u32, width: u64, unit: i32, p: *mut u64) -> Status {
    new_handle(Obj::Pen(new_pen(Brush::Solid(colour), fl(width), unit)), p)
}

extern "win64" fn create_pen2(b: u64, width: u64, unit: i32, p: *mut u64) -> Status {
    let Some(br) = brush(b).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Pen(new_pen(br, fl(width), unit)), p)
}

extern "win64" fn GdipClonePen(p: u64, c: *mut u64) -> Status {
    let Some(pp) = pen(p).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Pen(pp), c)
}

extern "win64" fn GdipDeletePen(p: u64) -> Status {
    match remove(p) {
        Some(Obj::Pen(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

fn with_pen(p: u64, f: impl FnOnce(&mut Pen)) -> Status {
    match pen(p) {
        Some(pp) => {
            f(pp);
            OK
        }
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn set_pen_width(p: u64, w: u64) -> Status {
    with_pen(p, |pp| pp.width = fl(w))
}

extern "win64" fn GdipGetPenWidth(p: u64, w: *mut f32) -> Status {
    pen(p).map_or(INVALID_PARAMETER, |pp| out(w, pp.width))
}

extern "win64" fn GdipSetPenColor(p: u64, c: u32) -> Status {
    with_pen(p, |pp| pp.brush = Brush::Solid(c))
}

extern "win64" fn GdipGetPenColor(p: u64, c: *mut u32) -> Status {
    match pen(p) {
        Some(Pen { brush: Brush::Solid(col), .. }) => out(c, *col),
        Some(_) => WRONG_STATE,
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipSetPenBrushFill(p: u64, b: u64) -> Status {
    let Some(br) = brush(b).cloned() else { return INVALID_PARAMETER };
    with_pen(p, |pp| pp.brush = br)
}

extern "win64" fn GdipSetPenDashStyle(p: u64, s: i32) -> Status {
    with_pen(p, |pp| pp.dash = s)
}

extern "win64" fn GdipGetPenDashStyle(p: u64, s: *mut i32) -> Status {
    pen(p).map_or(INVALID_PARAMETER, |pp| out(s, pp.dash))
}

extern "win64" fn GdipSetPenStartCap(p: u64, c: i32) -> Status {
    with_pen(p, |pp| pp.start = cap(c))
}

extern "win64" fn GdipSetPenEndCap(p: u64, c: i32) -> Status {
    with_pen(p, |pp| pp.end = cap(c))
}

extern "win64" fn GdipSetPenLineCap197819(p: u64, start: i32, end: i32, _dash: i32) -> Status {
    with_pen(p, |pp| {
        pp.start = cap(start);
        pp.end = cap(end);
    })
}

extern "win64" fn GdipSetPenLineJoin(p: u64, j: i32) -> Status {
    with_pen(p, |pp| pp.join = j)
}

extern "win64" fn GdipGetPenLineJoin(p: u64, j: *mut i32) -> Status {
    pen(p).map_or(INVALID_PARAMETER, |pp| out(j, pp.join))
}

extern "win64" fn set_pen_miter(p: u64, m: u64) -> Status {
    with_pen(p, |pp| pp.miter = fl(m))
}

extern "win64" fn GdipCreateSolidFill(c: u32, b: *mut u64) -> Status {
    new_handle(Obj::Brush(Brush::Solid(c)), b)
}

extern "win64" fn GdipSetSolidFillColor(b: u64, c: u32) -> Status {
    match brush(b) {
        Some(br @ Brush::Solid(_)) => {
            *br = Brush::Solid(c);
            OK
        }
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetSolidFillColor(b: u64, c: *mut u32) -> Status {
    match brush(b) {
        Some(Brush::Solid(col)) => out(c, *col),
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipCreateLineBrush(
    p0: u64,
    p1: u64,
    c0: u32,
    c1: u32,
    wrap: i32,
    b: *mut u64,
) -> Status {
    let (Some(a), Some(z)) = (points_f(p0, 1), points_f(p1, 1)) else { return INVALID_PARAMETER };
    new_handle(Obj::Brush(Brush::Linear { p0: a[0], p1: z[0], c0, c1, wrap }), b)
}

extern "win64" fn GdipCreateLineBrushI(
    p0: u64,
    p1: u64,
    c0: u32,
    c1: u32,
    wrap: i32,
    b: *mut u64,
) -> Status {
    let (Some(a), Some(z)) = (points_i(p0, 1), points_i(p1, 1)) else { return INVALID_PARAMETER };
    new_handle(Obj::Brush(Brush::Linear { p0: a[0], p1: z[0], c0, c1, wrap }), b)
}

fn line_from_rect(r: [f32; 4], c0: u32, c1: u32, mode: i32, wrap: i32) -> Brush {
    let [x, y, w, h] = r;
    // LinearGradientMode: horizontal, vertical, forward and backward
    // diagonal. The colour changes along the rectangle's direction.
    let (p0, p1) = match mode {
        1 => ((x, y), (x, y + h)),
        2 | 3 => {
            // Perpendicular to the other diagonal, through the corners.
            let (dx, dy) = if mode == 2 { (w, h) } else { (-w, h) };
            let start = if mode == 2 { (x, y) } else { (x + w, y) };
            let len = dx * dx + dy * dy;
            let k = if len > 0.0 { (w * h * 2.0) / len } else { 0.0 };
            let (nx, ny) =
                if mode == 2 { (h * k / 2.0, w * k / 2.0) } else { (-h * k / 2.0, w * k / 2.0) };
            (
                start,
                (
                    start.0 + nx * 2.0 * w / (w + h).max(1.0),
                    start.1 + ny * 2.0 * h / (w + h).max(1.0),
                ),
            )
        }
        _ => ((x, y), (x + w, y)),
    };
    Brush::Linear { p0, p1, c0, c1, wrap }
}

extern "win64" fn GdipCreateLineBrushFromRect(
    r: u64,
    c0: u32,
    c1: u32,
    mode: i32,
    wrap: i32,
    b: *mut u64,
) -> Status {
    let Some(rr) = rects_f(r, 1) else { return INVALID_PARAMETER };
    new_handle(Obj::Brush(line_from_rect(rr[0], c0, c1, mode, wrap)), b)
}

extern "win64" fn GdipCreateLineBrushFromRectI(
    r: u64,
    c0: u32,
    c1: u32,
    mode: i32,
    wrap: i32,
    b: *mut u64,
) -> Status {
    let Some(rr) = rects_i(r, 1) else { return INVALID_PARAMETER };
    new_handle(Obj::Brush(line_from_rect(rr[0], c0, c1, mode, wrap)), b)
}

extern "win64" fn GdipSetLineWrapMode(b: u64, mode: i32) -> Status {
    match brush(b) {
        Some(Brush::Linear { wrap, .. }) => {
            *wrap = mode;
            OK
        }
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetLineColors(b: u64, c: *mut [u32; 2]) -> Status {
    match brush(b) {
        Some(Brush::Linear { c0, c1, .. }) => out(c, [*c0, *c1]),
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipCreateHatchBrush(style: i32, fore: u32, back: u32, b: *mut u64) -> Status {
    new_handle(Obj::Brush(Brush::Hatch { style, fore, back }), b)
}

extern "win64" fn GdipCreateTexture(img: u64, wrap: i32, b: *mut u64) -> Status {
    let Some(i) = image(img) else { return INVALID_PARAMETER };
    let t = Brush::Texture { image: Box::new(i.copy()), wrap, transform: Matrix::IDENTITY };
    new_handle(Obj::Brush(t), b)
}

extern "win64" fn GdipSetTextureTransform(b: u64, m: u64) -> Status {
    let Some(&mut mm) = matrix(m) else { return INVALID_PARAMETER };
    match brush(b) {
        Some(Brush::Texture { transform, .. }) => {
            *transform = mm;
            OK
        }
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipCloneBrush(b: u64, c: *mut u64) -> Status {
    let Some(br) = brush(b).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Brush(br), c)
}

extern "win64" fn GdipDeleteBrush(b: u64) -> Status {
    match remove(b) {
        Some(Obj::Brush(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetBrushType(b: u64, t: *mut i32) -> Status {
    let kind = match brush(b) {
        Some(Brush::Solid(_)) => 0,
        Some(Brush::Hatch { .. }) => 1,
        Some(Brush::Texture { .. }) => 2,
        Some(Brush::Linear { .. }) => 4,
        None => return INVALID_PARAMETER,
    };
    out(t, kind)
}

// ---- Drawing -------------------------------------------------------------------

fn draw(g: u64, p: u64, figs: &[Figure]) -> Status {
    let (Some(gr), Some(pp)) = (graphics(g).cloned(), pen(p).cloned()) else {
        return INVALID_PARAMETER;
    };
    draw_figs(&gr, figs, &pp)
}

fn fill(g: u64, b: u64, figs: &[Figure], even_odd: bool) -> Status {
    let (Some(gr), Some(br)) = (graphics(g).cloned(), brush(b).cloned()) else {
        return INVALID_PARAMETER;
    };
    fill_figs(&gr, figs, even_odd, &br)
}

fn open(pts: Vec<Pt>) -> Figure {
    Figure { pts, closed: false }
}

fn closed(pts: Vec<Pt>) -> Figure {
    Figure { pts, closed: true }
}

fn arc_fig(r: [f32; 4], start: f32, sweep: f32) -> Figure {
    let mut pts = Vec::new();
    raster::arc(r[0], r[1], r[2], r[3], start, sweep, &mut pts);
    open(pts)
}

fn pie_fig(r: [f32; 4], start: f32, sweep: f32) -> Figure {
    let mut pts = vec![(r[0] + r[2] / 2.0, r[1] + r[3] / 2.0)];
    raster::arc(r[0], r[1], r[2], r[3], start, sweep, &mut pts);
    closed(pts)
}

fn beziers(pts: &[Pt]) -> Option<Vec<Pt>> {
    if pts.len() < 4 || !(pts.len() - 1).is_multiple_of(3) {
        return None;
    }
    let mut out = vec![pts[0]];
    for k in (0..pts.len() - 1).step_by(3) {
        raster::bezier([pts[k], pts[k + 1], pts[k + 2], pts[k + 3]], &mut out);
    }
    Some(out)
}

extern "win64" fn draw_line(g: u64, p: u64, x0: u64, y0: u64, x1: u64, y1: u64) -> Status {
    draw(g, p, &[open(vec![(fl(x0), fl(y0)), (fl(x1), fl(y1))])])
}

extern "win64" fn GdipDrawLineI(g: u64, p: u64, x0: i32, y0: i32, x1: i32, y1: i32) -> Status {
    draw(g, p, &[open(vec![(x0 as f32, y0 as f32), (x1 as f32, y1 as f32)])])
}

extern "win64" fn GdipDrawLines(g: u64, p: u64, pts: u64, n: i32) -> Status {
    points_f(pts, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &[open(v)]))
}

extern "win64" fn GdipDrawLinesI(g: u64, p: u64, pts: u64, n: i32) -> Status {
    points_i(pts, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &[open(v)]))
}

extern "win64" fn draw_rectangle(g: u64, p: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    draw(g, p, &[raster::rectangle(fl(x), fl(y), fl(w), fl(h))])
}

extern "win64" fn GdipDrawRectangleI(g: u64, p: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    draw(g, p, &[raster::rectangle(x as f32, y as f32, w as f32, h as f32)])
}

fn rect_figs(r: Vec<[f32; 4]>) -> Vec<Figure> {
    r.into_iter().map(|r| raster::rectangle(r[0], r[1], r[2], r[3])).collect()
}

extern "win64" fn GdipDrawRectangles(g: u64, p: u64, r: u64, n: i32) -> Status {
    rects_f(r, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &rect_figs(v)))
}

extern "win64" fn GdipDrawRectanglesI(g: u64, p: u64, r: u64, n: i32) -> Status {
    rects_i(r, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &rect_figs(v)))
}

extern "win64" fn fill_rectangle(g: u64, b: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    fill(g, b, &[raster::rectangle(fl(x), fl(y), fl(w), fl(h))], false)
}

extern "win64" fn GdipFillRectangleI(g: u64, b: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    fill(g, b, &[raster::rectangle(x as f32, y as f32, w as f32, h as f32)], false)
}

extern "win64" fn GdipFillRectangles(g: u64, b: u64, r: u64, n: i32) -> Status {
    rects_f(r, n).map_or(INVALID_PARAMETER, |v| fill(g, b, &rect_figs(v), false))
}

extern "win64" fn GdipFillRectanglesI(g: u64, b: u64, r: u64, n: i32) -> Status {
    rects_i(r, n).map_or(INVALID_PARAMETER, |v| fill(g, b, &rect_figs(v), false))
}

extern "win64" fn draw_ellipse(g: u64, p: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    draw(g, p, &[raster::ellipse(fl(x), fl(y), fl(w), fl(h))])
}

extern "win64" fn GdipDrawEllipseI(g: u64, p: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    draw(g, p, &[raster::ellipse(x as f32, y as f32, w as f32, h as f32)])
}

extern "win64" fn fill_ellipse(g: u64, b: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    fill(g, b, &[raster::ellipse(fl(x), fl(y), fl(w), fl(h))], false)
}

extern "win64" fn GdipFillEllipseI(g: u64, b: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    fill(g, b, &[raster::ellipse(x as f32, y as f32, w as f32, h as f32)], false)
}

extern "win64" fn draw_arc(
    g: u64,
    p: u64,
    x: u64,
    y: u64,
    w: u64,
    h: u64,
    s: u64,
    sw: u64,
) -> Status {
    draw(g, p, &[arc_fig([fl(x), fl(y), fl(w), fl(h)], fl(s), fl(sw))])
}

extern "win64" fn GdipDrawArcI(
    g: u64,
    p: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: u64,
    sw: u64,
) -> Status {
    draw(g, p, &[arc_fig([x as f32, y as f32, w as f32, h as f32], fl(s), fl(sw))])
}

extern "win64" fn draw_pie(
    g: u64,
    p: u64,
    x: u64,
    y: u64,
    w: u64,
    h: u64,
    s: u64,
    sw: u64,
) -> Status {
    draw(g, p, &[pie_fig([fl(x), fl(y), fl(w), fl(h)], fl(s), fl(sw))])
}

extern "win64" fn GdipDrawPieI(
    g: u64,
    p: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: u64,
    sw: u64,
) -> Status {
    draw(g, p, &[pie_fig([x as f32, y as f32, w as f32, h as f32], fl(s), fl(sw))])
}

extern "win64" fn fill_pie(
    g: u64,
    b: u64,
    x: u64,
    y: u64,
    w: u64,
    h: u64,
    s: u64,
    sw: u64,
) -> Status {
    fill(g, b, &[pie_fig([fl(x), fl(y), fl(w), fl(h)], fl(s), fl(sw))], false)
}

extern "win64" fn GdipFillPieI(
    g: u64,
    b: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: u64,
    sw: u64,
) -> Status {
    fill(g, b, &[pie_fig([x as f32, y as f32, w as f32, h as f32], fl(s), fl(sw))], false)
}

extern "win64" fn GdipDrawPolygon(g: u64, p: u64, pts: u64, n: i32) -> Status {
    points_f(pts, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &[closed(v)]))
}

extern "win64" fn GdipDrawPolygonI(g: u64, p: u64, pts: u64, n: i32) -> Status {
    points_i(pts, n).map_or(INVALID_PARAMETER, |v| draw(g, p, &[closed(v)]))
}

extern "win64" fn GdipFillPolygon(g: u64, b: u64, pts: u64, n: i32, mode: i32) -> Status {
    points_f(pts, n).map_or(INVALID_PARAMETER, |v| fill(g, b, &[closed(v)], mode == 0))
}

extern "win64" fn GdipFillPolygonI(g: u64, b: u64, pts: u64, n: i32, mode: i32) -> Status {
    points_i(pts, n).map_or(INVALID_PARAMETER, |v| fill(g, b, &[closed(v)], mode == 0))
}

extern "win64" fn GdipFillPolygon2(g: u64, b: u64, pts: u64, n: i32) -> Status {
    GdipFillPolygon(g, b, pts, n, 0)
}

extern "win64" fn GdipFillPolygon2I(g: u64, b: u64, pts: u64, n: i32) -> Status {
    GdipFillPolygonI(g, b, pts, n, 0)
}

extern "win64" fn draw_bezier(
    g: u64,
    p: u64,
    x0: u64,
    y0: u64,
    x1: u64,
    y1: u64,
    x2: u64,
    y2: u64,
    x3: u64,
    y3: u64,
) -> Status {
    let pts = [(fl(x0), fl(y0)), (fl(x1), fl(y1)), (fl(x2), fl(y2)), (fl(x3), fl(y3))];
    draw(g, p, &[open(beziers(&pts).unwrap_or_default())])
}

extern "win64" fn GdipDrawBezierI(
    g: u64,
    p: u64,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    x3: i32,
    y3: i32,
) -> Status {
    let pts = [x0, y0, x1, y1, x2, y2, x3, y3].map(|v| v as f32);
    let pts = [(pts[0], pts[1]), (pts[2], pts[3]), (pts[4], pts[5]), (pts[6], pts[7])];
    draw(g, p, &[open(beziers(&pts).unwrap_or_default())])
}

extern "win64" fn GdipDrawBeziers(g: u64, p: u64, pts: u64, n: i32) -> Status {
    match points_f(pts, n).and_then(|v| beziers(&v)) {
        Some(v) => draw(g, p, &[open(v)]),
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipDrawBeziersI(g: u64, p: u64, pts: u64, n: i32) -> Status {
    match points_i(pts, n).and_then(|v| beziers(&v)) {
        Some(v) => draw(g, p, &[open(v)]),
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipDrawPath(g: u64, p: u64, pa: u64) -> Status {
    let Some(figs) = path(pa).map(|x| x.figs.clone()) else { return INVALID_PARAMETER };
    draw(g, p, &figs)
}

extern "win64" fn GdipFillPath(g: u64, b: u64, pa: u64) -> Status {
    let Some((figs, alt)) = path(pa).map(|x| (x.figs.clone(), x.alternate)) else {
        return INVALID_PARAMETER;
    };
    fill(g, b, &figs, alt)
}

// ---- Paths ---------------------------------------------------------------------

extern "win64" fn GdipCreatePath(mode: i32, p: *mut u64) -> Status {
    new_handle(Obj::Path(Path { alternate: mode == 0, new_figure: true, ..Path::default() }), p)
}

extern "win64" fn GdipClonePath(p: u64, c: *mut u64) -> Status {
    let Some(pp) = path(p).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Path(pp), c)
}

extern "win64" fn GdipDeletePath(p: u64) -> Status {
    match remove(p) {
        Some(Obj::Path(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

fn with_path(p: u64, f: impl FnOnce(&mut Path)) -> Status {
    match path(p) {
        Some(pp) => {
            f(pp);
            OK
        }
        None => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipResetPath(p: u64) -> Status {
    with_path(p, |pp| {
        pp.figs.clear();
        pp.new_figure = true;
        pp.alternate = true;
    })
}

extern "win64" fn GdipStartPathFigure(p: u64) -> Status {
    with_path(p, |pp| pp.new_figure = true)
}

extern "win64" fn GdipClosePathFigure(p: u64) -> Status {
    with_path(p, |pp| {
        if let Some(f) = pp.figs.last_mut() {
            f.closed = true;
        }
        pp.new_figure = true;
    })
}

extern "win64" fn GdipClosePathFigures(p: u64) -> Status {
    with_path(p, |pp| {
        pp.figs.iter_mut().for_each(|f| f.closed = true);
        pp.new_figure = true;
    })
}

extern "win64" fn GdipSetPathFillMode(p: u64, mode: i32) -> Status {
    with_path(p, |pp| pp.alternate = mode == 0)
}

extern "win64" fn GdipGetPathFillMode(p: u64, mode: *mut i32) -> Status {
    path(p).map_or(INVALID_PARAMETER, |pp| out(mode, if pp.alternate { 0 } else { 1 }))
}

extern "win64" fn GdipGetPointCount(p: u64, n: *mut i32) -> Status {
    path(p).map_or(INVALID_PARAMETER, |pp| out(n, pp.count() as i32))
}

extern "win64" fn add_path_line(p: u64, x0: u64, y0: u64, x1: u64, y1: u64) -> Status {
    with_path(p, |pp| pp.add(&[(fl(x0), fl(y0)), (fl(x1), fl(y1))], false))
}

extern "win64" fn GdipAddPathLineI(p: u64, x0: i32, y0: i32, x1: i32, y1: i32) -> Status {
    with_path(p, |pp| pp.add(&[(x0 as f32, y0 as f32), (x1 as f32, y1 as f32)], false))
}

extern "win64" fn GdipAddPathLine2(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_f(pts, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn GdipAddPathLine2I(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_i(pts, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn add_path_rectangle(p: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    with_path(p, |pp| pp.add_closed(raster::rectangle(fl(x), fl(y), fl(w), fl(h))))
}

extern "win64" fn GdipAddPathRectangleI(p: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    with_path(p, |pp| pp.add_closed(raster::rectangle(x as f32, y as f32, w as f32, h as f32)))
}

extern "win64" fn GdipAddPathRectangles(p: u64, r: u64, n: i32) -> Status {
    let Some(v) = rects_f(r, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| rect_figs(v).into_iter().for_each(|f| pp.add_closed(f)))
}

extern "win64" fn GdipAddPathRectanglesI(p: u64, r: u64, n: i32) -> Status {
    let Some(v) = rects_i(r, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| rect_figs(v).into_iter().for_each(|f| pp.add_closed(f)))
}

extern "win64" fn add_path_ellipse(p: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    with_path(p, |pp| pp.add_closed(raster::ellipse(fl(x), fl(y), fl(w), fl(h))))
}

extern "win64" fn GdipAddPathEllipseI(p: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    with_path(p, |pp| pp.add_closed(raster::ellipse(x as f32, y as f32, w as f32, h as f32)))
}

extern "win64" fn add_path_arc(p: u64, x: u64, y: u64, w: u64, h: u64, s: u64, sw: u64) -> Status {
    let f = arc_fig([fl(x), fl(y), fl(w), fl(h)], fl(s), fl(sw));
    with_path(p, |pp| pp.add(&f.pts, false))
}

extern "win64" fn GdipAddPathArcI(
    p: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: u64,
    sw: u64,
) -> Status {
    let f = arc_fig([x as f32, y as f32, w as f32, h as f32], fl(s), fl(sw));
    with_path(p, |pp| pp.add(&f.pts, false))
}

extern "win64" fn add_path_pie(p: u64, x: u64, y: u64, w: u64, h: u64, s: u64, sw: u64) -> Status {
    with_path(p, |pp| pp.add_closed(pie_fig([fl(x), fl(y), fl(w), fl(h)], fl(s), fl(sw))))
}

extern "win64" fn GdipAddPathPieI(
    p: u64,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    s: u64,
    sw: u64,
) -> Status {
    with_path(p, |pp| {
        pp.add_closed(pie_fig([x as f32, y as f32, w as f32, h as f32], fl(s), fl(sw)))
    })
}

extern "win64" fn add_path_bezier(
    p: u64,
    x0: u64,
    y0: u64,
    x1: u64,
    y1: u64,
    x2: u64,
    y2: u64,
    x3: u64,
    y3: u64,
) -> Status {
    let pts = [(fl(x0), fl(y0)), (fl(x1), fl(y1)), (fl(x2), fl(y2)), (fl(x3), fl(y3))];
    let v = beziers(&pts).unwrap_or_default();
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn GdipAddPathBezierI(
    p: u64,
    x0: i32,
    y0: i32,
    x1: i32,
    y1: i32,
    x2: i32,
    y2: i32,
    x3: i32,
    y3: i32,
) -> Status {
    let c = [x0, y0, x1, y1, x2, y2, x3, y3].map(|v| v as f32);
    let v = beziers(&[(c[0], c[1]), (c[2], c[3]), (c[4], c[5]), (c[6], c[7])]).unwrap_or_default();
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn GdipAddPathBeziers(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_f(pts, n).and_then(|v| beziers(&v)) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn GdipAddPathBeziersI(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_i(pts, n).and_then(|v| beziers(&v)) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add(&v, false))
}

extern "win64" fn GdipAddPathPolygon(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_f(pts, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add_closed(closed(v)))
}

extern "win64" fn GdipAddPathPolygonI(p: u64, pts: u64, n: i32) -> Status {
    let Some(v) = points_i(pts, n) else { return INVALID_PARAMETER };
    with_path(p, |pp| pp.add_closed(closed(v)))
}

extern "win64" fn GdipAddPathPath(p: u64, other: u64, connect: i32) -> Status {
    let Some(o) = path(other).cloned() else { return INVALID_PARAMETER };
    with_path(p, |pp| {
        for (i, f) in o.figs.iter().enumerate() {
            if i == 0 && connect != 0 {
                pp.add(&f.pts, f.closed);
            } else {
                pp.add_closed(f.clone());
            }
        }
    })
}

extern "win64" fn GdipTransformPath(p: u64, m: u64) -> Status {
    let Some(&mut mm) = matrix(m) else { return with_path(p, |_| {}) };
    with_path(p, |pp| {
        for f in &mut pp.figs {
            f.pts.iter_mut().for_each(|q| *q = mm.apply(*q));
        }
    })
}

extern "win64" fn GdipGetPathWorldBounds(p: u64, r: *mut [f32; 4], m: u64, _pen: u64) -> Status {
    let Some(pp) = path(p) else { return INVALID_PARAMETER };
    let mm = matrix(m).map_or(Matrix::IDENTITY, |x| *x);
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for q in pp.figs.iter().flat_map(|f| f.pts.iter()) {
        let (x, y) = mm.apply(*q);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    if x0 > x1 {
        return out(r, [0.0; 4]);
    }
    out(r, [x0, y0, x1 - x0, y1 - y0])
}

// ---- Images ----------------------------------------------------------------------

fn decode(data: &[u8]) -> Option<Image> {
    if data.starts_with(b"BM") && data.len() > 14 {
        let (w, h, px) = gdi::decode_dib(&data[14..])?;
        let bpp = u16::from_le_bytes([data[28], data[29]]);
        let format = if bpp == 32 {
            PF_32RGB
        } else if bpp <= 8 {
            PF_8INDEXED
        } else {
            PF_24RGB
        };
        let px = px.into_iter().map(|p| p | 0xff00_0000).collect();
        return Some(Image::from_pixels(w, h, px, format, FORMAT_BMP));
    }
    let img = foddi_image::decode(data, 64 << 20).ok()?;
    let (format, raw) = if data.starts_with(b"\x89PNG") {
        (PF_32ARGB, FORMAT_PNG)
    } else if data.starts_with(b"GIF") {
        (PF_8INDEXED, FORMAT_GIF)
    } else {
        (PF_24RGB, FORMAT_JPEG)
    };
    Some(Image::from_pixels(img.width as i32, img.height as i32, img.pixels, format, raw))
}

extern "win64" fn GdipLoadImageFromFile(name: *const u16, img: *mut u64) -> Status {
    if name.is_null() || img.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: a NUL-terminated file name from the program.
    let name = super::utf16_to_string(unsafe { wstr(name) });
    let Ok(full) = files::full_path(&name) else { return FILE_NOT_FOUND };
    let Ok(data) = files::read_all(&full) else { return FILE_NOT_FOUND };
    match decode(&data) {
        Some(i) => new_handle(Obj::Image(i), img),
        None => OUT_OF_MEMORY,
    }
}

extern "win64" fn GdipLoadImageFromFileICM(name: *const u16, img: *mut u64) -> Status {
    GdipLoadImageFromFile(name, img)
}

extern "win64" fn GdipCreateBitmapFromFile(name: *const u16, img: *mut u64) -> Status {
    GdipLoadImageFromFile(name, img)
}

extern "win64" fn GdipCreateBitmapFromFileICM(name: *const u16, img: *mut u64) -> Status {
    GdipLoadImageFromFile(name, img)
}

extern "win64" fn GdipCreateBitmapFromScan0(
    w: i32,
    h: i32,
    stride: i32,
    format: i32,
    scan0: u64,
    b: *mut u64,
) -> Status {
    if w <= 0 || h <= 0 || (w as i64 * h as i64) > 1 << 26 {
        return INVALID_PARAMETER;
    }
    let mut img = Image::new(w, h, format);
    if scan0 != 0 {
        match format {
            PF_32ARGB | PF_32PARGB | PF_32RGB => {
                img.store = Store::External { base: scan0, stride: stride as isize / 4 };
            }
            PF_24RGB => {
                // Copied in: 24-bit pixels are not kept live.
                let mut px = Vec::with_capacity((w * h) as usize);
                for y in 0..h as isize {
                    for x in 0..w as isize {
                        // SAFETY: the program's buffer holds `h` rows of
                        // `stride` bytes with 3 bytes per pixel.
                        let p = unsafe { (scan0 as *const u8).offset(y * stride as isize + x * 3) };
                        // SAFETY: as above.
                        let (b0, g0, r0) = unsafe { (*p, *p.add(1), *p.add(2)) };
                        px.push(0xff00_0000 | (r0 as u32) << 16 | (g0 as u32) << 8 | b0 as u32);
                    }
                }
                img.store = Store::Owned(px);
            }
            _ => return NOT_IMPLEMENTED,
        }
    } else if !matches!(
        format,
        PF_32ARGB | PF_32PARGB | PF_32RGB | PF_24RGB | 0x0002_1005 | 0x0002_1006
    ) {
        // Other formats are kept as 32-bit RGB.
        img.format = PF_32RGB;
    }
    new_handle(Obj::Image(img), b)
}

extern "win64" fn GdipCreateBitmapFromGraphics(w: i32, h: i32, _g: u64, b: *mut u64) -> Status {
    GdipCreateBitmapFromScan0(w, h, 0, PF_32PARGB, 0, b)
}

extern "win64" fn GdipCreateBitmapFromHBITMAP(hbm: u64, _pal: u64, b: *mut u64) -> Status {
    let Some(gdi::Object::Bitmap(bm)) = gdi::get(hbm) else { return INVALID_PARAMETER };
    let px = bm.top_down().into_iter().map(|p| p | 0xff00_0000).collect();
    new_handle(
        Obj::Image(Image::from_pixels(bm.width, bm.height, px, PF_32RGB, FORMAT_MEMORY_BMP)),
        b,
    )
}

extern "win64" fn GdipCreateHBITMAPFromBitmap(b: u64, hbm: *mut u64, background: u32) -> Status {
    let Some(img) = image(b) else { return INVALID_PARAMETER };
    let px: Vec<u32> =
        img.pixels().into_iter().map(|p| over(p, background | 0xff00_0000) & 0x00ff_ffff).collect();
    let h =
        gdi::add(gdi::Object::Bitmap(gdi::Bitmap::from_pixels(img.width, img.height, &px, true)));
    out(hbm, h)
}

extern "win64" fn GdipCloneImage(img: u64, c: *mut u64) -> Status {
    let Some(i) = image(img) else { return INVALID_PARAMETER };
    let copy = i.copy();
    new_handle(Obj::Image(copy), c)
}

fn clone_area(src: u64, r: (i32, i32, i32, i32), format: i32, dst: *mut u64) -> Status {
    let Some(i) = image(src) else { return INVALID_PARAMETER };
    let (x, y, w, h) = r;
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x + w > i.width || y + h > i.height {
        return INVALID_PARAMETER;
    }
    let mut px = Vec::with_capacity((w * h) as usize);
    for yy in y..y + h {
        for xx in x..x + w {
            px.push(i.get(xx, yy));
        }
    }
    let format = if format == 0 { i.format } else { format };
    new_handle(Obj::Image(Image::from_pixels(w, h, px, format, i.raw)), dst)
}

extern "win64" fn GdipCloneBitmapAreaI(
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    format: i32,
    src: u64,
    dst: *mut u64,
) -> Status {
    clone_area(src, (x, y, w, h), format, dst)
}

extern "win64" fn clone_bitmap_area(
    x: u64,
    y: u64,
    w: u64,
    h: u64,
    format: i32,
    src: u64,
    dst: *mut u64,
) -> Status {
    let r = |v: u64| (fl(v) + 0.5) as i32;
    clone_area(src, (r(x), r(y), r(w), r(h)), format, dst)
}

extern "win64" fn GdipDisposeImage(img: u64) -> Status {
    match remove(img) {
        Some(Obj::Image(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetImageWidth(img: u64, w: *mut u32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |i| out(w, i.width as u32))
}

extern "win64" fn GdipGetImageHeight(img: u64, h: *mut u32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |i| out(h, i.height as u32))
}

extern "win64" fn GdipGetImageDimension(img: u64, w: *mut f32, h: *mut f32) -> Status {
    let Some(i) = image(img) else { return INVALID_PARAMETER };
    out(w, i.width as f32);
    out(h, i.height as f32)
}

extern "win64" fn GdipGetImageBounds(img: u64, r: *mut [f32; 4], unit: *mut i32) -> Status {
    let Some(i) = image(img) else { return INVALID_PARAMETER };
    out(unit, 2);
    out(r, [0.0, 0.0, i.width as f32, i.height as f32])
}

extern "win64" fn GdipGetImagePixelFormat(img: u64, f: *mut i32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |i| out(f, i.format))
}

extern "win64" fn GdipGetImageType(img: u64, t: *mut i32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |_| out(t, 1))
}

extern "win64" fn GdipGetImageRawFormat(img: u64, g: *mut Guid) -> Status {
    image(img).map_or(INVALID_PARAMETER, |i| out(g, i.raw))
}

extern "win64" fn GdipGetImageHorizontalResolution(img: u64, v: *mut f32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |_| out(v, 96.0))
}

extern "win64" fn GdipGetImageVerticalResolution(img: u64, v: *mut f32) -> Status {
    GdipGetImageHorizontalResolution(img, v)
}

extern "win64" fn GdipGetImageFlags(img: u64, v: *mut u32) -> Status {
    // ImageFlagsHasAlpha (2) for alpha formats; ImageFlagsReadOnly (0x10000) never.
    image(img).map_or(INVALID_PARAMETER, |i| out(v, if i.opaque() { 0 } else { 2 }))
}

extern "win64" fn GdipImageGetFrameDimensionsCount(img: u64, n: *mut u32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |_| out(n, 1))
}

extern "win64" fn GdipImageGetFrameDimensionsList(img: u64, ids: *mut Guid, n: u32) -> Status {
    if image(img).is_none() || n < 1 {
        return INVALID_PARAMETER;
    }
    out(ids, DIMENSION_PAGE)
}

extern "win64" fn GdipImageGetFrameCount(img: u64, _dim: u64, n: *mut u32) -> Status {
    image(img).map_or(INVALID_PARAMETER, |_| out(n, 1))
}

extern "win64" fn GdipImageSelectActiveFrame(img: u64, _dim: u64, frame: u32) -> Status {
    if image(img).is_some() && frame == 0 { OK } else { INVALID_PARAMETER }
}

extern "win64" fn GdipBitmapGetPixel(b: u64, x: i32, y: i32, c: *mut u32) -> Status {
    let Some(i) = image(b) else { return INVALID_PARAMETER };
    if x < 0 || y < 0 || x >= i.width || y >= i.height {
        return INVALID_PARAMETER;
    }
    out(c, i.get(x, y))
}

extern "win64" fn GdipBitmapSetPixel(b: u64, x: i32, y: i32, c: u32) -> Status {
    let Some(i) = image(b) else { return INVALID_PARAMETER };
    if x < 0 || y < 0 || x >= i.width || y >= i.height {
        return INVALID_PARAMETER;
    }
    i.set(x, y, c);
    OK
}

/// `BitmapData` as the program sees it.
#[repr(C)]
struct BitmapData {
    width: u32,
    height: u32,
    stride: i32,
    format: i32,
    scan0: u64,
    reserved: u64,
}

fn bytes_per_pixel(format: i32) -> Option<usize> {
    match format {
        PF_32ARGB | PF_32PARGB | PF_32RGB => Some(4),
        PF_24RGB => Some(3),
        _ => None,
    }
}

fn encode_px(p: u32, format: i32, dst: &mut [u8]) {
    let p = if format == PF_32PARGB { premultiply(p) } else { p };
    dst[0] = p as u8;
    dst[1] = (p >> 8) as u8;
    dst[2] = (p >> 16) as u8;
    if dst.len() > 3 {
        dst[3] = if format == PF_32RGB { 0xff } else { (p >> 24) as u8 };
    }
}

fn decode_px(src: &[u8], format: i32) -> u32 {
    let a = if src.len() > 3 && format != PF_32RGB { src[3] as u32 } else { 0xff };
    let p = a << 24 | (src[2] as u32) << 16 | (src[1] as u32) << 8 | src[0] as u32;
    if format == PF_32PARGB { unpremultiply(p) } else { p }
}

extern "win64" fn GdipBitmapLockBits(
    b: u64,
    r: *const [i32; 4],
    flags: u32,
    format: i32,
    data: *mut BitmapData,
) -> Status {
    let Some(i) = image(b) else { return INVALID_PARAMETER };
    if data.is_null() {
        return INVALID_PARAMETER;
    }
    if i.lock.is_some() {
        return WRONG_STATE;
    }
    let rect = if r.is_null() {
        (0, 0, i.width, i.height)
    } else {
        // SAFETY: a Rect from the program.
        let rr = unsafe { r.read_unaligned() };
        (rr[0], rr[1], rr[2], rr[3])
    };
    let (x, y, w, h) = rect;
    if w <= 0 || h <= 0 || x < 0 || y < 0 || x + w > i.width || y + h > i.height {
        return INVALID_PARAMETER;
    }
    let Some(bpp) = bytes_per_pixel(format) else { return NOT_IMPLEMENTED };
    let (scan0, stride, buf) = if flags & 4 != 0 {
        // ImageLockModeUserInputBuf: the program's buffer and stride.
        // SAFETY: the program filled in Stride and Scan0.
        let d = unsafe { data.read_unaligned() };
        (d.scan0, d.stride as isize, None)
    } else {
        let stride = (w as usize * bpp).div_ceil(4) * 4;
        let mut v = vec![0u8; stride * h as usize];
        let p = v.as_mut_ptr() as u64;
        // A Vec's heap buffer stays put while the Vec is moved.
        (p, stride as isize, Some(core::mem::take(&mut v)))
    };
    if flags & 1 != 0 {
        for yy in 0..h {
            for xx in 0..w {
                let off = yy as isize * stride + xx as isize * bpp as isize;
                // SAFETY: inside the buffer of `h` rows of `stride` bytes.
                let dst =
                    unsafe { core::slice::from_raw_parts_mut((scan0 as *mut u8).offset(off), bpp) };
                encode_px(i.get(x + xx, y + yy), format, dst);
            }
        }
    }
    i.lock = Some(Lock { rect, flags, format, buf, scan0, stride });
    out(
        data,
        BitmapData {
            width: w as u32,
            height: h as u32,
            stride: stride as i32,
            format,
            scan0,
            reserved: 0,
        },
    )
}

extern "win64" fn GdipBitmapUnlockBits(b: u64, _data: u64) -> Status {
    let Some(i) = image(b) else { return INVALID_PARAMETER };
    let Some(l) = i.lock.take() else { return WRONG_STATE };
    if l.flags & 2 != 0 {
        let (x, y, w, h) = l.rect;
        let bpp = bytes_per_pixel(l.format).unwrap_or(4);
        for yy in 0..h {
            for xx in 0..w {
                let off = yy as isize * l.stride + xx as isize * bpp as isize;
                // SAFETY: the locked buffer, as in GdipBitmapLockBits.
                let src =
                    unsafe { core::slice::from_raw_parts((l.scan0 as *const u8).offset(off), bpp) };
                i.set(x + xx, y + yy, decode_px(src, l.format));
            }
        }
    }
    drop(l.buf);
    OK
}

// ---- Codecs ------------------------------------------------------------------------

#[derive(Clone, Copy)]
struct Codec {
    clsid: Guid,
    format: Guid,
    name: &'static str,
    ext: &'static str,
    mime: &'static str,
    description: &'static str,
}

const ENCODERS: [Codec; 2] = [
    Codec {
        clsid: ENCODER_BMP,
        format: FORMAT_BMP,
        name: "Built-in BMP Codec",
        ext: "*.BMP;*.DIB;*.RLE",
        mime: "image/bmp",
        description: "BMP",
    },
    Codec {
        clsid: ENCODER_PNG,
        format: FORMAT_PNG,
        name: "Built-in PNG Codec",
        ext: "*.PNG",
        mime: "image/png",
        description: "PNG",
    },
];

const DECODERS: [Codec; 4] = [
    ENCODERS[0],
    Codec {
        clsid: ENCODER_JPEG,
        format: FORMAT_JPEG,
        name: "Built-in JPEG Codec",
        ext: "*.JPG;*.JPEG;*.JPE;*.JFIF",
        mime: "image/jpeg",
        description: "JPEG",
    },
    Codec {
        clsid: ENCODER_GIF,
        format: FORMAT_GIF,
        name: "Built-in GIF Codec",
        ext: "*.GIF",
        mime: "image/gif",
        description: "GIF",
    },
    ENCODERS[1],
];

/// Size of `ImageCodecInfo` on x64.
const CODEC_INFO: usize = 104;

fn codecs_size(list: &[Codec]) -> usize {
    list.iter()
        .map(|c| {
            CODEC_INFO
                + 2 * (c.name.len() + c.ext.len() + c.mime.len() + c.description.len() + 4)
                + 2
        })
        .sum()
}

fn put_codecs(list: &[Codec], n: u32, size: u32, buf: *mut u8, encoder: bool) -> Status {
    if buf.is_null() || n as usize != list.len() {
        return INVALID_PARAMETER;
    }
    if (size as usize) < codecs_size(list) {
        return INSUFFICIENT_BUFFER;
    }
    // SAFETY: the program gave a buffer of `size` bytes, checked above.
    let mem = unsafe { core::slice::from_raw_parts_mut(buf, size as usize) };
    mem.fill(0);
    let mut strings = CODEC_INFO * list.len();
    for (k, c) in list.iter().enumerate() {
        let base = k * CODEC_INFO;
        // SAFETY: Guid is plain data of 16 bytes.
        let g = |g: &Guid| unsafe { core::mem::transmute::<Guid, [u8; 16]>(*g) };
        mem[base..base + 16].copy_from_slice(&g(&c.clsid));
        mem[base + 16..base + 32].copy_from_slice(&g(&c.format));
        let texts = [c.name, "", c.description, c.ext, c.mime];
        for (j, t) in texts.iter().enumerate() {
            let at = buf as u64 + strings as u64;
            mem[base + 32 + j * 8..base + 40 + j * 8].copy_from_slice(&at.to_le_bytes());
            for u in t.encode_utf16() {
                mem[strings..strings + 2].copy_from_slice(&u.to_le_bytes());
                strings += 2;
            }
            strings += 2;
        }
        // Flags: Encoder 1 or Decoder 2, SupportBitmap 4, Builtin 0x10000.
        let flags: u32 = if encoder { 1 } else { 2 } | 4 | 0x1_0000;
        mem[base + 72..base + 76].copy_from_slice(&flags.to_le_bytes());
        mem[base + 76..base + 80].copy_from_slice(&1u32.to_le_bytes());
    }
    OK
}

extern "win64" fn GdipGetImageEncodersSize(n: *mut u32, size: *mut u32) -> Status {
    out(n, ENCODERS.len() as u32);
    out(size, codecs_size(&ENCODERS) as u32)
}

extern "win64" fn GdipGetImageEncoders(n: u32, size: u32, buf: *mut u8) -> Status {
    put_codecs(&ENCODERS, n, size, buf, true)
}

extern "win64" fn GdipGetImageDecodersSize(n: *mut u32, size: *mut u32) -> Status {
    out(n, DECODERS.len() as u32);
    out(size, codecs_size(&DECODERS) as u32)
}

extern "win64" fn GdipGetImageDecoders(n: u32, size: u32, buf: *mut u8) -> Status {
    put_codecs(&DECODERS, n, size, buf, false)
}

extern "win64" fn GdipSaveImageToFile(
    img: u64,
    name: *const u16,
    clsid: *const Guid,
    _params: u64,
) -> Status {
    let Some(i) = image(img) else { return INVALID_PARAMETER };
    if name.is_null() || clsid.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: a CLSID from the program.
    let clsid = unsafe { clsid.read_unaligned() };
    let px = i.pixels();
    // Alpha is kept only when some pixel needs it.
    let alpha = !i.opaque() && px.iter().any(|p| p >> 24 != 0xff);
    let bytes = if clsid == ENCODER_PNG {
        foddi_image::encode::png(i.width as u32, i.height as u32, &px, alpha)
    } else if clsid == ENCODER_BMP {
        foddi_image::encode::bmp(i.width as u32, i.height as u32, &px, alpha)
    } else {
        return UNKNOWN_IMAGE_FORMAT;
    };
    // SAFETY: a NUL-terminated file name.
    let name: String = super::utf16_to_string(unsafe { wstr(name) });
    let Ok(full) = files::full_path(&name) else { return FILE_NOT_FOUND };
    let r = files::open(&full, false, true, files::CREATE_ALWAYS).and_then(|(h, _)| {
        let r = files::file(h)
            .map_or(Err(files::werr::INVALID_HANDLE), |f| f.write(&bytes).map(|_| ()));
        files::close(h);
        r
    });
    if r.is_ok() { OK } else { 7 } // Win32Error
}

// ---- Drawing pictures -----------------------------------------------------------------

extern "win64" fn GdipCreateImageAttributes(a: *mut u64) -> Status {
    new_handle(Obj::Attributes(Attributes::default()), a)
}

extern "win64" fn GdipCloneImageAttributes(a: u64, c: *mut u64) -> Status {
    let Some(at) = attributes(a).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Attributes(at), c)
}

extern "win64" fn GdipDisposeImageAttributes(a: u64) -> Status {
    match remove(a) {
        Some(Obj::Attributes(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipSetImageAttributesColorKeys(
    a: u64,
    _kind: i32,
    enable: i32,
    low: u32,
    high: u32,
) -> Status {
    let Some(at) = attributes(a) else { return INVALID_PARAMETER };
    at.key = (enable != 0).then_some((low, high));
    OK
}

extern "win64" fn GdipSetImageAttributesColorMatrix(
    a: u64,
    _kind: i32,
    enable: i32,
    m: *const [[f32; 5]; 5],
    _grey: u64,
    _flags: i32,
) -> Status {
    let Some(at) = attributes(a) else { return INVALID_PARAMETER };
    at.matrix = if enable != 0 && !m.is_null() {
        // SAFETY: a ColorMatrix (25 floats) from the program.
        Some(unsafe { m.read_unaligned() })
    } else {
        None
    };
    OK
}

fn apply_attributes(p: u32, a: &Attributes) -> u32 {
    if let Some((lo, hi)) = a.key {
        let inside = (0..3).all(|k| {
            let s = 8 * k;
            let c = p >> s & 0xff;
            (lo >> s & 0xff) <= c && c <= (hi >> s & 0xff)
        });
        if inside {
            return 0;
        }
    }
    let Some(m) = a.matrix else { return p };
    let v = [
        (p >> 16 & 0xff) as f32 / 255.0,
        (p >> 8 & 0xff) as f32 / 255.0,
        (p & 0xff) as f32 / 255.0,
        (p >> 24) as f32 / 255.0,
        1.0,
    ];
    let ch = |j: usize| {
        let s: f32 = (0..5).map(|i| v[i] * m[i][j]).sum();
        ((s.clamp(0.0, 1.0)) * 255.0 + 0.5) as u32
    };
    ch(3) << 24 | ch(0) << 16 | ch(1) << 8 | ch(2)
}

/// Draws the part `src` (x, y, w, h in pixels) of a picture into the world
/// rectangle `dst`.
fn draw_image(g: u64, img: u64, dst: [f32; 4], src: [f32; 4], attrs: u64) -> Status {
    let Some(gr) = graphics(g).cloned() else { return INVALID_PARAMETER };
    let Some(pic) = image(img).map(|i| i.copy()) else { return INVALID_PARAMETER };
    if src[2] == 0.0 || src[3] == 0.0 || dst[2] == 0.0 || dst[3] == 0.0 {
        return OK;
    }
    let at = attributes(attrs).cloned();
    // Picture pixels to device pixels.
    let m = Matrix::translation(-src[0], -src[1])
        .then(&Matrix::scaling(dst[2] / src[2], dst[3] / src[3]))
        .then(&Matrix::translation(dst[0], dst[1]))
        .then(&gr.device());
    let Some(inv) = m.invert() else { return OK };
    let corners = [
        (src[0], src[1]),
        (src[0] + src[2], src[1]),
        (src[0], src[1] + src[3]),
        (src[0] + src[2], src[1] + src[3]),
    ];
    let (mut x0, mut y0, mut x1, mut y1) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for c in corners {
        let (x, y) = m.apply(c);
        x0 = x0.min(x);
        y0 = y0.min(y);
        x1 = x1.max(x);
        y1 = y1.max(y);
    }
    let Some(mut canvas) = Canvas::open(&gr) else { return WRONG_STATE };
    let c = canvas.clip;
    let (px0, py0) = (floor(x0).max(c.0), floor(y0).max(c.1));
    let (px1, py1) = (ceil(x1).min(c.2), ceil(y1).min(c.3));
    let nearest = gr.interpolation == 5
        || (dst[2] / src[2]).abs() >= 1.0
            && (dst[3] / src[3]).abs() >= 1.0
            && m.0[1] == 0.0
            && m.0[2] == 0.0
            && gr.interpolation != 7;
    let (sx1, sy1) = (src[0] + src[2], src[1] + src[3]);
    for y in py0..py1 {
        for x in px0..px1 {
            let (u, v) = inv.apply((x as f32 + 0.5, y as f32 + 0.5));
            if u < src[0].min(sx1)
                || u >= src[0].max(sx1)
                || v < src[1].min(sy1)
                || v >= src[1].max(sy1)
            {
                continue;
            }
            let mut p = if nearest {
                pic.get(floor(u), floor(v))
            } else {
                bilinear(&pic, u - 0.5, v - 0.5)
            };
            if let Some(a) = &at {
                p = apply_attributes(p, a);
            }
            canvas.put(x, y, p, 255);
        }
    }
    canvas.close();
    OK
}

fn bilinear(pic: &Image, u: f32, v: f32) -> u32 {
    let (x, y) = (floor(u), floor(v));
    let (fx, fy) = (((u - x as f32) * 255.0) as u32, ((v - y as f32) * 255.0) as u32);
    let cl = |x: i32, y: i32| pic.get(x.clamp(0, pic.width - 1), y.clamp(0, pic.height - 1));
    let top = lerp(cl(x, y), cl(x + 1, y), fx);
    let bottom = lerp(cl(x, y + 1), cl(x + 1, y + 1), fx);
    lerp(top, bottom, fy)
}

fn image_size(img: u64) -> Option<(f32, f32)> {
    image(img).map(|i| (i.width as f32, i.height as f32))
}

extern "win64" fn draw_image_at(g: u64, img: u64, x: u64, y: u64) -> Status {
    let Some((w, h)) = image_size(img) else { return INVALID_PARAMETER };
    draw_image(g, img, [fl(x), fl(y), w, h], [0.0, 0.0, w, h], 0)
}

extern "win64" fn GdipDrawImageI(g: u64, img: u64, x: i32, y: i32) -> Status {
    let Some((w, h)) = image_size(img) else { return INVALID_PARAMETER };
    draw_image(g, img, [x as f32, y as f32, w, h], [0.0, 0.0, w, h], 0)
}

extern "win64" fn draw_image_rect(g: u64, img: u64, x: u64, y: u64, w: u64, h: u64) -> Status {
    let Some((iw, ih)) = image_size(img) else { return INVALID_PARAMETER };
    draw_image(g, img, [fl(x), fl(y), fl(w), fl(h)], [0.0, 0.0, iw, ih], 0)
}

extern "win64" fn GdipDrawImageRectI(g: u64, img: u64, x: i32, y: i32, w: i32, h: i32) -> Status {
    let Some((iw, ih)) = image_size(img) else { return INVALID_PARAMETER };
    draw_image(g, img, [x as f32, y as f32, w as f32, h as f32], [0.0, 0.0, iw, ih], 0)
}

extern "win64" fn draw_image_rect_rect(
    g: u64,
    img: u64,
    dx: u64,
    dy: u64,
    dw: u64,
    dh: u64,
    sx: u64,
    sy: u64,
    sw: u64,
    sh: u64,
    _unit: i32,
    attrs: u64,
    _callback: u64,
    _data: u64,
) -> Status {
    draw_image(g, img, [fl(dx), fl(dy), fl(dw), fl(dh)], [fl(sx), fl(sy), fl(sw), fl(sh)], attrs)
}

extern "win64" fn GdipDrawImageRectRectI(
    g: u64,
    img: u64,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    sx: i32,
    sy: i32,
    sw: i32,
    sh: i32,
    _unit: i32,
    attrs: u64,
    _callback: u64,
    _data: u64,
) -> Status {
    let f = |v: i32| v as f32;
    draw_image(g, img, [f(dx), f(dy), f(dw), f(dh)], [f(sx), f(sy), f(sw), f(sh)], attrs)
}

// ---- Fonts and text ---------------------------------------------------------------

fn is_mono(name: &[u16]) -> bool {
    let n = super::utf16_to_string(name).to_ascii_lowercase();
    n.contains("mono") || n.contains("courier") || n.contains("consolas") || n.contains("fixed")
}

fn family_named(name: &[u16]) -> Family {
    Family { name: name.to_vec(), mono: is_mono(name) }
}

extern "win64" fn GdipCreateFontFamilyFromName(
    name: *const u16,
    _collection: u64,
    f: *mut u64,
) -> Status {
    if name.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: a NUL-terminated family name.
    let n = unsafe { wstr(name) };
    new_handle(Obj::Family(family_named(n)), f)
}

fn generic(name: &str, f: *mut u64) -> Status {
    let units: Vec<u16> = name.encode_utf16().collect();
    new_handle(Obj::Family(family_named(&units)), f)
}

extern "win64" fn GdipGetGenericFontFamilySansSerif(f: *mut u64) -> Status {
    generic("Microsoft Sans Serif", f)
}

extern "win64" fn GdipGetGenericFontFamilySerif(f: *mut u64) -> Status {
    generic("Times New Roman", f)
}

extern "win64" fn GdipGetGenericFontFamilyMonospace(f: *mut u64) -> Status {
    generic("Courier New", f)
}

extern "win64" fn GdipCloneFontFamily(f: u64, c: *mut u64) -> Status {
    let Some(fa) = family(f).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Family(fa), c)
}

extern "win64" fn GdipDeleteFontFamily(f: u64) -> Status {
    match remove(f) {
        Some(Obj::Family(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetFamilyName(f: u64, name: *mut u16, _lang: u16) -> Status {
    let Some(fa) = family(f) else { return INVALID_PARAMETER };
    if name.is_null() {
        return INVALID_PARAMETER;
    }
    // LF_FACESIZE (32) units, NUL included.
    let n = fa.name.len().min(31);
    for (i, &u) in fa.name[..n].iter().enumerate() {
        // SAFETY: the program's buffer holds 32 units.
        unsafe { name.add(i).write_unaligned(u) };
    }
    // SAFETY: as above.
    unsafe { name.add(n).write_unaligned(0) };
    OK
}

extern "win64" fn create_font(
    f: u64,
    size: u64,
    style: i32,
    unit: i32,
    font_out: *mut u64,
) -> Status {
    let Some(fa) = family(f).cloned() else { return INVALID_PARAMETER };
    if fl(size) <= 0.0 {
        return INVALID_PARAMETER;
    }
    new_handle(Obj::Font(Font { family: fa, size: fl(size), style, unit }), font_out)
}

fn font_from_log(lf: &gdi::LogFont, f: *mut u64) -> Status {
    let px = if lf.height < 0 {
        -lf.height
    } else if lf.height > 0 {
        lf.height * 4 / 5
    } else {
        13
    };
    let name: Vec<u16> = gdi_face_name(lf).encode_utf16().collect();
    let style = (lf.weight >= 600) as i32
        | (lf.italic as i32) << 1
        | (lf.underline as i32) << 2
        | (lf.strike as i32) << 3;
    new_handle(Obj::Font(Font { family: family_named(&name), size: px as f32, style, unit: 2 }), f)
}

fn gdi_face_name(lf: &gdi::LogFont) -> String {
    super::gdi32::face_name(lf)
}

extern "win64" fn GdipCreateFontFromDC(hdc: u64, f: *mut u64) -> Status {
    let Some(d) = gdi::dc(hdc) else { return INVALID_PARAMETER };
    let face = gdi::face(d.face());
    let name: Vec<u16> = "Segoe UI".encode_utf16().collect();
    new_handle(
        Obj::Font(Font { family: family_named(&name), size: face.size as f32, style: 0, unit: 2 }),
        f,
    )
}

extern "win64" fn GdipCreateFontFromLogfontW(_hdc: u64, lf: *const u8, f: *mut u64) -> Status {
    if lf.is_null() {
        return INVALID_PARAMETER;
    }
    let log = super::gdi32::read_logfont(lf as u64, true);
    font_from_log(&log, f)
}

extern "win64" fn GdipCreateFontFromLogfontA(_hdc: u64, lf: *const u8, f: *mut u64) -> Status {
    if lf.is_null() {
        return INVALID_PARAMETER;
    }
    let log = super::gdi32::read_logfont(lf as u64, false);
    font_from_log(&log, f)
}

extern "win64" fn GdipCloneFont(f: u64, c: *mut u64) -> Status {
    let Some(fo) = font(f).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Font(fo), c)
}

extern "win64" fn GdipDeleteFont(f: u64) -> Status {
    match remove(f) {
        Some(Obj::Font(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

extern "win64" fn GdipGetFontSize(f: u64, v: *mut f32) -> Status {
    font(f).map_or(INVALID_PARAMETER, |fo| out(v, fo.size))
}

extern "win64" fn GdipGetFontStyle(f: u64, v: *mut i32) -> Status {
    font(f).map_or(INVALID_PARAMETER, |fo| out(v, fo.style))
}

extern "win64" fn GdipGetFontUnit(f: u64, v: *mut i32) -> Status {
    font(f).map_or(INVALID_PARAMETER, |fo| out(v, fo.unit))
}

extern "win64" fn GdipGetFamily(f: u64, fa: *mut u64) -> Status {
    let Some(fo) = font(f).cloned() else { return INVALID_PARAMETER };
    new_handle(Obj::Family(fo.family), fa)
}

extern "win64" fn GdipGetFontHeight(f: u64, _g: u64, v: *mut f32) -> Status {
    font(f).map_or(INVALID_PARAMETER, |fo| out(v, gdi::face(fo.face()).line_height as f32))
}

extern "win64" fn GdipGetFontHeightGivenDPI(f: u64, _dpi: u64, v: *mut f32) -> Status {
    GdipGetFontHeight(f, 0, v)
}

extern "win64" fn GdipCreateStringFormat(flags: i32, _lang: u16, f: *mut u64) -> Status {
    new_handle(Obj::Format(Format { flags, ..Format::default() }), f)
}

extern "win64" fn GdipStringFormatGetGenericDefault(f: *mut u64) -> Status {
    new_handle(Obj::Format(Format::default()), f)
}

extern "win64" fn GdipStringFormatGetGenericTypographic(f: *mut u64) -> Status {
    // StringFormatFlagsFitBlackBox | LineLimit | NoClip.
    new_handle(Obj::Format(Format { flags: 0x0004 | 0x2000 | NO_CLIP, ..Format::default() }), f)
}

extern "win64" fn GdipCloneStringFormat(f: u64, c: *mut u64) -> Status {
    let Some(&mut fo) = string_format(f) else { return INVALID_PARAMETER };
    new_handle(Obj::Format(fo), c)
}

extern "win64" fn GdipDeleteStringFormat(f: u64) -> Status {
    match remove(f) {
        Some(Obj::Format(_)) => OK,
        _ => INVALID_PARAMETER,
    }
}

macro_rules! format_setting {
    ($set:ident, $get:ident, $field:ident) => {
        extern "win64" fn $set(f: u64, v: i32) -> Status {
            match string_format(f) {
                Some(fo) => {
                    fo.$field = v;
                    OK
                }
                None => INVALID_PARAMETER,
            }
        }

        extern "win64" fn $get(f: u64, v: *mut i32) -> Status {
            string_format(f).map_or(INVALID_PARAMETER, |fo| out(v, fo.$field))
        }
    };
}

format_setting!(GdipSetStringFormatAlign, GdipGetStringFormatAlign, align);
format_setting!(GdipSetStringFormatLineAlign, GdipGetStringFormatLineAlign, line_align);
format_setting!(GdipSetStringFormatFlags, GdipGetStringFormatFlags, flags);
format_setting!(GdipSetStringFormatTrimming, GdipGetStringFormatTrimming, trimming);

/// Text laid out in a box: lines with their width, in pixels.
struct Layout {
    face: usize,
    lines: Vec<(String, i32)>,
    line_height: i32,
    /// Characters placed (for `codepointsFitted`).
    fitted: usize,
}

fn layout(s: &[u16], fo: &Font, width: f32, height: f32, fmt: &Format) -> Layout {
    let face = fo.face();
    let line_height = gdi::face(face).line_height;
    let wrap = width > 0.0 && fmt.flags & NO_WRAP == 0;
    let mut lines = Vec::new();
    let mut fitted = 0;
    let all = super::utf16_to_string(s);
    'outer: for para in all.split('\n') {
        let para = para.trim_end_matches('\r');
        let mut line = String::new();
        let push = |lines: &mut Vec<(String, i32)>, l: String| {
            let w = gdi::text_width(face, &l);
            lines.push((l, w));
        };
        for word in para.split_inclusive(' ') {
            let candidate = alloc::format!("{line}{word}");
            if wrap
                && !line.is_empty()
                && gdi::text_width(face, candidate.trim_end()) as f32 > width
            {
                push(&mut lines, core::mem::take(&mut line));
                if height > 0.0
                    && fmt.flags & 0x2000 != 0
                    && (lines.len() as i32 + 1) * line_height > height as i32
                {
                    break 'outer;
                }
            }
            fitted += word.chars().count();
            line.push_str(word);
        }
        push(&mut lines, line);
        fitted += 1;
    }
    fitted = fitted.saturating_sub(1).min(s.len());
    Layout { face, lines, line_height, fitted }
}

/// Where each line starts (world coordinates of its cell's top left).
fn place(l: &Layout, r: [f32; 4], fmt: &Format) -> Vec<(f32, f32)> {
    let total = l.lines.len() as f32 * l.line_height as f32;
    let top = match fmt.line_align {
        1 if r[3] > 0.0 => r[1] + (r[3] - total) / 2.0,
        2 if r[3] > 0.0 => r[1] + r[3] - total,
        _ => r[1],
    };
    l.lines
        .iter()
        .enumerate()
        .map(|(i, (_, w))| {
            let x = match fmt.align {
                1 if r[2] > 0.0 => r[0] + (r[2] - *w as f32) / 2.0,
                2 if r[2] > 0.0 => r[0] + r[2] - *w as f32,
                1 => r[0] - *w as f32 / 2.0,
                2 => r[0] - *w as f32,
                _ => r[0],
            };
            (x, top + i as f32 * l.line_height as f32)
        })
        .collect()
}

extern "win64" fn GdipDrawString(
    g: u64,
    s: *const u16,
    len: i32,
    f: u64,
    r: *const [f32; 4],
    fmt: u64,
    b: u64,
) -> Status {
    let (Some(gr), Some(fo), Some(br)) =
        (graphics(g).cloned(), font(f).cloned(), brush(b).cloned())
    else {
        return INVALID_PARAMETER;
    };
    if r.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: a RectF from the program.
    let rect = unsafe { r.read_unaligned() };
    let fm = string_format(fmt).map_or(Format::default(), |x| *x);
    let units = text(s, len);
    let l = layout(&units, &fo, rect[2], rect[3], &fm);
    let mut gc = gr.clone();
    if rect[2] > 0.0 && rect[3] > 0.0 && fm.flags & NO_CLIP == 0 {
        let b = clip_box(&gr, rect);
        gc.clip = Some(match gr.clip {
            Some(c) => (c.0.max(b.0), c.1.max(b.1), c.2.min(b.2), c.3.min(b.3)),
            None => b,
        });
    }
    let Some(mut canvas) = Canvas::open(&gc) else { return WRONG_STATE };
    // Glyphs are not transformed: only their position is. The device
    // matrix includes the half-pixel shift of pixel centres; remove it.
    let m = gr.device().then(&Matrix::translation(-0.5, -0.5));
    let inv = gr.device().invert().unwrap_or(Matrix::IDENTITY);
    let font = gdi::face(l.face);
    for ((line, w), (x, y)) in l.lines.iter().zip(place(&l, rect, &fm)) {
        let (dx, dy) = m.apply((x, y));
        let (mut pen, base) = (floor(dx + 0.5), floor(dy + 0.5) + font.ascent);
        for c in line.chars() {
            let Some(gl) = font.glyph(c) else { continue };
            for row in 0..gl.height {
                for col in 0..gl.width {
                    let a = gl.alpha[(row * gl.width + col) as usize] as u32;
                    let (px, py) = (pen + gl.left + col, base - gl.top + row);
                    canvas.put(px, py, brush_at(&br, &inv, px, py), a);
                }
            }
            pen += (gl.advance + 32) / 64;
        }
        if fo.style & 4 != 0 {
            let start = floor(dx + 0.5);
            for px in start..start + w {
                canvas.put(px, base + 1, brush_at(&br, &inv, px, base + 1), 255);
            }
        }
    }
    canvas.close();
    OK
}

extern "win64" fn GdipMeasureString(
    _g: u64,
    s: *const u16,
    len: i32,
    f: u64,
    r: *const [f32; 4],
    fmt: u64,
    bounds: *mut [f32; 4],
    fitted: *mut i32,
    lines: *mut i32,
) -> Status {
    let Some(fo) = font(f).cloned() else { return INVALID_PARAMETER };
    if r.is_null() {
        return INVALID_PARAMETER;
    }
    // SAFETY: a RectF from the program.
    let rect = unsafe { r.read_unaligned() };
    let fm = string_format(fmt).map_or(Format::default(), |x| *x);
    let units = text(s, len);
    let l = layout(&units, &fo, rect[2], rect[3], &fm);
    let widest = l.lines.iter().map(|x| x.1).max().unwrap_or(0) as f32;
    let starts = place(&l, rect, &fm);
    let left = starts.iter().map(|p| p.0).fold(f32::MAX, f32::min);
    let top = starts.first().map_or(rect[1], |p| p.1);
    let h = (l.lines.len() as i32 * l.line_height) as f32;
    if !bounds.is_null() {
        out(bounds, [if left == f32::MAX { rect[0] } else { left }, top, widest, h]);
    }
    if !fitted.is_null() {
        out(fitted, l.fitted as i32);
    }
    if !lines.is_null() {
        out(lines, l.lines.len() as i32);
    }
    OK
}

// ---- Entries with float arguments ---------------------------------------------------

/// Assembly entries for exports with `REAL` arguments among the first
/// four: `mask` bit i means argument i is a float (in XMMi), which is
/// moved into the integer register of that slot before jumping to the
/// Rust function.
macro_rules! float_entries {
    ($($name:ident => $target:ident, $mask:literal;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".global ", stringify!($name)),
                concat!(stringify!($name), ":"),
                concat!(".if (", $mask, " & 1)"),
                "movq rcx, xmm0",
                ".endif",
                concat!(".if (", $mask, " & 2)"),
                "movq rdx, xmm1",
                ".endif",
                concat!(".if (", $mask, " & 4)"),
                "movq r8, xmm2",
                ".endif",
                concat!(".if (", $mask, " & 8)"),
                "movq r9, xmm3",
                ".endif",
                "jmp {target}",
                target = sym $target,
            );
        )*
        unsafe extern "win64" {
            $(fn $name();)*
        }
    };
}

float_entries! {
    GdipSetPageScale => set_page_scale, 2;
    GdipTranslateWorldTransform => translate_world, 6;
    GdipScaleWorldTransform => scale_world, 6;
    GdipRotateWorldTransform => rotate_world, 2;
    GdipSetClipRect => set_clip_rect, 14;
    GdipCreateMatrix2 => create_matrix2, 15;
    GdipSetMatrixElements => set_matrix_elements, 14;
    GdipTranslateMatrix => translate_matrix, 6;
    GdipScaleMatrix => scale_matrix, 6;
    GdipRotateMatrix => rotate_matrix, 2;
    GdipCreatePen1 => create_pen1, 2;
    GdipCreatePen2 => create_pen2, 2;
    GdipSetPenWidth => set_pen_width, 2;
    GdipSetPenMiterLimit => set_pen_miter, 2;
    GdipDrawLine => draw_line, 12;
    GdipDrawRectangle => draw_rectangle, 12;
    GdipFillRectangle => fill_rectangle, 12;
    GdipDrawEllipse => draw_ellipse, 12;
    GdipFillEllipse => fill_ellipse, 12;
    GdipDrawArc => draw_arc, 12;
    GdipDrawPie => draw_pie, 12;
    GdipFillPie => fill_pie, 12;
    GdipDrawBezier => draw_bezier, 12;
    GdipAddPathLine => add_path_line, 14;
    GdipAddPathRectangle => add_path_rectangle, 14;
    GdipAddPathEllipse => add_path_ellipse, 14;
    GdipAddPathArc => add_path_arc, 14;
    GdipAddPathPie => add_path_pie, 14;
    GdipAddPathBezier => add_path_bezier, 14;
    GdipCloneBitmapArea => clone_bitmap_area, 15;
    GdipDrawImage => draw_image_at, 12;
    GdipDrawImageRect => draw_image_rect, 12;
    GdipDrawImageRectRect => draw_image_rect_rect, 12;
    GdipCreateFont => create_font, 2;
}

exports! {
    GdiplusStartup, GdiplusShutdown, GdipAlloc, GdipFree,
    GdipCreateFromHDC, GdipCreateFromHDC2, GdipCreateFromHWND, GdipGetImageGraphicsContext,
    GdipDeleteGraphics, GdipGetDC, GdipReleaseDC, GdipFlush, GdipGraphicsClear,
    GdipSetSmoothingMode, GdipGetSmoothingMode, GdipSetTextRenderingHint, GdipGetTextRenderingHint,
    GdipSetPixelOffsetMode, GdipGetPixelOffsetMode, GdipSetCompositingMode, GdipGetCompositingMode,
    GdipSetCompositingQuality, GdipGetCompositingQuality, GdipSetInterpolationMode,
    GdipGetInterpolationMode, GdipSetPageUnit, GdipGetPageUnit, GdipSetPageScale, GdipGetPageScale,
    GdipGetDpiX, GdipGetDpiY,
    GdipTranslateWorldTransform, GdipScaleWorldTransform, GdipRotateWorldTransform,
    GdipResetWorldTransform, GdipSetWorldTransform, GdipGetWorldTransform, GdipMultiplyWorldTransform,
    GdipSetClipRect, GdipSetClipRectI, GdipResetClip, GdipSaveGraphics, GdipRestoreGraphics,
    GdipCreateMatrix, GdipCreateMatrix2, GdipCloneMatrix, GdipDeleteMatrix, GdipSetMatrixElements,
    GdipGetMatrixElements, GdipTranslateMatrix, GdipScaleMatrix, GdipRotateMatrix, GdipMultiplyMatrix,
    GdipInvertMatrix, GdipIsMatrixIdentity, GdipTransformMatrixPoints,
    GdipCreatePen1, GdipCreatePen2, GdipClonePen, GdipDeletePen, GdipSetPenWidth, GdipGetPenWidth,
    GdipSetPenColor, GdipGetPenColor, GdipSetPenBrushFill, GdipSetPenDashStyle, GdipGetPenDashStyle,
    GdipSetPenStartCap, GdipSetPenEndCap, GdipSetPenLineCap197819, GdipSetPenLineJoin,
    GdipGetPenLineJoin, GdipSetPenMiterLimit,
    GdipCreateSolidFill, GdipSetSolidFillColor, GdipGetSolidFillColor, GdipCreateLineBrush,
    GdipCreateLineBrushI, GdipCreateLineBrushFromRect, GdipCreateLineBrushFromRectI,
    GdipSetLineWrapMode, GdipGetLineColors, GdipCreateHatchBrush, GdipCreateTexture,
    GdipSetTextureTransform, GdipCloneBrush, GdipDeleteBrush, GdipGetBrushType,
    GdipDrawLine, GdipDrawLineI, GdipDrawLines, GdipDrawLinesI, GdipDrawRectangle,
    GdipDrawRectangleI, GdipDrawRectangles, GdipDrawRectanglesI, GdipFillRectangle,
    GdipFillRectangleI, GdipFillRectangles, GdipFillRectanglesI, GdipDrawEllipse, GdipDrawEllipseI,
    GdipFillEllipse, GdipFillEllipseI, GdipDrawArc, GdipDrawArcI, GdipDrawPie, GdipDrawPieI,
    GdipFillPie, GdipFillPieI, GdipDrawPolygon, GdipDrawPolygonI, GdipFillPolygon, GdipFillPolygonI,
    GdipFillPolygon2, GdipFillPolygon2I, GdipDrawBezier, GdipDrawBezierI, GdipDrawBeziers,
    GdipDrawBeziersI, GdipDrawPath, GdipFillPath,
    GdipCreatePath, GdipClonePath, GdipDeletePath, GdipResetPath, GdipStartPathFigure,
    GdipClosePathFigure, GdipClosePathFigures, GdipSetPathFillMode, GdipGetPathFillMode,
    GdipGetPointCount, GdipAddPathLine, GdipAddPathLineI, GdipAddPathLine2, GdipAddPathLine2I,
    GdipAddPathRectangle, GdipAddPathRectangleI, GdipAddPathRectangles, GdipAddPathRectanglesI,
    GdipAddPathEllipse, GdipAddPathEllipseI, GdipAddPathArc, GdipAddPathArcI, GdipAddPathPie,
    GdipAddPathPieI, GdipAddPathBezier, GdipAddPathBezierI, GdipAddPathBeziers, GdipAddPathBeziersI,
    GdipAddPathPolygon, GdipAddPathPolygonI, GdipAddPathPath, GdipTransformPath, GdipGetPathWorldBounds,
    GdipLoadImageFromFile, GdipLoadImageFromFileICM, GdipCreateBitmapFromFile,
    GdipCreateBitmapFromFileICM, GdipCreateBitmapFromScan0, GdipCreateBitmapFromGraphics,
    GdipCreateBitmapFromHBITMAP, GdipCreateHBITMAPFromBitmap, GdipCloneImage, GdipCloneBitmapArea,
    GdipCloneBitmapAreaI, GdipDisposeImage, GdipGetImageWidth, GdipGetImageHeight,
    GdipGetImageDimension, GdipGetImageBounds, GdipGetImagePixelFormat, GdipGetImageType,
    GdipGetImageRawFormat, GdipGetImageHorizontalResolution, GdipGetImageVerticalResolution,
    GdipGetImageFlags, GdipImageGetFrameDimensionsCount, GdipImageGetFrameDimensionsList,
    GdipImageGetFrameCount, GdipImageSelectActiveFrame, GdipBitmapGetPixel, GdipBitmapSetPixel,
    GdipBitmapLockBits, GdipBitmapUnlockBits, GdipGetImageEncodersSize, GdipGetImageEncoders,
    GdipGetImageDecodersSize, GdipGetImageDecoders, GdipSaveImageToFile,
    GdipCreateImageAttributes, GdipCloneImageAttributes, GdipDisposeImageAttributes,
    GdipSetImageAttributesColorKeys, GdipSetImageAttributesColorMatrix,
    GdipDrawImage, GdipDrawImageI, GdipDrawImageRect, GdipDrawImageRectI, GdipDrawImageRectRect,
    GdipDrawImageRectRectI,
    GdipCreateFontFamilyFromName, GdipGetGenericFontFamilySansSerif, GdipGetGenericFontFamilySerif,
    GdipGetGenericFontFamilyMonospace, GdipCloneFontFamily, GdipDeleteFontFamily, GdipGetFamilyName,
    GdipCreateFont, GdipCreateFontFromDC, GdipCreateFontFromLogfontW, GdipCreateFontFromLogfontA,
    GdipCloneFont, GdipDeleteFont, GdipGetFontSize, GdipGetFontStyle, GdipGetFontUnit, GdipGetFamily,
    GdipGetFontHeight, GdipGetFontHeightGivenDPI,
    GdipCreateStringFormat, GdipStringFormatGetGenericDefault, GdipStringFormatGetGenericTypographic,
    GdipCloneStringFormat, GdipDeleteStringFormat, GdipSetStringFormatAlign, GdipGetStringFormatAlign,
    GdipSetStringFormatLineAlign, GdipGetStringFormatLineAlign, GdipSetStringFormatFlags,
    GdipGetStringFormatFlags, GdipSetStringFormatTrimming, GdipGetStringFormatTrimming,
    GdipDrawString, GdipMeasureString,
}
