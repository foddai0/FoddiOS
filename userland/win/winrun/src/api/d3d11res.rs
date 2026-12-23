//! Direct3D 11 resources and views (ADR-0120, ADR-0089): buffers, 2D
//! textures with mip levels and array slices in the uncompressed and
//! block-compressed formats, and render target, shader resource and
//! depth-stencil views. Written from Microsoft's public documentation of
//! Direct3D 11 and of the DXGI formats.
//!
//! Every resource keeps its contents in memory, laid out as a mapped
//! subresource is: rows of texels (or 4 x 4 blocks), `pitch` bytes apart,
//! subresource after subresource (mip level fastest, then array slice).

#![allow(clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, Guid, HRESULT, S_OK, VTable, guarded};
use super::dxgi::{
    self, Com, DXGI_ERROR_INVALID_CALL, IID_IDXGIDEVICESUBOBJECT, IID_IDXGIOBJECT,
    IID_IDXGIRESOURCE, IID_IDXGISURFACE, IID_IDXGISURFACE1, add_ref, data, get_private, give, make,
    put, query, rd32, release, set_private, set_private_unknown, wr32, wr64, zero,
};
use crate::gdi;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

pub const IID_ID3D11DEVICECHILD: Guid =
    guid(0x1841e5c8, 0x16b0, 0x489b, [0xbc, 0xc8, 0x44, 0xcf, 0xb0, 0xd5, 0xde, 0xae]);
const IID_ID3D11RESOURCE: Guid =
    guid(0xdc8e63f3, 0xd12b, 0x4952, [0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a, 0x86, 0x2d]);
const IID_ID3D11BUFFER: Guid =
    guid(0x48570b85, 0xd1ee, 0x4fcd, [0xa2, 0x50, 0xeb, 0x35, 0x07, 0x22, 0xb0, 0x37]);
const IID_ID3D11TEXTURE2D: Guid =
    guid(0x6f15aaf2, 0xd208, 0x4e89, [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c]);
const IID_ID3D11VIEW: Guid =
    guid(0x839d1216, 0xbb2e, 0x412b, [0xb7, 0xf4, 0xa9, 0xdb, 0xeb, 0xe0, 0x8e, 0xd1]);
const IID_ID3D11RENDERTARGETVIEW: Guid =
    guid(0xdfdba067, 0x0b8d, 0x4865, [0x87, 0x5b, 0xd7, 0xb4, 0x51, 0x6c, 0xc1, 0x64]);
const IID_ID3D11SHADERRESOURCEVIEW: Guid =
    guid(0xb0e06fe0, 0x8192, 0x4e1a, [0xb1, 0xca, 0x36, 0xd7, 0x41, 0x47, 0x10, 0xb2]);
const IID_ID3D11DEPTHSTENCILVIEW: Guid =
    guid(0x9fdac92a, 0x1876, 0x48c3, [0xaf, 0xad, 0x25, 0xb9, 0x4f, 0x84, 0xa9, 0xb6]);

pub const USAGE_DEFAULT: u32 = 0;
pub const USAGE_IMMUTABLE: u32 = 1;
pub const USAGE_DYNAMIC: u32 = 2;
pub const USAGE_STAGING: u32 = 3;
pub const BIND_SHADER_RESOURCE: u32 = 0x8;
pub const BIND_RENDER_TARGET: u32 = 0x20;
pub const BIND_DEPTH_STENCIL: u32 = 0x40;
pub const CPU_ACCESS_WRITE: u32 = 0x1_0000;
pub const CPU_ACCESS_READ: u32 = 0x2_0000;
pub const MISC_GDI_COMPATIBLE: u32 = 0x200;
const RESOURCE_DIMENSION_BUFFER: u32 = 1;
const RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;

/// Bytes all resources hold (`QueryVideoMemoryInfo`).
static MEMORY: AtomicU64 = AtomicU64::new(0);

pub fn memory_used() -> u64 {
    MEMORY.load(Ordering::Relaxed)
}

// ---- Formats -------------------------------------------------------------------------

/// How a format is stored.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Fmt {
    /// 1 for texels, 4 for 4 x 4 blocks.
    pub block: u32,
    /// Bytes per texel or per block.
    pub bytes: u32,
}

/// The storage of a DXGI format, or None for formats FoddiOS does not
/// store (video and planar formats).
pub fn format(f: u32) -> Option<Fmt> {
    let t = |bytes| Some(Fmt { block: 1, bytes });
    let b = |bytes| Some(Fmt { block: 4, bytes });
    match f {
        1..=4 => t(16),
        5..=8 => t(12),
        9..=22 => t(8),
        23..=47 => t(4),
        48..=59 => t(2),
        60..=65 => t(1),
        67..=69 => t(4),
        70..=72 | 79..=81 => b(8),
        73..=78 | 82..=84 | 94..=99 => b(16),
        85 | 86 | 115 => t(2),
        87..=93 => t(4),
        _ => None,
    }
}

pub fn is_block(f: u32) -> bool {
    format(f).is_some_and(|x| x.block == 4)
}

pub fn is_depth(f: u32) -> bool {
    matches!(f, 20 | 40 | 45 | 55)
}

