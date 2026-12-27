//! The DLLs FoddiOS provides to Windows programs, written from Microsoft's
//! public API documentation. They are part of winrun: a program's imports
//! point straight at these functions (Windows x64 calling convention).

use foddi_pe::ImportName;

pub mod advacl;
pub mod advapi32;
pub mod advsec;
pub mod bcrypt;
pub mod browserdlls;
pub mod cabinet;
pub mod choose;
pub mod com;
pub mod comctl32;
pub mod comdlg32;
pub mod conapi;
pub mod conio;
pub mod crtio;
pub mod crypt32;
pub mod ctime;
pub mod cxx;
pub mod d2d1;
pub mod d3d11;
pub mod d3d11ctx;
pub mod d3d11draw;
pub mod d3d11res;
pub mod d3d11state;
pub mod d3d11tex;
pub mod dwface;
pub mod dwglyphs;
pub mod dwlayout;
pub mod dwm;
pub mod dwrite;
pub mod dwrite3;
pub mod dwtables;
pub mod dxbc;
pub mod dxgi;
pub mod envapi;
pub mod fileapi;
pub mod filedialog;
pub mod fileinfo;
pub mod filemap;
pub mod folders;
pub mod fonts;
pub mod gdi32;
pub mod gdiextra;
pub mod gdiplus;
pub mod iconapi;
pub mod imm32;
pub mod inet;
pub mod iphlpapi;
pub mod jobapi;
pub mod k32extra;
pub mod k32more;
pub mod kernel32;
pub mod keyboard;
pub mod mmdevapi;
pub mod msvcrt;
pub mod nls;
pub mod npipeapi;
pub mod ntdll;
pub mod ntreg;
pub mod ole32;
pub mod oleaut32;
pub mod printf;
pub mod procapi;
pub mod rsrc;
pub mod seh;
pub mod shell32;
pub mod shellapi;
pub mod shelllink;
pub mod smalldlls;
pub mod synch;
pub mod sysinfo;
pub mod thunk32;
pub mod thunk32ext;
pub mod timeapi;
pub mod ucrt;
pub mod urlmon;
pub mod user32;
pub mod user32extra;
pub mod usp10;
pub mod version;
pub mod waits;
pub mod winhttp;
pub mod wininet;
pub mod winmm;
pub mod winposapi;
pub mod winsock;
pub mod winsta;

/// Windows error codes (`GetLastError`).
pub mod error {
    pub const FILE_NOT_FOUND: u32 = 2;
    pub const ACCESS_DENIED: u32 = 5;
    pub const INVALID_HANDLE: u32 = 6;
    pub const NOT_ENOUGH_MEMORY: u32 = 8;
    pub const BAD_LENGTH: u32 = 24;
    pub const NOT_SUPPORTED: u32 = 50;
    pub const INVALID_PARAMETER: u32 = 87;
    pub const BUFFER_OVERFLOW: u32 = 111;
    pub const CALL_NOT_IMPLEMENTED: u32 = 120;
    pub const INSUFFICIENT_BUFFER: u32 = 122;
    pub const MOD_NOT_FOUND: u32 = 126;
    pub const PROC_NOT_FOUND: u32 = 127;
    pub const ENVVAR_NOT_FOUND: u32 = 203;
    pub const MORE_DATA: u32 = 234;
    pub const NO_UNICODE_TRANSLATION: u32 = 1113;
}

pub struct Dll {
    /// Lower-case file name.
    pub name: &'static str,
    pub lookup: fn(&[u8]) -> Option<usize>,
}

