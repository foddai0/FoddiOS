//! Direct3D 11 (d3d11.dll): creating a device, the device's methods and
//! its DXGI side (days 31 and 32 of the Windows plan, ADR-0120 and
//! ADR-0089). Resources and views are in `d3d11res`, the immediate context
//! in `d3d11ctx`. Written from Microsoft's public documentation of
//! Direct3D 11.
//!
//! Everything is drawn by the CPU. Methods FoddiOS does not provide yet
//! are reported when called (ADR-0087), with their interface and name, and
//! the program ends; the next days of the plan fill them in.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, E_POINTER, Guid, HRESULT, S_FALSE, S_OK, VTable, guarded};
use super::d3d11ctx;
use super::d3d11res::{self, Kind, TexDesc, new_buffer, new_texture, new_view, support};
pub use super::d3d11res::{
    Texture, buffer_pixels, memory_used, new_swap_buffer, rotate_buffers, unorm8,
};
use super::d3d11state;
use super::dxgi::{
    self, Com, DXGI_ERROR_UNSUPPORTED, IID_IDXGIDEVICE, IID_IDXGIDEVICE1, IID_IDXGIOBJECT, add_ref,
    data, get_private, give, make, missing, put, query, rd32, rd64, release, set_private,
    set_private_unknown, wr32, zero,
};
use super::exports;
use libfoddi::println;

exports! {
    D3D11CreateDevice, D3D11CreateDeviceAndSwapChain,
}

const E_FAIL: HRESULT = 0x8000_4005_u32 as i32;
const DXGI_ERROR_SDK_COMPONENT_MISSING: HRESULT = 0x887a_002d_u32 as i32;

const IID_ID3D11DEVICE: Guid =
    Guid::new(0xdb6f6ddb, 0xac77, 0x4e88, [0x82, 0x53, 0x81, 0x9d, 0xf9, 0xbb, 0xf1, 0x40]);

const DRIVER_TYPE_UNKNOWN: u32 = 0;
const DRIVER_TYPE_HARDWARE: u32 = 1;
const DRIVER_TYPE_WARP: u32 = 5;
const CREATE_DEVICE_DEBUG: u32 = 2;
/// The newest feature level the device reports, 11_1.
const MAX_LEVEL: u32 = 0xb100;
/// The levels tried when the program passes none.
const DEFAULT_LEVELS: [u32; 6] = [0xb000, 0xa100, 0xa000, 0x9300, 0x9200, 0x9100];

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
    let context = d3d11ctx::new_context(device);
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

/// `CreateBuffer`: a `D3D11_BUFFER_DESC` and the optional first contents.
extern "win64" fn d_create_buffer(this: u64, desc: u64, initial: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    let d: [u32; 6] = core::array::from_fn(|i| rd32(desc, 4 * i as u64));
    if d[0] == 0 || d[0] > 1 << 30 {
        return E_INVALIDARG;
    }
    if out.is_null() {
        return S_FALSE;
    }
    put(out, 0);
    let src = if initial == 0 { 0 } else { rd64(initial, 0) };
    if d[1] == d3d11res::USAGE_IMMUTABLE && src == 0 {
        return E_INVALIDARG;
    }
    // SAFETY: the program's first contents hold the buffer's size.
    let first =
        (src != 0).then(|| unsafe { core::slice::from_raw_parts(src as *const u8, d[0] as usize) });
    guarded(|| put(out, new_buffer(this, d, first)));
    S_OK
}

