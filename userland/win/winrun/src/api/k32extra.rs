//! KERNEL32.dll: functions large programs built with Microsoft's tools
//! import (Chromium's content_shell first, ADR-0133), from Microsoft's
//! public documentation of each. Many answer for this process only, as
//! FoddiOS gives a Windows program no access to another one's memory or
//! threads; those say so with an error instead of pretending.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{self as k32, fail};
use crate::process::{self, CURRENT_PROCESS};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::{println, syscall};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_NO_MORE_ITEMS: u32 = 259;
const ERROR_NOT_FOUND: u32 = 1168;
const ERROR_GEN_FAILURE: u32 = 31;

exports! {
    AddVectoredExceptionHandler, AllocConsole, AreFileApisANSI, AttachConsole,
    CheckRemoteDebuggerPresent, ClearCommError, CreateRemoteThread, CreateToolhelp32Snapshot,
    DebugBreak, DecodePointer, DeviceIoControl, DiscardVirtualMemory, EncodePointer,
    EnumSystemLocalesEx, OpenProcess, SetThreadDescription, GetThreadDescription, IsWow64Process2,
    FlsGetValue2, CompareObjectHandles, QueryInterruptTimePrecise,
    QueryUnbiasedInterruptTimePrecise, QueryInterruptTime, RoInitialize, RoUninitialize, RoGetActivationFactory,
    RoActivateInstance, WindowsCreateString, WindowsCreateStringReference, WindowsDeleteString,
    WindowsGetStringRawBuffer, WindowsGetStringLen, CallNtPowerInformation, PowerDeterminePlatformRoleEx, EnumSystemLocalesW, EscapeCommFunction, FlsAlloc, FlsFree, FlsGetValue,
    FlsSetValue, FormatMessageW, FreeLibraryAndExitThread, GetCommModemStatus, GetCommState,
    GetCurrentProcessorNumberEx, GetCurrentThreadStackLimits, GetGeoInfoW, GetLongPathNameW,
    GetNamedPipeClientProcessId, GetNamedPipeServerProcessId, GetPackagePathByFullName,
    GetPackagesByPackageFamily, GetPriorityClass, GetPrivateProfileStringW,
    GetProcessAffinityMask, GetProcessHandleCount, GetProcessHeaps, GetProcessInformation,
    GetProcessMitigationPolicy, GetProcessTimes, GetProductInfo, GetStringTypeW,
    GetSystemPowerStatus, GetThreadContext, VirtualQueryEx, Wow64GetThreadContext, GetThreadGroupAffinity, GetThreadPreferredUILanguages,
    GetThreadPriorityBoost, GetThreadTimes, GetUserGeoID, GetVolumeInformationByHandleW,
    GetVolumePathNameW, HeapCompact, HeapLock, HeapSetInformation, HeapUnlock, HeapValidate,
    HeapWalk, IsThreadAFiber, IsWow64Process, K32EnumProcessModules, K32GetModuleFileNameExA,
    K32GetModuleInformation, K32GetPerformanceInfo, K32GetProcessMemoryInfo, K32QueryWorkingSetEx,
    OpenThread, PowerClearRequest, PowerCreateRequest, PowerSetRequest, PrefetchVirtualMemory,
    Process32FirstW, Process32NextW, PurgeComm, QueryFullProcessImageNameW, QueryProcessCycleTime,
    QueryThreadCycleTime, ReadDirectoryChangesW, ReadProcessMemory, RemoveVectoredExceptionHandler,
    ReplaceFileW, ResolveLocaleName, RtlAddFunctionTable, RtlCaptureStackBackTrace,
    RtlDeleteFunctionTable, RtlPcToFileHeader, SetCommState, SetCommTimeouts,
    SetDefaultDllDirectories, SetErrorMode, SetPriorityClass, SetProcessInformation,
    SetProcessMitigationPolicy, SetProcessShutdownParameters, SetThreadAffinityMask,
    SetThreadInformation, SetThreadPriorityBoost, SetThreadStackGuarantee, SuspendThread,
    TransactNamedPipe, VirtualAllocEx, VirtualFreeEx, VirtualLock, VirtualProtectEx,
    VirtualUnlock, WerRegisterRuntimeExceptionModule, WriteProcessMemory,
}

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for a T.
        unsafe { out.write_unaligned(v) };
    }
}

/// Whether `h` names this process.
fn own_process(h: u64) -> bool {
    h == CURRENT_PROCESS
}

// ---- Fiber-local storage ---------------------------------------------------
//
// winrun has no fibers, so fiber-local storage is thread-local storage. The
// callback a slot is made with is not called when a thread ends.

extern "win64" fn FlsAlloc(_callback: u64) -> u32 {
    k32::TlsAlloc()
}

extern "win64" fn FlsFree(slot: u32) -> BOOL {
    k32::TlsFree(slot)
}

extern "win64" fn FlsGetValue(slot: u32) -> u64 {
    k32::TlsGetValue(slot)
}

extern "win64" fn FlsSetValue(slot: u32, value: u64) -> BOOL {
    k32::TlsSetValue(slot, value)
}

extern "win64" fn IsThreadAFiber() -> BOOL {
    FALSE
}

// ---- Pointers, errors, debugging -------------------------------------------

/// Encoding hides a pointer from other code; within one process the
/// identity is a valid encoding, as long as decoding is the identity too.
extern "win64" fn EncodePointer(p: u64) -> u64 {
    p
}

extern "win64" fn DecodePointer(p: u64) -> u64 {
    p
}

static ERROR_MODE: AtomicU32 = AtomicU32::new(0);

extern "win64" fn SetErrorMode(mode: u32) -> u32 {
    ERROR_MODE.swap(mode, Ordering::Relaxed)
}

