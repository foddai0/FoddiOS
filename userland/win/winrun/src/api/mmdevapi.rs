//! WASAPI: the Core Audio interfaces of mmdevapi.dll and audioses.dll,
//! reached through `CoCreateInstance(CLSID_MMDeviceEnumerator)`:
//! `IMMDeviceEnumerator`, `IMMDeviceCollection`, `IMMDevice`,
//! `IPropertyStore` (the device's friendly name), `IAudioClient` (and
//! `IAudioClient2`/`3`), `IAudioRenderClient`, `IAudioCaptureClient`,
//! `ISimpleAudioVolume` and `IAudioClock`. Written from Microsoft's public
//! documentation of these interfaces.
//!
//! There is one render endpoint and one capture endpoint, audiod's
//! (ADR-0083). The mix format is 48 kHz stereo 32-bit float, as on
//! Windows; any PCM or float format is accepted in shared mode too and
//! converted (`winmm::Converter`), as if `AUTOCONVERTPCM` were always set.
//! A client keeps the program's sound in a ring of its buffer's size;
//! winmm's pump moves it to audiod every 10 ms (keeping no more than one
//! buffer in audiod) and signals the event of event-driven clients.
//! Not done: exclusive mode as such (it behaves like shared mode),
//! loopback capture, endpoint notifications (accepted, never called),
//! session interfaces (`IAudioSessionControl`), `IAudioEndpointVolume`.
#![allow(non_snake_case)]

use super::com::{
    E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, Guid, HRESULT, S_OK, VTable,
    give_string, guarded, read_guid,
};
use super::filedialog::{add_ref_of, new_object, object, put, put32, query_of, release_of};
use super::winmm::{self, Converter, Format, state};
use alloc::collections::VecDeque;
use alloc::vec::Vec;
use libfoddi::audio::{self, FRAME};

pub const CLSID_MMDEVICEENUMERATOR: Guid =
    Guid::new(0xbcde_0395, 0xe52f, 0x467c, [0x8e, 0x3d, 0xc4, 0x57, 0x92, 0x91, 0x69, 0x2e]);
const IID_IMMDEVICEENUMERATOR: Guid =
    Guid::new(0xa956_64d2, 0x9614, 0x4f35, [0xa7, 0x46, 0xde, 0x8d, 0xb6, 0x36, 0x17, 0xe6]);
const IID_IMMDEVICECOLLECTION: Guid =
    Guid::new(0x0bd7_a1be, 0x7a1a, 0x44db, [0x83, 0x97, 0xcc, 0x53, 0x92, 0x38, 0x7b, 0x5e]);
const IID_IMMDEVICE: Guid =
    Guid::new(0xd666_063f, 0x1587, 0x4e43, [0x81, 0xf1, 0xb9, 0x48, 0xe8, 0x07, 0x36, 0x3f]);
const IID_IPROPERTYSTORE: Guid =
    Guid::new(0x886d_8eeb, 0x8cf2, 0x4446, [0x8d, 0x02, 0xcd, 0xba, 0x1d, 0xbd, 0xcf, 0x99]);
const IID_IAUDIOCLIENT: Guid =
    Guid::new(0x1cb9_ad4c, 0xdbfa, 0x4c32, [0xb1, 0x78, 0xc2, 0xf5, 0x68, 0xa7, 0x03, 0xb2]);
const IID_IAUDIOCLIENT2: Guid =
    Guid::new(0x7267_78cd, 0xf60a, 0x4eda, [0x82, 0xde, 0xe4, 0x76, 0x10, 0xcd, 0x78, 0xaa]);
const IID_IAUDIOCLIENT3: Guid =
    Guid::new(0x7ed4_ee07, 0x8e67, 0x4cd4, [0x8c, 0x1a, 0x2b, 0x7a, 0x59, 0x87, 0xad, 0x42]);
const IID_IAUDIORENDERCLIENT: Guid =
    Guid::new(0xf294_acfc, 0x3146, 0x4483, [0xa7, 0xbf, 0xad, 0xdc, 0xa7, 0xc2, 0x60, 0xe2]);
const IID_IAUDIOCAPTURECLIENT: Guid =
    Guid::new(0xc8ad_bd64, 0xe71e, 0x48a0, [0xa4, 0xde, 0x18, 0x5c, 0x39, 0x5c, 0xd3, 0x17]);
const IID_ISIMPLEAUDIOVOLUME: Guid =
    Guid::new(0x87ce_5498, 0x68d6, 0x44e5, [0x92, 0x15, 0x6d, 0xa4, 0x7e, 0xf8, 0x83, 0xd8]);
const IID_IAUDIOCLOCK: Guid =
    Guid::new(0xcd63_314f, 0x3fba, 0x4a1b, [0x81, 0x2c, 0xef, 0x96, 0x35, 0x87, 0x28, 0xe7]);
