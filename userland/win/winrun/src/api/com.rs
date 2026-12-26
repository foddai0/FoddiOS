//! The COM runtime in OLE32.dll: apartments, class objects, in-process
//! servers found in the registry, the task allocator and GUID helpers, from
//! Microsoft's public documentation of COM (day 10 of the Windows plan,
//! ADR-0040).
//!
//! Only in-process servers exist: `CoCreateInstance` finds
//! `HKCR\CLSID\{...}\InprocServer32` (HKEY_CURRENT_USER's
//! `Software\Classes` first, then HKEY_LOCAL_MACHINE's, as Windows merges
//! them), loads the DLL and asks its `DllGetClassObject`. Classes winrun
//! implements itself (the global interface table) and classes the program
//! registered with `CoRegisterClassObject` are found first. Apartments are
//! counted per thread so that `CoInitializeEx` answers as documented, but
//! there is no marshaling between them: every interface pointer works on
//! every thread, as with the free-threaded marshaler.
//!
//! Objects winrun implements are reached through their vtables, without the
//! thunk that takes the winrun lock, so their methods take it themselves
//! (`guarded`), and calls into the program's objects release it
//! (`call_out`).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::{exports, wstr};
use crate::memory::HEAP;
use crate::registry::{self, Hive};
use crate::threads::{self, call_out};
use alloc::string::String;
use alloc::vec::Vec;

pub type HRESULT = i32;
pub const S_OK: HRESULT = 0;
pub const S_FALSE: HRESULT = 1;
pub const E_NOINTERFACE: HRESULT = 0x8000_4002_u32 as i32;
pub const E_POINTER: HRESULT = 0x8000_4003_u32 as i32;
pub const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
pub const E_OUTOFMEMORY: HRESULT = 0x8007_000e_u32 as i32;
const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110_u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111_u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154_u32 as i32;
const REGDB_E_READREGDB: HRESULT = 0x8004_0150_u32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0_u32 as i32;
const CO_E_CLASSSTRING: HRESULT = 0x8004_01f3_u32 as i32;
const CO_E_DLLNOTFOUND: HRESULT = 0x8004_01f8_u32 as i32;
const CO_E_ERRORINDLL: HRESULT = 0x8004_01f9_u32 as i32;
const CO_E_OBJNOTREG: HRESULT = 0x8004_01fb_u32 as i32;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106_u32 as i32;

exports! {
    CLSIDFromProgID, CLSIDFromString, CoCreateGuid, CoCreateInstance, CoCreateInstanceEx,
    CoFreeUnusedLibraries, CoFreeUnusedLibrariesEx, CoGetClassObject, CoGetCurrentProcess,
    CoGetMalloc, CoInitialize, CoInitializeEx, CoInitializeSecurity, CoRegisterClassObject,
    CoResumeClassObjects, CoRevokeClassObject, CoUninitialize, IIDFromString, IsEqualGUID,
    OleInitialize, OleUninitialize, ProgIDFromCLSID, StringFromCLSID, StringFromGUID2,
    StringFromIID,
}

// ---- GUIDs ---------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
#[repr(C)]
pub struct Guid {
    pub d1: u32,
    pub d2: u16,
    pub d3: u16,
    pub d4: [u8; 8],
}

impl Guid {
    pub const fn new(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
        Guid { d1, d2, d3, d4 }
    }

    /// One of the interfaces COM defines, {xxxxxxxx-0000-0000-C000-000000000046}.
    pub(crate) const fn ole(d1: u32) -> Guid {
        Guid::new(d1, 0, 0, [0xc0, 0, 0, 0, 0, 0, 0, 0x46])
    }

    /// "{6B29FC40-CA47-1067-B31D-00DD010662DA}".
    pub fn text(&self) -> String {
        let d = &self.d4;
        alloc::format!(
            "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
            self.d1,
            self.d2,
            self.d3,
            d[0],
            d[1],
            d[2],
            d[3],
            d[4],
            d[5],
            d[6],
            d[7]
        )
    }

