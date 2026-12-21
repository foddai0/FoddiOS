//! Direct3D 11 (d3d11.dll), first part: the device, its immediate context,
//! 2D textures of four 8-bit channels and render target views, enough for
//! a swap chain to be cleared and presented (day 31 of the Windows plan,
//! ADR-0088). Written from Microsoft's public documentation of Direct3D 11.
//!
//! Everything is drawn by the CPU. Methods FoddiOS does not provide yet
//! are reported when called (ADR-0087), with their interface and name, and
//! the program ends; the next days of the plan fill them in.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, E_POINTER, Guid, HRESULT, S_FALSE, S_OK, VTable, guarded};
use super::dxgi::{
    self, Com, DXGI_ERROR_INVALID_CALL, DXGI_ERROR_UNSUPPORTED, IID_IDXGIDEVICE, IID_IDXGIDEVICE1,
    IID_IDXGIDEVICESUBOBJECT, IID_IDXGIOBJECT, IID_IDXGIRESOURCE, IID_IDXGISURFACE,
    IID_IDXGISURFACE1, add_ref, data, get_private, give, make, missing, put, query, rd32, rd64,
    release, set_private, set_private_unknown, wr32, wr64, zero,
};
use super::exports;
use crate::gdi;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU64, Ordering};
use libfoddi::println;

exports! {
    D3D11CreateDevice, D3D11CreateDeviceAndSwapChain,
}

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const DXGI_ERROR_SDK_COMPONENT_MISSING: HRESULT = 0x887a_002d_u32 as i32;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

const IID_ID3D11DEVICE: Guid =
    guid(0xdb6f6ddb, 0xac77, 0x4e88, [0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40]);
const IID_ID3D11DEVICECONTEXT: Guid =
    guid(0xc0bfa96c, 0xe089, 0x44fb, [0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61, 0x90, 0xda]);
const IID_ID3D11DEVICECHILD: Guid =
    guid(0x1841e5c8, 0x16b0, 0x489b, [0xbc, 0xc8, 0x44, 0xcf, 0xb0, 0xd5, 0xde, 0xae]);
const IID_ID3D11RESOURCE: Guid =
    guid(0xdc8e63f3, 0xd12b, 0x4952, [0xb4, 0x7b, 0x5e, 0x45, 0x02, 0x6a, 0x86, 0x2d]);
const IID_ID3D11TEXTURE2D: Guid =
    guid(0x6f15aaf2, 0xd208, 0x4e89, [0x9a, 0xb4, 0x48, 0x95, 0x35, 0xd3, 0x4f, 0x9c]);
const IID_ID3D11VIEW: Guid =
    guid(0x839d1216, 0xbb2e, 0x412b, [0xb7, 0xf4, 0xa9, 0xdb, 0xeb, 0xe0, 0x8e, 0xd1]);
const IID_ID3D11RENDERTARGETVIEW: Guid =
    guid(0xdfdba067, 0x0b8d, 0x4865, [0x87, 0x5b, 0xd7, 0xb4, 0x51, 0x6c, 0xc1, 0x64]);

const DRIVER_TYPE_UNKNOWN: u32 = 0;
const DRIVER_TYPE_HARDWARE: u32 = 1;
const DRIVER_TYPE_WARP: u32 = 5;
const CREATE_DEVICE_DEBUG: u32 = 2;
/// The newest feature level the device reports, 11_1.
const MAX_LEVEL: u32 = 0xb100;
/// The levels tried when the program passes none.
const DEFAULT_LEVELS: [u32; 6] = [0xb000, 0xa100, 0xa000, 0x9300, 0x9200, 0x9100];

const BIND_SHADER_RESOURCE: u32 = 0x8;
const BIND_RENDER_TARGET: u32 = 0x20;
const USAGE_DEFAULT: u32 = 0;
const MISC_GDI_COMPATIBLE: u32 = 0x200;
const RESOURCE_DIMENSION_TEXTURE2D: u32 = 3;
const RTV_DIMENSION_TEXTURE2D: u32 = 4;

/// Bytes of pixels all textures hold (`QueryVideoMemoryInfo`).
static MEMORY: AtomicU64 = AtomicU64::new(0);

pub fn memory_used() -> u64 {
    MEMORY.load(Ordering::Relaxed)
}

