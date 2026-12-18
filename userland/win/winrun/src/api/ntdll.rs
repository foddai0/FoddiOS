//! NTDLL.dll beyond exceptions (`seh.rs`): the native functions programs
//! and runtimes call directly. Written from Microsoft's documentation of
//! the native API (winternl.h, the WDK's `Rtl*` and `Zw*` pages).
//! Functions Microsoft does not document (`RtlGetNtVersionNumbers`) follow
//! the behaviour programs rely on, as described in public write-ups; no
//! other implementation's source was used.
//!
//! Status codes are NTSTATUS values: 0 for success, 0xC... for errors.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::kernel32::{GetSystemInfo, HeapAlloc, HeapFree, HeapReAlloc, HeapSize};
use super::{exports, version};
use crate::files::{self, Object};
use crate::process::{self, CURRENT_PROCESS};
use alloc::string::String;
use alloc::vec::Vec;

type NTSTATUS = u32;
type BOOLEAN = u8;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003;
const STATUS_INFO_LENGTH_MISMATCH: NTSTATUS = 0xC000_0004;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000D;
const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023;
const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005;
const STATUS_PORT_NOT_SET: NTSTATUS = 0xC000_0353;

exports! {
    NtClose, NtQueryInformationProcess, NtQueryObject, NtQuerySystemInformation,
    RtlAllocateHeap, RtlAnsiStringToUnicodeString, RtlCompareMemory, RtlCompareUnicodeString,
    RtlCopyMemory, RtlCopyUnicodeString, RtlCreateHeap, RtlDestroyHeap, RtlEqualUnicodeString,
    RtlFillMemory, RtlFreeAnsiString, RtlFreeHeap, RtlFreeUnicodeString, RtlGetCurrentPeb,
    RtlGetLastWin32Error, RtlGetNtVersionNumbers, RtlGetVersion, RtlInitAnsiString,
    RtlInitString, RtlInitUnicodeString, RtlMoveMemory, RtlMultiByteToUnicodeN,
    RtlNtStatusToDosError, RtlReAllocateHeap, RtlSetLastWin32Error, RtlSizeHeap,
    RtlUnicodeStringToAnsiString, RtlUnicodeToMultiByteN, RtlUpcaseUnicodeChar, RtlZeroMemory,
    ZwClose, ZwQueryInformationProcess, ZwQueryObject, ZwQuerySystemInformation,
}

/// What `kernel32` forwards here (`RtlZeroMemory` and friends).
pub fn kernel32_lookup(name: &[u8]) -> Option<usize> {
    match name {
        b"RtlZeroMemory" | b"RtlFillMemory" | b"RtlMoveMemory" | b"RtlCopyMemory"
        | b"RtlCompareMemory" => lookup(name),
        _ => None,
    }
}

// ---- Versions -----------------------------------------------------------------

/// The real version, whatever the program's manifest says.
extern "win64" fn RtlGetVersion(info: *mut u8) -> NTSTATUS {
    let real = (version::MAJOR, version::MINOR, version::BUILD);
    if version::fill_version_info(info, real, true) {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_PARAMETER
    }
}

extern "win64" fn RtlGetNtVersionNumbers(major: *mut u32, minor: *mut u32, build: *mut u32) {
    let put = |p: *mut u32, v: u32| {
        if !p.is_null() {
            // SAFETY: the program passed a pointer to a DWORD.
            unsafe { p.write_unaligned(v) };
        }
    };
    put(major, version::MAJOR);
    put(minor, version::MINOR);
    // The high bits mark a free (release) build.
    put(build, version::BUILD | 0xF000_0000);
}

// ---- Errors ---------------------------------------------------------------------

