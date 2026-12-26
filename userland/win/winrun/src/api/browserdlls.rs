//! Additions to several DLLs that Chromium's browser (chrome.dll) loads
//! late, on first call (delay-load imports), and SECUR32.dll, from
//! Microsoft's public documentation of each function. A delay-loaded
//! function that is missing ends the browser, so the ones it reaches while
//! starting are here, most with their documented "not available" answer.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::kernel32::fail;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
type HRESULT = i32;
const S_OK: HRESULT = 0;
const E_NOTIMPL: HRESULT = 0x8000_4001u32 as i32;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_NOINTERFACE: HRESULT = 0x8000_4002u32 as i32;
const E_POINTER: HRESULT = 0x8000_4003u32 as i32;

const ERROR_ACCESS_DENIED: u32 = 5;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_NONE_MAPPED: u32 = 1332;

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for the value.
        unsafe { out.write_unaligned(v) };
    }
}

pub mod user32 {
    use super::*;

    exports! {
        DdeClientTransaction, DdeConnect, DdeCreateStringHandleW, DdeDisconnect,
        DdeFreeStringHandle, DdeGetLastError, DdeInitializeW, DdeUninitialize,
        GetMenuInfo, GetPointerDevice, GetShellWindow, OemToCharA, OemToCharBuffA,
        RegisterPointerDeviceNotifications, RegisterWindowMessageA, RegisterWindowMessageW,
        SetMenuInfo,
    }

    /// Window messages and clipboard formats share one table of names, as
    /// on Windows: the same name gives the same number (0xC000 up).
    extern "win64" fn RegisterWindowMessageW(name: u64) -> u32 {
        if name == 0 {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        crate::clipboard::register(&crate::user::read_text(name, true))
    }

    extern "win64" fn RegisterWindowMessageA(name: u64) -> u32 {
        if name == 0 {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        crate::clipboard::register(&crate::user::read_text(name, false))
    }

    // Dynamic Data Exchange: no program serves conversations here, so a
    // client cannot start (`DMLERR_SYS_ERROR`) and every later call has
    // nothing to act on.
    const DMLERR_DLL_NOT_INITIALIZED: u32 = 0x4003;
    const DMLERR_SYS_ERROR: u32 = 0x400f;

    extern "win64" fn DdeInitializeW(id: *mut u32, _callback: u64, _cmd: u32, _res: u32) -> u32 {
        put(id, 0);
        DMLERR_SYS_ERROR
    }

    extern "win64" fn DdeUninitialize(_id: u32) -> BOOL {
        TRUE
    }

    extern "win64" fn DdeGetLastError(_id: u32) -> u32 {
        DMLERR_DLL_NOT_INITIALIZED
    }

    extern "win64" fn DdeConnect(_id: u32, _service: u64, _topic: u64, _ctx: u64) -> u64 {
        0
    }

    extern "win64" fn DdeDisconnect(_conv: u64) -> BOOL {
        FALSE
    }

    extern "win64" fn DdeCreateStringHandleW(_id: u32, _text: u64, _cp: i32) -> u64 {
        0
    }

    extern "win64" fn DdeFreeStringHandle(_id: u32, _hsz: u64) -> BOOL {
        FALSE
    }

    extern "win64" fn DdeClientTransaction(
        _data: u64,
        _len: u32,
        _conv: u64,
        _item: u64,
        _fmt: u32,
        _kind: u32,
        _timeout: u32,
        _result: *mut u32,
    ) -> u64 {
        0
    }

    /// There is no shell (Explorer) desktop window.
    extern "win64" fn GetShellWindow() -> u64 {
        0
    }

    /// OEM and ANSI text are the same bytes here.
    extern "win64" fn OemToCharBuffA(src: *const u8, dst: *mut u8, len: u32) -> BOOL {
        if src.is_null() || dst.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        // SAFETY: `len` bytes of the program's text and room for them.
        unsafe { core::ptr::copy(src, dst, len as usize) };
        TRUE
    }

    extern "win64" fn OemToCharA(src: *const u8, dst: *mut u8) -> BOOL {
        if src.is_null() || dst.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        let mut len = 0;
        // SAFETY: the program's NUL-terminated text.
        while unsafe { src.add(len).read() } != 0 {
            len += 1;
        }
        // SAFETY: as above, with room for it in `dst`.
        unsafe { core::ptr::copy(src, dst, len + 1) };
        TRUE
    }

    /// `MENUINFO`: menus keep no extra settings (style, maximum height,
    /// background brush, help context, data), so all read as zero.
    extern "win64" fn GetMenuInfo(menu: u64, info: *mut u8) -> BOOL {
        if menu == 0 || info.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        // SAFETY: a MENUINFO whose size is its first DWORD.
        unsafe {
            let size = (info as *const u32).read_unaligned() as usize;
            if size > 4 {
                core::ptr::write_bytes(info.add(8), 0, size.saturating_sub(8));
            }
        }
        TRUE
    }

    extern "win64" fn SetMenuInfo(menu: u64, info: *const u8) -> BOOL {
        if menu == 0 || info.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        TRUE
    }

    /// No pen or touch digitizer.
    extern "win64" fn GetPointerDevice(_device: u64, _info: u64) -> BOOL {
        fail(ERROR_INVALID_PARAMETER, FALSE)
    }

    extern "win64" fn RegisterPointerDeviceNotifications(_wnd: u64, _ranges: BOOL) -> BOOL {
        TRUE
    }
}

pub mod shell32 {
    use super::*;

    exports! {
        ILCreateFromPathW, IsUserAnAdmin, SHAppBarMessage, SHChangeNotify, SHCreateAssociationRegistration,
        SHChangeNotifyDeregister, SHChangeNotifyRegister, SHGetMalloc,
        SHGetPropertyStoreForWindow, SHGetSpecialFolderLocation, SHOpenFolderAndSelectItems,
        SHQueryUserNotificationState, SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW,
    }

    /// The functions SHELL32 exports by ordinal only, or that programs
    /// import by ordinal (the numbers Microsoft's documentation of each
    /// function gives).
    pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
        Some(match n {
            2 => b"SHChangeNotifyRegister",
            4 => b"SHChangeNotifyDeregister",
            155 => b"ILFree",
            190 => b"ILCreateFromPathW",
            680 => b"IsUserAnAdmin",
            _ => return None,
        })
    }

    /// An item list for an existing file or folder.
    extern "win64" fn ILCreateFromPathW(path: *const u16) -> u64 {
        if path.is_null() {
            return 0;
        }
        let p = super::super::fileapi::w(path);
        let Ok(full) = crate::files::full_path(&p) else { return 0 };
        if crate::files::stat(&full).is_err() {
            return 0;
        }
        super::super::shellapi::make_pidl(&full)
    }

    /// Programs run as a standard user.
    extern "win64" fn IsUserAnAdmin() -> BOOL {
        FALSE
    }

    extern "win64" fn SHGetSpecialFolderLocation(_wnd: u64, csidl: i32, out: *mut u64) -> HRESULT {
        if out.is_null() {
            return E_INVALIDARG;
        }
        put(out, 0);
        let Some(path) = super::super::folders::csidl_path(csidl) else { return E_INVALIDARG };
        let p = super::super::shellapi::make_pidl(&path);
        put(out, p);
        if p == 0 { 0x8007_000e_u32 as i32 } else { S_OK }
    }

    extern "win64" fn SHGetMalloc(out: *mut u64) -> HRESULT {
        super::super::com::CoGetMalloc(1, out)
    }

    /// Change notifications are not delivered: the registration is
    /// accepted (id 1) and never fires.
    extern "win64" fn SHChangeNotifyRegister(
        _wnd: u64,
        _sources: i32,
        _events: i32,
        _msg: u32,
        _count: i32,
        _entries: u64,
    ) -> u32 {
        1
    }

    extern "win64" fn SHChangeNotifyDeregister(_id: u32) -> BOOL {
        TRUE
    }

    extern "win64" fn SHChangeNotify(_event: i32, _flags: u32, _a: u64, _b: u64) {}

    /// There is no taskbar to group windows by program, so the id is
    /// accepted and not kept.
    extern "win64" fn SetCurrentProcessExplicitAppUserModelID(id: *const u16) -> HRESULT {
        if id.is_null() {
            return E_INVALIDARG;
        }
        S_OK
    }

    /// `QUNS_ACCEPTS_NOTIFICATIONS`: nothing full screen, no presentation.
    extern "win64" fn SHQueryUserNotificationState(state: *mut i32) -> HRESULT {
        if state.is_null() {
            return E_POINTER;
        }
        put(state, 5);
        S_OK
    }

    /// There are no file associations to query or set: no object.
    extern "win64" fn SHCreateAssociationRegistration(_iid: u64, out: *mut u64) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        put(out, 0);
        E_NOTIMPL
    }

