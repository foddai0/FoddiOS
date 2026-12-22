//! Direct2D (d2d1.dll): the factory, render targets on windows and on DXGI
//! surfaces, solid and gradient brushes, geometries and stroke styles,
//! written from Microsoft's public documentation of Direct2D and the
//! MinGW-w64 headers (day 35 of the Windows plan; ADR-0092 lists the
//! sources).
//!
//! Drawing goes through `crate::raster`, the anti-aliased scan converter
//! that GDI+ uses: every shape becomes figures of cubic curves and lines
//! in device pixels (the world transform and the DPI scale applied to the
//! control points), which are flattened and filled with coverage. A brush
//! gives a premultiplied colour for each pixel centre; the colour is
//! blended source-over into the target's premultiplied pixels.
//!
//! A render target on a DXGI surface draws straight into the Direct3D 11
//! texture behind it (B8G8R8A8 or R8G8B8A8). A window render target draws
//! into its own pixels and shows them in the window's client area through
//! GDI at `EndDraw`. Text (DirectWrite), layers, meshes, bitmap brushes,
//! WIC and DC render targets are not provided yet: their methods are
//! reported as missing (ADR-0087).
//!
//! winrun is built with soft floats, so methods with `FLOAT` arguments in
//! the first four slots enter through small assembly stubs that move the
//! XMM register into the integer register of the slot, and the methods
//! that return a `FLOAT` leave through a stub that moves the result into
//! XMM0. Methods that return a structure take the address of the result
//! after `this`, as the Microsoft C++ ABI passes it for member functions.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{
    self, E_INVALIDARG, E_NOINTERFACE, E_POINTER, Guid, HRESULT, IID_IUNKNOWN, S_OK, VTable,
    guarded, read_guid,
};
use super::d3d11res;
use super::dwlayout::{self, Run};
use super::dwrite::{self, font_info};
use super::dxgi::{self, Com, data, make, missing, put, query, release};
use super::exports;
use crate::gdi;
use crate::raster::{self, Cap, Figure, Matrix, Pt, Stroke, floor};
use crate::user;
use alloc::vec;
use alloc::vec::Vec;

exports! {
    D2D1CreateFactory, D2D1MakeRotateMatrix, D2D1MakeSkewMatrix, D2D1IsMatrixInvertible,
    D2D1InvertMatrix,
}

const D2DERR_WRONG_STATE: HRESULT = 0x8899_0001_u32 as i32;
const D2DERR_UNSUPPORTED_PIXEL_FORMAT: HRESULT = 0x8898_2f80_u32 as i32;
const D2DERR_POP_CALL_DID_NOT_MATCH_PUSH: HRESULT = 0x8899_0014_u32 as i32;
const D2DERR_PUSH_POP_UNBALANCED: HRESULT = 0x8899_0016_u32 as i32;
const D2DERR_UNSUPPORTED_VERSION: HRESULT = 0x8899_0019_u32 as i32;

// ---- Interface identifiers -------------------------------------------------------

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

/// Most Direct2D 1.0 interfaces share this pattern of identifiers.
const fn d2d(d1: u32) -> Guid {
    guid(d1, 0x12e2, 0x11dc, [0x9f, 0xed, 0x00, 0x11, 0x43, 0xa0, 0x55, 0xf9])
}

const IID_RESOURCE: Guid = d2d(0x2cd90691);
const IID_RENDER_TARGET: Guid = d2d(0x2cd90694);
// Not in MinGW's d2d1.h; checked against the SharpDX API documentation.
const IID_HWND_RENDER_TARGET: Guid = d2d(0x2cd90698);
const IID_STROKE_STYLE: Guid = d2d(0x2cd9069d);
const IID_SIMPLIFIED_SINK: Guid = d2d(0x2cd9069e);
const IID_SINK: Guid = d2d(0x2cd9069f);
const IID_GEOMETRY: Guid = d2d(0x2cd906a1);
const IID_RECTANGLE_GEOMETRY: Guid = d2d(0x2cd906a2);
const IID_ROUNDED_GEOMETRY: Guid = d2d(0x2cd906a3);
const IID_ELLIPSE_GEOMETRY: Guid = d2d(0x2cd906a4);
const IID_PATH_GEOMETRY: Guid = d2d(0x2cd906a5);
const IID_STOP_COLLECTION: Guid = d2d(0x2cd906a7);
const IID_BRUSH: Guid = d2d(0x2cd906a8);
const IID_SOLID_BRUSH: Guid = d2d(0x2cd906a9);
const IID_LINEAR_BRUSH: Guid = d2d(0x2cd906ab);
const IID_RADIAL_BRUSH: Guid = d2d(0x2cd906ac);
const IID_TRANSFORMED_GEOMETRY: Guid = d2d(0x2cd906bb);
const IID_FACTORY: Guid =
    guid(0x06152247, 0x6f50, 0x465a, [0x92, 0x45, 0x11, 0x8b, 0xfd, 0x3b, 0x60, 0x07]);
const IID_IMAGE: Guid =
    guid(0x65019f75, 0x8da2, 0x497c, [0xb3, 0x2c, 0xdf, 0xa3, 0x4e, 0x48, 0xed, 0xe6]);
const IID_BITMAP: Guid =
    guid(0xa2296057, 0xea42, 0x4099, [0x98, 0x3b, 0x53, 0x9f, 0xb6, 0x50, 0x54, 0x26]);

// ---- Memory of the program -------------------------------------------------------

fn rf(p: u64, i: u64) -> f32 {
    f32::from_bits(dxgi::rd32(p, 4 * i))
}

fn ru(p: u64, i: u64) -> u32 {
    dxgi::rd32(p, 4 * i)
}

fn wf(p: u64, i: u64, v: f32) {
    dxgi::wr32(p, 4 * i, v.to_bits());
}

fn wu(p: u64, i: u64, v: u32) {
    dxgi::wr32(p, 4 * i, v);
}

fn floats<const N: usize>(p: u64) -> [f32; N] {
    core::array::from_fn(|i| rf(p, i as u64))
}

fn write_floats(p: u64, v: &[f32]) {
    for (i, x) in v.iter().enumerate() {
        wf(p, i as u64, *x);
    }
}

/// A `D2D1_POINT_2F` passed by value (8 bytes in one register).
fn point(v: u64) -> Pt {
    (f32::from_bits(v as u32), f32::from_bits((v >> 32) as u32))
}

fn matrix_at(p: u64) -> Matrix {
    Matrix(floats::<6>(p))
}

/// `*out = BOOL`.
fn put_bool(out: *mut u32, v: bool) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a BOOL.
        unsafe { out.write_unaligned(v as u32) };
    }
}

fn put_float(out: *mut u32, v: f32) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a FLOAT.
        unsafe { out.write_unaligned(v.to_bits()) };
    }
}

fn sin_cos(deg: f32) -> (f32, f32) {
    let r = deg as f64 * core::f64::consts::PI / 180.0;
    (foddi_math::sin(r) as f32, foddi_math::cos(r) as f32)
}

// ---- Entries with float arguments and results ----------------------------------

/// Assembly entries for methods with `FLOAT` arguments among the first
/// four: `mask` bit i means argument i is a float (in XMMi), which is
/// moved into the integer register of that slot before jumping to the
/// Rust function (which takes the float's bits).
macro_rules! float_args {
    ($($name:ident => $target:ident, $mask:literal;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".global ", stringify!($name)),
                concat!(stringify!($name), ":"),
                concat!(".if (", $mask, " & 1)"),
                "movd ecx, xmm0",
                ".endif",
                concat!(".if (", $mask, " & 2)"),
                "movd edx, xmm1",
                ".endif",
                concat!(".if (", $mask, " & 4)"),
                "movd r8d, xmm2",
                ".endif",
                concat!(".if (", $mask, " & 8)"),
                "movd r9d, xmm3",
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

/// Assembly entries for methods that return a `FLOAT`: the Rust function
/// returns its bits in EAX, which the entry moves into XMM0.
macro_rules! float_results {
    ($($name:ident => $target:ident;)*) => {
        $(
            core::arch::global_asm!(
                concat!(".global ", stringify!($name)),
                concat!(stringify!($name), ":"),
                "sub rsp, 40",
                "call {target}",
                "movd xmm0, eax",
                "add rsp, 40",
                "ret",
                target = sym $target,
            );
        )*
        unsafe extern "win64" {
            $(fn $name();)*
        }
    };
}

pub(super) use {float_args, float_results};

float_args! {
    winrun_d2d_make_rotate => make_rotate, 1;
    winrun_d2d_make_skew => make_skew, 3;
    winrun_d2d_draw_rectangle => rt_draw_rectangle, 8;
    winrun_d2d_draw_rounded => rt_draw_rounded, 8;
    winrun_d2d_draw_ellipse => rt_draw_ellipse, 8;
    winrun_d2d_draw_geometry => rt_draw_geometry, 8;
    winrun_d2d_draw_bitmap => rt_draw_bitmap, 8;
    winrun_d2d_set_dpi => rt_set_dpi, 6;
    winrun_d2d_set_opacity => b_set_opacity, 2;
    winrun_d2d_set_radius_x => rb_set_radius_x, 2;
    winrun_d2d_set_radius_y => rb_set_radius_y, 2;
    winrun_d2d_widened_bounds => g_widened_bounds, 2;
    winrun_d2d_stroke_contains => g_stroke_contains, 4;
    winrun_d2d_fill_contains => g_fill_contains, 8;
    winrun_d2d_compute_area => g_compute_area, 4;
    winrun_d2d_compute_length => g_compute_length, 4;
}

float_results! {
    winrun_d2d_get_opacity => b_get_opacity;
    winrun_d2d_get_radius_x => rb_get_radius_x;
    winrun_d2d_get_radius_y => rb_get_radius_y;
    winrun_d2d_miter_limit => ss_miter_limit;
    winrun_d2d_dash_offset => ss_dash_offset;
}

// ---- Exported functions --------------------------------------------------------

/// `D2D1CreateFactory(type, riid, options, out)`: both factory types (single
/// and multi-threaded) are the same here, as every method takes the
/// winrun lock.
extern "win64" fn D2D1CreateFactory(
    kind: u32,
    iid: *const Guid,
    _options: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    if kind > 1 {
        return E_INVALIDARG;
    }
    let Some(g) = read_guid(iid) else { return E_POINTER };
    if g != IID_FACTORY && g != IID_IUNKNOWN {
        // ID2D1Factory1 and later belong to Direct2D 1.1 (d2d1_1.h).
        return E_NOINTERFACE;
    }
    let f = make(Factory);
    let hr = query::<Factory, 0>(f, iid, out);
    release::<Factory, 0>(f);
    hr
}

/// `D2D1MakeRotateMatrix(angle, center, out)`: clockwise degrees about
/// `center`.
extern "win64" fn make_rotate(angle: u32, center: u64, out: u64) {
    if out == 0 {
        return;
    }
    let (cx, cy) = point(center);
    let m = Matrix::translation(-cx, -cy)
        .then(&Matrix::rotation(f32::from_bits(angle)))
        .then(&Matrix::translation(cx, cy));
    write_floats(out, &m.0);
}

/// `D2D1MakeSkewMatrix(angleX, angleY, center, out)`.
extern "win64" fn make_skew(ax: u32, ay: u32, center: u64, out: u64) {
    if out == 0 {
        return;
    }
    let (cx, cy) = point(center);
    let tan = |deg: f32| foddi_math::tan(deg as f64 * core::f64::consts::PI / 180.0) as f32;
    let (tx, ty) = (tan(f32::from_bits(ax)), tan(f32::from_bits(ay)));
    let m = Matrix([1.0, ty, tx, 1.0, -cy * tx, -cx * ty]);
    write_floats(out, &m.0);
}

extern "win64" fn D2D1IsMatrixInvertible(m: u64) -> u32 {
    (m != 0 && matrix_at(m).invert().is_some()) as u32
}

extern "win64" fn D2D1InvertMatrix(m: u64) -> u32 {
    if m == 0 {
        return 0;
    }
    match matrix_at(m).invert() {
        Some(i) => {
            write_floats(m, &i.0);
            1
        }
        None => 0,
    }
}

// The exports with float arguments are the assembly entries.
#[allow(non_upper_case_globals)]
const D2D1MakeRotateMatrix: unsafe extern "win64" fn() = winrun_d2d_make_rotate;
#[allow(non_upper_case_globals)]
const D2D1MakeSkewMatrix: unsafe extern "win64" fn() = winrun_d2d_make_skew;

// ---- Common methods --------------------------------------------------------------

/// One factory serves every object: `GetFactory` hands out a new one,
/// which is equivalent for a program (it has no state).
extern "win64" fn get_factory(_this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| put(out, make(Factory)));
}

// ---- The factory -----------------------------------------------------------------

pub struct Factory;

impl Com for Factory {
    const VTABLES: [*const (); 4] = [
        &FACTORY_VTABLE as *const VTable<17> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (*iid == IID_FACTORY).then_some(0)
    }
}

static FACTORY_VTABLE: VTable<17> = VTable([
    query::<Factory, 0> as *const (),
    dxgi::add_ref::<Factory, 0> as *const (),
    release::<Factory, 0> as *const (),
    f_reload as *const (),
    f_desktop_dpi as *const (),
    f_rectangle as *const (),
    f_rounded as *const (),
    f_ellipse as *const (),
    missing!("ID2D1Factory::CreateGeometryGroup"),
    f_transformed as *const (),
    f_path as *const (),
    f_stroke_style as *const (),
    missing!("ID2D1Factory::CreateDrawingStateBlock"),
    missing!("ID2D1Factory::CreateWicBitmapRenderTarget"),
    f_hwnd_target as *const (),
    f_dxgi_target as *const (),
    missing!("ID2D1Factory::CreateDCRenderTarget"),
]);

extern "win64" fn f_reload(_this: u64) -> HRESULT {
    S_OK
}

/// The screen of FoddiOS has 96 dots per inch.
extern "win64" fn f_desktop_dpi(_this: u64, x: *mut u32, y: *mut u32) {
    put_float(x, 96.0);
    put_float(y, 96.0);
}

fn new_geometry(shape: Shape, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let g = Geometry { shape };
        let p = match g.shape {
            Shape::Rect(_) => make(RectGeometry(g)),
            Shape::Rounded(_) => make(RoundedGeometry(g)),
            Shape::Ellipse(_) => make(EllipseGeometry(g)),
            Shape::Path(_) => make(PathGeometry(g)),
            Shape::Transformed(..) => make(TransformedGeometry(g)),
        };
        put(out, p);
        S_OK
    })
}