/// The Win32 error for an NTSTATUS, from the documented mapping of the
/// common codes; others give `ERROR_MR_MID_NOT_FOUND` as on Windows.
extern "win64" fn RtlNtStatusToDosError(status: NTSTATUS) -> u32 {
    match status {
        0 => 0,
        0x0000_0102 => 258,  // STATUS_TIMEOUT: WAIT_TIMEOUT
        0x0000_0103 => 997,  // STATUS_PENDING: ERROR_IO_PENDING
        0x8000_0005 => 234,  // STATUS_BUFFER_OVERFLOW: ERROR_MORE_DATA
        0x8000_001A => 259,  // STATUS_NO_MORE_ENTRIES: ERROR_NO_MORE_ITEMS
        0xC000_0001 => 31,   // STATUS_UNSUCCESSFUL: ERROR_GEN_FAILURE
        0xC000_0002 => 1,    // STATUS_NOT_IMPLEMENTED: ERROR_INVALID_FUNCTION
        0xC000_0003 => 87,   // STATUS_INVALID_INFO_CLASS: ERROR_INVALID_PARAMETER
        0xC000_0004 => 24,   // STATUS_INFO_LENGTH_MISMATCH: ERROR_BAD_LENGTH
        0xC000_0005 => 998,  // STATUS_ACCESS_VIOLATION: ERROR_NOACCESS
        0xC000_0008 => 6,    // STATUS_INVALID_HANDLE
        0xC000_000D => 87,   // STATUS_INVALID_PARAMETER
        0xC000_000F => 2,    // STATUS_NO_SUCH_FILE: ERROR_FILE_NOT_FOUND
        0xC000_0011 => 38,   // STATUS_END_OF_FILE: ERROR_HANDLE_EOF
        0xC000_0017 => 8,    // STATUS_NO_MEMORY: ERROR_NOT_ENOUGH_MEMORY
        0xC000_0022 => 5,    // STATUS_ACCESS_DENIED
        0xC000_0023 => 122,  // STATUS_BUFFER_TOO_SMALL: ERROR_INSUFFICIENT_BUFFER
        0xC000_0024 => 6,    // STATUS_OBJECT_TYPE_MISMATCH: ERROR_INVALID_HANDLE
        0xC000_0033 => 123,  // STATUS_OBJECT_NAME_INVALID: ERROR_INVALID_NAME
        0xC000_0034 => 2,    // STATUS_OBJECT_NAME_NOT_FOUND: ERROR_FILE_NOT_FOUND
        0xC000_0035 => 183,  // STATUS_OBJECT_NAME_COLLISION: ERROR_ALREADY_EXISTS
        0xC000_003A => 3,    // STATUS_OBJECT_PATH_NOT_FOUND: ERROR_PATH_NOT_FOUND
        0xC000_0043 => 32,   // STATUS_SHARING_VIOLATION
        0xC000_0054 => 33,   // STATUS_FILE_LOCK_CONFLICT: ERROR_LOCK_VIOLATION
        0xC000_007F => 112,  // STATUS_DISK_FULL
        0xC000_009A => 1450, // STATUS_INSUFFICIENT_RESOURCES: ERROR_NO_SYSTEM_RESOURCES
        0xC000_00BA => 5,    // STATUS_FILE_IS_A_DIRECTORY: ERROR_ACCESS_DENIED
        0xC000_00BB => 50,   // STATUS_NOT_SUPPORTED
        0xC000_0101 => 145,  // STATUS_DIRECTORY_NOT_EMPTY: ERROR_DIR_NOT_EMPTY
        0xC000_0103 => 267,  // STATUS_NOT_A_DIRECTORY: ERROR_DIRECTORY
        0xC000_0120 => 995,  // STATUS_CANCELLED: ERROR_OPERATION_ABORTED
        0xC000_0135 => 126,  // STATUS_DLL_NOT_FOUND: ERROR_MOD_NOT_FOUND
        0xC000_0139 => 127,  // STATUS_ENTRYPOINT_NOT_FOUND: ERROR_PROC_NOT_FOUND
        0xC000_0353 => 87,   // STATUS_PORT_NOT_SET
        _ => 317,            // ERROR_MR_MID_NOT_FOUND
    }
}

extern "win64" fn RtlGetLastWin32Error() -> u32 {
    process::last_error()
}

extern "win64" fn RtlSetLastWin32Error(code: u32) {
    process::set_last_error(code)
}