/// The typeless group of a format (formats of one group can view each
/// other's resources).
fn family(f: u32) -> u32 {
    match f {
        1..=4 => 1,
        5..=8 => 5,
        9..=14 => 9,
        15..=18 => 15,
        19..=22 => 19,
        23..=25 => 23,
        27..=32 => 27,
        33..=38 => 33,
        39..=43 => 39,
        44..=47 => 44,
        48..=52 => 48,
        53..=59 => 53,
        60..=64 => 60,
        70..=72 => 70,
        73..=75 => 73,
        76..=78 => 76,
        79..=81 => 79,
        82..=84 => 82,
        87 | 90 | 91 => 90,
        88 | 92 | 93 => 92,
        94..=96 => 94,
        97..=99 => 97,
        _ => f,
    }
}

fn is_typeless(f: u32) -> bool {
    matches!(
        f,
        1 | 5
            | 9
            | 15
            | 19
            | 23
            | 27
            | 33
            | 39
            | 44
            | 48
            | 53
            | 60
            | 70
            | 73
            | 76
            | 79
            | 82
            | 90
            | 92
            | 94
            | 97
    )
}

/// Whether a view of format `view` may be made of a resource of format
/// `resource`.
pub fn compatible(resource: u32, view: u32) -> bool {
    if view == resource {
        return !is_typeless(view);
    }
    let depth_family = |f| match f {
        40 | 41 => 39,
        45..=47 => 44,
        55 | 56 => 53,
        20 => 19,
        f => family(f),
    };
    is_typeless(resource) && !is_typeless(view) && depth_family(view) == depth_family(resource)
}

/// `CheckFormatSupport`'s answer.
pub fn support(f: u32) -> u32 {
    const BUFFER: u32 = 0x1;
    const TEXTURE2D: u32 = 0x20;
    const MIP: u32 = 0x1000;
    const RENDER_TARGET: u32 = 0x4000;
    const DEPTH_STENCIL: u32 = 0x1_0000;
    const CPU_LOCKABLE: u32 = 0x2_0000;
    const DISPLAY: u32 = 0x8_0000;
    let Some(x) = format(f) else { return 0 };
    let mut s = TEXTURE2D | MIP | CPU_LOCKABLE;
    if x.block == 1 && !is_depth(f) {
        s |= BUFFER;
    }
    if colour_clear(f).is_some() {
        s |= RENDER_TARGET;
    }
    if is_depth(f) {
        s |= DEPTH_STENCIL;
    }
    if matches!(f, 28 | 29 | 87 | 91) {
        s |= DISPLAY;
    }
    s
}

// ---- Colours -------------------------------------------------------------------------

/// A float channel as 0..255 (rounded, clamped).
pub fn unorm8(v: f32) -> u32 {
    unorm(v, 255)
}

fn unorm(v: f32, max: u32) -> u32 {
    if v.is_nan() || v <= 0.0 {
        0
    } else if v >= 1.0 {
        max
    } else {
        (v * max as f32 + 0.5) as u32
    }
}

/// A linear channel encoded for an sRGB format.
fn srgb8(v: f32) -> u32 {
    let v = v as f64;
    let e = if v.is_nan() || v <= 0.0 {
        0.0
    } else if v >= 1.0 {
        1.0
    } else if v <= 0.003_130_8 {
        v * 12.92
    } else {
        1.055 * foddi_math::pow(v, 1.0 / 2.4) - 0.055
    };
    unorm8(e as f32)
}

/// A depth in [0, 1] as a 24-bit unsigned normalized value. Worked out in
/// double precision: in single precision `1.0 * 16777215.0 + 0.5` rounds up
/// to 2^24, which would wrap to 0.
pub fn unorm24(d: f32) -> u32 {
    ((d as f64 * 16_777_215.0 + 0.5) as u32).min(0xff_ffff)
}

/// A depth in [0, 1] as a 16-bit unsigned normalized value.
pub fn unorm16(d: f32) -> u16 {
    (d as f64 * 65535.0 + 0.5) as u16
}

/// A 32-bit float as a 16-bit one (round to nearest even), from the bits
/// alone.
pub fn half(v: f32) -> u16 {
    let b = v.to_bits();
    let sign = ((b >> 16) & 0x8000) as u16;
    let exp = ((b >> 23) & 0xff) as i32;
    let man = b & 0x7f_ffff;
    if exp == 0xff {
        return sign | 0x7c00 | if man != 0 { 0x200 } else { 0 };
    }
    let e = exp - 127 + 15;
    if e >= 0x1f {
        return sign | 0x7c00;
    }
    if e <= 0 {
        if e < -10 {
            return sign;
        }
        let m = man | 0x80_0000;
        let shift = (14 - e) as u32;
        let h = m >> shift;
        let rest = m & ((1 << shift) - 1);
        let halfway = 1 << (shift - 1);
        let up = rest > halfway || (rest == halfway && h & 1 == 1);
        return sign | (h + up as u32) as u16;
    }
    let h = ((e as u32) << 10) | (man >> 13);
    let rest = man & 0x1fff;
    let up = rest > 0x1000 || (rest == 0x1000 && h & 1 == 1);
    sign | (h + up as u32) as u16
}