/// PKEY_Device_FriendlyName: this format id, property 14.
const FMTID_DEVICE_NAME: Guid =
    Guid::new(0xa45c_254e, 0xdf1c, 0x4efd, [0x80, 0x20, 0x67, 0xd1, 0x46, 0xa8, 0x50, 0xe0]);

const S_FALSE: HRESULT = 1;
/// HRESULT_FROM_WIN32(ERROR_NOT_FOUND).
const E_NOTFOUND: HRESULT = 0x8007_0490_u32 as i32;
const E_ACCESSDENIED: HRESULT = 0x8007_0005_u32 as i32;
const AUDCLNT_E_NOT_INITIALIZED: HRESULT = 0x8889_0001_u32 as i32;
const AUDCLNT_E_ALREADY_INITIALIZED: HRESULT = 0x8889_0002_u32 as i32;
const AUDCLNT_E_WRONG_ENDPOINT_TYPE: HRESULT = 0x8889_0003_u32 as i32;
const AUDCLNT_E_NOT_STOPPED: HRESULT = 0x8889_0005_u32 as i32;
const AUDCLNT_E_BUFFER_TOO_LARGE: HRESULT = 0x8889_0006_u32 as i32;
const AUDCLNT_E_OUT_OF_ORDER: HRESULT = 0x8889_0007_u32 as i32;
const AUDCLNT_E_UNSUPPORTED_FORMAT: HRESULT = 0x8889_0008_u32 as i32;
const AUDCLNT_E_INVALID_SIZE: HRESULT = 0x8889_0009_u32 as i32;
const AUDCLNT_E_EVENTHANDLE_NOT_SET: HRESULT = 0x8889_0014_u32 as i32;
const AUDCLNT_S_BUFFER_EMPTY: HRESULT = 0x0889_0001;

const E_RENDER: u32 = 0;
const E_CAPTURE: u32 = 1;
const E_ALL: u32 = 2;
const DEVICE_STATE_ACTIVE: u32 = 1;
const STREAMFLAGS_LOOPBACK: u32 = 0x2_0000;
const STREAMFLAGS_EVENTCALLBACK: u32 = 0x4_0000;
const BUFFERFLAGS_SILENT: u32 = 2;
/// The engine's period: 10 ms in 100-ns units.
const PERIOD: i64 = 100_000;
const MIN_PERIOD: i64 = 30_000;

const RENDER_ID: &str = "{0.0.0.00000000}.{f0dd105a-0001-4000-8000-000000000001}";
const CAPTURE_ID: &str = "{0.0.1.00000000}.{f0dd105a-0002-4000-8000-000000000002}";

fn present(flow: u32) -> bool {
    let st = state();
    if flow == E_RENDER { st.can_play() } else { st.can_capture() }
}

// ---- IMMDeviceEnumerator ---------------------------------------------

/// `CoCreateInstance(CLSID_MMDeviceEnumerator)`.
pub fn make_enumerator(iid: *const Guid, out: *mut u64) -> HRESULT {
    let this = new_object(&ENUM_VTABLE as *const VTable<8> as *const (), ());
    let hr = enum_query(this, iid, out);
    release_of::<()>(this);
    hr
}

extern "win64" fn enum_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<()>(this, &[IID_IMMDEVICEENUMERATOR], iid, out)
}

extern "win64" fn enum_add_ref(this: u64) -> u32 {
    add_ref_of::<()>(this)
}

extern "win64" fn enum_release(this: u64) -> u32 {
    release_of::<()>(this)
}

extern "win64" fn enum_endpoints(_this: u64, flow: u32, mask: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if flow > E_ALL {
        return E_INVALIDARG;
    }
    guarded(|| {
        let mut list = Vec::new();
        if mask & DEVICE_STATE_ACTIVE != 0 {
            for f in [E_RENDER, E_CAPTURE] {
                if (flow == E_ALL || flow == f) && present(f) {
                    list.push(f);
                }
            }
        }
        put(out, new_object(&COLLECTION_VTABLE as *const VTable<5> as *const (), list));
        S_OK
    })
}

extern "win64" fn enum_default(_this: u64, flow: u32, _role: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    if flow > E_CAPTURE {
        return E_INVALIDARG;
    }
    guarded(|| {
        if !present(flow) {
            return E_NOTFOUND;
        }
        put(out, new_device(flow));
        S_OK
    })
}

extern "win64" fn enum_device(_this: u64, id: *const u16, out: *mut u64) -> HRESULT {
    if out.is_null() || id.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let id = super::com::wide_arg(id).unwrap_or_default();
    guarded(|| {
        let flow = match id.as_str() {
            RENDER_ID => E_RENDER,
            CAPTURE_ID => E_CAPTURE,
            _ => return E_NOTFOUND,
        };
        if !present(flow) {
            return E_NOTFOUND;
        }
        put(out, new_device(flow));
        S_OK
    })
}

extern "win64" fn enum_notify(_this: u64, client: u64) -> HRESULT {
    if client == 0 { E_POINTER } else { S_OK }
}