// ---- Memory -------------------------------------------------------------------

extern "win64" fn RtlZeroMemory(dst: *mut u8, len: usize) {
    // SAFETY: the program passed `len` writable bytes.
    unsafe { core::ptr::write_bytes(dst, 0, len) };
}

extern "win64" fn RtlFillMemory(dst: *mut u8, len: usize, fill: u8) {
    // SAFETY: the program passed `len` writable bytes.
    unsafe { core::ptr::write_bytes(dst, fill, len) };
}

extern "win64" fn RtlMoveMemory(dst: *mut u8, src: *const u8, len: usize) {
    // SAFETY: the program passed `len` bytes at each; they may overlap.
    unsafe { core::ptr::copy(src, dst, len) };
}

extern "win64" fn RtlCopyMemory(dst: *mut u8, src: *const u8, len: usize) {
    RtlMoveMemory(dst, src, len)
}

/// How many bytes from the start are equal.
extern "win64" fn RtlCompareMemory(a: *const u8, b: *const u8, len: usize) -> usize {
    // SAFETY: the program passed `len` readable bytes at each.
    let (x, y) =
        unsafe { (core::slice::from_raw_parts(a, len), core::slice::from_raw_parts(b, len)) };
    x.iter().zip(y).take_while(|(p, q)| p == q).count()
}

/// One heap serves every heap handle, as in kernel32.
extern "win64" fn RtlCreateHeap(
    _flags: u32,
    _base: u64,
    _reserve: usize,
    _commit: usize,
    _lock: u64,
    _params: u64,
) -> u64 {
    super::kernel32::GetProcessHeap()
}

extern "win64" fn RtlDestroyHeap(_heap: u64) -> u64 {
    0
}

extern "win64" fn RtlAllocateHeap(heap: u64, flags: u32, size: usize) -> *mut u8 {
    HeapAlloc(heap, flags, size)
}

extern "win64" fn RtlFreeHeap(heap: u64, flags: u32, mem: *mut u8) -> BOOLEAN {
    HeapFree(heap, flags, mem) as BOOLEAN
}

extern "win64" fn RtlReAllocateHeap(heap: u64, flags: u32, mem: *mut u8, size: usize) -> *mut u8 {
    HeapReAlloc(heap, flags, mem, size)
}

extern "win64" fn RtlSizeHeap(heap: u64, flags: u32, mem: *mut u8) -> usize {
    HeapSize(heap, flags, mem)
}

extern "win64" fn RtlGetCurrentPeb() -> u64 {
    crate::layout::PEB
}

// ---- Counted strings ------------------------------------------------------------
//
// UNICODE_STRING and ANSI_STRING: Length and MaximumLength in bytes (u16
// each), then the buffer pointer at offset 8. ANSI strings are UTF-8, as
// everywhere in winrun.

/// (length in bytes, maximum length, buffer) of a counted string.
fn counted(s: *const u8) -> (usize, usize, u64) {
    // SAFETY: the program passed a UNICODE_STRING or ANSI_STRING.
    unsafe {
        (
            (s as *const u16).read_unaligned() as usize,
            (s.add(2) as *const u16).read_unaligned() as usize,
            (s.add(8) as *const u64).read_unaligned(),
        )
    }
}

fn set_counted(s: *mut u8, len: usize, max: usize, buffer: u64) {
    // SAFETY: as above, writable.
    unsafe {
        (s as *mut u16).write_unaligned(len as u16);
        (s.add(2) as *mut u16).write_unaligned(max as u16);
        (s.add(8) as *mut u64).write_unaligned(buffer);
    }
}

fn units_of(s: *const u8) -> Vec<u16> {
    let (len, _, buffer) = counted(s);
    if buffer == 0 {
        return Vec::new();
    }
    // SAFETY: the string's buffer holds `len` bytes.
    unsafe { core::slice::from_raw_parts(buffer as *const u16, len / 2) }.to_vec()
}