/// An RGBA float colour as the bytes of one texel of `f`, for the formats
/// a render target can have.
pub fn colour_clear(f: u32) -> Option<fn([f32; 4]) -> Vec<u8>> {
    fn rgba8(c: [f32; 4]) -> Vec<u8> {
        c.iter().map(|&v| unorm8(v) as u8).collect()
    }
    fn rgba8_srgb(c: [f32; 4]) -> Vec<u8> {
        [srgb8(c[0]), srgb8(c[1]), srgb8(c[2]), unorm8(c[3])].iter().map(|&v| v as u8).collect()
    }
    fn bgra8(c: [f32; 4]) -> Vec<u8> {
        [unorm8(c[2]), unorm8(c[1]), unorm8(c[0]), unorm8(c[3])].iter().map(|&v| v as u8).collect()
    }
    fn bgrx8(c: [f32; 4]) -> Vec<u8> {
        [unorm8(c[2]), unorm8(c[1]), unorm8(c[0]), 255].iter().map(|&v| v as u8).collect()
    }
    fn bgra8_srgb(c: [f32; 4]) -> Vec<u8> {
        [srgb8(c[2]), srgb8(c[1]), srgb8(c[0]), unorm8(c[3])].iter().map(|&v| v as u8).collect()
    }
    fn rgba32f(c: [f32; 4]) -> Vec<u8> {
        c.iter().flat_map(|v| v.to_bits().to_le_bytes()).collect()
    }
    fn rgba16f(c: [f32; 4]) -> Vec<u8> {
        c.iter().flat_map(|&v| half(v).to_le_bytes()).collect()
    }
    fn rg16f(c: [f32; 4]) -> Vec<u8> {
        c[..2].iter().flat_map(|&v| half(v).to_le_bytes()).collect()
    }
    fn r32f(c: [f32; 4]) -> Vec<u8> {
        c[0].to_bits().to_le_bytes().to_vec()
    }
    fn r16f(c: [f32; 4]) -> Vec<u8> {
        half(c[0]).to_le_bytes().to_vec()
    }
    fn rg8(c: [f32; 4]) -> Vec<u8> {
        alloc::vec![unorm8(c[0]) as u8, unorm8(c[1]) as u8]
    }
    fn r8(c: [f32; 4]) -> Vec<u8> {
        alloc::vec![unorm8(c[0]) as u8]
    }
    fn a8(c: [f32; 4]) -> Vec<u8> {
        alloc::vec![unorm8(c[3]) as u8]
    }
    fn rgba16(c: [f32; 4]) -> Vec<u8> {
        c.iter().flat_map(|&v| (unorm(v, 0xffff) as u16).to_le_bytes()).collect()
    }
    fn rgb10a2(c: [f32; 4]) -> Vec<u8> {
        let v = unorm(c[0], 1023)
            | (unorm(c[1], 1023) << 10)
            | (unorm(c[2], 1023) << 20)
            | (unorm(c[3], 3) << 30);
        v.to_le_bytes().to_vec()
    }
    Some(match f {
        2 => rgba32f,
        10 => rgba16f,
        11 => rgba16,
        24 => rgb10a2,
        28 => rgba8,
        29 => rgba8_srgb,
        34 => rg16f,
        41 => r32f,
        49 => rg8,
        54 => r16f,
        61 => r8,
        65 => a8,
        87 => bgra8,
        88 => bgrx8,
        91 => bgra8_srgb,
        93 => bgrx8,
        _ => return None,
    })
}

// ---- Subresources ------------------------------------------------------------------

/// One subresource: where its rows are and how big it is.
#[derive(Clone, Copy, Debug)]
pub struct Sub {
    pub offset: usize,
    /// Bytes from one row of texels (or blocks) to the next.
    pub pitch: u32,
    /// Texels across and down.
    pub width: u32,
    pub height: u32,
    /// Rows of texels or blocks.
    pub rows: u32,
}

/// The subresources of a texture, mip level fastest.
fn layout(w: u32, h: u32, mips: u32, array: u32, f: Fmt) -> (Vec<Sub>, usize) {
    let mut subs = Vec::new();
    let mut at = 0usize;
    for _ in 0..array {
        for m in 0..mips {
            let (mw, mh) = ((w >> m).max(1), (h >> m).max(1));
            let across = mw.div_ceil(f.block);
            let rows = mh.div_ceil(f.block);
            let pitch = across * f.bytes;
            subs.push(Sub { offset: at, pitch, width: mw, height: mh, rows });
            at += pitch as usize * rows as usize;
        }
    }
    (subs, at)
}

/// The number of mip levels of a full chain.
pub fn full_chain(w: u32, h: u32) -> u32 {
    32 - w.max(h).max(1).leading_zeros()
}

// ---- Resources in general ----------------------------------------------------------

/// A resource of ours, by its first interface pointer.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Res {
    Buffer(u64),
    Texture(u64),
}

/// Our resource behind any of its interface pointers.
pub fn resource_of(p: u64) -> Option<Res> {
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { (p as *const *const ()).read() };
    if vt == Buffer::VTABLES[0] {
        return Some(Res::Buffer(p));
    }
    (0..3).find(|&k| vt == Texture::VTABLES[k]).map(|k| Res::Texture(p - 8 * k as u64))
}

/// What a copy or a map needs to know of a subresource.
pub struct Region {
    pub base: *mut u8,
    pub sub: Sub,
    pub fmt: Fmt,
}

impl Res {
    pub fn first(self) -> u64 {
        match self {
            Res::Buffer(p) | Res::Texture(p) => p,
        }
    }