static ENUM_VTABLE: VTable<8> = VTable([
    enum_query as *const (),
    enum_add_ref as *const (),
    enum_release as *const (),
    enum_endpoints as *const (),
    enum_default as *const (),
    enum_device as *const (),
    enum_notify as *const (),
    enum_notify as *const (),
]);

// ---- IMMDeviceCollection -------------------------------------------------

type Flows = Vec<u32>;

extern "win64" fn coll_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Flows>(this, &[IID_IMMDEVICECOLLECTION], iid, out)
}

extern "win64" fn coll_add_ref(this: u64) -> u32 {
    add_ref_of::<Flows>(this)
}

extern "win64" fn coll_release(this: u64) -> u32 {
    release_of::<Flows>(this)
}

extern "win64" fn coll_count(this: u64, out: *mut u32) -> HRESULT {
    // SAFETY: one of our collections.
    guarded(|| put32(out, unsafe { object::<Flows>(this) }.data.len() as u32))
}

extern "win64" fn coll_item(this: u64, i: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        // SAFETY: one of our collections.
        match unsafe { object::<Flows>(this) }.data.get(i as usize) {
            Some(&f) => {
                put(out, new_device(f));
                S_OK
            }
            None => {
                put(out, 0);
                E_INVALIDARG
            }
        }
    })
}

static COLLECTION_VTABLE: VTable<5> = VTable([
    coll_query as *const (),
    coll_add_ref as *const (),
    coll_release as *const (),
    coll_count as *const (),
    coll_item as *const (),
]);

// ---- IMMDevice and its property store ----------------------------------

/// A device object: its data flow.
struct Device(u32);

fn new_device(flow: u32) -> u64 {
    new_object(&DEVICE_VTABLE as *const VTable<7> as *const (), Device(flow))
}

fn flow_of(this: u64) -> u32 {
    // SAFETY: one of our devices or property stores (both hold a Device).
    guarded(|| unsafe { object::<Device>(this) }.data.0)
}

extern "win64" fn dev_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Device>(this, &[IID_IMMDEVICE], iid, out)
}

extern "win64" fn dev_add_ref(this: u64) -> u32 {
    add_ref_of::<Device>(this)
}

extern "win64" fn dev_release(this: u64) -> u32 {
    release_of::<Device>(this)
}

extern "win64" fn dev_activate(
    this: u64,
    iid: *const Guid,
    _ctx: u32,
    _params: u64,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let Some(g) = read_guid(iid) else { return E_POINTER };
    if ![IID_IAUDIOCLIENT, IID_IAUDIOCLIENT2, IID_IAUDIOCLIENT3].contains(&g) {
        return E_NOINTERFACE;
    }
    let flow = flow_of(this);
    guarded(|| {
        let c = Client {
            render: flow == E_RENDER,
            format: None,
            conv: None,
            buffer_frames: 0,
            ring: VecDeque::new(),
            scratch: Vec::new(),
            pending: None,
            started: false,
            event: 0,
            event_driven: false,
            stream: None,
            frames: 0,
            volume: 1.0,
            mute: false,
            registered: false,
        };
        put(out, new_object(&CLIENT_VTABLE as *const VTable<21> as *const (), c));
        S_OK
    })
}

extern "win64" fn dev_open_store(this: u64, _access: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let flow = flow_of(this);
    guarded(|| {
        put(out, new_object(&STORE_VTABLE as *const VTable<8> as *const (), Device(flow)));
        S_OK
    })
}

extern "win64" fn dev_id(this: u64, out: *mut *mut u16) -> HRESULT {
    let id = if flow_of(this) == E_RENDER { RENDER_ID } else { CAPTURE_ID };
    guarded(|| give_string(id, out))
}

extern "win64" fn dev_state(_this: u64, out: *mut u32) -> HRESULT {
    put32(out, DEVICE_STATE_ACTIVE)
}

static DEVICE_VTABLE: VTable<7> = VTable([
    dev_query as *const (),
    dev_add_ref as *const (),
    dev_release as *const (),
    dev_activate as *const (),
    dev_open_store as *const (),
    dev_id as *const (),
    dev_state as *const (),
]);

extern "win64" fn store_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Device>(this, &[IID_IPROPERTYSTORE], iid, out)
}

extern "win64" fn store_count(_this: u64, out: *mut u32) -> HRESULT {
    put32(out, 1)
}

extern "win64" fn store_at(_this: u64, i: u32, key: *mut u8) -> HRESULT {
    if key.is_null() {
        return E_POINTER;
    }
    if i != 0 {
        return E_INVALIDARG;
    }
    // SAFETY: a PROPERTYKEY (a GUID and a DWORD).
    unsafe {
        (key as *mut Guid).write_unaligned(FMTID_DEVICE_NAME);
        (key.add(16) as *mut u32).write_unaligned(14);
    }
    S_OK
}

