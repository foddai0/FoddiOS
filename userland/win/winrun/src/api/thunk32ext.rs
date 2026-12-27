//! More functions for 32-bit programs (ADR-0081): those a real browser
//! installer imports, the Chrome installer first (ADR-0142). The letters
//! are those of `thunk32`; structures whose layout changes between 32 and
//! 64 bits (pointers, handles and `SIZE_T`s in them) get adapters here,
//! which convert them on the way in and out of winrun's 64-bit function.
//!
//! Not here yet: functions that call back into the program
//! (`EnumResourceNamesW`, `RegisterWaitForSingleObject`,
//! `WinHttpSetStatusCallback` and the like), COM objects passed either way,
//! and `VARIANT`s and `SAFEARRAY`s. A program that calls one of them stops
//! with a message naming it, as with any function FoddiOS lacks.

use super::thunk32::{Fn32, arg, call_export, custom, f};
use crate::win32;
use alloc::vec;
use alloc::vec::Vec;

fn rd32(at: u64) -> u32 {
    // SAFETY: adapters read only the program's structures that the call
    // passes, inside their documented size.
    unsafe { (at as usize as *const u32).read_unaligned() }
}

fn wr32(at: u64, v: u32) {
    // SAFETY: as in `rd32`, for the structures the call fills.
    unsafe { (at as usize as *mut u32).write_unaligned(v) }
}

fn rd64(at: u64) -> u64 {
    // SAFETY: inside a buffer of the adapter's own.
    unsafe { (at as usize as *const u64).read_unaligned() }
}

fn wr64(at: u64, v: u64) {
    // SAFETY: inside a buffer of the adapter's own.
    unsafe { (at as usize as *mut u64).write_unaligned(v) }
}

/// A 32-bit handle, sign-extended as the thunks do.
fn handle64(h: u32) -> u64 {
    h as i32 as i64 as u64
}

/// The address of a buffer, for winrun's functions.
fn addr<T>(b: &mut [T]) -> u64 {
    b.as_mut_ptr() as u64
}