    /// Parses the braced form (the braces are required, as for
    /// `CLSIDFromString`).
    pub fn parse(s: &str) -> Option<Guid> {
        let s = s.strip_prefix('{')?.strip_suffix('}')?;
        let parts: Vec<&str> = s.split('-').collect();
        let lens = [8, 4, 4, 4, 12];
        if parts.len() != 5 || parts.iter().zip(lens).any(|(p, n)| p.len() != n) {
            return None;
        }
        let hex = |t: &str| u64::from_str_radix(t, 16).ok();
        let mut d4 = [0u8; 8];
        let tail = alloc::format!("{}{}", parts[3], parts[4]);
        for (i, b) in d4.iter_mut().enumerate() {
            *b = u8::from_str_radix(tail.get(i * 2..i * 2 + 2)?, 16).ok()?;
        }
        if !s.chars().all(|c| c == '-' || c.is_ascii_hexdigit()) {
            return None;
        }
        Some(Guid::new(hex(parts[0])? as u32, hex(parts[1])? as u16, hex(parts[2])? as u16, d4))
    }
}

pub const IID_IUNKNOWN: Guid = Guid::ole(0);
pub const IID_ICLASSFACTORY: Guid = Guid::ole(1);
pub const IID_IMALLOC: Guid = Guid::ole(2);
const IID_IGLOBALINTERFACETABLE: Guid = Guid::ole(0x146);
const CLSID_STDGLOBALINTERFACETABLE: Guid = Guid::ole(0x323);

/// Reads a GUID the program passed.
pub fn read_guid(p: *const Guid) -> Option<Guid> {
    // SAFETY: null or a GUID (16 bytes).
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

extern "win64" fn IsEqualGUID(a: *const Guid, b: *const Guid) -> i32 {
    (read_guid(a).is_some() && read_guid(a) == read_guid(b)) as i32
}

/// A random (version 4) GUID.
extern "win64" fn CoCreateGuid(out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let mut b = [0u8; 16];
    libfoddi::syscall::random(&mut b);
    b[7] = (b[7] & 0x0f) | 0x40; // version 4 (high nibble of d3)
    b[8] = (b[8] & 0x3f) | 0x80; // variant 10
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(&b[8..]);
    let g = Guid::new(
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        d4,
    );
    // SAFETY: the program passed a GUID.
    unsafe { out.write_unaligned(g) };
    S_OK
}

/// Writes the text form into a buffer of `cap` characters: the length with
/// its NUL, or 0 when it does not fit.
extern "win64" fn StringFromGUID2(g: *const Guid, out: *mut u16, cap: i32) -> i32 {
    let Some(g) = read_guid(g) else { return 0 };
    let text: Vec<u16> = g.text().encode_utf16().collect();
    if out.is_null() || cap < text.len() as i32 + 1 {
        return 0;
    }
    // SAFETY: the program passed `cap` characters.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
    }
    text.len() as i32 + 1
}

/// A string in task memory (`CoTaskMemAlloc`) for the program to free.
pub fn task_string(text: &str) -> *mut u16 {
    let units: Vec<u16> = text.encode_utf16().collect();
    let p = HEAP.alloc((units.len() as u64 + 1) * 2) as *mut u16;
    if !p.is_null() {
        // SAFETY: the block holds the text and its NUL.
        unsafe {
            core::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len());
            p.add(units.len()).write(0);
        }
    }
    p
}

pub(crate) fn give_string(text: &str, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let p = task_string(text);
    // SAFETY: the program passed a pointer to an LPOLESTR.
    unsafe { out.write_unaligned(p) };
    if p.is_null() { E_OUTOFMEMORY } else { S_OK }
}

extern "win64" fn StringFromCLSID(g: *const Guid, out: *mut *mut u16) -> HRESULT {
    match read_guid(g) {
        Some(g) => give_string(&g.text(), out),
        None => E_INVALIDARG,
    }
}

extern "win64" fn StringFromIID(g: *const Guid, out: *mut *mut u16) -> HRESULT {
    StringFromCLSID(g, out)
}

pub(crate) fn wide_arg(p: *const u16) -> Option<String> {
    // SAFETY: null or a NUL-terminated string.
    (!p.is_null()).then(|| super::utf16_to_string(unsafe { wstr(p) }))
}