/// File functions take UTF-8 as their "ANSI" code page.
extern "win64" fn AreFileApisANSI() -> BOOL {
    TRUE
}

extern "win64" fn DebugBreak() {
    println!("winrun: {}: DebugBreak called; there is no debugger", process::get().name);
}

extern "win64" fn CheckRemoteDebuggerPresent(_process: u64, present: *mut BOOL) -> BOOL {
    put(present, FALSE);
    TRUE
}

/// Vectored handlers are kept but not called yet: exceptions go to the
/// frame-based handlers only.
extern "win64" fn AddVectoredExceptionHandler(_first: u32, handler: u64) -> u64 {
    if handler == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    handler
}

extern "win64" fn RemoveVectoredExceptionHandler(handle: u64) -> u32 {
    (handle != 0) as u32
}

extern "win64" fn WerRegisterRuntimeExceptionModule(_dll: u64, _context: u64) -> u32 {
    0
}

/// The text of a system error code, as FormatMessageA gives it.
extern "win64" fn FormatMessageW(
    flags: u32,
    _source: u64,
    code: u32,
    _language: u32,
    buffer: *mut u16,
    size: u32,
    _args: u64,
) -> u32 {
    const FORMAT_MESSAGE_ALLOCATE_BUFFER: u32 = 0x100;
    let text: Vec<u16> = alloc::format!("Error {code}\r\n").encode_utf16().collect();
    let need = text.len() + 1;
    let out = if flags & FORMAT_MESSAGE_ALLOCATE_BUFFER != 0 {
        let block = k32::LocalAlloc(0, (need * 2).max(size as usize * 2)) as *mut u16;
        if block.is_null() || buffer.is_null() {
            return fail(error::NOT_ENOUGH_MEMORY, 0);
        }
        // SAFETY: with this flag `buffer` is the address of a pointer.
        unsafe { (buffer as *mut *mut u16).write_unaligned(block) };
        block
    } else {
        if buffer.is_null() || (size as usize) < need {
            return fail(error::INSUFFICIENT_BUFFER, 0);
        }
        buffer
    };
    // SAFETY: `out` holds at least `need` UTF-16 units.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), out, text.len());
        out.add(text.len()).write(0);
    }
    text.len() as u32
}

// ---- Threads and processes -------------------------------------------------

extern "win64" fn GetCurrentProcessorNumberEx(out: *mut u32) {
    // PROCESSOR_NUMBER: group (WORD), number (BYTE), reserved (BYTE).
    put(out, 0);
}

/// The stack of the calling thread, from its thread information block
/// (StackLimit at gs:[0x10], StackBase at gs:[0x8]).
extern "win64" fn GetCurrentThreadStackLimits(low: *mut u64, high: *mut u64) {
    let (base, limit): (u64, u64);
    // SAFETY: winrun points gs at the thread's TEB, whose first fields are
    // the exception list, the stack base and the stack limit.
    unsafe {
        core::arch::asm!("mov {}, gs:[0x8]", out(reg) base, options(nostack, readonly, preserves_flags));
        core::arch::asm!("mov {}, gs:[0x10]", out(reg) limit, options(nostack, readonly, preserves_flags));
    }
    put(low, limit);
    put(high, base);
}

extern "win64" fn GetPriorityClass(_process: u64) -> u32 {
    0x20 // NORMAL_PRIORITY_CLASS
}

extern "win64" fn SetPriorityClass(_process: u64, _class: u32) -> BOOL {
    TRUE
}

extern "win64" fn GetThreadPriorityBoost(_thread: u64, disabled: *mut BOOL) -> BOOL {
    put(disabled, FALSE);
    TRUE
}

extern "win64" fn SetThreadPriorityBoost(_thread: u64, _disable: BOOL) -> BOOL {
    TRUE
}

fn all_processors() -> u64 {
    let n = super::sysinfo::processors().clamp(1, 64);
    if n == 64 { u64::MAX } else { (1u64 << n) - 1 }
}

extern "win64" fn GetProcessAffinityMask(_process: u64, mask: *mut u64, system: *mut u64) -> BOOL {
    put(mask, all_processors());
    put(system, all_processors());
    TRUE
}

/// Returns the previous mask; the scheduler is not told.
extern "win64" fn SetThreadAffinityMask(_thread: u64, mask: u64) -> u64 {
    if mask & all_processors() == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    all_processors()
}

extern "win64" fn GetThreadGroupAffinity(_thread: u64, out: *mut u64) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // GROUP_AFFINITY: mask, group (WORD), reserved (3 WORDs).
    // SAFETY: the program passed a GROUP_AFFINITY (16 bytes).
    unsafe {
        out.write_unaligned(all_processors());
        out.add(1).write_unaligned(0);
    }
    TRUE
}

extern "win64" fn SetThreadInformation(_thread: u64, _class: u32, _info: u64, _size: u32) -> BOOL {
    TRUE
}

extern "win64" fn SetThreadStackGuarantee(size: *mut u32) -> BOOL {
    put(size, 0);
    TRUE
}

/// The time the process started and the time it ran: FoddiOS does not
/// count CPU time per Windows thread yet, so kernel and user time are 0.
fn times(creation: *mut u64, exit: *mut u64, kernel: *mut u64, user: *mut u64) -> BOOL {
    let mut now = 0u64;
    k32::GetSystemTimeAsFileTime(&mut now);
    let since = syscall::uptime_ms().saturating_sub(process::STARTED_MS.load(Ordering::Relaxed));
    put(creation, now.saturating_sub(since * 10_000));
    put(exit, 0);
    put(kernel, 0);
    put(user, 0);
    TRUE
}