pub static DLLS: &[Dll] = &[
    Dll { name: "kernel32.dll", lookup: kernel32_lookup },
    Dll { name: "advapi32.dll", lookup: advapi32_lookup },
    Dll { name: "msvcrt.dll", lookup: msvcrt_lookup },
    Dll { name: "ntdll.dll", lookup: ntdll_lookup },
    Dll { name: "ucrtbase.dll", lookup: ucrt::lookup_all },
    // The Visual C++ runtime: C++ exceptions, and C parts from msvcrt.
    Dll { name: "vcruntime140.dll", lookup: cxx::lookup },
    Dll { name: "user32.dll", lookup: user32_lookup },
    Dll { name: "gdi32.dll", lookup: gdi32_lookup },
    Dll { name: "comctl32.dll", lookup: comctl32::lookup },
    Dll { name: "comdlg32.dll", lookup: comdlg32_lookup },
    Dll { name: "shell32.dll", lookup: smalldlls::shell32 },
    Dll { name: "ole32.dll", lookup: smalldlls::ole32 },
    Dll { name: "combase.dll", lookup: ole32_lookup },
    Dll { name: "oleaut32.dll", lookup: smalldlls::oleaut32 },
    Dll { name: "userenv.dll", lookup: smalldlls::userenv },
    Dll { name: "version.dll", lookup: version::dll::lookup },
    Dll { name: "dwmapi.dll", lookup: smalldlls::dwmapi },
    Dll { name: "uxtheme.dll", lookup: smalldlls::uxtheme },
    Dll { name: "shcore.dll", lookup: winposapi::shcore::lookup },
    Dll { name: "ws2_32.dll", lookup: winsock::lookup },
    Dll { name: "wsock32.dll", lookup: winsock::lookup },
    Dll { name: "iphlpapi.dll", lookup: smalldlls::iphlpapi },
    Dll { name: "winhttp.dll", lookup: smalldlls::winhttp },
    Dll { name: "wininet.dll", lookup: wininet::lookup },
    Dll { name: "urlmon.dll", lookup: smalldlls::urlmon },
    Dll { name: "shlwapi.dll", lookup: shlwapi_lookup },
    Dll { name: "wtsapi32.dll", lookup: smalldlls::wtsapi32::lookup },
    Dll { name: "oleacc.dll", lookup: smalldlls::oleacc::lookup },
    Dll { name: "dbghelp.dll", lookup: smalldlls::dbghelp::lookup },
    Dll { name: "uiautomationcore.dll", lookup: smalldlls::uiautomation::lookup },
    Dll { name: "propsys.dll", lookup: smalldlls::propsys::lookup },
    Dll { name: "bcrypt.dll", lookup: bcrypt::lookup },
    Dll { name: "bcryptprimitives.dll", lookup: bcrypt::primitives::lookup },
    Dll { name: "crypt32.dll", lookup: crypt32::lookup },
    Dll { name: "cabinet.dll", lookup: cabinet::lookup },
    Dll { name: "winmm.dll", lookup: winmm_lookup },
    Dll { name: "gdiplus.dll", lookup: gdiplus::lookup },
    Dll { name: "dxgi.dll", lookup: dxgi::lookup },
    Dll { name: "d3d11.dll", lookup: d3d11::lookup },
    Dll { name: "d2d1.dll", lookup: d2d1::lookup },
    Dll { name: "dwrite.dll", lookup: dwrite::lookup },
    Dll { name: "usp10.dll", lookup: usp10::lookup },
    Dll { name: "secur32.dll", lookup: browserdlls::secur32::lookup },
    Dll { name: "netapi32.dll", lookup: browserdlls::netapi32::lookup },
    Dll { name: "setupapi.dll", lookup: browserdlls::setupapi::lookup },
    Dll { name: "cfgmgr32.dll", lookup: browserdlls::cfgmgr32::lookup },
    Dll { name: "hid.dll", lookup: browserdlls::hid::lookup },
    Dll { name: "wintrust.dll", lookup: browserdlls::wintrust::lookup },
    Dll { name: "ncrypt.dll", lookup: browserdlls::ncrypt::lookup },
    Dll { name: "tbs.dll", lookup: browserdlls::tbs::lookup },
    Dll { name: "pdh.dll", lookup: browserdlls::pdh::lookup },
    Dll { name: "wevtapi.dll", lookup: browserdlls::wevtapi::lookup },
    Dll { name: "imm32.dll", lookup: imm32_lookup },
];

/// MSVCRT.dll: the C runtime, its time functions and its low-level I/O in
/// their own modules.
fn msvcrt_lookup(name: &[u8]) -> Option<usize> {
    msvcrt::lookup(name).or_else(|| ctime::lookup(name)).or_else(|| crtio::lookup(name))
}

/// OLE32.dll (and combase.dll, where Windows 8 moved the COM runtime).
fn ole32_lookup(name: &[u8]) -> Option<usize> {
    ole32::lookup(name)
        .or_else(|| com::lookup(name))
        .or_else(|| ole32_more(name))
        .or_else(|| browserdlls::ole32::lookup(name))
}