/// `GetValue`: the friendly name (`PKEY_Device_FriendlyName`) as a
/// `VT_LPWSTR`; any other key is `VT_EMPTY`.
extern "win64" fn store_value(this: u64, key: *const u8, value: *mut u8) -> HRESULT {
    if key.is_null() || value.is_null() {
        return E_POINTER;
    }
    // SAFETY: a PROPERTYKEY and a PROPVARIANT (24 bytes) of the program.
    let (fmt, pid) = unsafe {
        ((key as *const Guid).read_unaligned(), (key.add(16) as *const u32).read_unaligned())
    };
    // SAFETY: as above.
    unsafe { core::ptr::write_bytes(value, 0, 24) };
    if fmt == FMTID_DEVICE_NAME && pid == 14 {
        let name = if flow_of(this) == E_RENDER {
            "Speakers (FoddiOS sound)"
        } else {
            "Line in (FoddiOS sound)"
        };
        let mut p: *mut u16 = core::ptr::null_mut();
        let hr = guarded(|| give_string(name, &mut p));
        if hr < 0 {
            return hr;
        }
        // SAFETY: as above: vt at 0 (VT_LPWSTR = 31), the pointer at 8.
        unsafe {
            (value as *mut u16).write_unaligned(31);
            (value.add(8) as *mut u64).write_unaligned(p as u64);
        }
    }
    S_OK
}

extern "win64" fn store_set(_this: u64, _key: u64, _value: u64) -> HRESULT {
    0x8003_0005_u32 as i32 // STG_E_ACCESSDENIED
}

extern "win64" fn store_commit(_this: u64) -> HRESULT {
    S_OK
}

static STORE_VTABLE: VTable<8> = VTable([
    store_query as *const (),
    dev_add_ref as *const (),
    dev_release as *const (),
    store_count as *const (),
    store_at as *const (),
    store_value as *const (),
    store_set as *const (),
    store_commit as *const (),
]);

// ---- IAudioClient ------------------------------------------------------

struct Client {
    render: bool,
    format: Option<Format>,
    /// Program format to device format (render) or back (capture).
    conv: Option<Converter>,
    buffer_frames: u32,
    /// Sound in the program's format: written and not yet sent to audiod
    /// (render), or recorded and not yet read (capture).
    ring: VecDeque<u8>,
    /// What `GetBuffer` hands out.
    scratch: Vec<u8>,
    /// Frames of the `GetBuffer` in progress.
    pending: Option<u32>,
    started: bool,
    event: u64,
    event_driven: bool,
    stream: Option<u64>,
    /// Frames played (render) or captured (capture) since the start.
    frames: u64,
    volume: f32,
    mute: bool,
    /// In winmm's list of clients the pump feeds.
    registered: bool,
}

impl Drop for Client {
    fn drop(&mut self) {
        let st = state();
        if let (Some(s), Some(a)) = (self.stream.take(), st.audio.as_mut()) {
            let _ = a.close(s, true);
        }
        let me = self as *mut Client as u64;
        st.clients.retain(|&c| c != me);
    }
}

fn client<'a>(this: u64) -> &'a mut Client {
    // SAFETY: an IAudioClient of ours (or a service object's client);
    // the winrun lock is held.
    unsafe { &mut object::<Client>(this).data }
}

extern "win64" fn cl_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    query_of::<Client>(this, &[IID_IAUDIOCLIENT, IID_IAUDIOCLIENT2, IID_IAUDIOCLIENT3], iid, out)
}

extern "win64" fn cl_add_ref(this: u64) -> u32 {
    add_ref_of::<Client>(this)
}

extern "win64" fn cl_release(this: u64) -> u32 {
    release_of::<Client>(this)
}

/// The engine's mix format: 48 kHz, stereo, 32-bit float, as a
/// `WAVEFORMATEXTENSIBLE` (40 bytes).
fn mix_format() -> [u8; 40] {
    let mut f = [0u8; 40];
    f[0..2].copy_from_slice(&winmm::WAVE_FORMAT_EXTENSIBLE.to_le_bytes());
    f[2..4].copy_from_slice(&2u16.to_le_bytes());
    f[4..8].copy_from_slice(&audio::RATE.to_le_bytes());
    f[8..12].copy_from_slice(&(audio::RATE * 8).to_le_bytes());
    f[12..14].copy_from_slice(&8u16.to_le_bytes());
    f[14..16].copy_from_slice(&32u16.to_le_bytes());
    f[16..18].copy_from_slice(&22u16.to_le_bytes());
    f[18..20].copy_from_slice(&32u16.to_le_bytes());
    f[20..24].copy_from_slice(&3u32.to_le_bytes()); // front left and right
    // KSDATAFORMAT_SUBTYPE_IEEE_FLOAT: {00000003-0000-0010-8000-00aa00389b71}
    let sub = Guid::new(3, 0, 0x10, [0x80, 0x00, 0x00, 0xaa, 0x00, 0x38, 0x9b, 0x71]);
    // SAFETY: 16 bytes at offset 24 of the 40.
    unsafe { (f.as_mut_ptr().add(24) as *mut Guid).write_unaligned(sub) };
    f
}