extern "win64" fn GetProcessTimes(
    _p: u64,
    c: *mut u64,
    e: *mut u64,
    k: *mut u64,
    u: *mut u64,
) -> BOOL {
    times(c, e, k, u)
}

extern "win64" fn GetThreadTimes(
    _t: u64,
    c: *mut u64,
    e: *mut u64,
    k: *mut u64,
    u: *mut u64,
) -> BOOL {
    times(c, e, k, u)
}

extern "win64" fn QueryProcessCycleTime(_process: u64, cycles: *mut u64) -> BOOL {
    put(cycles, 0);
    TRUE
}

extern "win64" fn QueryThreadCycleTime(_thread: u64, cycles: *mut u64) -> BOOL {
    put(cycles, 0);
    TRUE
}

extern "win64" fn GetProcessHandleCount(_process: u64, count: *mut u32) -> BOOL {
    put(count, crate::files::open_handles().len() as u32);
    TRUE
}

extern "win64" fn GetProcessInformation(_p: u64, _class: u32, _info: u64, _size: u32) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

extern "win64" fn SetProcessInformation(_p: u64, _class: u32, _info: u64, _size: u32) -> BOOL {
    TRUE
}

/// No mitigation policy is on; the structures read as zero.
extern "win64" fn GetProcessMitigationPolicy(
    _p: u64,
    _policy: u32,
    buf: *mut u8,
    size: usize,
) -> BOOL {
    if buf.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed `size` writable bytes.
    unsafe { core::ptr::write_bytes(buf, 0, size) };
    TRUE
}

/// Accepted; FoddiOS does not enforce Windows mitigation policies.
extern "win64" fn SetProcessMitigationPolicy(_policy: u32, _buf: u64, _size: usize) -> BOOL {
    TRUE
}

extern "win64" fn SetProcessShutdownParameters(_level: u32, _flags: u32) -> BOOL {
    TRUE
}

extern "win64" fn SetDefaultDllDirectories(_flags: u32) -> BOOL {
    TRUE
}

extern "win64" fn IsWow64Process(_process: u64, wow: *mut BOOL) -> BOOL {
    put(wow, FALSE);
    TRUE
}

/// This process's own threads only, by id.
extern "win64" fn OpenThread(_access: u32, _inherit: BOOL, thread: u32) -> u64 {
    let _ = thread;
    fail(error::INVALID_PARAMETER, 0)
}

/// Threads are not suspended once they run.
extern "win64" fn SuspendThread(_thread: u64) -> u32 {
    fail(error::NOT_SUPPORTED, u32::MAX)
}

extern "win64" fn GetThreadContext(_thread: u64, _context: u64) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

/// A 64-bit process has no WOW64 threads to read.
extern "win64" fn Wow64GetThreadContext(_thread: u64, _context: u64) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

/// `VirtualQueryEx`: this process's memory, as `VirtualQuery` reports it;
/// other processes' memory cannot be read from here.
extern "win64" fn VirtualQueryEx(process: u64, addr: u64, info: *mut u8, len: usize) -> usize {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, 0);
    }
    k32::VirtualQuery(addr, info, len)
}

extern "win64" fn FreeLibraryAndExitThread(module: u64, code: u32) -> ! {
    k32::FreeLibrary(module);
    super::synch::ExitThread(code)
}

extern "win64" fn QueryFullProcessImageNameW(
    process: u64,
    _flags: u32,
    buf: *mut u16,
    size: *mut u32,
) -> BOOL {
    if !own_process(process) || size.is_null() {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    // SAFETY: the program passed the size of `buf`.
    let cap = unsafe { size.read_unaligned() };
    let n = k32::GetModuleFileNameW(0, buf, cap);
    if n == 0 || n >= cap {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    put(size, n);
    TRUE
}

// ---- Memory of a process ---------------------------------------------------

extern "win64" fn VirtualAllocEx(
    process: u64,
    addr: u64,
    size: usize,
    kind: u32,
    protect: u32,
) -> u64 {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, 0);
    }
    k32::VirtualAlloc(addr, size, kind, protect)
}

extern "win64" fn VirtualFreeEx(process: u64, addr: u64, size: usize, kind: u32) -> BOOL {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    k32::VirtualFree(addr, size, kind)
}

extern "win64" fn VirtualProtectEx(
    process: u64,
    addr: u64,
    size: usize,
    protect: u32,
    old: *mut u32,
) -> BOOL {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    k32::VirtualProtect(addr, size, protect, old)
}

fn copy_own(process: u64, from: u64, to: u64, size: usize, done: *mut usize) -> BOOL {
    put(done, 0);
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    // SAFETY: the program names `size` bytes of its own memory at both
    // addresses.
    unsafe { core::ptr::copy(from as *const u8, to as *mut u8, size) };
    put(done, size);
    TRUE
}

extern "win64" fn ReadProcessMemory(
    process: u64,
    addr: u64,
    buf: u64,
    size: usize,
    done: *mut usize,
) -> BOOL {
    copy_own(process, addr, buf, size, done)
}

extern "win64" fn WriteProcessMemory(
    process: u64,
    addr: u64,
    buf: u64,
    size: usize,
    done: *mut usize,
) -> BOOL {
    copy_own(process, buf, addr, size, done)
}

extern "win64" fn CreateRemoteThread(
    process: u64,
    sec: u64,
    stack: u64,
    start: u64,
    param: u64,
    flags: u32,
    id: *mut u32,
) -> u64 {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, 0);
    }
    super::synch::CreateThread(sec, stack, start, param, flags, id)
}