fn bytes_of(s: *const u8) -> Vec<u8> {
    let (len, _, buffer) = counted(s);
    if buffer == 0 {
        return Vec::new();
    }
    // SAFETY: the string's buffer holds `len` bytes.
    unsafe { core::slice::from_raw_parts(buffer as *const u8, len) }.to_vec()
}

extern "win64" fn RtlInitUnicodeString(dst: *mut u8, src: *const u16) {
    if src.is_null() {
        set_counted(dst, 0, 0, 0);
        return;
    }
    // SAFETY: the program passed a NUL-terminated string.
    let n = unsafe { super::wstr(src) }.len() * 2;
    set_counted(dst, n.min(0xfffc), (n + 2).min(0xfffe), src as u64);
}

extern "win64" fn RtlInitAnsiString(dst: *mut u8, src: *const u8) {
    if src.is_null() {
        set_counted(dst, 0, 0, 0);
        return;
    }
    // SAFETY: the program passed a NUL-terminated string.
    let n = unsafe { super::cstr(src) }.len();
    set_counted(dst, n.min(0xfffe), (n + 1).min(0xffff), src as u64);
}

extern "win64" fn RtlInitString(dst: *mut u8, src: *const u8) {
    RtlInitAnsiString(dst, src)
}

/// Copies `data` (with a NUL of `nul` bytes) into `dst`'s buffer, or a new
/// one from the heap when `allocate`.
fn store_counted(dst: *mut u8, data: &[u8], nul: usize, allocate: bool) -> NTSTATUS {
    if data.len() > 0xffff - nul {
        return STATUS_INVALID_PARAMETER;
    }
    let (buffer, max) = if allocate {
        let p = HeapAlloc(0, 0, data.len() + nul);
        if p.is_null() {
            return STATUS_NO_MEMORY;
        }
        (p as u64, data.len() + nul)
    } else {
        let (_, max, buffer) = counted(dst);
        if data.len() > max {
            return STATUS_BUFFER_OVERFLOW;
        }
        (buffer, max)
    };
    // SAFETY: the buffer holds `max` bytes, at least the data (and the
    // NUL when it fits).
    unsafe {
        core::ptr::copy_nonoverlapping(data.as_ptr(), buffer as *mut u8, data.len());
        if data.len() + nul <= max {
            core::ptr::write_bytes((buffer as *mut u8).add(data.len()), 0, nul);
        }
    }
    set_counted(dst, data.len(), max, buffer);
    STATUS_SUCCESS
}

extern "win64" fn RtlAnsiStringToUnicodeString(
    dst: *mut u8,
    src: *const u8,
    allocate: BOOLEAN,
) -> NTSTATUS {
    let text = String::from_utf8_lossy(&bytes_of(src)).into_owned();
    let bytes: Vec<u8> = text.encode_utf16().flat_map(u16::to_le_bytes).collect();
    store_counted(dst, &bytes, 2, allocate != 0)
}

extern "win64" fn RtlUnicodeStringToAnsiString(
    dst: *mut u8,
    src: *const u8,
    allocate: BOOLEAN,
) -> NTSTATUS {
    let text = String::from_utf16_lossy(&units_of(src));
    store_counted(dst, text.as_bytes(), 1, allocate != 0)
}

fn free_counted(s: *mut u8) {
    let (_, _, buffer) = counted(s);
    if buffer != 0 {
        HeapFree(0, 0, buffer as *mut u8);
    }
    set_counted(s, 0, 0, 0);
}

extern "win64" fn RtlFreeUnicodeString(s: *mut u8) {
    free_counted(s)
}

extern "win64" fn RtlFreeAnsiString(s: *mut u8) {
    free_counted(s)
}

/// Copies as much of `src` as fits into `dst`'s buffer.
extern "win64" fn RtlCopyUnicodeString(dst: *mut u8, src: *const u8) {
    let (_, max, buffer) = counted(dst);
    if src.is_null() {
        set_counted(dst, 0, max, buffer);
        return;
    }
    let units = units_of(src);
    let n = (units.len() * 2).min(max) & !1;
    // SAFETY: the destination buffer holds `max` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr() as *const u8, buffer as *mut u8, n);
        if n + 2 <= max {
            (buffer as *mut u16).add(n / 2).write_unaligned(0);
        }
    }
    set_counted(dst, n, max, buffer);
}