/// `CreateTexture2D`: a `D3D11_TEXTURE2D_DESC` and the optional first
/// contents of each subresource (`D3D11_SUBRESOURCE_DATA`).
extern "win64" fn d_create_texture2d(this: u64, desc: u64, initial: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    let f: [u32; 11] = core::array::from_fn(|i| rd32(desc, 4 * i as u64));
    let [width, height, mips, array, format, samples, _quality, usage, bind, cpu, misc] = f;
    let d = TexDesc { width, height, mips, array, format, usage, bind, cpu, misc };
    if samples != 1 || d3d11res::format(format).is_none() {
        println!(
            "winrun: CreateTexture2D of format {format} with {samples} sample(s) is not supported yet"
        );
        return E_INVALIDARG;
    }
    if usage == d3d11res::USAGE_IMMUTABLE && initial == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let Some(tex) = new_texture(this, d, false) else {
            println!(
                "winrun: CreateTexture2D {width}x{height}, {mips} level(s), {array} slice(s) was refused"
            );
            return E_INVALIDARG;
        };
        if out.is_null() {
            com::release(tex);
            return S_FALSE;
        }
        if initial != 0 {
            let res = d3d11res::Res::Texture(tex);
            for i in 0..res.subresources() {
                let at = initial + 16 * i as u64;
                let (src, pitch) = (rd64(at, 0), rd32(at, 8) as usize);
                let Some(r) = res.region(i) else { continue };
                if src == 0 {
                    continue;
                }
                let row = r.sub.width.div_ceil(r.fmt.block) as usize * r.fmt.bytes as usize;
                for y in 0..r.sub.rows as usize {
                    // SAFETY: the program's rows, `pitch` apart, and the
                    // subresource's rows inside the texture's memory.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            (src as *const u8).add(y * pitch),
                            r.base.add(r.sub.offset + y * r.sub.pitch as usize),
                            row,
                        )
                    };
                }
            }
        }
        put(out, tex);
        S_OK
    })
}

fn create_view(kind: Kind, resource: u64, desc: u64, out: *mut u64) -> HRESULT {
    if resource == 0 {
        return E_INVALIDARG;
    }
    guarded(|| match new_view(kind, resource, desc) {
        Ok(v) => {
            if out.is_null() {
                com::release(v);
                S_FALSE
            } else {
                put(out, v);
                S_OK
            }
        }
        Err(e) => {
            println!(
                "winrun: a {} view was refused",
                match kind {
                    Kind::Target => "render target",
                    Kind::Shader => "shader resource",
                    Kind::Depth => "depth-stencil",
                }
            );
            if !out.is_null() {
                put(out, 0);
            }
            e
        }
    })
}

extern "win64" fn d_create_rtv(_this: u64, resource: u64, desc: u64, out: *mut u64) -> HRESULT {
    create_view(Kind::Target, resource, desc, out)
}

extern "win64" fn d_create_srv(_this: u64, resource: u64, desc: u64, out: *mut u64) -> HRESULT {
    create_view(Kind::Shader, resource, desc, out)
}

extern "win64" fn d_create_dsv(_this: u64, resource: u64, desc: u64, out: *mut u64) -> HRESULT {
    create_view(Kind::Depth, resource, desc, out)
}

extern "win64" fn d_check_format(_this: u64, format: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let s = support(format);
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
    unsafe { out.write_unaligned((count == 1 && support(format) != 0) as u32) };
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
    d_create_buffer as *const (),
    missing!("ID3D11Device::CreateTexture1D"),
    d_create_texture2d as *const (),
    missing!("ID3D11Device::CreateTexture3D"),
    d_create_srv as *const (),
    missing!("ID3D11Device::CreateUnorderedAccessView"),
    d_create_rtv as *const (),
    d_create_dsv as *const (),
    d3d11state::create_input_layout as *const (),
    d3d11state::create_vertex_shader as *const (),
    missing!("ID3D11Device::CreateGeometryShader"),
    missing!("ID3D11Device::CreateGeometryShaderWithStreamOutput"),
    d3d11state::create_pixel_shader as *const (),
    missing!("ID3D11Device::CreateHullShader"),
    missing!("ID3D11Device::CreateDomainShader"),
    missing!("ID3D11Device::CreateComputeShader"),
    missing!("ID3D11Device::CreateClassLinkage"),
    d3d11state::create_blend_state as *const (),
    d3d11state::create_depth_state as *const (),
    d3d11state::create_rasterizer_state as *const (),
    d3d11state::create_sampler_state as *const (),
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