/// Memory is always resident: locking, discarding and prefetching change
/// nothing.
extern "win64" fn VirtualLock(_addr: u64, _size: usize) -> BOOL {
    TRUE
}

extern "win64" fn VirtualUnlock(_addr: u64, _size: usize) -> BOOL {
    TRUE
}

extern "win64" fn DiscardVirtualMemory(_addr: u64, _size: usize) -> u32 {
    0
}

extern "win64" fn PrefetchVirtualMemory(
    _process: u64,
    _count: usize,
    _entries: u64,
    _flags: u32,
) -> BOOL {
    TRUE
}

/// `PROCESS_MEMORY_COUNTERS`: cb, page faults, then sizes; the committed
/// memory stands for the working set and the private bytes.
extern "win64" fn K32GetProcessMemoryInfo(process: u64, out: *mut u8, cb: u32) -> BOOL {
    if !own_process(process) || out.is_null() || cb < 72 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let used = process::get().virt.committed();
    // SAFETY: the program passed `cb` (at least 72) bytes.
    unsafe {
        core::ptr::write_bytes(out, 0, cb as usize);
        (out as *mut u32).write_unaligned(cb.min(80));
        for at in [8usize, 16, 56, 64] {
            (out.add(at) as *mut u64).write_unaligned(used);
        }
        if cb >= 80 {
            (out.add(72) as *mut u64).write_unaligned(used);
        }
    }
    TRUE
}

/// `PERFORMANCE_INFORMATION`, in pages of 4 KiB.
extern "win64" fn K32GetPerformanceInfo(out: *mut u8, cb: u32) -> BOOL {
    if out.is_null() || cb < 104 {
        return fail(error::BAD_LENGTH, FALSE);
    }
    let info = libfoddi::system::info();
    let pages = |b: u64| b / 4096;
    let (total, free) = (pages(info.total_ram), pages(info.free_ram.min(info.total_ram)));
    // SAFETY: the program passed `cb` (at least 104) bytes.
    unsafe {
        core::ptr::write_bytes(out, 0, cb as usize);
        (out as *mut u32).write_unaligned(104);
        let w = |at: usize, v: u64| (out.add(at) as *mut u64).write_unaligned(v);
        w(8, total - free); // CommitTotal
        w(16, total); // CommitLimit
        w(24, total); // CommitPeak
        w(32, total); // PhysicalTotal
        w(40, free); // PhysicalAvailable
        w(80, 4096); // PageSize
        (out.add(88) as *mut u32).write_unaligned(0); // HandleCount
        (out.add(92) as *mut u32).write_unaligned(1); // ProcessCount
        (out.add(96) as *mut u32).write_unaligned(1); // ThreadCount
    }
    TRUE
}

extern "win64" fn K32QueryWorkingSetEx(_process: u64, _buf: u64, _size: u32) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

/// The program and its DLLs: module handles are their base addresses.
fn modules() -> Vec<(u64, u64, u64)> {
    let p = process::get();
    let mut list = alloc::vec![(p.image_base, p.image_size, 0)];
    list.extend(p.dlls.iter().map(|m| (m.base, m.size, m.entry)));
    list
}

extern "win64" fn K32EnumProcessModules(
    process: u64,
    out: *mut u64,
    cb: u32,
    needed: *mut u32,
) -> BOOL {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    let list = modules();
    put(needed, (list.len() * 8) as u32);
    for (i, m) in list.iter().enumerate().take(cb as usize / 8) {
        // SAFETY: the program passed `cb` bytes for module handles.
        unsafe { out.add(i).write_unaligned(m.0) };
    }
    TRUE
}

extern "win64" fn K32GetModuleInformation(
    process: u64,
    module: u64,
    out: *mut u64,
    cb: u32,
) -> BOOL {
    if !own_process(process) || out.is_null() || cb < 24 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let module = if module == 0 { process::get().image_base } else { module };
    let Some(&(base, size, entry)) = modules().iter().find(|m| m.0 == module) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    // SAFETY: MODULEINFO: base, size (DWORD, padded), entry point.
    unsafe {
        out.write_unaligned(base);
        out.add(1).write_unaligned(size);
        out.add(2).write_unaligned(entry);
    }
    TRUE
}

extern "win64" fn K32GetModuleFileNameExA(
    process: u64,
    module: u64,
    buf: *mut u8,
    size: u32,
) -> u32 {
    if !own_process(process) {
        return fail(error::ACCESS_DENIED, 0);
    }
    k32::GetModuleFileNameA(module, buf, size)
}

/// The image that contains `pc`, as its base address.
extern "win64" fn RtlPcToFileHeader(pc: u64, base: *mut u64) -> u64 {
    let b = crate::modules::image_at(pc).map_or(0, |i| i.base);
    put(base, b);
    b
}

/// No stack walk yet: no frames.
extern "win64" fn RtlCaptureStackBackTrace(
    _skip: u32,
    _count: u32,
    _frames: u64,
    hash: *mut u32,
) -> u16 {
    put(hash, 0);
    0
}

/// Unwind tables of generated code (V8's) are accepted; exceptions in such
/// code are not unwound through them yet.
extern "win64" fn RtlAddFunctionTable(_table: u64, _count: u32, _base: u64) -> u8 {
    1
}

extern "win64" fn RtlDeleteFunctionTable(_table: u64) -> u8 {
    1
}

// ---- Heaps -----------------------------------------------------------------

extern "win64" fn GetProcessHeaps(count: u32, out: *mut u64) -> u32 {
    if count >= 1 {
        put(out, k32::GetProcessHeap());
    }
    1
}

extern "win64" fn HeapSetInformation(_heap: u64, _class: u32, _info: u64, _size: usize) -> BOOL {
    TRUE
}