extern "win64" fn f_rectangle(_this: u64, r: u64, out: *mut u64) -> HRESULT {
    if r == 0 {
        return E_INVALIDARG;
    }
    new_geometry(Shape::Rect(floats::<4>(r)), out)
}

extern "win64" fn f_rounded(_this: u64, r: u64, out: *mut u64) -> HRESULT {
    if r == 0 {
        return E_INVALIDARG;
    }
    new_geometry(Shape::Rounded(floats::<6>(r)), out)
}

extern "win64" fn f_ellipse(_this: u64, e: u64, out: *mut u64) -> HRESULT {
    if e == 0 {
        return E_INVALIDARG;
    }
    new_geometry(Shape::Ellipse(floats::<4>(e)), out)
}

extern "win64" fn f_transformed(_this: u64, source: u64, m: u64, out: *mut u64) -> HRESULT {
    if m == 0 || geometry_of(source).is_none() {
        return E_INVALIDARG;
    }
    guarded(|| com::add_ref(source));
    new_geometry(Shape::Transformed(source, matrix_at(m)), out)
}

extern "win64" fn f_path(_this: u64, out: *mut u64) -> HRESULT {
    new_geometry(Shape::Path(Path::default()), out)
}

extern "win64" fn f_stroke_style(
    _this: u64,
    props: u64,
    dashes: *const u32,
    count: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if props == 0 {
        return E_INVALIDARG;
    }
    let style = ru(props, 5);
    if style > 5 || (style == 5 && count > 0 && dashes.is_null()) {
        return E_INVALIDARG;
    }
    let custom = if style == 5 && !dashes.is_null() {
        // SAFETY: the program passed `count` floats.
        unsafe { core::slice::from_raw_parts(dashes, count as usize) }
            .iter()
            .map(|d| f32::from_bits(*d))
            .collect()
    } else {
        Vec::new()
    };
    let s = StrokeStyle {
        start: ru(props, 0),
        end: ru(props, 1),
        dash_cap: ru(props, 2),
        join: ru(props, 3),
        miter: rf(props, 4),
        dash_style: style,
        dash_offset: rf(props, 6),
        dashes: custom,
    };
    guarded(|| put(out, make(s)));
    S_OK
}

/// What a `D2D1_RENDER_TARGET_PROPERTIES` asks for.
struct TargetProps {
    format: u32,
    alpha: u32,
    dpi: (f32, f32),
}

const ALPHA_UNKNOWN: u32 = 0;
const ALPHA_PREMULTIPLIED: u32 = 1;
const ALPHA_STRAIGHT: u32 = 2;
const ALPHA_IGNORE: u32 = 3;

fn target_props(p: u64) -> Result<TargetProps, HRESULT> {
    if p == 0 {
        return Err(E_INVALIDARG);
    }
    // type, pixelFormat {format, alphaMode}, dpiX, dpiY, usage, minLevel
    let (mut dx, mut dy) = (rf(p, 3), rf(p, 4));
    if dx == 0.0 && dy == 0.0 {
        (dx, dy) = (96.0, 96.0);
    } else if dx <= 0.0 || dy <= 0.0 {
        return Err(E_INVALIDARG);
    }
    if ru(p, 7) > 0x9100 {
        // A minimum feature level above Direct3D 10.
        return Err(D2DERR_UNSUPPORTED_VERSION);
    }
    Ok(TargetProps { format: ru(p, 1), alpha: ru(p, 2), dpi: (dx, dy) })
}

extern "win64" fn f_hwnd_target(_this: u64, props: u64, hwnd_props: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let tp = match target_props(props) {
        Ok(t) => t,
        Err(e) => return e,
    };
    if hwnd_props == 0 {
        return E_INVALIDARG;
    }
    let hwnd = dxgi::rd64(hwnd_props, 0);
    let (mut w, mut h) = (ru(hwnd_props, 2), ru(hwnd_props, 3));
    let format = match tp.format {
        dxgi::FORMAT_UNKNOWN | dxgi::FORMAT_B8G8R8A8_UNORM => dxgi::FORMAT_B8G8R8A8_UNORM,
        _ => return D2DERR_UNSUPPORTED_PIXEL_FORMAT,
    };
    // A window target has no alpha of its own: premultiplied and ignore.
    let alpha = match tp.alpha {
        ALPHA_UNKNOWN | ALPHA_IGNORE => ALPHA_IGNORE,
        ALPHA_PREMULTIPLIED => ALPHA_PREMULTIPLIED,
        _ => return D2DERR_UNSUPPORTED_PIXEL_FORMAT,
    };
    guarded(|| {
        if user::window(hwnd).is_none() {
            return E_INVALIDARG;
        }
        if w == 0 || h == 0 {
            (w, h) = client_size(hwnd);
        }
        let pixels = vec![0; (w * h) as usize];
        put(
            out,
            make(Target::new(Surface::Window { hwnd, pixels }, (w, h), format, alpha, tp.dpi)),
        );
        S_OK
    })
}

extern "win64" fn f_dxgi_target(_this: u64, surface: u64, props: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let tp = match target_props(props) {
        Ok(t) => t,
        Err(e) => return e,
    };
    guarded(|| {
        let Some(d3d11res::Res::Texture(tex)) = d3d11res::resource_of(surface) else {
            return E_INVALIDARG;
        };
        let t = d3d11res::texture(tex);
        let format = if tp.format == dxgi::FORMAT_UNKNOWN { t.format } else { tp.format };
        if format != t.format || !matches!(format, 28 | 87) || t.bind & BIND_RENDER_TARGET == 0 {
            return D2DERR_UNSUPPORTED_PIXEL_FORMAT;
        }
        let alpha = match tp.alpha {
            ALPHA_UNKNOWN | ALPHA_PREMULTIPLIED => ALPHA_PREMULTIPLIED,
            ALPHA_IGNORE => ALPHA_IGNORE,
            _ => return D2DERR_UNSUPPORTED_PIXEL_FORMAT,
        };
        let (w, h) = (t.width, t.height);
        com::add_ref(tex);
        put(out, make(Target::new(Surface::Texture(tex), (w, h), format, alpha, tp.dpi)));
        S_OK
    })
}

const BIND_RENDER_TARGET: u32 = 0x20;

fn client_size(hwnd: u64) -> (u32, u32) {
    user::window(hwnd).map_or((1, 1), |w| {
        let r = w.client();
        (r.w.max(1) as u32, r.h.max(1) as u32)
    })
}

// ---- Stroke styles ---------------------------------------------------------------

pub struct StrokeStyle {
    start: u32,
    end: u32,
    dash_cap: u32,
    join: u32,
    miter: f32,
    dash_style: u32,
    dash_offset: f32,
    dashes: Vec<f32>,
}

impl Com for StrokeStyle {
    const VTABLES: [*const (); 4] = [
        &STROKE_VTABLE as *const VTable<13> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_STROKE_STYLE, IID_RESOURCE].contains(iid).then_some(0)
    }
}

static STROKE_VTABLE: VTable<13> = VTable([
    query::<StrokeStyle, 0> as *const (),
    dxgi::add_ref::<StrokeStyle, 0> as *const (),
    release::<StrokeStyle, 0> as *const (),
    get_factory as *const (),
    ss_start as *const (),
    ss_end as *const (),
    ss_dash_cap as *const (),
    winrun_d2d_miter_limit as *const (),
    ss_join as *const (),
    winrun_d2d_dash_offset as *const (),
    ss_dash_style as *const (),
    ss_dash_count as *const (),
    ss_dashes as *const (),
]);

fn stroke_style(this: u64) -> &'static StrokeStyle {
    data::<StrokeStyle, 0>(this)
}

/// Our stroke style behind `p`, if it is one.
fn stroke_style_of(p: u64) -> Option<&'static StrokeStyle> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == StrokeStyle::VTABLES[0])
        .then(|| stroke_style(p))
}

extern "win64" fn ss_start(this: u64) -> u32 {
    guarded(|| stroke_style(this).start)
}

extern "win64" fn ss_end(this: u64) -> u32 {
    guarded(|| stroke_style(this).end)
}

extern "win64" fn ss_dash_cap(this: u64) -> u32 {
    guarded(|| stroke_style(this).dash_cap)
}

extern "win64" fn ss_miter_limit(this: u64) -> u32 {
    guarded(|| stroke_style(this).miter.to_bits())
}

extern "win64" fn ss_join(this: u64) -> u32 {
    guarded(|| stroke_style(this).join)
}

extern "win64" fn ss_dash_offset(this: u64) -> u32 {
    guarded(|| stroke_style(this).dash_offset.to_bits())
}

extern "win64" fn ss_dash_style(this: u64) -> u32 {
    guarded(|| stroke_style(this).dash_style)
}

extern "win64" fn ss_dash_count(this: u64) -> u32 {
    guarded(|| stroke_style(this).dashes.len() as u32)
}

extern "win64" fn ss_dashes(this: u64, out: *mut u32, count: u32) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = &stroke_style(this).dashes;
        for i in 0..count as usize {
            // SAFETY: the program passed room for `count` floats.
            unsafe { out.add(i).write_unaligned(d.get(i).copied().unwrap_or(0.0).to_bits()) };
        }
    })
}

/// The raster stroke for a width in device pixels and a style.
fn raster_stroke(width: f32, style: Option<&StrokeStyle>) -> Stroke {
    let cap = |c: u32| match c {
        1 | 3 => Cap::Square,
        2 => Cap::Round,
        _ => Cap::Flat,
    };
    let Some(s) = style else {
        return Stroke { width, start: Cap::Flat, end: Cap::Flat, dashes: Vec::new() };
    };
    // Dash lengths in multiples of the stroke width; dots are short dashes
    // (the rasterizer gives them half a pixel at least).
    let dashes = match s.dash_style {
        1 => vec![2.0, 2.0],
        2 => vec![0.0, 2.0],
        3 => vec![2.0, 2.0, 0.0, 2.0],
        4 => vec![2.0, 2.0, 0.0, 2.0, 0.0, 2.0],
        5 => s.dashes.clone(),
        _ => Vec::new(),
    };
    let dashes = if dashes.iter().any(|d| *d > 0.0) { dashes } else { Vec::new() };
    Stroke { width, start: cap(s.start), end: cap(s.end), dashes }
}

// ---- Geometries ------------------------------------------------------------------

/// One segment of a figure, ending at its last point.
#[derive(Clone, Copy, Debug)]
enum Seg {
    Line(Pt),
    Cubic(Pt, Pt, Pt),
}

/// A figure of a geometry, in its own coordinates.
#[derive(Clone, Debug, Default)]
struct Fig {
    start: Pt,
    segs: Vec<Seg>,
    closed: bool,
    filled: bool,
}

#[derive(Default)]
struct Path {
    figs: Vec<Fig>,
    /// `D2D1_FILL_MODE_ALTERNATE` (0) or `WINDING` (1).
    fill_mode: u32,
    /// 0 new, 1 a sink is open, 2 closed.
    state: u32,
    segments: u32,
}

enum Shape {
    /// left, top, right, bottom
    Rect([f32; 4]),
    /// The rectangle, then the x and y radii.
    Rounded([f32; 6]),
    /// The centre, then the x and y radii.
    Ellipse([f32; 4]),
    Path(Path),
    /// The source geometry (a reference) and the transform.
    Transformed(u64, Matrix),
}

pub struct Geometry {
    shape: Shape,
}

impl Drop for Geometry {
    fn drop(&mut self) {
        if let Shape::Transformed(source, _) = self.shape {
            com::release(source);
        }
    }
}

/// The control-point constant of a quarter circle drawn as a cubic.
const KAPPA: f32 = 0.552_284_8;

