//! DXGI (dxgi.dll): factories, the adapter, its output and swap chains on
//! windows, written from Microsoft's public documentation of DXGI (day 31
//! of the Windows plan, ADR-0088).
//!
//! There is one adapter, a software one: FoddiOS draws Direct3D with the
//! CPU (`d3d11`). Its one output is the screen. A swap chain keeps its
//! buffers as 32-bit pixels; `Present` draws the back buffer into the
//! window's client area through GDI (stretched, or not, as the swap chain
//! asks) and shows it. With the flip models the buffers rotate on each
//! present, as Direct3D 11's buffer renaming does: buffer 0 is always the
//! one to draw into next. Full-screen modes, gamma, output duplication,
//! stereo and composition swap chains are not provided; they answer with
//! the errors DXGI documents for an unsupported request.
//!
//! The objects here have one vtable per interface family (`Obj`): the
//! later interfaces of a family (`IDXGIFactory6` over `IDXGIFactory`) only
//! add methods, so one vtable serves them all.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{
    self, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, Guid, HRESULT, IID_IUNKNOWN, S_OK,
    VTable, guarded, read_guid,
};
use super::d3d11;
use super::exports;
use crate::gdi;
use crate::user;
use alloc::boxed::Box;
use alloc::vec::Vec;
use libfoddi::println;

exports! {
    CreateDXGIFactory, CreateDXGIFactory1, CreateDXGIFactory2, DXGIGetDebugInterface1,
    DXGIDeclareAdapterRemovalSupport,
}

pub const DXGI_ERROR_INVALID_CALL: HRESULT = 0x887a_0001_u32 as i32;
pub const DXGI_ERROR_NOT_FOUND: HRESULT = 0x887a_0002_u32 as i32;
pub const DXGI_ERROR_MORE_DATA: HRESULT = 0x887a_0003_u32 as i32;
pub const DXGI_ERROR_UNSUPPORTED: HRESULT = 0x887a_0004_u32 as i32;
const DXGI_ERROR_FRAME_STATISTICS_DISJOINT: HRESULT = 0x887a_000b_u32 as i32;
const DXGI_ERROR_NOT_CURRENTLY_AVAILABLE: HRESULT = 0x887a_0022_u32 as i32;
const DXGI_STATUS_OCCLUDED: HRESULT = 0x087a_0001;
const E_NOTIMPL: HRESULT = 0x8000_4001_u32 as i32;

// ---- Interface identifiers -------------------------------------------------------

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

pub const IID_IDXGIOBJECT: Guid =
    guid(0xaec22fb8, 0x76f3, 0x4639, [0x9b, 0xe0, 0x28, 0xeb, 0x43, 0xa6, 0x7a, 0x2e]);
pub const IID_IDXGIDEVICESUBOBJECT: Guid =
    guid(0x3d3e0379, 0xf9de, 0x4d58, [0xbb, 0x6c, 0x18, 0xd6, 0x29, 0x92, 0xf1, 0xa6]);
pub const IID_IDXGIRESOURCE: Guid =
    guid(0x035f3ab4, 0x482e, 0x4e50, [0xb4, 0x1f, 0x8a, 0x7f, 0x8b, 0xd8, 0x96, 0x0b]);
pub const IID_IDXGISURFACE: Guid =
    guid(0xcafcb56c, 0x6ac3, 0x4889, [0xbf, 0x47, 0x9e, 0x23, 0xbb, 0xd2, 0x60, 0xec]);
pub const IID_IDXGISURFACE1: Guid =
    guid(0x4ae63092, 0x6327, 0x4c1b, [0x80, 0xae, 0xbf, 0xe1, 0x2e, 0xa3, 0x2b, 0x86]);
pub const IID_IDXGIDEVICE: Guid =
    guid(0x54ec77fa, 0x1377, 0x44e6, [0x8c, 0x32, 0x88, 0xfd, 0x5f, 0x44, 0xc8, 0x4c]);
pub const IID_IDXGIDEVICE1: Guid =
    guid(0x77db970f, 0x6276, 0x48ba, [0xba, 0x28, 0x07, 0x01, 0x43, 0xb4, 0x39, 0x2c]);

const FACTORY_IIDS: [Guid; 7] = [
    guid(0x7b7166ec, 0x21c7, 0x44ae, [0xb2, 0x1a, 0xc9, 0xae, 0x32, 0x1a, 0xe3, 0x69]),
    guid(0x770aae78, 0xf26f, 0x4dba, [0xa8, 0x29, 0x25, 0x3c, 0x83, 0xd1, 0xb3, 0x87]),
    guid(0x50c83a1c, 0xe072, 0x4c48, [0x87, 0xb0, 0x36, 0x30, 0xfa, 0x36, 0xa6, 0xd0]),
    guid(0x25483823, 0xcd46, 0x4c7d, [0x86, 0xca, 0x47, 0xaa, 0x95, 0xb8, 0x37, 0xbd]),
    guid(0x1bc6ea02, 0xef36, 0x464f, [0xbf, 0x0c, 0x21, 0xca, 0x39, 0xe5, 0x16, 0x8a]),
    guid(0x7632e1f5, 0xee65, 0x4dca, [0x87, 0xfd, 0x84, 0xcd, 0x75, 0xf8, 0x83, 0x8d]),
    guid(0xc1b6694f, 0xff09, 0x44a9, [0xb0, 0x3c, 0x77, 0x90, 0x0a, 0x0a, 0x1d, 0x17]),
];
const ADAPTER_IIDS: [Guid; 5] = [
    guid(0x2411e7e1, 0x12ac, 0x4ccf, [0xbd, 0x14, 0x97, 0x98, 0xe8, 0x53, 0x4d, 0xc0]),
    guid(0x29038f61, 0x3839, 0x4626, [0x91, 0xfd, 0x08, 0x68, 0x79, 0x01, 0x1a, 0x05]),
    guid(0x0aa1ae0a, 0xfa0e, 0x4b84, [0x86, 0x44, 0xe0, 0x5f, 0xf8, 0xe5, 0xac, 0xb5]),
    guid(0x645967a4, 0x1392, 0x4310, [0xa7, 0x98, 0x80, 0x53, 0xce, 0x3e, 0x93, 0xfd]),
    guid(0x3c8d99d1, 0x4fbf, 0x4181, [0xa8, 0x2c, 0xaf, 0x66, 0xbf, 0x7b, 0xd2, 0x4e]),
];
const OUTPUT_IIDS: [Guid; 7] = [
    guid(0xae02eedb, 0xc735, 0x4690, [0x8d, 0x52, 0x5a, 0x8d, 0xc2, 0x02, 0x13, 0xaa]),
    guid(0x00cddea8, 0x939b, 0x4b83, [0xa3, 0x40, 0xa6, 0x85, 0x22, 0x66, 0x66, 0xcc]),
    guid(0x595e39d1, 0x2724, 0x4663, [0x99, 0xb1, 0xda, 0x96, 0x9d, 0xe2, 0x83, 0x64]),
    guid(0x8a6bb301, 0x7e7e, 0x41f4, [0xa8, 0xe0, 0x5b, 0x32, 0xf7, 0xf9, 0x9b, 0x18]),
    guid(0xdc7dca35, 0x2196, 0x414d, [0x9f, 0x53, 0x61, 0x78, 0x84, 0x03, 0x2a, 0x60]),
    guid(0x80a07424, 0xab52, 0x42eb, [0x83, 0x3c, 0x0c, 0x42, 0xfd, 0x28, 0x2d, 0x98]),
    guid(0x068346e8, 0xaaec, 0x4b84, [0xad, 0xd7, 0x13, 0x7f, 0x51, 0x3f, 0x77, 0xa1]),
];
const SWAP_CHAIN_IIDS: [Guid; 5] = [
    guid(0x310d36a0, 0xd2e7, 0x4c0a, [0xaa, 0x04, 0x6a, 0x9d, 0x23, 0xb8, 0x88, 0x6a]),
    guid(0x790a45f7, 0x0d42, 0x4876, [0x98, 0x3a, 0x0a, 0x55, 0xcf, 0xe6, 0xf4, 0xaa]),
    guid(0xa8be2ac4, 0x199f, 0x4946, [0xb3, 0x31, 0x79, 0x59, 0x9f, 0xb9, 0x8d, 0xe7]),
    guid(0x94d99bdb, 0xf1f8, 0x4ab0, [0xb2, 0x36, 0x7d, 0xa0, 0x17, 0x0e, 0xda, 0xb1]),
    guid(0x3d585d5a, 0xbd4a, 0x489e, [0xb1, 0xf4, 0x3d, 0xbc, 0xb6, 0x45, 0x2f, 0xfb]),
];

