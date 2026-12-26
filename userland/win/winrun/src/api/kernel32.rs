//! KERNEL32.dll: processes, console, memory, modules, time, strings.
//!
//! Each function follows the behaviour described in Microsoft's public
//! documentation for it. Names keep their Windows spelling because programs
//! look them up by name.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::{cstr, error, exports, utf16_to_string, wstr};
use crate::layout::{PAGE, page_up};
use crate::memory::{self, HEAP};
use crate::process::{self, *};
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    DisableThreadLibraryCalls, ExitProcess, FormatMessageA, FreeLibrary, GetNativeSystemInfo, GetSystemInfo,
    GlobalAlloc, GlobalFree, GlobalLock, GlobalReAlloc, GlobalSize,
    GlobalUnlock, LocalAlloc, LocalFree, LocalLock, LocalReAlloc, LocalSize, LocalUnlock,
    GetACP, GetStartupInfoA, GetStartupInfoW, GetCommandLineA, GetCommandLineW, GetConsoleCP, GetConsoleOutputCP,
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThread, GetCurrentThreadId,
    GetLastError,
    GetModuleFileNameA, GetModuleFileNameW, GetModuleHandleA, GetModuleHandleExA,
    GetModuleHandleExW, GetModuleHandleW, GetOEMCP,
    GetProcAddress, GetProcessHeap, GetStdHandle, GetSystemTimeAsFileTime, GetTickCount,
    GetTickCount64, HeapAlloc, HeapCreate, HeapDestroy, HeapFree, HeapReAlloc, HeapSize,
    IsDBCSLeadByte, IsDBCSLeadByteEx, IsDebuggerPresent,
    IsProcessorFeaturePresent, LoadLibraryA, LoadLibraryExA,
    LoadLibraryExW, LoadLibraryW, MultiByteToWideChar, OutputDebugStringA, OutputDebugStringW,
    QueryPerformanceCounter, QueryPerformanceFrequency, SetConsoleCP,
    SetConsoleOutputCP, SetLastError, SetStdHandle, Sleep, TlsAlloc, TlsFree,
    TlsGetValue, TlsSetValue, VirtualAlloc, VirtualFree, VirtualProtect, VirtualQuery, WideCharToMultiByte,
    WriteConsoleA, WriteConsoleW, lstrlenA, lstrlenW, ReadConsoleA, ReadConsoleW,
}

pub(super) fn fail<T>(code: u32, value: T) -> T {
    set_last_error(code);
    value
}

// ---- Processes and threads -------------------------------------------------

extern "win64" fn ExitProcess(code: u32) -> ! {
    process::exit(code)
}

extern "win64" fn GetCurrentProcess() -> u64 {
    CURRENT_PROCESS
}

extern "win64" fn GetCurrentThread() -> u64 {
    CURRENT_THREAD
}

pub(super) extern "win64" fn GetCurrentProcessId() -> u32 {
    syscall::getpid() as u32
}

extern "win64" fn GetCurrentThreadId() -> u32 {
    crate::threads::current_id()
}

extern "win64" fn GetCommandLineA() -> *const u8 {
    process::get().command_line.as_ptr()
}

const STARTF_USESHOWWINDOW: u32 = 0x1;
const STARTF_USESTDHANDLES: u32 = 0x100;

/// `GetStartupInfo`: what the parent passed in its `STARTUPINFO` (the
/// flags, `wShowWindow`, the title, else the program's path), and the
/// standard handles when they are not the console. `STARTUPINFOA` and
/// `STARTUPINFOW` are 104 bytes, `cb` first; the strings are kept for
/// the program's lifetime.
fn startup_info(info: *mut u8, title: u64, desktop: u64) {
    if info.is_null() {
        return;
    }
    let p = process::get();
    let mut flags = p.startup.flags & STARTF_USESHOWWINDOW;
    if p.std.iter().any(|h| h.is_some()) {
        flags |= STARTF_USESTDHANDLES;
    }
    let std: [u64; 3] = core::array::from_fn(|i| p.std[i].unwrap_or(STD_HANDLE_VALUES[i]));
    // SAFETY: the program's STARTUPINFO.
    unsafe {
        core::ptr::write_bytes(info, 0, 104);
        (info as *mut u32).write_unaligned(104);
        (info.add(16) as *mut u64).write_unaligned(desktop);
        (info.add(24) as *mut u64).write_unaligned(title);
        (info.add(60) as *mut u32).write_unaligned(flags);
        (info.add(64) as *mut u16).write_unaligned(p.startup.show);
        for (i, h) in std.iter().enumerate() {
            (info.add(80 + 8 * i) as *mut u64)
                .write_unaligned(if flags & STARTF_USESTDHANDLES != 0 { *h } else { 0 });
        }
    }
}

/// The values `GetStdHandle` gives for the console's standard handles.
const STD_HANDLE_VALUES: [u64; 3] = [STDIN, STDOUT, STDERR];

fn startup_title() -> alloc::string::String {
    let p = process::get();
    p.startup.title.clone().unwrap_or_else(|| p.path.clone())
}

extern "win64" fn GetStartupInfoA(info: *mut u8) {
    let title = alloc::ffi::CString::new(startup_title()).unwrap_or_default();
    let desktop = c"WinSta0\\Default";
    startup_info(info, title.into_raw() as u64, desktop.as_ptr() as u64);
}