/// An ellipse as four cubics, clockwise from its rightmost point.
fn ellipse_fig(cx: f32, cy: f32, rx: f32, ry: f32) -> Fig {
    let (kx, ky) = (rx * KAPPA, ry * KAPPA);
    Fig {
        start: (cx + rx, cy),
        segs: vec![
            Seg::Cubic((cx + rx, cy + ky), (cx + kx, cy + ry), (cx, cy + ry)),
            Seg::Cubic((cx - kx, cy + ry), (cx - rx, cy + ky), (cx - rx, cy)),
            Seg::Cubic((cx - rx, cy - ky), (cx - kx, cy - ry), (cx, cy - ry)),
            Seg::Cubic((cx + kx, cy - ry), (cx + rx, cy - ky), (cx + rx, cy)),
        ],
        closed: true,
        filled: true,
    }
}

fn rect_fig([l, t, r, b]: [f32; 4]) -> Fig {
    Fig {
        start: (l, t),
        segs: vec![Seg::Line((r, t)), Seg::Line((r, b)), Seg::Line((l, b))],
        closed: true,
        filled: true,
    }
}

/// A rounded rectangle, clockwise; the radii are limited to half the
/// sides, as Direct2D documents.
fn rounded_fig([l, t, r, b, rx, ry]: [f32; 6]) -> Fig {
    let rx = rx.abs().min((r - l).abs() / 2.0);
    let ry = ry.abs().min((b - t).abs() / 2.0);
    if rx == 0.0 || ry == 0.0 {
        return rect_fig([l, t, r, b]);
    }
    let (kx, ky) = (rx * (1.0 - KAPPA), ry * (1.0 - KAPPA));
    Fig {
        start: (l + rx, t),
        segs: vec![
            Seg::Line((r - rx, t)),
            Seg::Cubic((r - kx, t), (r, t + ky), (r, t + ry)),
            Seg::Line((r, b - ry)),
            Seg::Cubic((r, b - ky), (r - kx, b), (r - rx, b)),
            Seg::Line((l + rx, b)),
            Seg::Cubic((l + kx, b), (l, b - ky), (l, b - ry)),
            Seg::Line((l, t + ry)),
            Seg::Cubic((l, t + ky), (l + kx, t), (l + rx, t)),
        ],
        closed: true,
        filled: true,
    }
}

/// The figures of a geometry and its fill rule (true: even-odd), with
/// `m` applied to their points.
fn figures(g: &Geometry, m: &Matrix) -> (Vec<Fig>, bool) {
    let mut figs = match &g.shape {
        Shape::Rect(r) => vec![rect_fig(*r)],
        Shape::Rounded(r) => vec![rounded_fig(*r)],
        Shape::Ellipse([cx, cy, rx, ry]) => vec![ellipse_fig(*cx, *cy, *rx, *ry)],
        Shape::Path(p) => {
            return (p.figs.iter().map(|f| transform_fig(f, m)).collect(), p.fill_mode == 0);
        }
        Shape::Transformed(source, t) => {
            let Some(src) = geometry_of(*source) else { return (Vec::new(), false) };
            return figures(src, &t.then(m));
        }
    };
    for f in &mut figs {
        *f = transform_fig(f, m);
    }
    (figs, false)
}

fn transform_fig(f: &Fig, m: &Matrix) -> Fig {
    let segs = f
        .segs
        .iter()
        .map(|s| match *s {
            Seg::Line(p) => Seg::Line(m.apply(p)),
            Seg::Cubic(a, b, c) => Seg::Cubic(m.apply(a), m.apply(b), m.apply(c)),
        })
        .collect();
    Fig { start: m.apply(f.start), segs, closed: f.closed, filled: f.filled }
}

/// How far (in device pixels) a flattened curve may stray from the curve
/// when drawing, and when measuring for the geometry queries (finer, so
/// areas and lengths come out close to the exact ones).
const DRAW_TOLERANCE: f32 = 0.1;
const QUERY_TOLERANCE: f32 = 0.005;

/// Points of the cubic Bézier curve `p`, without `p[0]`: enough line
/// segments that none strays more than `tol` from the curve. The bound
/// comes from the curve's second differences (the flattening error of a
/// cubic split into n equal parts is at most 3/4 of their largest length
/// over n squared).
fn cubic(p: [Pt; 4], tol: f32, out: &mut Vec<Pt>) {
    let dd = |a: Pt, b: Pt, c: Pt| {
        let (x, y) = (a.0 - 2.0 * b.0 + c.0, a.1 - 2.0 * b.1 + c.1);
        raster::sqrt(x * x + y * y)
    };
    let m = dd(p[0], p[1], p[2]).max(dd(p[1], p[2], p[3]));
    let n = (raster::ceil(raster::sqrt(0.75 * m / tol)).max(1) as usize).min(1024);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            a * p[0].0 + b * p[1].0 + c * p[2].0 + e * p[3].0,
            a * p[0].1 + b * p[1].1 + c * p[2].1 + e * p[3].1,
        ));
    }
}

/// The figure as a raster polyline (curves flattened to `tol`).
fn flatten(f: &Fig, tol: f32) -> Figure {
    let mut pts = vec![f.start];
    let mut at = f.start;
    for s in &f.segs {
        match *s {
            Seg::Line(p) => {
                pts.push(p);
                at = p;
            }
            Seg::Cubic(a, b, c) => {
                cubic([at, a, b, c], tol, &mut pts);
                at = c;
            }
        }
    }
    Figure { pts, closed: f.closed }
}

/// The polygons that fill the figures (hollow ones left out).
fn fill_polys(figs: &[Fig], tol: f32) -> Vec<Vec<Pt>> {
    figs.iter().filter(|f| f.filled).map(|f| flatten(f, tol).pts).filter(|p| p.len() > 2).collect()
}

fn stroke_polys(figs: &[Fig], s: &Stroke, tol: f32) -> Vec<Vec<Pt>> {
    let mut out = Vec::new();
    for f in figs {
        raster::stroke(&flatten(f, tol), s, &mut out);
    }
    out
}

/// Whether `p` is inside the polygons by the rule.
fn contains(polys: &[Vec<Pt>], even_odd: bool, (x, y): Pt) -> bool {
    let mut wind = 0;
    for poly in polys {
        for i in 0..poly.len() {
            let (a, b) = (poly[i], poly[(i + 1) % poly.len()]);
            if (a.1 <= y) != (b.1 <= y) {
                let cx = a.0 + (b.0 - a.0) * (y - a.1) / (b.1 - a.1);
                if cx > x {
                    wind += if b.1 > a.1 { 1 } else { -1 };
                }
            }
        }
    }
    if even_odd { wind & 1 != 0 } else { wind != 0 }
}

/// left, top, right, bottom of the points; an empty set gives the
/// inverted rectangle Direct2D reports for an empty geometry.
fn bounds(polys: &[Vec<Pt>]) -> [f32; 4] {
    let mut b = [f32::MAX, f32::MAX, -f32::MAX, -f32::MAX];
    for &(x, y) in polys.iter().flatten() {
        b = [b[0].min(x), b[1].min(y), b[2].max(x), b[3].max(y)];
    }
    b
}

/// Our geometry behind any geometry interface pointer.
fn geometry_of(p: u64) -> Option<&'static mut Geometry> {
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { *(p as *const *const ()) };
    if vt == RectGeometry::VTABLES[0] {
        Some(&mut data::<RectGeometry, 0>(p).0)
    } else if vt == RoundedGeometry::VTABLES[0] {
        Some(&mut data::<RoundedGeometry, 0>(p).0)
    } else if vt == EllipseGeometry::VTABLES[0] {
        Some(&mut data::<EllipseGeometry, 0>(p).0)
    } else if vt == PathGeometry::VTABLES[0] {
        Some(&mut data::<PathGeometry, 0>(p).0)
    } else if vt == TransformedGeometry::VTABLES[0] {
        Some(&mut data::<TransformedGeometry, 0>(p).0)
    } else {
        None
    }
}

fn geometry(this: u64) -> &'static mut Geometry {
    geometry_of(this).expect("a Direct2D geometry")
}

fn opt_matrix(m: u64) -> Matrix {
    if m == 0 { Matrix::IDENTITY } else { matrix_at(m) }
}

/// The methods of every geometry: 17 entries after which each kind adds
/// its own.
macro_rules! geometry_vtable {
    ($name:ident, $t:ty, $n:literal, [$($extra:expr),* $(,)?]) => {
        static $name: VTable<$n> = VTable([
            query::<$t, 0> as *const (),
            dxgi::add_ref::<$t, 0> as *const (),
            release::<$t, 0> as *const (),
            get_factory as *const (),
            g_bounds as *const (),
            winrun_d2d_widened_bounds as *const (),
            winrun_d2d_stroke_contains as *const (),
            winrun_d2d_fill_contains as *const (),
            missing!("ID2D1Geometry::CompareWithGeometry"),
            missing!("ID2D1Geometry::Simplify"),
            missing!("ID2D1Geometry::Tessellate"),
            missing!("ID2D1Geometry::CombineWithGeometry"),
            missing!("ID2D1Geometry::Outline"),
            winrun_d2d_compute_area as *const (),
            winrun_d2d_compute_length as *const (),
            missing!("ID2D1Geometry::ComputePointAtLength"),
            missing!("ID2D1Geometry::Widen"),
            $($extra),*
        ]);
    };
}

macro_rules! geometry_kind {
    ($t:ident, $vt:ident, $n:literal, $iid:ident) => {
        pub struct $t(Geometry);
        impl Com for $t {
            const VTABLES: [*const (); 4] = [
                &$vt as *const VTable<$n> as *const (),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
            ];
            fn interface(iid: &Guid) -> Option<usize> {
                [$iid, IID_GEOMETRY, IID_RESOURCE].contains(iid).then_some(0)
            }
        }
    };
}

geometry_kind!(RectGeometry, RECT_GEOMETRY_VTABLE, 18, IID_RECTANGLE_GEOMETRY);
geometry_kind!(RoundedGeometry, ROUNDED_GEOMETRY_VTABLE, 18, IID_ROUNDED_GEOMETRY);
geometry_kind!(EllipseGeometry, ELLIPSE_GEOMETRY_VTABLE, 18, IID_ELLIPSE_GEOMETRY);
geometry_kind!(PathGeometry, PATH_GEOMETRY_VTABLE, 21, IID_PATH_GEOMETRY);
geometry_kind!(TransformedGeometry, TRANSFORMED_GEOMETRY_VTABLE, 19, IID_TRANSFORMED_GEOMETRY);

geometry_vtable!(RECT_GEOMETRY_VTABLE, RectGeometry, 18, [g_shape_data as *const ()]);
geometry_vtable!(ROUNDED_GEOMETRY_VTABLE, RoundedGeometry, 18, [g_shape_data as *const ()]);
geometry_vtable!(ELLIPSE_GEOMETRY_VTABLE, EllipseGeometry, 18, [g_shape_data as *const ()]);
geometry_vtable!(
    PATH_GEOMETRY_VTABLE,
    PathGeometry,
    21,
    [
        p_open as *const (),
        missing!("ID2D1PathGeometry::Stream"),
        p_segment_count as *const (),
        p_figure_count as *const (),
    ]
);
geometry_vtable!(
    TRANSFORMED_GEOMETRY_VTABLE,
    TransformedGeometry,
    19,
    [tg_source as *const (), tg_transform as *const (),]
);

/// `GetBounds(worldTransform, out)`.
extern "win64" fn g_bounds(this: u64, m: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let (figs, _) = figures(geometry(this), &opt_matrix(m));
        let polys: Vec<Vec<Pt>> = figs.iter().map(|f| flatten(f, QUERY_TOLERANCE).pts).collect();
        write_floats(out, &bounds(&polys));
        S_OK
    })
}

/// `GetWidenedBounds(width, style, worldTransform, tolerance, out)`.
extern "win64" fn g_widened_bounds(
    this: u64,
    width: u32,
    style: u64,
    m: u64,
    _tolerance: u32,
    out: u64,
) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let m = opt_matrix(m);
        let (figs, _) = figures(geometry(this), &m);
        let s = raster_stroke(f32::from_bits(width) * m.scale(), stroke_style_of(style));
        write_floats(out, &bounds(&stroke_polys(&figs, &s, QUERY_TOLERANCE)));
        S_OK
    })
}

/// `StrokeContainsPoint(point, width, style, worldTransform, tolerance, out)`.
extern "win64" fn g_stroke_contains(
    this: u64,
    p: u64,
    width: u32,
    style: u64,
    m: u64,
    _tolerance: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let m = opt_matrix(m);
        let (figs, _) = figures(geometry(this), &m);
        let s = raster_stroke(f32::from_bits(width) * m.scale(), stroke_style_of(style));
        put_bool(
            out,
            contains(&stroke_polys(&figs, &s, QUERY_TOLERANCE), false, m.apply(point(p))),
        );
        S_OK
    })
}

/// `FillContainsPoint(point, worldTransform, tolerance, out)`.
extern "win64" fn g_fill_contains(
    this: u64,
    p: u64,
    m: u64,
    _tolerance: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let m = opt_matrix(m);
        let (figs, even_odd) = figures(geometry(this), &m);
        put_bool(out, contains(&fill_polys(&figs, QUERY_TOLERANCE), even_odd, m.apply(point(p))));
        S_OK
    })
}