    pub fn usage(self) -> u32 {
        match self {
            Res::Buffer(p) => buffer(p).usage,
            Res::Texture(p) => texture(p).usage,
        }
    }

    pub fn cpu(self) -> u32 {
        match self {
            Res::Buffer(p) => buffer(p).cpu,
            Res::Texture(p) => texture(p).cpu,
        }
    }

    pub fn subresources(self) -> u32 {
        match self {
            Res::Buffer(_) => 1,
            Res::Texture(p) => texture(p).subs.len() as u32,
        }
    }

    pub fn region(self, sub: u32) -> Option<Region> {
        match self {
            Res::Buffer(p) => {
                let b = buffer(p);
                (sub == 0).then_some(Region {
                    base: b.data.as_mut_ptr(),
                    sub: Sub { offset: 0, pitch: b.size, width: b.size, height: 1, rows: 1 },
                    fmt: Fmt { block: 1, bytes: 1 },
                })
            }
            Res::Texture(p) => {
                let t = texture(p);
                let s = *t.subs.get(sub as usize)?;
                let fmt = format(t.format)?;
                Some(Region { base: t.data.as_mut_ptr(), sub: s, fmt })
            }
        }
    }

    /// The whole contents, for `CopyResource`.
    pub fn bytes(self) -> &'static mut Vec<u8> {
        match self {
            Res::Buffer(p) => &mut buffer(p).data,
            Res::Texture(p) => &mut texture(p).data,
        }
    }

    /// The shape a `CopyResource` needs to match.
    pub fn shape(self) -> (u32, u32, u32, u32, u32) {
        match self {
            Res::Buffer(p) => (1, buffer(p).size, 1, 1, 1),
            Res::Texture(p) => {
                let t = texture(p);
                (3, t.width, t.height, t.mips, t.array)
            }
        }
    }

    pub fn format(self) -> u32 {
        match self {
            Res::Buffer(_) => 0,
            Res::Texture(p) => texture(p).format,
        }
    }
}

// ---- Buffers ------------------------------------------------------------------------

pub struct Buffer {
    device: u64,
    pub size: u32,
    pub usage: u32,
    pub bind: u32,
    pub cpu: u32,
    pub misc: u32,
    pub stride: u32,
    pub data: Vec<u8>,
    eviction: u32,
}

impl Drop for Buffer {
    fn drop(&mut self) {
        MEMORY.fetch_sub(self.size as u64, Ordering::Relaxed);
        com::release(self.device);
    }
}

impl Com for Buffer {
    const VTABLES: [*const (); 4] = [
        &BUFFER_VTABLE as *const VTable<11> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_ID3D11BUFFER, IID_ID3D11RESOURCE, IID_ID3D11DEVICECHILD].contains(iid).then_some(0)
    }
}

pub fn buffer(this: u64) -> &'static mut Buffer {
    data::<Buffer, 0>(this)
}

/// A new buffer of `device` (an `ID3D11Device` pointer, which gets a
/// reference) from a `D3D11_BUFFER_DESC`.
pub fn new_buffer(device: u64, desc: [u32; 6], initial: Option<&[u8]>) -> u64 {
    let [size, usage, bind, cpu, misc, stride] = desc;
    com::add_ref(device);
    MEMORY.fetch_add(size as u64, Ordering::Relaxed);
    let mut data = alloc::vec![0u8; size as usize];
    if let Some(i) = initial {
        let n = i.len().min(data.len());
        data[..n].copy_from_slice(&i[..n]);
    }
    make(Buffer { device, size, usage, bind, cpu, misc, stride, data, eviction: 0 })
}

extern "win64" fn b_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = buffer(this).device;
        com::add_ref(d);
        put(out, d);
    })
}

extern "win64" fn b_type(_this: u64, out: *mut u32) {
    if !out.is_null() {
        // SAFETY: the program's D3D11_RESOURCE_DIMENSION.
        unsafe { out.write_unaligned(RESOURCE_DIMENSION_BUFFER) };
    }
}

extern "win64" fn b_set_eviction(this: u64, p: u32) {
    guarded(|| buffer(this).eviction = p);
}

extern "win64" fn b_get_eviction(this: u64) -> u32 {
    guarded(|| buffer(this).eviction)
}

/// `GetDesc`: a `D3D11_BUFFER_DESC`.
extern "win64" fn b_desc(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    guarded(|| {
        let b = buffer(this);
        for (i, v) in [b.size, b.usage, b.bind, b.cpu, b.misc, b.stride].iter().enumerate() {
            wr32(out, 4 * i as u64, *v);
        }
    })
}

static BUFFER_VTABLE: VTable<11> = VTable([
    query::<Buffer, 0> as *const (),
    add_ref::<Buffer, 0> as *const (),
    release::<Buffer, 0> as *const (),
    b_device as *const (),
    get_private::<Buffer, 0> as *const (),
    set_private::<Buffer, 0> as *const (),
    set_private_unknown::<Buffer, 0> as *const (),
    b_type as *const (),
    b_set_eviction as *const (),
    b_get_eviction as *const (),
    b_desc as *const (),
]);

// ---- 2D textures ---------------------------------------------------------------------