extern "win64" fn GetStartupInfoW(info: *mut u8) {
    let title: alloc::vec::Vec<u16> = startup_title().encode_utf16().chain(Some(0)).collect();
    let desktop: alloc::vec::Vec<u16> = "WinSta0\\Default".encode_utf16().chain(Some(0)).collect();
    startup_info(info, title.leak().as_ptr() as u64, desktop.leak().as_ptr() as u64);
}

extern "win64" fn GetCommandLineW() -> *const u16 {
    process::get().command_line_w.as_ptr()
}

extern "win64" fn IsDebuggerPresent() -> BOOL {
    FALSE
}

/// Features every x86-64 CPU has (SSE, SSE2, NX, RDTSC, cmpxchg16b is
/// not assumed).
extern "win64" fn IsProcessorFeaturePresent(feature: u32) -> BOOL {
    // 2 COMPARE_EXCHANGE_DOUBLE, 3 MMX, 6 XMMI (SSE), 8 RDTSC, 10 XMMI64
    // (SSE2), 12 NX, 13 SSE3 is not promised. 23 FASTFAIL_AVAILABLE:
    // `__fastfail` ends the program (see `seh::fault_exception`), so /GS
    // failures use it rather than raising an exception.
    matches!(feature, 2 | 3 | 6 | 8 | 10 | 12 | 23) as BOOL
}

// ---- Errors ----------------------------------------------------------------

extern "win64" fn GetLastError() -> u32 {
    process::last_error()
}

extern "win64" fn SetLastError(code: u32) {
    set_last_error(code)
}

// ---- Handles and the console -----------------------------------------------

/// The index (0 = input, 1 = output, 2 = error) of a `STD_*_HANDLE`.
fn std_index(which: u32) -> Option<usize> {
    match which as i32 {
        -10 => Some(0),
        -11 => Some(1),
        -12 => Some(2),
        _ => None,
    }
}

/// The console pseudo handles, or the handle a standard stream was
/// redirected to.
extern "win64" fn GetStdHandle(which: u32) -> u64 {
    let Some(i) = std_index(which) else { return fail(error::INVALID_HANDLE, u64::MAX) };
    process::get().std[i].unwrap_or([STDIN, STDOUT, STDERR][i])
}

/// Redirects a standard stream to a file or pipe handle, or back to the
/// console with one of its pseudo handles.
extern "win64" fn SetStdHandle(which: u32, handle: u64) -> BOOL {
    let Some(i) = std_index(which) else { return fail(error::INVALID_HANDLE, FALSE) };
    process::get().std[i] = (![STDIN, STDOUT, STDERR].contains(&handle)).then_some(handle);
    TRUE
}

/// Marks `handle` inheritable when the SECURITY_ATTRIBUTES at `sec` ask
/// for it (`bInheritHandle`), and returns it.
pub(super) fn inheriting(sec: u64, handle: u64) -> u64 {
    if sec != 0 && handle != 0 && handle != u64::MAX {
        // SAFETY: the program passed a SECURITY_ATTRIBUTES (length,
        // descriptor, then bInheritHandle at offset 16).
        let inherit = unsafe { ((sec + 16) as *const i32).read_unaligned() };
        crate::files::set_inheritable(handle, inherit != 0);
    }
    handle
}

pub(super) fn store(out: *mut u32, value: u32) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a DWORD.
        unsafe { out.write_unaligned(value) };
    }
}