/// A float colour channel as 0..255 (rounded, clamped).
pub fn unorm8(v: f32) -> u32 {
    if v.is_nan() || v <= 0.0 {
        0
    } else if v >= 1.0 {
        255
    } else {
        (v * 255.0 + 0.5) as u32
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

fn is_srgb(format: u32) -> bool {
    matches!(format, dxgi::FORMAT_R8G8B8A8_UNORM_SRGB | dxgi::FORMAT_B8G8R8A8_UNORM_SRGB)
}

/// An RGBA float colour as a stored pixel of `format`.
fn pack(format: u32, rgba: [f32; 4]) -> u32 {
    let c = |v: f32| if is_srgb(format) { srgb8(v) } else { unorm8(v) };
    let (r, g, b) = (c(rgba[0]), c(rgba[1]), c(rgba[2]));
    let a = if format == dxgi::FORMAT_B8G8R8X8_UNORM { 255 } else { unorm8(rgba[3]) };
    if dxgi::is_bgra(format) {
        b | (g << 8) | (r << 16) | (a << 24)
    } else {
        r | (g << 8) | (b << 16) | (a << 24)
    }
}

// ---- Creating a device -------------------------------------------------------------

/// The feature level of a device for the levels the program accepts.
fn pick_level(levels: u64, n: u32) -> Option<u32> {
    if levels == 0 {
        return Some(DEFAULT_LEVELS[0]);
    }
    if n == 0 {
        return None;
    }
    (0..n as u64).map(|i| rd32(levels, 4 * i)).find(|&l| (0x9100..=MAX_LEVEL).contains(&l))
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn D3D11CreateDevice(
    adapter: u64,
    kind: u32,
    _software: u64,
    flags: u32,
    levels: u64,
    n: u32,
    _sdk: u32,
    out_device: *mut u64,
    out_level: *mut u32,
    out_context: *mut u64,
) -> HRESULT {
    for out in [out_device, out_context] {
        if !out.is_null() {
            put(out, 0);
        }
    }
    if (adapter != 0 && kind != DRIVER_TYPE_UNKNOWN)
        || (adapter == 0 && kind == DRIVER_TYPE_UNKNOWN)
    {
        return E_INVALIDARG;
    }
    if !matches!(kind, DRIVER_TYPE_UNKNOWN | DRIVER_TYPE_HARDWARE | DRIVER_TYPE_WARP) {
        // The reference rasterizer, a software module and the null device
        // come with the Windows SDK.
        return DXGI_ERROR_UNSUPPORTED;
    }
    if flags & CREATE_DEVICE_DEBUG != 0 {
        // The debug layer is part of the SDK, not of Windows.
        return DXGI_ERROR_SDK_COMPONENT_MISSING;
    }
    let Some(level) = pick_level(levels, n) else { return E_INVALIDARG };
    if !out_level.is_null() {
        // SAFETY: the program's D3D_FEATURE_LEVEL.
        unsafe { out_level.write_unaligned(level) };
    }
    if out_device.is_null() && out_context.is_null() {
        return S_FALSE;
    }
    guarded(|| {
        let device = new_device(level, flags);
        if !out_context.is_null() {
            let ctx = data::<Device, 0>(device).context;
            com::add_ref(ctx);
            put(out_context, ctx);
        }
        if out_device.is_null() {
            com::release(device);
        } else {
            put(out_device, device);
        }
        println!("winrun: Direct3D 11 device, feature level {:x}", level);
    });
    S_OK
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn D3D11CreateDeviceAndSwapChain(
    adapter: u64,
    kind: u32,
    software: u64,
    flags: u32,
    levels: u64,
    n: u32,
    sdk: u32,
    desc: u64,
    out_swap: *mut u64,
    out_device: *mut u64,
    out_level: *mut u32,
    out_context: *mut u64,
) -> HRESULT {
    if !out_swap.is_null() {
        put(out_swap, 0);
    }
    let mut device = 0u64;
    let hr = D3D11CreateDevice(
        adapter,
        kind,
        software,
        flags,
        levels,
        n,
        sdk,
        &mut device,
        out_level,
        out_context,
    );
    if hr < 0 {
        return hr;
    }
    if !out_swap.is_null() {
        if desc == 0 {
            com::release(device);
            return E_INVALIDARG;
        }
        let hr = dxgi::swap_chain_for(device, desc, out_swap);
        if hr < 0 {
            if !out_context.is_null() {
                // SAFETY: the context pointer written above.
                let ctx = unsafe { out_context.read_unaligned() };
                com::release(ctx);
                put(out_context, 0);
            }
            com::release(device);
            return hr;
        }
    }
    if out_device.is_null() {
        com::release(device);
    } else {
        put(out_device, device);
    }
    S_OK
}

// ---- The device --------------------------------------------------------------------

pub struct Device {
    adapter: u64,
    /// The immediate context (one reference, the device's own).
    context: u64,
    level: u32,
    flags: u32,
    exceptions: u32,
    priority: i32,
    latency: u32,
}

impl Drop for Device {
    fn drop(&mut self) {
        com::release(self.context);
        com::release(self.adapter);
    }
}

impl Com for Device {
    const VTABLES: [*const (); 4] = [
        &DEVICE_VTABLE as *const VTable<43> as *const (),
        &DXGI_DEVICE_VTABLE as *const VTable<14> as *const (),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        if *iid == IID_ID3D11DEVICE {
            Some(0)
        } else if [IID_IDXGIDEVICE, IID_IDXGIDEVICE1, IID_IDXGIOBJECT].contains(iid) {
            Some(1)
        } else {
            None
        }
    }
}

fn new_device(level: u32, flags: u32) -> u64 {
    let adapter = dxgi::new_adapter(0);
    let device =
        make(Device { adapter, context: 0, level, flags, exceptions: 0, priority: 0, latency: 3 });
    let context = make(Context { device, targets: Vec::new() });
    data::<Device, 0>(device).context = context;
    device
}

/// The `ID3D11Device` pointer of our device behind `p` (its
/// `ID3D11Device` or `IDXGIDevice` pointer).
fn base_of(p: u64) -> Option<u64> {
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { (p as *const *const ()).read() };
    (0..2).find(|&k| vt == Device::VTABLES[k]).map(|k| p - 8 * k as u64)
}

/// Whether `p` is one of our devices.
pub fn is_device(p: u64) -> bool {
    base_of(p).is_some()
}

/// Our device behind `p`, with a new reference, as its `ID3D11Device`
/// pointer.
pub fn device_of(p: u64) -> Option<u64> {
    let base = base_of(p)?;
    com::add_ref(base);
    Some(base)
}

fn device(this: u64) -> &'static mut Device {
    data::<Device, 0>(this)
}

/// Texture descriptions FoddiOS can hold now.
fn texture_ok(w: u32, h: u32, mips: u32, array: u32, format: u32, samples: u32) -> bool {
    w > 0
        && h > 0
        && w <= 16384
        && h <= 16384
        && mips == 1
        && array == 1
        && samples == 1
        && dxgi::is_rgba8(format)
}

/// `CreateTexture2D`: a `D3D11_TEXTURE2D_DESC` and the optional first
/// contents (`D3D11_SUBRESOURCE_DATA`).
extern "win64" fn d_create_texture2d(this: u64, desc: u64, initial: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    let f: [u32; 11] = core::array::from_fn(|i| rd32(desc, 4 * i as u64));
    let [w, h, mips, array, format, samples, _quality, usage, bind, cpu, misc] = f;
    if !texture_ok(w, h, mips, array, format, samples) {
        println!(
            "winrun: CreateTexture2D {w}x{h}, {mips} level(s), {array} slice(s), format {format}, {samples} sample(s) is not supported yet"
        );
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    put(out, 0);
    guarded(|| {
        com::add_ref(this);
        let mut t = Texture::new(this, w, h, format);
        (t.usage, t.bind, t.cpu, t.misc) = (usage, bind, cpu, misc);
        if initial != 0 {
            let src = rd64(initial, 0);
            let pitch = rd32(initial, 8) as u64;
            if src != 0 {
                for y in 0..h as usize {
                    // SAFETY: the program's first contents: h rows, `pitch` apart.
                    let row = unsafe {
                        core::slice::from_raw_parts(
                            (src + y as u64 * pitch) as *const u32,
                            w as usize,
                        )
                    };
                    t.pixels[y * w as usize..][..w as usize].copy_from_slice(row);
                }
            }
        }
        put(out, make(t));
        S_OK
    })
}

/// `CreateRenderTargetView` of a 2D texture.
extern "win64" fn d_create_rtv(_this: u64, resource: u64, desc: u64, out: *mut u64) -> HRESULT {
    if resource == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let Some(tex) = texture_of(resource) else {
            println!("winrun: CreateRenderTargetView of a resource that is not a 2D texture");
            return E_INVALIDARG;
        };
        let t = data::<Texture, 0>(tex);
        let format = if desc == 0 || rd32(desc, 0) == dxgi::FORMAT_UNKNOWN {
            t.format
        } else {
            rd32(desc, 0)
        };
        if desc != 0 && (rd32(desc, 4) != RTV_DIMENSION_TEXTURE2D || rd32(desc, 8) != 0) {
            println!(
                "winrun: CreateRenderTargetView: view dimension {} is not supported yet",
                rd32(desc, 4)
            );
            return E_INVALIDARG;
        }
        if !dxgi::is_rgba8(format)
            || dxgi::is_bgra(format) != dxgi::is_bgra(t.format)
            || t.bind & BIND_RENDER_TARGET == 0
        {
            return E_INVALIDARG;
        }
        if out.is_null() {
            return S_FALSE;
        }
        com::add_ref(tex);
        put(out, make(Rtv { texture: tex, format }));
        S_OK
    })
}

const FORMAT_SUPPORT_TEXTURE2D: u32 = 0x20;
const FORMAT_SUPPORT_RENDER_TARGET: u32 = 0x4000;
const FORMAT_SUPPORT_DISPLAY: u32 = 0x8_0000;

extern "win64" fn d_check_format(_this: u64, format: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = if dxgi::is_rgba8(format) {
        FORMAT_SUPPORT_TEXTURE2D | FORMAT_SUPPORT_RENDER_TARGET | FORMAT_SUPPORT_DISPLAY
    } else {
        0
    };
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned(s) };
    if s == 0 { E_FAIL } else { S_OK }
}

extern "win64" fn d_check_multisample(
    _this: u64,
    format: u32,
    count: u32,
    out: *mut u32,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned((count == 1 && dxgi::is_rgba8(format)) as u32) };
    S_OK
}

