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
    RtlAddGrowableFunctionTable, RtlDeleteGrowableFunctionTable, RtlGrowFunctionTable,
    NtClose, NtCreateSection, NtDuplicateObject, NtMapViewOfSection, NtOpenProcessToken,
    NtOpenProcessTokenEx, NtOpenThreadToken, NtOpenThreadTokenEx, NtQueryInformationProcess,
    NtQueryInformationToken, NtSetInformationToken, ZwOpenProcessToken, ZwOpenProcessTokenEx,
    ZwOpenThreadToken, ZwOpenThreadTokenEx, ZwQueryInformationToken, ZwSetInformationToken,
    NtQueryInformationThread, NtQueryObject, NtQueryVolumeInformationFile, NtWriteFile, NtQuerySection, NtQuerySystemInformation, NtUnmapViewOfSection,
    RtlAllocateHeap, RtlAnsiStringToUnicodeString, RtlCompareMemory, RtlCompareUnicodeString,
    RtlCopyMemory, RtlCopyUnicodeString, RtlCreateHeap, RtlDestroyHeap, RtlEqualUnicodeString,
    RtlFillMemory, RtlFreeAnsiString, RtlFreeHeap, RtlFreeUnicodeString, RtlGetCurrentPeb,
    RtlGetLastWin32Error, RtlGetNtVersionNumbers, RtlGetVersion, RtlInitAnsiString,
    RtlInitString, RtlInitUnicodeString, RtlMoveMemory, RtlMultiByteToUnicodeN,
    RtlNtStatusToDosError, RtlReAllocateHeap, RtlSetLastWin32Error, RtlSizeHeap,
    RtlUnicodeStringToAnsiString, RtlUnicodeToMultiByteN, RtlUpcaseUnicodeChar, RtlZeroMemory,
    ZwClose, ZwCreateSection, ZwDuplicateObject, ZwMapViewOfSection, ZwQueryInformationProcess,
    ZwQueryInformationThread, ZwQueryObject, ZwQuerySystemInformation, ZwUnmapViewOfSection,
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

// ---- Processes ---------------------------------------------------------------------

const PROCESS_BASIC_INFORMATION: u32 = 0;
const PROCESS_IO_COUNTERS: u32 = 2;
const PROCESS_VM_COUNTERS: u32 = 3;
const PROCESS_TIMES: u32 = 4;
const PROCESS_DEBUG_PORT: u32 = 7;
const PROCESS_HANDLE_COUNT: u32 = 20;
const PROCESS_SESSION_INFORMATION: u32 = 24;
const PROCESS_WOW64_INFORMATION: u32 = 26;
const PROCESS_IMAGE_FILE_NAME: u32 = 27;
const PROCESS_BREAK_ON_TERMINATION: u32 = 29;
const PROCESS_DEBUG_OBJECT_HANDLE: u32 = 30;
const PROCESS_DEBUG_FLAGS: u32 = 31;
const PROCESS_IO_PRIORITY: u32 = 33;
const PROCESS_COOKIE: u32 = 36;
const PROCESS_IMAGE_FILE_NAME_WIN32: u32 = 43;
const PROCESS_SUBSYSTEM_INFORMATION: u32 = 75;

const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022;
/// The exit status of a process or thread that still runs.
const STILL_RUNNING: u32 = 0x103;
/// The session of the signed-in user (session 0 is for services).
const SESSION_ID: u32 = 1;
/// 100 ns intervals from 1601 to 1970.
const EPOCH_1601: u64 = 116_444_736_000_000_000;

/// The FILETIME of `uptime_ms` milliseconds after the boot.
fn filetime_at(uptime_ms: u64) -> u64 {
    let now_ms = libfoddi::syscall::time_now_ms();
    let up = libfoddi::syscall::uptime_ms();
    EPOCH_1601 + now_ms.saturating_sub(up.saturating_sub(uptime_ms)) * 10_000
}

/// When this process was created, as a FILETIME.
fn created() -> u64 {
    filetime_at(process::STARTED_MS.load(core::sync::atomic::Ordering::Relaxed))
}