/// `ComputeArea(worldTransform, tolerance, out)`: the sum of the figures'
/// areas (figures that overlap count twice).
extern "win64" fn g_compute_area(this: u64, m: u64, _tolerance: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let (figs, _) = figures(geometry(this), &opt_matrix(m));
        let mut area = 0.0;
        for p in fill_polys(&figs, QUERY_TOLERANCE) {
            let mut a = 0.0;
            for i in 0..p.len() {
                let (b, c) = (p[i], p[(i + 1) % p.len()]);
                a += b.0 * c.1 - c.0 * b.1;
            }
            area += (a / 2.0f32).abs();
        }
        put_float(out, area);
        S_OK
    })
}

/// `ComputeLength(worldTransform, tolerance, out)`.
extern "win64" fn g_compute_length(this: u64, m: u64, _tolerance: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let (figs, _) = figures(geometry(this), &opt_matrix(m));
        let mut len = 0.0;
        for f in &figs {
            let mut pts = flatten(f, QUERY_TOLERANCE).pts;
            if f.closed {
                pts.push(pts[0]);
            }
            for w in pts.windows(2) {
                let (dx, dy) = (w[1].0 - w[0].0, w[1].1 - w[0].1);
                len += raster::sqrt(dx * dx + dy * dy);
            }
        }
        put_float(out, len);
        S_OK
    })
}

/// `GetRect`, `GetRoundedRect` and `GetEllipse`.
extern "win64" fn g_shape_data(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    guarded(|| match &geometry(this).shape {
        Shape::Rect(r) => write_floats(out, r),
        Shape::Rounded(r) => write_floats(out, r),
        Shape::Ellipse(e) => write_floats(out, e),
        _ => {}
    })
}

extern "win64" fn tg_source(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        if let Shape::Transformed(source, _) = geometry(this).shape {
            com::add_ref(source);
            put(out, source);
        }
    })
}

extern "win64" fn tg_transform(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    guarded(|| {
        if let Shape::Transformed(_, m) = &geometry(this).shape {
            write_floats(out, &m.0);
        }
    })
}

fn path(this: u64) -> &'static mut Path {
    match &mut geometry(this).shape {
        Shape::Path(p) => p,
        _ => unreachable!("a path geometry"),
    }
}

/// `Open(out)`: a path is filled once, through one sink.
extern "win64" fn p_open(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let p = path(this);
        if p.state != 0 {
            put(out, 0);
            return D2DERR_WRONG_STATE;
        }
        p.state = 1;
        com::add_ref(this);
        put(out, make(Sink { path: this, fig: None, fill_mode: 0, closed: false, error: S_OK }));
        S_OK
    })
}

extern "win64" fn p_segment_count(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| {
        let p = path(this);
        if p.state != 2 {
            return D2DERR_WRONG_STATE;
        }
        if !out.is_null() {
            // SAFETY: the program passed a pointer to a UINT32.
            unsafe { out.write_unaligned(p.segments) };
        }
        S_OK
    })
}

extern "win64" fn p_figure_count(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| {
        let p = path(this);
        if p.state != 2 {
            return D2DERR_WRONG_STATE;
        }
        if !out.is_null() {
            // SAFETY: the program passed a pointer to a UINT32.
            unsafe { out.write_unaligned(p.figs.len() as u32) };
        }
        S_OK
    })
}

// ---- Geometry sinks --------------------------------------------------------------

pub struct Sink {
    /// The path geometry (a reference).
    path: u64,
    fig: Option<Fig>,
    fill_mode: u32,
    closed: bool,
    error: HRESULT,
}

impl Drop for Sink {
    fn drop(&mut self) {
        com::release(self.path);
    }
}

impl Com for Sink {
    const VTABLES: [*const (); 4] = [
        &SINK_VTABLE as *const VTable<15> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_SINK, IID_SIMPLIFIED_SINK].contains(iid).then_some(0)
    }
}

static SINK_VTABLE: VTable<15> = VTable([
    query::<Sink, 0> as *const (),
    dxgi::add_ref::<Sink, 0> as *const (),
    release::<Sink, 0> as *const (),
    k_fill_mode as *const (),
    k_segment_flags as *const (),
    k_begin as *const (),
    k_lines as *const (),
    k_beziers as *const (),
    k_end as *const (),
    k_close as *const (),
    k_line as *const (),
    k_bezier as *const (),
    k_quadratic as *const (),
    k_quadratics as *const (),
    k_arc as *const (),
]);

fn sink(this: u64) -> &'static mut Sink {
    data::<Sink, 0>(this)
}

/// Adds segments to the open figure; outside a figure the sink records
/// the error that `Close` returns.
fn add(this: u64, segs: impl FnOnce(Pt) -> Vec<Seg>) {
    guarded(|| {
        let s = sink(this);
        let Some(f) = s.fig.as_mut() else {
            s.error = D2DERR_WRONG_STATE;
            return;
        };
        let at = match f.segs.last() {
            Some(Seg::Line(p)) | Some(Seg::Cubic(_, _, p)) => *p,
            None => f.start,
        };
        f.segs.extend(segs(at));
    })
}

fn seg_count(this: u64, n: u32) {
    guarded(|| path(sink(this).path).segments += n);
}

extern "win64" fn k_fill_mode(this: u64, mode: u32) {
    guarded(|| sink(this).fill_mode = mode.min(1));
}

extern "win64" fn k_segment_flags(_this: u64, _flags: u32) {
    // Smooth joins and hidden segments only change how a stroke looks
    // at the joins; FoddiOS joins strokes round anyway.
}

extern "win64" fn k_begin(this: u64, start: u64, begin: u32) {
    guarded(|| {
        let s = sink(this);
        if s.fig.is_some() || s.closed {
            s.error = D2DERR_WRONG_STATE;
            return;
        }
        s.fig =
            Some(Fig { start: point(start), segs: Vec::new(), closed: false, filled: begin == 0 });
    })
}

extern "win64" fn k_lines(this: u64, pts: u64, count: u32) {
    if pts == 0 {
        return;
    }
    add(this, |_| {
        (0..count as u64).map(|i| Seg::Line((rf(pts, 2 * i), rf(pts, 2 * i + 1)))).collect()
    });
    seg_count(this, count);
}

fn cubic_at(p: u64, i: u64) -> Seg {
    let f = |k: u64| rf(p, 6 * i + k);
    Seg::Cubic((f(0), f(1)), (f(2), f(3)), (f(4), f(5)))
}

extern "win64" fn k_beziers(this: u64, segs: u64, count: u32) {
    if segs == 0 {
        return;
    }
    add(this, |_| (0..count as u64).map(|i| cubic_at(segs, i)).collect());
    seg_count(this, count);
}

extern "win64" fn k_end(this: u64, end: u32) {
    guarded(|| {
        let s = sink(this);
        let Some(mut f) = s.fig.take() else {
            s.error = D2DERR_WRONG_STATE;
            return;
        };
        f.closed = end == 1;
        path(s.path).figs.push(f);
    })
}

extern "win64" fn k_close(this: u64) -> HRESULT {
    guarded(|| {
        let s = sink(this);
        if s.closed {
            return D2DERR_WRONG_STATE;
        }
        s.closed = true;
        if s.fig.is_some() {
            s.error = D2DERR_WRONG_STATE;
        }
        let p = path(s.path);
        p.fill_mode = s.fill_mode;
        p.state = 2;
        s.error
    })
}

extern "win64" fn k_line(this: u64, p: u64) {
    add(this, |_| vec![Seg::Line(point(p))]);
    seg_count(this, 1);
}

extern "win64" fn k_bezier(this: u64, seg: u64) {
    if seg == 0 {
        return;
    }
    add(this, |_| vec![cubic_at(seg, 0)]);
    seg_count(this, 1);
}

/// A quadratic Bézier curve as the cubic that draws it.
fn quadratic(at: Pt, c: Pt, end: Pt) -> Seg {
    let k = 2.0 / 3.0;
    Seg::Cubic(
        (at.0 + k * (c.0 - at.0), at.1 + k * (c.1 - at.1)),
        (end.0 + k * (c.0 - end.0), end.1 + k * (c.1 - end.1)),
        end,
    )
}

extern "win64" fn k_quadratic(this: u64, seg: u64) {
    k_quadratics(this, seg, 1);
}

extern "win64" fn k_quadratics(this: u64, segs: u64, count: u32) {
    if segs == 0 {
        return;
    }
    add(this, |mut at| {
        let mut out = Vec::new();
        for i in 0..count as u64 {
            let f = |k: u64| rf(segs, 4 * i + k);
            let s = quadratic(at, (f(0), f(1)), (f(2), f(3)));
            at = (f(2), f(3));
            out.push(s);
        }
        out
    });
    seg_count(this, count);
}

/// `AddArc(D2D1_ARC_SEGMENT*)`: point, size, rotation, sweep direction
/// (1 clockwise) and arc size (1 large).
extern "win64" fn k_arc(this: u64, seg: u64) {
    if seg == 0 {
        return;
    }
    let end = (rf(seg, 0), rf(seg, 1));
    let (rx, ry, rot) = (rf(seg, 2), rf(seg, 3), rf(seg, 4));
    let (clockwise, large) = (ru(seg, 5) == 1, ru(seg, 6) == 1);
    add(this, |at| arc(at, end, rx.abs(), ry.abs(), rot, clockwise, large));
    seg_count(this, 1);
}

/// An elliptical arc from `a` to `b` as cubics, from the endpoint
/// parameterization (as the SVG specification describes the conversion,
/// appendix "Elliptical arc implementation notes").
fn arc(a: Pt, b: Pt, rx: f32, ry: f32, rot: f32, clockwise: bool, large: bool) -> Vec<Seg> {
    if a == b {
        return Vec::new();
    }
    if rx == 0.0 || ry == 0.0 {
        return vec![Seg::Line(b)];
    }
    let (s, c) = sin_cos(rot);
    let (hx, hy) = ((a.0 - b.0) / 2.0, (a.1 - b.1) / 2.0);
    let x1 = c * hx + s * hy;
    let y1 = -s * hx + c * hy;
    let (mut rx, mut ry) = (rx, ry);
    let lambda = x1 * x1 / (rx * rx) + y1 * y1 / (ry * ry);
    if lambda > 1.0 {
        let k = raster::sqrt(lambda);
        rx *= k;
        ry *= k;
    }
    let num = rx * rx * ry * ry - rx * rx * y1 * y1 - ry * ry * x1 * x1;
    let den = rx * rx * y1 * y1 + ry * ry * x1 * x1;
    let mut coef = if den == 0.0 { 0.0 } else { raster::sqrt((num / den).max(0.0)) };
    if large == clockwise {
        coef = -coef;
    }
    let cx1 = coef * rx * y1 / ry;
    let cy1 = -coef * ry * x1 / rx;
    let cx = c * cx1 - s * cy1 + (a.0 + b.0) / 2.0;
    let cy = s * cx1 + c * cy1 + (a.1 + b.1) / 2.0;
    let angle = |ux: f32, uy: f32| foddi_math::atan2(uy as f64, ux as f64);
    let t1 = angle((x1 - cx1) / rx, (y1 - cy1) / ry);
    let t2 = angle((-x1 - cx1) / rx, (-y1 - cy1) / ry);
    let tau = 2.0 * core::f64::consts::PI;
    let mut dt = t2 - t1;
    if clockwise && dt < 0.0 {
        dt += tau;
    } else if !clockwise && dt > 0.0 {
        dt -= tau;
    }
    let n = foddi_math::ceil(foddi_math::abs(dt) / (tau / 4.0) - 1e-6).max(1.0) as usize;
    let step = dt / n as f64;
    let k = (4.0 / 3.0 * foddi_math::tan(step / 4.0)) as f32;
    let map = |x: f32, y: f32| (cx + rx * c * x - ry * s * y, cy + rx * s * x + ry * c * y);
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        let (p, q) = (t1 + step * i as f64, t1 + step * (i + 1) as f64);
        let (sp, cp) = (foddi_math::sin(p) as f32, foddi_math::cos(p) as f32);
        let (sq, cq) = (foddi_math::sin(q) as f32, foddi_math::cos(q) as f32);
        let end = if i + 1 == n { b } else { map(cq, sq) };
        out.push(Seg::Cubic(map(cp - k * sp, sp + k * cp), map(cq + k * sq, sq - k * cq), end));
    }
    out
}

// ---- Gradient stops --------------------------------------------------------------

pub struct Stops {
    /// Positions and straight colours, sorted by position.
    stops: Vec<(f32, [f32; 4])>,
    gamma: u32,
    extend: u32,
}

impl Com for Stops {
    const VTABLES: [*const (); 4] = [
        &STOPS_VTABLE as *const VTable<8> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_STOP_COLLECTION, IID_RESOURCE].contains(iid).then_some(0)
    }
}

static STOPS_VTABLE: VTable<8> = VTable([
    query::<Stops, 0> as *const (),
    dxgi::add_ref::<Stops, 0> as *const (),
    release::<Stops, 0> as *const (),
    get_factory as *const (),
    gs_count as *const (),
    gs_stops as *const (),
    gs_gamma as *const (),
    gs_extend as *const (),
]);

fn stops_of(p: u64) -> Option<&'static Stops> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == Stops::VTABLES[0])
        .then(|| &*data::<Stops, 0>(p))
}

extern "win64" fn gs_count(this: u64) -> u32 {
    guarded(|| data::<Stops, 0>(this).stops.len() as u32)
}