fn put_guid(out: *mut Guid, g: Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program passed a GUID.
    unsafe { out.write_unaligned(g) };
    S_OK
}

/// The braced form, or a ProgID.
extern "win64" fn CLSIDFromString(text: *const u16, out: *mut Guid) -> HRESULT {
    let Some(text) = wide_arg(text) else { return put_guid(out, Guid::default()) };
    if let Some(g) = Guid::parse(&text) {
        return put_guid(out, g);
    }
    match clsid_of_progid(&text) {
        Some(g) => put_guid(out, g),
        None => {
            put_guid(out, Guid::default());
            CO_E_CLASSSTRING
        }
    }
}

extern "win64" fn IIDFromString(text: *const u16, out: *mut Guid) -> HRESULT {
    match wide_arg(text).as_deref().and_then(Guid::parse) {
        Some(g) => put_guid(out, g),
        None => E_INVALIDARG,
    }
}

// ---- The classes in the registry ------------------------------------------------

/// A key of HKEY_CLASSES_ROOT: the user's classes first, then the
/// machine's.
fn classes_key(path: &str) -> Option<registry::Key> {
    let user = registry::split(&alloc::format!("Software\\Classes\\{path}"));
    let machine = registry::split(&alloc::format!("SOFTWARE\\Classes\\{path}"));
    registry::view(Hive::CurrentUser)
        .find(&user)
        .cloned()
        .or_else(|| registry::view(Hive::LocalMachine).find(&machine).cloned())
}

/// A REG_SZ or REG_EXPAND_SZ value as text.
fn text_value(key: &registry::Key, name: &str) -> Option<String> {
    let v = key.value(name)?;
    if v.kind != registry::REG_SZ && v.kind != registry::REG_EXPAND_SZ {
        return None;
    }
    let units: Vec<u16> =
        v.data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let n = units.iter().position(|&u| u == 0).unwrap_or(units.len());
    let text = super::utf16_to_string(&units[..n]);
    Some(if v.kind == registry::REG_EXPAND_SZ { crate::env::expand(&text) } else { text })
}

fn clsid_of_progid(progid: &str) -> Option<Guid> {
    let key = classes_key(&alloc::format!("{progid}\\CLSID"))?;
    Guid::parse(&text_value(&key, "")?)
}

extern "win64" fn CLSIDFromProgID(progid: *const u16, out: *mut Guid) -> HRESULT {
    match wide_arg(progid).as_deref().and_then(clsid_of_progid) {
        Some(g) => put_guid(out, g),
        None => CO_E_CLASSSTRING,
    }
}

extern "win64" fn ProgIDFromCLSID(clsid: *const Guid, out: *mut *mut u16) -> HRESULT {
    let Some(g) = read_guid(clsid) else { return E_INVALIDARG };
    let Some(key) = classes_key(&alloc::format!("CLSID\\{}\\ProgID", g.text())) else {
        return REGDB_E_CLASSNOTREG;
    };
    match text_value(&key, "") {
        Some(p) => give_string(&p, out),
        None => REGDB_E_READREGDB,
    }
}

// ---- Calling objects ---------------------------------------------------------------

/// Runs `f` holding the winrun lock: for methods of winrun's own objects,
/// which the program calls through their vtables without the thunk.
pub fn guarded<R>(f: impl FnOnce() -> R) -> R {
    let had = threads::locked_by_me();
    if !had {
        threads::lock();
    }
    let r = f();
    if !had {
        threads::unlock();
    }
    r
}

type QueryInterfaceFn = extern "win64" fn(u64, *const Guid, *mut u64) -> HRESULT;
type RefFn = extern "win64" fn(u64) -> u32;
type CreateInstanceFn = extern "win64" fn(u64, u64, *const Guid, *mut u64) -> HRESULT;

/// Method `index` of the COM object at `obj`.
///
/// # Safety
/// `obj` points to a COM object whose vtable has that many methods.
unsafe fn method(obj: u64, index: usize) -> u64 {
    // SAFETY: as the caller promises.
    unsafe { ((obj as *const *const u64).read()).add(index).read() }
}