/// KERNEL32.dll (`stdcall`), beyond `thunk32`'s list.
pub const KERNEL32: &[Fn32] = &[
    f("AssignProcessToJobObject", "hh", b'u'),
    f("CancelIoEx", "hp", b'u'),
    f("CompareStringW", "uupipi", b'i'),
    f("ConnectNamedPipe", "hp", b'u'),
    f("CopyFileW", "ppu", b'u'),
    f("CreateDirectoryW", "pp", b'u'),
    f("CreateFileMappingW", "hpuuup", b'h'),
    f("CreateIoCompletionPort", "hhuu", b'h'),
    f("CreateNamedPipeW", "puuuuuup", b'h'),
    f("CreatePipe", "HHpu", b'u'),
    custom("CreateProcessA", "ppppuupppp", create_process_a),
    custom("CreateProcessW", "ppppuupppp", create_process_w),
    f("CreateToolhelp32Snapshot", "uu", b'h'),
    custom("DecodePointer", "p", same_pointer),
    f("DeleteFileW", "p", b'u'),
    f("DeleteProcThreadAttributeList", "p", b'v'),
    f("DeviceIoControl", "hupupupp", b'u'),
    f("DisconnectNamedPipe", "h", b'u'),
    f("DuplicateHandle", "hhhHuuu", b'u'),
    custom("EncodePointer", "p", same_pointer),
    f("ExpandEnvironmentStringsW", "ppu", b'u'),
    f("FileTimeToLocalFileTime", "pp", b'u'),
    f("FileTimeToSystemTime", "pp", b'u'),
    f("FindClose", "h", b'u'),
    f("FindFirstFileExW", "pupupu", b'h'),
    f("FindFirstFileW", "pp", b'h'),
    f("FindNextFileW", "hp", b'u'),
    custom("FlsAlloc", "p", fls_alloc),
    f("FlsFree", "u", b'u'),
    f("FlsGetValue", "u", b'p'),
    f("FlsSetValue", "uu", b'u'),
    f("FlushFileBuffers", "h", b'u'),
    custom("FormatMessageW", "upuuppp", format_message_w),
    f("FreeEnvironmentStringsW", "p", b'u'),
    f("GetACP", "", b'u'),
    f("GetCPInfo", "up", b'u'),
    f("GetConsoleMode", "hp", b'u'),
    f("GetConsoleOutputCP", "", b'u'),
    f("GetConsoleScreenBufferInfo", "hp", b'u'),
    f("GetCurrentDirectoryA", "up", b'u'),
    f("GetCurrentDirectoryW", "up", b'u'),
    f("GetCurrentProcess", "", b'h'),
    custom("GetCurrentThreadStackLimits", "pp", stack_limits),
    f("GetDateFormatW", "uupppi", b'i'),
    f("GetDiskFreeSpaceExW", "pppp", b'u'),
    f("GetDriveTypeW", "p", b'u'),
    f("GetEnvironmentStringsW", "", b'p'),
    f("GetEnvironmentVariableW", "ppu", b'u'),
    f("GetExitCodeProcess", "hp", b'u'),
    f("GetFileAttributesExW", "pup", b'u'),
    f("GetFileAttributesW", "p", b'u'),
    f("GetFileInformationByHandle", "hp", b'u'),
    f("GetFileInformationByHandleEx", "hupu", b'u'),
    f("GetFileSizeEx", "hp", b'u'),
    f("GetFileType", "h", b'u'),
    f("GetFullPathNameW", "pupP", b'u'),
    f("GetLocalTime", "p", b'v'),
    f("GetLocaleInfoW", "uupi", b'i'),
    custom("GetLogicalProcessorInformation", "pp", logical_processor_information),
    f("GetLongPathNameW", "ppu", b'u'),
    f("GetModuleFileNameW", "mpu", b'u'),
    f("GetModuleHandleExA", "upM", b'u'),
    f("GetModuleHandleExW", "upM", b'u'),
    f("GetNamedPipeClientProcessId", "hp", b'u'),
    f("GetNamedPipeInfo", "hpppp", b'u'),
    f("GetNamedPipeServerProcessId", "hp", b'u'),
    custom("GetNativeSystemInfo", "p", native_system_info),
    f("GetOEMCP", "", b'u'),
    f("GetOverlappedResult", "hppu", b'u'),
    f("GetProcessId", "h", b'u'),
    f("GetProcessInformation", "hupu", b'u'),
    f("GetProcessMitigationPolicy", "hupu", b'u'),
    f("GetProcessTimes", "hpppp", b'u'),
    f("GetProductInfo", "uuuup", b'u'),
    f("GetQueuedCompletionStatus", "hpZPu", b'u'),
    custom("GetStartupInfoW", "p", get_startup_info_w),
    f("GetStringTypeW", "upip", b'u'),
    f("GetSystemDirectoryW", "pu", b'u'),
    custom("GetSystemInfo", "p", system_info),
    f("GetSystemTimeAsFileTime", "p", b'v'),
    f("GetSystemTimePreciseAsFileTime", "p", b'v'),
    f("GetTempPathW", "up", b'u'),
    f("GetThreadPreferredUILanguages", "uppp", b'u'),
    f("GetThreadPriority", "h", b'i'),
    f("GetTimeFormatW", "uupppi", b'i'),
    f("GetTimeZoneInformation", "p", b'u'),
    f("GetUserDefaultLCID", "", b'u'),
    f("GetUserPreferredUILanguages", "uppp", b'u'),
    f("GetVersionExW", "p", b'u'),
    f("GetWindowsDirectoryW", "pu", b'u'),
    f("GlobalMemoryStatusEx", "p", b'u'),
    f("HeapDestroy", "h", b'u'),
    f("HeapSetInformation", "hupu", b'u'),
    custom("InitializeCriticalSectionEx", "puu", super::thunk32::initialize_critical_section),
    f("InitializeProcThreadAttributeList", "puuZ", b'u'),
    custom("InitializeSListHead", "p", initialize_slist_head),
    custom("InterlockedPushEntrySList", "pp", interlocked_push_entry_slist),
    f("IsDebuggerPresent", "", b'u'),
    f("IsProcessorFeaturePresent", "u", b'u'),
    f("IsValidCodePage", "u", b'u'),
    f("IsValidLocale", "uu", b'u'),
    custom("IsWow64Process", "hp", is_wow64_process),
    custom("K32GetModuleInformation", "hmpu", module_information),
    custom("K32GetProcessMemoryInfo", "hpu", process_memory_info),
    f("LCMapStringW", "uupipi", b'i'),
    f("LoadLibraryExA", "phu", b'm'),
    f("LoadLibraryExW", "phu", b'm'),
    f("LocalFree", "p", b'p'),
    f("MapViewOfFile", "huuuu", b'p'),
    f("MoveFileExW", "ppu", b'u'),
    f("MoveFileW", "pp", b'u'),
    custom("MulDiv", "iii", mul_div),
    f("OpenProcess", "uuu", b'h'),
    f("OutputDebugStringA", "p", b'v'),
    f("OutputDebugStringW", "p", b'v'),
    f("PeekNamedPipe", "hpuppp", b'u'),
    f("PostQueuedCompletionStatus", "huup", b'u'),
    custom("Process32FirstW", "hp", process32_first_w),
    custom("Process32NextW", "hp", process32_next_w),
    f("ProcessIdToSessionId", "up", b'u'),
    f("QueryFullProcessImageNameW", "hupp", b'u'),
    f("QueryPerformanceCounter", "p", b'u'),
    f("QueryPerformanceFrequency", "p", b'u'),
    f("QueryThreadCycleTime", "hp", b'u'),
    f("ReadConsoleW", "hpupp", b'u'),
    f("ReadProcessMemory", "hppuZ", b'u'),
    f("RemoveDirectoryW", "p", b'u'),
    f("ReplaceFileW", "pppupp", b'u'),
    custom("RtlCaptureStackBackTrace", "uupp", no_back_trace),
    f("SetConsoleMode", "hu", b'u'),
    f("SetCurrentDirectoryW", "p", b'u'),
    f("SetDefaultDllDirectories", "u", b'u'),
    f("SetEndOfFile", "h", b'u'),
    f("SetEnvironmentVariableW", "pp", b'u'),
    f("SetFileAttributesW", "pu", b'u'),
    f("SetFileCompletionNotificationModes", "hu", b'u'),
    custom("SetFileInformationByHandle", "hupu", set_file_information_by_handle),
    f("SetFilePointer", "hipu", b'u'),
    f("SetFilePointerEx", "hqpu", b'u'),
    f("SetFileTime", "hppp", b'u'),
    f("SetHandleInformation", "huu", b'u'),
    custom("SetInformationJobObject", "hupu", set_information_job_object),
    f("SetPriorityClass", "hu", b'u'),
    f("SetProcessInformation", "hupu", b'u'),
    custom("SetProcessWorkingSetSize", "huu", working_set_size),
    f("SetStdHandle", "uh", b'u'),
    f("SetThreadInformation", "hupu", b'u'),
    f("SetThreadPriority", "hi", b'u'),
    f("SwitchToThread", "", b'u'),
    f("SystemTimeToFileTime", "pp", b'u'),
    f("SystemTimeToTzSpecificLocalTime", "ppp", b'u'),
    f("TerminateProcess", "hu", b'u'),
    f("TryAcquireSRWLockExclusive", "p", b'u'),
    f("TzSpecificLocalTimeToSystemTime", "ppp", b'u'),
    f("UnmapViewOfFile", "p", b'u'),
    custom("UpdateProcThreadAttribute", "puupupp", update_proc_thread_attribute),
    f("VerSetConditionMask", "quu", b'q'),
    f("VerifyVersionInfoW", "puq", b'u'),
    f("WTSGetActiveConsoleSessionId", "", b'u'),
    f("WaitNamedPipeW", "pu", b'u'),
    f("lstrcmpW", "pp", b'i'),
    f("lstrcmpiW", "pp", b'i'),
    // api-ms-win-core-winrt-l1-1-0, which maps to KERNEL32.
    f("RoInitialize", "u", b'u'),
    f("RoUninitialize", "", b'v'),
];