pub struct Texture {
    /// The device (a reference to its `ID3D11Device`).
    device: u64,
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub array: u32,
    pub format: u32,
    pub usage: u32,
    pub bind: u32,
    pub cpu: u32,
    pub misc: u32,
    /// A swap chain buffer.
    pub swap: bool,
    pub subs: Vec<Sub>,
    pub data: Vec<u8>,
    /// While `IDXGISurface1::GetDC` is out: the memory DC and its bitmap.
    dc: Option<(u64, u64)>,
    eviction: u32,
}

impl Drop for Texture {
    fn drop(&mut self) {
        MEMORY.fetch_sub(self.data.len() as u64, Ordering::Relaxed);
        if let Some((dc, bitmap)) = self.dc.take() {
            gdi::delete(dc);
            gdi::delete(bitmap);
        }
        com::release(self.device);
    }
}

impl Com for Texture {
    const VTABLES: [*const (); 4] = [
        &TEXTURE_VTABLE as *const VTable<11> as *const (),
        &SURFACE_VTABLE as *const VTable<13> as *const (),
        &RESOURCE_VTABLE as *const VTable<12> as *const (),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        if [IID_ID3D11TEXTURE2D, IID_ID3D11RESOURCE, IID_ID3D11DEVICECHILD].contains(iid) {
            Some(0)
        } else if [IID_IDXGISURFACE, IID_IDXGISURFACE1, IID_IDXGIDEVICESUBOBJECT, IID_IDXGIOBJECT]
            .contains(iid)
        {
            Some(1)
        } else if *iid == IID_IDXGIRESOURCE {
            Some(2)
        } else {
            None
        }
    }
}

pub fn texture(this: u64) -> &'static mut Texture {
    data::<Texture, 0>(this)
}

/// What `new_texture` makes: a `D3D11_TEXTURE2D_DESC` without the
/// sample fields (one sample).
#[derive(Clone, Copy)]
pub struct TexDesc {
    pub width: u32,
    pub height: u32,
    pub mips: u32,
    pub array: u32,
    pub format: u32,
    pub usage: u32,
    pub bind: u32,
    pub cpu: u32,
    pub misc: u32,
}

/// A new texture of `device` (which gets a reference), as its
/// `ID3D11Texture2D` pointer, or None if FoddiOS cannot store it.
pub fn new_texture(device: u64, d: TexDesc, swap: bool) -> Option<u64> {
    let f = format(d.format)?;
    if d.width == 0
        || d.height == 0
        || d.width > 16384
        || d.height > 16384
        || d.array == 0
        || d.array > 2048
    {
        return None;
    }
    let mips = if d.mips == 0 { full_chain(d.width, d.height) } else { d.mips };
    if mips > full_chain(d.width, d.height) {
        return None;
    }
    let (subs, size) = layout(d.width, d.height, mips, d.array, f);
    com::add_ref(device);
    MEMORY.fetch_add(size as u64, Ordering::Relaxed);
    Some(make(Texture {
        device,
        width: d.width,
        height: d.height,
        mips,
        array: d.array,
        format: d.format,
        usage: d.usage,
        bind: d.bind,
        cpu: d.cpu,
        misc: d.misc,
        swap,
        subs,
        data: alloc::vec![0; size],
        dc: None,
        eviction: 0,
    }))
}

/// A new swap chain buffer of `device` (an `ID3D11Device` pointer), as
/// its `ID3D11Texture2D` pointer with one reference.
pub fn new_swap_buffer(
    device: u64,
    w: u32,
    h: u32,
    format: u32,
    gdi_compatible: bool,
) -> Option<u64> {
    let misc = if gdi_compatible { MISC_GDI_COMPATIBLE } else { 0 };
    let d = TexDesc {
        width: w,
        height: h,
        mips: 1,
        array: 1,
        format,
        usage: USAGE_DEFAULT,
        bind: BIND_RENDER_TARGET | BIND_SHADER_RESOURCE,
        cpu: 0,
        misc,
    };
    new_texture(device, d, true)
}

/// The pixels of a swap chain buffer (32-bit, little-endian) and its width.
pub fn buffer_pixels(tex: u64) -> Option<(&'static [u8], u32)> {
    let t = texture(tex);
    Some((&t.data, t.width))
}

/// After a present: each buffer takes the next one's pixels, and the last
/// one the presented pixels.
pub fn rotate_buffers(buffers: &[u64]) {
    if buffers.len() < 2 {
        return;
    }
    let mut first = core::mem::take(&mut texture(buffers[0]).data);
    for i in (1..buffers.len()).rev() {
        first = core::mem::replace(&mut texture(buffers[i]).data, first);
    }
    texture(buffers[0]).data = first;
}

extern "win64" fn t_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = texture(this).device;
        com::add_ref(d);
        put(out, d);
    })
}

extern "win64" fn t_type(_this: u64, out: *mut u32) {
    if !out.is_null() {
        // SAFETY: the program's D3D11_RESOURCE_DIMENSION.
        unsafe { out.write_unaligned(RESOURCE_DIMENSION_TEXTURE2D) };
    }
}

extern "win64" fn t_set_eviction(this: u64, p: u32) {
    guarded(|| texture(this).eviction = p);
}

extern "win64" fn t_get_eviction(this: u64) -> u32 {
    guarded(|| texture(this).eviction)
}