extern "win64" fn gs_stops(this: u64, out: u64, count: u32) {
    if out == 0 {
        return;
    }
    guarded(|| {
        for (i, (pos, c)) in data::<Stops, 0>(this).stops.iter().take(count as usize).enumerate() {
            let at = out + 20 * i as u64;
            wf(at, 0, *pos);
            write_floats(at + 4, c);
        }
    })
}

extern "win64" fn gs_gamma(this: u64) -> u32 {
    guarded(|| data::<Stops, 0>(this).gamma)
}

extern "win64" fn gs_extend(this: u64) -> u32 {
    guarded(|| data::<Stops, 0>(this).extend)
}

fn premultiply([r, g, b, a]: [f32; 4]) -> [f32; 4] {
    let a = a.clamp(0.0, 1.0);
    [r.clamp(0.0, 1.0) * a, g.clamp(0.0, 1.0) * a, b.clamp(0.0, 1.0) * a, a]
}

impl Stops {
    /// The premultiplied colour at gradient position `t` (before the
    /// extend mode is applied).
    fn at(&self, t: f32) -> [f32; 4] {
        let t = match self.extend {
            1 => t - floor(t) as f32,
            2 => {
                let u = t - 2.0 * floor(t / 2.0) as f32;
                if u > 1.0 { 2.0 - u } else { u }
            }
            _ => t.clamp(0.0, 1.0),
        };
        let s = &self.stops;
        if s.is_empty() {
            return [0.0; 4];
        }
        if t <= s[0].0 {
            return premultiply(s[0].1);
        }
        for w in s.windows(2) {
            let ((p0, c0), (p1, c1)) = (w[0], w[1]);
            if t <= p1 {
                let k = if p1 > p0 { (t - p0) / (p1 - p0) } else { 1.0 };
                let (c0, c1) = (premultiply(c0), premultiply(c1));
                return core::array::from_fn(|i| c0[i] + (c1[i] - c0[i]) * k);
            }
        }
        premultiply(s[s.len() - 1].1)
    }
}

// ---- Brushes ---------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Paint {
    Solid([f32; 4]),
    /// The start and end points.
    Linear(Pt, Pt),
    /// The centre, the origin offset and the radii.
    Radial(Pt, Pt, f32, f32),
}

pub struct Brush {
    opacity: f32,
    transform: Matrix,
    paint: Paint,
    /// The gradient stop collection (a reference) of a gradient brush.
    stops: u64,
}

impl Drop for Brush {
    fn drop(&mut self) {
        if self.stops != 0 {
            com::release(self.stops);
        }
    }
}

macro_rules! brush_kind {
    ($t:ident, $vt:ident, $n:literal, $iid:ident) => {
        pub struct $t(Brush);
        impl Com for $t {
            const VTABLES: [*const (); 4] = [
                &$vt as *const VTable<$n> as *const (),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
            ];
            fn interface(iid: &Guid) -> Option<usize> {
                [$iid, IID_BRUSH, IID_RESOURCE].contains(iid).then_some(0)
            }
        }
    };
}

macro_rules! brush_vtable {
    ($name:ident, $t:ty, $n:literal, [$($extra:expr),* $(,)?]) => {
        static $name: VTable<$n> = VTable([
            query::<$t, 0> as *const (),
            dxgi::add_ref::<$t, 0> as *const (),
            release::<$t, 0> as *const (),
            get_factory as *const (),
            winrun_d2d_set_opacity as *const (),
            b_set_transform as *const (),
            winrun_d2d_get_opacity as *const (),
            b_get_transform as *const (),
            $($extra),*
        ]);
    };
}

brush_kind!(SolidBrush, SOLID_VTABLE, 10, IID_SOLID_BRUSH);
brush_kind!(LinearBrush, LINEAR_VTABLE, 13, IID_LINEAR_BRUSH);
brush_kind!(RadialBrush, RADIAL_VTABLE, 17, IID_RADIAL_BRUSH);

brush_vtable!(SOLID_VTABLE, SolidBrush, 10, [sb_set_color as *const (), sb_get_color as *const ()]);
brush_vtable!(
    LINEAR_VTABLE,
    LinearBrush,
    13,
    [
        lb_set_start as *const (),
        lb_set_end as *const (),
        lb_get_start as *const (),
        lb_get_end as *const (),
        b_stops as *const (),
    ]
);
brush_vtable!(
    RADIAL_VTABLE,
    RadialBrush,
    17,
    [
        rb_set_center as *const (),
        rb_set_offset as *const (),
        winrun_d2d_set_radius_x as *const (),
        winrun_d2d_set_radius_y as *const (),
        rb_get_center as *const (),
        rb_get_offset as *const (),
        winrun_d2d_get_radius_x as *const (),
        winrun_d2d_get_radius_y as *const (),
        b_stops as *const (),
    ]
);

/// Our brush behind any brush interface pointer.
fn brush_of(p: u64) -> Option<&'static mut Brush> {
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { *(p as *const *const ()) };
    if vt == SolidBrush::VTABLES[0] {
        Some(&mut data::<SolidBrush, 0>(p).0)
    } else if vt == LinearBrush::VTABLES[0] {
        Some(&mut data::<LinearBrush, 0>(p).0)
    } else if vt == RadialBrush::VTABLES[0] {
        Some(&mut data::<RadialBrush, 0>(p).0)
    } else {
        None
    }
}

fn brush(this: u64) -> &'static mut Brush {
    brush_of(this).expect("a Direct2D brush")
}

extern "win64" fn b_set_opacity(this: u64, v: u32) {
    guarded(|| brush(this).opacity = f32::from_bits(v).clamp(0.0, 1.0));
}

extern "win64" fn b_get_opacity(this: u64) -> u32 {
    guarded(|| brush(this).opacity.to_bits())
}

extern "win64" fn b_set_transform(this: u64, m: u64) {
    if m != 0 {
        guarded(|| brush(this).transform = matrix_at(m));
    }
}

extern "win64" fn b_get_transform(this: u64, out: u64) {
    if out != 0 {
        guarded(|| write_floats(out, &brush(this).transform.0));
    }
}

extern "win64" fn b_stops(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let s = brush(this).stops;
        com::add_ref(s);
        put(out, s);
    })
}

extern "win64" fn sb_set_color(this: u64, c: u64) {
    if c != 0 {
        guarded(|| brush(this).paint = Paint::Solid(floats::<4>(c)));
    }
}

/// `GetColor(ret)`: the result goes to the address after `this`.
extern "win64" fn sb_get_color(this: u64, ret: u64) -> u64 {
    guarded(|| {
        if let Paint::Solid(c) = brush(this).paint {
            write_floats(ret, &c);
        }
    });
    ret
}

fn with_points(this: u64, f: impl FnOnce(&mut Pt, &mut Pt, &mut f32, &mut f32)) {
    guarded(|| match &mut brush(this).paint {
        Paint::Linear(a, b) => f(a, b, &mut 0.0, &mut 0.0),
        Paint::Radial(a, b, rx, ry) => f(a, b, rx, ry),
        Paint::Solid(_) => {}
    })
}

fn put_point(ret: u64, p: Pt) -> u64 {
    write_floats(ret, &[p.0, p.1]);
    ret
}

extern "win64" fn lb_set_start(this: u64, p: u64) {
    with_points(this, |a, _, _, _| *a = point(p));
}

extern "win64" fn lb_set_end(this: u64, p: u64) {
    with_points(this, |_, b, _, _| *b = point(p));
}

extern "win64" fn lb_get_start(this: u64, ret: u64) -> u64 {
    let mut v = (0.0, 0.0);
    with_points(this, |a, _, _, _| v = *a);
    put_point(ret, v)
}

extern "win64" fn lb_get_end(this: u64, ret: u64) -> u64 {
    let mut v = (0.0, 0.0);
    with_points(this, |_, b, _, _| v = *b);
    put_point(ret, v)
}

extern "win64" fn rb_set_center(this: u64, p: u64) {
    lb_set_start(this, p);
}

extern "win64" fn rb_set_offset(this: u64, p: u64) {
    lb_set_end(this, p);
}

extern "win64" fn rb_get_center(this: u64, ret: u64) -> u64 {
    lb_get_start(this, ret)
}

extern "win64" fn rb_get_offset(this: u64, ret: u64) -> u64 {
    lb_get_end(this, ret)
}

extern "win64" fn rb_set_radius_x(this: u64, v: u32) {
    with_points(this, |_, _, rx, _| *rx = f32::from_bits(v));
}

extern "win64" fn rb_set_radius_y(this: u64, v: u32) {
    with_points(this, |_, _, _, ry| *ry = f32::from_bits(v));
}

extern "win64" fn rb_get_radius_x(this: u64) -> u32 {
    let mut v = 0.0;
    with_points(this, |_, _, rx, _| v = *rx);
    v.to_bits()
}

extern "win64" fn rb_get_radius_y(this: u64) -> u32 {
    let mut v = 0.0;
    with_points(this, |_, _, _, ry| v = *ry);
    v.to_bits()
}

/// `D2D1_BRUSH_PROPERTIES` (opacity, transform), or the defaults.
fn brush_props(p: u64) -> (f32, Matrix) {
    if p == 0 {
        (1.0, Matrix::IDENTITY)
    } else {
        (rf(p, 0).clamp(0.0, 1.0), Matrix(core::array::from_fn(|i| rf(p, 1 + i as u64))))
    }
}

/// How a brush paints, ready for the pixels of one fill.
struct Painter {
    paint: Paint,
    opacity: f32,
    /// Device pixels to brush coordinates.
    inverse: Matrix,
    stops: Option<&'static Stops>,
    /// The premultiplied 8-bit colour of a solid brush.
    solid: [u32; 4],
}

impl Painter {
    fn new(b: &Brush, world: &Matrix) -> Option<Painter> {
        let inverse = b.transform.then(world).invert()?;
        let mut p =
            Painter { paint: b.paint, opacity: b.opacity, inverse, stops: None, solid: [0; 4] };
        match b.paint {
            Paint::Solid(c) => {
                let c = premultiply(c);
                p.solid = core::array::from_fn(|i| channel(c[i] * b.opacity));
            }
            _ => p.stops = Some(stops_of(b.stops)?),
        }
        Some(p)
    }

    /// The premultiplied colour (0..=255) at the centre of pixel (x, y).
    fn colour(&self, x: i32, y: i32) -> [u32; 4] {
        let t = match self.paint {
            Paint::Solid(_) => return self.solid,
            Paint::Linear(a, b) => {
                let (px, py) = self.inverse.apply((x as f32 + 0.5, y as f32 + 0.5));
                let (dx, dy) = (b.0 - a.0, b.1 - a.1);
                let len = dx * dx + dy * dy;
                if len == 0.0 { 0.0 } else { ((px - a.0) * dx + (py - a.1) * dy) / len }
            }
            Paint::Radial(c, o, rx, ry) => {
                if rx == 0.0 || ry == 0.0 {
                    1.0
                } else {
                    let (px, py) = self.inverse.apply((x as f32 + 0.5, y as f32 + 0.5));
                    radial_t(((px - c.0) / rx, (py - c.1) / ry), (o.0 / rx, o.1 / ry))
                }
            }
        };
        let c = self.stops.map_or([0.0; 4], |s| s.at(t));
        core::array::from_fn(|i| channel(c[i] * self.opacity))
    }
}

/// The gradient position of `q` in a unit circle with its gradient origin
/// at `f`: how far `q` lies along the ray from `f` to the circle.
fn radial_t(q: Pt, f: Pt) -> f32 {
    let mut f = f;
    let fl = raster::sqrt(f.0 * f.0 + f.1 * f.1);
    if fl > 0.999 {
        f = (f.0 * 0.999 / fl, f.1 * 0.999 / fl);
    }
    let (dx, dy) = (q.0 - f.0, q.1 - f.1);
    let d = raster::sqrt(dx * dx + dy * dy);
    if d == 0.0 {
        return 0.0;
    }
    let (ux, uy) = (dx / d, dy / d);
    let fd = f.0 * ux + f.1 * uy;
    let k = -fd + raster::sqrt(fd * fd - (f.0 * f.0 + f.1 * f.1 - 1.0));
    if k <= 0.0 { 1.0 } else { d / k }
}

fn channel(v: f32) -> u32 {
    (v.clamp(0.0, 1.0) * 255.0 + 0.5) as u32
}

// ---- Render targets --------------------------------------------------------------

enum Surface {
    /// A window target: its pixels (premultiplied 0xAARRGGBB).
    Window { hwnd: u64, pixels: Vec<u32> },
    /// A DXGI surface target: the texture (a reference).
    Texture(u64),
}

pub struct Target {
    surface: Surface,
    width: u32,
    height: u32,
    format: u32,
    alpha: u32,
    dpi: (f32, f32),
    transform: Matrix,
    /// `D2D1_ANTIALIAS_MODE`: 0 per primitive, 1 aliased.
    aa: u32,
    text_aa: u32,
    text_params: u64,
    tags: (u64, u64),
    /// The axis-aligned clips (device pixels: x0, y0, x1, y1).
    clips: Vec<(i32, i32, i32, i32)>,
    drawing: bool,
    /// The first error since `BeginDraw`, with the tags at the time.
    error: Option<(HRESULT, (u64, u64))>,
}