/// ADVAPI32.dll (`stdcall`). Security descriptors winrun makes are
/// self-relative (offsets, not pointers), so they read the same at both
/// sizes.
pub const ADVAPI32: &[Fn32] = &[
    f("AdjustTokenPrivileges", "huppup", b'u'),
    custom("BuildTrusteeWithSidW", "pp", build_trustee_with_sid),
    f("CheckTokenMembership", "hpp", b'u'),
    f("CloseServiceHandle", "h", b'u'),
    f("ConvertSecurityDescriptorToStringSecurityDescriptorW", "puuPp", b'u'),
    f("ConvertSidToStringSidW", "pP", b'u'),
    f("ConvertStringSecurityDescriptorToSecurityDescriptorW", "puPp", b'u'),
    f("ConvertStringSidToSidW", "pP", b'u'),
    f("CopySid", "upp", b'u'),
    f("DuplicateTokenEx", "hupuuH", b'u'),
    f("EqualSid", "pp", b'u'),
    f("GetAce", "puP", b'u'),
    f("GetAclInformation", "ppuu", b'u'),
    f("GetLengthSid", "p", b'u'),
    f("GetNamedSecurityInfoW", "puuPPPPP", b'u'),
    f("GetSecurityDescriptorControl", "ppp", b'u'),
    f("GetSecurityDescriptorDacl", "ppPp", b'u'),
    f("GetSecurityDescriptorGroup", "pPp", b'u'),
    f("GetSecurityDescriptorOwner", "pPp", b'u'),
    f("GetSecurityDescriptorSacl", "ppPp", b'u'),
    f("GetSecurityInfo", "huuPPPPP", b'u'),
    f("GetSidIdentifierAuthority", "p", b'p'),
    f("GetSidLengthRequired", "u", b'u'),
    f("GetSidSubAuthority", "pu", b'p'),
    f("GetSidSubAuthorityCount", "p", b'p'),
    custom("GetTokenInformation", "hupup", get_token_information),
    f("GetTraceEnableFlags", "q", b'u'),
    f("GetTraceEnableLevel", "q", b'u'),
    f("GetTraceLoggerHandle", "p", b'q'),
    f("ImpersonateLoggedOnUser", "h", b'u'),
    f("InitializeAcl", "puu", b'u'),
    f("InitializeSid", "ppu", b'u'),
    f("IsValidAcl", "p", b'u'),
    f("IsValidSecurityDescriptor", "p", b'u'),
    f("IsValidSid", "p", b'u'),
    f("LookupAccountSidW", "ppppppp", b'u'),
    f("LookupPrivilegeValueW", "ppp", b'u'),
    f("OpenProcessToken", "huH", b'u'),
    f("OpenSCManagerW", "ppu", b'h'),
    f("OpenServiceW", "hpu", b'h'),
    f("OpenThreadToken", "huuH", b'u'),
    f("RegCloseKey", "h", b'u'),
    f("RegCreateKeyExW", "hpupuupHp", b'u'),
    f("RegDeleteKeyExW", "hpuu", b'u'),
    f("RegDeleteValueW", "hp", b'u'),
    f("RegEnumKeyExW", "hupppppp", b'u'),
    f("RegEnumValueW", "hupppppp", b'u'),
    f("RegOpenKeyExW", "hpuuH", b'u'),
    f("RegQueryInfoKeyW", "hppppppppppp", b'u'),
    f("RegQueryValueExW", "hppppp", b'u'),
    f("RegSetValueExW", "hpuupu", b'u'),
    // winrun never calls the callback.
    f("RegisterTraceGuidsW", "pppupppp", b'u'),
    f("RevertToSelf", "", b'u'),
    custom("SetEntriesInAclW", "uppp", set_entries_in_acl),
    f("SetNamedSecurityInfoW", "puupppp", b'u'),
    f("SetSecurityInfo", "huupppp", b'u'),
    f("TraceEvent", "qp", b'u'),
    f("UnregisterTraceGuids", "q", b'u'),
];

/// ntdll.dll (`stdcall`).
pub const NTDLL: &[Fn32] = &[
    f("NtDeleteKey", "h", b'u'),
    custom("NtQueryInformationProcess", "hupup", nt_query_information_process),
    custom("NtQueryObject", "hupup", nt_query_object),
    f("RtlGetVersion", "p", b'u'),
];

/// USER32.dll (`stdcall`), beyond `gui32`'s list.
pub const USER32: &[Fn32] = &[
    f("AllowSetForegroundWindow", "u", b'u'),
    f("CharUpperW", "p", b'p'),
    f("DestroyIcon", "h", b'u'),
    f("GetActiveWindow", "", b'h'),
    f("GetDesktopWindow", "", b'h'),
    f("GetGuiResources", "hu", b'u'),
    f("GetQueueStatus", "u", b'u'),
    f("GetShellWindow", "", b'h'),
    f("IsChild", "hh", b'u'),
    f("LoadImageW", "mpuiiu", b'h'),
    f("MessageBoxExW", "hppuu", b'i'),
    custom("MsgWaitForMultipleObjectsEx", "upuuu", msg_wait_for_multiple_objects_ex),
    f("SetCursor", "h", b'h'),
    f("SetForegroundWindow", "h", b'u'),
    f("UnregisterClassW", "pm", b'u'),
];

/// GDI32.dll (`stdcall`), beyond `gui32`'s list.
pub const GDI32: &[Fn32] = &[
    f("SetBrushOrgEx", "hiip", b'u'),
    f("SetStretchBltMode", "hi", b'i'),
    f("StretchBlt", "hiiiihiiiiu", b'u'),
];

/// SHELL32.dll (`stdcall`), beyond `gui32`'s list.
pub const SHELL32: &[Fn32] = &[
    custom("CommandLineToArgvW", "pp", command_line_to_argv_w),
    f("IsUserAnAdmin", "", b'u'),
    f("SHGetFolderPathW", "hihup", b'u'),
    f("SHGetKnownFolderPath", "puhP", b'u'),
    custom("ShellExecuteExW", "p", shell_execute_ex_w),
];

/// ole32.dll (`stdcall`). COM objects cannot cross between the program's
/// 32-bit code and winrun's 64-bit one yet, so `CoCreateInstance` and
/// `CoRegisterClassObject` say no class is there.
pub const OLE32: &[Fn32] = &[
    custom("CoCreateInstance", "ppupp", co_create_instance),
    f("CoInitializeEx", "pu", b'u'),
    custom("CoRegisterClassObject", "ppuup", co_register_class_object),
    f("CoResumeClassObjects", "", b'u'),
    f("CoRevokeClassObject", "u", b'u'),
    f("CoTaskMemFree", "p", b'v'),
    f("CoUninitialize", "", b'v'),
    f("IIDFromString", "pp", b'u'),
    f("StringFromGUID2", "ppi", b'i'),
];

/// OLEAUT32.dll (`stdcall`): the string functions (a `BSTR` has the same
/// layout at both sizes).
pub const OLEAUT32: &[Fn32] = &[
    f("SysAllocString", "p", b'p'),
    f("SysAllocStringLen", "pu", b'p'),
    f("SysFreeString", "p", b'v'),
    f("SysStringLen", "p", b'u'),
];

/// The smaller DLLs (`stdcall`).
pub const DBGHELP: &[Fn32] = &[
    f("SymCleanup", "h", b'u'),
    f("SymFromAddr", "hqpp", b'u'),
    // winrun has no line information, so the structure is not filled.
    f("SymGetLineFromAddr64", "hqpp", b'u'),
    f("SymGetModuleInfo64", "hqp", b'u'),
    f("SymGetSearchPathW", "hpu", b'u'),
    f("SymInitialize", "hpu", b'u'),
    f("SymSetOptions", "u", b'u'),
    f("SymSetSearchPathW", "hp", b'u'),
];

pub const WTSAPI32: &[Fn32] =
    &[f("WTSFreeMemory", "p", b'v'), f("WTSQuerySessionInformationW", "huuPp", b'u')];

pub const USERENV: &[Fn32] = &[
    f("CreateEnvironmentBlock", "Phu", b'u'),
    f("DestroyEnvironmentBlock", "p", b'u'),
    f("EnterCriticalPolicySection", "u", b'h'),
    f("LeaveCriticalPolicySection", "h", b'u'),
];