/// `obj->QueryInterface(iid, out)`, without the lock.
pub fn query_interface(obj: u64, iid: &Guid, out: *mut u64) -> HRESULT {
    // SAFETY: an interface pointer: method 0 is QueryInterface.
    let f: QueryInterfaceFn = unsafe { core::mem::transmute(method(obj, 0)) };
    call_out(|| f(obj, iid, out))
}

pub fn add_ref(obj: u64) -> u32 {
    // SAFETY: method 1 of every interface is AddRef.
    let f: RefFn = unsafe { core::mem::transmute(method(obj, 1)) };
    call_out(|| f(obj))
}

pub fn release(obj: u64) -> u32 {
    // SAFETY: method 2 of every interface is Release.
    let f: RefFn = unsafe { core::mem::transmute(method(obj, 2)) };
    call_out(|| f(obj))
}

fn create_instance(factory: u64, outer: u64, iid: &Guid, out: *mut u64) -> HRESULT {
    // SAFETY: an IClassFactory: method 3 is CreateInstance.
    let f: CreateInstanceFn = unsafe { core::mem::transmute(method(factory, 3)) };
    call_out(|| f(factory, outer, iid, out))
}

// ---- Apartments ----------------------------------------------------------------------

const COINIT_APARTMENTTHREADED: u32 = 2;

/// Threads in COM: (thread id, initializations, single-threaded apartment).
static APARTMENTS: super::msvcrt::Global<Vec<(u32, u32, bool)>> =
    super::msvcrt::Global::new(Vec::new());

fn apartments() -> &'static mut Vec<(u32, u32, bool)> {
    // SAFETY: winrun's lock is held by every caller.
    unsafe { &mut *APARTMENTS.ptr() }
}

fn init(flags: u32) -> HRESULT {
    let sta = flags & COINIT_APARTMENTTHREADED != 0;
    let me = threads::current_id();
    let list = apartments();
    if let Some(entry) = list.iter_mut().find(|e| e.0 == me) {
        if entry.2 != sta {
            return RPC_E_CHANGED_MODE;
        }
        entry.1 += 1;
        return S_FALSE;
    }
    list.push((me, 1, sta));
    S_OK
}

/// Whether this thread may use COM: it entered an apartment, or some
/// thread of the process entered the multi-threaded one (which then
/// includes every thread, as on Windows).
fn initialized() -> bool {
    let me = threads::current_id();
    apartments().iter().any(|e| e.0 == me || !e.2)
}

/// `CoGetApartmentType`: the apartment the calling thread is in. A thread
/// that did not enter one is in the implicit multi-threaded apartment
/// when another thread made it.
pub(super) extern "win64" fn CoGetApartmentType(kind: *mut i32, qualifier: *mut i32) -> HRESULT {
    const APTTYPE_STA: i32 = 0;
    const APTTYPE_MTA: i32 = 1;
    const APTTYPEQUALIFIER_NONE: i32 = 0;
    const APTTYPEQUALIFIER_IMPLICIT_MTA: i32 = 1;
    const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01F0_u32 as HRESULT;
    if kind.is_null() || qualifier.is_null() {
        return 0x8007_0057_u32 as HRESULT; // E_INVALIDARG
    }
    let me = threads::current_id();
    let list = apartments();
    let (k, q) = if let Some(e) = list.iter().find(|e| e.0 == me) {
        (if e.2 { APTTYPE_STA } else { APTTYPE_MTA }, APTTYPEQUALIFIER_NONE)
    } else if list.iter().any(|e| !e.2) {
        (APTTYPE_MTA, APTTYPEQUALIFIER_IMPLICIT_MTA)
    } else {
        return CO_E_NOTINITIALIZED;
    };
    // SAFETY: the program passed two pointers to ints.
    unsafe {
        kind.write_unaligned(k);
        qualifier.write_unaligned(q);
    }
    S_OK
}

extern "win64" fn CoInitializeEx(_reserved: u64, flags: u32) -> HRESULT {
    init(flags)
}

extern "win64" fn CoInitialize(_reserved: u64) -> HRESULT {
    init(COINIT_APARTMENTTHREADED)
}

extern "win64" fn OleInitialize(_reserved: u64) -> HRESULT {
    init(COINIT_APARTMENTTHREADED)
}