/// `GetDesc`: a `D3D11_TEXTURE2D_DESC`.
extern "win64" fn t_desc(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    guarded(|| {
        let t = texture(this);
        let f =
            [t.width, t.height, t.mips, t.array, t.format, 1, 0, t.usage, t.bind, t.cpu, t.misc];
        for (i, v) in f.iter().enumerate() {
            wr32(out, 4 * i as u64, *v);
        }
    })
}

static TEXTURE_VTABLE: VTable<11> = VTable([
    query::<Texture, 0> as *const (),
    add_ref::<Texture, 0> as *const (),
    release::<Texture, 0> as *const (),
    t_device as *const (),
    get_private::<Texture, 0> as *const (),
    set_private::<Texture, 0> as *const (),
    set_private_unknown::<Texture, 0> as *const (),
    t_type as *const (),
    t_set_eviction as *const (),
    t_get_eviction as *const (),
    t_desc as *const (),
]);

// ---- IDXGISurface1 and IDXGIResource of a texture ---------------------------------

fn surf<const K: usize>(this: u64) -> &'static mut Texture {
    data::<Texture, K>(this)
}

extern "win64" fn u_device<const K: usize>(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| give(surf::<K>(this).device, iid, out))
}

/// `GetDesc`: a `DXGI_SURFACE_DESC`.
extern "win64" fn u_desc(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let t = surf::<1>(this);
        for (i, v) in [t.width, t.height, t.format, 1, 0].iter().enumerate() {
            wr32(out, 4 * i as u64, *v);
        }
    });
    S_OK
}

/// `Map` of a surface: only one-level textures made for the CPU.
extern "win64" fn u_map(this: u64, out: u64, _flags: u32) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let t = surf::<1>(this);
        if t.cpu == 0 || t.swap || t.subs.len() != 1 {
            return DXGI_ERROR_INVALID_CALL;
        }
        wr32(out, 0, t.subs[0].pitch);
        wr64(out, 8, t.data.as_mut_ptr() as u64);
        S_OK
    })
}

extern "win64" fn u_unmap(this: u64) -> HRESULT {
    guarded(|| if surf::<1>(this).cpu == 0 { DXGI_ERROR_INVALID_CALL } else { S_OK })
}

fn texel(data: &[u8], i: usize) -> u32 {
    u32::from_le_bytes([data[4 * i], data[4 * i + 1], data[4 * i + 2], data[4 * i + 3]])
}

/// `GetDC`: a memory DC whose bitmap holds the texture's pixels until
/// `ReleaseDC`.
extern "win64" fn u_get_dc(this: u64, discard: i32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let t = surf::<1>(this);
        if t.misc & MISC_GDI_COMPATIBLE == 0 || !dxgi::is_bgra(t.format) || t.dc.is_some() {
            return DXGI_ERROR_INVALID_CALL;
        }
        let n = (t.width * t.height) as usize;
        let mut b = gdi::Bitmap::new(t.width as i32, t.height as i32, false, true);
        if discard == 0 {
            // SAFETY: the bitmap holds width * height pixels.
            let bits = unsafe { core::slice::from_raw_parts_mut(b.bits(), n) };
            for (i, d) in bits.iter_mut().enumerate() {
                *d = texel(&t.data, i) & 0x00ff_ffff;
            }
        }
        b.selected = true;
        let bitmap = gdi::add(gdi::Object::Bitmap(b));
        let dc = gdi::new_dc(gdi::Target::Memory);
        if let Some(d) = gdi::dc(dc) {
            d.bitmap = bitmap;
        }
        t.dc = Some((dc, bitmap));
        put(out, dc);
        S_OK
    })
}

/// `ReleaseDC`: what GDI drew goes back into the texture (opaque).
extern "win64" fn u_release_dc(this: u64, _dirty: u64) -> HRESULT {
    guarded(|| {
        let t = surf::<1>(this);
        let Some((dc, bitmap)) = t.dc.take() else { return DXGI_ERROR_INVALID_CALL };
        let n = (t.width * t.height) as usize;
        if let Some(gdi::Object::Bitmap(b)) = gdi::get(bitmap) {
            // SAFETY: as in `u_get_dc`.
            let bits = unsafe { core::slice::from_raw_parts(b.bits(), n) };
            for (i, s) in bits.iter().enumerate() {
                t.data[4 * i..4 * i + 4].copy_from_slice(&(s | 0xff00_0000).to_le_bytes());
            }
        }
        gdi::delete(dc);
        gdi::delete(bitmap);
        S_OK
    })
}

static SURFACE_VTABLE: VTable<13> = VTable([
    query::<Texture, 1> as *const (),
    add_ref::<Texture, 1> as *const (),
    release::<Texture, 1> as *const (),
    set_private::<Texture, 1> as *const (),
    set_private_unknown::<Texture, 1> as *const (),
    get_private::<Texture, 1> as *const (),
    u_device::<1> as *const (),
    u_device::<1> as *const (),
    u_desc as *const (),
    u_map as *const (),
    u_unmap as *const (),
    u_get_dc as *const (),
    u_release_dc as *const (),
]);

extern "win64" fn r_shared(_this: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_INVALID_CALL
}

const DXGI_USAGE_SHADER_INPUT: u32 = 0x10;
const DXGI_USAGE_RENDER_TARGET_OUTPUT: u32 = 0x20;
const DXGI_USAGE_BACK_BUFFER: u32 = 0x40;