    /// There is no taskbar to dock at or notification area.
    extern "win64" fn SHAppBarMessage(_msg: u32, _data: u64) -> u64 {
        0
    }

    extern "win64" fn Shell_NotifyIconW(_msg: u32, _data: u64) -> BOOL {
        FALSE
    }

    extern "win64" fn SHGetPropertyStoreForWindow(_wnd: u64, _iid: u64, out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn SHOpenFolderAndSelectItems(
        _folder: u64,
        _count: u32,
        _items: u64,
        _flags: u32,
    ) -> HRESULT {
        E_NOTIMPL
    }
}

pub mod shlwapi {
    use super::*;

    exports! { AssocQueryStringW, QISearch, SHCreateMemStream }

    /// `QISearch`: `QueryInterface` from a table of { IID pointer, offset
    /// of the interface in the object }, ended by a null IID. IUnknown is
    /// the first entry's interface.
    extern "win64" fn QISearch(
        this: u64,
        table: *const u8,
        iid: *const u8,
        out: *mut u64,
    ) -> HRESULT {
        const IID_IUNKNOWN: [u8; 16] = [0, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46];
        if out.is_null() {
            return E_POINTER;
        }
        put(out, 0);
        if iid.is_null() || table.is_null() {
            return E_INVALIDARG;
        }
        // SAFETY: the program's IID.
        let want = unsafe { core::slice::from_raw_parts(iid, 16) };
        let mut at = table;
        let mut first: Option<i32> = None;
        loop {
            // SAFETY: a QITAB entry: an IID pointer, then a DWORD offset
            // (16 bytes with padding).
            let (p, offset) = unsafe {
                ((at as *const u64).read_unaligned(), (at.add(8) as *const i32).read_unaligned())
            };
            if p == 0 {
                break;
            }
            first.get_or_insert(offset);
            // SAFETY: the entry's IID.
            if unsafe { core::slice::from_raw_parts(p as *const u8, 16) } == want {
                return give(this, offset, out);
            }
            // SAFETY: the next entry, before the null one ends the table.
            at = unsafe { at.add(16) };
        }
        match first {
            Some(offset) if want == IID_IUNKNOWN => give(this, offset, out),
            _ => E_NOINTERFACE,
        }
    }

    /// The interface at `offset` in the object, with a reference added.
    fn give(this: u64, offset: i32, out: *mut u64) -> HRESULT {
        let p = (this as i64 + offset as i64) as u64;
        // SAFETY: a COM interface: its vtable's second entry is AddRef.
        unsafe {
            let vtable = (p as *const u64).read_unaligned();
            let add_ref: extern "win64" fn(u64) -> u32 =
                core::mem::transmute(((vtable + 8) as *const u64).read_unaligned());
            crate::threads::call_out(|| add_ref(p));
        }
        put(out, p);
        S_OK
    }

    /// Memory streams are not provided; the documented failure is a null
    /// stream.
    extern "win64" fn SHCreateMemStream(_data: *const u8, _len: u32) -> u64 {
        0
    }

    /// No file associations are registered.
    extern "win64" fn AssocQueryStringW(
        _flags: u32,
        _kind: u32,
        _assoc: u64,
        _extra: u64,
        _out: u64,
        _len: *mut u32,
    ) -> HRESULT {
        0x8007_0483_u32 as i32 // HRESULT_FROM_WIN32(ERROR_NO_ASSOCIATION)
    }
}

pub mod advapi32 {
    use super::*;

    exports! {
        AllocateLocallyUniqueId, CloseServiceHandle, LookupAccountNameW, LsaClose,
        LsaNtStatusToWinError, LsaOpenPolicy, OpenSCManagerW, OpenServiceW, QueryServiceStatus,
    }

    /// A LUID unique while the system runs: a counter in the high part's
    /// process id and a per-process sequence.
    extern "win64" fn AllocateLocallyUniqueId(out: *mut u64) -> BOOL {
        use core::sync::atomic::{AtomicU32, Ordering};
        static NEXT: AtomicU32 = AtomicU32::new(0x1000);
        if out.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        let low = NEXT.fetch_add(1, Ordering::Relaxed) as u64;
        put(out, (libfoddi::syscall::getpid() as u64) << 32 | low);
        TRUE
    }