extern "win64" fn CoUninitialize() {
    let me = threads::current_id();
    let list = apartments();
    if let Some(i) = list.iter().position(|e| e.0 == me) {
        list[i].1 -= 1;
        if list[i].1 == 0 {
            list.remove(i);
        }
    }
}

extern "win64" fn OleUninitialize() {
    CoUninitialize()
}

/// Security is not enforced between objects of one process.
extern "win64" fn CoInitializeSecurity(
    _desc: u64,
    _count: i32,
    _services: u64,
    _reserved: u64,
    _authn: u32,
    _imp: u32,
    _auth_list: u64,
    _caps: u32,
    _reserved3: u64,
) -> HRESULT {
    S_OK
}

extern "win64" fn CoGetCurrentProcess() -> u32 {
    libfoddi::syscall::getpid() as u32
}

// ---- Class objects ---------------------------------------------------------------------

/// Class objects the program registered: (cookie, class, IUnknown).
static REGISTERED: super::msvcrt::Global<Vec<(u32, Guid, u64)>> =
    super::msvcrt::Global::new(Vec::new());
static NEXT_COOKIE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(1);

fn registered() -> &'static mut Vec<(u32, Guid, u64)> {
    // SAFETY: winrun's lock is held by every caller.
    unsafe { &mut *REGISTERED.ptr() }
}

/// In-process servers loaded so far: (module, DllCanUnloadNow, freed).
static SERVERS: super::msvcrt::Global<Vec<(u64, u64)>> = super::msvcrt::Global::new(Vec::new());

fn servers() -> &'static mut Vec<(u64, u64)> {
    // SAFETY: winrun's lock is held by every caller.
    unsafe { &mut *SERVERS.ptr() }
}

extern "win64" fn CoRegisterClassObject(
    clsid: *const Guid,
    unknown: u64,
    _context: u32,
    _flags: u32,
    cookie: *mut u32,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid) else { return E_INVALIDARG };
    if unknown == 0 || cookie.is_null() {
        return E_INVALIDARG;
    }
    add_ref(unknown);
    let c = NEXT_COOKIE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
    registered().push((c, clsid, unknown));
    // SAFETY: the program passed a pointer to a DWORD.
    unsafe { cookie.write_unaligned(c) };
    S_OK
}

extern "win64" fn CoRevokeClassObject(cookie: u32) -> HRESULT {
    let list = registered();
    let Some(i) = list.iter().position(|e| e.0 == cookie) else { return CO_E_OBJNOTREG };
    let (_, _, unknown) = list.remove(i);
    release(unknown);
    S_OK
}

extern "win64" fn CoResumeClassObjects() -> HRESULT {
    S_OK
}

/// Asks an in-process server DLL for its class object.
fn server_class_object(clsid: &Guid, iid: &Guid, out: *mut u64) -> HRESULT {
    let Some(key) = classes_key(&alloc::format!("CLSID\\{}\\InprocServer32", clsid.text())) else {
        return REGDB_E_CLASSNOTREG;
    };
    let Some(path) = text_value(&key, "").filter(|p| !p.is_empty()) else {
        return REGDB_E_CLASSNOTREG;
    };
    let module = super::kernel32::load_library(path.as_bytes());
    if module == 0 {
        return CO_E_DLLNOTFOUND;
    }
    let get = super::kernel32::GetProcAddress(module, c"DllGetClassObject".as_ptr() as *const u8);
    if get == 0 {
        return CO_E_ERRORINDLL;
    }
    let unload = super::kernel32::GetProcAddress(module, c"DllCanUnloadNow".as_ptr() as *const u8);
    if !servers().iter().any(|s| s.0 == module) {
        servers().push((module, unload));
    }
    type GetClassObjectFn = extern "win64" fn(*const Guid, *const Guid, *mut u64) -> HRESULT;
    // SAFETY: DllGetClassObject has this signature.
    let f: GetClassObjectFn = unsafe { core::mem::transmute(get) };
    call_out(|| f(clsid, iid, out))
}

