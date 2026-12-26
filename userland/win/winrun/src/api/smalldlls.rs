//! Small additions to several DLLs that Chromium's content_shell imports
//! (ADR-0133), from Microsoft's public documentation of each function,
//! and small DLLs of their own: SHLWAPI, WTSAPI32, PROPSYS, OLEACC and
//! UIAutomationCore.
//!
//! Where FoddiOS has no counterpart, the function says so with its
//! documented failure (COM classes that are not registered, proxy
//! auto-detection that found nothing, notifications that never come).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::kernel32::fail;
use super::{utf16_to_string, wstr};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
type HRESULT = i32;
const S_OK: HRESULT = 0;
const E_NOTIMPL: HRESULT = 0x8000_4001u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003u32 as i32;

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for the value.
        unsafe { out.write_unaligned(v) };
    }
}

/// OLE32.dll and its additions here.
pub fn ole32(name: &[u8]) -> Option<usize> {
    super::ole32_lookup(name).or_else(|| ole32x::lookup(name))
}

pub fn oleaut32(name: &[u8]) -> Option<usize> {
    super::oleaut32::lookup(name).or_else(|| oleaut32x::lookup(name))
}

pub fn shell32(name: &[u8]) -> Option<usize> {
    super::shell32_lookup(name).or_else(|| shell32x::lookup(name))
}

pub fn userenv(name: &[u8]) -> Option<usize> {
    super::folders::userenv::lookup(name)
        .or_else(|| userenvx::lookup(name))
        .or_else(|| super::browserdlls::userenv::lookup(name))
}

pub fn dwmapi(name: &[u8]) -> Option<usize> {
    super::dwm::dwmapi::lookup(name).or_else(|| dwmapix::lookup(name))
}

pub fn uxtheme(name: &[u8]) -> Option<usize> {
    super::dwm::uxtheme::lookup(name).or_else(|| uxthemex::lookup(name))
}

pub fn iphlpapi(name: &[u8]) -> Option<usize> {
    super::iphlpapi::lookup(name)
        .or_else(|| iphlpapix::lookup(name))
        .or_else(|| super::browserdlls::iphlpapi::lookup(name))
}

pub fn winhttp(name: &[u8]) -> Option<usize> {
    super::winhttp::lookup(name)
        .or_else(|| winhttpx::lookup(name))
        .or_else(|| super::browserdlls::winhttp::lookup(name))
}

pub fn urlmon(name: &[u8]) -> Option<usize> {
    super::urlmon::lookup(name).or_else(|| urlmonx::lookup(name))
}

mod ole32x {
    use super::*;

    exports! {
        CoIncrementMTAUsage, CoDecrementMTAUsage, CoRegisterInitializeSpy, CoRevokeInitializeSpy,
        PropVariantClear, PropVariantCopy, RegisterDragDrop, RevokeDragDrop, DoDragDrop,
        CreateStreamOnHGlobal, GetHGlobalFromStream, RoGetAgileReference,
    }

    /// Keeps the multithreaded apartment alive: winrun's COM has no
    /// apartments to tear down, so a cookie is all it takes.
    extern "win64" fn CoIncrementMTAUsage(cookie: *mut u64) -> HRESULT {
        if cookie.is_null() {
            return E_POINTER;
        }
        put(cookie, 1);
        S_OK
    }

    extern "win64" fn CoDecrementMTAUsage(_cookie: u64) -> HRESULT {
        S_OK
    }

    /// Initialization spies are kept but never called (winrun's
    /// CoInitialize does not report to them).
    extern "win64" fn CoRegisterInitializeSpy(spy: u64, cookie: *mut u64) -> HRESULT {
        if spy == 0 || cookie.is_null() {
            return E_INVALIDARG;
        }
        put(cookie, 1);
        S_OK
    }

    extern "win64" fn CoRevokeInitializeSpy(_cookie: u64) -> HRESULT {
        S_OK
    }

    const VT_BSTR: u16 = 8;
    const VT_UNKNOWN: u16 = 13;
    const VT_LPSTR: u16 = 30;
    const VT_LPWSTR: u16 = 31;