/// Reads typed text (line input mode: returns when Enter is pressed).
extern "win64" fn ReadConsoleA(
    handle: u64,
    buf: *mut u8,
    count: u32,
    read: *mut u32,
    _control: u64,
) -> BOOL {
    if handle != STDIN {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    let mut n = 0;
    if !buf.is_null() && count > 0 {
        // SAFETY: the program passed room for `count` bytes.
        let out = unsafe { core::slice::from_raw_parts_mut(buf, count as usize) };
        n = process::get().console.read(out);
    }
    store(read, n as u32);
    TRUE
}

/// Like `ReadConsoleA`, in UTF-16 characters.
extern "win64" fn ReadConsoleW(
    handle: u64,
    buf: *mut u16,
    count: u32,
    read: *mut u32,
    _control: u64,
) -> BOOL {
    if handle != STDIN {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    let mut n = 0;
    if !buf.is_null() && count > 0 {
        // SAFETY: the program passed room for `count` UTF-16 units.
        let out = unsafe { core::slice::from_raw_parts_mut(buf, count as usize) };
        n = process::get().console.read_utf16(out);
    }
    store(read, n as u32);
    TRUE
}

extern "win64" fn WriteConsoleA(
    handle: u64,
    data: *const u8,
    count: u32,
    written: *mut u32,
    _r: u64,
) -> BOOL {
    super::fileapi::WriteFile(handle, data, count, written, 0)
}

extern "win64" fn WriteConsoleW(
    handle: u64,
    data: *const u16,
    count: u32,
    written: *mut u32,
    _r: u64,
) -> BOOL {
    if handle != STDOUT && handle != STDERR {
        // A pipe that carries the parent's console takes the text as UTF-8.
        let p = process::get();
        if handle == 0 || (Some(handle) != p.console_out && Some(handle) != p.console_err) {
            return fail(error::INVALID_HANDLE, FALSE);
        }
        let text = if data.is_null() {
            alloc::string::String::new()
        } else {
            // SAFETY: the program passed `count` UTF-16 units.
            let units = unsafe { core::slice::from_raw_parts(data, count as usize) };
            alloc::string::String::from_utf16_lossy(units)
        };
        let mut done = 0;
        let ok = super::fileapi::WriteFile(handle, text.as_ptr(), text.len() as u32, &mut done, 0);
        if ok != FALSE {
            store(written, count);
        }
        return ok;
    }
    if !data.is_null() {
        // SAFETY: the program passed `count` UTF-16 units.
        let units = unsafe { core::slice::from_raw_parts(data, count as usize) };
        process::get().console.write_utf16(units);
    }
    store(written, count);
    TRUE
}

/// The console works in UTF-8 (code page 65001).
const CP_UTF8: u32 = 65001;

extern "win64" fn GetConsoleCP() -> u32 {
    CP_UTF8
}

extern "win64" fn GetConsoleOutputCP() -> u32 {
    CP_UTF8
}

extern "win64" fn SetConsoleCP(cp: u32) -> BOOL {
    (cp == CP_UTF8) as BOOL
}

extern "win64" fn SetConsoleOutputCP(cp: u32) -> BOOL {
    (cp == CP_UTF8) as BOOL
}

extern "win64" fn OutputDebugStringA(text: *const u8) {
    // SAFETY: the program passes a NUL-terminated string.
    let text = unsafe { cstr(text) };
    libfoddi::println!("winrun: debug: {}", alloc::string::String::from_utf8_lossy(text));
}

extern "win64" fn OutputDebugStringW(text: *const u16) {
    // SAFETY: the program passes a NUL-terminated string.
    let text = unsafe { wstr(text) };
    libfoddi::println!("winrun: debug: {}", utf16_to_string(text));
}

// ---- Modules ---------------------------------------------------------------

pub(super) fn load_library(name: &[u8]) -> u64 {
    if let Some(i) = super::find(name) {
        return super::module_handle(i);
    }
    // The program itself, by its file name (with or without a folder).
    let p = process::get();
    let file = name.rsplit(|&c| c == b'\\' || c == b'/').next().unwrap_or(name);
    if file.eq_ignore_ascii_case(p.name.as_bytes()) {
        return p.image_base;
    }
    match crate::modules::load(name) {
        Ok(i) => {
            crate::modules::attach_new();
            process::get().dlls[i].base
        }
        Err(e) => {
            // Shown in the log: programs often stop at once on this, with
            // a message that does not name the DLL.
            libfoddi::println!(
                "winrun: {}: LoadLibrary of {} failed (error {e})",
                p.name,
                alloc::string::String::from_utf8_lossy(name)
            );
            fail(e, 0)
        }
    }
}

/// Loads a DLL: one FoddiOS provides, or a DLL file (`modules`).
extern "win64" fn LoadLibraryA(name: *const u8) -> u64 {
    // SAFETY: the program passes a NUL-terminated string.
    load_library(unsafe { cstr(name) })
}

extern "win64" fn LoadLibraryW(name: *const u16) -> u64 {
    // SAFETY: the program passes a NUL-terminated string.
    let name = utf16_to_string(unsafe { wstr(name) });
    load_library(name.as_bytes())
}

extern "win64" fn LoadLibraryExA(name: *const u8, _file: u64, _flags: u32) -> u64 {
    LoadLibraryA(name)
}

extern "win64" fn LoadLibraryExW(name: *const u16, _file: u64, _flags: u32) -> u64 {
    LoadLibraryW(name)
}

pub(super) extern "win64" fn FreeLibrary(_module: u64) -> BOOL {
    TRUE
}

/// A loaded module by name (`GetModuleHandle` loads nothing).
fn module_handle(name: &[u8]) -> u64 {
    if name.is_empty() {
        return process::get().image_base;
    }
    let p = process::get();
    if name.eq_ignore_ascii_case(p.name.as_bytes()) {
        return p.image_base;
    }
    if let Some(i) = super::find(name) {
        return super::module_handle(i);
    }
    match crate::modules::find(name) {
        Some(i) => process::get().dlls[i].base,
        None => fail(error::MOD_NOT_FOUND, 0),
    }
}

extern "win64" fn GetModuleHandleA(name: *const u8) -> u64 {
    // SAFETY: null or a NUL-terminated string.
    module_handle(unsafe { cstr(name) })
}

extern "win64" fn GetModuleHandleW(name: *const u16) -> u64 {
    // SAFETY: null or a NUL-terminated string.
    let name = utf16_to_string(unsafe { wstr(name) });
    module_handle(name.as_bytes())
}

/// `GetModuleHandleEx` flag: the "name" is an address inside the module.
const GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS: u32 = 4;

/// The shared part of `GetModuleHandleExA/W`. Modules are never unloaded,
/// so the flags that pin a module or skip the reference count change
/// nothing.
fn module_handle_ex(flags: u32, name: u64, by_name: impl FnOnce() -> u64, out: *mut u64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let handle = if flags & GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS != 0 {
        crate::modules::image_at(name).map_or(0, |i| i.base)
    } else {
        by_name()
    };
    // SAFETY: the caller passes a pointer to a writable HMODULE.
    unsafe { out.write_unaligned(handle) };
    if handle == 0 {
        return fail(error::MOD_NOT_FOUND, FALSE);
    }
    TRUE
}

extern "win64" fn GetModuleHandleExA(flags: u32, name: *const u8, out: *mut u64) -> BOOL {
    // SAFETY: without the address flag, null or a NUL-terminated string.
    module_handle_ex(flags, name as u64, || module_handle(unsafe { cstr(name) }), out)
}

extern "win64" fn GetModuleHandleExW(flags: u32, name: *const u16, out: *mut u64) -> BOOL {
    module_handle_ex(
        flags,
        name as u64,
        // SAFETY: without the address flag, null or a NUL-terminated string.
        || module_handle(utf16_to_string(unsafe { wstr(name) }).as_bytes()),
        out,
    )
}

pub(super) extern "win64" fn GetProcAddress(module: u64, name: *const u8) -> u64 {
    use foddi_pe::ImportName;
    // Values below 64 Ki are ordinals; built-in DLLs export by name only.
    let wanted = if (name as u64) < 0x1_0000 {
        ImportName::Ordinal(name as u16)
    } else {
        // SAFETY: a NUL-terminated string.
        ImportName::Name { hint: 0, name: unsafe { cstr(name) } }
    };
    let found = if let Some(i) = super::module_index(module) {
        match wanted {
            ImportName::Name { name, .. } => super::export(i, name),
            ImportName::Ordinal(n) => {
                super::resolve(super::DLLS[i].name.as_bytes(), ImportName::Ordinal(n))
            }
        }
    } else if module == 0 || module == process::get().image_base {
        crate::loader::own_export(wanted)
    } else if let Some(m) = crate::modules::by_handle(module) {
        crate::modules::export_of(m.base, m.size, wanted, 0)
    } else {
        return fail(error::MOD_NOT_FOUND, 0);
    };
    found.unwrap_or_else(|| {
        // Shown in the log: a program that does not check the answer
        // calls address 0 later, far from here.
        if let ImportName::Name { name, .. } = wanted
            && super::module_index(module).is_some()
        {
            libfoddi::println!(
                "winrun: {}: GetProcAddress of {} found nothing",
                process::get().name,
                alloc::string::String::from_utf8_lossy(name)
            );
        }
        fail(error::PROC_NOT_FOUND, 0)
    })
}

/// Copies `text` into a buffer of `size` characters with a terminating NUL;
/// returns the length copied, or `size` (truncated) as Windows does.
pub(super) fn copy_out<T: Copy + Default>(text: &[T], buf: *mut T, size: u32) -> u32 {
    if buf.is_null() || size == 0 {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    let n = text.len().min(size as usize - 1);
    // SAFETY: the program passed a buffer of `size` elements.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), buf, n);
        buf.add(n).write(T::default());
    }
    if n < text.len() { fail(error::INSUFFICIENT_BUFFER, size) } else { n as u32 }
}

/// The path of the program (`module` 0 or its handle) or of a DLL file.
fn module_path(module: u64) -> Option<alloc::string::String> {
    let p = process::get();
    if module == 0 || module == p.image_base {
        return Some(p.path.clone());
    }
    crate::modules::by_handle(module).map(|m| m.path.clone())
}

pub(super) extern "win64" fn GetModuleFileNameA(module: u64, buf: *mut u8, size: u32) -> u32 {
    match module_path(module) {
        Some(path) => copy_out(path.as_bytes(), buf, size),
        None => fail(error::MOD_NOT_FOUND, 0),
    }
}

pub(super) extern "win64" fn GetModuleFileNameW(module: u64, buf: *mut u16, size: u32) -> u32 {
    match module_path(module) {
        Some(path) => {
            let path: alloc::vec::Vec<u16> = path.encode_utf16().collect();
            copy_out(&path, buf, size)
        }
        None => fail(error::MOD_NOT_FOUND, 0),
    }
}

/// Stops `DllMain` calls for threads starting and ending.
extern "win64" fn DisableThreadLibraryCalls(module: u64) -> BOOL {
    match crate::modules::by_handle(module) {
        Some(m) => {
            m.no_thread_calls = true;
            TRUE
        }
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

// ---- Memory ----------------------------------------------------------------

const HEAP_ZERO_MEMORY: u32 = 0x8;
const HEAP_REALLOC_IN_PLACE_ONLY: u32 = 0x10;

pub(super) extern "win64" fn GetProcessHeap() -> u64 {
    PROCESS_HEAP
}

/// One heap serves every heap handle.
extern "win64" fn HeapCreate(_options: u32, _initial: usize, _max: usize) -> u64 {
    PROCESS_HEAP
}

extern "win64" fn HeapDestroy(_heap: u64) -> BOOL {
    TRUE
}

pub(super) extern "win64" fn HeapAlloc(_heap: u64, flags: u32, size: usize) -> *mut u8 {
    let p = HEAP.alloc(size as u64);
    if p.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, p);
    }
    if flags & HEAP_ZERO_MEMORY != 0 {
        // SAFETY: the block holds `size` bytes.
        unsafe { core::ptr::write_bytes(p, 0, size) };
    }
    p
}

pub(super) extern "win64" fn HeapFree(_heap: u64, _flags: u32, mem: *mut u8) -> BOOL {
    if mem.is_null() || HEAP.free(mem) { TRUE } else { fail(error::INVALID_PARAMETER, FALSE) }
}

pub(super) extern "win64" fn HeapSize(_heap: u64, _flags: u32, mem: *mut u8) -> usize {
    HEAP.size(mem).map_or(usize::MAX, |s| s as usize)
}

pub(super) extern "win64" fn HeapReAlloc(
    _heap: u64,
    flags: u32,
    mem: *mut u8,
    size: usize,
) -> *mut u8 {
    let Some(old) = HEAP.size(mem) else {
        return fail(error::INVALID_PARAMETER, core::ptr::null_mut());
    };
    if flags & HEAP_REALLOC_IN_PLACE_ONLY != 0 {
        return fail(error::NOT_ENOUGH_MEMORY, core::ptr::null_mut());
    }
    let p = HEAP.realloc(mem, size as u64);
    if p.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, p);
    }
    if flags & HEAP_ZERO_MEMORY != 0 && size as u64 > old {
        // SAFETY: the block holds `size` bytes.
        unsafe { core::ptr::write_bytes(p.add(old as usize), 0, size - old as usize) };
    }
    p
}