/// GDI32.dll: drawing, and fonts in their own module.
fn gdi32_lookup(name: &[u8]) -> Option<usize> {
    gdi32::lookup(name)
        .or_else(|| fonts::lookup(name))
        .or_else(|| gdiextra::lookup(name))
        .or_else(|| browserdlls::gdi32::lookup(name))
}

/// COMDLG32.dll: file dialogs, then the colour, font and print dialogs.
fn comdlg32_lookup(name: &[u8]) -> Option<usize> {
    comdlg32::lookup(name).or_else(|| choose::lookup(name))
}

/// USER32.dll: windows, their placement, icons and cursors.
fn user32_lookup(name: &[u8]) -> Option<usize> {
    user32::lookup(name)
        .or_else(|| winposapi::lookup(name))
        .or_else(|| iconapi::lookup(name))
        .or_else(|| keyboard::lookup(name))
        .or_else(|| winsta::lookup(name))
        .or_else(|| user32extra::lookup(name))
        .or_else(|| browserdlls::user32::lookup(name))
}

/// SHELL32.dll: command lines and the known folders.
fn winmm_lookup(name: &[u8]) -> Option<usize> {
    winmm::lookup(name).or_else(|| browserdlls::winmm::lookup(name))
}

fn imm32_lookup(name: &[u8]) -> Option<usize> {
    imm32::lookup(name).or_else(|| browserdlls::imm32::lookup(name))
}

fn shlwapi_lookup(name: &[u8]) -> Option<usize> {
    smalldlls::shlwapi::lookup(name).or_else(|| browserdlls::shlwapi::lookup(name))
}

/// COM functions added for Chromium's browser.
fn ole32_more(name: &[u8]) -> Option<usize> {
    (name == b"CoGetApartmentType").then_some(com::CoGetApartmentType as *const () as usize)
}

fn shell32_lookup(name: &[u8]) -> Option<usize> {
    shell32::lookup(name)
        .or_else(|| browserdlls::shell32::lookup(name))
        .or_else(|| browserdlls::shell32more::lookup(name))
        .or_else(|| folders::lookup(name))
        .or_else(|| filedialog::lookup(name))
        .or_else(|| shellapi::lookup(name))
}

/// ADVAPI32.dll: the registry, and what kernel32 also exports.
fn advapi32_lookup(name: &[u8]) -> Option<usize> {
    advapi32::lookup(name)
        .or_else(|| advsec::lookup(name))
        .or_else(|| advacl::lookup(name))
        .or_else(|| procapi::lookup(name).filter(|_| name == b"CreateProcessAsUserW"))
        .or_else(|| bcrypt::advapi::lookup(name))
        .or_else(|| browserdlls::advapi32::lookup(name))
        .or(match name {
            b"GetUserNameA" => Some(envapi::GetUserNameA as *const () as usize),
            b"GetUserNameW" => Some(envapi::GetUserNameW as *const () as usize),
            _ => None,
        })
}

fn kernel32_lookup(name: &[u8]) -> Option<usize> {
    kernel32::lookup(name)
        .or_else(|| conapi::lookup(name))
        .or_else(|| envapi::lookup(name))
        .or_else(|| fileapi::lookup(name))
        .or_else(|| fileinfo::lookup(name))
        .or_else(|| filemap::lookup(name))
        .or_else(|| synch::lookup(name))
        .or_else(|| procapi::lookup(name))
        .or_else(|| jobapi::lookup(name))
        .or_else(|| npipeapi::lookup(name))
        .or_else(|| k32extra::lookup(name))
        .or_else(|| k32more::lookup(name))
        .or_else(|| browserdlls::power::lookup(name))
        .or_else(|| (name == b"K32GetMappedFileNameW").then(|| ntreg::lookup(name)).flatten())
        .or_else(|| waits::lookup(name))
        .or_else(|| rsrc::lookup(name))
        // KernelBase has the registry functions too (api-ms-win-core-registry).
        .or_else(|| advapi32::lookup(name))
        // KernelBase has the token functions too (api-ms-win-security-base).
        .or_else(|| advsec::lookup(name))
        .or_else(|| advacl::lookup(name))
        .or_else(|| seh::lookup(name))
        .or_else(|| version::lookup(name))
        // KernelBase has the version resource functions too
        // (api-ms-win-core-version), and kernel32 forwards some Rtl*.
        .or_else(|| version::dll::lookup(name))
        .or_else(|| ntdll::kernel32_lookup(name))
        .or_else(|| nls::lookup(name))
        .or_else(|| timeapi::lookup(name))
        .or_else(|| sysinfo::lookup(name))
}