extern "win64" fn r_usage(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let u = guarded(|| {
        let t = surf::<2>(this);
        let mut u = 0;
        if t.bind & BIND_SHADER_RESOURCE != 0 {
            u |= DXGI_USAGE_SHADER_INPUT;
        }
        if t.bind & BIND_RENDER_TARGET != 0 {
            u |= DXGI_USAGE_RENDER_TARGET_OUTPUT;
        }
        if t.swap {
            u |= DXGI_USAGE_BACK_BUFFER;
        }
        u
    });
    // SAFETY: the program's DXGI_USAGE.
    unsafe { out.write_unaligned(u) };
    S_OK
}

extern "win64" fn r_set_eviction(this: u64, p: u32) -> HRESULT {
    guarded(|| surf::<2>(this).eviction = p);
    S_OK
}

extern "win64" fn r_get_eviction(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned(guarded(|| surf::<2>(this).eviction)) };
    S_OK
}

static RESOURCE_VTABLE: VTable<12> = VTable([
    query::<Texture, 2> as *const (),
    add_ref::<Texture, 2> as *const (),
    release::<Texture, 2> as *const (),
    set_private::<Texture, 2> as *const (),
    set_private_unknown::<Texture, 2> as *const (),
    get_private::<Texture, 2> as *const (),
    u_device::<2> as *const (),
    u_device::<2> as *const (),
    r_shared as *const (),
    r_usage as *const (),
    r_set_eviction as *const (),
    r_get_eviction as *const (),
]);

// ---- Views ------------------------------------------------------------------------

/// The kinds of view.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Target,
    Shader,
    Depth,
}

pub struct View {
    /// The resource's first interface pointer (a reference).
    pub resource: Res,
    pub format: u32,
    /// The subresources the view covers (render target and depth views).
    pub subs: Vec<u32>,
    /// The description as `GetDesc` gives it back.
    desc: [u32; 6],
}

impl View {
    /// A shader resource view's first mip level, level count, first array
    /// slice and slice count.
    pub fn shader_range(&self) -> (u32, u32, u32, u32) {
        if self.desc[1] == 5 {
            (self.desc[2], self.desc[3], self.desc[4], self.desc[5])
        } else {
            (self.desc[2], self.desc[3], 0, 1)
        }
    }

    /// Whether a shader resource view is a 2D texture array.
    pub fn is_array(&self) -> bool {
        self.desc[1] == 5
    }
}

impl Drop for View {
    fn drop(&mut self) {
        com::release(self.resource.first());
    }
}

/// The three view types hold a `View` (transparently, so one layout
/// serves all three); their vtables differ only in their interface
/// identifiers and description sizes.
#[repr(transparent)]
pub struct TargetView(View);
#[repr(transparent)]
pub struct ShaderView(View);
#[repr(transparent)]
pub struct DepthView(View);

macro_rules! view_type {
    ($t:ident, $vt:ident, $iid:ident) => {
        impl Com for $t {
            const VTABLES: [*const (); 4] = [
                &$vt as *const VTable<9> as *const (),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
            ];
            fn interface(iid: &Guid) -> Option<usize> {
                [$iid, IID_ID3D11VIEW, IID_ID3D11DEVICECHILD].contains(iid).then_some(0)
            }
        }
    };
}
view_type!(TargetView, TARGET_VTABLE, IID_ID3D11RENDERTARGETVIEW);
view_type!(ShaderView, SHADER_VTABLE, IID_ID3D11SHADERRESOURCEVIEW);
view_type!(DepthView, DEPTH_VTABLE, IID_ID3D11DEPTHSTENCILVIEW);

/// The view behind `p` if it is one of ours of `kind`.
pub fn view_of(p: u64, kind: Kind) -> Option<&'static mut View> {
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { (p as *const *const ()).read() };
    let ok = match kind {
        Kind::Target => vt == TargetView::VTABLES[0],
        Kind::Shader => vt == ShaderView::VTABLES[0],
        Kind::Depth => vt == DepthView::VTABLES[0],
    };
    // SAFETY: the vtable says it is one of our views; all three types
    // hold a `View`.
    ok.then(|| unsafe { &mut (*((p) as *mut ViewObj)).data })
}

/// The layout of a view object (all three types).
type ViewObj = dxgi::Obj<View>;

fn view(this: u64) -> &'static mut View {
    // SAFETY: the methods of the view vtables get one of our views.
    unsafe { &mut (*(this as *mut ViewObj)).data }
}