const MEM_COMMIT: u32 = 0x1000;
const MEM_RESERVE: u32 = 0x2000;
const MEM_DECOMMIT: u32 = 0x4000;
const MEM_RELEASE: u32 = 0x8000;
const ERROR_INVALID_ADDRESS: u32 = 487;
const ERROR_COMMITMENT_LIMIT: u32 = 1455;

/// Reserves address space, commits pages in it, or both. A chosen address
/// is only accepted inside a region reserved earlier (to commit there).
pub(super) extern "win64" fn VirtualAlloc(addr: u64, size: usize, kind: u32, protect: u32) -> u64 {
    if size == 0 || kind & (MEM_COMMIT | MEM_RESERVE) == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let Some(protect) = memory::protection(protect) else {
        return fail(error::INVALID_PARAMETER, 0);
    };
    let v = &mut process::get().virt;
    let existing = addr != 0 && v.region(addr).is_some();
    // Reserving needs free address space, as on Windows: inside a region
    // already reserved (PartitionAlloc tries an address it hopes is free)
    // it fails, and the program asks elsewhere.
    if existing && kind & MEM_RESERVE != 0 {
        return fail(ERROR_INVALID_ADDRESS, 0);
    }
    let start = if existing {
        addr & !(PAGE - 1)
    } else {
        let reserved = if addr != 0 {
            // A chosen address: granted when that address space is free,
            // refused otherwise (as on Windows; programs then ask without).
            v.reserve_at(addr, size as u64)
        } else {
            v.reserve(size as u64)
        };
        match reserved {
            None if addr != 0 => return fail(ERROR_INVALID_ADDRESS, 0),
            Some(b) => b,
            None => {
                no_memory_note("reserve", size as u64);
                return fail(error::NOT_ENOUGH_MEMORY, 0);
            }
        }
    };
    if kind & MEM_COMMIT != 0 {
        let length = if addr != 0 { size as u64 + (addr - start) } else { size as u64 };
        // A job's committed memory limit (ADR-0130); counts the whole
        // range, even pages that were committed already.
        if crate::jobs::over_memory(v.committed(), length) {
            if !existing {
                v.release(start);
            }
            return fail(ERROR_COMMITMENT_LIMIT, 0);
        }
        if !v.commit(start, length, protect) {
            if !existing {
                v.release(start);
            }
            no_memory_note("commit", length);
            return fail(error::NOT_ENOUGH_MEMORY, 0);
        }
    }
    start
}