/// NTDLL.dll: exceptions, the native API, and `VerSetConditionMask`.
fn ntdll_lookup(name: &[u8]) -> Option<usize> {
    seh::lookup(name).or_else(|| ntdll::lookup(name)).or_else(|| ntreg::lookup(name)).or_else(
        || match name {
            b"VerSetConditionMask" => version::lookup(name),
            // Also exported by KERNEL32.
            b"RtlAddFunctionTable" | b"RtlDeleteFunctionTable" | b"RtlCaptureStackBackTrace" => {
                k32extra::lookup(name)
            }
            _ => None,
        },
    )
}

/// Exported variables: a program gets their address as it is.
const DATA: &[&str] = &[
    "__initenv",
    "__mb_cur_max",
    "__winitenv",
    "_acmdln",
    "_commode",
    "_daylight",
    "_dstbias",
    "_environ",
    "_fmode",
    "_iob",
    "_pctype",
    "_timezone",
    "_tzname",
    "_wcmdln",
    "_wenviron",
    "??_7type_info@@6B@",
];

/// Functions a program calls directly, without the thunk that takes the
/// winrun lock (see `threads`). The exception entry points need the
/// caller's real return address and take the lock themselves; the others
/// use nothing but the caller's memory, the thread's TEB and system calls.
const RAW: &[&str] = &[
    "RaiseException",
    "RtlCaptureContext",
    "RtlUnwindEx",
    "RtlUnwind",
    "RtlRestoreContext",
    "_CxxThrowException",
    "_local_unwind",
    "_setjmp",
    "_setjmpex",
    "__intrinsic_setjmp",
    "__intrinsic_setjmpex",
    "longjmp",
    "InitializeCriticalSection",
    "InitializeCriticalSectionAndSpinCount",
    "InitializeCriticalSectionEx",
    "EnterCriticalSection",
    "TryEnterCriticalSection",
    "LeaveCriticalSection",
    "DeleteCriticalSection",
    "InitializeSRWLock",
    "AcquireSRWLockExclusive",
    "AcquireSRWLockShared",
    "TryAcquireSRWLockExclusive",
    "TryAcquireSRWLockShared",
    "ReleaseSRWLockExclusive",
    "ReleaseSRWLockShared",
    "InitializeConditionVariable",
    "SleepConditionVariableCS",
    "SleepConditionVariableSRW",
    "WakeConditionVariable",
    "WakeAllConditionVariable",
    "InitOnceExecuteOnce",
    "WaitOnAddress",
    "WakeByAddressSingle",
    "WakeByAddressAll",
    "GetLastError",
    "SetLastError",
    "GetCurrentThreadId",
    "GetCurrentProcessId",
    "GetCurrentThread",
    "GetCurrentProcess",
    "TlsGetValue",
    "TlsSetValue",
    "Sleep",
    "SleepEx",
    "SwitchToThread",
    "GetTickCount",
    "GetTickCount64",
    "QueryPerformanceCounter",
    "QueryPerformanceFrequency",
    "lstrlenA",
    "lstrlenW",
    // C library functions that only read and write the caller's memory.
    "memchr",
    "memcmp",
    "memcpy",
    "memmove",
    "memset",
    "strcat",
    "strchr",
    "strcmp",
    "strcpy",
    "strcspn",
    "strpbrk",
    "strspn",
    "strlen",
    "strncat",
    "strncmp",
    "strncpy",
    "strrchr",
    "strstr",
    "wcscmp",
    "wcscpy",
    "wcslen",
    "isalnum",
    "isalpha",
    "isdigit",
    "islower",
    "isprint",
    "isspace",
    "isupper",
    "isxdigit",
    "tolower",
    "toupper",
];

/// Whether winrun's export `name` runs without the winrun lock (it only
/// touches the caller's memory, or waits).
pub fn is_raw(name: &str) -> bool {
    RAW.contains(&name)
}

/// What a program gets for the export at `address`: the address itself
/// for variables and raw functions, else a thunk.
fn exported(name: &[u8], address: usize) -> Option<u64> {
    let listed = |list: &[&str]| list.iter().any(|n| n.as_bytes() == name);
    if listed(DATA) || listed(RAW) {
        return Some(address as u64);
    }
    crate::threads::thunk(address as u64)
}