    /// Accounts are looked up by the security code (`LookupAccountSidW`);
    /// names are not mapped back.
    extern "win64" fn LookupAccountNameW(
        _system: u64,
        _name: u64,
        _sid: u64,
        _sid_len: *mut u32,
        _domain: u64,
        _domain_len: *mut u32,
        _use: *mut u32,
    ) -> BOOL {
        fail(ERROR_NONE_MAPPED, FALSE)
    }

    /// The local security policy cannot be opened by programs.
    extern "win64" fn LsaOpenPolicy(_system: u64, _attrs: u64, _access: u32, out: *mut u64) -> u32 {
        put(out, 0);
        0xC000_0022 // STATUS_ACCESS_DENIED
    }

    extern "win64" fn LsaClose(_handle: u64) -> u32 {
        0
    }

    extern "win64" fn LsaNtStatusToWinError(status: u32) -> u32 {
        match status {
            0 => 0,
            0xC000_0022 => ERROR_ACCESS_DENIED,
            0xC000_0002 | 0xC000_00BB => ERROR_NOT_SUPPORTED,
            0xC000_0034 => 2,
            _ => 317, // ERROR_MR_MID_NOT_FOUND
        }
    }

    /// There is no service control manager for programs.
    extern "win64" fn OpenSCManagerW(_machine: u64, _db: u64, _access: u32) -> u64 {
        fail(ERROR_ACCESS_DENIED, 0)
    }

    extern "win64" fn OpenServiceW(_manager: u64, _name: u64, _access: u32) -> u64 {
        fail(6, 0) // ERROR_INVALID_HANDLE
    }

    extern "win64" fn QueryServiceStatus(_service: u64, _status: u64) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn CloseServiceHandle(_handle: u64) -> BOOL {
        fail(6, FALSE)
    }
}

pub mod userenv {
    use super::*;

    exports! { EnterCriticalPolicySection, GetProfileType, LeaveCriticalPolicySection }

    /// A local profile (no roaming, temporary or mandatory flags).
    extern "win64" fn GetProfileType(flags: *mut u32) -> BOOL {
        if flags.is_null() {
            return fail(ERROR_INVALID_PARAMETER, FALSE);
        }
        put(flags, 0);
        TRUE
    }

    /// No group policy is applied, so nothing changes it while a program
    /// holds the section.
    extern "win64" fn EnterCriticalPolicySection(_machine: BOOL) -> u64 {
        1
    }

    extern "win64" fn LeaveCriticalPolicySection(_section: u64) -> BOOL {
        TRUE
    }
}

pub mod power {
    use super::*;

    exports! { PowerGetActiveScheme, PowerReadACValue, PowerReadDCValue }

    /// Power plans are not provided (the API set `api-ms-win-power-*`).
    extern "win64" fn PowerGetActiveScheme(_root: u64, out: *mut u64) -> u32 {
        put(out, 0);
        ERROR_NOT_SUPPORTED
    }

    extern "win64" fn PowerReadACValue(
        _root: u64,
        _scheme: u64,
        _sub: u64,
        _setting: u64,
        _kind: *mut u32,
        _buf: u64,
        _size: *mut u32,
    ) -> u32 {
        ERROR_NOT_SUPPORTED
    }

    extern "win64" fn PowerReadDCValue(
        _root: u64,
        _scheme: u64,
        _sub: u64,
        _setting: u64,
        _kind: *mut u32,
        _buf: u64,
        _size: *mut u32,
    ) -> u32 {
        ERROR_NOT_SUPPORTED
    }
}

/// SECUR32.dll: the user's names and the security support providers
/// (SSPI). No provider (Kerberos, NTLM, Negotiate) is installed.
pub mod secur32 {
    use super::*;

    exports! {
        AcquireCredentialsHandleW, DeleteSecurityContext, FreeContextBuffer,
        FreeCredentialsHandle, GetUserNameExW, InitializeSecurityContextW, LsaConnectUntrusted,
        LsaDeregisterLogonProcess, LsaFreeReturnBuffer, QueryContextAttributesW,
        QuerySecurityPackageInfoW,
    }

    const SEC_E_SECPKG_NOT_FOUND: u32 = 0x8009_0305;
    const SEC_E_INVALID_HANDLE: u32 = 0x8009_0301;

    /// The user has no domain account, so no name in the formats this
    /// function gives (`NameSamCompatible` and the others).
    extern "win64" fn GetUserNameExW(_format: u32, _buf: u64, _size: *mut u32) -> u8 {
        fail(ERROR_NONE_MAPPED, 0)
    }

    extern "win64" fn QuerySecurityPackageInfoW(_name: u64, out: *mut u64) -> u32 {
        put(out, 0);
        SEC_E_SECPKG_NOT_FOUND
    }

    extern "win64" fn AcquireCredentialsHandleW(
        _principal: u64,
        _package: u64,
        _use: u32,
        _logon: u64,
        _auth: u64,
        _get_key: u64,
        _arg: u64,
        _cred: u64,
        _expiry: u64,
    ) -> u32 {
        SEC_E_SECPKG_NOT_FOUND
    }

    extern "win64" fn FreeCredentialsHandle(_cred: u64) -> u32 {
        SEC_E_INVALID_HANDLE
    }

    extern "win64" fn InitializeSecurityContextW(
        _cred: u64,
        _ctx: u64,
        _target: u64,
        _req: u32,
        _reserved: u32,
        _rep: u32,
        _input: u64,
        _reserved2: u32,
        _new_ctx: u64,
        _output: u64,
        _attrs: *mut u32,
        _expiry: u64,
    ) -> u32 {
        SEC_E_INVALID_HANDLE
    }

    extern "win64" fn DeleteSecurityContext(_ctx: u64) -> u32 {
        SEC_E_INVALID_HANDLE
    }

    extern "win64" fn QueryContextAttributesW(_ctx: u64, _attr: u32, _buf: u64) -> u32 {
        SEC_E_INVALID_HANDLE
    }

    /// Nothing is handed out, so there is nothing to free.
    extern "win64" fn FreeContextBuffer(_buf: u64) -> u32 {
        0
    }

    extern "win64" fn LsaConnectUntrusted(out: *mut u64) -> u32 {
        put(out, 0);
        0xC000_0022 // STATUS_ACCESS_DENIED
    }