/// Says (the first few times) that `VirtualAlloc` ran out of memory, for
/// the program's bug report.
fn no_memory_note(what: &str, size: u64) {
    static NOTES: core::sync::atomic::AtomicU32 = core::sync::atomic::AtomicU32::new(0);
    if NOTES.fetch_add(1, core::sync::atomic::Ordering::Relaxed) < 4 {
        libfoddi::println!(
            "winrun: {}: VirtualAlloc could not {what} {size:#x} bytes",
            process::get().name
        );
    }
}

/// MEM_DECOMMIT gives the pages back (size 0: the whole region);
/// MEM_RELEASE the whole region, by its base address.
pub(super) extern "win64" fn VirtualFree(addr: u64, size: usize, kind: u32) -> BOOL {
    let v = &mut process::get().virt;
    let Some((base, region_size)) = v.region(addr).map(|r| (r.base, r.size)) else {
        return fail(ERROR_INVALID_ADDRESS, FALSE);
    };
    let ok = match kind {
        MEM_RELEASE => size == 0 && addr == base && v.release(base),
        MEM_DECOMMIT if size == 0 => addr == base && v.decommit(base, region_size),
        MEM_DECOMMIT => {
            let start = addr & !(PAGE - 1);
            v.decommit(start, size as u64 + (addr - start))
        }
        _ => false,
    };
    if ok { TRUE } else { fail(error::INVALID_PARAMETER, FALSE) }
}