/// Makes a view; `desc` is the program's description (or 0 for the
/// resource's own format and all of mip level 0).
pub fn new_view(kind: Kind, resource: u64, desc: u64) -> Result<u64, HRESULT> {
    let res = resource_of(resource).ok_or(E_INVALIDARG)?;
    let rf = res.format();
    let mut vf = if desc == 0 { rf } else { rd32(desc, 0) };
    if vf == dxgi::FORMAT_UNKNOWN {
        vf = rf;
    }
    let mut d = [0u32; 6];
    let mut subs = Vec::new();
    match res {
        Res::Buffer(b) => {
            let bf = buffer(b);
            if kind != Kind::Shader || desc == 0 || bf.bind & BIND_SHADER_RESOURCE == 0 {
                return Err(E_INVALIDARG);
            }
            for (i, v) in d.iter_mut().enumerate() {
                *v = rd32(desc, 4 * i as u64);
            }
        }
        Res::Texture(t) => {
            let tx = texture(t);
            let need = match kind {
                Kind::Target => BIND_RENDER_TARGET,
                Kind::Shader => BIND_SHADER_RESOURCE,
                Kind::Depth => BIND_DEPTH_STENCIL,
            };
            if tx.bind & need == 0 || !compatible(rf, vf) {
                return Err(E_INVALIDARG);
            }
            let renderable = format(vf).is_some() && !is_depth(vf) && !is_block(vf);
            if (kind == Kind::Depth && !is_depth(vf)) || (kind == Kind::Target && !renderable) {
                return Err(E_INVALIDARG);
            }
            // The 2D dimension of each kind, then its array dimension.
            let (dim2d, dim_array) = match kind {
                Kind::Target => (4, 5),
                Kind::Shader => (4, 5),
                Kind::Depth => (3, 4),
            };
            let arg = |i: u64| if desc == 0 { 0 } else { rd32(desc, i) };
            let default_dim = if tx.array > 1 { dim_array } else { dim2d };
            let dim = if desc == 0 { default_dim } else { rd32(desc, 4) };
            // Depth views have a flags field before their union.
            let u = if kind == Kind::Depth { 12 } else { 8 };
            let (mip, first, count, levels) = if dim == dim2d {
                if kind == Kind::Shader { (arg(u), 0, 1, arg(u + 4)) } else { (arg(u), 0, 1, 1) }
            } else if dim == dim_array {
                let all = if desc == 0 { tx.array } else { 0 };
                if kind == Kind::Shader {
                    (arg(u), arg(u + 8), if desc == 0 { all } else { arg(u + 12) }, arg(u + 4))
                } else {
                    (arg(u), arg(u + 4), if desc == 0 { all } else { arg(u + 8) }, 1)
                }
            } else {
                libfoddi::println!("winrun: a view of dimension {dim} is not supported yet");
                return Err(E_INVALIDARG);
            };
            let levels = if kind == Kind::Shader && (desc == 0 || levels == u32::MAX) {
                tx.mips - mip.min(tx.mips)
            } else {
                levels
            };
            let count = if count == u32::MAX || count == 0 && desc == 0 {
                tx.array - first.min(tx.array)
            } else {
                count
            };
            if mip >= tx.mips || first + count > tx.array || count == 0 || mip + levels > tx.mips {
                return Err(E_INVALIDARG);
            }
            for s in first..first + count {
                for m in mip..mip + levels.max(1) {
                    subs.push(m + s * tx.mips);
                }
            }
            d[0] = vf;
            d[1] = dim;
            if kind == Kind::Depth {
                d[2] = arg(8);
            }
            let fields: &[u32] = match (kind, dim == dim2d) {
                (Kind::Shader, true) => &[mip, levels],
                (Kind::Shader, false) => &[mip, levels, first, count],
                (_, true) => &[mip],
                (_, false) => &[mip, first, count],
            };
            for (i, v) in fields.iter().enumerate() {
                d[u as usize / 4 + i] = *v;
            }
        }
    }
    d[0] = vf;
    com::add_ref(res.first());
    let v = View { resource: res, format: vf, subs, desc: d };
    Ok(match kind {
        Kind::Target => make(TargetView(v)),
        Kind::Shader => make(ShaderView(v)),
        Kind::Depth => make(DepthView(v)),
    })
}

extern "win64" fn v_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = match view(this).resource {
            Res::Buffer(b) => buffer(b).device,
            Res::Texture(t) => texture(t).device,
        };
        com::add_ref(d);
        put(out, d);
    })
}

extern "win64" fn v_resource(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let r = view(this).resource.first();
        com::add_ref(r);
        put(out, r);
    })
}

/// `GetDesc`: the view's description, `size` bytes.
fn view_desc(this: u64, out: u64, size: usize) {
    if out == 0 {
        return;
    }
    let d = guarded(|| view(this).desc);
    zero(out, size);
    for (i, v) in d.iter().enumerate().take(size / 4) {
        wr32(out, 4 * i as u64, *v);
    }
}

extern "win64" fn v_target_desc(this: u64, out: u64) {
    view_desc(this, out, 20);
}

extern "win64" fn v_shader_desc(this: u64, out: u64) {
    view_desc(this, out, 24);
}

extern "win64" fn v_depth_desc(this: u64, out: u64) {
    view_desc(this, out, 24);
}

macro_rules! view_vtable {
    ($name:ident, $t:ident, $desc:ident) => {
        static $name: VTable<9> = VTable([
            query::<$t, 0> as *const (),
            add_ref::<$t, 0> as *const (),
            release::<$t, 0> as *const (),
            v_device as *const (),
            get_private::<$t, 0> as *const (),
            set_private::<$t, 0> as *const (),
            set_private_unknown::<$t, 0> as *const (),
            v_resource as *const (),
            $desc as *const (),
        ]);
    };
}
view_vtable!(TARGET_VTABLE, TargetView, v_target_desc);
view_vtable!(SHADER_VTABLE, ShaderView, v_shader_desc);
view_vtable!(DEPTH_VTABLE, DepthView, v_depth_desc);