/// The export `name` of built-in DLL number `index`, as a program calls it.
pub fn export(index: usize, name: &[u8]) -> Option<u64> {
    let address = (DLLS[index].lookup)(name)?;
    exported(name, address)
}

/// The address of export `name` of built-in DLL number `index` as winrun
/// implements it: no thunk (32-bit programs reach it through their own).
pub fn raw_export(index: usize, name: &[u8]) -> Option<u64> {
    (DLLS[index].lookup)(name).map(|a| a as u64)
}

/// The name of built-in DLL number `index` ("kernel32.dll").
pub fn dll_name(index: usize) -> &'static str {
    DLLS[index].name
}

/// Module handles of the built-in DLLs: distinct addresses, each with a
/// page of PE headers (`map_module_headers`).
const MODULE_BASE: u64 = 0x7900_0000_0000;
/// The writable alias of the built-in DLLs' header pages.
const MODULE_WRITABLE: u64 = 0x7910_0000_0000;

/// Finds a built-in DLL by the name a program uses for it: any case, with
/// or without ".dll". The "api-ms-win-core-*" API sets map to kernel32,
/// "api-ms-win-crt-*" to ucrtbase, "api-ms-win-mm-*" to winmm,
/// "api-ms-win-shcore-*" to shcore,
/// the ntuser sets to user32 and "vcruntime140_1" to vcruntime140.
pub fn find(name: &[u8]) -> Option<usize> {
    let mut lower = [0u8; 64];
    if name.len() > lower.len() {
        return None;
    }
    for (d, s) in lower.iter_mut().zip(name) {
        *d = s.to_ascii_lowercase();
    }
    let mut lower = &lower[..name.len()];
    // A DLL named with the system folder is the built-in one.
    for dir in
        [&b"c:\\windows\\system32\\"[..], b"c:\\windows\\syswow64\\", b"\\systemroot\\system32\\"]
    {
        if let Some(rest) = lower.strip_prefix(dir) {
            lower = rest;
        }
    }
    // api-ms-win-downlevel-NAME-l1-1-0.dll: the old name of NAME.dll's API set.
    let mut downlevel = [0u8; 64];
    if let Some(rest) = lower.strip_prefix(b"api-ms-win-downlevel-")
        && let Some(end) = rest.windows(2).position(|w| w == b"-l")
    {
        downlevel[..end].copy_from_slice(&rest[..end]);
        downlevel[end..end + 4].copy_from_slice(b".dll");
        lower = &downlevel[..end + 4];
    }
    if lower.starts_with(b"api-ms-win-core-") || lower.starts_with(b"api-ms-win-power-") {
        lower = b"kernel32.dll";
    } else if lower.starts_with(b"api-ms-win-crt-") {
        lower = b"ucrtbase.dll";
    } else if lower.starts_with(b"vcruntime140") {
        lower = b"vcruntime140.dll";
    } else if lower.starts_with(b"api-ms-win-mm-") {
        lower = b"winmm.dll";
    } else if lower.starts_with(b"api-ms-win-shcore-") {
        lower = b"shcore.dll";
    } else if lower.starts_with(b"ext-ms-win-ntuser-") || lower.starts_with(b"api-ms-win-ntuser-") {
        lower = b"user32.dll";
    }
    DLLS.iter().position(|d| {
        let full = d.name.as_bytes();
        lower == full || lower == &full[..full.len() - 4]
    })
}

pub fn module_handle(index: usize) -> u64 {
    MODULE_BASE + index as u64 * 0x1_0000
}

/// Functions listed in a built-in DLL's export directory in memory, for
/// programs that look them up in the DLL's headers instead of calling
/// GetProcAddress (chrome_elf.dll does so for NtMapViewOfSection, which
/// it would patch). Each list is sorted, as export names are.
const HEADER_EXPORTS: &[(&str, &[&str])] = &[("ntdll.dll", &["NtMapViewOfSection"])];

/// Where the export directory and its tables start in the header page, and
/// where the jumps to the functions start.
const EXPORTS_AT: usize = 0x200;
const JUMPS_AT: usize = 0x800;