const FEATURE_THREADING: u32 = 0;
const FEATURE_D3D10_X_HARDWARE_OPTIONS: u32 = 4;

extern "win64" fn d_check_feature(_this: u64, feature: u32, out: u64, size: u32) -> HRESULT {
    match (feature, size) {
        // Driver concurrent creates and command lists: no.
        (FEATURE_THREADING, 8) | (FEATURE_D3D10_X_HARDWARE_OPTIONS, 4) if out != 0 => {
            zero(out, size as usize);
            S_OK
        }
        _ => E_INVALIDARG,
    }
}

extern "win64" fn d_level(this: u64) -> u32 {
    guarded(|| device(this).level)
}

extern "win64" fn d_flags(this: u64) -> u32 {
    guarded(|| device(this).flags)
}

extern "win64" fn d_removed(_this: u64) -> HRESULT {
    S_OK
}

extern "win64" fn d_context(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let c = device(this).context;
        com::add_ref(c);
        put(out, c);
    })
}

extern "win64" fn d_set_exceptions(this: u64, flags: u32) -> HRESULT {
    guarded(|| device(this).exceptions = flags);
    S_OK
}

extern "win64" fn d_get_exceptions(this: u64) -> u32 {
    guarded(|| device(this).exceptions)
}

static DEVICE_VTABLE: VTable<43> = VTable([
    query::<Device, 0> as *const (),
    add_ref::<Device, 0> as *const (),
    release::<Device, 0> as *const (),
    missing!("ID3D11Device::CreateBuffer"),
    missing!("ID3D11Device::CreateTexture1D"),
    d_create_texture2d as *const (),
    missing!("ID3D11Device::CreateTexture3D"),
    missing!("ID3D11Device::CreateShaderResourceView"),
    missing!("ID3D11Device::CreateUnorderedAccessView"),
    d_create_rtv as *const (),
    missing!("ID3D11Device::CreateDepthStencilView"),
    missing!("ID3D11Device::CreateInputLayout"),
    missing!("ID3D11Device::CreateVertexShader"),
    missing!("ID3D11Device::CreateGeometryShader"),
    missing!("ID3D11Device::CreateGeometryShaderWithStreamOutput"),
    missing!("ID3D11Device::CreatePixelShader"),
    missing!("ID3D11Device::CreateHullShader"),
    missing!("ID3D11Device::CreateDomainShader"),
    missing!("ID3D11Device::CreateComputeShader"),
    missing!("ID3D11Device::CreateClassLinkage"),
    missing!("ID3D11Device::CreateBlendState"),
    missing!("ID3D11Device::CreateDepthStencilState"),
    missing!("ID3D11Device::CreateRasterizerState"),
    missing!("ID3D11Device::CreateSamplerState"),
    missing!("ID3D11Device::CreateQuery"),
    missing!("ID3D11Device::CreatePredicate"),
    missing!("ID3D11Device::CreateCounter"),
    missing!("ID3D11Device::CreateDeferredContext"),
    missing!("ID3D11Device::OpenSharedResource"),
    d_check_format as *const (),
    d_check_multisample as *const (),
    missing!("ID3D11Device::CheckCounterInfo"),
    missing!("ID3D11Device::CheckCounter"),
    d_check_feature as *const (),
    get_private::<Device, 0> as *const (),
    set_private::<Device, 0> as *const (),
    set_private_unknown::<Device, 0> as *const (),
    d_level as *const (),
    d_flags as *const (),
    d_removed as *const (),
    d_context as *const (),
    d_set_exceptions as *const (),
    d_get_exceptions as *const (),
]);