    /// Clears a PROPVARIANT (24 bytes), freeing what it owns of the kinds
    /// winrun hands out: strings and interface pointers.
    extern "win64" fn PropVariantClear(pv: *mut u8) -> HRESULT {
        if pv.is_null() {
            return S_OK;
        }
        // SAFETY: the program's PROPVARIANT.
        let (vt, value) = unsafe {
            ((pv as *const u16).read_unaligned(), (pv.add(8) as *const u64).read_unaligned())
        };
        match vt {
            VT_BSTR if value != 0 => {
                super::super::oleaut32::free_bstr(value as *mut u16);
            }
            VT_LPSTR | VT_LPWSTR if value != 0 => {
                super::super::ole32::CoTaskMemFree(value as *mut u8);
            }
            VT_UNKNOWN if value != 0 => {
                // SAFETY: an interface pointer: its vtable's Release is at 2.
                unsafe {
                    let vtbl = (value as *const *const u64).read();
                    let release: extern "win64" fn(u64) -> u32 =
                        core::mem::transmute(vtbl.add(2).read());
                    release(value);
                }
            }
            _ => {}
        }
        // SAFETY: as above.
        unsafe { core::ptr::write_bytes(pv, 0, 24) };
        S_OK
    }

    /// Copies a PROPVARIANT holding a plain value; owned kinds are refused.
    extern "win64" fn PropVariantCopy(dst: *mut u8, src: *const u8) -> HRESULT {
        if dst.is_null() || src.is_null() {
            return E_POINTER;
        }
        // SAFETY: the program's two PROPVARIANTs.
        let vt = unsafe { (src as *const u16).read_unaligned() };
        if matches!(vt, VT_BSTR | VT_UNKNOWN | VT_LPSTR | VT_LPWSTR) || vt & 0x3000 != 0 {
            return E_NOTIMPL;
        }
        // SAFETY: as above.
        unsafe { core::ptr::copy_nonoverlapping(src, dst, 24) };
        S_OK
    }