extern "win64" fn cl_initialize(
    this: u64,
    _mode: u32,
    flags: u32,
    duration: i64,
    _periodicity: i64,
    fmt: *const u8,
    _session: *const Guid,
) -> HRESULT {
    if fmt.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        let c = client(this);
        if c.format.is_some() {
            return AUDCLNT_E_ALREADY_INITIALIZED;
        }
        if flags & STREAMFLAGS_LOOPBACK != 0 {
            return AUDCLNT_E_WRONG_ENDPOINT_TYPE;
        }
        let Some(format) = Format::read(fmt) else { return AUDCLNT_E_UNSUPPORTED_FORMAT };
        // At least two periods; the duration is in 100-ns units.
        let duration = duration.max(2 * PERIOD) as u64;
        let frames = (duration * format.rate as u64).div_ceil(10_000_000) as u32;
        c.buffer_frames = frames;
        c.scratch = alloc::vec![0; frames as usize * format.block as usize];
        c.conv = Some(if c.render {
            Converter::new(format, Format::device())
        } else {
            Converter::new(Format::device(), format)
        });
        c.format = Some(format);
        c.event_driven = flags & STREAMFLAGS_EVENTCALLBACK != 0;
        S_OK
    })
}

extern "win64" fn cl_buffer_size(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| {
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        put32(out, c.buffer_frames)
    })
}

extern "win64" fn cl_latency(this: u64, out: *mut i64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    guarded(|| {
        if client(this).format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        // SAFETY: the program passed a pointer to a REFERENCE_TIME.
        unsafe { out.write_unaligned(PERIOD) };
        S_OK
    })
}

/// Frames the program wrote that have not played (render), or frames
/// waiting to be read (capture).
fn padding(c: &mut Client) -> u32 {
    let Some(f) = c.format else { return 0 };
    let mine = c.ring.len() / f.block as usize;
    if !c.render {
        return mine as u32;
    }
    let queued = match (c.stream, state().audio.as_mut()) {
        (Some(s), Some(a)) => a.state(s).map_or(0, |(q, _, _)| q),
        _ => 0,
    };
    let theirs = (queued / FRAME) as u64 * f.rate as u64 / audio::RATE as u64;
    (mine as u64 + theirs).min(c.buffer_frames as u64) as u32
}

extern "win64" fn cl_padding(this: u64, out: *mut u32) -> HRESULT {
    guarded(|| {
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        let p = padding(c);
        put32(out, p)
    })
}

extern "win64" fn cl_supported(
    _this: u64,
    _mode: u32,
    fmt: *const u8,
    closest: *mut u64,
) -> HRESULT {
    if fmt.is_null() {
        return E_POINTER;
    }
    if !closest.is_null() {
        put(closest, 0);
    }
    if Format::read(fmt).is_some() { S_OK } else { AUDCLNT_E_UNSUPPORTED_FORMAT }
}

extern "win64" fn cl_mix_format(_this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let f = mix_format();
    let p = guarded(|| super::ole32::CoTaskMemAlloc(f.len()));
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    // SAFETY: just allocated, 40 bytes.
    unsafe { core::ptr::copy_nonoverlapping(f.as_ptr(), p, f.len()) };
    put(out, p as u64);
    S_OK
}

extern "win64" fn cl_period(_this: u64, default: *mut i64, min: *mut i64) -> HRESULT {
    // SAFETY: null or pointers to REFERENCE_TIMEs of the program.
    unsafe {
        if !default.is_null() {
            default.write_unaligned(PERIOD);
        }
        if !min.is_null() {
            min.write_unaligned(MIN_PERIOD);
        }
    }
    S_OK
}

extern "win64" fn cl_start(this: u64) -> HRESULT {
    guarded(|| {
        let me = this;
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        if c.started {
            return AUDCLNT_E_NOT_STOPPED;
        }
        if c.event_driven && c.event == 0 {
            return AUDCLNT_E_EVENTHANDLE_NOT_SET;
        }
        let st = state();
        if c.stream.is_none() {
            let Some(a) = st.audio.as_mut() else { return E_NOTFOUND };
            let kind = if c.render { audio::PLAYBACK } else { audio::CAPTURE };
            match a.open(kind) {
                Ok(s) => c.stream = Some(s),
                // The user has not allowed this program to record.
                Err(libfoddi::syscall::EACCES) => return E_ACCESSDENIED,
                Err(_) => return E_OUTOFMEMORY,
            }
            apply_volume(c);
        }
        c.started = true;
        let obj = me;
        if !st.clients.contains(&obj) {
            st.clients.push(obj);
        }
        c.registered = true;
        winmm::ensure_pump();
        if c.event_driven && c.render {
            super::synch::SetEvent(c.event);
        }
        S_OK
    })
}