extern "win64" fn HeapCompact(_heap: u64, _flags: u32) -> usize {
    0x1_0000
}

extern "win64" fn HeapLock(_heap: u64) -> BOOL {
    TRUE
}

extern "win64" fn HeapUnlock(_heap: u64) -> BOOL {
    TRUE
}

extern "win64" fn HeapValidate(_heap: u64, _flags: u32, _block: u64) -> BOOL {
    TRUE
}

extern "win64" fn HeapWalk(_heap: u64, _entry: u64) -> BOOL {
    fail(ERROR_NO_MORE_ITEMS, FALSE)
}

// ---- System, power, locales ------------------------------------------------

extern "win64" fn GetProductInfo(
    _major: u32,
    _minor: u32,
    _sp_major: u32,
    _sp_minor: u32,
    kind: *mut u32,
) -> BOOL {
    put(kind, 0x30); // PRODUCT_PROFESSIONAL
    TRUE
}

/// `SYSTEM_POWER_STATUS`: on mains power, no battery.
extern "win64" fn GetSystemPowerStatus(out: *mut u8) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a SYSTEM_POWER_STATUS (12 bytes).
    unsafe {
        out.write(1); // ACLineStatus
        out.add(1).write(128); // BatteryFlag: no battery
        out.add(2).write(255); // BatteryLifePercent: unknown
        out.add(3).write(0);
        (out.add(4) as *mut u32).write_unaligned(u32::MAX);
        (out.add(8) as *mut u32).write_unaligned(u32::MAX);
    }
    TRUE
}

/// Power requests keep nothing awake: FoddiOS does not sleep on its own.
extern "win64" fn PowerCreateRequest(_context: u64) -> u64 {
    super::synch::create_event(true, false, None)
}

extern "win64" fn PowerSetRequest(_request: u64, _kind: u32) -> BOOL {
    TRUE
}

extern "win64" fn PowerClearRequest(_request: u64, _kind: u32) -> BOOL {
    TRUE
}

extern "win64" fn GetThreadPreferredUILanguages(
    flags: u32,
    count: *mut u32,
    out: u64,
    cap: *mut u32,
) -> BOOL {
    super::nls::GetUserPreferredUILanguages(flags & 0xC, count, out, cap)
}

/// GEO_ID of the United States; FoddiOS keeps no region setting yet.
extern "win64" fn GetUserGeoID(_class: u32) -> u32 {
    244
}

extern "win64" fn GetGeoInfoW(_geo: u32, _kind: u32, _out: u64, _size: i32, _lang: u16) -> i32 {
    fail(error::INVALID_PARAMETER, 0)
}

/// The locales of the interface (English and Italian).
const LOCALES: [(&str, &str); 2] = [("en-US", "00000409"), ("it-IT", "00000410")];

extern "win64" fn EnumSystemLocalesEx(
    callback: extern "win64" fn(*const u16, u32, u64) -> BOOL,
    _flags: u32,
    param: u64,
    _reserved: u64,
) -> BOOL {
    for (name, _) in LOCALES {
        let w: Vec<u16> = name.encode_utf16().chain([0]).collect();
        if callback(w.as_ptr(), 1, param) == 0 {
            break;
        }
    }
    TRUE
}

extern "win64" fn EnumSystemLocalesW(
    callback: extern "win64" fn(*const u16) -> BOOL,
    _flags: u32,
) -> BOOL {
    for (_, id) in LOCALES {
        let w: Vec<u16> = id.encode_utf16().chain([0]).collect();
        if callback(w.as_ptr()) == 0 {
            break;
        }
    }
    TRUE
}

extern "win64" fn ResolveLocaleName(name: *const u16, out: *mut u16, size: i32) -> i32 {
    let text = if name.is_null() { "en-US".into() } else { super::fileapi::w(name) };
    let resolved = LOCALES
        .iter()
        .find(|(n, _)| {
            n.eq_ignore_ascii_case(&text)
                || n[..2].eq_ignore_ascii_case(text.get(..2).unwrap_or(""))
        })
        .map_or("en-US", |l| l.0);
    let w: Vec<u16> = resolved.encode_utf16().chain([0]).collect();
    if out.is_null() || size < w.len() as i32 {
        return if out.is_null() { w.len() as i32 } else { fail(error::INSUFFICIENT_BUFFER, 0) };
    }
    // SAFETY: the program passed `size` UTF-16 units.
    unsafe { core::ptr::copy_nonoverlapping(w.as_ptr(), out, w.len()) };
    w.len() as i32
}

/// Character types (`CT_CTYPE1`, `CT_CTYPE2`, `CT_CTYPE3`) for basic
/// classes; letters and digits beyond ASCII count as letters.
extern "win64" fn GetStringTypeW(kind: u32, text: *const u16, len: i32, out: *mut u16) -> BOOL {
    if text.is_null() || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let n = if len < 0 {
        // SAFETY: a NUL-terminated string when the length is -1.
        unsafe { super::wstr(text) }.len() + 1
    } else {
        len as usize
    };
    for i in 0..n {
        // SAFETY: the program passed `n` units in and room for `n` out.
        let c = unsafe { text.add(i).read_unaligned() };
        let ch = char::from_u32(c as u32).unwrap_or('\u{fffd}');
        let v: u16 = match kind {
            1 => {
                let mut t = 0;
                if ch.is_uppercase() {
                    t |= 0x1;
                }
                if ch.is_lowercase() {
                    t |= 0x2;
                }
                if ch.is_ascii_digit() {
                    t |= 0x4;
                }
                if ch.is_whitespace() {
                    t |= 0x8;
                }
                if ch.is_ascii_punctuation() {
                    t |= 0x10;
                }
                if ch.is_control() {
                    t |= 0x20;
                }
                if ch == ' ' || ch == '\t' {
                    t |= 0x40;
                }
                if ch.is_ascii_hexdigit() {
                    t |= 0x80;
                }
                if ch.is_alphabetic() {
                    t |= 0x100;
                }
                if c != 0 {
                    t |= 0x200; // C1_DEFINED
                }
                t
            }
            2 => {
                if ch.is_ascii_digit() {
                    3 // C2_EUROPENUMBER
                } else if ch.is_whitespace() {
                    10 // C2_WHITESPACE
                } else {
                    1 // C2_LEFTTORIGHT
                }
            }
            _ => 0,
        };
        // SAFETY: as above.
        unsafe { out.add(i).write_unaligned(v) };
    }
    TRUE
}