impl Drop for Target {
    fn drop(&mut self) {
        if let Surface::Texture(t) = self.surface {
            com::release(t);
        }
        if self.text_params != 0 {
            com::release(self.text_params);
        }
    }
}

impl Target {
    fn new(
        surface: Surface,
        (width, height): (u32, u32),
        format: u32,
        alpha: u32,
        dpi: (f32, f32),
    ) -> Target {
        Target {
            surface,
            width,
            height,
            format,
            alpha,
            dpi,
            transform: Matrix::IDENTITY,
            aa: 0,
            text_aa: 0,
            text_params: 0,
            tags: (0, 0),
            clips: Vec::new(),
            drawing: false,
            error: None,
        }
    }

    /// Device-independent pixels to device pixels.
    fn world(&self) -> Matrix {
        self.transform.then(&Matrix::scaling(self.dpi.0 / 96.0, self.dpi.1 / 96.0))
    }

    fn clip(&self) -> (i32, i32, i32, i32) {
        let mut c = (0, 0, self.width as i32, self.height as i32);
        for k in &self.clips {
            c = (c.0.max(k.0), c.1.max(k.1), c.2.min(k.2), c.3.min(k.3));
        }
        c
    }

    fn fail(&mut self, hr: HRESULT) {
        if self.error.is_none() {
            self.error = Some((hr, self.tags));
        }
    }

    /// The pixels as (base, pitch in bytes, red first).
    fn pixels(&mut self) -> (*mut u8, usize, bool) {
        match &mut self.surface {
            Surface::Window { pixels, .. } => {
                (pixels.as_mut_ptr() as *mut u8, 4 * self.width as usize, false)
            }
            Surface::Texture(t) => {
                let t = d3d11res::texture(*t);
                let pitch = t.subs[0].pitch as usize;
                (t.data.as_mut_ptr(), pitch, !dxgi::is_bgra(t.format))
            }
        }
    }

    /// Blends `colour(x)` with coverage `cov` into the pixels of row `y`
    /// from `x0` on.
    fn blend(&mut self, y: i32, x0: i32, cov: &[u8], colour: impl Fn(i32) -> [u32; 4]) {
        let ignore = self.alpha == ALPHA_IGNORE;
        let (base, pitch, rgba) = self.pixels();
        for (i, &c) in cov.iter().enumerate() {
            if c == 0 {
                continue;
            }
            let x = x0 + i as i32;
            let [r, g, b, a] = colour(x);
            let k = c as u32;
            let (r, g, b, a) = (r * k / 255, g * k / 255, b * k / 255, a * k / 255);
            if a == 0 && r == 0 && g == 0 && b == 0 {
                continue;
            }
            let at = y as usize * pitch + 4 * x as usize;
            // SAFETY: (x, y) is inside the target (the fill is clipped to
            // it), which has 4 bytes a pixel.
            let p = unsafe { base.add(at) as *mut [u8; 4] };
            // SAFETY: as above.
            let d = unsafe { p.read() };
            let (dr, dg, db, da) =
                if rgba { (d[0], d[1], d[2], d[3]) } else { (d[2], d[1], d[0], d[3]) };
            let inv = 255 - a;
            let mix = |s: u32, d: u8| (s + (d as u32 * inv + 127) / 255).min(255) as u8;
            let (nr, ng, nb) = (mix(r, dr), mix(g, dg), mix(b, db));
            let na = if ignore { 255 } else { mix(a, da) };
            let out = if rgba { [nr, ng, nb, na] } else { [nb, ng, nr, na] };
            // SAFETY: as above.
            unsafe { p.write(out) };
        }
    }

    /// Fills device-pixel polygons with a brush (and an opacity brush).
    fn fill(&mut self, polys: &[Vec<Pt>], even_odd: bool, brush: u64, mask: u64) {
        if !self.drawing {
            self.fail(D2DERR_WRONG_STATE);
            return;
        }
        let world = self.world();
        let Some(b) = brush_of(brush) else { return };
        let Some(paint) = Painter::new(b, &world) else { return };
        let mask = brush_of(mask).and_then(|m| Painter::new(m, &world));
        let clip = self.clip();
        let aa = self.aa == 0;
        let mut rows: Vec<(i32, i32, Vec<u8>)> = Vec::new();
        raster::fill(polys, even_odd, aa, clip, |y, x, cov| rows.push((y, x, cov.to_vec())));
        for (y, x, cov) in rows {
            self.blend(y, x, &cov, |x| {
                let c = paint.colour(x, y);
                match &mask {
                    Some(m) => {
                        let a = m.colour(x, y)[3];
                        core::array::from_fn(|i| c[i] * a / 255)
                    }
                    None => c,
                }
            });
        }
    }

    fn fill_figs(&mut self, figs: &[Fig], even_odd: bool, brush: u64, mask: u64) {
        self.fill(&fill_polys(figs, DRAW_TOLERANCE), even_odd, brush, mask);
    }

    fn stroke_figs(&mut self, figs: &[Fig], brush: u64, width: f32, style: u64) {
        let s = raster_stroke(width * self.world().scale(), stroke_style_of(style));
        self.fill(&stroke_polys(figs, &s, DRAW_TOLERANCE), false, brush, 0);
    }

    /// Shows the pixels of a window target in its client area.
    fn present(&self) {
        let Surface::Window { hwnd, pixels } = &self.surface else { return };
        let mut px: Vec<u32> = pixels.iter().map(|p| p & 0x00ff_ffff).collect();
        let dc = gdi::new_dc(gdi::Target::Window { hwnd: *hwnd, whole: false });
        if let Some(target) = gdi::dc(dc) {
            let (w, h) = (self.width as i32, self.height as i32);
            // SAFETY: `px` holds width * height pixels and outlives the call.
            let src = unsafe { gdi::Pixels::new(px.as_mut_ptr(), w, h, w as isize) };
            gdi::draw_bits(target, 0, 0, w, h, &src, 0, 0, w, h, gdi::SRCCOPY);
        }
        gdi::delete(dc);
        user::flush();
    }
}

impl Com for Target {
    const VTABLES: [*const (); 4] = [
        &TARGET_VTABLE as *const VTable<60> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_RENDER_TARGET, IID_RESOURCE, IID_HWND_RENDER_TARGET].contains(iid).then_some(0)
    }
}

/// The vtable of every render target: `ID2D1RenderTarget`, then the three
/// methods of `ID2D1HwndRenderTarget`. A DXGI surface target answers
/// `QueryInterface` for the window interface too, whose methods then
/// describe a target without a window.
static TARGET_VTABLE: VTable<60> = VTable([
    query::<Target, 0> as *const (),
    dxgi::add_ref::<Target, 0> as *const (),
    release::<Target, 0> as *const (),
    get_factory as *const (),
    rt_create_bitmap as *const (),
    missing!("ID2D1RenderTarget::CreateBitmapFromWicBitmap"),
    missing!("ID2D1RenderTarget::CreateSharedBitmap"),
    missing!("ID2D1RenderTarget::CreateBitmapBrush"),
    rt_solid_brush as *const (),
    rt_stops as *const (),
    rt_linear_brush as *const (),
    rt_radial_brush as *const (),
    missing!("ID2D1RenderTarget::CreateCompatibleRenderTarget"),
    missing!("ID2D1RenderTarget::CreateLayer"),
    missing!("ID2D1RenderTarget::CreateMesh"),
    rt_draw_line as *const (),
    winrun_d2d_draw_rectangle as *const (),
    rt_fill_rectangle as *const (),
    winrun_d2d_draw_rounded as *const (),
    rt_fill_rounded as *const (),
    winrun_d2d_draw_ellipse as *const (),
    rt_fill_ellipse as *const (),
    winrun_d2d_draw_geometry as *const (),
    rt_fill_geometry as *const (),
    missing!("ID2D1RenderTarget::FillMesh"),
    missing!("ID2D1RenderTarget::FillOpacityMask"),
    winrun_d2d_draw_bitmap as *const (),
    rt_draw_text as *const (),
    rt_draw_text_layout as *const (),
    rt_draw_glyph_run as *const (),
    rt_set_transform as *const (),
    rt_get_transform as *const (),
    rt_set_aa as *const (),
    rt_get_aa as *const (),
    rt_set_text_aa as *const (),
    rt_get_text_aa as *const (),
    rt_set_text_params as *const (),
    rt_get_text_params as *const (),
    rt_set_tags as *const (),
    rt_get_tags as *const (),
    missing!("ID2D1RenderTarget::PushLayer"),
    missing!("ID2D1RenderTarget::PopLayer"),
    rt_flush as *const (),
    missing!("ID2D1RenderTarget::SaveDrawingState"),
    missing!("ID2D1RenderTarget::RestoreDrawingState"),
    rt_push_clip as *const (),
    rt_pop_clip as *const (),
    rt_clear as *const (),
    rt_begin as *const (),
    rt_end as *const (),
    rt_pixel_format as *const (),
    winrun_d2d_set_dpi as *const (),
    rt_get_dpi as *const (),
    rt_size as *const (),
    rt_pixel_size as *const (),
    rt_max_bitmap as *const (),
    rt_supported as *const (),
    hw_state as *const (),
    hw_resize as *const (),
    hw_hwnd as *const (),
]);

fn target(this: u64) -> &'static mut Target {
    data::<Target, 0>(this)
}

// ---- Text ------------------------------------------------------------------------

/// `D2D1_DRAW_TEXT_OPTIONS_CLIP`.
const TEXT_CLIP: u32 = 2;
/// `D2D1_TEXT_ANTIALIAS_MODE_ALIASED`.
const TEXT_ALIASED: u32 = 3;
/// `DWRITE_FONT_SIMULATIONS_OBLIQUE`.
const SIM_OBLIQUE: u32 = 2;

fn round_i(v: f32) -> i32 {
    raster::floor(v + 0.5)
}

impl Target {
    /// Draws glyph runs (positions in DIPs) with `brush`, or with a run's
    /// drawing effect when that is a brush. Each glyph is the bitmap of
    /// the bundled face nearest the run's size in device pixels, placed at
    /// the run's pen positions.
    fn draw_runs(&mut self, runs: &[Run], brush: u64) {
        if !self.drawing {
            self.fail(D2DERR_WRONG_STATE);
            return;
        }
        let world = self.world();
        let clip = self.clip();
        let aliased = self.text_aa == TEXT_ALIASED;
        let scale = raster::sqrt(world.0[2] * world.0[2] + world.0[3] * world.0[3]);
        for r in runs {
            let b = if brush_of(r.effect).is_some() { r.effect } else { brush };
            let Some(paint) = brush_of(b).and_then(|x| Painter::new(x, &world)) else { continue };
            let info = font_info(r.font);
            let f =
                gdi::face(gdi::match_face(-round_i(r.size * scale), info.weight, info.family == 1));
            let mut pen = r.x;
            for (c, adv) in r.chars.iter().zip(&r.advances) {
                if let Some(g) = f.glyph(*c).filter(|g| g.width > 0) {
                    let (dx, dy) = world.apply((pen, r.y));
                    let (gx, gy) = (round_i(dx) + g.left, round_i(dy) - g.top);
                    for row in 0..g.height {
                        let y = gy + row;
                        if y < clip.1 || y >= clip.3 {
                            continue;
                        }
                        let shear = if r.sims & SIM_OBLIQUE != 0 {
                            round_i((g.top - row) as f32 * 0.2)
                        } else {
                            0
                        };
                        let x0 = gx + shear;
                        let a = (clip.0 - x0).clamp(0, g.width);
                        let e = (clip.2 - x0).clamp(a, g.width);
                        if a >= e {
                            continue;
                        }
                        let line =
                            &g.alpha[(row * g.width) as usize..((row + 1) * g.width) as usize];
                        let cov: Vec<u8> = line[a as usize..e as usize]
                            .iter()
                            .map(|&v| if aliased { if v >= 128 { 255 } else { 0 } } else { v })
                            .collect();
                        self.blend(y, x0 + a, &cov, |x| paint.colour(x, y));
                    }
                }
                pen += adv;
            }
            let (under, strike, thick) = r.decorations();
            for (on, offset) in [(r.underline, under), (r.strike, strike)] {
                if on {
                    let (x0, x1, y0) = (r.x, r.x + r.width(), r.y + offset);
                    let quad = [(x0, y0), (x1, y0), (x1, y0 + thick), (x0, y0 + thick)];
                    let poly: Vec<Pt> = quad.iter().map(|p| world.apply(*p)).collect();
                    self.fill(&[poly], false, b, 0);
                }
            }
        }
    }

    /// Runs `f` with the target clipped to `rect` (DIPs) if `on`.
    fn clipped(&mut self, on: bool, [l, t, r, b]: [f32; 4], f: impl FnOnce(&mut Target)) {
        if on {
            let w = self.world();
            let pts = [(l, t), (r, t), (r, b), (l, b)].map(|p| w.apply(p));
            let [x0, y0, x1, y1] = bounds(&[pts.to_vec()]);
            self.clips.push((round_i(x0), round_i(y0), round_i(x1), round_i(y1)));
        }
        f(self);
        if on {
            self.clips.pop();
        }
    }
}