pub(super) fn upcase(c: u16) -> u16 {
    char::from_u32(c as u32)
        .and_then(|ch| {
            let mut up = ch.to_uppercase();
            let first = up.next()?;
            // Characters whose upper case is longer stay as they are.
            (up.next().is_none() && (first as u32) < 0x1_0000).then_some(first as u32 as u16)
        })
        .unwrap_or(c)
}

extern "win64" fn RtlUpcaseUnicodeChar(c: u16) -> u16 {
    upcase(c)
}

extern "win64" fn RtlCompareUnicodeString(a: *const u8, b: *const u8, ignore_case: BOOLEAN) -> i32 {
    let (x, y) = (units_of(a), units_of(b));
    for (p, q) in x.iter().zip(&y) {
        let (p, q) = if ignore_case != 0 { (upcase(*p), upcase(*q)) } else { (*p, *q) };
        if p != q {
            return p as i32 - q as i32;
        }
    }
    x.len() as i32 - y.len() as i32
}

extern "win64" fn RtlEqualUnicodeString(
    a: *const u8,
    b: *const u8,
    ignore_case: BOOLEAN,
) -> BOOLEAN {
    (RtlCompareUnicodeString(a, b, ignore_case) == 0) as BOOLEAN
}

extern "win64" fn RtlMultiByteToUnicodeN(
    out: *mut u16,
    max_bytes: u32,
    written: *mut u32,
    src: *const u8,
    src_bytes: u32,
) -> NTSTATUS {
    // SAFETY: the program passed `src_bytes` bytes.
    let text =
        String::from_utf8_lossy(unsafe { core::slice::from_raw_parts(src, src_bytes as usize) });
    let units: Vec<u16> = text.encode_utf16().collect();
    let n = units.len().min(max_bytes as usize / 2);
    // SAFETY: the output holds `max_bytes` bytes.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), out, n) };
    super::kernel32::store(written, (n * 2) as u32);
    STATUS_SUCCESS
}

extern "win64" fn RtlUnicodeToMultiByteN(
    out: *mut u8,
    max_bytes: u32,
    written: *mut u32,
    src: *const u16,
    src_bytes: u32,
) -> NTSTATUS {
    // SAFETY: the program passed `src_bytes` bytes of UTF-16.
    let units = unsafe { core::slice::from_raw_parts(src, src_bytes as usize / 2) };
    let text = String::from_utf16_lossy(units);
    let n = text.len().min(max_bytes as usize);
    // SAFETY: the output holds `max_bytes` bytes.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), out, n) };
    super::kernel32::store(written, n as u32);
    STATUS_SUCCESS
}

// ---- Handles and queries ---------------------------------------------------------

extern "win64" fn NtClose(handle: u64) -> NTSTATUS {
    if super::fileapi::CloseHandle(handle) != 0 { STATUS_SUCCESS } else { STATUS_INVALID_HANDLE }
}

extern "win64" fn ZwClose(handle: u64) -> NTSTATUS {
    NtClose(handle)
}

/// Writes `data` for a query: the size needed goes to `ret` either way.
fn answer(data: &[u8], out: *mut u8, len: u32, ret: *mut u32) -> NTSTATUS {
    super::kernel32::store(ret, data.len() as u32);
    if out.is_null() || (len as usize) < data.len() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    // SAFETY: the program passed `len` bytes, at least the answer's size.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    STATUS_SUCCESS
}

const PROCESS_BASIC_INFORMATION: u32 = 0;
const PROCESS_DEBUG_PORT: u32 = 7;
const PROCESS_WOW64_INFORMATION: u32 = 26;
const PROCESS_IMAGE_FILE_NAME: u32 = 27;
const PROCESS_DEBUG_OBJECT_HANDLE: u32 = 30;
const PROCESS_DEBUG_FLAGS: u32 = 31;