extern "win64" fn cl_stop(this: u64) -> HRESULT {
    guarded(|| {
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        if !c.started {
            return S_FALSE;
        }
        c.started = false;
        // A stopped recording gives the microphone back, so the taskbar
        // shows it only while the program really records.
        if !c.render
            && let (Some(s), Some(a)) = (c.stream.take(), state().audio.as_mut())
        {
            let _ = a.close(s, true);
        }
        S_OK
    })
}

extern "win64" fn cl_reset(this: u64) -> HRESULT {
    guarded(|| {
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        if c.started {
            return AUDCLNT_E_NOT_STOPPED;
        }
        c.ring.clear();
        c.frames = 0;
        if let (Some(s), Some(a)) = (c.stream.take(), state().audio.as_mut()) {
            let _ = a.close(s, true);
        }
        S_OK
    })
}

extern "win64" fn cl_event(this: u64, event: u64) -> HRESULT {
    guarded(|| {
        let c = client(this);
        if !c.event_driven {
            return 0x8889_0013_u32 as i32; // AUDCLNT_E_EVENTHANDLE_NOT_EXPECTED
        }
        c.event = event;
        S_OK
    })
}

extern "win64" fn cl_service(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let Some(g) = read_guid(iid) else { return E_POINTER };
    guarded(|| {
        let c = client(this);
        if c.format.is_none() {
            return AUDCLNT_E_NOT_INITIALIZED;
        }
        let vtable = match g {
            IID_IAUDIORENDERCLIENT if c.render => &RENDER_VTABLE as *const VTable<5> as *const (),
            IID_IAUDIOCAPTURECLIENT if !c.render => {
                &CAPTURE_VTABLE as *const VTable<6> as *const ()
            }
            IID_ISIMPLEAUDIOVOLUME => &VOLUME_VTABLE as *const VTable<7> as *const (),
            IID_IAUDIOCLOCK => &CLOCK_VTABLE as *const VTable<6> as *const (),
            _ => return E_NOINTERFACE,
        };
        add_ref_of::<Client>(this);
        put(out, new_object(vtable, Service { client: this, iid: g }));
        S_OK
    })
}

extern "win64" fn cl_offload(_this: u64, _category: u32, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a pointer to a BOOL.
    unsafe { out.write_unaligned(0) };
    S_OK
}

extern "win64" fn cl_properties(_this: u64, _props: u64) -> HRESULT {
    S_OK
}

extern "win64" fn cl_size_limits(
    _this: u64,
    _fmt: u64,
    _event: i32,
    min: *mut i64,
    max: *mut i64,
) -> HRESULT {
    // SAFETY: null or pointers to REFERENCE_TIMEs of the program.
    unsafe {
        if !min.is_null() {
            min.write_unaligned(2 * PERIOD);
        }
        if !max.is_null() {
            max.write_unaligned(20_000_000);
        }
    }
    S_OK
}

extern "win64" fn cl_engine_period(
    _this: u64,
    _fmt: u64,
    default: *mut u32,
    fundamental: *mut u32,
    min: *mut u32,
    max: *mut u32,
) -> HRESULT {
    // In frames at 48 kHz: 10 ms.
    for p in [default, fundamental, min, max] {
        if !p.is_null() {
            // SAFETY: a UINT32 of the program.
            unsafe { p.write_unaligned(480) };
        }
    }
    S_OK
}

extern "win64" fn cl_current_period(_this: u64, fmt: *mut u64, period: *mut u32) -> HRESULT {
    if !period.is_null() {
        // SAFETY: a UINT32 of the program.
        unsafe { period.write_unaligned(480) };
    }
    if fmt.is_null() { S_OK } else { cl_mix_format(0, fmt) }
}

extern "win64" fn cl_init_shared(
    this: u64,
    flags: u32,
    _period: u32,
    fmt: *const u8,
    session: *const Guid,
) -> HRESULT {
    cl_initialize(this, 0, flags, 0, 0, fmt, session)
}

static CLIENT_VTABLE: VTable<21> = VTable([
    cl_query as *const (),
    cl_add_ref as *const (),
    cl_release as *const (),
    cl_initialize as *const (),
    cl_buffer_size as *const (),
    cl_latency as *const (),
    cl_padding as *const (),
    cl_supported as *const (),
    cl_mix_format as *const (),
    cl_period as *const (),
    cl_start as *const (),
    cl_stop as *const (),
    cl_reset as *const (),
    cl_event as *const (),
    cl_service as *const (),
    cl_offload as *const (),
    cl_properties as *const (),
    cl_size_limits as *const (),
    cl_engine_period as *const (),
    cl_current_period as *const (),
    cl_init_shared as *const (),
]);

fn apply_volume(c: &mut Client) {
    let gain = if c.mute { 0 } else { (c.volume.clamp(0.0, 1.0) * 256.0) as u32 };
    if let (Some(s), Some(a)) = (c.stream, state().audio.as_mut()) {
        let _ = a.gain(s, gain);
    }
}