    /// Drag and drop between windows is not provided yet.
    extern "win64" fn RegisterDragDrop(_h: u64, _target: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn RevokeDragDrop(_h: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn DoDragDrop(
        _data: u64,
        _source: u64,
        _effects: u32,
        _effect: *mut u32,
    ) -> HRESULT {
        E_NOTIMPL
    }

    extern "win64" fn CreateStreamOnHGlobal(
        _global: u64,
        _delete: BOOL,
        _stream: *mut u64,
    ) -> HRESULT {
        E_NOTIMPL
    }

    extern "win64" fn GetHGlobalFromStream(_stream: u64, _global: *mut u64) -> HRESULT {
        E_NOTIMPL
    }

    extern "win64" fn RoGetAgileReference(
        _options: u32,
        _iid: u64,
        _object: u64,
        _out: *mut u64,
    ) -> HRESULT {
        E_NOTIMPL
    }
}

mod oleaut32x {
    use super::*;

    exports! { LoadRegTypeLib, VarBstrCmp }

    const TYPE_E_LIBNOTREGISTERED: HRESULT = 0x8002_801Du32 as i32;

    extern "win64" fn LoadRegTypeLib(
        _guid: u64,
        _major: u16,
        _minor: u16,
        _lcid: u32,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        TYPE_E_LIBNOTREGISTERED
    }

    const VARCMP_LT: HRESULT = 0;
    const VARCMP_EQ: HRESULT = 1;
    const VARCMP_GT: HRESULT = 2;
    const NORM_IGNORECASE: u32 = 1;

    /// Compares two BSTRs (a null one is the empty string).
    extern "win64" fn VarBstrCmp(a: *const u16, b: *const u16, _lcid: u32, flags: u32) -> HRESULT {
        let text = |p: *const u16| {
            if p.is_null() {
                alloc::string::String::new()
            } else {
                // SAFETY: a BSTR is NUL-terminated.
                utf16_to_string(unsafe { wstr(p) })
            }
        };
        let (mut x, mut y) = (text(a), text(b));
        if flags & NORM_IGNORECASE != 0 {
            x = x.to_lowercase();
            y = y.to_lowercase();
        }
        match x.cmp(&y) {
            core::cmp::Ordering::Less => VARCMP_LT,
            core::cmp::Ordering::Equal => VARCMP_EQ,
            core::cmp::Ordering::Greater => VARCMP_GT,
        }
    }
}

mod shell32x {
    use super::*;

    exports! { SHGetDesktopFolder, SHGetStockIconInfo }

    /// The shell namespace (IShellFolder) is not provided.
    extern "win64" fn SHGetDesktopFolder(out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn SHGetStockIconInfo(_id: u32, _flags: u32, _info: u64) -> HRESULT {
        E_NOTIMPL
    }
}

mod userenvx {
    use super::*;

    exports! {
        CreateEnvironmentBlock, DestroyEnvironmentBlock, DeriveAppContainerSidFromAppContainerName,
        RegisterGPNotification, UnregisterGPNotification,
    }

    /// Group policy never changes on FoddiOS, so the event is never set;
    /// registering succeeds.
    extern "win64" fn RegisterGPNotification(_event: u64, _machine: BOOL) -> BOOL {
        TRUE
    }

    extern "win64" fn UnregisterGPNotification(_event: u64) -> BOOL {
        TRUE
    }

    /// The environment of the one user: the process's own (`inherit` or
    /// not, winrun has no separate system environment).
    extern "win64" fn CreateEnvironmentBlock(
        out: *mut *mut u16,
        _token: u64,
        _inherit: BOOL,
    ) -> BOOL {
        if out.is_null() {
            return fail(87, FALSE);
        }
        let block: *mut u16 = super::super::envapi::block();
        if block.is_null() {
            return fail(8, FALSE);
        }
        put(out, block);
        TRUE
    }

    extern "win64" fn DestroyEnvironmentBlock(block: *mut u16) -> BOOL {
        super::super::envapi::FreeEnvironmentStringsW(block)
    }

    /// AppContainers are not provided.
    extern "win64" fn DeriveAppContainerSidFromAppContainerName(
        _name: u64,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }
}

mod dwmapix {
    use super::*;

    exports! { DwmGetCompositionTimingInfo }

    const DWM_E_COMPOSITIONDISABLED: HRESULT = 0x8026_3001u32 as i32;

    /// No compositor timing is published: programs take their own frame clock.
    extern "win64" fn DwmGetCompositionTimingInfo(_h: u64, _info: u64) -> HRESULT {
        DWM_E_COMPOSITIONDISABLED
    }
}

pub mod uxthemex {
    use super::*;

    exports! { DrawThemeBackgroundEx, GetThemeBackgroundContentRect }

    /// UXTHEME's functions that programs import by ordinal:
    /// `DrawThemeBackgroundEx` is 47. The number comes from chrome.dll's
    /// own import table: the code calling that slot passes a `DTBGOPTS`.
    pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
        (n == 47).then_some(b"DrawThemeBackgroundEx".as_slice())
    }

    /// Like `DrawThemeBackground` with options: there is no theme to draw
    /// with (`OpenThemeData` returns none).
    extern "win64" fn DrawThemeBackgroundEx(
        _theme: u64,
        _dc: u64,
        _part: i32,
        _state: i32,
        _rect: u64,
        _options: u64,
    ) -> HRESULT {
        E_INVALIDARG
    }

    /// Visual styles are not provided (OpenThemeData already returns none).
    extern "win64" fn GetThemeBackgroundContentRect(
        _theme: u64,
        _dc: u64,
        _part: i32,
        _state: i32,
        _bounds: u64,
        _out: u64,
    ) -> HRESULT {
        E_NOTIMPL
    }
}

mod iphlpapix {
    use super::*;

    exports! { NotifyAddrChange, CancelIPChangeNotify, if_indextoname }

    const ERROR_IO_PENDING: u32 = 997;
    const ERROR_NOT_SUPPORTED: u32 = 50;

    /// Asked asynchronously (with an OVERLAPPED), the change is pending and,
    /// as FoddiOS does not report address changes to Windows programs yet,
    /// never completes; asked to wait, it is refused rather than block for
    /// ever.
    extern "win64" fn NotifyAddrChange(handle: *mut u64, overlapped: u64) -> u32 {
        if overlapped == 0 {
            return ERROR_NOT_SUPPORTED;
        }
        put(handle, overlapped);
        ERROR_IO_PENDING
    }

    extern "win64" fn CancelIPChangeNotify(_overlapped: u64) -> BOOL {
        TRUE
    }

    /// The one interface, index 1, is "ethernet_0".
    extern "win64" fn if_indextoname(index: u32, name: *mut u8) -> *mut u8 {
        if index != 1 || name.is_null() {
            return core::ptr::null_mut();
        }
        let text = b"ethernet_0\0";
        // SAFETY: the program passes IF_NAMESIZE (256) bytes.
        unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), name, text.len()) };
        name
    }
}

mod winhttpx {
    use super::*;

    exports! { WinHttpGetProxyForUrl }

    const ERROR_WINHTTP_AUTODETECTION_FAILED: u32 = 12180;