fn class_object(clsid: &Guid, iid: &Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(0) };
    if !initialized() {
        return CO_E_NOTINITIALIZED;
    }
    if let Some(&(_, _, unknown)) = registered().iter().find(|e| e.1 == *clsid) {
        return query_interface(unknown, iid, out);
    }
    if let Some(factory) = builtin_factory(clsid) {
        return factory_query(factory, iid, out);
    }
    server_class_object(clsid, iid, out)
}

extern "win64" fn CoGetClassObject(
    clsid: *const Guid,
    _context: u32,
    _server: u64,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    let (Some(clsid), Some(iid)) = (read_guid(clsid), read_guid(iid)) else { return E_INVALIDARG };
    class_object(&clsid, &iid, out)
}

fn create(clsid: &Guid, outer: u64, iid: &Guid, out: *mut u64) -> HRESULT {
    let mut factory = 0u64;
    let hr = class_object(clsid, &IID_ICLASSFACTORY, &mut factory);
    if hr < 0 {
        return hr;
    }
    // SAFETY: checked non-null by class_object.
    let r = create_instance(factory, outer, iid, out);
    release(factory);
    r
}

extern "win64" fn CoCreateInstance(
    clsid: *const Guid,
    outer: u64,
    _context: u32,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    let (Some(clsid), Some(iid)) = (read_guid(clsid), read_guid(iid)) else { return E_INVALIDARG };
    if out.is_null() {
        return E_POINTER;
    }
    create(&clsid, outer, &iid, out)
}

/// MULTI_QI: an IID pointer, the interface, its HRESULT (24 bytes each).
extern "win64" fn CoCreateInstanceEx(
    clsid: *const Guid,
    outer: u64,
    _context: u32,
    _server: u64,
    count: u32,
    results: *mut u64,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid) else { return E_INVALIDARG };
    if count == 0 || results.is_null() {
        return E_INVALIDARG;
    }
    let mut unknown = 0u64;
    let hr = create(&clsid, outer, &IID_IUNKNOWN, &mut unknown);
    let mut got = 0;
    for i in 0..count as usize {
        // SAFETY: the program passed `count` MULTI_QI records.
        unsafe {
            let rec = results.add(i * 3);
            let iid = read_guid(rec.read() as *const Guid);
            let mut itf = 0u64;
            let r = match (hr, iid) {
                (h, _) if h < 0 => h,
                (_, Some(iid)) => query_interface(unknown, &iid, &mut itf),
                _ => E_INVALIDARG,
            };
            rec.add(1).write(itf);
            (rec.add(2) as *mut i32).write(r);
            got += (r >= 0) as u32;
        }
    }
    if hr < 0 {
        return hr;
    }
    release(unknown);
    match got {
        0 => E_NOINTERFACE,
        n if n < count => 0x0004_0012, // CO_S_NOTALLINTERFACES
        _ => S_OK,
    }
}

/// Asks each loaded server whether it may be unloaded. FoddiOS keeps
/// DLLs mapped (`FreeLibrary` does not unmap), so a server that says yes is
/// only forgotten, and asked again by its next use.
extern "win64" fn CoFreeUnusedLibrariesEx(_delay: u32, _reserved: u32) {
    let list: Vec<(u64, u64)> = servers().clone();
    for (module, unload) in list {
        if unload == 0 {
            continue;
        }
        type CanUnloadFn = extern "win64" fn() -> HRESULT;
        // SAFETY: DllCanUnloadNow has this signature.
        let f: CanUnloadFn = unsafe { core::mem::transmute(unload) };
        if call_out(|| f()) == S_OK {
            servers().retain(|s| s.0 != module);
        }
    }
}

extern "win64" fn CoFreeUnusedLibraries() {
    CoFreeUnusedLibrariesEx(0, 0)
}

// ---- Built-in objects --------------------------------------------------------------------

/// A static object of winrun's: its vtable pointer.
#[repr(C)]
struct Static {
    vtable: *const (),
}

// SAFETY: the object is immutable; its methods take the winrun lock.
unsafe impl Sync for Static {}

/// A vtable: the methods' addresses.
#[repr(transparent)]
pub(crate) struct VTable<const N: usize>(pub(crate) [*const (); N]);