pub const WINHTTP: &[Fn32] = &[
    f("WinHttpAddRequestHeaders", "hpuu", b'u'),
    f("WinHttpCloseHandle", "h", b'u'),
    f("WinHttpConnect", "hpuu", b'h'),
    f("WinHttpOpen", "puppu", b'h'),
    custom("WinHttpOpenRequest", "hppppppu", win_http_open_request),
    f("WinHttpQueryHeaders", "hupppp", b'u'),
    f("WinHttpReadData", "hpup", b'u'),
    f("WinHttpReceiveResponse", "hp", b'u'),
    f("WinHttpSendRequest", "hpupuuu", b'u'),
    f("WinHttpSetOption", "hupu", b'u'),
];

pub const SHLWAPI: &[Fn32] = &[f("IsOS", "u", b'u'), f("PathMatchSpecW", "pp", b'u')];

pub const WINMM: &[Fn32] =
    &[f("timeBeginPeriod", "u", b'u'), f("timeEndPeriod", "u", b'u'), f("timeGetTime", "", b'u')];

pub const BCRYPTPRIMITIVES: &[Fn32] = &[f("ProcessPrng", "pu", b'u')];

pub const SECUR32: &[Fn32] = &[f("GetUserNameExW", "upp", b'u')];

// ---- KERNEL32 adapters -------------------------------------------------------

/// `EncodePointer` and `DecodePointer`: the value itself, which keeps a
/// 32-bit pointer below 4 GiB (Windows only promises that decoding undoes
/// encoding).
fn same_pointer(a: *const u32) -> u64 {
    arg(a, 0) as u64
}

/// The callback runs when a fiber or thread ends; winrun does not call
/// FLS callbacks of 32-bit programs, which only free per-thread data.
fn fls_alloc(_a: *const u32) -> u64 {
    call_export("kernel32.dll", "FlsAlloc", &[0])
}

/// The 32-bit stack: `StackLimit` and `StackBase` of the 32-bit TEB.
fn stack_limits(a: *const u32) -> u64 {
    let (low, high) = win32::stack_limits();
    if arg(a, 0) != 0 {
        wr32(arg(a, 0) as u64, low);
    }
    if arg(a, 1) != 0 {
        wr32(arg(a, 1) as u64, high);
    }
    0
}

const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x100;
const FORMAT_MESSAGE_IGNORE_INSERTS: u32 = 0x200;
const FORMAT_MESSAGE_ARGUMENT_ARRAY: u32 = 0x2000;

/// The buffer comes back through a pointer to it with
/// `FORMAT_MESSAGE_ALLOCATE_BUFFER`, and the inserts are 4-byte values.
fn format_message_w(a: *const u32) -> u64 {
    let flags = arg(a, 0);
    let mut allocated = 0u64;
    let buffer = if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        &raw mut allocated as u64
    } else {
        arg(a, 4) as u64
    };
    // The inserts as 64-bit values: each one is a number or a pointer.
    // A `va_list` of a 32-bit caller is also an array of 4-byte values.
    let list = arg(a, 6) as u64;
    let mut wide: Vec<u64> = Vec::new();
    let mut args = 0;
    if flags & FORMAT_MESSAGE_IGNORE_INSERTS == 0 && list != 0 {
        let array =
            if flags & FORMAT_MESSAGE_ARGUMENT_ARRAY != 0 { list } else { rd32(list) as u64 };
        wide = (0..99).map(|i| rd32(array + 4 * i) as u64).collect();
        args = addr(&mut wide);
    }
    let n = call_export(
        "kernel32.dll",
        "FormatMessageW",
        &[
            (flags | (FORMAT_MESSAGE_ARGUMENT_ARRAY * (args != 0) as u32)) as u64,
            arg(a, 1) as u64,
            arg(a, 2) as u64,
            arg(a, 3) as u64,
            buffer,
            arg(a, 5) as u64,
            args,
        ],
    );
    if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 && arg(a, 4) != 0 {
        wr32(arg(a, 4) as u64, allocated as u32);
    }
    drop(wide);
    n
}

/// `SYSTEM_INFO`: 36 bytes for a 32-bit program, 48 for winrun. A 32-bit
/// program sees an x86 processor (`GetSystemInfo`) on an x64 system
/// (`GetNativeSystemInfo`), as under WOW64.
fn system_info_as(a: *const u32, native: bool) -> u64 {
    let out = arg(a, 0) as u64;
    if out == 0 {
        return 0;
    }
    let mut w = [0u8; 48];
    call_export("kernel32.dll", "GetNativeSystemInfo", &[addr(&mut w)]);
    let at = addr(&mut w);
    let mut s = [0u32; 9];
    // wProcessorArchitecture: PROCESSOR_ARCHITECTURE_AMD64 or _INTEL.
    s[0] = if native { 9 } else { 0 };
    s[1] = rd32(at + 4); // dwPageSize
    s[2] = rd32(at + 8); // lpMinimumApplicationAddress
    // lpMaximumApplicationAddress: winrun places a 32-bit program's
    // memory anywhere below 4 GiB, as WOW64 does for a large-address-
    // aware one.
    s[3] = 0xfffe_ffff;
    s[4] = rd32(at + 24); // dwActiveProcessorMask
    s[5] = rd32(at + 32); // dwNumberOfProcessors
    s[6] = if native { rd32(at + 36) } else { 586 }; // dwProcessorType
    s[7] = rd32(at + 40); // dwAllocationGranularity
    s[8] = rd32(at + 44); // wProcessorLevel, wProcessorRevision
    for (i, v) in s.iter().enumerate() {
        wr32(out + 4 * i as u64, *v);
    }
    0
}

fn system_info(a: *const u32) -> u64 {
    system_info_as(a, false)
}

fn native_system_info(a: *const u32) -> u64 {
    system_info_as(a, true)
}

/// `STARTUPINFOW` (68 bytes for a 32-bit program).
fn get_startup_info_w(a: *const u32) -> u64 {
    super::thunk32::startup_info32(arg(a, 0) as u64, "GetStartupInfoW");
    0
}