    /// Proxy auto-configuration finds no script: direct connections.
    extern "win64" fn WinHttpGetProxyForUrl(
        _session: u64,
        _url: u64,
        _options: u64,
        _info: u64,
    ) -> BOOL {
        fail(ERROR_WINHTTP_AUTODETECTION_FAILED, FALSE)
    }
}

mod urlmonx {
    use super::*;

    exports! { CoInternetCreateSecurityManager }

    extern "win64" fn CoInternetCreateSecurityManager(
        _provider: u64,
        out: *mut u64,
        _reserved: u32,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }
}

/// SHLWAPI.dll: path helpers.
pub mod shlwapi {
    use super::*;

    exports! { IsOS, PathFindExtensionW, PathFindFileNameW, PathMatchSpecW, PathRemoveExtensionW }

    /// The functions SHLWAPI also exports by ordinal, as older Windows
    /// did only by ordinal: `SHCreateMemStream` 12, `QISearch` 219, `IsOS`
    /// 437 (the numbers Microsoft's documentation of each function gives).
    pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
        Some(match n {
            12 => b"SHCreateMemStream",
            219 => b"QISearch",
            437 => b"IsOS",
            _ => return None,
        })
    }

    /// `IsOS`: FoddiOS presents itself as a Windows NT workstation, not
    /// in a domain, not a server, not 32-bit code on a 64-bit system.
    extern "win64" fn IsOS(os: u32) -> i32 {
        const OS_NT: u32 = 1;
        const OS_WIN2000ORGREATER: u32 = 7;
        const OS_XPORGREATER: u32 = 18;
        matches!(os, OS_NT | OS_WIN2000ORGREATER | OS_XPORGREATER) as i32
    }

    /// The units of a NUL-terminated string at `p`.
    fn units<'a>(p: *const u16) -> &'a [u16] {
        // SAFETY: the program's NUL-terminated string.
        unsafe { wstr(p) }
    }

    fn is_sep(c: u16) -> bool {
        c == b'\\' as u16 || c == b'/' as u16 || c == b':' as u16
    }

    /// Where the file name starts in `s`.
    fn name_start(s: &[u16]) -> usize {
        s.iter().rposition(|&c| is_sep(c)).map_or(0, |i| i + 1)
    }

    extern "win64" fn PathFindFileNameW(p: *const u16) -> *const u16 {
        if p.is_null() {
            return p;
        }
        let s = units(p);
        // A trailing separator belongs to the last name ("a\b\" gives "b\").
        let trimmed = if s.len() > 1 && is_sep(s[s.len() - 1]) { &s[..s.len() - 1] } else { s };
        // SAFETY: inside the program's string.
        unsafe { p.add(name_start(trimmed)) }
    }

    /// The last '.' of the file name, or the string's end; a name with a
    /// space after its last dot has no extension.
    fn extension_at(s: &[u16]) -> usize {
        let start = name_start(s);
        match s[start..].iter().rposition(|&c| c == b'.' as u16) {
            Some(i) if !s[start + i..].contains(&(b' ' as u16)) => start + i,
            _ => s.len(),
        }
    }

    extern "win64" fn PathFindExtensionW(p: *const u16) -> *const u16 {
        if p.is_null() {
            return p;
        }
        // SAFETY: inside the program's string (at most its NUL).
        unsafe { p.add(extension_at(units(p))) }
    }

    extern "win64" fn PathRemoveExtensionW(p: *mut u16) {
        if p.is_null() {
            return;
        }
        let at = extension_at(units(p));
        // SAFETY: inside the program's string.
        unsafe { p.add(at).write(0) };
    }

    /// Matches a name against wildcards (`*`, `?`), case-insensitively;
    /// several specifications are separated by ';'.
    fn matches(name: &[u16], spec: &[u16]) -> bool {
        let lower = |c: u16| if (b'A' as u16..=b'Z' as u16).contains(&c) { c + 32 } else { c };
        match spec.first() {
            None => name.is_empty(),
            Some(&c) if c == b'*' as u16 => {
                (0..=name.len()).any(|i| matches(&name[i..], &spec[1..]))
            }
            Some(&c) => {
                !name.is_empty()
                    && (c == b'?' as u16 || lower(c) == lower(name[0]))
                    && matches(&name[1..], &spec[1..])
            }
        }
    }

    extern "win64" fn PathMatchSpecW(file: *const u16, spec: *const u16) -> BOOL {
        if file.is_null() || spec.is_null() {
            return FALSE;
        }
        let name = units(file);
        let name = &name[name_start(name)..];
        let any = units(spec)
            .split(|&c| c == b';' as u16)
            .map(|s| {
                let start = s.iter().position(|&c| c != b' ' as u16).unwrap_or(s.len());
                &s[start..]
            })
            .filter(|s| !s.is_empty())
            .any(|s| matches(name, s));
        BOOL::from(any)
    }
}