    extern "win64" fn LsaDeregisterLogonProcess(_handle: u64) -> u32 {
        0
    }

    extern "win64" fn LsaFreeReturnBuffer(_buf: u64) -> u32 {
        0
    }
}

/// A NUL-terminated copy of `text` in task memory, freed with
/// `CoTaskMemFree` (the NETAPI32 buffer functions use it too).
fn task_text(text: &str, extra_before: usize) -> *mut u8 {
    let units: alloc::vec::Vec<u16> = text.encode_utf16().chain([0]).collect();
    let p = super::ole32::CoTaskMemAlloc(extra_before + units.len() * 2);
    if !p.is_null() {
        // SAFETY: the block was just allocated with room for both parts.
        unsafe {
            core::ptr::write_bytes(p, 0, extra_before);
            core::ptr::copy_nonoverlapping(
                units.as_ptr() as *const u8,
                p.add(extra_before),
                units.len() * 2,
            );
        }
    }
    p
}

/// NETAPI32.dll: the computer is a stand-alone workstation in the
/// workgroup "WORKGROUP", joined to no domain or Azure AD tenant.
pub mod netapi32 {
    use super::*;

    exports! {
        DsRoleFreeMemory, DsRoleGetPrimaryDomainInformation, NetApiBufferFree,
        NetFreeAadJoinInformation, NetGetAadJoinInformation, NetGetJoinInformation, NetUserGetInfo,
    }

    const NERR_SUCCESS: u32 = 0;
    const ERROR_NOT_ENOUGH_MEMORY: u32 = 8;
    const NERR_USER_NOT_FOUND: u32 = 2221;

    extern "win64" fn NetGetJoinInformation(_server: u64, name: *mut u64, status: *mut u32) -> u32 {
        if name.is_null() || status.is_null() {
            return ERROR_INVALID_PARAMETER;
        }
        let p = task_text("WORKGROUP", 0);
        if p.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        put(name, p as u64);
        put(status, 2); // NetSetupWorkgroupName
        NERR_SUCCESS
    }

    extern "win64" fn NetApiBufferFree(buf: u64) -> u32 {
        super::super::ole32::CoTaskMemFree(buf as *mut u8);
        NERR_SUCCESS
    }

    /// `DSROLE_PRIMARY_DOMAIN_INFO_BASIC` (level 1): a stand-alone
    /// workstation (role 0) whose flat domain name is the workgroup's.
    extern "win64" fn DsRoleGetPrimaryDomainInformation(
        _server: u64,
        level: u32,
        out: *mut u64,
    ) -> u32 {
        const SIZE: usize = 48;
        if out.is_null() || level != 1 {
            return ERROR_INVALID_PARAMETER;
        }
        let p = task_text("WORKGROUP", SIZE);
        if p.is_null() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        // SAFETY: the block starts with the structure; the name follows it.
        unsafe { (p.add(8) as *mut u64).write_unaligned(p.add(SIZE) as u64) };
        put(out, p as u64);
        NERR_SUCCESS
    }

    extern "win64" fn DsRoleFreeMemory(buf: u64) {
        super::super::ole32::CoTaskMemFree(buf as *mut u8);
    }

    /// Not joined: S_OK with no join information.
    extern "win64" fn NetGetAadJoinInformation(_tenant: u64, out: *mut u64) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        put(out, 0);
        S_OK
    }

    extern "win64" fn NetFreeAadJoinInformation(_info: u64) {}

    /// Local accounts are not listed through NETAPI32.
    extern "win64" fn NetUserGetInfo(_server: u64, _user: u64, _level: u32, out: *mut u64) -> u32 {
        put(out, 0);
        NERR_USER_NOT_FOUND
    }
}

/// TBS.dll: there is no TPM.
pub mod tbs {
    use super::*;

    exports! { Tbsi_GetDeviceInfo, Tbsip_Submit_Command }

    const TBS_E_TPM_NOT_FOUND: u32 = 0x8028_400F;

    extern "win64" fn Tbsi_GetDeviceInfo(_size: u32, _info: u64) -> u32 {
        TBS_E_TPM_NOT_FOUND
    }

    extern "win64" fn Tbsip_Submit_Command(
        _ctx: u64,
        _locality: u32,
        _priority: u32,
        _cmd: u64,
        _cmd_len: u32,
        _result: u64,
        _result_len: *mut u32,
    ) -> u32 {
        TBS_E_TPM_NOT_FOUND
    }
}

/// PDH.dll: no performance counters are published.
pub mod pdh {
    use super::*;

    exports! {
        PdhAddEnglishCounterW, PdhCloseQuery, PdhCollectQueryData, PdhGetFormattedCounterValue,
        PdhOpenQueryW, PdhRemoveCounter,
    }

    const PDH_CSTATUS_NO_OBJECT: u32 = 0xC000_0BB8;
    const PDH_INVALID_HANDLE: u32 = 0xC000_0BBC;

    /// A query can be opened; it never finds a counter.
    extern "win64" fn PdhOpenQueryW(_source: u64, _data: u64, out: *mut u64) -> u32 {
        put(out, 1);
        0
    }

    extern "win64" fn PdhAddEnglishCounterW(
        _query: u64,
        _path: u64,
        _data: u64,
        out: *mut u64,
    ) -> u32 {
        put(out, 0);
        PDH_CSTATUS_NO_OBJECT
    }

    extern "win64" fn PdhCollectQueryData(_query: u64) -> u32 {
        0x8000_07D5 // PDH_NO_DATA
    }

    extern "win64" fn PdhGetFormattedCounterValue(
        _counter: u64,
        _fmt: u32,
        _kind: *mut u32,
        _value: u64,
    ) -> u32 {
        PDH_INVALID_HANDLE
    }

    extern "win64" fn PdhRemoveCounter(_counter: u64) -> u32 {
        PDH_INVALID_HANDLE
    }

    extern "win64" fn PdhCloseQuery(_query: u64) -> u32 {
        0
    }
}

/// WEVTAPI.dll: the event log cannot be queried by programs.
pub mod wevtapi {
    use super::*;

    exports! { EvtClose, EvtCreateRenderContext, EvtNext, EvtQuery, EvtRender }

    extern "win64" fn EvtQuery(_session: u64, _path: u64, _query: u64, _flags: u32) -> u64 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    extern "win64" fn EvtNext(
        _results: u64,
        _count: u32,
        _events: u64,
        _timeout: u32,
        _flags: u32,
        returned: *mut u32,
    ) -> BOOL {
        put(returned, 0);
        fail(6, FALSE)
    }