/// `SYSTEM_LOGICAL_PROCESSOR_INFORMATION`: 24 bytes for a 32-bit program
/// (a 4-byte mask), 32 for winrun.
fn logical_processor_information(a: *const u32) -> u64 {
    let (out, len_at) = (arg(a, 0) as u64, arg(a, 1) as u64);
    if len_at == 0 {
        return call_export("kernel32.dll", "GetLogicalProcessorInformation", &[0, 0]);
    }
    let mut len = 0u32;
    call_export("kernel32.dll", "GetLogicalProcessorInformation", &[0, &raw mut len as u64]);
    let mut w = vec![0u8; len as usize];
    if call_export(
        "kernel32.dll",
        "GetLogicalProcessorInformation",
        &[addr(&mut w), &raw mut len as u64],
    ) == 0
    {
        return 0;
    }
    let n = len as usize / 32;
    let need = (n * 24) as u32;
    let room = rd32(len_at);
    wr32(len_at, need);
    if out == 0 || room < need {
        return super::kernel32::fail(super::error::INSUFFICIENT_BUFFER, 0);
    }
    for (i, e) in w.chunks(32).take(n).enumerate() {
        let to = out + 24 * i as u64;
        // SAFETY: the program's buffer holds `need` bytes.
        unsafe {
            let dst = to as usize as *mut u8;
            core::ptr::copy_nonoverlapping(e.as_ptr(), dst, 4); // ProcessorMask
            core::ptr::copy_nonoverlapping(e.as_ptr().add(8), dst.add(4), 20);
        }
    }
    1
}

/// A 32-bit `SLIST_HEADER` is 8 bytes: the first entry (4), the depth (2)
/// and a sequence number (2), changed together.
fn initialize_slist_head(a: *const u32) -> u64 {
    // SAFETY: the program's SLIST_HEADER, 8-byte aligned.
    unsafe { (arg(a, 0) as usize as *mut u64).write(0) };
    0
}

fn interlocked_push_entry_slist(a: *const u32) -> u64 {
    use core::sync::atomic::{AtomicU64, Ordering};
    let (head, entry) = (arg(a, 0), arg(a, 1));
    // SAFETY: the program's SLIST_HEADER, 8-byte aligned, which only
    // these functions change.
    let h = unsafe { &*(head as usize as *const AtomicU64) };
    let mut old = h.load(Ordering::Acquire);
    loop {
        wr32(entry as u64, old as u32);
        let depth = (old >> 32) as u16;
        let seq = (old >> 48) as u16;
        let new = entry as u64
            | (depth.wrapping_add(1) as u64) << 32
            | (seq.wrapping_add(1) as u64) << 48;
        match h.compare_exchange(old, new, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return old as u32 as u64,
            Err(now) => old = now,
        }
    }
}

/// A 32-bit program runs under WOW64 as far as it can tell, which is how
/// Windows shows a 64-bit system to it (installers pick the 64-bit build
/// from that).
fn is_wow64_process(a: *const u32) -> u64 {
    let (process, out) = (handle64(arg(a, 0)), arg(a, 1) as u64);
    let own = process == crate::process::CURRENT_PROCESS
        || call_export("kernel32.dll", "GetProcessId", &[process])
            == libfoddi::syscall::getpid() as u64;
    if out != 0 {
        wr32(out, own as u32);
    }
    1
}

/// `MODULEINFO`: 12 bytes for a 32-bit program.
fn module_information(a: *const u32) -> u64 {
    let out = arg(a, 2) as u64;
    let mut w = [0u64; 3];
    let ok = call_export(
        "kernel32.dll",
        "K32GetModuleInformation",
        &[handle64(arg(a, 0)), win32::module64(arg(a, 1)), addr(&mut w), 24],
    );
    if ok != 0 && out != 0 && arg(a, 3) >= 12 {
        wr32(out, win32::module32(w[0]));
        wr32(out + 4, w[1] as u32);
        wr32(out + 8, w[2] as u32);
    }
    ok
}

/// `PROCESS_MEMORY_COUNTERS(_EX)`: two DWORDs and eight (nine) `SIZE_T`s.
fn process_memory_info(a: *const u32) -> u64 {
    let (out, cb) = (arg(a, 1) as u64, arg(a, 2));
    let mut w = [0u8; 80];
    let ok = call_export(
        "kernel32.dll",
        "K32GetProcessMemoryInfo",
        &[handle64(arg(a, 0)), addr(&mut w), 80],
    );
    if ok == 0 || out == 0 {
        return ok;
    }
    let at = addr(&mut w);
    let fields = if cb >= 44 { 9 } else { 8 };
    wr32(out, if cb >= 44 { 44 } else { 40 });
    wr32(out + 4, rd32(at + 4));
    for i in 0..fields {
        if 8 + 4 * i < cb as u64 {
            wr32(out + 8 + 4 * i, rd64(at + 8 + 8 * i).min(u32::MAX as u64) as u32);
        }
    }
    ok
}

/// Rounds `a * b / c` to the nearest integer, halves away from zero; -1
/// when `c` is 0 or the result does not fit.
fn mul_div(a: *const u32) -> u64 {
    let (x, y, z) = (arg(a, 0) as i32 as i64, arg(a, 1) as i32 as i64, arg(a, 2) as i32 as i64);
    if z == 0 {
        return u32::MAX as u64;
    }
    let p = x * y;
    let q = (p.abs() + z.abs() / 2) / z.abs();
    let q = if (p < 0) != (z < 0) { -q } else { q };
    if q > i32::MAX as i64 || q < i32::MIN as i64 {
        return u32::MAX as u64;
    }
    q as i32 as u32 as u64
}

/// `PROCESSENTRY32W`: 556 bytes for a 32-bit program, 568 for winrun (the
/// heap identifier is a `ULONG_PTR`).
fn process32(a: *const u32, name: &str) -> u64 {
    let out = arg(a, 1) as u64;
    let mut w = [0u8; 568];
    w[..4].copy_from_slice(&568u32.to_le_bytes());
    let ok = call_export("kernel32.dll", name, &[handle64(arg(a, 0)), addr(&mut w)]);
    if ok == 0 || out == 0 {
        return ok;
    }
    let at = addr(&mut w);
    wr32(out + 4, rd32(at + 4)); // cntUsage
    wr32(out + 8, rd32(at + 8)); // th32ProcessID
    wr32(out + 12, rd32(at + 16)); // th32DefaultHeapID
    for i in 0..5 {
        // th32ModuleID, cntThreads, th32ParentProcessID, pcPriClassBase,
        // dwFlags
        wr32(out + 16 + 4 * i, rd32(at + 24 + 4 * i));
    }
    // SAFETY: szExeFile, 260 UTF-16 units in both.
    unsafe {
        core::ptr::copy_nonoverlapping(w.as_ptr().add(44), (out + 36) as usize as *mut u8, 520)
    };
    ok
}

fn process32_first_w(a: *const u32) -> u64 {
    process32(a, "Process32FirstW")
}

fn process32_next_w(a: *const u32) -> u64 {
    process32(a, "Process32NextW")
}

/// No frames: winrun cannot walk a 32-bit stack yet.
fn no_back_trace(a: *const u32) -> u64 {
    if arg(a, 3) != 0 {
        wr32(arg(a, 3) as u64, 0);
    }
    0
}

const FILE_RENAME_INFO: u32 = 3;