/// No .ini files: every value is the default.
extern "win64" fn GetPrivateProfileStringW(
    _app: u64,
    _key: u64,
    default: *const u16,
    out: *mut u16,
    size: u32,
    _file: u64,
) -> u32 {
    if out.is_null() || size == 0 {
        return 0;
    }
    let d: &[u16] = if default.is_null() { &[] } else { unsafe { super::wstr(default) } };
    let n = d.len().min(size as usize - 1);
    // SAFETY: `out` holds `size` units.
    unsafe {
        core::ptr::copy_nonoverlapping(d.as_ptr(), out, n);
        out.add(n).write(0);
    }
    n as u32
}

// ---- Files and volumes -----------------------------------------------------

/// Paths have long names already: the long form is the path itself.
extern "win64" fn GetLongPathNameW(path: *const u16, out: *mut u16, size: u32) -> u32 {
    if path.is_null() {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let p = super::fileapi::w(path);
    if crate::files::stat(&p).is_err() {
        return fail(error::FILE_NOT_FOUND, 0);
    }
    let units: Vec<u16> = p.encode_utf16().collect();
    k32::copy_out(&units, out, size)
}

extern "win64" fn GetVolumePathNameW(path: *const u16, out: *mut u16, size: u32) -> BOOL {
    if path.is_null() || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let p = super::fileapi::w(path);
    let root = match p.as_bytes() {
        [d, b':', ..] if d.is_ascii_alphabetic() => alloc::format!("{}:\\", *d as char),
        _ => "C:\\".into(),
    };
    let units: Vec<u16> = root.encode_utf16().chain([0]).collect();
    if (size as usize) < units.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: `out` holds `size` units.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len()) };
    TRUE
}

/// The volume of drive C:, whatever file the handle is.
#[allow(clippy::too_many_arguments)]
extern "win64" fn GetVolumeInformationByHandleW(
    _file: u64,
    label: *mut u16,
    label_size: u32,
    serial: *mut u32,
    max_component: *mut u32,
    flags: *mut u32,
    fs_name: *mut u16,
    fs_size: u32,
) -> BOOL {
    let root: Vec<u16> = "C:\\".encode_utf16().chain([0]).collect();
    super::fileinfo::GetVolumeInformationW(
        root.as_ptr(),
        label,
        label_size,
        serial,
        max_component,
        flags,
        fs_name,
        fs_size,
    )
}

/// `ReplaceFile` without a backup moves the replacement over the file.
extern "win64" fn ReplaceFileW(
    replaced: *const u16,
    replacement: *const u16,
    backup: *const u16,
    _flags: u32,
    _exclude: u64,
    _reserved: u64,
) -> BOOL {
    const MOVEFILE_REPLACE_EXISTING: u32 = 1;
    const ERROR_UNABLE_TO_MOVE_REPLACEMENT: u32 = 1176;
    if replaced.is_null() || replacement.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    if backup.is_null() {
        return super::fileapi::MoveFileExW(replacement, replaced, MOVEFILE_REPLACE_EXISTING);
    }
    // With a backup: the replaced file becomes the backup, then the
    // replacement takes its name; if that fails, the original comes back.
    let (old, new, keep) =
        (super::fileapi::w(replaced), super::fileapi::w(replacement), super::fileapi::w(backup));
    if let Err(e) = crate::files::rename(&old, &keep, true) {
        return fail(e, FALSE);
    }
    if crate::files::rename(&new, &old, false).is_err() {
        let _ = crate::files::rename(&keep, &old, false);
        return fail(ERROR_UNABLE_TO_MOVE_REPLACEMENT, FALSE);
    }
    TRUE
}

extern "win64" fn ReadDirectoryChangesW(
    _dir: u64,
    _buf: u64,
    _size: u32,
    _subtree: BOOL,
    _filter: u32,
    _ret: u64,
    _overlapped: u64,
    _routine: u64,
) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

extern "win64" fn DeviceIoControl(
    _device: u64,
    _code: u32,
    _in: u64,
    _in_size: u32,
    _out: u64,
    _out_size: u32,
    _ret: u64,
    _overlapped: u64,
) -> BOOL {
    fail(ERROR_INVALID_FUNCTION, FALSE)
}

/// One write, then one read, on a named pipe.
extern "win64" fn TransactNamedPipe(
    pipe: u64,
    data: *const u8,
    size: u32,
    out: *mut u8,
    out_size: u32,
    read: *mut u32,
    overlapped: u64,
) -> BOOL {
    if overlapped != 0 {
        return fail(error::NOT_SUPPORTED, FALSE);
    }
    let mut written = 0;
    if super::fileapi::WriteFile(pipe, data, size, &mut written, 0) == 0 {
        return FALSE;
    }
    super::fileapi::ReadFile(pipe, out, out_size, read, 0)
}

extern "win64" fn GetNamedPipeClientProcessId(_pipe: u64, _pid: *mut u32) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