    extern "win64" fn EvtCreateRenderContext(_count: u32, _paths: u64, _flags: u32) -> u64 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    extern "win64" fn EvtRender(
        _ctx: u64,
        _fragment: u64,
        _flags: u32,
        _size: u32,
        _buf: u64,
        _used: *mut u32,
        _props: *mut u32,
    ) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn EvtClose(_handle: u64) -> BOOL {
        TRUE
    }
}

/// GDI32.dll: paths, enhanced metafiles and printing, which Chromium
/// reaches for fonts, printing and some drawing. Paths are not recorded,
/// so drawing one draws nothing and says so; there are no metafiles or
/// printers.
pub mod gdi32 {
    use super::*;
    use core::sync::atomic::{AtomicI32, Ordering};

    exports! {
        BeginPath, CancelDC, CloseEnhMetaFile, CloseFigure, CreateEnhMetaFileW, DeleteEnhMetaFile,
        EndDoc, EndPage, EndPath, EnumEnhMetaFile, ExtCreatePen, ExtEscape, FillPath, GdiComment,
        GetClipRgn, GetEnhMetaFileBits, GetEnhMetaFileHeader, GetRegionData, PlayEnhMetaFile,
        PlayEnhMetaFileRecord, PolyBezierTo, SelectClipPath, SetAbortProc, SetEnhMetaFileBits,
        SetMiterLimit, SetPolyFillMode, StartDocW, StartPage, StrokeAndFillPath, StrokePath,
        WidenPath,
    }

    const SP_ERROR: i32 = -1;