/// Maps a page of PE headers at each built-in DLL's module handle, as on
/// Windows, where a module handle is the address of the DLL's image.
/// Programs read those headers: chrome_elf.dll looks at ntdll.dll's to
/// find a function it patches. The headers describe an image with no
/// sections; the export directory lists the functions in
/// `HEADER_EXPORTS`, each as a jump to winrun's function in the same page
/// (export addresses are offsets of 32 bits from the image).
pub fn map_module_headers() -> Result<(), i64> {
    for (index, dll) in DLLS.iter().enumerate() {
        let base = module_handle(index);
        let writable = MODULE_WRITABLE + (base - MODULE_BASE);
        crate::memory::map_fresh(
            base,
            crate::layout::PAGE,
            libfoddi::ipc::MAP_EXECUTE,
            Some(writable),
        )?;
        // SAFETY: the page at `writable` was just mapped, writable, as the
        // alias of the page at `base`; nothing else uses either.
        let page = unsafe {
            core::slice::from_raw_parts_mut(writable as *mut u8, crate::layout::PAGE as usize)
        };
        let exports =
            HEADER_EXPORTS.iter().find(|(name, _)| *name == dll.name).map_or(&[][..], |e| e.1);
        let size = write_exports(page, index, dll.name, exports);
        write_headers(page, base, size);
    }
    Ok(())
}

/// Writes the export directory (PE/COFF specification, ".edata") at
/// `EXPORTS_AT` and the jumps at `JUMPS_AT`. Returns the directory's size,
/// tables and names included.
fn write_exports(page: &mut [u8], index: usize, dll: &str, names: &[&str]) -> u32 {
    let put16 = |p: &mut [u8], at: usize, v: u16| p[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |p: &mut [u8], at: usize, v: u32| p[at..at + 4].copy_from_slice(&v.to_le_bytes());
    let n = names.len();
    let functions = EXPORTS_AT + 40;
    let name_pointers = functions + 4 * n;
    let ordinals = name_pointers + 4 * n;
    let mut text = ordinals + 2 * n;
    let mut put_text = |p: &mut [u8], s: &str| {
        let at = text;
        p[at..at + s.len()].copy_from_slice(s.as_bytes());
        text += s.len() + 1;
        at as u32
    };
    let name = put_text(page, dll);
    put32(page, EXPORTS_AT + 12, name);
    put32(page, EXPORTS_AT + 16, 1); // ordinal base
    put32(page, EXPORTS_AT + 20, n as u32);
    put32(page, EXPORTS_AT + 24, n as u32);
    put32(page, EXPORTS_AT + 28, functions as u32);
    put32(page, EXPORTS_AT + 32, name_pointers as u32);
    put32(page, EXPORTS_AT + 36, ordinals as u32);
    for (i, f) in names.iter().enumerate() {
        let at = put_text(page, f);
        put32(page, name_pointers + 4 * i, at);
        put16(page, ordinals + 2 * i, i as u16);
        let jump = JUMPS_AT + 16 * i;
        put32(page, functions + 4 * i, jump as u32);
        // jmp qword [rip + 0], then the function's address; int3 after.
        page[jump..jump + 6].copy_from_slice(&[0xff, 0x25, 0, 0, 0, 0]);
        let target = export(index, f.as_bytes()).unwrap_or(0);
        page[jump + 6..jump + 14].copy_from_slice(&target.to_le_bytes());
        page[jump + 14..jump + 16].copy_from_slice(&[0xcc, 0xcc]);
    }
    debug_assert!(text <= JUMPS_AT && JUMPS_AT + 16 * n <= page.len());
    (text - EXPORTS_AT) as u32
}

/// The DOS header, the PE signature, the file header and a PE32+ optional
/// header (Microsoft PE/COFF specification) of an x64 DLL at `base` with
/// no sections, whose export directory has `exports` bytes.
fn write_headers(page: &mut [u8], base: u64, exports: u32) {
    const NT: usize = 0x40;
    const OPTIONAL: usize = NT + 24;
    let put16 = |p: &mut [u8], at: usize, v: u16| p[at..at + 2].copy_from_slice(&v.to_le_bytes());
    let put32 = |p: &mut [u8], at: usize, v: u32| p[at..at + 4].copy_from_slice(&v.to_le_bytes());
    page[..2].copy_from_slice(b"MZ");
    put32(page, 0x3c, NT as u32);
    page[NT..NT + 4].copy_from_slice(b"PE\0\0");
    put16(page, NT + 4, 0x8664); // Machine: x64
    put16(page, NT + 20, 0xf0); // SizeOfOptionalHeader
    put16(page, NT + 22, 0x2022); // executable, large address aware, DLL
    put16(page, OPTIONAL, 0x20b); // PE32+
    page[OPTIONAL + 24..OPTIONAL + 32].copy_from_slice(&base.to_le_bytes()); // ImageBase
    put32(page, OPTIONAL + 32, 0x1000); // SectionAlignment
    put32(page, OPTIONAL + 36, 0x200); // FileAlignment
    put16(page, OPTIONAL + 40, 6); // MajorOperatingSystemVersion
    put16(page, OPTIONAL + 48, 6); // MajorSubsystemVersion
    put32(page, OPTIONAL + 56, 0x1000); // SizeOfImage
    put32(page, OPTIONAL + 60, 0x200); // SizeOfHeaders
    put16(page, OPTIONAL + 68, 3); // Subsystem: console
    put32(page, OPTIONAL + 108, 16); // NumberOfRvaAndSizes
    put32(page, OPTIONAL + 112, EXPORTS_AT as u32); // the export directory
    put32(page, OPTIONAL + 116, exports);
}

pub fn module_index(handle: u64) -> Option<usize> {
    let off = handle.checked_sub(MODULE_BASE)?;
    let i = (off / 0x1_0000) as usize;
    (off % 0x1_0000 == 0 && i < DLLS.len()).then_some(i)
}

/// The address of an imported function, if FoddiOS provides it.
pub fn resolve(dll: &[u8], name: ImportName) -> Option<u64> {
    let index = find(dll)?;
    match name {
        ImportName::Name { name, .. } => export(index, name),
        // Built-in DLLs export by name, and COMCTL32, WS2_32 and OLEAUT32 also by
        // the ordinals programs import some of their functions with.
        ImportName::Ordinal(n) if DLLS[index].name == "comctl32.dll" => {
            export(index, comctl32::by_ordinal(n)?)
        }
        // WS2_32 keeps the ordinals of the Windows Sockets 1.1
        // specification, and programs import by them.
        ImportName::Ordinal(n) if DLLS[index].name == "ws2_32.dll" => {
            export(index, winsock::by_ordinal(n)?)
        }
        ImportName::Ordinal(n) if DLLS[index].name == "oleaut32.dll" => {
            export(index, oleaut32::by_ordinal(n)?)
        }
        ImportName::Ordinal(n) if DLLS[index].name == "uxtheme.dll" => {
            export(index, smalldlls::uxthemex::by_ordinal(n)?)
        }
        ImportName::Ordinal(n) if DLLS[index].name == "shell32.dll" => {
            export(index, browserdlls::shell32::by_ordinal(n)?)
        }
        ImportName::Ordinal(n) if DLLS[index].name == "shlwapi.dll" => {
            export(index, smalldlls::shlwapi::by_ordinal(n)?)
        }
        ImportName::Ordinal(_) => None,
    }
}

/// Reads a NUL-terminated byte string from the program.
///
/// # Safety
/// `p` is null or points at a NUL-terminated string.
pub unsafe fn cstr<'a>(p: *const u8) -> &'a [u8] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: the caller promises a NUL-terminated string.
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}