// ---- IDXGIDevice1 ------------------------------------------------------------------

fn dxgi_device(this: u64) -> &'static mut Device {
    data::<Device, 1>(this)
}

extern "win64" fn x_parent(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| give(dxgi_device(this).adapter, iid, out))
}

extern "win64" fn x_adapter(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let a = dxgi_device(this).adapter;
        com::add_ref(a);
        put(out, a);
    });
    S_OK
}

extern "win64" fn x_create_surface(
    _this: u64,
    _desc: u64,
    _n: u32,
    _usage: u32,
    _shared: u64,
    out: *mut u64,
) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_UNSUPPORTED
}

/// Everything is in memory: `DXGI_RESIDENCY_FULLY_RESIDENT`.
extern "win64" fn x_residency(_this: u64, _resources: u64, status: u64, n: u32) -> HRESULT {
    if status == 0 {
        return E_INVALIDARG;
    }
    for i in 0..n as u64 {
        wr32(status, 4 * i, 1);
    }
    S_OK
}

extern "win64" fn x_set_priority(this: u64, p: i32) -> HRESULT {
    if !(-7..=7).contains(&p) {
        return E_INVALIDARG;
    }
    guarded(|| dxgi_device(this).priority = p);
    S_OK
}

extern "win64" fn x_get_priority(this: u64, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program's INT.
    unsafe { out.write_unaligned(guarded(|| dxgi_device(this).priority)) };
    S_OK
}