// SAFETY: immutable function addresses.
unsafe impl<const N: usize> Sync for VTable<N> {}

/// QueryInterface for a static object implementing `own` (and IUnknown).
fn static_query(this: u64, own: &Guid, iid: *const Guid, out: *mut u64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let ok = read_guid(iid).is_some_and(|g| g == IID_IUNKNOWN || g == *own);
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(if ok { this } else { 0 }) };
    if ok { S_OK } else { E_NOINTERFACE }
}

/// Static objects are never freed: their counts stay at 1.
extern "win64" fn static_ref(_this: u64) -> u32 {
    1
}

// IMalloc over the task allocator.

extern "win64" fn malloc_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    static_query(this, &IID_IMALLOC, iid, out)
}

extern "win64" fn malloc_alloc(_this: u64, size: usize) -> *mut u8 {
    guarded(|| super::ole32::CoTaskMemAlloc(size))
}

extern "win64" fn malloc_realloc(_this: u64, p: *mut u8, size: usize) -> *mut u8 {
    guarded(|| super::ole32::CoTaskMemRealloc(p, size))
}

extern "win64" fn malloc_free(_this: u64, p: *mut u8) {
    guarded(|| super::ole32::CoTaskMemFree(p))
}

extern "win64" fn malloc_size(_this: u64, p: *mut u8) -> usize {
    if p.is_null() {
        return usize::MAX;
    }
    guarded(|| HEAP.size(p).map_or(usize::MAX, |s| s as usize))
}

extern "win64" fn malloc_did_alloc(_this: u64, p: *mut u8) -> i32 {
    if p.is_null() {
        return -1;
    }
    guarded(|| HEAP.size(p).is_some() as i32)
}

extern "win64" fn malloc_minimize(_this: u64) {}

static MALLOC_VTABLE: VTable<9> = VTable([
    malloc_query as *const (),
    static_ref as *const (),
    static_ref as *const (),
    malloc_alloc as *const (),
    malloc_realloc as *const (),
    malloc_free as *const (),
    malloc_size as *const (),
    malloc_did_alloc as *const (),
    malloc_minimize as *const (),
]);

static MALLOC: Static = Static { vtable: &MALLOC_VTABLE as *const VTable<9> as *const () };

pub(super) extern "win64" fn CoGetMalloc(context: u32, out: *mut u64) -> HRESULT {
    if context != 1 {
        return E_INVALIDARG; // only MEMCTX_TASK
    }
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a pointer to an IMalloc pointer.
    unsafe { out.write_unaligned(&MALLOC as *const Static as u64) };
    S_OK
}

// The global interface table: interface pointers by cookie.

static GIT_ENTRIES: super::msvcrt::Global<Vec<(u32, u64)>> = super::msvcrt::Global::new(Vec::new());

fn git_entries() -> &'static mut Vec<(u32, u64)> {
    // SAFETY: the callers hold the winrun lock.
    unsafe { &mut *GIT_ENTRIES.ptr() }
}

extern "win64" fn git_query(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    static_query(this, &IID_IGLOBALINTERFACETABLE, iid, out)
}

extern "win64" fn git_register(
    _this: u64,
    unknown: u64,
    iid: *const Guid,
    cookie: *mut u32,
) -> HRESULT {
    guarded(|| {
        let Some(iid) = read_guid(iid) else { return E_INVALIDARG };
        if unknown == 0 || cookie.is_null() {
            return E_INVALIDARG;
        }
        let mut itf = 0u64;
        let hr = query_interface(unknown, &iid, &mut itf);
        if hr < 0 {
            return hr;
        }
        let c = NEXT_COOKIE.fetch_add(1, core::sync::atomic::Ordering::Relaxed);
        git_entries().push((c, itf));
        // SAFETY: the program passed a pointer to a DWORD.
        unsafe { cookie.write_unaligned(c) };
        S_OK
    })
}

extern "win64" fn git_revoke(_this: u64, cookie: u32) -> HRESULT {
    guarded(|| {
        let list = git_entries();
        let Some(i) = list.iter().position(|e| e.0 == cookie) else { return E_INVALIDARG };
        let (_, itf) = list.remove(i);
        release(itf);
        S_OK
    })
}