/// `FILE_RENAME_INFO` holds a handle: `ReplaceIfExists` (4 with padding),
/// `RootDirectory`, `FileNameLength`, then the name, at 0, 4, 8 and 12
/// for a 32-bit program; 0, 8, 16 and 20 for winrun.
fn set_file_information_by_handle(a: *const u32) -> u64 {
    let (h, class, info, size) = (handle64(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3));
    if class != FILE_RENAME_INFO || info == 0 || size < 12 {
        return call_export(
            "kernel32.dll",
            "SetFileInformationByHandle",
            &[h, class as u64, info, size as u64],
        );
    }
    let name_len = rd32(info + 8);
    let mut w = vec![0u8; 20 + name_len as usize + 2];
    let at = addr(&mut w);
    wr32(at, rd32(info));
    wr64(at + 8, handle64(rd32(info + 4)));
    wr32(at + 16, name_len);
    // SAFETY: the program's name, `name_len` bytes after the header.
    unsafe {
        core::ptr::copy_nonoverlapping(
            (info + 12) as usize as *const u8,
            w.as_mut_ptr().add(20),
            name_len as usize,
        )
    };
    let n = w.len() as u64;
    call_export("kernel32.dll", "SetFileInformationByHandle", &[h, class as u64, at, n])
}

const JOB_BASIC_LIMITS: u32 = 2;
const JOB_EXTENDED_LIMITS: u32 = 9;

/// The limit structures hold `SIZE_T`s and a `ULONG_PTR`: converted field
/// by field (`JOBOBJECT_BASIC_LIMIT_INFORMATION`, 48 bytes for a 32-bit
/// program and 64 for winrun; the extended one adds the I/O counters and
/// four sizes, 112 and 144).
fn set_information_job_object(a: *const u32) -> u64 {
    let (h, class, info, len) = (handle64(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3));
    let extended = class == JOB_EXTENDED_LIMITS;
    if !(class == JOB_BASIC_LIMITS || extended) || info == 0 {
        return call_export(
            "kernel32.dll",
            "SetInformationJobObject",
            &[h, class as u64, info, len as u64],
        );
    }
    let mut w = [0u8; 144];
    let at = addr(&mut w);
    wr64(at, rd32(info) as u64 | (rd32(info + 4) as u64) << 32);
    wr64(at + 8, rd32(info + 8) as u64 | (rd32(info + 12) as u64) << 32);
    wr32(at + 16, rd32(info + 16)); // LimitFlags
    wr64(at + 24, rd32(info + 20) as u64); // MinimumWorkingSetSize
    wr64(at + 32, rd32(info + 24) as u64); // MaximumWorkingSetSize
    wr32(at + 40, rd32(info + 28)); // ActiveProcessLimit
    wr64(at + 48, rd32(info + 32) as u64); // Affinity
    wr32(at + 56, rd32(info + 36)); // PriorityClass
    wr32(at + 60, rd32(info + 40)); // SchedulingClass
    let size = if extended {
        // SAFETY: IO_COUNTERS, six 8-byte counts, at 48 (32-bit) and 64.
        unsafe {
            core::ptr::copy_nonoverlapping(
                (info + 48) as usize as *const u8,
                w.as_mut_ptr().add(64),
                48,
            )
        };
        for i in 0..4 {
            wr64(at + 112 + 8 * i, rd32(info + 96 + 4 * i) as u64);
        }
        144
    } else {
        64
    };
    call_export("kernel32.dll", "SetInformationJobObject", &[h, class as u64, at, size])
}

/// The working set is a hint winrun has no use for.
fn working_set_size(_a: *const u32) -> u64 {
    1
}

const PROC_THREAD_ATTRIBUTE_PARENT_PROCESS: u32 = 0x0002_0000;
const PROC_THREAD_ATTRIBUTE_HANDLE_LIST: u32 = 0x0002_0002;
const PROC_THREAD_ATTRIBUTE_JOB_LIST: u32 = 0x0002_000d;

/// Attributes whose value is one or more handles get 8-byte handles. The
/// list keeps a pointer to the value until it is deleted, so the widened
/// copy stays allocated (a few bytes per child process).
fn update_proc_thread_attribute(a: *const u32) -> u64 {
    let (attribute, mut value, mut size) = (arg(a, 2), arg(a, 3) as u64, arg(a, 4) as u64);
    if matches!(
        attribute,
        PROC_THREAD_ATTRIBUTE_PARENT_PROCESS
            | PROC_THREAD_ATTRIBUTE_HANDLE_LIST
            | PROC_THREAD_ATTRIBUTE_JOB_LIST
    ) && value != 0
    {
        let wide: Vec<u64> = (0..size / 4).map(|i| handle64(rd32(value + 4 * i))).collect();
        size = wide.len() as u64 * 8;
        value = wide.leak().as_ptr() as u64;
    }
    call_export(
        "kernel32.dll",
        "UpdateProcThreadAttribute",
        &[arg(a, 0) as u64, arg(a, 1) as u64, attribute as u64, value, size, arg(a, 5) as u64, 0],
    )
}

const EXTENDED_STARTUPINFO_PRESENT: u32 = 0x0008_0000;

fn create_process_a(a: *const u32) -> u64 {
    create_process(a, "CreateProcessA")
}

fn create_process_w(a: *const u32) -> u64 {
    create_process(a, "CreateProcessW")
}

/// `STARTUPINFO` (68 bytes, 72 as `STARTUPINFOEX`; the same for the A and
/// W functions) and
/// `PROCESS_INFORMATION` (16 bytes) of a 32-bit program, converted. The
/// security attributes only say whether the new handles are inherited,
/// which winrun's children do not do with the process handles.
fn create_process(a: *const u32, name: &str) -> u64 {
    let flags = arg(a, 5);
    let si = arg(a, 8) as u64;
    let mut w = [0u8; 112];
    if si != 0 {
        let at = addr(&mut w);
        let ex = flags & EXTENDED_STARTUPINFO_PRESENT != 0;
        wr32(at, if ex { 112 } else { 104 });
        for (i, to) in [8u64, 16, 24].into_iter().enumerate() {
            wr64(at + to, rd32(si + 4 + 4 * i as u64) as u64);
        }
        for i in 0..9 {
            // dwX .. dwFlags, then wShowWindow and cbReserved2
            wr32(at + 32 + 4 * i, rd32(si + 16 + 4 * i));
        }
        wr64(at + 72, rd32(si + 52) as u64); // lpReserved2
        for i in 0..3 {
            wr64(at + 80 + 8 * i, handle64(rd32(si + 56 + 4 * i)));
        }
        if ex {
            wr64(at + 104, rd32(si + 68) as u64); // lpAttributeList
        }
    }
    let mut pi = [0u64; 3];
    let ok = call_export(
        "kernel32.dll",
        name,
        &[
            arg(a, 0) as u64,
            arg(a, 1) as u64,
            0,
            0,
            arg(a, 4) as u64,
            flags as u64,
            arg(a, 6) as u64,
            arg(a, 7) as u64,
            if si != 0 { addr(&mut w) } else { 0 },
            addr(&mut pi),
        ],
    );
    let out = arg(a, 9) as u64;
    if ok != 0 && out != 0 {
        wr32(out, pi[0] as u32);
        wr32(out + 4, pi[1] as u32);
        wr32(out + 8, pi[2] as u32);
        wr32(out + 12, (pi[2] >> 32) as u32);
    }
    ok
}