extern "win64" fn x_set_latency(this: u64, n: u32) -> HRESULT {
    if n > 16 {
        return E_INVALIDARG;
    }
    guarded(|| dxgi_device(this).latency = if n == 0 { 3 } else { n });
    S_OK
}

extern "win64" fn x_get_latency(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned(guarded(|| dxgi_device(this).latency)) };
    S_OK
}

static DXGI_DEVICE_VTABLE: VTable<14> = VTable([
    query::<Device, 1> as *const (),
    add_ref::<Device, 1> as *const (),
    release::<Device, 1> as *const (),
    set_private::<Device, 1> as *const (),
    set_private_unknown::<Device, 1> as *const (),
    get_private::<Device, 1> as *const (),
    x_parent as *const (),
    x_adapter as *const (),
    x_create_surface as *const (),
    x_residency as *const (),
    x_set_priority as *const (),
    x_get_priority as *const (),
    x_set_latency as *const (),
    x_get_latency as *const (),
]);

// ---- Textures ----------------------------------------------------------------------

pub struct Texture {
    /// The device (a reference to its `ID3D11Device`).
    device: u64,
    width: u32,
    height: u32,
    format: u32,
    usage: u32,
    bind: u32,
    cpu: u32,
    misc: u32,
    /// A swap chain buffer.
    swap: bool,
    /// Top-down rows of `width` pixels.
    pixels: Vec<u32>,
    /// While `IDXGISurface1::GetDC` is out: the memory DC and its bitmap.
    dc: Option<(u64, u64)>,
    eviction: u32,
}

impl Texture {
    fn new(device: u64, width: u32, height: u32, format: u32) -> Texture {
        MEMORY.fetch_add(width as u64 * height as u64 * 4, Ordering::Relaxed);
        Texture {
            device,
            width,
            height,
            format,
            usage: USAGE_DEFAULT,
            bind: 0,
            cpu: 0,
            misc: 0,
            swap: false,
            pixels: alloc::vec![0; width as usize * height as usize],
            dc: None,
            eviction: 0,
        }
    }
}

impl Drop for Texture {
    fn drop(&mut self) {
        MEMORY.fetch_sub(self.width as u64 * self.height as u64 * 4, Ordering::Relaxed);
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

/// The `ID3D11Texture2D` pointer of our texture behind `p` (any of its
/// interface pointers), without a new reference.
fn texture_of(p: u64) -> Option<u64> {
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { (p as *const *const ()).read() };
    (0..3).find(|&k| vt == Texture::VTABLES[k]).map(|k| p - 8 * k as u64)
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
    if !texture_ok(w, h, 1, 1, format, 1) {
        return None;
    }
    com::add_ref(device);
    let mut t = Texture::new(device, w, h, format);
    t.bind = BIND_RENDER_TARGET | BIND_SHADER_RESOURCE;
    t.swap = true;
    if gdi_compatible {
        t.misc = MISC_GDI_COMPATIBLE;
    }
    Some(make(t))
}

/// The pixels of a swap chain buffer and its width.
pub fn buffer_pixels(tex: u64) -> Option<(&'static [u32], u32)> {
    let t = data::<Texture, 0>(tex);
    Some((&t.pixels, t.width))
}

/// After a present: each buffer takes the next one's pixels, and the last
/// one the presented pixels.
pub fn rotate_buffers(buffers: &[u64]) {
    if buffers.len() < 2 {
        return;
    }
    let mut first = core::mem::take(&mut data::<Texture, 0>(buffers[0]).pixels);
    for i in (1..buffers.len()).rev() {
        first = core::mem::replace(&mut data::<Texture, 0>(buffers[i]).pixels, first);
    }
    data::<Texture, 0>(buffers[0]).pixels = first;
}

fn tex(this: u64) -> &'static mut Texture {
    data::<Texture, 0>(this)
}

extern "win64" fn t_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = tex(this).device;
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
    guarded(|| tex(this).eviction = p);
}