/// Moves one client's sound between its ring and audiod (winmm's pump,
/// every 10 ms, and render `ReleaseBuffer`). `this` is the client object.
pub(crate) fn pump_client(this: u64) {
    let c = client(this);
    let (Some(f), Some(stream)) = (c.format, c.stream) else { return };
    if !c.started {
        return;
    }
    let Some(a) = state().audio.as_mut() else { return };
    let Some(conv) = c.conv.as_mut() else { return };
    let mut buf = [0u8; 8192];
    if c.render {
        let Ok((queued, played, free)) = a.state(stream) else { return };
        c.frames = played * f.rate as u64 / audio::RATE as u64;
        // Keep no more than one buffer's worth in audiod.
        let limit = (c.buffer_frames as u64 * audio::RATE as u64 / f.rate as u64) as usize * FRAME;
        let mut budget = free.min(limit.saturating_sub(queued)) / FRAME * FRAME;
        while budget > 0 && !c.ring.is_empty() {
            let (front, _) = c.ring.as_slices();
            let take = front.len().min(4096) / f.block as usize * f.block as usize;
            if take == 0 {
                // A frame split across the ring's two halves.
                c.ring.make_contiguous();
                continue;
            }
            let want = budget.min(buf.len());
            let (used, made) = conv.run(&front[..take], &mut buf[..want]);
            c.ring.drain(..used);
            if made == 0 {
                break;
            }
            let _ = a.write(stream, &buf[..made]);
            budget -= made.min(budget);
        }
    } else {
        loop {
            let Ok(n) = a.read(stream, &mut buf) else {
                // The user took the permission back: audiod closed it.
                libfoddi::println!("winrun: the recording was stopped");
                c.stream = None;
                break;
            };
            if n == 0 {
                break;
            }
            let mut out = [0u8; 16384];
            let mut at = 0;
            while at < n {
                let (used, made) = conv.run(&buf[at..n], &mut out);
                at += used;
                c.ring.extend(&out[..made]);
                c.frames += (made / f.block as usize) as u64;
                if used == 0 {
                    break;
                }
            }
            // Keep at most a second of unread sound.
            let max = f.rate as usize * f.block as usize;
            if c.ring.len() > max {
                let drop = (c.ring.len() - max) / f.block as usize * f.block as usize;
                c.ring.drain(..drop);
            }
            if n < buf.len() {
                break;
            }
        }
    }
    if c.event_driven && c.event != 0 {
        super::synch::SetEvent(c.event);
    }
}

// ---- Service objects ---------------------------------------------------

/// An object `GetService` returns: it keeps its client alive.
struct Service {
    client: u64,
    iid: Guid,
}

impl Drop for Service {
    fn drop(&mut self) {
        release_of::<Client>(self.client);
    }
}

fn service(this: u64) -> (u64, Guid) {
    // SAFETY: one of our service objects; the winrun lock is held.
    guarded(|| {
        let s = unsafe { &object::<Service>(this).data };
        (s.client, s.iid)
    })
}

extern "win64" fn svc_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    let (_, own) = service(this);
    query_of::<Service>(this, &[own], iid, out)
}

extern "win64" fn svc_add_ref(this: u64) -> u32 {
    add_ref_of::<Service>(this)
}

extern "win64" fn svc_release(this: u64) -> u32 {
    release_of::<Service>(this)
}

extern "win64" fn render_get(this: u64, frames: u32, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    put(out, 0);
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        if c.pending.is_some() {
            return AUDCLNT_E_OUT_OF_ORDER;
        }
        if frames > c.buffer_frames - padding(c) {
            return AUDCLNT_E_BUFFER_TOO_LARGE;
        }
        if frames == 0 {
            return S_OK;
        }
        c.pending = Some(frames);
        put(out, c.scratch.as_mut_ptr() as u64);
        S_OK
    })
}

extern "win64" fn render_release(this: u64, frames: u32, flags: u32) -> HRESULT {
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        let Some(f) = c.format else { return AUDCLNT_E_NOT_INITIALIZED };
        match c.pending.take() {
            Some(n) if frames <= n => {}
            None if frames == 0 => return S_OK,
            None => return AUDCLNT_E_OUT_OF_ORDER,
            Some(_) => return AUDCLNT_E_INVALID_SIZE,
        }
        let bytes = frames as usize * f.block as usize;
        if flags & BUFFERFLAGS_SILENT != 0 {
            c.ring.extend(core::iter::repeat_n(0u8, bytes));
        } else {
            c.ring.extend(&c.scratch[..bytes]);
        }
        let started = c.started;
        if started {
            pump_client(cl);
        }
        S_OK
    })
}

static RENDER_VTABLE: VTable<5> = VTable([
    svc_query as *const (),
    svc_add_ref as *const (),
    svc_release as *const (),
    render_get as *const (),
    render_release as *const (),
]);

/// Capture packets are of one period (10 ms) at most.
fn packet_frames(c: &Client) -> u32 {
    let Some(f) = c.format else { return 0 };
    let have = (c.ring.len() / f.block as usize) as u32;
    have.min(f.rate / 100)
}