/// `DrawText(string, length, format, layoutRect, brush, options,
/// measuringMode)`: lays the text out in the rectangle and draws it.
extern "win64" fn rt_draw_text(
    this: u64,
    text: *const u16,
    len: u32,
    format: u64,
    rect: u64,
    brush: u64,
    options: u32,
    _mode: u32,
) {
    if rect == 0 || format == 0 || (text.is_null() && len != 0) {
        return;
    }
    let units: &[u16] = if len == 0 {
        &[]
    } else {
        // SAFETY: the program passed `len` UTF-16 units.
        unsafe { core::slice::from_raw_parts(text, len as usize) }
    };
    let [l, t, r, b] = floats::<4>(rect);
    guarded(|| {
        let Ok(layout) = dwlayout::new_layout(units, format, (r - l).max(0.0), (b - t).max(0.0))
        else {
            return;
        };
        let runs = dwlayout::runs(layout, l, t);
        release::<dwlayout::TextLayout, 0>(layout);
        target(this)
            .clipped(options & TEXT_CLIP != 0, [l, t, r, b], |tg| tg.draw_runs(&runs, brush));
    })
}

/// `DrawTextLayout(origin, layout, brush, options)`.
extern "win64" fn rt_draw_text_layout(
    this: u64,
    origin: u64,
    layout: u64,
    brush: u64,
    options: u32,
) {
    if !dwlayout::is_layout(layout) {
        return;
    }
    let (x, y) = point(origin);
    guarded(|| {
        let runs = dwlayout::runs(layout, x, y);
        let (w, h) = dwlayout::max_size(layout);
        target(this).clipped(options & TEXT_CLIP != 0, [x, y, x + w, y + h], |tg| {
            tg.draw_runs(&runs, brush)
        });
    })
}

/// `DrawGlyphRun(baselineOrigin, glyphRun, brush, measuringMode)`.
extern "win64" fn rt_draw_glyph_run(this: u64, origin: u64, run: u64, brush: u64, _mode: u32) {
    if run == 0 {
        return;
    }
    let (x, y) = point(origin);
    guarded(|| {
        let Some(face) = dwrite::face_of(dxgi::rd64(run, 0)) else { return };
        let size = f32::from_bits(dxgi::rd32(run, 8));
        let count = dxgi::rd32(run, 12) as u64;
        let (indices, advances) = (dxgi::rd64(run, 16), dxgi::rd64(run, 24));
        let f = gdi::face(font_info(face.font).face);
        let mut chars = Vec::new();
        let mut advs = Vec::new();
        for i in 0..count {
            // SAFETY: the run has `count` glyph indices.
            let g = unsafe { *((indices + 2 * i) as *const u16) } as usize;
            let c = g
                .checked_sub(1)
                .and_then(|k| f.code_point_at(k))
                .and_then(char::from_u32)
                .unwrap_or('\u{fffd}');
            let adv = if advances != 0 {
                f32::from_bits(dxgi::rd32(advances, 4 * i))
            } else {
                f.glyph(c).map_or(0.0, |gl| gl.advance as f32 / 64.0 * size / f.size as f32)
            };
            chars.push(c);
            advs.push(adv);
        }
        let r = Run {
            font: face.font,
            sims: face.sims,
            size,
            x,
            y,
            chars,
            advances: advs,
            pos: 0,
            units: Vec::new(),
            map: Vec::new(),
            effect: 0,
            underline: false,
            strike: false,
            line_height: 0.0,
        };
        target(this).draw_runs(&[r], brush);
    })
}

fn new_brush<T: Com>(wrap: impl FnOnce(Brush) -> T, b: Brush, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, make(wrap(b)));
    S_OK
}

extern "win64" fn rt_solid_brush(_this: u64, colour: u64, props: u64, out: *mut u64) -> HRESULT {
    if colour == 0 {
        return E_INVALIDARG;
    }
    let (opacity, transform) = brush_props(props);
    let b = Brush { opacity, transform, paint: Paint::Solid(floats::<4>(colour)), stops: 0 };
    guarded(|| new_brush(SolidBrush, b, out))
}

/// `CreateGradientStopCollection(stops, count, gamma, extend, out)`.
extern "win64" fn rt_stops(
    _this: u64,
    stops: u64,
    count: u32,
    gamma: u32,
    extend: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if (stops == 0 && count != 0) || gamma > 1 || extend > 2 {
        return E_INVALIDARG;
    }
    let mut list: Vec<(f32, [f32; 4])> = (0..count as u64)
        .map(|i| (rf(stops, 5 * i), core::array::from_fn(|k| rf(stops, 5 * i + 1 + k as u64))))
        .collect();
    list.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
    guarded(|| put(out, make(Stops { stops: list, gamma, extend })));
    S_OK
}

fn gradient(stops: u64, out: *mut u64) -> Result<(), HRESULT> {
    if out.is_null() {
        return Err(E_POINTER);
    }
    if stops_of(stops).is_none() {
        return Err(E_INVALIDARG);
    }
    com::add_ref(stops);
    Ok(())
}

extern "win64" fn rt_linear_brush(
    _this: u64,
    lp: u64,
    props: u64,
    stops: u64,
    out: *mut u64,
) -> HRESULT {
    if lp == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        if let Err(e) = gradient(stops, out) {
            return e;
        }
        let (opacity, transform) = brush_props(props);
        let paint = Paint::Linear((rf(lp, 0), rf(lp, 1)), (rf(lp, 2), rf(lp, 3)));
        new_brush(LinearBrush, Brush { opacity, transform, paint, stops }, out)
    })
}

extern "win64" fn rt_radial_brush(
    _this: u64,
    rp: u64,
    props: u64,
    stops: u64,
    out: *mut u64,
) -> HRESULT {
    if rp == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        if let Err(e) = gradient(stops, out) {
            return e;
        }
        let (opacity, transform) = brush_props(props);
        let [cx, cy, ox, oy, rx, ry] = floats::<6>(rp);
        let paint = Paint::Radial((cx, cy), (ox, oy), rx, ry);
        new_brush(RadialBrush, Brush { opacity, transform, paint, stops }, out)
    })
}

/// `DrawLine(p0, p1, brush, width, style)`.
extern "win64" fn rt_draw_line(this: u64, p0: u64, p1: u64, brush: u64, width: u32, style: u64) {
    guarded(|| {
        let t = target(this);
        let m = t.world();
        let f = Fig {
            start: m.apply(point(p0)),
            segs: vec![Seg::Line(m.apply(point(p1)))],
            closed: false,
            filled: false,
        };
        t.stroke_figs(&[f], brush, f32::from_bits(width), style);
    })
}

fn draw_shape(this: u64, fig: Fig, brush: u64, width: u32, style: u64) {
    guarded(|| {
        let t = target(this);
        let f = transform_fig(&fig, &t.world());
        t.stroke_figs(&[f], brush, f32::from_bits(width), style);
    })
}

fn fill_shape(this: u64, fig: Fig, brush: u64) {
    guarded(|| {
        let t = target(this);
        let f = transform_fig(&fig, &t.world());
        t.fill_figs(&[f], false, brush, 0);
    })
}

extern "win64" fn rt_draw_rectangle(this: u64, r: u64, brush: u64, width: u32, style: u64) {
    if r != 0 {
        draw_shape(this, rect_fig(floats::<4>(r)), brush, width, style);
    }
}

extern "win64" fn rt_fill_rectangle(this: u64, r: u64, brush: u64) {
    if r != 0 {
        fill_shape(this, rect_fig(floats::<4>(r)), brush);
    }
}

extern "win64" fn rt_draw_rounded(this: u64, r: u64, brush: u64, width: u32, style: u64) {
    if r != 0 {
        draw_shape(this, rounded_fig(floats::<6>(r)), brush, width, style);
    }
}

extern "win64" fn rt_fill_rounded(this: u64, r: u64, brush: u64) {
    if r != 0 {
        fill_shape(this, rounded_fig(floats::<6>(r)), brush);
    }
}

fn ellipse_at(e: u64) -> Fig {
    let [cx, cy, rx, ry] = floats::<4>(e);
    ellipse_fig(cx, cy, rx, ry)
}

extern "win64" fn rt_draw_ellipse(this: u64, e: u64, brush: u64, width: u32, style: u64) {
    if e != 0 {
        draw_shape(this, ellipse_at(e), brush, width, style);
    }
}

extern "win64" fn rt_fill_ellipse(this: u64, e: u64, brush: u64) {
    if e != 0 {
        fill_shape(this, ellipse_at(e), brush);
    }
}

extern "win64" fn rt_draw_geometry(this: u64, g: u64, brush: u64, width: u32, style: u64) {
    guarded(|| {
        let Some(geom) = geometry_of(g) else { return };
        let t = target(this);
        let (figs, _) = figures(geom, &t.world());
        t.stroke_figs(&figs, brush, f32::from_bits(width), style);
    })
}

extern "win64" fn rt_fill_geometry(this: u64, g: u64, brush: u64, mask: u64) {
    guarded(|| {
        let Some(geom) = geometry_of(g) else { return };
        let t = target(this);
        let (figs, even_odd) = figures(geom, &t.world());
        t.fill_figs(&figs, even_odd, brush, mask);
    })
}

extern "win64" fn rt_set_transform(this: u64, m: u64) {
    if m != 0 {
        guarded(|| target(this).transform = matrix_at(m));
    }
}

extern "win64" fn rt_get_transform(this: u64, out: u64) {
    if out != 0 {
        guarded(|| write_floats(out, &target(this).transform.0));
    }
}

extern "win64" fn rt_set_aa(this: u64, mode: u32) {
    guarded(|| target(this).aa = mode.min(1));
}

extern "win64" fn rt_get_aa(this: u64) -> u32 {
    guarded(|| target(this).aa)
}

extern "win64" fn rt_set_text_aa(this: u64, mode: u32) {
    guarded(|| target(this).text_aa = mode.min(3));
}

extern "win64" fn rt_get_text_aa(this: u64) -> u32 {
    guarded(|| target(this).text_aa)
}

/// The text rendering parameters are kept for `GetTextRenderingParams`
/// (text arrives with DirectWrite).
extern "win64" fn rt_set_text_params(this: u64, params: u64) {
    guarded(|| {
        if params != 0 {
            com::add_ref(params);
        }
        let t = target(this);
        let old = core::mem::replace(&mut t.text_params, params);
        if old != 0 {
            com::release(old);
        }
    })
}

extern "win64" fn rt_get_text_params(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let p = target(this).text_params;
        if p != 0 {
            com::add_ref(p);
        }
        put(out, p);
    })
}

extern "win64" fn rt_set_tags(this: u64, a: u64, b: u64) {
    guarded(|| target(this).tags = (a, b));
}

extern "win64" fn rt_get_tags(this: u64, a: *mut u64, b: *mut u64) {
    guarded(|| {
        let (x, y) = target(this).tags;
        if !a.is_null() {
            put(a, x);
        }
        if !b.is_null() {
            put(b, y);
        }
    })
}

/// Writes the first error and its tags; reports whether there was one.
fn take_error(t: &mut Target, tag1: *mut u64, tag2: *mut u64) -> HRESULT {
    let (hr, tags) = t.error.take().unwrap_or((S_OK, (0, 0)));
    if !tag1.is_null() {
        put(tag1, tags.0);
    }
    if !tag2.is_null() {
        put(tag2, tags.1);
    }
    hr
}

extern "win64" fn rt_flush(this: u64, tag1: *mut u64, tag2: *mut u64) -> HRESULT {
    guarded(|| {
        let t = target(this);
        if t.drawing {
            t.present();
        }
        take_error(t, tag1, tag2)
    })
}

/// `PushAxisAlignedClip(rect, mode)`: the rectangle's bounds after the
/// world transform, rounded to whole pixels.
extern "win64" fn rt_push_clip(this: u64, r: u64, _mode: u32) {
    if r == 0 {
        return;
    }
    guarded(|| {
        let t = target(this);
        if !t.drawing {
            t.fail(D2DERR_WRONG_STATE);
            return;
        }
        let f = transform_fig(&rect_fig(floats::<4>(r)), &t.world());
        let b = bounds(&[flatten(&f, DRAW_TOLERANCE).pts]);
        let round = |v: f32| floor(v + 0.5);
        t.clips.push((round(b[0]), round(b[1]), round(b[2]), round(b[3])));
    })
}

extern "win64" fn rt_pop_clip(this: u64) {
    guarded(|| {
        let t = target(this);
        if t.clips.pop().is_none() {
            t.fail(D2DERR_POP_CALL_DID_NOT_MATCH_PUSH);
        }
    })
}

/// `Clear(colour)`: every pixel inside the clip becomes the colour (a
/// null colour is transparent black).
extern "win64" fn rt_clear(this: u64, colour: u64) {
    guarded(|| {
        let t = target(this);
        if !t.drawing {
            t.fail(D2DERR_WRONG_STATE);
            return;
        }
        let c = if colour == 0 { [0.0; 4] } else { floats::<4>(colour) };
        let mut c = premultiply(c);
        if t.alpha == ALPHA_IGNORE {
            c[3] = 1.0;
        }
        let [r, g, b, a] = c.map(|v| channel(v) as u8);
        let (x0, y0, x1, y1) = t.clip();
        let (base, pitch, rgba) = t.pixels();
        let px = if rgba { [r, g, b, a] } else { [b, g, r, a] };
        for y in y0.max(0)..y1 {
            for x in x0.max(0)..x1 {
                // SAFETY: (x, y) is inside the target, 4 bytes a pixel.
                unsafe {
                    (base.add(y as usize * pitch + 4 * x as usize) as *mut [u8; 4]).write(px)
                };
            }
        }
    })
}