extern "win64" fn GetNamedPipeServerProcessId(_pipe: u64, _pid: *mut u32) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

// ---- Serial ports (there are none for Windows programs) -------------------

extern "win64" fn ClearCommError(_f: u64, _errors: u64, _stat: u64) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn EscapeCommFunction(_f: u64, _func: u32) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn GetCommModemStatus(_f: u64, _stat: u64) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn GetCommState(_f: u64, _dcb: u64) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn SetCommState(_f: u64, _dcb: u64) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn SetCommTimeouts(_f: u64, _t: u64) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

extern "win64" fn PurgeComm(_f: u64, _flags: u32) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

// ---- Consoles, packages, process lists -------------------------------------

/// The program has the console winrun gave it (or none to attach to).
extern "win64" fn AllocConsole() -> BOOL {
    fail(error::ACCESS_DENIED, FALSE)
}

extern "win64" fn AttachConsole(_pid: u32) -> BOOL {
    fail(error::INVALID_HANDLE, FALSE)
}

/// Programs are not installed as packages.
extern "win64" fn GetPackagePathByFullName(_name: u64, _len: *mut u32, _path: u64) -> i32 {
    ERROR_NOT_FOUND as i32
}

extern "win64" fn GetPackagesByPackageFamily(
    _family: u64,
    count: *mut u32,
    _names: u64,
    len: *mut u32,
    _buf: u64,
) -> i32 {
    put(count, 0);
    put(len, 0);
    0
}

/// No snapshot of other processes yet.
extern "win64" fn CreateToolhelp32Snapshot(_flags: u32, _pid: u32) -> u64 {
    fail(error::NOT_SUPPORTED, INVALID_HANDLE_VALUE)
}

extern "win64" fn Process32FirstW(_snapshot: u64, _entry: u64) -> BOOL {
    fail(ERROR_GEN_FAILURE, FALSE)
}

extern "win64" fn Process32NextW(_snapshot: u64, _entry: u64) -> BOOL {
    fail(ERROR_GEN_FAILURE, FALSE)
}

/// Opens a process by id. Only this process itself can be opened: FoddiOS
/// gives a Windows program no access to another one (ADR-0133).
extern "win64" fn OpenProcess(_access: u32, inherit: BOOL, pid: u32) -> u64 {
    if pid != syscall::getpid() as u32 {
        return fail(error::ACCESS_DENIED, 0);
    }
    let h = crate::files::insert(crate::files::Object::Waitable(crate::sync::self_process()));
    if inherit != 0 {
        crate::files::set_inheritable(h, true);
    }
    h
}

/// Whether two handles name the same object.
extern "win64" fn CompareObjectHandles(a: u64, b: u64) -> BOOL {
    if a == b {
        return TRUE;
    }
    match (super::synch::object(a), super::synch::object(b)) {
        (Some(x), Some(y)) => BOOL::from(alloc::sync::Arc::ptr_eq(&x, &y)),
        _ => FALSE,
    }
}

/// Time since boot in 100 ns units (FoddiOS does not count sleep, so
/// the biased and unbiased times are the same).
fn interrupt_time(out: *mut u64) {
    if !out.is_null() {
        // SAFETY: the program's ULONGLONG.
        unsafe { out.write_unaligned(syscall::uptime_ms() * 10_000) };
    }
}

extern "win64" fn QueryInterruptTimePrecise(out: *mut u64) {
    interrupt_time(out)
}

extern "win64" fn QueryInterruptTime(out: *mut u64) {
    interrupt_time(out)
}

extern "win64" fn QueryUnbiasedInterruptTimePrecise(out: *mut u64) {
    interrupt_time(out)
}

// ---- WinRT ----------------------------------------------------------------------

type HRESULT = i32;
const S_OK: HRESULT = 0;
const E_INVALIDARG: HRESULT = 0x8007_0057u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000Eu32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;

/// The Windows Runtime starts, but has no classes: activation fails as
/// for a class that is not registered.
extern "win64" fn RoInitialize(_kind: u32) -> HRESULT {
    S_OK
}

extern "win64" fn RoUninitialize() {}

extern "win64" fn RoGetActivationFactory(_class: u64, _iid: u64, out: *mut u64) -> HRESULT {
    if !out.is_null() {
        // SAFETY: the program's out pointer.
        unsafe { out.write_unaligned(0) };
    }
    REGDB_E_CLASSNOTREG
}

extern "win64" fn RoActivateInstance(_class: u64, out: *mut u64) -> HRESULT {
    RoGetActivationFactory(0, 0, out)
}

// An HSTRING here is a heap block: the length in units, a flag word, then
// the units and a NUL. A string reference (the caller's header) points at
// the caller's units instead: its header is the caller's 24-byte
// HSTRING_HEADER, whose first word winrun marks.
const HSTRING_OWNED: u32 = 0;
const HSTRING_REFERENCE: u32 = 0x5245_4621;

extern "win64" fn WindowsCreateString(units: *const u16, len: u32, out: *mut u64) -> HRESULT {
    if out.is_null() || (units.is_null() && len != 0) {
        return E_INVALIDARG;
    }
    if len == 0 {
        // SAFETY: checked above.
        unsafe { out.write_unaligned(0) };
        return S_OK;
    }
    let bytes = 8 + (len as usize + 1) * 2;
    let p = k32::HeapAlloc(k32::GetProcessHeap(), 0, bytes);
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    // SAFETY: a fresh block of `bytes` bytes; the program's `len` units.
    unsafe {
        (p as *mut u32).write_unaligned(len);
        (p.add(4) as *mut u32).write_unaligned(HSTRING_OWNED);
        core::ptr::copy_nonoverlapping(units, p.add(8) as *mut u16, len as usize);
        (p.add(8 + len as usize * 2) as *mut u16).write_unaligned(0);
        out.write_unaligned(p as u64);
    }
    S_OK
}