/// Reads a NUL-terminated UTF-16 string from the program.
///
/// # Safety
/// `p` is null or points at a NUL-terminated UTF-16 string.
pub unsafe fn wstr<'a>(p: *const u16) -> &'a [u16] {
    if p.is_null() {
        return &[];
    }
    // SAFETY: the caller promises a NUL-terminated string.
    unsafe {
        let mut n = 0;
        while *p.add(n) != 0 {
            n += 1;
        }
        core::slice::from_raw_parts(p, n)
    }
}

/// UTF-16 to UTF-8 (unpaired surrogates become U+FFFD).
pub fn utf16_to_string(units: &[u16]) -> alloc::string::String {
    core::char::decode_utf16(units.iter().copied())
        .map(|c| c.unwrap_or(char::REPLACEMENT_CHARACTER))
        .collect()
}

/// Declares the exported functions of a DLL: generates `lookup`.
macro_rules! exports {
    ($($name:ident),* $(,)? $(; data: $($var:ident),* $(,)?)?) => {
        /// The address of an exported function or variable.
        pub fn lookup(name: &[u8]) -> Option<usize> {
            $(
                if name == stringify!($name).as_bytes() {
                    return Some($name as *const () as usize);
                }
            )*
            $($(
                if name == stringify!($var).as_bytes() {
                    return Some(&$var as *const _ as usize);
                }
            )*)?
            None
        }
    };
}
pub(crate) use exports;