extern "win64" fn t_get_eviction(this: u64) -> u32 {
    guarded(|| tex(this).eviction)
}

/// `GetDesc`: a `D3D11_TEXTURE2D_DESC`.
extern "win64" fn t_desc(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    guarded(|| {
        let t = tex(this);
        for (i, v) in [t.width, t.height, 1, 1, t.format, 1, 0, t.usage, t.bind, t.cpu, t.misc]
            .iter()
            .enumerate()
        {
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

/// `Map`: only textures made for the CPU can be read or written here.
extern "win64" fn u_map(this: u64, out: u64, _flags: u32) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let t = surf::<1>(this);
        if t.cpu == 0 || t.swap {
            return DXGI_ERROR_INVALID_CALL;
        }
        wr32(out, 0, t.width * 4);
        wr64(out, 8, t.pixels.as_mut_ptr() as u64);
        S_OK
    })
}

extern "win64" fn u_unmap(this: u64) -> HRESULT {
    guarded(|| if surf::<1>(this).cpu == 0 { DXGI_ERROR_INVALID_CALL } else { S_OK })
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
        let mut b = gdi::Bitmap::new(t.width as i32, t.height as i32, false, true);
        if discard == 0 {
            // SAFETY: the bitmap holds width * height pixels, as the texture.
            let bits = unsafe { core::slice::from_raw_parts_mut(b.bits(), t.pixels.len()) };
            for (d, s) in bits.iter_mut().zip(&t.pixels) {
                *d = s & 0x00ff_ffff;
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
        if let Some(gdi::Object::Bitmap(b)) = gdi::get(bitmap) {
            // SAFETY: as in `u_get_dc`.
            let bits = unsafe { core::slice::from_raw_parts(b.bits(), t.pixels.len()) };
            for (d, s) in t.pixels.iter_mut().zip(bits) {
                *d = s | 0xff00_0000;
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

// ---- Render target views ----------------------------------------------------------

pub struct Rtv {
    /// The texture's `ID3D11Texture2D` pointer (a reference).
    texture: u64,
    format: u32,
}

impl Drop for Rtv {
    fn drop(&mut self) {
        com::release(self.texture);
    }
}

impl Com for Rtv {
    const VTABLES: [*const (); 4] = [
        &RTV_VTABLE as *const VTable<9> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_ID3D11RENDERTARGETVIEW, IID_ID3D11VIEW, IID_ID3D11DEVICECHILD]
            .contains(iid)
            .then_some(0)
    }
}

fn is_rtv(p: u64) -> bool {
    // SAFETY: an interface pointer: its first word is its vtable.
    p != 0 && unsafe { (p as *const *const ()).read() } == Rtv::VTABLES[0]
}

extern "win64" fn v_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = tex(data::<Rtv, 0>(this).texture).device;
        com::add_ref(d);
        put(out, d);
    })
}

extern "win64" fn v_resource(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let t = data::<Rtv, 0>(this).texture;
        com::add_ref(t);
        put(out, t);
    })
}

/// `GetDesc`: a `D3D11_RENDER_TARGET_VIEW_DESC` of mip level 0.
extern "win64" fn v_desc(this: u64, out: u64) {
    if out == 0 {
        return;
    }
    let format = guarded(|| data::<Rtv, 0>(this).format);
    zero(out, 20);
    wr32(out, 0, format);
    wr32(out, 4, RTV_DIMENSION_TEXTURE2D);
}

static RTV_VTABLE: VTable<9> = VTable([
    query::<Rtv, 0> as *const (),
    add_ref::<Rtv, 0> as *const (),
    release::<Rtv, 0> as *const (),
    v_device as *const (),
    get_private::<Rtv, 0> as *const (),
    set_private::<Rtv, 0> as *const (),
    set_private_unknown::<Rtv, 0> as *const (),
    v_resource as *const (),
    v_desc as *const (),
]);

// ---- The immediate context ---------------------------------------------------------

pub struct Context {
    /// The device's `ID3D11Device` pointer (no reference: the device holds
    /// the context).
    device: u64,
    /// The bound render target views (a reference each).
    targets: Vec<u64>,
}