/// WTSAPI32.dll: the one session (FoddiOS has no Terminal Services).
pub mod wtsapi32 {
    use super::*;

    exports! { WTSFreeMemory, WTSQuerySessionInformationW, WTSRegisterSessionNotification, WTSUnRegisterSessionNotification }

    const ERROR_NOT_SUPPORTED: u32 = 50;

    /// Session changes (lock, remote connection) are not reported yet.
    extern "win64" fn WTSRegisterSessionNotification(h: u64, _flags: u32) -> BOOL {
        if !crate::user::is_window(h) {
            return fail(1400, FALSE);
        }
        TRUE
    }

    extern "win64" fn WTSUnRegisterSessionNotification(_h: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn WTSQuerySessionInformationW(
        _server: u64,
        _session: u32,
        _class: u32,
        out: *mut u64,
        len: *mut u32,
    ) -> BOOL {
        put(out, 0);
        put(len, 0);
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn WTSFreeMemory(_p: u64) {}
}

/// PROPSYS.dll: property stores are not provided.
pub mod propsys {
    use super::*;

    exports! { PSCreateMemoryPropertyStore, VariantCompare }

    extern "win64" fn PSCreateMemoryPropertyStore(_iid: u64, out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    /// Compares two VARIANTs: equal only when their bytes are.
    extern "win64" fn VariantCompare(a: *const u8, b: *const u8) -> i32 {
        if a.is_null() || b.is_null() {
            return 0;
        }
        // SAFETY: two VARIANTs of 24 bytes.
        let (x, y) =
            unsafe { (core::slice::from_raw_parts(a, 24), core::slice::from_raw_parts(b, 24)) };
        match x.cmp(y) {
            core::cmp::Ordering::Less => -1,
            core::cmp::Ordering::Equal => 0,
            core::cmp::Ordering::Greater => 1,
        }
    }
}

/// OLEACC.dll, Active Accessibility. FoddiOS has no accessibility
/// clients for Windows programs yet, so no standard accessible objects
/// are made: the functions fail as documented and programs carry on
/// without them.
pub mod oleacc {
    use super::*;

    exports! {
        AccessibleChildren, AccessibleObjectFromWindow, CreateStdAccessibleObject,
        LresultFromObject, WindowFromAccessibleObject,
    }

    const E_FAIL: HRESULT = 0x8000_4005u32 as i32;

    extern "win64" fn CreateStdAccessibleObject(
        _hwnd: u64,
        _id: i32,
        _iid: u64,
        out: *mut u64,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn AccessibleObjectFromWindow(
        _hwnd: u64,
        _id: u32,
        _iid: u64,
        out: *mut u64,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        put(out, 0);
        E_FAIL
    }

    extern "win64" fn AccessibleChildren(
        _acc: u64,
        _start: i32,
        _count: i32,
        _out: u64,
        got: *mut i32,
    ) -> HRESULT {
        put(got, 0);
        E_NOTIMPL
    }

    /// No accessibility client asks, so there is nothing to hand over: a
    /// failure HRESULT, as the documentation allows.
    extern "win64" fn LresultFromObject(_iid: u64, _wparam: u64, _object: u64) -> i64 {
        E_NOTIMPL as i64
    }

    extern "win64" fn WindowFromAccessibleObject(_acc: u64, out: *mut u64) -> HRESULT {
        put(out, 0);
        E_FAIL
    }
}

/// UIAutomationCore.dll, the provider side of UI Automation. No client
/// listens, so events are accepted and dropped, and windows hand out no
/// providers.
pub mod uiautomation {
    use super::*;

    exports! {
        UiaDisconnectAllProviders, UiaDisconnectProvider, UiaGetReservedMixedAttributeValue,
        UiaGetReservedNotSupportedValue, UiaHostProviderFromHwnd, UiaRaiseAutomationEvent,
        UiaRaiseAutomationPropertyChangedEvent, UiaRaiseStructureChangedEvent,
        UiaReturnRawElementProvider,
    }

    extern "win64" fn UiaDisconnectAllProviders() -> HRESULT {
        S_OK
    }

    extern "win64" fn UiaDisconnectProvider(_provider: u64) -> HRESULT {
        S_OK
    }

    extern "win64" fn UiaGetReservedMixedAttributeValue(out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn UiaGetReservedNotSupportedValue(out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn UiaHostProviderFromHwnd(hwnd: u64, out: *mut u64) -> HRESULT {
        if out.is_null() || hwnd == 0 {
            return E_INVALIDARG;
        }
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn UiaRaiseAutomationEvent(_provider: u64, _event: i32) -> HRESULT {
        S_OK
    }

    extern "win64" fn UiaRaiseAutomationPropertyChangedEvent(
        _provider: u64,
        _id: i32,
        _old: u64,
        _new: u64,
    ) -> HRESULT {
        S_OK
    }

    extern "win64" fn UiaRaiseStructureChangedEvent(
        _provider: u64,
        _kind: i32,
        _id: u64,
        _len: i32,
    ) -> HRESULT {
        S_OK
    }

    /// No client asked: nothing to return (0).
    extern "win64" fn UiaReturnRawElementProvider(
        _hwnd: u64,
        _wparam: u64,
        _lparam: u64,
        _provider: u64,
    ) -> i64 {
        0
    }
}

/// DbgHelp.dll. Windows programs' debug symbols (PDB files) are not read,
/// so symbol functions fail as documented and a stack walk stops at once:
/// a program's own crash reporter then prints addresses without names.
pub mod dbghelp {
    use super::*;

    exports! {
        StackWalk64, SymCleanup, SymFromAddr, SymFunctionTableAccess64, SymGetLineFromAddr64,
        SymGetModuleBase64, SymGetModuleInfo64, SymGetSearchPathW, SymInitialize, SymSetOptions,
        SymSetSearchPathW, SymSrvGetFileIndexInfo, SymGetOptions, MiniDumpWriteDump,
    }

    /// Minidumps are not written: the crash report has winrun's own
    /// account of the exception instead.
    #[allow(clippy::too_many_arguments)]
    extern "win64" fn MiniDumpWriteDump(
        _process: u64,
        _pid: u32,
        _file: u64,
        _kind: u32,
        _exception: u64,
        _user: u64,
        _callback: u64,
    ) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    const ERROR_NOT_SUPPORTED: u32 = 50;
    const ERROR_MOD_NOT_FOUND: u32 = 126;

    static OPTIONS: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);

    extern "win64" fn SymSetOptions(options: u32) -> u32 {
        OPTIONS.store(options, core::sync::atomic::Ordering::Relaxed);
        options
    }

    extern "win64" fn SymGetOptions() -> u32 {
        OPTIONS.load(core::sync::atomic::Ordering::Relaxed)
    }

    extern "win64" fn SymInitialize(_process: u64, _path: u64, _invade: BOOL) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn SymCleanup(_process: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn SymFromAddr(
        _process: u64,
        _addr: u64,
        displacement: *mut u64,
        _symbol: u64,
    ) -> BOOL {
        put(displacement, 0);
        fail(ERROR_MOD_NOT_FOUND, FALSE)
    }

    extern "win64" fn SymGetLineFromAddr64(
        _process: u64,
        _addr: u64,
        displacement: *mut u32,
        _line: u64,
    ) -> BOOL {
        put(displacement, 0);
        fail(ERROR_MOD_NOT_FOUND, FALSE)
    }

    extern "win64" fn SymGetModuleInfo64(_process: u64, _addr: u64, _info: u64) -> BOOL {
        fail(ERROR_MOD_NOT_FOUND, FALSE)
    }

    extern "win64" fn SymGetModuleBase64(_process: u64, _addr: u64) -> u64 {
        0
    }

    extern "win64" fn SymFunctionTableAccess64(_process: u64, _addr: u64) -> u64 {
        0
    }

    extern "win64" fn SymGetSearchPathW(_process: u64, out: *mut u16, len: u32) -> BOOL {
        if !out.is_null() && len > 0 {
            put(out, 0);
        }
        TRUE
    }

    extern "win64" fn SymSetSearchPathW(_process: u64, _path: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn SymSrvGetFileIndexInfo(_file: u64, _info: u64, _flags: u32) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    /// The walk ends before the first frame (FALSE: no more frames).
    #[allow(clippy::too_many_arguments)]
    extern "win64" fn StackWalk64(
        _machine: u32,
        _process: u64,
        _thread: u64,
        _frame: u64,
        _context: u64,
        _read: u64,
        _table: u64,
        _base: u64,
        _translate: u64,
    ) -> BOOL {
        FALSE
    }
}