/// Changes the protection of committed pages or of pages of the image.
pub(super) extern "win64" fn VirtualProtect(
    addr: u64,
    size: usize,
    protect: u32,
    old: *mut u32,
) -> BOOL {
    let Some(protect) = memory::protection(protect) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    let p = process::get();
    let start = addr & !(PAGE - 1);
    let length = size as u64 + (addr - start);
    let before = if let Some(image) = crate::modules::image_at(addr) {
        image.pages.protect(image.base, start, length, protect)
    } else {
        p.virt.protect(start, length, protect)
    };
    match before {
        Some(before) => {
            store(old, before);
            TRUE
        }
        None => fail(ERROR_INVALID_ADDRESS, FALSE),
    }
}

/// Describes the memory at `addr` (`MEMORY_BASIC_INFORMATION`, 48 bytes).
pub(super) extern "win64" fn VirtualQuery(addr: u64, info: *mut u8, len: usize) -> usize {
    if info.is_null() || len < 48 {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    let page = addr & !(PAGE - 1);
    let p = process::get();
    let image = crate::modules::image_at(addr);
    // (allocation base, region size, state, protection, type)
    let (alloc_base, size, state, protect, kind): (u64, u64, u32, u32, u32) =
        if let Some((image_base, (s, same))) =
            image.and_then(|i| Some((i.base, i.pages.query(page - i.base)?)))
        {
            (image_base, same, MEM_COMMIT, s.protect, 0x100_0000) // MEM_IMAGE
        } else if let Some((base, len, writable)) = crate::mapping::query(addr) {
            let protect = if writable { 0x04 } else { 0x02 }; // PAGE_READWRITE, PAGE_READONLY
            (base, page_up(base + len) - page, MEM_COMMIT, protect, 0x4_0000) // MEM_MAPPED
        } else if let Some((s, same)) = p.virt.query(addr) {
            let base = p.virt.region(addr).map_or(0, |r| r.base);
            let (state, protect) =
                if s.committed { (MEM_COMMIT, s.protect) } else { (MEM_RESERVE, 0) };
            (base, same, state, protect, 0x2_0000) // MEM_PRIVATE
        } else {
            (0, PAGE, 0x1_0000, 0x01, 0) // MEM_FREE, PAGE_NOACCESS
        };
    let mut b = [0u8; 48];
    b[0..8].copy_from_slice(&page.to_le_bytes());
    b[8..16].copy_from_slice(&alloc_base.to_le_bytes());
    b[16..20].copy_from_slice(&(if alloc_base == 0 { 0u32 } else { protect }).to_le_bytes());
    b[24..32].copy_from_slice(&size.to_le_bytes());
    b[32..36].copy_from_slice(&state.to_le_bytes());
    b[36..40].copy_from_slice(&protect.to_le_bytes());
    b[40..44].copy_from_slice(&kind.to_le_bytes());
    // SAFETY: the program passed at least 48 bytes.
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), info, 48) };
    48
}

// ---- Thread-local storage --------------------------------------------------

const TLS_OUT_OF_INDEXES: u32 = u32::MAX;

pub(super) extern "win64" fn TlsAlloc() -> u32 {
    let used = &mut process::get().tls_used;
    match used.iter().position(|u| !u) {
        Some(i) => {
            used[i] = true;
            process::tls_set(i, 0);
            i as u32
        }
        None => fail(error::NOT_ENOUGH_MEMORY, TLS_OUT_OF_INDEXES),
    }
}

pub(super) extern "win64" fn TlsFree(slot: u32) -> BOOL {
    let used = &mut process::get().tls_used;
    match used.get_mut(slot as usize) {
        Some(u) if *u => {
            *u = false;
            crate::threads::clear_tls_slot(slot as usize);
            TRUE
        }
        _ => fail(error::INVALID_PARAMETER, FALSE),
    }
}

pub(super) extern "win64" fn TlsGetValue(slot: u32) -> u64 {
    if !process::get().tls_used.get(slot as usize).copied().unwrap_or(false) {
        return fail(error::INVALID_PARAMETER, 0);
    }
    // Success clears the last error, so that 0 can be told from a failure.
    set_last_error(0);
    process::tls_get(slot as usize)
}

pub(super) extern "win64" fn TlsSetValue(slot: u32, value: u64) -> BOOL {
    if !process::get().tls_used.get(slot as usize).copied().unwrap_or(false) {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    process::tls_set(slot as usize, value);
    TRUE
}

// ---- Time ------------------------------------------------------------------

extern "win64" fn Sleep(ms: u32) {
    if ms == 0 {
        syscall::yield_now();
    } else {
        syscall::sleep_ms(ms as u64);
    }
}

extern "win64" fn GetTickCount() -> u32 {
    syscall::uptime_ms() as u32
}

extern "win64" fn GetTickCount64() -> u64 {
    syscall::uptime_ms()
}

/// The performance counter counts microseconds (the uptime clock has
/// millisecond resolution for now).
extern "win64" fn QueryPerformanceCounter(out: *mut i64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a pointer to a LARGE_INTEGER.
    unsafe { out.write_unaligned(syscall::uptime_ms() as i64 * 1000) };
    TRUE
}

extern "win64" fn QueryPerformanceFrequency(out: *mut i64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: as above.
    unsafe { out.write_unaligned(1_000_000) };
    TRUE
}

/// 100-nanosecond intervals between 1601-01-01 and 1970-01-01.
const EPOCH_1601: u64 = 116_444_736_000_000_000;

pub(super) extern "win64" fn GetSystemTimeAsFileTime(out: *mut u64) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a FILETIME (8 bytes).
        unsafe { out.write_unaligned(EPOCH_1601 + syscall::time_now_ms() * 10_000) };
    }
}