    // Recording a path is accepted (nothing is recorded).
    extern "win64" fn BeginPath(_dc: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn EndPath(_dc: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn CloseFigure(_dc: u64) -> BOOL {
        TRUE
    }

    extern "win64" fn PolyBezierTo(_dc: u64, _points: u64, _count: u32) -> BOOL {
        TRUE
    }

    // Using a path: there is none.
    extern "win64" fn FillPath(_dc: u64) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn StrokePath(_dc: u64) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn StrokeAndFillPath(_dc: u64) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn WidenPath(_dc: u64) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn SelectClipPath(_dc: u64, _mode: i32) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    static FILL_MODE: AtomicI32 = AtomicI32::new(1); // ALTERNATE

    /// The fill mode is kept (paths are not filled, so it changes nothing).
    extern "win64" fn SetPolyFillMode(_dc: u64, mode: i32) -> i32 {
        if !(1..=2).contains(&mode) {
            return 0;
        }
        FILL_MODE.swap(mode, Ordering::Relaxed)
    }

    /// The miter limit stays the default, 10.
    extern "win64" fn SetMiterLimit(_dc: u64, _limit: f32, old: *mut f32) -> BOOL {
        put(old, 10.0);
        TRUE
    }

    /// `ExtCreatePen`: a cosmetic or geometric pen of the brush's colour
    /// (`LOGBRUSH`: style, then colour), drawn like `CreatePen`'s.
    extern "win64" fn ExtCreatePen(
        style: u32,
        width: u32,
        brush: *const u32,
        _n: u32,
        _custom: u64,
    ) -> u64 {
        if brush.is_null() {
            return fail(ERROR_INVALID_PARAMETER, 0);
        }
        // SAFETY: the program's LOGBRUSH.
        let colour = unsafe { brush.add(1).read_unaligned() };
        super::super::gdi32::CreatePen((style & 0xf) as i32, width as i32, colour)
    }

    /// No clip region is set on a DC here: 0, "none".
    extern "win64" fn GetClipRgn(_dc: u64, _rgn: u64) -> i32 {
        0
    }

    /// Region data is not given out.
    extern "win64" fn GetRegionData(_rgn: u64, _size: u32, _data: u64) -> u32 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    extern "win64" fn GdiComment(_dc: u64, _size: u32, _data: u64) -> BOOL {
        TRUE
    }

    // Enhanced metafiles are not provided.
    extern "win64" fn CreateEnhMetaFileW(_dc: u64, _file: u64, _rect: u64, _desc: u64) -> u64 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    extern "win64" fn CloseEnhMetaFile(_dc: u64) -> u64 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    extern "win64" fn DeleteEnhMetaFile(_emf: u64) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn EnumEnhMetaFile(
        _dc: u64,
        _emf: u64,
        _proc: u64,
        _param: u64,
        _rect: u64,
    ) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn GetEnhMetaFileBits(_emf: u64, _size: u32, _data: u64) -> u32 {
        fail(6, 0)
    }

    extern "win64" fn GetEnhMetaFileHeader(_emf: u64, _size: u32, _header: u64) -> u32 {
        fail(6, 0)
    }

    extern "win64" fn PlayEnhMetaFile(_dc: u64, _emf: u64, _rect: u64) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn PlayEnhMetaFileRecord(_dc: u64, _table: u64, _record: u64, _n: u32) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn SetEnhMetaFileBits(_size: u32, _data: u64) -> u64 {
        fail(ERROR_NOT_SUPPORTED, 0)
    }

    // Printing: there is no printer DC to print on.
    extern "win64" fn StartDocW(_dc: u64, _doc: u64) -> i32 {
        fail(ERROR_NOT_SUPPORTED, SP_ERROR)
    }

    extern "win64" fn EndDoc(_dc: u64) -> i32 {
        fail(ERROR_NOT_SUPPORTED, SP_ERROR)
    }

    extern "win64" fn StartPage(_dc: u64) -> i32 {
        fail(ERROR_NOT_SUPPORTED, SP_ERROR)
    }

    extern "win64" fn EndPage(_dc: u64) -> i32 {
        fail(ERROR_NOT_SUPPORTED, SP_ERROR)
    }

    extern "win64" fn SetAbortProc(_dc: u64, _proc: u64) -> i32 {
        fail(ERROR_NOT_SUPPORTED, SP_ERROR)
    }

    extern "win64" fn CancelDC(_dc: u64) -> BOOL {
        TRUE
    }

    /// No printer escapes are understood.
    extern "win64" fn ExtEscape(
        _dc: u64,
        _escape: i32,
        _in_len: i32,
        _in: u64,
        _out_len: i32,
        _out: u64,
    ) -> i32 {
        0
    }
}

/// IMM32.dll: input methods are winrun's own, not IME files.
pub mod imm32 {
    use super::*;

    exports! { ImmGetIMEFileNameW }

    extern "win64" fn ImmGetIMEFileNameW(_layout: u64, buf: *mut u16, size: u32) -> u32 {
        if !buf.is_null() && size > 0 {
            put(buf, 0);
        }
        0
    }
}

/// WINMM.dll: there are no MIDI devices.
pub mod winmm {
    use super::*;

    exports! {
        midiInAddBuffer, midiInClose, midiInGetDevCapsW, midiInGetNumDevs, midiInOpen,
        midiInPrepareHeader, midiInReset, midiInStart, midiInUnprepareHeader, midiOutClose,
        midiOutGetDevCapsW, midiOutGetNumDevs, midiOutLongMsg, midiOutOpen, midiOutPrepareHeader,
        midiOutReset, midiOutShortMsg, midiOutUnprepareHeader,
    }

    const MMSYSERR_BADDEVICEID: u32 = 2;
    const MMSYSERR_INVALHANDLE: u32 = 5;

    extern "win64" fn midiInGetNumDevs() -> u32 {
        0
    }

    extern "win64" fn midiOutGetNumDevs() -> u32 {
        0
    }

    extern "win64" fn midiInGetDevCapsW(_id: u64, _caps: u64, _size: u32) -> u32 {
        MMSYSERR_BADDEVICEID
    }

    extern "win64" fn midiOutGetDevCapsW(_id: u64, _caps: u64, _size: u32) -> u32 {
        MMSYSERR_BADDEVICEID
    }

    extern "win64" fn midiInOpen(
        out: *mut u64,
        _id: u32,
        _cb: u64,
        _inst: u64,
        _flags: u32,
    ) -> u32 {
        put(out, 0);
        MMSYSERR_BADDEVICEID
    }

    extern "win64" fn midiOutOpen(
        out: *mut u64,
        _id: u32,
        _cb: u64,
        _inst: u64,
        _flags: u32,
    ) -> u32 {
        put(out, 0);
        MMSYSERR_BADDEVICEID
    }

    extern "win64" fn midiInClose(_h: u64) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutClose(_h: u64) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiInStart(_h: u64) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiInReset(_h: u64) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutReset(_h: u64) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiInAddBuffer(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiInPrepareHeader(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiInUnprepareHeader(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutPrepareHeader(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutUnprepareHeader(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutLongMsg(_h: u64, _hdr: u64, _size: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }

    extern "win64" fn midiOutShortMsg(_h: u64, _msg: u32) -> u32 {
        MMSYSERR_INVALHANDLE
    }
}

/// More OLE32.dll: marshaling between apartments and OLE storage, which
/// winrun's COM (one process, objects called directly) does not need.
pub mod ole32 {
    use super::*;

    exports! {
        CoAllowSetForegroundWindow, CoCreateFreeThreadedMarshaler,
        CoGetInterfaceAndReleaseStream, CoMarshalInterThreadInterfaceInStream,
        CoRegisterMessageFilter, CoSetProxyBlanket, CreateILockBytesOnHGlobal,
        GetHGlobalFromILockBytes, OleDuplicateData, ReleaseStgMedium, StgCreateDocfileOnILockBytes,
    }

    /// Objects are not proxied, so there is no blanket to set.
    extern "win64" fn CoSetProxyBlanket(
        _proxy: u64,
        _authn: u32,
        _authz: u32,
        _name: u64,
        _level: u32,
        _imp: u32,
        _info: u64,
        _caps: u32,
    ) -> HRESULT {
        S_OK
    }

    extern "win64" fn CoAllowSetForegroundWindow(_unk: u64, _reserved: u64) -> HRESULT {
        S_OK
    }

    /// Message filters are not called (no cross-apartment calls).
    extern "win64" fn CoRegisterMessageFilter(_new: u64, old: *mut u64) -> HRESULT {
        put(old, 0);
        S_OK
    }

    extern "win64" fn CoCreateFreeThreadedMarshaler(_outer: u64, out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn CoMarshalInterThreadInterfaceInStream(
        _iid: u64,
        _unk: u64,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn CoGetInterfaceAndReleaseStream(
        _stream: u64,
        _iid: u64,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn CreateILockBytesOnHGlobal(
        _global: u64,
        _delete: BOOL,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn GetHGlobalFromILockBytes(_bytes: u64, out: *mut u64) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn StgCreateDocfileOnILockBytes(
        _bytes: u64,
        _mode: u32,
        _reserved: u32,
        out: *mut u64,
    ) -> HRESULT {
        put(out, 0);
        E_NOTIMPL
    }

    extern "win64" fn OleDuplicateData(_src: u64, _format: u16, _flags: u32) -> u64 {
        0
    }

    /// Storage media are never handed out here.
    extern "win64" fn ReleaseStgMedium(_medium: u64) {}
}

/// More IPHLPAPI.dll and WINHTTP.dll: no DHCP leases to change, and no
/// proxy resolver (WinHTTP finds no proxy).
pub mod iphlpapi {
    use super::*;

    exports! { GetInterfaceInfo, IpReleaseAddress, IpRenewAddress }

    extern "win64" fn GetInterfaceInfo(_table: u64, size: *mut u32) -> u32 {
        put(size, 0);
        ERROR_NOT_SUPPORTED
    }

    extern "win64" fn IpReleaseAddress(_adapter: u64) -> u32 {
        ERROR_NOT_SUPPORTED
    }

    extern "win64" fn IpRenewAddress(_adapter: u64) -> u32 {
        ERROR_NOT_SUPPORTED
    }
}

pub mod winhttp {
    use super::*;

    exports! {
        WinHttpCreateProxyResolver, WinHttpFreeProxyResult, WinHttpGetProxyForUrlEx,
        WinHttpGetProxyResult,
    }

    const ERROR_WINHTTP_AUTODETECTION_FAILED: u32 = 12180;

    extern "win64" fn WinHttpCreateProxyResolver(_session: u64, out: *mut u64) -> u32 {
        put(out, 0);
        ERROR_NOT_SUPPORTED
    }

    extern "win64" fn WinHttpGetProxyForUrlEx(
        _resolver: u64,
        _url: u64,
        _opts: u64,
        _ctx: u64,
    ) -> u32 {
        ERROR_WINHTTP_AUTODETECTION_FAILED
    }

    extern "win64" fn WinHttpGetProxyResult(_resolver: u64, _result: u64) -> u32 {
        ERROR_WINHTTP_AUTODETECTION_FAILED
    }

    extern "win64" fn WinHttpFreeProxyResult(_result: u64) {}
}

/// More SHELL32.dll.
pub mod shell32more {
    use super::*;

    exports! { SHOpenWithDialog }

    extern "win64" fn SHOpenWithDialog(_wnd: u64, _info: u64) -> HRESULT {
        E_NOTIMPL
    }
}

const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_NOT_FOUND: u32 = 1168;

/// SETUPAPI.dll: device sets can be made, and are empty (winrun does not
/// list the machine's devices to programs).
pub mod setupapi {
    use super::*;

    exports! {
        SetupDiCreateDeviceInfoList, SetupDiDestroyDeviceInfoList, SetupDiEnumDeviceInfo,
        SetupDiEnumDeviceInterfaces, SetupDiGetClassDevsW, SetupDiGetDeviceInterfaceDetailW,
        SetupDiGetDevicePropertyW, SetupDiOpenDevRegKey, SetupDiOpenDeviceInfoW,
        SetupDiOpenDeviceInterfaceW,
    }

    /// The one (empty) device set every call gets.
    const EMPTY_SET: u64 = 0x5e70_0001;
    const ERROR_NO_SUCH_DEVINST: u32 = 0xE000_020B;
    const ERROR_INVALID_HANDLE: u32 = 6;

    extern "win64" fn SetupDiGetClassDevsW(
        _guid: u64,
        _enumerator: u64,
        _wnd: u64,
        _flags: u32,
    ) -> u64 {
        EMPTY_SET
    }

    extern "win64" fn SetupDiCreateDeviceInfoList(_guid: u64, _wnd: u64) -> u64 {
        EMPTY_SET
    }

    extern "win64" fn SetupDiDestroyDeviceInfoList(set: u64) -> BOOL {
        if set == EMPTY_SET { TRUE } else { fail(ERROR_INVALID_HANDLE, FALSE) }
    }

    extern "win64" fn SetupDiEnumDeviceInfo(_set: u64, _index: u32, _data: u64) -> BOOL {
        fail(ERROR_NO_MORE_ITEMS, FALSE)
    }

    extern "win64" fn SetupDiEnumDeviceInterfaces(
        _set: u64,
        _info: u64,
        _guid: u64,
        _index: u32,
        _data: u64,
    ) -> BOOL {
        fail(ERROR_NO_MORE_ITEMS, FALSE)
    }

    extern "win64" fn SetupDiGetDeviceInterfaceDetailW(
        _set: u64,
        _iface: u64,
        _detail: u64,
        _size: u32,
        _needed: *mut u32,
        _info: u64,
    ) -> BOOL {
        fail(ERROR_NO_MORE_ITEMS, FALSE)
    }

    extern "win64" fn SetupDiGetDevicePropertyW(
        _set: u64,
        _info: u64,
        _key: u64,
        _kind: *mut u32,
        _buf: u64,
        _size: u32,
        _needed: *mut u32,
        _flags: u32,
    ) -> BOOL {
        fail(ERROR_NOT_FOUND, FALSE)
    }

    extern "win64" fn SetupDiOpenDevRegKey(
        _set: u64,
        _info: u64,
        _scope: u32,
        _profile: u32,
        _kind: u32,
        _access: u32,
    ) -> u64 {
        fail(ERROR_NO_SUCH_DEVINST, INVALID_HANDLE_VALUE)
    }

    extern "win64" fn SetupDiOpenDeviceInfoW(
        _set: u64,
        _id: u64,
        _wnd: u64,
        _flags: u32,
        _info: u64,
    ) -> BOOL {
        fail(ERROR_NO_SUCH_DEVINST, FALSE)
    }

    extern "win64" fn SetupDiOpenDeviceInterfaceW(
        _set: u64,
        _path: u64,
        _flags: u32,
        _data: u64,
    ) -> BOOL {
        fail(ERROR_NO_SUCH_DEVINST, FALSE)
    }
}

/// CFGMGR32.dll: no device nodes are found.
pub mod cfgmgr32 {
    use super::*;

    exports! { CM_Get_DevNode_PropertyW, CM_Get_Device_IDW, CM_Get_Parent, CM_Locate_DevNodeW }

    const CR_NO_SUCH_DEVNODE: u32 = 0x0D;

    extern "win64" fn CM_Locate_DevNodeW(node: *mut u32, _id: u64, _flags: u32) -> u32 {
        put(node, 0);
        CR_NO_SUCH_DEVNODE
    }

    extern "win64" fn CM_Get_Parent(parent: *mut u32, _node: u32, _flags: u32) -> u32 {
        put(parent, 0);
        CR_NO_SUCH_DEVNODE
    }

    extern "win64" fn CM_Get_Device_IDW(_node: u32, _buf: u64, _len: u32, _flags: u32) -> u32 {
        CR_NO_SUCH_DEVNODE
    }

    extern "win64" fn CM_Get_DevNode_PropertyW(
        _node: u32,
        _key: u64,
        _kind: *mut u32,
        _buf: u64,
        _size: *mut u32,
        _flags: u32,
    ) -> u32 {
        CR_NO_SUCH_DEVNODE
    }
}

/// HID.dll: there are no HID devices to open, so every call is given a
/// handle that is not one.
pub mod hid {
    use super::*;

    exports! {
        HidD_FreePreparsedData, HidD_GetAttributes, HidD_GetPreparsedData, HidD_GetProductString,
        HidD_GetSerialNumberString, HidP_GetButtonCaps, HidP_GetCaps, HidP_GetLinkCollectionNodes,
        HidP_GetScaledUsageValue, HidP_GetUsageValue, HidP_GetUsagesEx, HidP_GetValueCaps,
    }

    const HIDP_STATUS_INVALID_PREPARSED_DATA: u32 = 0xC011_0001;

    extern "win64" fn HidD_GetAttributes(_dev: u64, _attrs: u64) -> u8 {
        fail(6, 0)
    }

    extern "win64" fn HidD_GetPreparsedData(_dev: u64, out: *mut u64) -> u8 {
        put(out, 0);
        fail(6, 0)
    }

    extern "win64" fn HidD_FreePreparsedData(_data: u64) -> u8 {
        0
    }

    extern "win64" fn HidD_GetProductString(_dev: u64, _buf: u64, _len: u32) -> u8 {
        fail(6, 0)
    }

    extern "win64" fn HidD_GetSerialNumberString(_dev: u64, _buf: u64, _len: u32) -> u8 {
        fail(6, 0)
    }

    extern "win64" fn HidP_GetCaps(_data: u64, _caps: u64) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetButtonCaps(
        _kind: u32,
        _caps: u64,
        _len: *mut u16,
        _data: u64,
    ) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetValueCaps(_kind: u32, _caps: u64, _len: *mut u16, _data: u64) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetLinkCollectionNodes(_nodes: u64, _len: *mut u32, _data: u64) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetScaledUsageValue(
        _kind: u32,
        _page: u16,
        _link: u16,
        _usage: u16,
        _value: u64,
        _data: u64,
        _report: u64,
        _len: u32,
    ) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetUsageValue(
        _kind: u32,
        _page: u16,
        _link: u16,
        _usage: u16,
        _value: u64,
        _data: u64,
        _report: u64,
        _len: u32,
    ) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }

    extern "win64" fn HidP_GetUsagesEx(
        _kind: u32,
        _link: u16,
        _list: u64,
        _len: *mut u32,
        _data: u64,
        _report: u64,
        _report_len: u32,
    ) -> u32 {
        HIDP_STATUS_INVALID_PREPARSED_DATA
    }
}

/// WINTRUST.dll: Authenticode signatures and catalogs are not checked;
/// a file is reported as unsigned.
pub mod wintrust {
    use super::*;

    exports! {
        CryptCATAdminAcquireContext, CryptCATAdminCalcHashFromFileHandle,
        CryptCATAdminEnumCatalogFromHash, CryptCATAdminReleaseCatalogContext,
        CryptCATAdminReleaseContext, CryptCATCatalogInfoFromContext, WTHelperGetProvCertFromChain,
        WTHelperGetProvSignerFromChain, WTHelperProvDataFromStateData, WinVerifyTrust,
    }

    const TRUST_E_NOSIGNATURE: i32 = 0x800B_0100u32 as i32;

    extern "win64" fn WinVerifyTrust(_wnd: u64, _action: u64, _data: u64) -> i32 {
        TRUST_E_NOSIGNATURE
    }

    extern "win64" fn CryptCATAdminAcquireContext(
        out: *mut u64,
        _subsystem: u64,
        _flags: u32,
    ) -> BOOL {
        put(out, 0);
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn CryptCATAdminReleaseContext(_ctx: u64, _flags: u32) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn CryptCATAdminCalcHashFromFileHandle(
        _file: u64,
        _len: *mut u32,
        _hash: u64,
        _flags: u32,
    ) -> BOOL {
        fail(ERROR_NOT_SUPPORTED, FALSE)
    }

    extern "win64" fn CryptCATAdminEnumCatalogFromHash(
        _ctx: u64,
        _hash: u64,
        _len: u32,
        _flags: u32,
        _prev: u64,
    ) -> u64 {
        fail(ERROR_NOT_FOUND, 0)
    }

    extern "win64" fn CryptCATAdminReleaseCatalogContext(
        _ctx: u64,
        _cat: u64,
        _flags: u32,
    ) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn CryptCATCatalogInfoFromContext(_cat: u64, _info: u64, _flags: u32) -> BOOL {
        fail(6, FALSE)
    }

    extern "win64" fn WTHelperProvDataFromStateData(_state: u64) -> u64 {
        0
    }

    extern "win64" fn WTHelperGetProvSignerFromChain(
        _data: u64,
        _index: u32,
        _counter: BOOL,
        _counter_index: u32,
    ) -> u64 {
        0
    }

    extern "win64" fn WTHelperGetProvCertFromChain(_signer: u64, _index: u32) -> u64 {
        0
    }
}

/// NCRYPT.dll: no key storage provider is installed.
pub mod ncrypt {
    use super::*;

    exports! {
        NCryptCreateClaim, NCryptCreatePersistedKey, NCryptExportKey, NCryptFinalizeKey,
        NCryptFreeObject, NCryptGetProperty, NCryptImportKey, NCryptIsAlgSupported, NCryptOpenKey,
        NCryptOpenStorageProvider, NCryptSetProperty, NCryptSignHash,
    }

    const NTE_INVALID_HANDLE: u32 = 0x8009_0026;
    const NTE_NOT_SUPPORTED: u32 = 0x8009_0029;

    extern "win64" fn NCryptOpenStorageProvider(out: *mut u64, _name: u64, _flags: u32) -> u32 {
        put(out, 0);
        NTE_NOT_SUPPORTED
    }

    extern "win64" fn NCryptIsAlgSupported(_prov: u64, _alg: u64, _flags: u32) -> u32 {
        NTE_NOT_SUPPORTED
    }

    extern "win64" fn NCryptFreeObject(_obj: u64) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptOpenKey(
        _prov: u64,
        out: *mut u64,
        _name: u64,
        _spec: u32,
        _flags: u32,
    ) -> u32 {
        put(out, 0);
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptCreatePersistedKey(
        _prov: u64,
        out: *mut u64,
        _alg: u64,
        _name: u64,
        _spec: u32,
        _flags: u32,
    ) -> u32 {
        put(out, 0);
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptFinalizeKey(_key: u64, _flags: u32) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptGetProperty(
        _obj: u64,
        _prop: u64,
        _out: u64,
        _len: u32,
        _used: *mut u32,
        _flags: u32,
    ) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptSetProperty(
        _obj: u64,
        _prop: u64,
        _in: u64,
        _len: u32,
        _flags: u32,
    ) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptExportKey(
        _key: u64,
        _export_key: u64,
        _kind: u64,
        _params: u64,
        _out: u64,
        _len: u32,
        _used: *mut u32,
        _flags: u32,
    ) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptImportKey(
        _prov: u64,
        _import_key: u64,
        _kind: u64,
        _params: u64,
        out: *mut u64,
        _data: u64,
        _len: u32,
        _flags: u32,
    ) -> u32 {
        put(out, 0);
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptSignHash(
        _key: u64,
        _padding: u64,
        _hash: u64,
        _hash_len: u32,
        _sig: u64,
        _sig_len: u32,
        _used: *mut u32,
        _flags: u32,
    ) -> u32 {
        NTE_INVALID_HANDLE
    }

    extern "win64" fn NCryptCreateClaim(
        _subject: u64,
        _authority: u64,
        _kind: u32,
        _params: u64,
        _out: u64,
        _len: u32,
        _used: *mut u32,
        _flags: u32,
    ) -> u32 {
        NTE_INVALID_HANDLE
    }
}