impl Drop for Context {
    fn drop(&mut self) {
        for t in self.targets.drain(..) {
            com::release(t);
        }
    }
}

impl Com for Context {
    const VTABLES: [*const (); 4] = [
        &CONTEXT_VTABLE as *const VTable<115> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_ID3D11DEVICECONTEXT, IID_ID3D11DEVICECHILD].contains(iid).then_some(0)
    }
}

fn ctx(this: u64) -> &'static mut Context {
    data::<Context, 0>(this)
}

extern "win64" fn c_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = ctx(this).device;
        com::add_ref(d);
        put(out, d);
    })
}

/// `ClearRenderTargetView`: every pixel of the view gets the colour.
extern "win64" fn c_clear_rtv(_this: u64, view: u64, colour: u64) {
    if colour == 0 {
        return;
    }
    let rgba: [f32; 4] = core::array::from_fn(|i| f32::from_bits(rd32(colour, 4 * i as u64)));
    guarded(|| {
        if !is_rtv(view) {
            return;
        }
        let v = data::<Rtv, 0>(view);
        let p = pack(v.format, rgba);
        tex(v.texture).pixels.fill(p);
    })
}

extern "win64" fn c_set_targets(this: u64, n: u32, views: u64, _depth: u64) {
    guarded(|| {
        let mut list = Vec::new();
        for i in 0..n.min(8) as u64 {
            let v = if views == 0 { 0 } else { rd64(views, 8 * i) };
            if v != 0 {
                com::add_ref(v);
            }
            list.push(v);
        }
        for t in core::mem::replace(&mut ctx(this).targets, list) {
            if t != 0 {
                com::release(t);
            }
        }
    })
}

extern "win64" fn c_get_targets(this: u64, n: u32, views: u64, depth: *mut u64) {
    guarded(|| {
        let targets = &ctx(this).targets;
        if views != 0 {
            for i in 0..n as usize {
                let v = targets.get(i).copied().unwrap_or(0);
                if v != 0 {
                    com::add_ref(v);
                }
                wr64(views, 8 * i as u64, v);
            }
        }
        if !depth.is_null() {
            put(depth, 0);
        }
    })
}

extern "win64" fn c_clear_state(this: u64) {
    c_set_targets(this, 0, 0, 0);
}

extern "win64" fn c_flush(_this: u64) {}

/// `GetType`: `D3D11_DEVICE_CONTEXT_IMMEDIATE`; `GetContextFlags`: none.
extern "win64" fn c_zero(_this: u64) -> u32 {
    0
}