// ---- ADVAPI32 adapters -------------------------------------------------------

/// `TRUSTEE_W` of a 32-bit program: no multiple trustee, the form
/// `TRUSTEE_IS_SID` (0), an unknown type, and the SID (20 bytes).
fn build_trustee_with_sid(a: *const u32) -> u64 {
    let t = arg(a, 0) as u64;
    if t != 0 {
        for (i, v) in [0, 0, 0, 0, arg(a, 1)].into_iter().enumerate() {
            wr32(t + 4 * i as u64, v);
        }
    }
    0
}

/// `EXPLICIT_ACCESS_W`: 32 bytes for a 32-bit program (its `TRUSTEE_W`
/// holds two pointers), 48 for winrun. The new ACL comes back through a
/// pointer to it.
fn set_entries_in_acl(a: *const u32) -> u64 {
    let (n, entries) = (arg(a, 0) as u64, arg(a, 1) as u64);
    let mut w = vec![0u8; 48 * n as usize];
    let at = addr(&mut w);
    for i in 0..n {
        let (from, to) = (entries + 32 * i, at + 48 * i);
        for k in 0..3 {
            wr32(to + 4 * k, rd32(from + 4 * k));
        }
        wr64(to + 16, rd32(from + 12) as u64); // pMultipleTrustee
        for k in 0..3 {
            wr32(to + 24 + 4 * k, rd32(from + 16 + 4 * k));
        }
        wr64(to + 40, rd32(from + 28) as u64); // ptstrName
    }
    let mut acl = 0u64;
    let r = call_export(
        "advapi32.dll",
        "SetEntriesInAclW",
        &[n, if n != 0 { at } else { 0 }, arg(a, 2) as u64, &raw mut acl as u64],
    );
    if arg(a, 3) != 0 {
        wr32(arg(a, 3) as u64, acl as u32);
    }
    r
}

const TOKEN_USER: u32 = 1;
const TOKEN_GROUPS: u32 = 2;
const TOKEN_OWNER: u32 = 4;
const TOKEN_PRIMARY_GROUP: u32 = 5;
const TOKEN_INTEGRITY_LEVEL: u32 = 25;

/// The classes whose structure holds SID pointers are rebuilt in the
/// program's buffer: `SID_AND_ATTRIBUTES` is 8 bytes there, 16 for winrun,
/// and the pointers point into the buffer. Other classes have the same
/// layout at both sizes.
fn get_token_information(a: *const u32) -> u64 {
    let (h, class, out, len, returned) =
        (handle64(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3), arg(a, 4) as u64);
    let pointers = matches!(
        class,
        TOKEN_USER | TOKEN_GROUPS | TOKEN_OWNER | TOKEN_PRIMARY_GROUP | TOKEN_INTEGRITY_LEVEL
    );
    if !pointers {
        return call_export(
            "advapi32.dll",
            "GetTokenInformation",
            &[h, class as u64, out, len as u64, returned],
        );
    }
    let mut need = 0u32;
    call_export(
        "advapi32.dll",
        "GetTokenInformation",
        &[h, class as u64, 0, 0, &raw mut need as u64],
    );
    let mut w = vec![0u8; need as usize];
    let at = addr(&mut w);
    if call_export(
        "advapi32.dll",
        "GetTokenInformation",
        &[h, class as u64, at, need as u64, &raw mut need as u64],
    ) == 0
    {
        return 0;
    }
    // The SIDs, each as (pointer offset in the 64-bit buffer, attributes).
    let (count, first, stride, has_attributes) = match class {
        TOKEN_GROUPS => (rd32(at) as u64, 8, 16, true),
        TOKEN_OWNER | TOKEN_PRIMARY_GROUP => (1, 0, 8, false),
        _ => (1, 0, 16, true),
    };
    let header32 = if class == TOKEN_GROUPS { 4 } else { 0 };
    let entry32 = if has_attributes { 8 } else { 4 };
    let sids_at = header32 + entry32 * count;
    let sid_len = |sid: u64| 8 + 4 * (rd32(sid) >> 8 & 0xff) as u64;
    let mut size = sids_at;
    for i in 0..count {
        size += sid_len(rd64(at + first + stride * i));
    }
    if returned != 0 {
        wr32(returned, size as u32);
    }
    if out == 0 || (len as u64) < size {
        return super::kernel32::fail(super::error::INSUFFICIENT_BUFFER, 0);
    }
    if class == TOKEN_GROUPS {
        wr32(out, count as u32);
    }
    let mut sid_to = out + sids_at;
    for i in 0..count {
        let from = at + first + stride * i;
        let sid = rd64(from);
        let n = sid_len(sid);
        // SAFETY: the SID is inside winrun's buffer; the program's buffer
        // holds `size` bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(
                sid as usize as *const u8,
                sid_to as usize as *mut u8,
                n as usize,
            )
        };
        let entry = out + header32 + entry32 * i;
        wr32(entry, sid_to as u32);
        if has_attributes {
            wr32(entry + 4, rd32(from + 8));
        }
        sid_to += n;
    }
    1
}

// ---- ntdll adapters ----------------------------------------------------------

const PROCESS_BASIC_INFORMATION: u32 = 0;
const PROCESS_WOW64_INFORMATION: u32 = 26;
const STATUS_INFO_LENGTH_MISMATCH: u64 = 0xc000_0004;