extern "win64" fn git_get(_this: u64, cookie: u32, iid: *const Guid, out: *mut u64) -> HRESULT {
    guarded(|| {
        let Some(iid) = read_guid(iid) else { return E_INVALIDARG };
        if out.is_null() {
            return E_POINTER;
        }
        match git_entries().iter().find(|e| e.0 == cookie) {
            Some(&(_, itf)) => query_interface(itf, &iid, out),
            None => E_INVALIDARG,
        }
    })
}

static GIT_VTABLE: VTable<6> = VTable([
    git_query as *const (),
    static_ref as *const (),
    static_ref as *const (),
    git_register as *const (),
    git_revoke as *const (),
    git_get as *const (),
]);

static GIT: Static = Static { vtable: &GIT_VTABLE as *const VTable<6> as *const () };

// Class factories of the built-in classes.

/// A built-in class: its factory object and how it makes an object,
/// given the IID asked for and where to put the interface.
struct Builtin {
    clsid: Guid,
    factory: &'static Static,
    make: fn(*const Guid, *mut u64) -> HRESULT,
}

static BUILTINS: [Builtin; 5] = [
    Builtin { clsid: CLSID_STDGLOBALINTERFACETABLE, factory: &GIT_FACTORY, make: make_git },
    Builtin {
        clsid: super::filedialog::CLSID_FILEOPENDIALOG,
        factory: &OPEN_DIALOG_FACTORY,
        make: super::filedialog::make_open,
    },
    Builtin {
        clsid: super::filedialog::CLSID_FILESAVEDIALOG,
        factory: &SAVE_DIALOG_FACTORY,
        make: super::filedialog::make_save,
    },
    Builtin {
        clsid: super::shelllink::CLSID_SHELLLINK,
        factory: &SHELL_LINK_FACTORY,
        make: super::shelllink::make,
    },
    Builtin {
        clsid: super::mmdevapi::CLSID_MMDEVICEENUMERATOR,
        factory: &MMDEVICE_FACTORY,
        make: super::mmdevapi::make_enumerator,
    },
];

/// The global interface table is one static object.
fn make_git(iid: *const Guid, out: *mut u64) -> HRESULT {
    git_query(&GIT as *const Static as u64, iid, out)
}

extern "win64" fn factory_query_method(this: u64, iid: *const Guid, out: *mut u64) -> HRESULT {
    static_query(this, &IID_ICLASSFACTORY, iid, out)
}

extern "win64" fn factory_create(
    this: u64,
    outer: u64,
    iid: *const Guid,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // SAFETY: the program passed a pointer to an interface pointer.
    unsafe { out.write_unaligned(0) };
    if outer != 0 {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(b) = BUILTINS.iter().find(|b| b.factory as *const Static as u64 == this) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    guarded(|| (b.make)(iid, out))
}

extern "win64" fn factory_lock(_this: u64, _lock: i32) -> HRESULT {
    S_OK
}

static FACTORY_VTABLE: VTable<5> = VTable([
    factory_query_method as *const (),
    static_ref as *const (),
    static_ref as *const (),
    factory_create as *const (),
    factory_lock as *const (),
]);

static GIT_FACTORY: Static = Static { vtable: &FACTORY_VTABLE as *const VTable<5> as *const () };
static OPEN_DIALOG_FACTORY: Static =
    Static { vtable: &FACTORY_VTABLE as *const VTable<5> as *const () };
static SAVE_DIALOG_FACTORY: Static =
    Static { vtable: &FACTORY_VTABLE as *const VTable<5> as *const () };
static SHELL_LINK_FACTORY: Static =
    Static { vtable: &FACTORY_VTABLE as *const VTable<5> as *const () };
static MMDEVICE_FACTORY: Static =
    Static { vtable: &FACTORY_VTABLE as *const VTable<5> as *const () };

fn builtin_factory(clsid: &Guid) -> Option<u64> {
    BUILTINS.iter().find(|b| b.clsid == *clsid).map(|b| b.factory as *const Static as u64)
}

fn factory_query(factory: u64, iid: &Guid, out: *mut u64) -> HRESULT {
    factory_query_method(factory, iid, out)
}