static CONTEXT_VTABLE: VTable<115> = VTable([
    query::<Context, 0> as *const (),
    add_ref::<Context, 0> as *const (),
    release::<Context, 0> as *const (),
    c_device as *const (),
    get_private::<Context, 0> as *const (),
    set_private::<Context, 0> as *const (),
    set_private_unknown::<Context, 0> as *const (),
    missing!("ID3D11DeviceContext::VSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::PSSetShaderResources"),
    missing!("ID3D11DeviceContext::PSSetShader"),
    missing!("ID3D11DeviceContext::PSSetSamplers"),
    missing!("ID3D11DeviceContext::VSSetShader"),
    missing!("ID3D11DeviceContext::DrawIndexed"),
    missing!("ID3D11DeviceContext::Draw"),
    missing!("ID3D11DeviceContext::Map"),
    missing!("ID3D11DeviceContext::Unmap"),
    missing!("ID3D11DeviceContext::PSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::IASetInputLayout"),
    missing!("ID3D11DeviceContext::IASetVertexBuffers"),
    missing!("ID3D11DeviceContext::IASetIndexBuffer"),
    missing!("ID3D11DeviceContext::DrawIndexedInstanced"),
    missing!("ID3D11DeviceContext::DrawInstanced"),
    missing!("ID3D11DeviceContext::GSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::GSSetShader"),
    missing!("ID3D11DeviceContext::IASetPrimitiveTopology"),
    missing!("ID3D11DeviceContext::VSSetShaderResources"),
    missing!("ID3D11DeviceContext::VSSetSamplers"),
    missing!("ID3D11DeviceContext::Begin"),
    missing!("ID3D11DeviceContext::End"),
    missing!("ID3D11DeviceContext::GetData"),
    missing!("ID3D11DeviceContext::SetPredication"),
    missing!("ID3D11DeviceContext::GSSetShaderResources"),
    missing!("ID3D11DeviceContext::GSSetSamplers"),
    c_set_targets as *const (),
    missing!("ID3D11DeviceContext::OMSetRenderTargetsAndUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::OMSetBlendState"),
    missing!("ID3D11DeviceContext::OMSetDepthStencilState"),
    missing!("ID3D11DeviceContext::SOSetTargets"),
    missing!("ID3D11DeviceContext::DrawAuto"),
    missing!("ID3D11DeviceContext::DrawIndexedInstancedIndirect"),
    missing!("ID3D11DeviceContext::DrawInstancedIndirect"),
    missing!("ID3D11DeviceContext::Dispatch"),
    missing!("ID3D11DeviceContext::DispatchIndirect"),
    missing!("ID3D11DeviceContext::RSSetState"),
    missing!("ID3D11DeviceContext::RSSetViewports"),
    missing!("ID3D11DeviceContext::RSSetScissorRects"),
    missing!("ID3D11DeviceContext::CopySubresourceRegion"),
    missing!("ID3D11DeviceContext::CopyResource"),
    missing!("ID3D11DeviceContext::UpdateSubresource"),
    missing!("ID3D11DeviceContext::CopyStructureCount"),
    c_clear_rtv as *const (),
    missing!("ID3D11DeviceContext::ClearUnorderedAccessViewUint"),
    missing!("ID3D11DeviceContext::ClearUnorderedAccessViewFloat"),
    missing!("ID3D11DeviceContext::ClearDepthStencilView"),
    missing!("ID3D11DeviceContext::GenerateMips"),
    missing!("ID3D11DeviceContext::SetResourceMinLOD"),
    missing!("ID3D11DeviceContext::GetResourceMinLOD"),
    missing!("ID3D11DeviceContext::ResolveSubresource"),
    missing!("ID3D11DeviceContext::ExecuteCommandList"),
    missing!("ID3D11DeviceContext::HSSetShaderResources"),
    missing!("ID3D11DeviceContext::HSSetShader"),
    missing!("ID3D11DeviceContext::HSSetSamplers"),
    missing!("ID3D11DeviceContext::HSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::DSSetShaderResources"),
    missing!("ID3D11DeviceContext::DSSetShader"),
    missing!("ID3D11DeviceContext::DSSetSamplers"),
    missing!("ID3D11DeviceContext::DSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::CSSetShaderResources"),
    missing!("ID3D11DeviceContext::CSSetUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::CSSetShader"),
    missing!("ID3D11DeviceContext::CSSetSamplers"),
    missing!("ID3D11DeviceContext::CSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::VSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::PSGetShaderResources"),
    missing!("ID3D11DeviceContext::PSGetShader"),
    missing!("ID3D11DeviceContext::PSGetSamplers"),
    missing!("ID3D11DeviceContext::VSGetShader"),
    missing!("ID3D11DeviceContext::PSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::IAGetInputLayout"),
    missing!("ID3D11DeviceContext::IAGetVertexBuffers"),
    missing!("ID3D11DeviceContext::IAGetIndexBuffer"),
    missing!("ID3D11DeviceContext::GSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::GSGetShader"),
    missing!("ID3D11DeviceContext::IAGetPrimitiveTopology"),
    missing!("ID3D11DeviceContext::VSGetShaderResources"),
    missing!("ID3D11DeviceContext::VSGetSamplers"),
    missing!("ID3D11DeviceContext::GetPredication"),
    missing!("ID3D11DeviceContext::GSGetShaderResources"),
    missing!("ID3D11DeviceContext::GSGetSamplers"),
    c_get_targets as *const (),
    missing!("ID3D11DeviceContext::OMGetRenderTargetsAndUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::OMGetBlendState"),
    missing!("ID3D11DeviceContext::OMGetDepthStencilState"),
    missing!("ID3D11DeviceContext::SOGetTargets"),
    missing!("ID3D11DeviceContext::RSGetState"),
    missing!("ID3D11DeviceContext::RSGetViewports"),
    missing!("ID3D11DeviceContext::RSGetScissorRects"),
    missing!("ID3D11DeviceContext::HSGetShaderResources"),
    missing!("ID3D11DeviceContext::HSGetShader"),
    missing!("ID3D11DeviceContext::HSGetSamplers"),
    missing!("ID3D11DeviceContext::HSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::DSGetShaderResources"),
    missing!("ID3D11DeviceContext::DSGetShader"),
    missing!("ID3D11DeviceContext::DSGetSamplers"),
    missing!("ID3D11DeviceContext::DSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::CSGetShaderResources"),
    missing!("ID3D11DeviceContext::CSGetUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::CSGetShader"),
    missing!("ID3D11DeviceContext::CSGetSamplers"),
    missing!("ID3D11DeviceContext::CSGetConstantBuffers"),
    c_clear_state as *const (),
    c_flush as *const (),
    c_zero as *const (),
    c_zero as *const (),
    missing!("ID3D11DeviceContext::FinishCommandList"),
]);