// ---- Formats ---------------------------------------------------------------------

pub const FORMAT_UNKNOWN: u32 = 0;
pub const FORMAT_R8G8B8A8_UNORM_SRGB: u32 = 29;
pub const FORMAT_B8G8R8A8_UNORM: u32 = 87;
pub const FORMAT_B8G8R8A8_UNORM_SRGB: u32 = 91;

/// The 32-bit formats FoddiOS stores and presents (four 8-bit channels).
pub fn is_rgba8(format: u32) -> bool {
    matches!(format, 27..=29 | 87 | 88 | 90 | 91)
}

/// Blue in the low byte (the order of the display's pixels).
pub fn is_bgra(format: u32) -> bool {
    matches!(format, 87 | 88 | 90 | 91)
}

/// A stored pixel as the display's 0x00RRGGBB.
pub fn to_display(format: u32, p: u32) -> u32 {
    if is_bgra(format) {
        p & 0x00ff_ffff
    } else {
        ((p & 0xff) << 16) | (p & 0xff00) | ((p >> 16) & 0xff)
    }
}

// ---- Memory of the program -------------------------------------------------------

pub(super) fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: the program passed a structure that holds this field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

pub(super) fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd32`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

pub(super) fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: the program passed a structure that holds this field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

pub(super) fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

pub(super) fn zero(p: u64, len: usize) {
    // SAFETY: the program passed `len` bytes.
    unsafe { core::ptr::write_bytes(p as *mut u8, 0, len) }
}

/// Writes a NUL-terminated UTF-16 string into a field of `cap` characters.
fn wr_wide(p: u64, off: u64, cap: usize, text: &str) {
    for (i, c) in text.encode_utf16().take(cap - 1).chain(core::iter::once(0)).enumerate() {
        // SAFETY: inside the field of `cap` characters.
        unsafe { ((p + off) as *mut u16).add(i).write_unaligned(c) };
    }
}

pub(super) fn put(out: *mut u64, v: u64) {
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(v) };
}

// ---- Objects with several interface pointers -------------------------------------

/// What an object's type says about its interfaces.
pub(super) trait Com: Sized + 'static {
    /// The vtables of its interface pointers (unused ones are null).
    const VTABLES: [*const (); 4];
    /// The interface pointer that answers `iid`, if any.
    fn interface(iid: &Guid) -> Option<usize>;
}

/// Data the program attached with `SetPrivateData(Interface)`.
enum Private {
    Bytes(Vec<u8>),
    Unknown(u64),
}

impl Drop for Private {
    fn drop(&mut self) {
        if let Private::Unknown(p) = *self
            && p != 0
        {
            com::release(p);
        }
    }
}

/// A COM object of DXGI or Direct3D: its interface pointers (one vtable
/// pointer each, 8 bytes apart), its count and its data.
#[repr(C)]
pub(super) struct Obj<T> {
    vt: [*const (); 4],
    refs: u32,
    private: Vec<(Guid, Private)>,
    pub data: T,
}

/// A new object with one reference: its first interface pointer.
pub(super) fn make<T: Com>(data: T) -> u64 {
    Box::into_raw(Box::new(Obj { vt: T::VTABLES, refs: 1, private: Vec::new(), data })) as u64
}

/// The object behind interface pointer `K` of a `T`.
///
/// # Safety
/// `this` is interface pointer `K` of a live `Obj<T>`; the winrun lock is
/// held.
pub(super) unsafe fn obj<'a, T: Com, const K: usize>(this: u64) -> &'a mut Obj<T> {
    // SAFETY: as the caller promises.
    unsafe { &mut *((this - 8 * K as u64) as *mut Obj<T>) }
}

/// The data of interface pointer `K` of a `T`.
pub(super) fn data<'a, T: Com, const K: usize>(this: u64) -> &'a mut T {
    // SAFETY: the methods of `T`'s vtable `K` get its interface pointer `K`.
    unsafe { &mut obj::<T, K>(this).data }
}

/// The interface pointer `k` of the object of interface pointer `K`.
pub(super) fn sibling<const K: usize>(this: u64, k: usize) -> u64 {
    this - 8 * K as u64 + 8 * k as u64
}

pub(super) extern "win64" fn query<T: Com, const K: usize>(
    this: u64,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(g) = read_guid(iid) else {
        put(out, 0);
        return E_POINTER;
    };
    let k = if g == IID_IUNKNOWN { Some(0) } else { T::interface(&g) };
    match k {
        Some(k) => {
            add_ref::<T, K>(this);
            put(out, sibling::<K>(this, k));
            S_OK
        }
        None => {
            put(out, 0);
            E_NOINTERFACE
        }
    }
}

pub(super) extern "win64" fn add_ref<T: Com, const K: usize>(this: u64) -> u32 {
    guarded(|| {
        // SAFETY: interface pointer K of one of our T objects.
        let o = unsafe { obj::<T, K>(this) };
        o.refs += 1;
        o.refs
    })
}

pub(super) extern "win64" fn release<T: Com, const K: usize>(this: u64) -> u32 {
    guarded(|| {
        // SAFETY: interface pointer K of one of our T objects.
        let o = unsafe { obj::<T, K>(this) };
        o.refs -= 1;
        let left = o.refs;
        if left == 0 {
            let base = this - 8 * K as u64;
            // SAFETY: made by Box::into_raw in `make`; no reference is left.
            drop(unsafe { Box::from_raw(base as *mut Obj<T>) });
        }
        left
    })
}

/// The references held on an object (for `ResizeBuffers`' check).
pub(super) fn refs_of<T: Com>(first: u64) -> u32 {
    // SAFETY: the first interface pointer of one of our T objects.
    unsafe { obj::<T, 0>(first) }.refs
}

pub(super) extern "win64" fn set_private<T: Com, const K: usize>(
    this: u64,
    g: *const Guid,
    size: u32,
    bytes: *const u8,
) -> HRESULT {
    let Some(g) = read_guid(g) else { return E_INVALIDARG };
    guarded(|| {
        // SAFETY: interface pointer K of one of our T objects.
        let o = unsafe { obj::<T, K>(this) };
        o.private.retain(|(k, _)| *k != g);
        if size != 0 && !bytes.is_null() {
            // SAFETY: the program passed `size` bytes.
            let b = unsafe { core::slice::from_raw_parts(bytes, size as usize) }.to_vec();
            o.private.push((g, Private::Bytes(b)));
        }
        S_OK
    })
}

pub(super) extern "win64" fn set_private_unknown<T: Com, const K: usize>(
    this: u64,
    g: *const Guid,
    unknown: u64,
) -> HRESULT {
    let Some(g) = read_guid(g) else { return E_INVALIDARG };
    guarded(|| {
        if unknown != 0 {
            com::add_ref(unknown);
        }
        // SAFETY: interface pointer K of one of our T objects.
        let o = unsafe { obj::<T, K>(this) };
        o.private.retain(|(k, _)| *k != g);
        if unknown != 0 {
            o.private.push((g, Private::Unknown(unknown)));
        }
        S_OK
    })
}

pub(super) extern "win64" fn get_private<T: Com, const K: usize>(
    this: u64,
    g: *const Guid,
    size: *mut u32,
    out: *mut u8,
) -> HRESULT {
    let Some(g) = read_guid(g) else { return E_INVALIDARG };
    if size.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        // SAFETY: interface pointer K of one of our T objects.
        let o = unsafe { obj::<T, K>(this) };
        // SAFETY: the program passed the size of its buffer.
        let cap = unsafe { size.read_unaligned() };
        let Some((_, p)) = o.private.iter().find(|(k, _)| *k == g) else {
            // SAFETY: as above.
            unsafe { size.write_unaligned(0) };
            return DXGI_ERROR_NOT_FOUND;
        };
        let (bytes, unknown): (&[u8], u64) = match p {
            Private::Bytes(b) => (b, 0),
            Private::Unknown(u) => (&[], *u),
        };
        let need = if unknown != 0 { 8 } else { bytes.len() as u32 };
        // SAFETY: as above.
        unsafe { size.write_unaligned(need) };
        if out.is_null() {
            return S_OK;
        }
        if cap < need {
            return DXGI_ERROR_MORE_DATA;
        }
        if unknown != 0 {
            com::add_ref(unknown);
            // SAFETY: room for a pointer, checked above.
            unsafe { (out as *mut u64).write_unaligned(unknown) };
        } else {
            // SAFETY: room for the bytes, checked above.
            unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
        }
        S_OK
    })
}

/// Hands out a new reference to interface pointer `p` as `iid`.
pub(super) fn give(p: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    com::query_interface(p, &read_guid(iid).unwrap_or_default(), out)
}

/// Builds the vtable entries of a method the program may call that FoddiOS
/// does not provide yet: the call is reported (ADR-0087) and the program
/// ends.
macro_rules! missing {
    ($name:literal) => {{
        extern "win64" fn method() {
            $crate::api::dxgi::method_missing($name)
        }
        method as *const ()
    }};
}
pub(super) use missing;

pub fn method_missing(name: &str) -> ! {
    if !crate::threads::locked_by_me() {
        crate::threads::lock();
    }
    let p = crate::process::get();
    p.console.finish();
    println!("winrun: {} called {name}, which FoddiOS does not provide yet", p.name);
    crate::missing::report(name);
    // STATUS_ENTRYPOINT_NOT_FOUND
    crate::process::exit(0xc000_0139)
}

// ---- The factory -----------------------------------------------------------------

pub struct Factory {
    flags: u32,
    window: u64,
}

impl Com for Factory {
    const VTABLES: [*const (); 4] = [
        &FACTORY_VTABLE as *const VTable<30> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (FACTORY_IIDS.contains(iid) || *iid == IID_IDXGIOBJECT).then_some(0)
    }
}

/// A new factory, as `iid`.
pub fn new_factory(flags: u32, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let f = make(Factory { flags, window: 0 });
    let hr = query::<Factory, 0>(f, iid, out);
    release::<Factory, 0>(f);
    hr
}

extern "win64" fn CreateDXGIFactory(iid: *const Guid, out: *mut u64) -> HRESULT {
    new_factory(0, iid, out)
}

extern "win64" fn CreateDXGIFactory1(iid: *const Guid, out: *mut u64) -> HRESULT {
    new_factory(0, iid, out)
}

extern "win64" fn CreateDXGIFactory2(flags: u32, iid: *const Guid, out: *mut u64) -> HRESULT {
    new_factory(flags, iid, out)
}

/// The DXGI debug layer is part of the Windows SDK, not of Windows.
extern "win64" fn DXGIGetDebugInterface1(_flags: u32, _iid: *const Guid, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOINTERFACE
}

extern "win64" fn DXGIDeclareAdapterRemovalSupport() -> HRESULT {
    S_OK
}

/// `GetParent` of an object without a parent we keep.
extern "win64" fn no_parent(_this: u64, _iid: *const Guid, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    E_NOINTERFACE
}

fn adapter_out(factory: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, new_adapter(factory));
    S_OK
}

extern "win64" fn f_enum_adapters(this: u64, i: u32, out: *mut u64) -> HRESULT {
    guarded(|| {
        if i > 0 {
            if !out.is_null() {
                put(out, 0);
            }
            return DXGI_ERROR_NOT_FOUND;
        }
        adapter_out(this, out)
    })
}

extern "win64" fn f_make_window_association(this: u64, window: u64, _flags: u32) -> HRESULT {
    guarded(|| data::<Factory, 0>(this).window = window);
    S_OK
}

extern "win64" fn f_get_window_association(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, guarded(|| data::<Factory, 0>(this).window));
    S_OK
}

extern "win64" fn f_create_swap_chain(this: u64, device: u64, desc: u64, out: *mut u64) -> HRESULT {
    if out.is_null() || desc == 0 || device == 0 {
        return E_INVALIDARG;
    }
    put(out, 0);
    let mode = mode_of(desc);
    let d = SwapDesc {
        width: mode.0,
        height: mode.1,
        format: rd32(desc, 16),
        samples: rd32(desc, 28),
        usage: rd32(desc, 36),
        count: rd32(desc, 40),
        scaling: if rd32(desc, 24) == 1 { SCALING_NONE } else { SCALING_STRETCH },
        effect: rd32(desc, 60),
        alpha: 0,
        flags: rd32(desc, 64),
        windowed: rd32(desc, 56) != 0,
        refresh: (rd32(desc, 8), rd32(desc, 12)),
    };
    let hwnd = rd64(desc, 48);
    guarded(|| new_swap_chain(this, device, hwnd, d, out))
}

fn mode_of(desc: u64) -> (u32, u32) {
    (rd32(desc, 0), rd32(desc, 4))
}

extern "win64" fn f_create_software_adapter(_this: u64, _module: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn f_is_current(_this: u64) -> i32 {
    1
}

extern "win64" fn f_false(_this: u64) -> i32 {
    0
}

extern "win64" fn f_create_swap_chain_for_hwnd(
    this: u64,
    device: u64,
    hwnd: u64,
    desc: u64,
    full: u64,
    _restrict: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() || desc == 0 || device == 0 {
        return E_INVALIDARG;
    }
    put(out, 0);
    let d = SwapDesc {
        width: rd32(desc, 0),
        height: rd32(desc, 4),
        format: rd32(desc, 8),
        samples: rd32(desc, 16),
        usage: rd32(desc, 24),
        count: rd32(desc, 28),
        scaling: rd32(desc, 32),
        effect: rd32(desc, 36),
        alpha: rd32(desc, 40),
        flags: rd32(desc, 44),
        windowed: full == 0 || rd32(full, 16) != 0,
        refresh: if full == 0 { (0, 0) } else { (rd32(full, 0), rd32(full, 4)) },
    };
    if rd32(desc, 12) != 0 {
        // Stereo needs a stereo display.
        return DXGI_ERROR_INVALID_CALL;
    }
    guarded(|| new_swap_chain(this, device, hwnd, d, out))
}

extern "win64" fn f_no_swap_chain(
    _this: u64,
    _device: u64,
    _window: u64,
    _desc: u64,
    _restrict: u64,
    out: *mut u64,
) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn f_no_composition(
    _this: u64,
    _device: u64,
    _desc: u64,
    _restrict: u64,
    out: *mut u64,
) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn f_shared_luid(_this: u64, _handle: u64, _luid: u64) -> HRESULT {
    E_NOTIMPL
}

/// The status registrations: accepted, never signalled (the state they
/// report never changes here).
extern "win64" fn f_register_status(
    _this: u64,
    _target: u64,
    _msg: u32,
    cookie: *mut u32,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's DWORD.
    unsafe { cookie.write_unaligned(1) };
    S_OK
}

extern "win64" fn f_register_status_event(_this: u64, _event: u64, cookie: *mut u32) -> HRESULT {
    f_register_status(0, 0, 0, cookie)
}

extern "win64" fn f_unregister(_this: u64, _cookie: u32) {}

extern "win64" fn f_creation_flags(this: u64) -> u32 {
    guarded(|| data::<Factory, 0>(this).flags)
}

extern "win64" fn f_enum_by_luid(this: u64, luid: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if luid != ADAPTER_LUID {
        return E_INVALIDARG;
    }
    guarded(|| {
        let a = new_adapter(this);
        let hr = give(a, iid, out);
        com::release(a);
        hr
    })
}

extern "win64" fn f_enum_warp(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    f_enum_by_luid(this, ADAPTER_LUID, iid, out)
}

/// `CheckFeatureSupport`: tearing (`DXGI_FEATURE_PRESENT_ALLOW_TEARING`)
/// is not allowed.
extern "win64" fn f_check_feature(_this: u64, feature: u32, out: u64, size: u32) -> HRESULT {
    if feature != 0 || out == 0 || size != 4 {
        return E_INVALIDARG;
    }
    wr32(out, 0, 0);
    S_OK
}

extern "win64" fn f_enum_by_preference(
    this: u64,
    i: u32,
    _pref: u32,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if i > 0 {
        return DXGI_ERROR_NOT_FOUND;
    }
    f_enum_by_luid(this, ADAPTER_LUID, iid, out)
}

static FACTORY_VTABLE: VTable<30> = VTable([
    query::<Factory, 0> as *const (),
    add_ref::<Factory, 0> as *const (),
    release::<Factory, 0> as *const (),
    set_private::<Factory, 0> as *const (),
    set_private_unknown::<Factory, 0> as *const (),
    get_private::<Factory, 0> as *const (),
    no_parent as *const (),
    f_enum_adapters as *const (),
    f_make_window_association as *const (),
    f_get_window_association as *const (),
    f_create_swap_chain as *const (),
    f_create_software_adapter as *const (),
    f_enum_adapters as *const (),
    f_is_current as *const (),
    f_false as *const (),
    f_create_swap_chain_for_hwnd as *const (),
    f_no_swap_chain as *const (),
    f_shared_luid as *const (),
    f_register_status as *const (),
    f_register_status_event as *const (),
    f_unregister as *const (),
    f_register_status as *const (),
    f_register_status_event as *const (),
    f_unregister as *const (),
    f_no_composition as *const (),
    f_creation_flags as *const (),
    f_enum_by_luid as *const (),
    f_enum_warp as *const (),
    f_check_feature as *const (),
    f_enum_by_preference as *const (),
]);

// ---- The adapter -----------------------------------------------------------------

/// The adapter's locally unique identifier.
pub const ADAPTER_LUID: u64 = 0x0000_0000_f0dd_0001;
/// Memory the adapter reports: shared system memory, as for a software
/// adapter.
const SHARED_MEMORY: u64 = 512 << 20;
const ADAPTER_NAME: &str = "FoddiOS Software Renderer";
const DXGI_ADAPTER_FLAG_SOFTWARE: u32 = 2;

pub struct Adapter {
    /// The factory it came from (a reference), or 0.
    factory: u64,
}

impl Drop for Adapter {
    fn drop(&mut self) {
        if self.factory != 0 {
            com::release(self.factory);
        }
    }
}

impl Com for Adapter {
    const VTABLES: [*const (); 4] = [
        &ADAPTER_VTABLE as *const VTable<19> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (ADAPTER_IIDS.contains(iid) || *iid == IID_IDXGIOBJECT).then_some(0)
    }
}

/// A new adapter object (one reference), whose parent is `factory` (or a
/// new factory when 0).
pub fn new_adapter(factory: u64) -> u64 {
    let factory = if factory == 0 {
        make(Factory { flags: 0, window: 0 })
    } else {
        com::add_ref(factory);
        factory
    };
    make(Adapter { factory })
}

extern "win64" fn a_parent(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| {
        let f = data::<Adapter, 0>(this).factory;
        give(f, iid, out)
    })
}

extern "win64" fn a_enum_outputs(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if i > 0 {
        return DXGI_ERROR_NOT_FOUND;
    }
    guarded(|| {
        com::add_ref(this);
        put(out, make(Output { adapter: this }));
        S_OK
    })
}

/// `DXGI_ADAPTER_DESC` and its later forms: `size` bytes.
fn adapter_desc(out: u64, size: usize, flags: bool) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    zero(out, size);
    wr_wide(out, 0, 128, ADAPTER_NAME);
    // VendorId, DeviceId, SubSysId, Revision stay 0: no PCI device.
    wr64(out, 288, SHARED_MEMORY);
    wr64(out, 296, ADAPTER_LUID);
    if flags {
        wr32(out, 304, DXGI_ADAPTER_FLAG_SOFTWARE);
    }
    S_OK
}

extern "win64" fn a_desc(_this: u64, out: u64) -> HRESULT {
    adapter_desc(out, 304, false)
}

extern "win64" fn a_desc1(_this: u64, out: u64) -> HRESULT {
    adapter_desc(out, 312, true)
}

/// `GetDesc2`/`GetDesc3`: the preemption granularities stay 0 (DMA
/// buffer boundary).
extern "win64" fn a_desc2(_this: u64, out: u64) -> HRESULT {
    adapter_desc(out, 320, true)
}

/// Only Direct3D 10 answers `CheckInterfaceSupport`; FoddiOS has no
/// Direct3D 10.
extern "win64" fn a_check_interface(_this: u64, _iid: *const Guid, _version: u64) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn a_register_event(_this: u64, _event: u64, cookie: *mut u32) -> HRESULT {
    f_register_status(0, 0, 0, cookie)
}

/// `QueryVideoMemoryInfo`: the shared memory budget and what Direct3D
/// objects use of it.
extern "win64" fn a_video_memory(_this: u64, node: u32, group: u32, out: u64) -> HRESULT {
    if out == 0 || node != 0 || group > 1 {
        return E_INVALIDARG;
    }
    zero(out, 32);
    if group == 1 {
        // Non-local memory: there is only local (shared) memory.
        return S_OK;
    }
    let used = guarded(d3d11::memory_used);
    wr64(out, 0, SHARED_MEMORY);
    wr64(out, 8, used);
    wr64(out, 16, SHARED_MEMORY / 2);
    S_OK
}

extern "win64" fn a_reserve(_this: u64, node: u32, group: u32, _bytes: u64) -> HRESULT {
    if node != 0 || group > 1 { E_INVALIDARG } else { S_OK }
}

static ADAPTER_VTABLE: VTable<19> = VTable([
    query::<Adapter, 0> as *const (),
    add_ref::<Adapter, 0> as *const (),
    release::<Adapter, 0> as *const (),
    set_private::<Adapter, 0> as *const (),
    set_private_unknown::<Adapter, 0> as *const (),
    get_private::<Adapter, 0> as *const (),
    a_parent as *const (),
    a_enum_outputs as *const (),
    a_desc as *const (),
    a_check_interface as *const (),
    a_desc1 as *const (),
    a_desc2 as *const (),
    a_register_event as *const (),
    f_unregister as *const (),
    a_video_memory as *const (),
    a_reserve as *const (),
    a_register_event as *const (),
    f_unregister as *const (),
    a_desc2 as *const (),
]);

// ---- The output ------------------------------------------------------------------

pub struct Output {
    adapter: u64,
}

impl Drop for Output {
    fn drop(&mut self) {
        com::release(self.adapter);
    }
}

impl Com for Output {
    const VTABLES: [*const (); 4] = [
        &OUTPUT_VTABLE as *const VTable<29> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (OUTPUT_IIDS.contains(iid) || *iid == IID_IDXGIOBJECT).then_some(0)
    }
}

const ROTATION_IDENTITY: u32 = 1;
/// The refresh rate reported for the screen: 60 Hz.
const REFRESH: (u32, u32) = (60, 1);

extern "win64" fn o_parent(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| give(data::<Output, 0>(this).adapter, iid, out))
}

/// The common part of `DXGI_OUTPUT_DESC` and `DXGI_OUTPUT_DESC1`.
fn output_desc(out: u64) {
    let (w, h) = guarded(user::screen_size);
    wr_wide(out, 0, 32, "\\\\.\\DISPLAY1");
    wr32(out, 64, 0);
    wr32(out, 68, 0);
    wr32(out, 72, w as u32);
    wr32(out, 76, h as u32);
    wr32(out, 80, 1);
    wr32(out, 84, ROTATION_IDENTITY);
    wr64(out, 88, super::winposapi::MONITOR);
}

extern "win64" fn o_desc(_this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    zero(out, 96);
    output_desc(out);
    S_OK
}

/// `GetDesc1`: an 8-bit sRGB display.
extern "win64" fn o_desc1(_this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    zero(out, 152);
    output_desc(out);
    wr32(out, 96, 8);
    wr32(out, 100, 0); // DXGI_COLOR_SPACE_RGB_FULL_G22_NONE_P709
    let primaries: [f32; 11] =
        [0.64, 0.33, 0.30, 0.60, 0.15, 0.06, 0.3127, 0.3290, 0.5, 270.0, 270.0];
    for (i, v) in primaries.iter().enumerate() {
        wr32(out, 104 + 4 * i as u64, v.to_bits());
    }
    S_OK
}

/// The screen's mode in `format`, if it can be shown in that format.
fn screen_mode(format: u32) -> Option<[u32; 7]> {
    if !is_rgba8(format) {
        return None;
    }
    let (w, h) = guarded(user::screen_size);
    // Progressive scan lines (1), unspecified scaling (0).
    Some([w as u32, h as u32, REFRESH.0, REFRESH.1, format, 1, 0])
}

fn mode_list(format: u32, num: *mut u32, out: u64, stride: u64) -> HRESULT {
    if num.is_null() {
        return E_INVALIDARG;
    }
    let mode = screen_mode(format);
    let n = mode.is_some() as u32;
    // SAFETY: the program's count.
    let cap = unsafe { num.read_unaligned() };
    // SAFETY: as above.
    unsafe { num.write_unaligned(n) };
    if out == 0 || n == 0 {
        return S_OK;
    }
    if cap < n {
        return DXGI_ERROR_MORE_DATA;
    }
    zero(out, stride as usize);
    for (i, v) in mode.unwrap_or_default().iter().enumerate() {
        wr32(out, 4 * i as u64, *v);
    }
    S_OK
}

extern "win64" fn o_modes(
    _this: u64,
    format: u32,
    _flags: u32,
    num: *mut u32,
    out: u64,
) -> HRESULT {
    mode_list(format, num, out, 28)
}

extern "win64" fn o_modes1(
    _this: u64,
    format: u32,
    _flags: u32,
    num: *mut u32,
    out: u64,
) -> HRESULT {
    mode_list(format, num, out, 32)
}

fn closest(want: u64, out: u64, stride: u64) -> HRESULT {
    if want == 0 || out == 0 {
        return E_INVALIDARG;
    }
    let f = rd32(want, 16);
    let Some(mode) = screen_mode(if f == FORMAT_UNKNOWN { FORMAT_B8G8R8A8_UNORM } else { f })
    else {
        return DXGI_ERROR_NOT_FOUND;
    };
    zero(out, stride as usize);
    for (i, v) in mode.iter().enumerate() {
        wr32(out, 4 * i as u64, *v);
    }
    S_OK
}

extern "win64" fn o_closest(_this: u64, want: u64, out: u64, _device: u64) -> HRESULT {
    closest(want, out, 28)
}

extern "win64" fn o_closest1(_this: u64, want: u64, out: u64, _device: u64) -> HRESULT {
    closest(want, out, 32)
}

/// Waits for the next 60 Hz frame boundary.
extern "win64" fn o_wait_vblank(_this: u64) -> HRESULT {
    let now = libfoddi::syscall::time_now_ms();
    let frame = 1000 * REFRESH.1 as u64 / REFRESH.0 as u64;
    libfoddi::syscall::sleep_ms(frame - now % frame);
    S_OK
}

extern "win64" fn o_take_ownership(_this: u64, _device: u64, _exclusive: i32) -> HRESULT {
    DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
}

extern "win64" fn o_release_ownership(_this: u64) {}

extern "win64" fn o_not_available(_this: u64, _arg: u64) -> HRESULT {
    DXGI_ERROR_NOT_CURRENTLY_AVAILABLE
}

extern "win64" fn o_unsupported(_this: u64, _arg: u64) -> HRESULT {
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn o_duplicate(_this: u64, _device: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_UNSUPPORTED
}

extern "win64" fn o_duplicate1(
    _this: u64,
    _device: u64,
    _flags: u32,
    _n: u32,
    _formats: u64,
    out: *mut u64,
) -> HRESULT {
    o_duplicate(0, 0, out)
}

/// `CheckOverlaySupport` and `CheckHardwareCompositionSupport`: none.
extern "win64" fn o_no_overlay(_this: u64, _format: u32, _device: u64, flags: *mut u32) -> HRESULT {
    if flags.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's flags.
    unsafe { flags.write_unaligned(0) };
    S_OK
}

extern "win64" fn o_no_overlay_colour(
    _this: u64,
    _format: u32,
    _space: u32,
    _device: u64,
    flags: *mut u32,
) -> HRESULT {
    o_no_overlay(0, 0, 0, flags)
}

extern "win64" fn o_no_composition(_this: u64, flags: *mut u32) -> HRESULT {
    o_no_overlay(0, 0, 0, flags)
}

static OUTPUT_VTABLE: VTable<29> = VTable([
    query::<Output, 0> as *const (),
    add_ref::<Output, 0> as *const (),
    release::<Output, 0> as *const (),
    set_private::<Output, 0> as *const (),
    set_private_unknown::<Output, 0> as *const (),
    get_private::<Output, 0> as *const (),
    o_parent as *const (),
    o_desc as *const (),
    o_modes as *const (),
    o_closest as *const (),
    o_wait_vblank as *const (),
    o_take_ownership as *const (),
    o_release_ownership as *const (),
    o_not_available as *const (),
    o_not_available as *const (),
    o_not_available as *const (),
    o_unsupported as *const (),
    o_unsupported as *const (),
    o_unsupported as *const (),
    o_modes1 as *const (),
    o_closest1 as *const (),
    o_unsupported as *const (),
    o_duplicate as *const (),
    f_false as *const (),
    o_no_overlay as *const (),
    o_no_overlay_colour as *const (),
    o_duplicate1 as *const (),
    o_desc1 as *const (),
    o_no_composition as *const (),
]);

// ---- Swap chains -----------------------------------------------------------------

const SCALING_STRETCH: u32 = 0;
const SCALING_NONE: u32 = 1;
const SCALING_ASPECT_RATIO_STRETCH: u32 = 2;
const SWAP_EFFECT_FLIP_SEQUENTIAL: u32 = 3;
const SWAP_EFFECT_FLIP_DISCARD: u32 = 4;
const SWAP_CHAIN_FLAG_GDI_COMPATIBLE: u32 = 4;
const SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT: u32 = 0x40;
const PRESENT_TEST: u32 = 1;
const MAX_BUFFERS: u32 = 16;

#[derive(Clone, Copy)]
struct SwapDesc {
    width: u32,
    height: u32,
    format: u32,
    samples: u32,
    usage: u32,
    count: u32,
    scaling: u32,
    effect: u32,
    alpha: u32,
    flags: u32,
    windowed: bool,
    refresh: (u32, u32),
}

pub struct SwapChain {
    factory: u64,
    /// The Direct3D device (a reference to its `ID3D11Device`).
    device: u64,
    hwnd: u64,
    desc: SwapDesc,
    /// The buffers (`ID3D11Texture2D` pointers, one reference each);
    /// buffer 0 is the one drawn into next.
    buffers: Vec<u64>,
    presents: u32,
    background: [u32; 4],
    source: (u32, u32),
    latency: u32,
    waitable: u64,
}

impl Drop for SwapChain {
    fn drop(&mut self) {
        for b in self.buffers.drain(..) {
            com::release(b);
        }
        com::release(self.device);
        com::release(self.factory);
    }
}

impl Com for SwapChain {
    const VTABLES: [*const (); 4] = [
        &SWAP_CHAIN_VTABLE as *const VTable<41> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        (SWAP_CHAIN_IIDS.contains(iid)
            || *iid == IID_IDXGIOBJECT
            || *iid == IID_IDXGIDEVICESUBOBJECT)
            .then_some(0)
    }
}

fn swap(this: u64) -> &'static mut SwapChain {
    data::<SwapChain, 0>(this)
}

/// The size of the window's client area (at least 1 x 1).
fn client_size(hwnd: u64) -> (u32, u32) {
    user::window(hwnd).map_or((1, 1), |w| {
        let r = w.client();
        (r.w.max(1) as u32, r.h.max(1) as u32)
    })
}

/// Makes the buffers of a swap chain of `d` (sizes already resolved).
fn make_buffers(device: u64, d: &SwapDesc, gdi: bool) -> Result<Vec<u64>, HRESULT> {
    let n = if matches!(d.effect, SWAP_EFFECT_FLIP_SEQUENTIAL | SWAP_EFFECT_FLIP_DISCARD) {
        d.count
    } else {
        1
    };
    let mut v = Vec::new();
    for _ in 0..n {
        match d3d11::new_swap_buffer(device, d.width, d.height, d.format, gdi) {
            Some(t) => v.push(t),
            None => {
                for t in v {
                    com::release(t);
                }
                return Err(E_OUTOFMEMORY);
            }
        }
    }
    Ok(v)
}

fn new_swap_chain(factory: u64, device: u64, hwnd: u64, mut d: SwapDesc, out: *mut u64) -> HRESULT {
    if !d3d11::is_device(device) {
        println!("winrun: CreateSwapChain: the device is not a Direct3D 11 device of FoddiOS");
        return E_INVALIDARG;
    }
    if !user::is_window(hwnd) {
        return DXGI_ERROR_INVALID_CALL;
    }
    let flip = matches!(d.effect, SWAP_EFFECT_FLIP_SEQUENTIAL | SWAP_EFFECT_FLIP_DISCARD);
    if d.effect > SWAP_EFFECT_FLIP_DISCARD || d.effect == 2 {
        return E_INVALIDARG;
    }
    if d.count == 0
        || d.count > MAX_BUFFERS
        || (flip && (d.count < 2 || d.samples != 1))
        || d.samples == 0
    {
        return DXGI_ERROR_INVALID_CALL;
    }
    if d.samples != 1 {
        // Multisampled back buffers need multisampled rendering.
        return DXGI_ERROR_UNSUPPORTED;
    }
    if !is_rgba8(d.format)
        || (flip && matches!(d.format, FORMAT_R8G8B8A8_UNORM_SRGB | FORMAT_B8G8R8A8_UNORM_SRGB))
    {
        return DXGI_ERROR_INVALID_CALL;
    }
    let gdi = d.flags & SWAP_CHAIN_FLAG_GDI_COMPATIBLE != 0;
    if gdi && !is_bgra(d.format) {
        return DXGI_ERROR_INVALID_CALL;
    }
    if d.width == 0 || d.height == 0 {
        let (w, h) = client_size(hwnd);
        if d.width == 0 {
            d.width = w;
        }
        if d.height == 0 {
            d.height = h;
        }
    }
    if !d.windowed {
        // There is no full-screen mode: the swap chain stays windowed.
        d.windowed = true;
    }
    let Some(device) = d3d11::device_of(device) else { return E_INVALIDARG };
    let buffers = match make_buffers(device, &d, gdi) {
        Ok(b) => b,
        Err(e) => {
            com::release(device);
            return e;
        }
    };
    com::add_ref(factory);
    let waitable = if d.flags & SWAP_CHAIN_FLAG_FRAME_LATENCY_WAITABLE_OBJECT != 0 {
        super::synch::CreateEventW(0, 0, 1, 0)
    } else {
        0
    };
    let s = SwapChain {
        factory,
        device,
        hwnd,
        desc: d,
        buffers,
        presents: 0,
        background: [0; 4],
        source: (d.width, d.height),
        latency: 1,
        waitable,
    };
    println!(
        "winrun: swap chain {}x{} format {} with {} buffer(s), swap effect {}",
        d.width, d.height, d.format, d.count, d.effect
    );
    put(out, make(s));
    S_OK
}

extern "win64" fn s_parent(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| give(swap(this).factory, iid, out))
}

extern "win64" fn s_device(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| give(swap(this).device, iid, out))
}

/// Draws buffer 0 into the window and shows it.
fn present(s: &mut SwapChain) {
    let d = s.desc;
    let (cw, ch) = client_size(s.hwnd);
    let (sw, sh) = (s.source.0.min(d.width), s.source.1.min(d.height));
    let Some((pixels, width)) = d3d11::buffer_pixels(s.buffers[0]) else { return };
    let mut px: Vec<u32> = Vec::with_capacity((sw * sh) as usize);
    for y in 0..sh as usize {
        let row = &pixels[4 * y * width as usize..][..4 * sw as usize];
        px.extend(
            row.chunks_exact(4)
                .map(|p| to_display(d.format, u32::from_le_bytes([p[0], p[1], p[2], p[3]]))),
        );
    }
    // Where the picture goes in the client area.
    let (dx, dy, dw, dh) = match d.scaling {
        SCALING_NONE => (0, 0, sw, sh),
        SCALING_ASPECT_RATIO_STRETCH => {
            let (w, h) = if cw as u64 * sh as u64 > ch as u64 * sw as u64 {
                ((ch as u64 * sw as u64 / sh as u64) as u32, ch)
            } else {
                (cw, (cw as u64 * sh as u64 / sw as u64) as u32)
            };
            ((cw - w) / 2, (ch - h) / 2, w.max(1), h.max(1))
        }
        _ => (0, 0, cw, ch),
    };
    let dc = gdi::new_dc(gdi::Target::Window { hwnd: s.hwnd, whole: false });
    if let Some(target) = gdi::dc(dc) {
        if d.scaling != SCALING_STRETCH {
            // The rest of the client area shows the background colour.
            let [r, g, b, _] = s.background;
            let colour = (r.min(255) << 16) | (g.min(255) << 8) | b.min(255);
            target.fill_rect(0, 0, cw as i32, ch as i32, colour);
        }
        // SAFETY: `px` holds sw * sh pixels and outlives the call.
        let src = unsafe { gdi::Pixels::new(px.as_mut_ptr(), sw as i32, sh as i32, sw as isize) };
        gdi::draw_bits(
            target,
            dx as i32,
            dy as i32,
            dw as i32,
            dh as i32,
            &src,
            0,
            0,
            sw as i32,
            sh as i32,
            gdi::SRCCOPY,
        );
    }
    gdi::delete(dc);
    user::flush();
    // Buffer renaming: what was presented becomes the last buffer.
    d3d11::rotate_buffers(&s.buffers);
    s.presents = s.presents.wrapping_add(1);
}

extern "win64" fn s_present(this: u64, interval: u32, flags: u32) -> HRESULT {
    if interval > 4 {
        return DXGI_ERROR_INVALID_CALL;
    }
    let shown = guarded(|| {
        let s = swap(this);
        let visible = user::window(s.hwnd).is_some_and(|w| w.visible);
        if flags & PRESENT_TEST != 0 {
            return Some(visible);
        }
        if visible {
            present(s);
        }
        Some(visible)
    });
    if interval > 0 && flags & PRESENT_TEST == 0 {
        // Waits for the frame boundaries asked for, outside the lock.
        for _ in 0..interval {
            o_wait_vblank(0);
        }
    }
    match shown {
        Some(true) => S_OK,
        _ => DXGI_STATUS_OCCLUDED,
    }
}

extern "win64" fn s_present1(this: u64, interval: u32, flags: u32, _params: u64) -> HRESULT {
    s_present(this, interval, flags)
}

extern "win64" fn s_buffer(this: u64, i: u32, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    guarded(|| {
        let s = swap(this);
        match s.buffers.get(i as usize) {
            Some(&b) => give(b, iid, out),
            None => DXGI_ERROR_INVALID_CALL,
        }
    })
}

extern "win64" fn s_set_fullscreen(_this: u64, full: i32, _output: u64) -> HRESULT {
    if full != 0 { DXGI_ERROR_NOT_CURRENTLY_AVAILABLE } else { S_OK }
}

extern "win64" fn s_get_fullscreen(_this: u64, full: *mut i32, output: *mut u64) -> HRESULT {
    if !full.is_null() {
        // SAFETY: the program's BOOL.
        unsafe { full.write_unaligned(0) };
    }
    if !output.is_null() {
        put(output, 0);
    }
    S_OK
}

/// `GetDesc`: a `DXGI_SWAP_CHAIN_DESC`.
extern "win64" fn s_desc(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let s = swap(this);
        let d = s.desc;
        zero(out, 72);
        wr32(out, 0, d.width);
        wr32(out, 4, d.height);
        wr32(out, 8, d.refresh.0);
        wr32(out, 12, d.refresh.1);
        wr32(out, 16, d.format);
        wr32(out, 24, if d.scaling == SCALING_NONE { 1 } else { 0 });
        wr32(out, 28, d.samples);
        wr32(out, 36, d.usage);
        wr32(out, 40, d.count);
        wr64(out, 48, s.hwnd);
        wr32(out, 56, d.windowed as u32);
        wr32(out, 60, d.effect);
        wr32(out, 64, d.flags);
    });
    S_OK
}

extern "win64" fn s_desc1(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let d = swap(this).desc;
        for (i, v) in [
            d.width, d.height, d.format, 0, d.samples, 0, d.usage, d.count, d.scaling, d.effect,
            d.alpha, d.flags,
        ]
        .iter()
        .enumerate()
        {
            wr32(out, 4 * i as u64, *v);
        }
    });
    S_OK
}

extern "win64" fn s_fullscreen_desc(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let d = swap(this).desc;
        zero(out, 20);
        wr32(out, 0, d.refresh.0);
        wr32(out, 4, d.refresh.1);
        wr32(out, 16, 1);
    });
    S_OK
}

extern "win64" fn s_resize(
    this: u64,
    count: u32,
    w: u32,
    h: u32,
    format: u32,
    flags: u32,
) -> HRESULT {
    guarded(|| {
        let s = swap(this);
        if s.buffers.iter().any(|&b| refs_of::<d3d11::Texture>(b) > 1) {
            // The program still holds references to the buffers.
            return DXGI_ERROR_INVALID_CALL;
        }
        let mut d = s.desc;
        if count != 0 {
            d.count = count;
        }
        if format != FORMAT_UNKNOWN {
            d.format = format;
        }
        d.flags = flags;
        let (cw, ch) = client_size(s.hwnd);
        d.width = if w == 0 { cw } else { w };
        d.height = if h == 0 { ch } else { h };
        let flip = matches!(d.effect, SWAP_EFFECT_FLIP_SEQUENTIAL | SWAP_EFFECT_FLIP_DISCARD);
        if !is_rgba8(d.format) || d.count > MAX_BUFFERS || (flip && d.count < 2) {
            return DXGI_ERROR_INVALID_CALL;
        }
        let buffers = match make_buffers(s.device, &d, flags & SWAP_CHAIN_FLAG_GDI_COMPATIBLE != 0)
        {
            Ok(b) => b,
            Err(e) => return e,
        };
        for b in core::mem::replace(&mut s.buffers, buffers) {
            com::release(b);
        }
        s.desc = d;
        s.source = (d.width, d.height);
        S_OK
    })
}

extern "win64" fn s_resize1(
    this: u64,
    count: u32,
    w: u32,
    h: u32,
    format: u32,
    flags: u32,
    _masks: u64,
    _queues: u64,
) -> HRESULT {
    s_resize(this, count, w, h, format, flags)
}

/// `ResizeTarget`: windowed swap chains leave the window as it is.
extern "win64" fn s_resize_target(_this: u64, mode: u64) -> HRESULT {
    if mode == 0 { E_INVALIDARG } else { S_OK }
}

extern "win64" fn s_output(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let adapter = new_adapter(swap(this).factory);
        put(out, make(Output { adapter }));
        S_OK
    })
}

extern "win64" fn s_statistics(_this: u64, _out: u64) -> HRESULT {
    DXGI_ERROR_FRAME_STATISTICS_DISJOINT
}

extern "win64" fn s_last_present(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned(guarded(|| swap(this).presents)) };
    S_OK
}

extern "win64" fn s_hwnd(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, guarded(|| swap(this).hwnd));
    S_OK
}

extern "win64" fn s_core_window(_this: u64, _iid: *const Guid, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    DXGI_ERROR_INVALID_CALL
}

extern "win64" fn s_restrict(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    S_OK
}

/// `SetBackgroundColor`: a `DXGI_RGBA` of floats, kept as 0..255.
extern "win64" fn s_set_background(this: u64, colour: u64) -> HRESULT {
    if colour == 0 {
        return E_INVALIDARG;
    }
    let c: [u32; 4] =
        core::array::from_fn(|i| d3d11::unorm8(f32::from_bits(rd32(colour, 4 * i as u64))));
    guarded(|| swap(this).background = c);
    S_OK
}

extern "win64" fn s_get_background(this: u64, colour: u64) -> HRESULT {
    if colour == 0 {
        return E_INVALIDARG;
    }
    let c = guarded(|| swap(this).background);
    for (i, v) in c.iter().enumerate() {
        wr32(colour, 4 * i as u64, (*v as f32 / 255.0).to_bits());
    }
    S_OK
}

extern "win64" fn s_set_rotation(_this: u64, rotation: u32) -> HRESULT {
    if rotation == ROTATION_IDENTITY { S_OK } else { DXGI_ERROR_INVALID_CALL }
}

extern "win64" fn s_get_rotation(_this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's DXGI_MODE_ROTATION.
    unsafe { out.write_unaligned(ROTATION_IDENTITY) };
    S_OK
}

extern "win64" fn s_set_source(this: u64, w: u32, h: u32) -> HRESULT {
    guarded(|| {
        let s = swap(this);
        if w == 0 || h == 0 || w > s.desc.width || h > s.desc.height {
            return E_INVALIDARG;
        }
        s.source = (w, h);
        S_OK
    })
}

extern "win64" fn s_get_source(this: u64, w: *mut u32, h: *mut u32) -> HRESULT {
    if w.is_null() || h.is_null() {
        return E_INVALIDARG;
    }
    let (sw, sh) = guarded(|| swap(this).source);
    // SAFETY: the program's UINTs.
    unsafe {
        w.write_unaligned(sw);
        h.write_unaligned(sh);
    }
    S_OK
}

extern "win64" fn s_set_latency(this: u64, n: u32) -> HRESULT {
    if n == 0 || n > 16 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let s = swap(this);
        if s.waitable == 0 {
            return DXGI_ERROR_INVALID_CALL;
        }
        s.latency = n;
        S_OK
    })
}

extern "win64" fn s_get_latency(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let s = swap(this);
        if s.waitable == 0 {
            return DXGI_ERROR_INVALID_CALL;
        }
        // SAFETY: the program's UINT.
        unsafe { out.write_unaligned(s.latency) };
        S_OK
    })
}

/// The frame latency event: presenting never queues frames here, so it
/// stays signalled.
extern "win64" fn s_waitable(this: u64) -> u64 {
    guarded(|| {
        let w = swap(this).waitable;
        if w == 0 {
            return 0;
        }
        // The program may close it; the swap chain never waits on it.
        w
    })
}

extern "win64" fn s_matrix(_this: u64, _m: u64) -> HRESULT {
    DXGI_ERROR_INVALID_CALL
}

extern "win64" fn s_current_index(this: u64) -> u32 {
    guarded(|| {
        let s = swap(this);
        s.presents % s.buffers.len().max(1) as u32
    })
}

/// `CheckColorSpaceSupport`: sRGB only.
extern "win64" fn s_check_colour_space(_this: u64, space: u32, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program's UINT.
    unsafe { out.write_unaligned((space == 0) as u32) };
    S_OK
}

extern "win64" fn s_set_colour_space(_this: u64, space: u32) -> HRESULT {
    if space == 0 { S_OK } else { E_INVALIDARG }
}

extern "win64" fn s_hdr(_this: u64, kind: u32, _size: u32, _data: u64) -> HRESULT {
    if kind == 0 { S_OK } else { DXGI_ERROR_UNSUPPORTED }
}

static SWAP_CHAIN_VTABLE: VTable<41> = VTable([
    query::<SwapChain, 0> as *const (),
    add_ref::<SwapChain, 0> as *const (),
    release::<SwapChain, 0> as *const (),
    set_private::<SwapChain, 0> as *const (),
    set_private_unknown::<SwapChain, 0> as *const (),
    get_private::<SwapChain, 0> as *const (),
    s_parent as *const (),
    s_device as *const (),
    s_present as *const (),
    s_buffer as *const (),
    s_set_fullscreen as *const (),
    s_get_fullscreen as *const (),
    s_desc as *const (),
    s_resize as *const (),
    s_resize_target as *const (),
    s_output as *const (),
    s_statistics as *const (),
    s_last_present as *const (),
    s_desc1 as *const (),
    s_fullscreen_desc as *const (),
    s_hwnd as *const (),
    s_core_window as *const (),
    s_present1 as *const (),
    f_false as *const (),
    s_restrict as *const (),
    s_set_background as *const (),
    s_get_background as *const (),
    s_set_rotation as *const (),
    s_get_rotation as *const (),
    s_set_source as *const (),
    s_get_source as *const (),
    s_set_latency as *const (),
    s_get_latency as *const (),
    s_waitable as *const (),
    s_matrix as *const (),
    s_matrix as *const (),
    s_current_index as *const (),
    s_check_colour_space as *const (),
    s_set_colour_space as *const (),
    s_resize1 as *const (),
    s_hdr as *const (),
]);

/// `D3D11CreateDeviceAndSwapChain`'s swap chain: a factory of the device's
/// adapter makes it from a `DXGI_SWAP_CHAIN_DESC`.
pub fn swap_chain_for(device: u64, desc: u64, out: *mut u64) -> HRESULT {
    let f = make(Factory { flags: 0, window: 0 });
    let hr = f_create_swap_chain(f, device, desc, out);
    release::<Factory, 0>(f);
    hr
}