/// A UNICODE_STRING followed by its characters, as the `Name`-type
/// classes return: `need` is the size; the structure holds `head` bytes.
fn answer_string(text: &str, head: usize, out: *mut u8, len: u32, ret: *mut u32) -> NTSTATUS {
    let units: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    let need = head + units.len() * 2;
    super::kernel32::store(ret, need as u32);
    if out.is_null() || (len as usize) < need {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    // SAFETY: the program's buffer holds `need` bytes.
    unsafe { core::ptr::write_bytes(out, 0, head) };
    let chars = out as u64 + head as u64;
    let count = if text.is_empty() { 0 } else { (units.len() - 1) * 2 };
    set_counted(out, count, if text.is_empty() { 0 } else { units.len() * 2 }, chars);
    if text.is_empty() {
        set_counted(out, 0, 0, 0);
    }
    // SAFETY: as above.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), chars as *mut u16, units.len()) };
    STATUS_SUCCESS
}

/// The process a handle names: None for this one, Some((pid, exit
/// status)) for a child.
fn process_of(handle: u64) -> Result<Option<(u32, u32)>, NTSTATUS> {
    if handle == CURRENT_PROCESS {
        return Ok(None);
    }
    match files::get(handle) {
        Some(Object::Waitable(w)) => match *w.kind() {
            crate::sync::Kind::Process { pid, code, .. } => {
                Ok(Some((pid, code.unwrap_or(STILL_RUNNING))))
            }
            _ => Err(STATUS_OBJECT_TYPE_MISMATCH),
        },
        Some(_) => Err(STATUS_OBJECT_TYPE_MISMATCH),
        None => Err(STATUS_INVALID_HANDLE),
    }
}

const STATUS_OBJECT_TYPE_MISMATCH: NTSTATUS = 0xC000_0024;

/// The virtual memory counters: the image, the heap and the reserved
/// ranges are what this process holds.
fn vm_counters(extended: bool) -> Vec<u8> {
    let p = process::get();
    let used = p.image_size + p.virt.reserved();
    let mut b = alloc::vec![0u8; if extended { 96 } else { 88 }];
    // PeakVirtualSize, VirtualSize, PageFaultCount, PeakWorkingSetSize,
    // WorkingSetSize, four pool counts, PagefileUsage, PeakPagefileUsage
    // (and PrivateUsage).
    for at in [0usize, 8, 24, 32, 72, 80] {
        b[at..at + 8].copy_from_slice(&used.to_le_bytes());
    }
    if extended {
        b[88..96].copy_from_slice(&used.to_le_bytes());
    }
    b
}

/// This process, or basic facts about a child it started.
extern "win64" fn NtQueryInformationProcess(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    let child = match process_of(handle) {
        Ok(c) => c,
        Err(s) => return s,
    };
    let me = libfoddi::syscall::getpid() as u32;
    if let Some((pid, status)) = child {
        // Only the basic facts of another process are known here.
        if class != PROCESS_BASIC_INFORMATION {
            return STATUS_ACCESS_DENIED;
        }
        let mut b = [0u8; 48];
        b[0..4].copy_from_slice(&status.to_le_bytes());
        b[24..28].copy_from_slice(&8u32.to_le_bytes());
        b[32..40].copy_from_slice(&(pid as u64).to_le_bytes());
        b[40..48].copy_from_slice(&(me as u64).to_le_bytes());
        return answer(&b, out, len, ret);
    }
    match class {
        PROCESS_BASIC_INFORMATION => {
            let mut b = [0u8; 48];
            b[0..4].copy_from_slice(&STILL_RUNNING.to_le_bytes());
            b[8..16].copy_from_slice(&crate::layout::PEB.to_le_bytes());
            let cpus = libfoddi::system::info().cpus_online.clamp(1, 64);
            let mask = if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 };
            b[16..24].copy_from_slice(&mask.to_le_bytes());
            b[24..28].copy_from_slice(&8u32.to_le_bytes()); // normal priority
            b[32..40].copy_from_slice(&(me as u64).to_le_bytes());
            answer(&b, out, len, ret)
        }
        // Reads and writes are not counted: all six counters are 0.
        PROCESS_IO_COUNTERS => answer(&[0u8; 48], out, len, ret),
        PROCESS_VM_COUNTERS => {
            // VM_COUNTERS, or VM_COUNTERS_EX when the buffer has room.
            let b = vm_counters(len >= 96);
            answer(&b, out, len, ret)
        }
        PROCESS_TIMES => {
            // Creation time; not exited; processor time is not measured
            // per process, so kernel and user times are 0.
            let mut b = [0u8; 32];
            b[0..8].copy_from_slice(&created().to_le_bytes());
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
        PROCESS_HANDLE_COUNT => {
            let n = files::open_handles().len() as u32;
            answer(&n.to_le_bytes(), out, len, ret)
        }
        PROCESS_SESSION_INFORMATION => answer(&SESSION_ID.to_le_bytes(), out, len, ret),
        PROCESS_BREAK_ON_TERMINATION => answer(&0u32.to_le_bytes(), out, len, ret),
        // IoPriorityNormal.
        PROCESS_IO_PRIORITY => answer(&2u32.to_le_bytes(), out, len, ret),
        PROCESS_COOKIE => {
            // A value fixed for the process's life, never 0.
            static COOKIE: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
            let mut c = COOKIE.load(core::sync::atomic::Ordering::Relaxed);
            if c == 0 {
                let mut r = [0u8; 4];
                libfoddi::syscall::random(&mut r);
                c = u32::from_le_bytes(r) | 1;
                COOKIE.store(c, core::sync::atomic::Ordering::Relaxed);
            }
            answer(&c.to_le_bytes(), out, len, ret)
        }
        PROCESS_IMAGE_FILE_NAME => {
            // The NT path of the image.
            let path = alloc::format!("\\Device\\HarddiskVolume1{}", &process::get().path[2..]);
            answer_string(&path, 16, out, len, ret)
        }
        PROCESS_IMAGE_FILE_NAME_WIN32 => answer_string(&process::get().path, 16, out, len, ret),
        // SubsystemInformationTypeWin32.
        PROCESS_SUBSYSTEM_INFORMATION => answer(&0u32.to_le_bytes(), out, len, ret),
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

// ---- Threads -----------------------------------------------------------------------

const THREAD_BASIC_INFORMATION: u32 = 0;
const THREAD_TIMES: u32 = 1;
const THREAD_QUERY_SET_WIN32_START_ADDRESS: u32 = 9;
const THREAD_AM_I_LAST_THREAD: u32 = 12;
const THREAD_IS_IO_PENDING: u32 = 16;

/// A thread of this process: its id and exit status.
fn thread_of(handle: u64) -> Result<(u32, u32), NTSTATUS> {
    if handle == process::CURRENT_THREAD {
        return Ok((crate::threads::current_id(), STILL_RUNNING));
    }
    match files::get(handle) {
        Some(Object::Waitable(w)) => match *w.kind() {
            crate::sync::Kind::Thread { id, ended, code } => {
                Ok((id, if ended { code } else { STILL_RUNNING }))
            }
            _ => Err(STATUS_OBJECT_TYPE_MISMATCH),
        },
        Some(_) => Err(STATUS_OBJECT_TYPE_MISMATCH),
        None => Err(STATUS_INVALID_HANDLE),
    }
}

extern "win64" fn NtQueryInformationThread(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    let (id, status) = match thread_of(handle) {
        Ok(t) => t,
        Err(s) => return s,
    };
    let live = crate::threads::info(id);
    match class {
        THREAD_BASIC_INFORMATION => {
            let mut b = [0u8; 48];
            b[0..4].copy_from_slice(&status.to_le_bytes());
            b[8..16].copy_from_slice(&live.map_or(0, |(teb, _)| teb).to_le_bytes());
            b[16..24].copy_from_slice(&libfoddi::syscall::getpid().to_le_bytes());
            b[24..32].copy_from_slice(&(id as u64).to_le_bytes());
            let cpus = libfoddi::system::info().cpus_online.clamp(1, 64);
            let mask = if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 };
            b[32..40].copy_from_slice(&mask.to_le_bytes());
            b[40..44].copy_from_slice(&8u32.to_le_bytes());
            b[44..48].copy_from_slice(&8u32.to_le_bytes());
            answer(&b, out, len, ret)
        }
        THREAD_TIMES => {
            // Creation time (the process's, as threads do not record
            // theirs); processor time is not measured per thread.
            let mut b = [0u8; 32];
            b[0..8].copy_from_slice(&created().to_le_bytes());
            answer(&b, out, len, ret)
        }
        THREAD_QUERY_SET_WIN32_START_ADDRESS => {
            // The first thread starts at the program's entry point.
            let start = match live {
                Some((_, 0)) | None => process::get().entry,
                Some((_, start)) => start,
            };
            answer(&start.to_le_bytes(), out, len, ret)
        }
        THREAD_AM_I_LAST_THREAD => {
            let last = crate::threads::ids().len() <= 1;
            answer(&(last as u32).to_le_bytes(), out, len, ret)
        }
        THREAD_IS_IO_PENDING => answer(&0u32.to_le_bytes(), out, len, ret),
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

extern "win64" fn ZwQueryInformationThread(
    h: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    ret: *mut u32,
) -> NTSTATUS {
    NtQueryInformationThread(h, class, out, len, ret)
}

// ---- The system --------------------------------------------------------------------

const SYSTEM_BASIC_INFORMATION: u32 = 0;
const SYSTEM_PROCESSOR_INFORMATION: u32 = 1;
const SYSTEM_PERFORMANCE_INFORMATION: u32 = 2;
const SYSTEM_TIME_OF_DAY_INFORMATION: u32 = 3;
const SYSTEM_PROCESS_INFORMATION: u32 = 5;
const SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION: u32 = 8;
const SYSTEM_HANDLE_INFORMATION: u32 = 16;
const SYSTEM_KERNEL_DEBUGGER_INFORMATION: u32 = 35;
const SYSTEM_RANGE_START_INFORMATION: u32 = 50;
const SYSTEM_EMULATION_BASIC_INFORMATION: u32 = 62;
const SYSTEM_LOGICAL_PROCESSOR_INFORMATION: u32 = 73;
const SYSTEM_CODE_INTEGRITY_INFORMATION: u32 = 103;

/// The size of SYSTEM_PERFORMANCE_INFORMATION: four 64-bit counters and
/// 70 32-bit ones (312 bytes).
const PERFORMANCE_SIZE: usize = 32 + 70 * 4;

/// The SYSTEM_PROCESS_INFORMATION entry of this process (the only one a
/// Windows program sees: FoddiOS's own services are not Windows
/// processes), with a SYSTEM_THREADS entry for each of its threads and
/// the image name after them.
fn process_entry() -> Vec<u8> {
    let p = process::get();
    let ids = crate::threads::ids();
    let name: Vec<u16> = p.name.encode_utf16().chain(Some(0)).collect();
    let threads_at = 256;
    let name_at = threads_at + ids.len() * 80;
    let mut b = alloc::vec![0u8; name_at + name.len() * 2];
    let created = created();
    let pid = libfoddi::syscall::getpid();
    b[4..8].copy_from_slice(&(ids.len() as u32).to_le_bytes());
    b[32..40].copy_from_slice(&created.to_le_bytes());
    // The name's address is filled in by the caller, which knows where
    // the entry lands.
    b[56..58].copy_from_slice(&(((name.len() - 1) * 2) as u16).to_le_bytes());
    b[58..60].copy_from_slice(&((name.len() * 2) as u16).to_le_bytes());
    b[72..76].copy_from_slice(&8u32.to_le_bytes());
    b[80..88].copy_from_slice(&pid.to_le_bytes());
    b[96..100].copy_from_slice(&(files::open_handles().len() as u32).to_le_bytes());
    b[100..104].copy_from_slice(&SESSION_ID.to_le_bytes());
    b[112..200].copy_from_slice(&vm_counters(false));
    let used = p.image_size + p.virt.reserved();
    b[200..208].copy_from_slice(&used.to_le_bytes());
    for (i, id) in ids.iter().enumerate() {
        let t = threads_at + i * 80;
        b[t + 16..t + 24].copy_from_slice(&created.to_le_bytes());
        let start = match crate::threads::info(*id) {
            Some((_, 0)) | None => p.entry,
            Some((_, s)) => s,
        };
        b[t + 32..t + 40].copy_from_slice(&start.to_le_bytes());
        b[t + 40..t + 48].copy_from_slice(&pid.to_le_bytes());
        b[t + 48..t + 56].copy_from_slice(&(*id as u64).to_le_bytes());
        b[t + 56..t + 60].copy_from_slice(&8u32.to_le_bytes());
        b[t + 60..t + 64].copy_from_slice(&8u32.to_le_bytes());
        // StateWait, reason UserRequest: a thread the program sees from
        // another of its threads is waiting or about to.
        b[t + 68..t + 72].copy_from_slice(&5u32.to_le_bytes());
        b[t + 72..t + 76].copy_from_slice(&6u32.to_le_bytes());
    }
    for (i, u) in name.iter().enumerate() {
        b[name_at + 2 * i..name_at + 2 * i + 2].copy_from_slice(&u.to_le_bytes());
    }
    b
}

/// The object type index of each NT type name (`ObjectTypeIndex` in the
/// handle list; Windows numbers types from 2).
const TYPES: [&str; 13] = [
    "Process",
    "Thread",
    "File",
    "Key",
    "Section",
    "Event",
    "Mutant",
    "Semaphore",
    "Job",
    "IoCompletion",
    "Token",
    "WindowStation",
    "Desktop",
];

fn type_index(name: &str) -> u8 {
    TYPES.iter().position(|t| *t == name).map_or(0, |i| i as u8 + 2)
}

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
        SYSTEM_BASIC_INFORMATION | SYSTEM_EMULATION_BASIC_INFORMATION => {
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
        SYSTEM_PERFORMANCE_INFORMATION => {
            // The idle time of all processors and the memory counts; the
            // rest (cache and pool statistics) FoddiOS does not keep.
            let perf = libfoddi::system::perf();
            let idle: u64 = perf.idle_us[..perf.cpus.min(perf.idle_us.len())].iter().sum();
            let page = field(4).max(1) as u64;
            let mut b = [0u8; PERFORMANCE_SIZE];
            b[0..8].copy_from_slice(&(idle * 10).to_le_bytes());
            b[44..48].copy_from_slice(&((info.free_ram / page) as u32).to_le_bytes());
            let used = (info.total_ram - info.free_ram) / page;
            b[48..52].copy_from_slice(&(used as u32).to_le_bytes());
            b[52..56].copy_from_slice(&((info.total_ram / page) as u32).to_le_bytes());
            b[56..60].copy_from_slice(&(used as u32).to_le_bytes());
            let calls = perf.syscalls as u32;
            b[PERFORMANCE_SIZE - 4..].copy_from_slice(&calls.to_le_bytes());
            let switches = perf.switches as u32;
            b[PERFORMANCE_SIZE - 16..PERFORMANCE_SIZE - 12]
                .copy_from_slice(&switches.to_le_bytes());
            answer(&b, out, len, ret)
        }
        SYSTEM_TIME_OF_DAY_INFORMATION => {
            let now = EPOCH_1601 + libfoddi::syscall::time_now_ms() * 10_000;
            let boot = now.saturating_sub(info.uptime_us * 10);
            let mut b = [0u8; 48];
            b[0..8].copy_from_slice(&boot.to_le_bytes());
            b[8..16].copy_from_slice(&now.to_le_bytes());
            answer(&b, out, len, ret)
        }
        SYSTEM_PROCESS_INFORMATION => {
            let b = process_entry();
            let s = answer(&b, out, len, ret);
            if s == STATUS_SUCCESS {
                let name_at = 256 + u32::from_le_bytes(b[4..8].try_into().unwrap()) as u64 * 80;
                // SAFETY: the program's buffer holds the entry just written.
                unsafe { (out.add(64) as *mut u64).write_unaligned(out as u64 + name_at) };
            }
            s
        }
        SYSTEM_PROCESSOR_PERFORMANCE_INFORMATION => {
            // Per processor: idle, kernel (which counts the idle time, as
            // on Windows) and user time.
            let perf = libfoddi::system::perf();
            let n = perf.cpus.clamp(1, perf.idle_us.len());
            let mut b = alloc::vec![0u8; n * 48];
            for i in 0..n {
                let idle = perf.idle_us[i];
                let kernel = perf.kernel_us[i];
                let user = perf.uptime_us.saturating_sub(idle + kernel);
                b[i * 48..i * 48 + 8].copy_from_slice(&(idle * 10).to_le_bytes());
                b[i * 48 + 8..i * 48 + 16].copy_from_slice(&((idle + kernel) * 10).to_le_bytes());
                b[i * 48 + 16..i * 48 + 24].copy_from_slice(&(user * 10).to_le_bytes());
            }
            answer(&b, out, len, ret)
        }
        SYSTEM_HANDLE_INFORMATION => {
            // This process's handles: count, then 24-byte entries (owner
            // process, type index, attributes, handle, object, access).
            let handles = files::open_handles();
            let mut b = alloc::vec![0u8; 8 + handles.len() * 24];
            b[0..4].copy_from_slice(&(handles.len() as u32).to_le_bytes());
            let pid = libfoddi::syscall::getpid() as u32;
            for (i, &h) in handles.iter().enumerate() {
                let e = 8 + i * 24;
                b[e..e + 4].copy_from_slice(&pid.to_le_bytes());
                b[e + 4] = type_name(h).map_or(0, type_index);
                b[e + 6..e + 8].copy_from_slice(&(h as u16).to_le_bytes());
                // A stand-in for the kernel object's address: unique per
                // handle, in the kernel half as on Windows.
                let object = 0xFFFF_A000_0000_0000u64 | h << 4;
                b[e + 8..e + 16].copy_from_slice(&object.to_le_bytes());
                b[e + 16..e + 20].copy_from_slice(&0x001F_0FFFu32.to_le_bytes());
            }
            answer(&b, out, len, ret)
        }
        // No kernel debugger: enabled false, not present true.
        SYSTEM_KERNEL_DEBUGGER_INFORMATION => answer(&[0, 1], out, len, ret),
        // Where the kernel half of the address space starts.
        SYSTEM_RANGE_START_INFORMATION => {
            answer(&0xFFFF_8000_0000_0000u64.to_le_bytes(), out, len, ret)
        }
        SYSTEM_LOGICAL_PROCESSOR_INFORMATION => {
            let mut size = len;
            let ok = super::sysinfo::GetLogicalProcessorInformation(out, &mut size);
            super::kernel32::store(ret, size);
            if ok != 0 { STATUS_SUCCESS } else { STATUS_INFO_LENGTH_MISMATCH }
        }
        SYSTEM_CODE_INTEGRITY_INFORMATION => {
            // Length (the caller sets it to 8), then the options: code
            // integrity on, nothing else.
            let mut b = [0u8; 8];
            b[0..4].copy_from_slice(&8u32.to_le_bytes());
            b[4..8].copy_from_slice(&1u32.to_le_bytes());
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

// ---- Objects -----------------------------------------------------------------------

const OBJECT_BASIC_INFORMATION: u32 = 0;
const OBJECT_NAME_INFORMATION: u32 = 1;
const OBJECT_TYPE_INFORMATION: u32 = 2;
const OBJECT_HANDLE_FLAG_INFORMATION: u32 = 4;

/// The NT type name of what a handle holds.
// ---- Function tables of generated code --------------------------------------------

/// `RtlAddGrowableFunctionTable(table, functions, count, max, rangeBase,
/// rangeEnd)`: accepted like `RtlAddFunctionTable`. winrun's unwinder
/// walks the images' own tables only, so frames of generated code (V8's)
/// end a walk; exceptions do not pass through them in the programs seen.
extern "win64" fn RtlAddGrowableFunctionTable(
    table: *mut u64,
    functions: u64,
    _count: u32,
    _max: u32,
    _base: u64,
    _end: u64,
) -> NTSTATUS {
    if table.is_null() || functions == 0 {
        return 0xC000_000D; // STATUS_INVALID_PARAMETER
    }
    // SAFETY: the program passed room for the table's handle.
    unsafe { table.write_unaligned(functions) };
    STATUS_SUCCESS
}

extern "win64" fn RtlGrowFunctionTable(_table: u64, _count: u32) {}

extern "win64" fn RtlDeleteGrowableFunctionTable(_table: u64) {}

/// The access a handle grants: the mask it was duplicated with, else what
/// Windows grants by default for its kind of object. Files and pipes are
/// opened for reading and writing (FILE_GENERIC_READ | FILE_GENERIC_WRITE,
/// without WRITE_DAC); a section by `CreateFileMapping` has all access, a
/// read-only one read and query access.
pub(super) fn granted_access(handle: u64, type_name: &str) -> u32 {
    if let Some(m) = files::access(handle) {
        return m;
    }
    match (type_name, files::get(handle)) {
        ("Section", Some(Object::Mapping(m))) if m.access == crate::mapping::Access::Read => {
            0x0002_0005
        }
        ("Section", _) => 0x000F_001F,
        ("File", _) => 0x0012_019F,
        _ => 0x001F_0FFF,
    }
}

/// The access a handle grants (see `granted_access`).
pub(super) fn default_access(handle: u64) -> u32 {
    type_name(handle).map_or(0, |name| granted_access(handle, name))
}

/// The NT type name of the object behind a handle.
pub(super) fn kind_name(handle: u64) -> Option<&'static str> {
    type_name(handle)
}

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
        Object::File(_) | Object::Pipe(_) | Object::NamedPipe(_) => "File",
        Object::Search(_) => "File",
        Object::Key(_) => "Key",
        Object::Mapping(_) => "Section",
        Object::Waitable(w) => match *w.kind() {
            crate::sync::Kind::Event { .. } => "Event",
            crate::sync::Kind::Mutex { .. } => "Mutant",
            crate::sync::Kind::Semaphore { .. } => "Semaphore",
            crate::sync::Kind::Thread { .. } => "Thread",
            crate::sync::Kind::Process { .. } => "Process",
            crate::sync::Kind::Job(_) => "Job",
            crate::sync::Kind::Port(_) => "IoCompletion",
            crate::sync::Kind::Token(_) => "Token",
            crate::sync::Kind::Station { desktop: false, .. } => "WindowStation",
            crate::sync::Kind::Station { desktop: true, .. } => "Desktop",
            crate::sync::Kind::Named { kind, .. } => match kind {
                libfoddi::winobj::KIND_EVENT => "Event",
                libfoddi::winobj::KIND_MUTEX => "Mutant",
                _ => "Semaphore",
            },
        },
    })
}

/// The NT name of what a handle holds: a file's path on the volume, a
/// named section's place in the object directory; empty otherwise (as
/// for unnamed objects on Windows).
fn object_name(handle: u64) -> String {
    match files::get(handle) {
        Some(Object::File(f)) => {
            let path = &f.path;
            match path.get(1..3) {
                Some(":\\") => alloc::format!("\\Device\\HarddiskVolume1{}", &path[2..]),
                _ => String::new(),
            }
        }
        Some(Object::Mapping(m)) => match &m.name {
            Some(n) => alloc::format!("\\Sessions\\{SESSION_ID}\\BaseNamedObjects\\{n}"),
            None => String::new(),
        },
        _ => String::new(),
    }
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
            // Attributes, granted access, handle count 1, pointer count 1.
            let mut b = [0u8; 56];
            b[4..8].copy_from_slice(&granted_access(handle, name).to_le_bytes());
            b[8..12].copy_from_slice(&1u32.to_le_bytes());
            b[12..16].copy_from_slice(&1u32.to_le_bytes());
            answer(&b, out, len, ret)
        }
        OBJECT_NAME_INFORMATION => answer_string(&object_name(handle), 16, out, len, ret),
        OBJECT_TYPE_INFORMATION => {
            // OBJECT_TYPE_INFORMATION starts with the type's name; the
            // counters after it stay 0, but for the type index. The
            // characters follow the structure (104 bytes).
            if !out.is_null() && len >= 104 && (len as usize) < 104 + (name.len() + 1) * 2 {
                super::kernel32::store(ret, (104 + (name.len() + 1) * 2) as u32);
                return STATUS_BUFFER_TOO_SMALL;
            }
            let s = answer_string(name, 104, out, len, ret);
            if s == STATUS_SUCCESS {
                // SAFETY: the buffer holds the structure just written.
                unsafe { *out.add(0x58) = type_index(name) };
            }
            s
        }
        OBJECT_HANDLE_FLAG_INFORMATION => {
            // Inherit (ADR-0129) and ProtectFromClose, which winrun does
            // not keep.
            answer(&[files::inheritable(handle) as u8, 0], out, len, ret)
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

// ---- Sections (ADR-0129) ---------------------------------------------------------

const STATUS_CONFLICTING_ADDRESSES: NTSTATUS = 0xC000_0018;
const STATUS_NOT_SUPPORTED: NTSTATUS = 0xC000_00BB;
const STATUS_INVALID_VIEW_SIZE: NTSTATUS = 0xC000_001F;
/// `OBJ_INHERIT` in OBJECT_ATTRIBUTES and in `NtDuplicateObject`.
const OBJ_INHERIT: u32 = 0x2;

/// The NTSTATUS for a Windows error of the functions below.
fn status_of(error: u32) -> NTSTATUS {
    match error {
        5 => STATUS_ACCESS_DENIED,
        6 => STATUS_INVALID_HANDLE,
        8 => STATUS_NO_MEMORY,
        50 => STATUS_NOT_SUPPORTED,
        122 => STATUS_BUFFER_TOO_SMALL,
        487 => STATUS_CONFLICTING_ADDRESSES,
        1008 => STATUS_NO_TOKEN,
        1314 => STATUS_PRIVILEGE_NOT_HELD,
        _ => STATUS_INVALID_PARAMETER,
    }
}

/// The name and the inherit flag of an OBJECT_ATTRIBUTES (length,
/// root directory, name, attributes): the name without the object
/// directory it is in.
fn object_attributes(oa: *const u8) -> (Option<String>, bool) {
    if oa.is_null() {
        return (None, false);
    }
    // SAFETY: the program passed an OBJECT_ATTRIBUTES.
    let (name, attributes) = unsafe {
        ((oa.add(16) as *const u64).read_unaligned(), (oa.add(24) as *const u32).read_unaligned())
    };
    let name = (name != 0).then(|| String::from_utf16_lossy(&units_of(name as *const u8)));
    let name = name.map(|n| match n.rsplit_once("\\BaseNamedObjects\\") {
        Some((_, base)) => String::from(base),
        None => n,
    });
    (name.filter(|n| !n.is_empty()), attributes & OBJ_INHERIT != 0)
}

extern "win64" fn NtCreateSection(
    out: *mut u64,
    _access: u32,
    oa: *const u8,
    max_size: *const u64,
    protect: u32,
    _attributes: u32,
    file: u64,
) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let size = if max_size.is_null() {
        0
    } else {
        // SAFETY: the program passed a LARGE_INTEGER.
        unsafe { max_size.read_unaligned() }
    };
    let (name, inherit) = object_attributes(oa);
    let file = if file == 0 { u64::MAX } else { file };
    let h = super::filemap::create(file, protect, (size >> 32) as u32, size as u32, name);
    if h == 0 {
        return status_of(process::last_error());
    }
    files::set_inheritable(h, inherit);
    // SAFETY: checked above: room for the handle.
    unsafe { out.write_unaligned(h) };
    STATUS_SUCCESS
}

extern "win64" fn ZwCreateSection(
    out: *mut u64,
    access: u32,
    oa: *const u8,
    max_size: *const u64,
    protect: u32,
    attributes: u32,
    file: u64,
) -> NTSTATUS {
    NtCreateSection(out, access, oa, max_size, protect, attributes, file)
}

const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;

/// Maps a view of a section in this process or in a child that waits at
/// its start. The address is winrun's choice: a requested one gives
/// `STATUS_CONFLICTING_ADDRESSES`.
#[allow(clippy::too_many_arguments)]
extern "win64" fn NtMapViewOfSection(
    section: u64,
    target: u64,
    base: *mut u64,
    _zero_bits: u64,
    _commit: u64,
    offset: *const u64,
    view_size: *mut u64,
    _inherit: u32,
    _allocation: u32,
    protect: u32,
) -> NTSTATUS {
    let Some(Object::Mapping(m)) = files::get(section) else { return STATUS_INVALID_HANDLE };
    let m = m.clone();
    if base.is_null() || view_size.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    // SAFETY: the program passed the base address and view size.
    let (want, len) = unsafe { (base.read_unaligned(), view_size.read_unaligned()) };
    if want != 0 {
        return STATUS_CONFLICTING_ADDRESSES;
    }
    let offset = if offset.is_null() {
        0
    } else {
        // SAFETY: the program passed a LARGE_INTEGER.
        unsafe { offset.read_unaligned() }
    };
    if offset > m.size || len > m.size - offset {
        return STATUS_INVALID_VIEW_SIZE;
    }
    let copy = matches!(protect & 0xff, PAGE_WRITECOPY | PAGE_EXECUTE_WRITECOPY);
    let write = copy || matches!(protect & 0xff, PAGE_READWRITE | PAGE_EXECUTE_READWRITE);
    let mapped = if target == CURRENT_PROCESS {
        crate::mapping::map_view(&m, offset, len, write, copy)
    } else {
        match super::synch::child_pid(target) {
            Some(pid) if super::synch::child_alive(target, pid) => {
                crate::control::map(pid, &m, offset, len, write)
            }
            Some(_) => Err(super::error::ACCESS_DENIED),
            None => Err(super::error::INVALID_HANDLE),
        }
    };
    match mapped {
        Ok(addr) => {
            let len = if len == 0 { m.size - offset } else { len };
            // SAFETY: as above.
            unsafe {
                base.write_unaligned(addr);
                view_size.write_unaligned(crate::layout::page_up(len));
            }
            STATUS_SUCCESS
        }
        Err(e) => status_of(e),
    }
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn ZwMapViewOfSection(
    section: u64,
    target: u64,
    base: *mut u64,
    zero_bits: u64,
    commit: u64,
    offset: *const u64,
    view_size: *mut u64,
    inherit: u32,
    allocation: u32,
    protect: u32,
) -> NTSTATUS {
    NtMapViewOfSection(
        section, target, base, zero_bits, commit, offset, view_size, inherit, allocation, protect,
    )
}

extern "win64" fn NtUnmapViewOfSection(target: u64, base: u64) -> NTSTATUS {
    let r = if target == CURRENT_PROCESS {
        if crate::mapping::unmap_view(base) { Ok(()) } else { Err(487) }
    } else {
        match super::synch::child_pid(target) {
            Some(pid) if super::synch::child_alive(target, pid) => crate::control::unmap(pid, base),
            Some(_) => Err(super::error::ACCESS_DENIED),
            None => Err(super::error::INVALID_HANDLE),
        }
    };
    match r {
        Ok(()) => STATUS_SUCCESS,
        Err(487) => STATUS_INVALID_PARAMETER,
        Err(e) => status_of(e),
    }
}

extern "win64" fn ZwUnmapViewOfSection(target: u64, base: u64) -> NTSTATUS {
    NtUnmapViewOfSection(target, base)
}

/// `DuplicateHandle` with NT's arguments: `OBJ_INHERIT` in the
/// attributes, the same options.
extern "win64" fn NtDuplicateObject(
    source_process: u64,
    source: u64,
    target_process: u64,
    target: *mut u64,
    access: u32,
    attributes: u32,
    options: u32,
) -> NTSTATUS {
    let inherit = attributes & OBJ_INHERIT != 0;
    match super::synch::duplicate(source_process, source, target_process, access, inherit, options)
    {
        Ok(h) => {
            if !target.is_null() {
                // SAFETY: the program passed room for the handle.
                unsafe { target.write_unaligned(h) };
            }
            STATUS_SUCCESS
        }
        Err(e) => status_of(e),
    }
}

extern "win64" fn ZwDuplicateObject(
    source_process: u64,
    source: u64,
    target_process: u64,
    target: *mut u64,
    access: u32,
    attributes: u32,
    options: u32,
) -> NTSTATUS {
    NtDuplicateObject(source_process, source, target_process, target, access, attributes, options)
}

// ---- Tokens (ADR-0131) ------------------------------------------------------

const STATUS_NO_TOKEN: NTSTATUS = 0xC000_007C;
const STATUS_PRIVILEGE_NOT_HELD: NTSTATUS = 0xC000_0061;

/// The NTSTATUS for a kernel32-style call that set the last error.
fn status_after(ok: i32) -> NTSTATUS {
    if ok != 0 { STATUS_SUCCESS } else { status_of(crate::process::last_error()) }
}

extern "win64" fn NtOpenProcessToken(process: u64, access: u32, out: *mut u64) -> NTSTATUS {
    status_after(super::advsec::OpenProcessToken(process, access, out))
}

extern "win64" fn NtOpenProcessTokenEx(
    process: u64,
    access: u32,
    _attributes: u32,
    out: *mut u64,
) -> NTSTATUS {
    NtOpenProcessToken(process, access, out)
}

extern "win64" fn NtOpenThreadToken(
    thread: u64,
    access: u32,
    as_self: i32,
    out: *mut u64,
) -> NTSTATUS {
    status_after(super::advsec::OpenThreadToken(thread, access, as_self, out))
}

extern "win64" fn NtOpenThreadTokenEx(
    thread: u64,
    access: u32,
    as_self: i32,
    _attributes: u32,
    out: *mut u64,
) -> NTSTATUS {
    NtOpenThreadToken(thread, access, as_self, out)
}

extern "win64" fn NtQueryInformationToken(
    token: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    match super::advsec::query(token, class, out, len, returned) {
        Ok(()) => STATUS_SUCCESS,
        Err(e) => status_of(e),
    }
}

extern "win64" fn NtSetInformationToken(
    token: u64,
    class: u32,
    info: *const u8,
    len: u32,
) -> NTSTATUS {
    match super::advsec::set(token, class, info, len) {
        Ok(()) => STATUS_SUCCESS,
        Err(e) => status_of(e),
    }
}

extern "win64" fn ZwOpenProcessToken(process: u64, access: u32, out: *mut u64) -> NTSTATUS {
    NtOpenProcessToken(process, access, out)
}

extern "win64" fn ZwOpenProcessTokenEx(
    process: u64,
    access: u32,
    attributes: u32,
    out: *mut u64,
) -> NTSTATUS {
    NtOpenProcessTokenEx(process, access, attributes, out)
}

extern "win64" fn ZwOpenThreadToken(
    thread: u64,
    access: u32,
    as_self: i32,
    out: *mut u64,
) -> NTSTATUS {
    NtOpenThreadToken(thread, access, as_self, out)
}

extern "win64" fn ZwOpenThreadTokenEx(
    thread: u64,
    access: u32,
    as_self: i32,
    attributes: u32,
    out: *mut u64,
) -> NTSTATUS {
    NtOpenThreadTokenEx(thread, access, as_self, attributes, out)
}

extern "win64" fn ZwQueryInformationToken(
    token: u64,
    class: u32,
    out: *mut u8,
    len: u32,
    returned: *mut u32,
) -> NTSTATUS {
    NtQueryInformationToken(token, class, out, len, returned)
}

extern "win64" fn ZwSetInformationToken(
    token: u64,
    class: u32,
    info: *const u8,
    len: u32,
) -> NTSTATUS {
    NtSetInformationToken(token, class, info, len)
}

// ---- Files -------------------------------------------------------------------

/// Fills an IO_STATUS_BLOCK: the status, then the byte count.
fn io_status(iosb: *mut u64, status: NTSTATUS, information: u64) -> NTSTATUS {
    if !iosb.is_null() {
        // SAFETY: the program passed its 16-byte IO_STATUS_BLOCK.
        unsafe {
            iosb.write_unaligned(status as u64);
            iosb.add(1).write_unaligned(information);
        }
    }
    status
}

/// Writes to a file at once (winrun completes every NtWriteFile before it
/// returns), at `offset` when the program gives one.
#[allow(clippy::too_many_arguments)]
extern "win64" fn NtWriteFile(
    handle: u64,
    event: u64,
    _apc: u64,
    _apc_context: u64,
    iosb: *mut u64,
    data: *const u8,
    size: u32,
    offset: *const i64,
    _key: *const u32,
) -> NTSTATUS {
    // FILE_WRITE_TO_END_OF_FILE and FILE_USE_FILE_POINTER_POSITION mean the
    // file's own position, as no offset does.
    // SAFETY: a non-null offset points at the program's LARGE_INTEGER.
    let at = (!offset.is_null()).then(|| unsafe { offset.read_unaligned() }).filter(|&o| o >= 0);
    if let Some(at) = at
        && super::fileapi::SetFilePointerEx(handle, at, core::ptr::null_mut(), 0) == 0
    {
        return io_status(iosb, crate::aio::ntstatus(process::last_error()) as NTSTATUS, 0);
    }
    let mut written = 0u32;
    if super::fileapi::WriteFile(handle, data, size, &mut written, 0) == 0 {
        return io_status(iosb, crate::aio::ntstatus(process::last_error()) as NTSTATUS, 0);
    }
    if event != 0 {
        super::synch::SetEvent(event);
    }
    io_status(iosb, STATUS_SUCCESS, written as u64)
}

const FILE_FS_DEVICE_INFORMATION: u32 = 4;
const FILE_DEVICE_DISK: u32 = 7;
const FILE_DEVICE_NAMED_PIPE: u32 = 0x11;
const FILE_DEVICE_CONSOLE: u32 = 0x50;

/// Answers FileFsDeviceInformation, what programs ask to tell a disk file
/// from a pipe or the console; other classes are not kept.
extern "win64" fn NtQueryVolumeInformationFile(
    handle: u64,
    iosb: *mut u64,
    out: *mut u32,
    size: u32,
    class: u32,
) -> NTSTATUS {
    if class != FILE_FS_DEVICE_INFORMATION {
        return io_status(iosb, STATUS_INVALID_INFO_CLASS, 0);
    }
    if size < 8 || out.is_null() {
        return io_status(iosb, STATUS_INFO_LENGTH_MISMATCH, 0);
    }
    let device = match handle {
        crate::process::STDIN | crate::process::STDOUT | crate::process::STDERR => {
            FILE_DEVICE_CONSOLE
        }
        h if files::file(h).is_some() => FILE_DEVICE_DISK,
        h if matches!(files::get(h), Some(Object::Pipe(_) | Object::NamedPipe(_))) => {
            FILE_DEVICE_NAMED_PIPE
        }
        _ => return io_status(iosb, STATUS_INVALID_HANDLE, 0),
    };
    // SAFETY: the program passed at least 8 bytes (checked above).
    unsafe {
        out.write_unaligned(device);
        out.add(1).write_unaligned(0);
    }
    io_status(iosb, STATUS_SUCCESS, 8)
}

const SEC_COMMIT: u32 = 0x0800_0000;
const SEC_FILE: u32 = 0x0080_0000;

/// SectionBasicInformation of a section: base 0, its attributes and size
/// (winrun maps no image sections, so SEC_IMAGE is never set).
extern "win64" fn NtQuerySection(
    handle: u64,
    class: u32,
    out: *mut u8,
    len: u64,
    returned: *mut u64,
) -> NTSTATUS {
    if class != 0 {
        return STATUS_INVALID_INFO_CLASS;
    }
    let Some(Object::Mapping(m)) = files::get(handle) else { return STATUS_INVALID_HANDLE };
    if len < 24 || out.is_null() {
        return STATUS_INFO_LENGTH_MISMATCH;
    }
    let attributes = SEC_COMMIT | if m.file.is_some() { SEC_FILE } else { 0 };
    // SAFETY: the program passed 24 bytes (checked).
    unsafe {
        (out as *mut u64).write_unaligned(0);
        (out.add(8) as *mut u32).write_unaligned(attributes);
        (out.add(12) as *mut u32).write_unaligned(0);
        (out.add(16) as *mut u64).write_unaligned(m.size);
    }
    if !returned.is_null() {
        // SAFETY: the program's count.
        unsafe { returned.write_unaligned(24) };
    }
    STATUS_SUCCESS
}