// ---- System information ----------------------------------------------------

/// `SYSTEM_INFO` for an x86-64 machine with the processors FoddiOS runs.
pub(super) extern "win64" fn GetSystemInfo(info: *mut u8) {
    if info.is_null() {
        return;
    }
    let mut b = [0u8; 48];
    b[0..2].copy_from_slice(&9u16.to_le_bytes()); // PROCESSOR_ARCHITECTURE_AMD64
    b[4..8].copy_from_slice(&(PAGE as u32).to_le_bytes());
    b[8..16].copy_from_slice(&0x1_0000u64.to_le_bytes()); // lowest application address
    b[16..24].copy_from_slice(&0x7fff_fffe_ffffu64.to_le_bytes()); // highest
    let cpus = super::sysinfo::processors();
    let mask = if cpus == 64 { u64::MAX } else { (1u64 << cpus) - 1 };
    b[24..32].copy_from_slice(&mask.to_le_bytes()); // active processor mask
    b[32..36].copy_from_slice(&cpus.to_le_bytes()); // number of processors
    b[36..40].copy_from_slice(&8664u32.to_le_bytes()); // PROCESSOR_AMD_X8664
    b[40..44].copy_from_slice(&(crate::layout::GRANULE as u32).to_le_bytes());
    b[44..46].copy_from_slice(&6u16.to_le_bytes()); // processor level
    // SAFETY: the program passed a SYSTEM_INFO (48 bytes).
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), info, 48) };
}

extern "win64" fn GetNativeSystemInfo(info: *mut u8) {
    GetSystemInfo(info)
}

// ---- Local memory and messages ---------------------------------------------

const LMEM_ZEROINIT: u32 = 0x40;

pub(crate) extern "win64" fn LocalAlloc(flags: u32, size: usize) -> *mut u8 {
    HeapAlloc(0, if flags & LMEM_ZEROINIT != 0 { HEAP_ZERO_MEMORY } else { 0 }, size)
}

/// Null on success, the handle itself on failure.
pub(crate) extern "win64" fn LocalFree(mem: *mut u8) -> *mut u8 {
    if mem.is_null() || HEAP.free(mem) { core::ptr::null_mut() } else { mem }
}

// Global and local memory: there is no movable memory, so a handle is
// the block's address and locking it returns the same address.

extern "win64" fn GlobalAlloc(flags: u32, size: usize) -> *mut u8 {
    // GMEM_ZEROINIT is 0x40, like LMEM_ZEROINIT.
    LocalAlloc(flags, size.max(1))
}

extern "win64" fn GlobalFree(mem: *mut u8) -> *mut u8 {
    LocalFree(mem)
}

extern "win64" fn GlobalLock(mem: *mut u8) -> *mut u8 {
    mem
}

extern "win64" fn GlobalUnlock(mem: *mut u8) -> BOOL {
    // FALSE with no error: the block is no longer locked.
    let _ = mem;
    process::set_last_error(0);
    FALSE
}

extern "win64" fn GlobalSize(mem: *mut u8) -> usize {
    HEAP.size(mem).map_or(0, |s| s as usize)
}

extern "win64" fn GlobalReAlloc(mem: *mut u8, size: usize, flags: u32) -> *mut u8 {
    let zero = if flags & LMEM_ZEROINIT != 0 { HEAP_ZERO_MEMORY } else { 0 };
    HeapReAlloc(0, zero, mem, size.max(1))
}

extern "win64" fn LocalLock(mem: *mut u8) -> *mut u8 {
    mem
}

extern "win64" fn LocalUnlock(mem: *mut u8) -> BOOL {
    GlobalUnlock(mem)
}

extern "win64" fn LocalSize(mem: *mut u8) -> usize {
    GlobalSize(mem)
}

extern "win64" fn LocalReAlloc(mem: *mut u8, size: usize, flags: u32) -> *mut u8 {
    GlobalReAlloc(mem, size, flags)
}

const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x100;

/// The text of a system error code. FoddiOS has no message tables yet:
/// every code reads "Error N". With FORMAT_MESSAGE_ALLOCATE_BUFFER the
/// buffer argument receives a `LocalAlloc` block instead.
extern "win64" fn FormatMessageA(
    flags: u32,
    _source: u64,
    code: u32,
    _language: u32,
    buffer: *mut u8,
    size: u32,
    _args: u64,
) -> u32 {
    let text = alloc::format!("Error {code}\r\n");
    let need = text.len() + 1;
    let out = if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let block = LocalAlloc(0, need.max(size as usize));
        if block.is_null() || buffer.is_null() {
            return fail(error::NOT_ENOUGH_MEMORY, 0);
        }
        // SAFETY: with this flag `buffer` is the address of a pointer.
        unsafe { (buffer as *mut *mut u8).write_unaligned(block) };
        block
    } else {
        if buffer.is_null() || (size as usize) < need {
            return fail(error::INSUFFICIENT_BUFFER, 0);
        }
        buffer
    };
    // SAFETY: `out` holds at least `need` bytes.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
    }
    text.len() as u32
}