/// `PROCESS_BASIC_INFORMATION` (24 bytes for a 32-bit program; its PEB is
/// the 32-bit one), and `ProcessWow64Information`, the 32-bit PEB's
/// address for the program itself.
fn nt_query_information_process(a: *const u32) -> u64 {
    let (h, class, out, len, returned) =
        (handle64(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3), arg(a, 4) as u64);
    let own = h == crate::process::CURRENT_PROCESS;
    match class {
        PROCESS_BASIC_INFORMATION => {
            if len < 24 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let mut w = [0u64; 6];
            let status =
                call_export("ntdll.dll", "NtQueryInformationProcess", &[h, 0, addr(&mut w), 48, 0]);
            if status as u32 != 0 {
                return status;
            }
            let peb = if own { win32::peb32() } else { w[1] as u32 };
            for (i, v) in [w[0] as u32, peb, w[2] as u32, w[3] as u32, w[4] as u32, w[5] as u32]
                .into_iter()
                .enumerate()
            {
                wr32(out + 4 * i as u64, v);
            }
            if returned != 0 {
                wr32(returned, 24);
            }
            0
        }
        PROCESS_WOW64_INFORMATION => {
            if len < 4 {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            wr32(out, if own { win32::peb32() } else { 0 });
            if returned != 0 {
                wr32(returned, 4);
            }
            0
        }
        _ => call_export(
            "ntdll.dll",
            "NtQueryInformationProcess",
            &[h, class as u64, out, len as u64, returned],
        ),
    }
}

const OBJECT_NAME_INFORMATION: u32 = 1;
const OBJECT_TYPE_INFORMATION: u32 = 2;

/// The name and type classes start with a `UNICODE_STRING` (8 bytes for a
/// 32-bit program, 16 for winrun) whose buffer follows it; the type
/// class's counts after the string are not converted.
fn nt_query_object(a: *const u32) -> u64 {
    let (h, class, out, len, returned) =
        (handle64(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3), arg(a, 4) as u64);
    if !matches!(class, OBJECT_NAME_INFORMATION | OBJECT_TYPE_INFORMATION) {
        return call_export(
            "ntdll.dll",
            "NtQueryObject",
            &[h, class as u64, out, len as u64, returned],
        );
    }
    let mut w = vec![0u8; 4096];
    let at = addr(&mut w);
    let mut got = 0u32;
    let status = call_export(
        "ntdll.dll",
        "NtQueryObject",
        &[h, class as u64, at, 4096, &raw mut got as u64],
    );
    if status as u32 != 0 {
        return status;
    }
    let units = rd32(at) & 0xffff;
    let need = 8 + units + 2;
    if returned != 0 {
        wr32(returned, need);
    }
    if len < need {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let text = rd64(at + 8);
    wr32(out, units | (units + 2) << 16);
    wr32(out + 4, (out + 8) as u32);
    // SAFETY: the string is in winrun's buffer; the program's holds
    // `need` bytes.
    unsafe {
        if text != 0 {
            core::ptr::copy_nonoverlapping(
                text as usize as *const u8,
                (out + 8) as usize as *mut u8,
                units as usize,
            );
        }
        ((out + 8 + units as u64) as usize as *mut u16).write_unaligned(0);
    }
    0
}

// ---- USER32, SHELL32, ole32 and WINHTTP adapters -----------------------------

fn msg_wait_for_multiple_objects_ex(a: *const u32) -> u64 {
    let (n, list) = (arg(a, 0).min(64), arg(a, 1) as u64);
    let mut handles: Vec<u64> = (0..n as u64).map(|i| handle64(rd32(list + 4 * i))).collect();
    call_export(
        "user32.dll",
        "MsgWaitForMultipleObjectsEx",
        &[n as u64, addr(&mut handles), arg(a, 2) as u64, arg(a, 3) as u64, arg(a, 4) as u64],
    )
}

/// winrun's array holds 8-byte pointers; it is rewritten in place as
/// 4-byte ones (the block is below 4 GiB and `LocalFree` frees it whole).
fn command_line_to_argv_w(a: *const u32) -> u64 {
    let mut n = 0i32;
    let block =
        call_export("shell32.dll", "CommandLineToArgvW", &[arg(a, 0) as u64, &raw mut n as u64]);
    if block == 0 {
        return 0;
    }
    for i in 0..=n.max(0) as u64 {
        let p = rd64(block + 8 * i);
        wr32(block + 4 * i, p as u32);
    }
    if arg(a, 1) != 0 {
        wr32(arg(a, 1) as u64, n as u32);
    }
    block
}

/// `SHELLEXECUTEINFOW`: 60 bytes for a 32-bit program, 112 for winrun;
/// `hInstApp` and `hProcess` come back.
fn shell_execute_ex_w(a: *const u32) -> u64 {
    let info = arg(a, 0) as u64;
    if info == 0 {
        return call_export("shell32.dll", "ShellExecuteExW", &[0]);
    }
    let mut w = [0u64; 14];
    let at = addr(&mut w);
    wr32(at, 112);
    wr32(at + 4, rd32(info + 4)); // fMask
    for (i, k) in [2usize, 3, 4, 5, 6].into_iter().enumerate() {
        // hwnd, lpVerb, lpFile, lpParameters, lpDirectory
        let v = rd32(info + 8 + 4 * i as u64);
        w[k - 1] = if i == 0 { handle64(v) } else { v as u64 };
    }
    w[6] = rd32(info + 28) as u64; // nShow
    for (i, k) in (9..13).enumerate() {
        // lpIDList, lpClass, hkeyClass, dwHotKey
        let v = rd32(info + 36 + 4 * i as u64);
        w[k - 1] = if k == 11 { handle64(v) } else { v as u64 };
    }
    w[12] = handle64(rd32(info + 52)); // hIcon / hMonitor
    let ok = call_export("shell32.dll", "ShellExecuteExW", &[at]);
    wr32(info + 32, w[7] as u32); // hInstApp
    wr32(info + 56, w[13] as u32); // hProcess
    ok
}

const REGDB_E_CLASSNOTREG: u64 = 0x8004_0154;
const E_NOTIMPL: u64 = 0x8000_4001;

fn guid_text(at: u64) -> alloc::string::String {
    let b = |i: u64| {
        // SAFETY: the program's GUID, 16 bytes.
        unsafe { ((at + i) as usize as *const u8).read() }
    };
    alloc::format!(
        "{:08x}-{:04x}-{:04x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        rd32(at),
        rd32(at + 4) & 0xffff,
        rd32(at + 6) & 0xffff,
        b(8),
        b(9),
        b(10),
        b(11),
        b(12),
        b(13),
        b(14),
        b(15)
    )
}

fn co_create_instance(a: *const u32) -> u64 {
    let clsid = arg(a, 0) as u64;
    if clsid != 0 {
        let p = crate::process::get();
        libfoddi::println!(
            "winrun: {}: no 32-bit COM class {{{}}} yet (CoCreateInstance)",
            p.name,
            guid_text(clsid)
        );
    }
    if arg(a, 4) != 0 {
        wr32(arg(a, 4) as u64, 0);
    }
    REGDB_E_CLASSNOTREG
}

fn co_register_class_object(a: *const u32) -> u64 {
    if arg(a, 4) != 0 {
        wr32(arg(a, 4) as u64, 0);
    }
    E_NOTIMPL
}

/// The accept types are an array of 4-byte pointers; winrun's requests
/// accept any type, so they are left out.
fn win_http_open_request(a: *const u32) -> u64 {
    let v: Vec<u64> = (0..7)
        .map(|i| match i {
            0 => handle64(arg(a, 0)),
            5 => 0,
            _ => arg(a, i) as u64,
        })
        .collect();
    call_export("winhttp.dll", "WinHttpOpenRequest", &v) as u32 as u64
}