extern "win64" fn WindowsCreateStringReference(
    units: *const u16,
    len: u32,
    header: *mut u8,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() || header.is_null() || (units.is_null() && len != 0) {
        return E_INVALIDARG;
    }
    if len == 0 {
        // SAFETY: checked above.
        unsafe { out.write_unaligned(0) };
        return S_OK;
    }
    // SAFETY: the program's HSTRING_HEADER (24 bytes on x64).
    unsafe {
        (header as *mut u32).write_unaligned(len);
        (header.add(4) as *mut u32).write_unaligned(HSTRING_REFERENCE);
        (header.add(8) as *mut u64).write_unaligned(units as u64);
        out.write_unaligned(header as u64);
    }
    S_OK
}

extern "win64" fn WindowsDeleteString(s: u64) -> HRESULT {
    // SAFETY: an HSTRING made above, or 0.
    if s != 0 && unsafe { ((s + 4) as *const u32).read_unaligned() } == HSTRING_OWNED {
        k32::HeapFree(k32::GetProcessHeap(), 0, s as *mut u8);
    }
    S_OK
}

fn hstring_units(s: u64) -> (*const u16, u32) {
    static EMPTY: u16 = 0;
    if s == 0 {
        return (&EMPTY, 0);
    }
    // SAFETY: an HSTRING made above.
    unsafe {
        let len = (s as *const u32).read_unaligned();
        if ((s + 4) as *const u32).read_unaligned() == HSTRING_REFERENCE {
            (((s + 8) as *const u64).read_unaligned() as *const u16, len)
        } else {
            ((s + 8) as *const u16, len)
        }
    }
}

extern "win64" fn WindowsGetStringRawBuffer(s: u64, len: *mut u32) -> *const u16 {
    let (p, n) = hstring_units(s);
    if !len.is_null() {
        // SAFETY: the program's out pointer.
        unsafe { len.write_unaligned(n) };
    }
    p
}

extern "win64" fn WindowsGetStringLen(s: u64) -> u32 {
    hstring_units(s).1
}

// ---- Power -----------------------------------------------------------------------

const STATUS_NOT_IMPLEMENTED: u32 = 0xC000_0002;

/// Power information is not kept (no battery, no power plans).
extern "win64" fn CallNtPowerInformation(
    _level: u32,
    _input: u64,
    _in_len: u32,
    _output: u64,
    _out_len: u32,
) -> u32 {
    STATUS_NOT_IMPLEMENTED
}

/// PlatformRoleDesktop.
extern "win64" fn PowerDeterminePlatformRoleEx(_version: u32) -> u32 {
    1
}

// ---- Thread descriptions, WOW64, FlsGetValue2 ---------------------------------

/// Thread names are kept per thread id, for GetThreadDescription.
struct Names(core::cell::UnsafeCell<alloc::collections::BTreeMap<u32, Vec<u16>>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Names {}

static NAMES: Names = Names(core::cell::UnsafeCell::new(alloc::collections::BTreeMap::new()));

fn names() -> &'static mut alloc::collections::BTreeMap<u32, Vec<u16>> {
    // SAFETY: under the winrun lock; no reference is kept across calls.
    unsafe { &mut *NAMES.0.get() }
}

fn thread_id_of(thread: u64) -> Option<u32> {
    match super::synch::GetThreadId(thread) {
        0 => None,
        id => Some(id),
    }
}

extern "win64" fn SetThreadDescription(thread: u64, name: *const u16) -> HRESULT {
    let Some(id) = thread_id_of(thread) else { return E_INVALIDARG };
    // SAFETY: the program's NUL-terminated name, or null.
    let units = if name.is_null() { Vec::new() } else { unsafe { super::wstr(name) }.to_vec() };
    names().insert(id, units);
    S_OK
}

extern "win64" fn GetThreadDescription(thread: u64, out: *mut *mut u16) -> HRESULT {
    let Some(id) = thread_id_of(thread) else { return E_INVALIDARG };
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = names().get(&id).cloned().unwrap_or_default();
    let block = super::kernel32::LocalAlloc(0, (units.len() + 1) * 2) as *mut u16;
    if block.is_null() {
        return E_OUTOFMEMORY;
    }
    // SAFETY: a fresh block of `units.len() + 1` units; `out` checked.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), block, units.len());
        block.add(units.len()).write(0);
        out.write_unaligned(block);
    }
    S_OK
}

const IMAGE_FILE_MACHINE_UNKNOWN: u16 = 0;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_I386: u16 = 0x14c;

/// No WOW64 for a 64-bit program; a 32-bit one runs under winrun's own
/// x86 support, which programs see as WOW64 on an x64 machine.
extern "win64" fn IsWow64Process2(
    _process: u64,
    process_machine: *mut u16,
    native: *mut u16,
) -> BOOL {
    let machine =
        if crate::win32::active() { IMAGE_FILE_MACHINE_I386 } else { IMAGE_FILE_MACHINE_UNKNOWN };
    for (p, v) in [(process_machine, machine), (native, IMAGE_FILE_MACHINE_AMD64)] {
        if !p.is_null() {
            // SAFETY: the program's USHORT.
            unsafe { p.write_unaligned(v) };
        }
    }
    TRUE
}

/// FlsGetValue without setting the last error: fibers' storage is the
/// thread's storage here (see FlsAlloc).
extern "win64" fn FlsGetValue2(index: u32) -> u64 {
    FlsGetValue(index)
}