extern "win64" fn rt_begin(this: u64) {
    guarded(|| {
        let t = target(this);
        if t.drawing {
            t.fail(D2DERR_WRONG_STATE);
        }
        t.drawing = true;
    })
}

extern "win64" fn rt_end(this: u64, tag1: *mut u64, tag2: *mut u64) -> HRESULT {
    guarded(|| {
        let t = target(this);
        if !t.drawing {
            return D2DERR_WRONG_STATE;
        }
        if !t.clips.is_empty() {
            t.clips.clear();
            t.fail(D2DERR_PUSH_POP_UNBALANCED);
        }
        t.drawing = false;
        t.present();
        take_error(t, tag1, tag2)
    })
}

extern "win64" fn rt_pixel_format(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let t = target(this);
        wu(ret, 0, t.format);
        wu(ret, 1, t.alpha);
    });
    ret
}

extern "win64" fn rt_set_dpi(this: u64, x: u32, y: u32) {
    let (x, y) = (f32::from_bits(x), f32::from_bits(y));
    guarded(|| {
        let t = target(this);
        t.dpi = if x == 0.0 && y == 0.0 {
            (96.0, 96.0)
        } else if x > 0.0 && y > 0.0 {
            (x, y)
        } else {
            return;
        };
    })
}

extern "win64" fn rt_get_dpi(this: u64, x: *mut u32, y: *mut u32) {
    guarded(|| {
        let (dx, dy) = target(this).dpi;
        put_float(x, dx);
        put_float(y, dy);
    })
}

/// `GetSize(ret)`: the size in device-independent pixels.
extern "win64" fn rt_size(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let t = target(this);
        write_floats(ret, &[t.width as f32 * 96.0 / t.dpi.0, t.height as f32 * 96.0 / t.dpi.1]);
    });
    ret
}

extern "win64" fn rt_pixel_size(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let t = target(this);
        wu(ret, 0, t.width);
        wu(ret, 1, t.height);
    });
    ret
}

extern "win64" fn rt_max_bitmap(_this: u64) -> u32 {
    16384
}

/// `IsSupported(props)`: software targets of the formats FoddiOS draws.
extern "win64" fn rt_supported(this: u64, props: u64) -> u32 {
    let Ok(p) = target_props(props) else { return 0 };
    if props != 0 && ru(props, 0) == 2 {
        // D2D1_RENDER_TARGET_TYPE_HARDWARE: there is no GPU.
        return 0;
    }
    guarded(|| {
        let t = target(this);
        (p.format == 0 || p.format == t.format) && (p.alpha == 0 || p.alpha == t.alpha)
    }) as u32
}

/// `CheckWindowState()`: FoddiOS draws windows that are covered too.
extern "win64" fn hw_state(_this: u64) -> u32 {
    0
}

/// `Resize(D2D1_SIZE_U*)`: new pixels of the size (cleared).
extern "win64" fn hw_resize(this: u64, size: u64) -> HRESULT {
    if size == 0 {
        return E_INVALIDARG;
    }
    let (w, h) = (ru(size, 0).max(1), ru(size, 1).max(1));
    guarded(|| {
        let t = target(this);
        let Surface::Window { pixels, .. } = &mut t.surface else { return D2DERR_WRONG_STATE };
        *pixels = vec![0; (w * h) as usize];
        t.width = w;
        t.height = h;
        S_OK
    })
}

extern "win64" fn hw_hwnd(this: u64) -> u64 {
    guarded(|| match target(this).surface {
        Surface::Window { hwnd, .. } => hwnd,
        Surface::Texture(_) => 0,
    })
}

// ---- Bitmaps ---------------------------------------------------------------------

pub struct Bitmap {
    width: u32,
    height: u32,
    format: u32,
    alpha: u32,
    dpi: (f32, f32),
    /// Premultiplied pixels, blue first (B8G8R8A8).
    pixels: Vec<[u8; 4]>,
}

impl Com for Bitmap {
    const VTABLES: [*const (); 4] = [
        &BITMAP_VTABLE as *const VTable<11> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_BITMAP, IID_IMAGE, IID_RESOURCE].contains(iid).then_some(0)
    }
}

static BITMAP_VTABLE: VTable<11> = VTable([
    query::<Bitmap, 0> as *const (),
    dxgi::add_ref::<Bitmap, 0> as *const (),
    release::<Bitmap, 0> as *const (),
    get_factory as *const (),
    bm_size as *const (),
    bm_pixel_size as *const (),
    bm_pixel_format as *const (),
    bm_dpi as *const (),
    missing!("ID2D1Bitmap::CopyFromBitmap"),
    missing!("ID2D1Bitmap::CopyFromRenderTarget"),
    bm_copy_from_memory as *const (),
]);

fn bitmap_of(p: u64) -> Option<&'static mut Bitmap> {
    // SAFETY: an interface pointer: its first word is its vtable.
    (p != 0 && unsafe { *(p as *const *const ()) } == Bitmap::VTABLES[0])
        .then(|| data::<Bitmap, 0>(p))
}

fn bitmap(this: u64) -> &'static mut Bitmap {
    data::<Bitmap, 0>(this)
}

/// Copies rows of 32-bit pixels into the bitmap at (x, y).
fn copy_in(b: &mut Bitmap, x: u32, y: u32, w: u32, h: u32, src: u64, pitch: u32) {
    let rgba = !dxgi::is_bgra(b.format);
    for row in 0..h {
        for col in 0..w {
            let at = src + row as u64 * pitch as u64 + 4 * col as u64;
            // SAFETY: the program passed `h` rows of `pitch` bytes.
            let p = unsafe { (at as *const [u8; 4]).read_unaligned() };
            let p = if rgba { [p[2], p[1], p[0], p[3]] } else { p };
            let p = if b.alpha == ALPHA_IGNORE { [p[0], p[1], p[2], 255] } else { p };
            b.pixels[((y + row) * b.width + x + col) as usize] = p;
        }
    }
}

/// `CreateBitmap(D2D1_SIZE_U size, src, pitch, props, out)`: the size
/// arrives by value (8 bytes).
extern "win64" fn rt_create_bitmap(
    this: u64,
    size: u64,
    src: u64,
    pitch: u32,
    props: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if props == 0 {
        return E_INVALIDARG;
    }
    let (w, h) = (size as u32, (size >> 32) as u32);
    if w == 0 || h == 0 || w > 16384 || h > 16384 {
        return E_INVALIDARG;
    }
    let (format, alpha) = (ru(props, 0), ru(props, 1));
    let (dx, dy) = (rf(props, 2), rf(props, 3));
    guarded(|| {
        let t = target(this);
        let format = if format == 0 { t.format } else { format };
        let alpha = if alpha == ALPHA_UNKNOWN { ALPHA_PREMULTIPLIED } else { alpha };
        if !matches!(format, 28 | 87) || alpha == ALPHA_STRAIGHT || alpha > ALPHA_IGNORE {
            return D2DERR_UNSUPPORTED_PIXEL_FORMAT;
        }
        let dpi = if dx == 0.0 && dy == 0.0 { t.dpi } else { (dx, dy) };
        let mut b = Bitmap {
            width: w,
            height: h,
            format,
            alpha,
            dpi,
            pixels: vec![[0; 4]; (w * h) as usize],
        };
        if src != 0 {
            copy_in(&mut b, 0, 0, w, h, src, pitch);
        }
        put(out, make(b));
        S_OK
    })
}

extern "win64" fn bm_size(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let b = bitmap(this);
        write_floats(ret, &[b.width as f32 * 96.0 / b.dpi.0, b.height as f32 * 96.0 / b.dpi.1]);
    });
    ret
}

extern "win64" fn bm_pixel_size(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let b = bitmap(this);
        wu(ret, 0, b.width);
        wu(ret, 1, b.height);
    });
    ret
}

extern "win64" fn bm_pixel_format(this: u64, ret: u64) -> u64 {
    guarded(|| {
        let b = bitmap(this);
        wu(ret, 0, b.format);
        wu(ret, 1, b.alpha);
    });
    ret
}

extern "win64" fn bm_dpi(this: u64, x: *mut u32, y: *mut u32) {
    guarded(|| {
        let (dx, dy) = bitmap(this).dpi;
        put_float(x, dx);
        put_float(y, dy);
    })
}

/// `CopyFromMemory(dstRect, src, pitch)`: a null rectangle is the whole
/// bitmap.
extern "win64" fn bm_copy_from_memory(this: u64, rect: u64, src: u64, pitch: u32) -> HRESULT {
    if src == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let b = bitmap(this);
        let (x0, y0, x1, y1) = if rect == 0 {
            (0, 0, b.width, b.height)
        } else {
            (ru(rect, 0), ru(rect, 1), ru(rect, 2), ru(rect, 3))
        };
        if x0 >= x1 || y0 >= y1 || x1 > b.width || y1 > b.height {
            return E_INVALIDARG;
        }
        copy_in(b, x0, y0, x1 - x0, y1 - y0, src, pitch);
        S_OK
    })
}

/// `DrawBitmap(bitmap, dest, opacity, interpolation, source)`: each pixel
/// of the destination takes the bitmap's colour at the matching point of
/// the source rectangle, the nearest texel (0) or the bilinear blend of
/// four (1).
extern "win64" fn rt_draw_bitmap(
    this: u64,
    bm: u64,
    dest: u64,
    opacity: u32,
    interpolation: u32,
    source: u64,
) {
    let opacity = f32::from_bits(opacity).clamp(0.0, 1.0);
    guarded(|| {
        let Some(b) = bitmap_of(bm) else { return };
        let t = target(this);
        if !t.drawing {
            t.fail(D2DERR_WRONG_STATE);
            return;
        }
        let size = (b.width as f32 * 96.0 / b.dpi.0, b.height as f32 * 96.0 / b.dpi.1);
        let d = if dest == 0 { [0.0, 0.0, size.0, size.1] } else { floats::<4>(dest) };
        let s = if source == 0 { [0.0, 0.0, size.0, size.1] } else { floats::<4>(source) };
        if d[2] == d[0] || d[3] == d[1] {
            return;
        }
        // Destination (DIPs) to bitmap texels.
        let (kx, ky) = (b.width as f32 / size.0, b.height as f32 / size.1);
        let to_src = Matrix([
            (s[2] - s[0]) / (d[2] - d[0]) * kx,
            0.0,
            0.0,
            (s[3] - s[1]) / (d[3] - d[1]) * ky,
            (s[0] - d[0] * (s[2] - s[0]) / (d[2] - d[0])) * kx,
            (s[1] - d[1] * (s[3] - s[1]) / (d[3] - d[1])) * ky,
        ]);
        let world = t.world();
        let Some(inverse) = world.invert() else { return };
        let inverse = inverse.then(&to_src);
        let f = transform_fig(&rect_fig(d), &world);
        let (sx0, sy0, sx1, sy1) = (s[0] * kx, s[1] * ky, s[2] * kx, s[3] * ky);
        let (w, h) = (b.width as i32, b.height as i32);
        let texel = |x: i32, y: i32| b.pixels[(y.clamp(0, h - 1) * w + x.clamp(0, w - 1)) as usize];
        let sample = |x: i32, y: i32| -> [u32; 4] {
            let (u, v) = inverse.apply((x as f32 + 0.5, y as f32 + 0.5));
            let (u, v) = (u.clamp(sx0.min(sx1), sx0.max(sx1)), v.clamp(sy0.min(sy1), sy0.max(sy1)));
            let bgra: [f32; 4] = if interpolation == 0 {
                texel(floor(u), floor(v)).map(|c| c as f32)
            } else {
                let (fu, fv) = (u - 0.5, v - 0.5);
                let (x0, y0) = (floor(fu), floor(fv));
                let (ax, ay) = (fu - x0 as f32, fv - y0 as f32);
                let (p, q, r, s) =
                    (texel(x0, y0), texel(x0 + 1, y0), texel(x0, y0 + 1), texel(x0 + 1, y0 + 1));
                core::array::from_fn(|i| {
                    let top = p[i] as f32 * (1.0 - ax) + q[i] as f32 * ax;
                    let bottom = r[i] as f32 * (1.0 - ax) + s[i] as f32 * ax;
                    top * (1.0 - ay) + bottom * ay
                })
            };
            let k = |c: f32| (c * opacity + 0.5) as u32;
            [k(bgra[2]), k(bgra[1]), k(bgra[0]), k(bgra[3])]
        };
        let clip = t.clip();
        let mut rows: Vec<(i32, i32, Vec<u8>)> = Vec::new();
        raster::fill(&fill_polys(&[f], DRAW_TOLERANCE), false, t.aa == 0, clip, |y, x, cov| {
            rows.push((y, x, cov.to_vec()))
        });
        for (y, x, cov) in rows {
            t.blend(y, x, &cov, |x| sample(x, y));
        }
    })
}