/// For this process only (`GetCurrentProcess()` or its id's handle).
extern "win64" fn NtQueryInformationProcess(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    if handle != CURRENT_PROCESS {
        return STATUS_INVALID_HANDLE;
    }
    let pid = libfoddi::syscall::getpid() as u64;
    match class {
        PROCESS_BASIC_INFORMATION => {
            let mut b = [0u8; 48];
            // ExitStatus STATUS_PENDING while it runs.
            b[0..4].copy_from_slice(&0x103u32.to_le_bytes());
            b[8..16].copy_from_slice(&crate::layout::PEB.to_le_bytes());
            b[16..24].copy_from_slice(&1u64.to_le_bytes());
            b[24..28].copy_from_slice(&8u32.to_le_bytes()); // normal priority
            b[32..40].copy_from_slice(&pid.to_le_bytes());
            answer(&b, out, len, ret)
        }
        // No debugger: port 0, no debug object, debug flags 1 ("no
        // debug inherit" set, as for a process nobody debugs).
        PROCESS_DEBUG_PORT | PROCESS_WOW64_INFORMATION => {
            answer(&0u64.to_le_bytes(), out, len, ret)
        }
        PROCESS_DEBUG_OBJECT_HANDLE => {
            let s = answer(&0u64.to_le_bytes(), out, len, ret);
            if s == STATUS_SUCCESS { STATUS_PORT_NOT_SET } else { s }
        }
        PROCESS_DEBUG_FLAGS => answer(&1u32.to_le_bytes(), out, len, ret),
        PROCESS_IMAGE_FILE_NAME => {
            // A UNICODE_STRING followed by its characters: the NT path.
            let path = alloc::format!("\\Device\\HarddiskVolume1{}", &process::get().path[2..]);
            let units: Vec<u16> = path.encode_utf16().chain(Some(0)).collect();
            let need = 16 + units.len() * 2;
            super::kernel32::store(ret, need as u32);
            if out.is_null() || (len as usize) < need {
                return STATUS_INFO_LENGTH_MISMATCH;
            }
            let text = out as u64 + 16;
            set_counted(out, (units.len() - 1) * 2, units.len() * 2, text);
            // SAFETY: the program's buffer holds `need` bytes.
            unsafe {
                core::ptr::copy_nonoverlapping(units.as_ptr(), text as *mut u16, units.len())
            };
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

extern "win64" fn ZwQueryInformationProcess(
    h: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    NtQueryInformationProcess(h, class, out, len, ret)
}

const SYSTEM_BASIC_INFORMATION: u32 = 0;
const SYSTEM_PROCESSOR_INFORMATION: u32 = 1;
const SYSTEM_TIME_OF_DAY_INFORMATION: u32 = 3;

extern "win64" fn NtQuerySystemInformation(
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    let mut si = [0u8; 48];
    GetSystemInfo(si.as_mut_ptr());
    let field = |at: usize| u32::from_le_bytes(si[at..at + 4].try_into().unwrap());
    let info = libfoddi::system::info();
    match class {
        SYSTEM_BASIC_INFORMATION => {
            let mut b = [0u8; 64];
            let page = field(4) as u64;
            b[4..8].copy_from_slice(&156_250u32.to_le_bytes()); // 15.625 ms in 100 ns
            b[8..12].copy_from_slice(&(page as u32).to_le_bytes());
            b[12..16].copy_from_slice(&((info.total_ram / page) as u32).to_le_bytes());
            b[16..20].copy_from_slice(&1u32.to_le_bytes());
            b[20..24].copy_from_slice(&((info.total_ram / page) as u32).to_le_bytes());
            b[24..28].copy_from_slice(&field(40).to_le_bytes());
            b[32..48].copy_from_slice(&si[8..24]);
            b[48..56].copy_from_slice(&si[24..32]);
            b[56] = field(32) as u8;
            answer(&b, out, len, ret)
        }
        SYSTEM_PROCESSOR_INFORMATION => {
            // Architecture, level, revision, maximum processors, feature bits.
            let mut b = [0u8; 12];
            b[0..2].copy_from_slice(&9u16.to_le_bytes());
            b[2..4].copy_from_slice(&6u16.to_le_bytes());
            b[6..8].copy_from_slice(&(field(32) as u16).to_le_bytes());
            answer(&b, out, len, ret)
        }
        SYSTEM_TIME_OF_DAY_INFORMATION => {
            const EPOCH_1601: u64 = 116_444_736_000_000_000;
            let now = EPOCH_1601 + libfoddi::syscall::time_now_ms() * 10_000;
            let boot = now.saturating_sub(info.uptime_us * 10);
            let mut b = [0u8; 48];
            b[0..8].copy_from_slice(&boot.to_le_bytes());
            b[8..16].copy_from_slice(&now.to_le_bytes());
            answer(&b, out, len, ret)
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

extern "win64" fn ZwQuerySystemInformation(
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    NtQuerySystemInformation(class, out, len, ret)
}

const OBJECT_BASIC_INFORMATION: u32 = 0;
const OBJECT_TYPE_INFORMATION: u32 = 2;

/// The NT type name of what a handle holds.
fn type_name(handle: u64) -> Option<&'static str> {
    if handle == CURRENT_PROCESS {
        return Some("Process");
    }
    if handle == process::CURRENT_THREAD {
        return Some("Thread");
    }
    if matches!(handle, process::STDIN | process::STDOUT | process::STDERR) {
        return Some("File");
    }
    Some(match files::get(handle)? {
        Object::File(_) | Object::Pipe(_) => "File",
        Object::Search(_) => "File",
        Object::Key(_) => "Key",
        Object::Mapping(_) => "Section",
        Object::Waitable(w) => match *w.kind() {
            crate::sync::Kind::Event { .. } => "Event",
            crate::sync::Kind::Mutex { .. } => "Mutant",
            crate::sync::Kind::Semaphore { .. } => "Semaphore",
            crate::sync::Kind::Thread { .. } => "Thread",
            crate::sync::Kind::Process { .. } => "Process",
            crate::sync::Kind::Named { kind, .. } => match kind {
                libfoddi::winobj::KIND_EVENT => "Event",
                libfoddi::winobj::KIND_MUTEX => "Mutant",
                _ => "Semaphore",
            },
        },
    })
}

extern "win64" fn NtQueryObject(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    let Some(name) = type_name(handle) else { return STATUS_INVALID_HANDLE };
    match class {
        OBJECT_BASIC_INFORMATION => {
            // Attributes, granted access (all), handle count 1, pointer count 1.
            let mut b = [0u8; 56];
            b[4..8].copy_from_slice(&0x001F_0FFFu32.to_le_bytes());
            b[8..12].copy_from_slice(&1u32.to_le_bytes());
            b[12..16].copy_from_slice(&1u32.to_le_bytes());
            answer(&b, out, len, ret)
        }
        OBJECT_TYPE_INFORMATION => {
            // OBJECT_TYPE_INFORMATION starts with the type's name; the
            // counters after it stay 0. The characters follow the
            // structure (104 bytes).
            let units: Vec<u16> = name.encode_utf16().chain(Some(0)).collect();
            let need = 104 + units.len() * 2;
            super::kernel32::store(ret, need as u32);
            if out.is_null() || (len as usize) < need {
                return if len < 104 {
                    STATUS_INFO_LENGTH_MISMATCH
                } else {
                    STATUS_BUFFER_TOO_SMALL
                };
            }
            // SAFETY: the program's buffer holds `need` bytes.
            unsafe { core::ptr::write_bytes(out, 0, 104) };
            let text = out as u64 + 104;
            set_counted(out, (units.len() - 1) * 2, units.len() * 2, text);
            // SAFETY: as above.
            unsafe {
                core::ptr::copy_nonoverlapping(units.as_ptr(), text as *mut u16, units.len())
            };
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

extern "win64" fn ZwQueryObject(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    NtQueryObject(handle, class, out, len, ret)
}