extern "win64" fn capture_get(
    this: u64,
    data: *mut u64,
    frames: *mut u32,
    flags: *mut u32,
    position: *mut u64,
    qpc: *mut u64,
) -> HRESULT {
    if data.is_null() || frames.is_null() || flags.is_null() {
        return E_POINTER;
    }
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        let Some(f) = c.format else { return AUDCLNT_E_NOT_INITIALIZED };
        if c.pending.is_some() {
            return AUDCLNT_E_OUT_OF_ORDER;
        }
        let n = packet_frames(c);
        put32(frames, n);
        put32(flags, 0);
        let start = c.frames - (c.ring.len() / f.block as usize) as u64;
        // SAFETY: null or pointers to UINT64s of the program.
        unsafe {
            if !position.is_null() {
                position.write_unaligned(start);
            }
            if !qpc.is_null() {
                qpc.write_unaligned(libfoddi::syscall::uptime_ms() * 10_000);
            }
        }
        if n == 0 {
            put(data, 0);
            return AUDCLNT_S_BUFFER_EMPTY;
        }
        let bytes = n as usize * f.block as usize;
        if c.scratch.len() < bytes {
            c.scratch.resize(bytes, 0);
        }
        for (d, s) in c.scratch[..bytes].iter_mut().zip(c.ring.iter()) {
            *d = *s;
        }
        c.pending = Some(n);
        put(data, c.scratch.as_mut_ptr() as u64);
        S_OK
    })
}

extern "win64" fn capture_release(this: u64, frames: u32) -> HRESULT {
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        let Some(f) = c.format else { return AUDCLNT_E_NOT_INITIALIZED };
        match c.pending.take() {
            Some(n) if frames == n || frames == 0 => {
                let bytes = (frames as usize * f.block as usize).min(c.ring.len());
                c.ring.drain(..bytes);
                S_OK
            }
            None if frames == 0 => S_OK,
            _ => AUDCLNT_E_INVALID_SIZE,
        }
    })
}

extern "win64" fn capture_next(this: u64, out: *mut u32) -> HRESULT {
    let (cl, _) = service(this);
    guarded(|| {
        let n = packet_frames(client(cl));
        put32(out, n)
    })
}

static CAPTURE_VTABLE: VTable<6> = VTable([
    svc_query as *const (),
    svc_add_ref as *const (),
    svc_release as *const (),
    capture_get as *const (),
    capture_release as *const (),
    capture_next as *const (),
]);

extern "win64" fn vol_set(this: u64, level: f32, _ctx: *const Guid) -> HRESULT {
    if !(0.0..=1.0).contains(&level) {
        return E_INVALIDARG;
    }
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        c.volume = level;
        apply_volume(c);
        S_OK
    })
}

extern "win64" fn vol_get(this: u64, out: *mut f32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (cl, _) = service(this);
    let v = guarded(|| client(cl).volume);
    // SAFETY: the program passed a pointer to a float.
    unsafe { out.write_unaligned(v) };
    S_OK
}

extern "win64" fn vol_mute(this: u64, mute: i32, _ctx: *const Guid) -> HRESULT {
    let (cl, _) = service(this);
    guarded(|| {
        let c = client(cl);
        c.mute = mute != 0;
        apply_volume(c);
        S_OK
    })
}

extern "win64" fn vol_get_mute(this: u64, out: *mut i32) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (cl, _) = service(this);
    let m = guarded(|| client(cl).mute);
    // SAFETY: the program passed a pointer to a BOOL.
    unsafe { out.write_unaligned(m as i32) };
    S_OK
}

static VOLUME_VTABLE: VTable<7> = VTable([
    svc_query as *const (),
    svc_add_ref as *const (),
    svc_release as *const (),
    vol_set as *const (),
    vol_get as *const (),
    vol_mute as *const (),
    vol_get_mute as *const (),
]);

/// `IAudioClock` counts frames of the program's format.
extern "win64" fn clock_frequency(this: u64, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let (cl, _) = service(this);
    let rate = guarded(|| client(cl).format.map_or(audio::RATE, |f| f.rate));
    put(out, rate as u64);
    S_OK
}

extern "win64" fn clock_position(this: u64, pos: *mut u64, qpc: *mut u64) -> HRESULT {
    if pos.is_null() {
        return E_POINTER;
    }
    let (cl, _) = service(this);
    let frames = guarded(|| {
        let c = client(cl);
        if c.render && c.started {
            pump_client(cl);
        }
        c.frames
    });
    put(pos, frames);
    if !qpc.is_null() {
        put(qpc, libfoddi::syscall::uptime_ms() * 10_000);
    }
    S_OK
}

extern "win64" fn clock_characteristics(_this: u64, out: *mut u32) -> HRESULT {
    put32(out, 0)
}

static CLOCK_VTABLE: VTable<6> = VTable([
    svc_query as *const (),
    svc_add_ref as *const (),
    svc_release as *const (),
    clock_frequency as *const (),
    clock_position as *const (),
    clock_characteristics as *const (),
]);