// ---- Strings and code pages ------------------------------------------------

/// The "ANSI" and OEM code pages are UTF-8, as on Windows set to use UTF-8.
extern "win64" fn GetACP() -> u32 {
    CP_UTF8
}

extern "win64" fn GetOEMCP() -> u32 {
    CP_UTF8
}

/// UTF-8 has no double-byte lead bytes.
extern "win64" fn IsDBCSLeadByte(_c: u8) -> BOOL {
    FALSE
}

extern "win64" fn IsDBCSLeadByteEx(_cp: u32, _c: u8) -> BOOL {
    FALSE
}

extern "win64" fn lstrlenA(text: *const u8) -> i32 {
    // SAFETY: null or a NUL-terminated string.
    unsafe { cstr(text) }.len() as i32
}

extern "win64" fn lstrlenW(text: *const u16) -> i32 {
    // SAFETY: null or a NUL-terminated string.
    unsafe { wstr(text) }.len() as i32
}

const MB_ERR_INVALID_CHARS: u32 = 0x8;

/// Converts text of a code page to UTF-16: the single-byte code pages in
/// `nls` (1252, 28591, 437, 850, 20127) through their tables, everything
/// else (the ANSI and OEM code pages included) as UTF-8.
extern "win64" fn MultiByteToWideChar(
    cp: u32,
    flags: u32,
    src: *const u8,
    len: i32,
    dst: *mut u16,
    cap: i32,
) -> i32 {
    if src.is_null() || len == 0 || cap < 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    // SAFETY: a string of `len` bytes, or NUL-terminated when `len` is -1
    // (the NUL is then converted too).
    let bytes = unsafe {
        if len < 0 {
            let s = cstr(src);
            core::slice::from_raw_parts(src, s.len() + 1)
        } else {
            core::slice::from_raw_parts(src, len as usize)
        }
    };
    let mut out = alloc::vec::Vec::new();
    if let Some(units) = super::nls::decode(cp, bytes) {
        out = units;
    } else {
        let mut rest = bytes;
        while !rest.is_empty() {
            match core::str::from_utf8(rest) {
                Ok(s) => {
                    out.extend(s.encode_utf16());
                    break;
                }
                Err(e) => {
                    let (good, bad) = rest.split_at(e.valid_up_to());
                    // SAFETY: `valid_up_to` bytes are valid UTF-8.
                    out.extend(unsafe { core::str::from_utf8_unchecked(good) }.encode_utf16());
                    if flags & MB_ERR_INVALID_CHARS != 0 {
                        return fail(error::NO_UNICODE_TRANSLATION, 0);
                    }
                    out.push(0xfffd);
                    let skip = e.error_len().unwrap_or(bad.len());
                    rest = &bad[skip..];
                }
            }
        }
    }
    if cap == 0 {
        return out.len() as i32;
    }
    if out.len() > cap as usize || dst.is_null() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program passed room for `cap` units.
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), dst, out.len()) };
    out.len() as i32
}

/// Converts UTF-16 to a code page: the single-byte ones in `nls` with the
/// default character (or '?') for characters they lack, others as UTF-8.
extern "win64" fn WideCharToMultiByte(
    cp: u32,
    _flags: u32,
    src: *const u16,
    len: i32,
    dst: *mut u8,
    cap: i32,
    default: *const u8,
    used_default: *mut i32,
) -> i32 {
    if src.is_null() || len == 0 || cap < 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    // SAFETY: as in MultiByteToWideChar.
    let units = unsafe {
        if len < 0 {
            let s = wstr(src);
            core::slice::from_raw_parts(src, s.len() + 1)
        } else {
            core::slice::from_raw_parts(src, len as usize)
        }
    };
    // SAFETY: null or a pointer to the replacement byte.
    let default = if default.is_null() { b'?' } else { unsafe { *default } };
    let (out, defaulted) = super::nls::encode(cp, units, default).unwrap_or_else(|| {
        let mut out = alloc::vec::Vec::new();
        for c in core::char::decode_utf16(units.iter().copied()) {
            let c = c.unwrap_or(char::REPLACEMENT_CHARACTER);
            let mut b = [0u8; 4];
            out.extend_from_slice(c.encode_utf8(&mut b).as_bytes());
        }
        (out, false)
    });
    if !used_default.is_null() {
        // SAFETY: a pointer to a BOOL.
        unsafe { used_default.write_unaligned(defaulted as i32) };
    }
    if cap == 0 {
        return out.len() as i32;
    }
    if out.len() > cap as usize || dst.is_null() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program passed room for `cap` bytes.
    unsafe { core::ptr::copy_nonoverlapping(out.as_ptr(), dst, out.len()) };
    out.len() as i32
}
