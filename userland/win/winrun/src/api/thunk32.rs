//! The functions 32-bit programs can import, with their signatures
//! (ADR-0081, `crate::win32`).
//!
//! Most 32-bit functions take the same arguments as their 64-bit versions,
//! only narrower: integers, flags, handles and pointers. For those the
//! signature says how to widen each 4-byte argument, and the thunk calls
//! winrun's 64-bit function. Functions whose structures hold pointers or
//! sizes, or that call back into the program, have a 32-bit adapter here.
//!
//! Argument letters: `i` a signed integer (sign-extended), `u` an unsigned
//! integer, `BOOL` or flags, `p` a pointer, `h` a handle (sign-extended,
//! so that `INVALID_HANDLE_VALUE` stays -1), `m` a module handle, `q` a
//! 64-bit integer and `d` a `double` (two slots each), `.` the variadic
//! rest (passed as a pointer to it, a `va_list`); out parameters of
//! pointer size, which winrun's function writes 8 bytes of: `H` a handle,
//! `P` a pointer (which must be below 4 GiB), `M` a module handle and `Z`
//! an in-out `SIZE_T` or `ULONG_PTR`. Result letters: `v`
//! none, `i`/`u` 32 bits in EAX, `q` 64 bits in EDX:EAX, `p` a pointer
//! (which must be below 4 GiB), `h` a handle, `m` a module handle.

use super::msvcrt::{self, _iob32, EXIT_FUNCTIONS, EXIT32, Lconv};
use super::{cstr, error};
use crate::win32::{self, NATIVE_LONGJMP, NATIVE_SETJMP, call32};
use alloc::vec::Vec;

use super::thunk32ext as ext;

/// How a 32-bit import is implemented.
#[derive(Clone, Copy)]
pub enum Imp {
    /// winrun's 64-bit function of the same name.
    Same,
    /// winrun's 64-bit function of another name (`printf` is `vprintf`
    /// with a pointer to the variadic arguments).
    Named(&'static str),
    /// A 32-bit adapter.
    Custom(win32::Custom),
    /// A variable: the address of winrun's own.
    Data,
    /// A variable with a 32-bit layout of its own, at the address given.
    DataAt(fn() -> u32),
    /// 32-bit machine code at an offset of the native code area.
    Native(u32),
    /// A 32-bit adapter for a function that takes an argument in EAX,
    /// which it gets as its first argument.
    CustomEax(win32::Custom),
}

pub struct Fn32 {
    pub name: &'static str,
    pub args: &'static str,
    pub ret: u8,
    pub imp: Imp,
}

pub(crate) const fn f(name: &'static str, args: &'static str, ret: u8) -> Fn32 {
    Fn32 { name, args, ret, imp: Imp::Same }
}

pub(crate) const fn named(
    name: &'static str,
    target: &'static str,
    args: &'static str,
    ret: u8,
) -> Fn32 {
    Fn32 { name, args, ret, imp: Imp::Named(target) }
}

pub(crate) const fn custom(name: &'static str, args: &'static str, c: win32::Custom) -> Fn32 {
    Fn32 { name, args, ret: b'u', imp: Imp::Custom(c) }
}

pub(crate) const fn data(name: &'static str) -> Fn32 {
    Fn32 { name, args: "", ret: b'v', imp: Imp::Data }
}

/// KERNEL32.dll (`stdcall`).
const KERNEL32: &[Fn32] = &[
    f("AcquireSRWLockExclusive", "p", b'v'),
    f("AcquireSRWLockShared", "p", b'v'),
    f("CloseHandle", "h", b'u'),
    f("CreateEventA", "puup", b'h'),
    f("CreateFileA", "puupuuh", b'h'),
    f("CreateFileW", "puupuuh", b'h'),
    f("CreateEventW", "puup", b'h'),
    f("CreateMutexA", "pup", b'h'),
    f("CreateMutexW", "pup", b'h'),
    f("CreateSemaphoreA", "piip", b'h'),
    f("CreateSemaphoreW", "piip", b'h'),
    f("CreateThread", "pupuup", b'h'),
    custom("DeleteCriticalSection", "p", delete_critical_section),
    f("EnterCriticalSection", "p", b'v'),
    f("ExitProcess", "u", b'v'),
    f("ExitThread", "u", b'v'),
    custom("RaiseException", "uuup", crate::seh32::raise_exception),
    custom("RtlUnwind", "pppu", crate::seh32::rtl_unwind),
    f("FindResourceA", "mpp", b'h'),
    f("FindResourceW", "mpp", b'h'),
    f("FreeLibrary", "m", b'u'),
    f("GlobalAlloc", "uu", b'h'),
    f("GlobalFree", "h", b'h'),
    f("GlobalLock", "h", b'p'),
    f("GlobalSize", "h", b'u'),
    f("GlobalUnlock", "h", b'u'),
    f("LoadResource", "mh", b'h'),
    f("LockResource", "h", b'p'),
    f("SizeofResource", "mh", b'u'),
    f("GetCommandLineA", "", b'p'),
    f("GetCommandLineW", "", b'p'),
    f("GetCurrentProcessId", "", b'u'),
    f("GetCurrentThread", "", b'h'),
    f("GetCurrentThreadId", "", b'u'),
    f("GetExitCodeThread", "hp", b'u'),
    f("GetThreadId", "h", b'u'),
    f("GetFileSize", "hp", b'u'),
    f("GetLastError", "", b'u'),
    f("GetModuleHandleA", "p", b'm'),
    f("GetModuleHandleW", "p", b'm'),
    custom("GetProcAddress", "mp", get_proc_address),
    f("GetProcessHeap", "", b'h'),
    custom("GetStartupInfoA", "p", get_startup_info_a),
    f("GetStdHandle", "u", b'h'),
    f("GetTickCount", "", b'u'),
    f("HeapAlloc", "huu", b'p'),
    f("HeapFree", "hup", b'u'),
    f("HeapReAlloc", "hupu", b'p'),
    f("HeapSize", "hup", b'u'),
    custom("InitializeCriticalSection", "p", initialize_critical_section),
    custom("InitializeCriticalSectionAndSpinCount", "pu", initialize_critical_section),
    custom("InitializeConditionVariable", "p", initialize_word),
    custom("InitializeSRWLock", "p", initialize_word),
    custom("InitOnceExecuteOnce", "pppp", init_once_execute_once),
    custom("InitOnceInitialize", "p", initialize_word),
    custom("InterlockedCompareExchange", "pii", interlocked_compare_exchange),
    custom("InterlockedDecrement", "p", interlocked_decrement),
    custom("InterlockedExchange", "pi", interlocked_exchange),
    custom("InterlockedExchangeAdd", "pi", interlocked_exchange_add),
    custom("InterlockedIncrement", "p", interlocked_increment),
    f("IsDBCSLeadByteEx", "uu", b'u'),
    f("LeaveCriticalSection", "p", b'v'),
    f("LoadLibraryA", "p", b'm'),
    f("LoadLibraryW", "p", b'm'),
    f("ReadFile", "hpupp", b'u'),
    f("ReleaseMutex", "h", b'u'),
    f("ReleaseSRWLockExclusive", "p", b'v'),
    f("ReleaseSRWLockShared", "p", b'v'),
    f("ReleaseSemaphore", "hip", b'u'),
    f("ResetEvent", "h", b'u'),
    f("ResumeThread", "h", b'u'),
    f("SetEvent", "h", b'u'),
    f("MultiByteToWideChar", "uupipi", b'i'),
    f("SetLastError", "u", b'v'),
    f("SetUnhandledExceptionFilter", "p", b'u'),
    f("Sleep", "u", b'v'),
    f("SleepConditionVariableCS", "ppu", b'u'),
    f("SleepConditionVariableSRW", "ppuu", b'u'),
    f("TlsAlloc", "", b'u'),
    f("TlsFree", "u", b'u'),
    f("TlsGetValue", "u", b'u'),
    f("TlsSetValue", "uu", b'u'),
    f("VirtualAlloc", "puuu", b'p'),
    f("VirtualFree", "puu", b'u'),
    f("VirtualProtect", "puup", b'u'),
    custom("WaitForMultipleObjects", "upuu", wait_for_multiple_objects),
    f("WaitForSingleObject", "hu", b'u'),
    custom("VirtualQuery", "ppu", virtual_query),
    f("WaitOnAddress", "ppuu", b'u'),
    f("WakeAllConditionVariable", "p", b'v'),
    f("WakeByAddressAll", "p", b'v'),
    f("WakeByAddressSingle", "p", b'v'),
    f("WakeConditionVariable", "p", b'v'),
    f("WideCharToMultiByte", "uupipipp", b'i'),
    f("WriteConsoleA", "hpupp", b'u'),
    f("WriteConsoleW", "hpupp", b'u'),
    f("WriteFile", "hpupp", b'u'),
    f("lstrlenA", "p", b'i'),
    f("lstrlenW", "p", b'i'),
];

/// msvcrt.dll (`cdecl`).
const MSVCRT: &[Fn32] = &[
    custom("__getmainargs", "ppp", getmainargs),
    data("__initenv"),
    data("__mb_cur_max"),
    custom("__p__acmdln", "", |_| msvcrt::acmdln32() as u64),
    f("__p__commode", "", b'p'),
    f("__p__fmode", "", b'p'),
    f("__set_app_type", "i", b'v'),
    f("__setusermatherr", "p", b'v'),
    data("_commode"),
    data("_fmode"),
    f("_amsg_exit", "i", b'v'),
    f("_beginthreadex", "puppup", b'h'),
    f("_endthreadex", "u", b'v'),
    f("_cexit", "", b'v'),
    f("_errno", "", b'p'),
    f("_exit", "i", b'v'),
    custom("_except_handler3", "pppp", crate::seh32::except_handler3),
    custom("_initterm", "pp", initterm),
    Fn32 { name: "_iob", args: "", ret: b'v', imp: Imp::DataAt(iob) },
    f("_ismbblead", "u", b'i'),
    f("_lock", "i", b'v'),
    custom("_onexit", "p", onexit),
    Fn32 { name: "_setjmp3", args: "", ret: b'v', imp: Imp::Native(NATIVE_SETJMP) },
    named("_snprintf", "_vsnprintf", "pup.", b'i'),
    f("_strdup", "p", b'p'),
    f("_stricmp", "pp", b'i'),
    f("_unlock", "i", b'v'),
    named("_vsnprintf", "_vsnprintf", "pupp", b'i'),
    f("abort", "", b'v'),
    custom("atexit", "p", atexit),
    f("atoi", "p", b'i'),
    f("atol", "p", b'i'),
    f("calloc", "uu", b'p'),
    f("exit", "i", b'v'),
    f("fclose", "p", b'i'),
    f("fflush", "p", b'i'),
    f("fopen", "pp", b'p'),
    named("fprintf", "vfprintf", "pp.", b'i'),
    f("fputc", "ip", b'i'),
    f("fputwc", "ip", b'i'),
    named("fwprintf", "vfwprintf", "pp.", b'i'),
    f("fputs", "pp", b'i'),
    f("fread", "puup", b'u'),
    f("free", "p", b'v'),
    f("fwrite", "puup", b'u'),
    f("getenv", "p", b'p'),
    f("isalnum", "i", b'i'),
    f("isalpha", "i", b'i'),
    f("isdigit", "i", b'i'),
    f("islower", "i", b'i'),
    f("isspace", "i", b'i'),
    f("isupper", "i", b'i'),
    f("isxdigit", "i", b'i'),
    custom("localeconv", "", localeconv),
    Fn32 { name: "longjmp", args: "", ret: b'v', imp: Imp::Native(NATIVE_LONGJMP) },
    f("malloc", "u", b'p'),
    f("memchr", "piu", b'p'),
    f("memcmp", "ppu", b'i'),
    f("memcpy", "ppu", b'p'),
    f("memmove", "ppu", b'p'),
    f("memset", "piu", b'p'),
    named("printf", "vprintf", "p.", b'i'),
    f("putchar", "i", b'i'),
    f("puts", "p", b'i'),
    custom("qsort", "puup", qsort),
    f("rand", "", b'i'),
    f("realloc", "pu", b'p'),
    f("setlocale", "ip", b'p'),
    f("signal", "ip", b'u'),
    named("snprintf", "vsnprintf", "pup.", b'i'),
    named("sprintf", "vsprintf", "pp.", b'i'),
    f("srand", "u", b'v'),
    f("strcat", "pp", b'p'),
    f("strchr", "pi", b'p'),
    f("strcmp", "pp", b'i'),
    f("strcpy", "pp", b'p'),
    f("strerror", "i", b'p'),
    f("strlen", "p", b'u'),
    f("strncmp", "ppu", b'i'),
    f("strncpy", "ppu", b'p'),
    f("strrchr", "pi", b'p'),
    f("strstr", "pp", b'p'),
    f("strtol", "ppi", b'i'),
    f("strtoul", "ppi", b'u'),
    f("tolower", "i", b'i'),
    f("toupper", "i", b'i'),
    f("vfprintf", "ppp", b'i'),
    f("vprintf", "pp", b'i'),
    f("vsnprintf", "pupp", b'i'),
    f("vsprintf", "ppp", b'i'),
    f("_wcsicmp", "pp", b'i'),
    f("wcscmp", "pp", b'i'),
    f("wcsncmp", "ppu", b'i'),
    f("wcsncpy", "ppu", b'p'),
    f("wcscpy", "pp", b'p'),
    f("wcslen", "p", b'u'),
];

/// vcruntime140.dll (`cdecl`; `_CxxThrowException` is `stdcall` but
/// never returns): the C++
/// exception support of Visual C++ programs (`crate::cxx32`).
const VCRUNTIME140: &[Fn32] = &[
    custom("_CxxThrowException", "pp", crate::cxx32::cxx_throw),
    Fn32 {
        name: "__CxxFrameHandler3",
        args: "ppppp",
        ret: b'u',
        imp: Imp::CustomEax(crate::cxx32::frame_handler),
    },
    custom("__current_exception", "", crate::cxx32::current_exception),
    Fn32 { name: "__intrinsic_setjmp", args: "", ret: b'v', imp: Imp::Native(NATIVE_SETJMP) },
    custom("__uncaught_exceptions", "", crate::cxx32::uncaught_exceptions),
    custom("longjmp", "pi", crate::cxx32::longjmp),
];

/// The 32-bit DLLs: name, `stdcall` (the callee pops the arguments), and
/// the functions.
const DLLS: &[(&str, bool, &[Fn32])] = &[
    ("kernel32.dll", true, KERNEL32),
    ("kernel32.dll", true, ext::KERNEL32),
    ("advapi32.dll", true, ext::ADVAPI32),
    ("ntdll.dll", true, ext::NTDLL),
    ("user32.dll", true, ext::USER32),
    ("gdi32.dll", true, ext::GDI32),
    ("shell32.dll", true, ext::SHELL32),
    ("ole32.dll", true, ext::OLE32),
    ("oleaut32.dll", true, ext::OLEAUT32),
    ("dbghelp.dll", true, ext::DBGHELP),
    ("wtsapi32.dll", true, ext::WTSAPI32),
    ("userenv.dll", true, ext::USERENV),
    ("winhttp.dll", true, ext::WINHTTP),
    ("shlwapi.dll", true, ext::SHLWAPI),
    ("winmm.dll", true, ext::WINMM),
    ("bcryptprimitives.dll", true, ext::BCRYPTPRIMITIVES),
    ("secur32.dll", true, ext::SECUR32),
    ("msvcrt.dll", false, MSVCRT),
    ("vcruntime140.dll", false, VCRUNTIME140),
    ("user32.dll", true, crate::gui32::USER32),
    ("gdi32.dll", true, crate::gui32::GDI32),
    ("comdlg32.dll", true, crate::gui32::COMDLG32),
    ("shell32.dll", true, crate::gui32::SHELL32),
    ("comctl32.dll", true, crate::cc32::COMCTL32),
];

/// A function a 32-bit program imports: the built-in DLL's index, whether
/// it is `stdcall`, and the function.
pub fn find(dll: &str, function: &str) -> Option<(usize, bool, &'static Fn32)> {
    let index = super::find(dll.as_bytes())?;
    let canonical = super::dll_name(index);
    // An import by ordinal ("#N") of a function these DLLs also export by
    // name.
    let function = match function.strip_prefix('#').and_then(|n| n.parse::<u16>().ok()) {
        Some(n) => {
            let name = match canonical {
                "oleaut32.dll" => super::oleaut32::by_ordinal(n),
                "shlwapi.dll" => super::smalldlls::shlwapi::by_ordinal(n),
                "shell32.dll" => super::browserdlls::shell32::by_ordinal(n),
                _ => None,
            }?;
            core::str::from_utf8(name).ok()?
        }
        None => function,
    };
    DLLS.iter().filter(|(n, ..)| *n == canonical).find_map(|&(_, stdcall, list)| {
        list.iter().find(|f| f.name == function).map(|f| (index, stdcall, f))
    })
}

/// Reads argument `i` of a 32-bit call.
pub(crate) fn arg(args: *const u32, i: usize) -> u32 {
    // SAFETY: adapters read only the arguments their signature lists,
    // which the 32-bit caller pushed.
    unsafe { args.add(i).read_unaligned() }
}

/// Calls winrun's 64-bit export `name` of `dll` with 64-bit arguments
/// (pointers to memory below 4 GiB).
pub(crate) fn call_export(dll: &str, name: &str, a: &[u64]) -> u64 {
    let Some(address) =
        super::find(dll.as_bytes()).and_then(|i| super::raw_export(i, name.as_bytes()))
    else {
        return 0;
    };
    let mut v = [0u64; 16];
    v[..a.len()].copy_from_slice(a);
    // SAFETY: winrun's own function, with the arguments its callers pass.
    unsafe { crate::win32::call64(address, &v) }
}

// ---- KERNEL32 ---------------------------------------------------------------

/// A 32-bit `CRITICAL_SECTION` is 24 bytes; winrun's lock words sit at
/// offsets 8, 12 and 16, inside it (`synch`).
pub(crate) fn initialize_critical_section(a: *const u32) -> u64 {
    // SAFETY: the program passed room for a critical section.
    unsafe { core::ptr::write_bytes(arg(a, 0) as usize as *mut u8, 0, 24) };
    1
}

fn delete_critical_section(_a: *const u32) -> u64 {
    0
}

/// `STARTUPINFOA` is 68 bytes for 32-bit programs, 104 for x64 ones.
fn get_startup_info_a(a: *const u32) -> u64 {
    startup_info32(arg(a, 0) as u64, "GetStartupInfoA");
    0
}

/// Fills the 32-bit `STARTUPINFOA` or `STARTUPINFOW` at `out` (68 bytes)
/// from winrun's `name` function.
pub(crate) fn startup_info32(out: u64, name: &str) {
    if out == 0 {
        return;
    }
    let mut info = [0u64; 13];
    let b = info.as_mut_ptr() as u64;
    call_export("kernel32.dll", name, &[b]);
    let rd = |o: u64| {
        // SAFETY: inside `info`.
        unsafe { ((b + o) as *const u32).read_unaligned() }
    };
    let mut s = [0u32; 17];
    s[0] = 68;
    s[2] = rd(16);
    s[3] = rd(24);
    for i in 0..8 {
        s[4 + i] = rd(32 + 4 * i as u64);
    }
    s[12] = rd(64);
    s[13] = rd(72);
    for i in 0..3 {
        s[14 + i] = rd(80 + 8 * i as u64);
    }
    // SAFETY: the program's STARTUPINFO, 68 bytes.
    unsafe { core::ptr::copy_nonoverlapping(s.as_ptr(), out as usize as *mut u32, 17) };
}

/// Functions of the built-in DLLs come back as 32-bit thunks; the
/// program's own exports as their addresses.
fn get_proc_address(a: *const u32) -> u64 {
    let module = win32::module64(arg(a, 0));
    let name = arg(a, 1);
    if name < 0x1_0000 {
        // Built-in DLLs export by name only.
        return super::kernel32::fail(error::PROC_NOT_FOUND, 0);
    }
    // SAFETY: a NUL-terminated string.
    let name = unsafe { cstr(name as usize as *const u8) };
    let text = core::str::from_utf8(name).unwrap_or("");
    if let Some(i) = super::module_index(module) {
        if let Some((address, true)) = win32::import(super::dll_name(i), text) {
            return address as u64;
        }
        return super::kernel32::fail(error::PROC_NOT_FOUND, 0);
    }
    let p = crate::process::get();
    if module == 0 || module == p.image_base {
        let wanted = foddi_pe::ImportName::Name { hint: 0, name };
        return crate::loader::own_export(wanted)
            .unwrap_or_else(|| super::kernel32::fail(error::PROC_NOT_FOUND, 0));
    }
    super::kernel32::fail(error::MOD_NOT_FOUND, 0)
}

/// `MEMORY_BASIC_INFORMATION` is 28 bytes for 32-bit programs, 48 for
/// x64 ones.
fn virtual_query(a: *const u32) -> u64 {
    let (addr, out, len) = (arg(a, 0), arg(a, 1), arg(a, 2));
    if out == 0 || len < 28 {
        return super::kernel32::fail(error::INSUFFICIENT_BUFFER, 0);
    }
    let mut info = [0u8; 48];
    let n =
        call_export("kernel32.dll", "VirtualQuery", &[addr as u64, info.as_mut_ptr() as u64, 48]);
    if n == 0 {
        return 0;
    }
    let q = |at: usize| u64::from_le_bytes(info[at..at + 8].try_into().unwrap()) as u32;
    let d = |at: usize| u32::from_le_bytes(info[at..at + 4].try_into().unwrap());
    let fields = [q(0), q(8), d(16), q(24), d(32), d(36), d(40)];
    let out = out as usize as *mut u32;
    for (i, v) in fields.iter().enumerate() {
        // SAFETY: the program passed 28 writable bytes.
        unsafe { out.add(i).write_unaligned(*v) };
    }
    28
}

/// `SRWLOCK`, `CONDITION_VARIABLE` and `INIT_ONCE` are one pointer, 4
/// bytes here; winrun's lock functions use only the low 32 bits.
fn initialize_word(a: *const u32) -> u64 {
    // SAFETY: the program passed room for a pointer-sized word.
    unsafe { (arg(a, 0) as usize as *mut u32).write_unaligned(0) };
    0
}

/// `InitOnceExecuteOnce(once, callback, parameter, context)`, with the
/// 4-byte `INIT_ONCE`: the low two bits are the state (0 not run, 1
/// running, 2 done), the rest the context the callback gave.
fn init_once_execute_once(a: *const u32) -> u64 {
    use core::sync::atomic::AtomicU32;
    let (once, callback, param, context) = (arg(a, 0), arg(a, 1), arg(a, 2), arg(a, 3));
    // SAFETY: the program passes a 4-byte aligned INIT_ONCE.
    let w = unsafe { &*(once as usize as *const AtomicU32) };
    loop {
        match w.load(SeqCst) & 3 {
            2 => {
                put32(context, w.load(SeqCst) & !3);
                return 1;
            }
            0 if w.compare_exchange(0, 1, SeqCst, SeqCst).is_ok() => {
                // Written by the callback, through the pointer.
                let mut value = [0u32];
                let ok = call32(callback, &[once, param, value.as_mut_ptr() as u32]) as u32 != 0;
                let value = core::hint::black_box(value);
                w.store(if ok { (value[0] & !3) | 2 } else { 0 }, SeqCst);
                libfoddi::syscall::futex_wake(w.as_ptr(), u64::MAX);
                if ok {
                    put32(context, value[0] & !3);
                }
                return ok as u64;
            }
            0 => {}
            _ => {
                // Another thread runs the callback: wait without the lock.
                crate::threads::call_out(|| {
                    libfoddi::syscall::futex_wait(w.as_ptr(), 1, libfoddi::syscall::FOREVER)
                });
            }
        }
    }
}

/// The 32-bit word a 32-bit program passes for an interlocked operation.
fn atomic(a: *const u32) -> &'static core::sync::atomic::AtomicI32 {
    // SAFETY: the program passes the address of a 4-byte aligned LONG it
    // shares between its threads, as Windows requires.
    unsafe { &*(arg(a, 0) as usize as *const core::sync::atomic::AtomicI32) }
}

use core::sync::atomic::Ordering::SeqCst;

fn interlocked_increment(a: *const u32) -> u64 {
    (atomic(a).fetch_add(1, SeqCst).wrapping_add(1)) as u32 as u64
}

fn interlocked_decrement(a: *const u32) -> u64 {
    (atomic(a).fetch_sub(1, SeqCst).wrapping_sub(1)) as u32 as u64
}

fn interlocked_exchange(a: *const u32) -> u64 {
    atomic(a).swap(arg(a, 1) as i32, SeqCst) as u32 as u64
}

fn interlocked_exchange_add(a: *const u32) -> u64 {
    atomic(a).fetch_add(arg(a, 1) as i32, SeqCst) as u32 as u64
}

/// `InterlockedCompareExchange(destination, exchange, comparand)`.
fn interlocked_compare_exchange(a: *const u32) -> u64 {
    let (new, old) = (arg(a, 1) as i32, arg(a, 2) as i32);
    match atomic(a).compare_exchange(old, new, SeqCst, SeqCst) {
        Ok(v) | Err(v) => v as u32 as u64,
    }
}

/// The handle array holds 4-byte handles.
fn wait_for_multiple_objects(a: *const u32) -> u64 {
    let (n, list) = (arg(a, 0), arg(a, 1));
    let handles: Vec<u64> = (0..n.min(64))
        // SAFETY: the program passes `n` handles.
        .map(|i| unsafe { (list as usize as *const u32).add(i as usize).read_unaligned() } as i32
            as i64 as u64)
        .collect();
    call_export(
        "kernel32.dll",
        "WaitForMultipleObjects",
        &[n as u64, handles.as_ptr() as u64, arg(a, 2) as u64, arg(a, 3) as u64],
    )
}

// ---- msvcrt -----------------------------------------------------------------

/// Leaks NUL-terminated copies of `items` and an array of 32-bit pointers
/// to them; returns the count and the array.
fn leak_array32(items: Vec<Vec<u8>>) -> (usize, u32) {
    let n = items.len();
    let mut ptrs: Vec<u32> = items
        .into_iter()
        .map(|mut s| {
            s.push(0);
            s.leak().as_ptr() as u32
        })
        .collect();
    ptrs.push(0);
    (n, ptrs.leak().as_ptr() as u32)
}

fn put32(p: u32, v: u32) {
    if p != 0 {
        // SAFETY: the start-up code passes pointers to its variables.
        unsafe { (p as usize as *mut u32).write_unaligned(v) };
    }
}

fn getmainargs(a: *const u32) -> u64 {
    let (n, list) = leak_array32(msvcrt::arguments());
    let env = crate::env::strings().into_iter().map(|s| s.into_bytes()).collect();
    let (_, envp) = leak_array32(env);
    put32(arg(a, 0), n as u32);
    put32(arg(a, 1), list);
    put32(arg(a, 2), envp);
    // SAFETY: under the winrun lock; 32-bit programs read the low half.
    unsafe { *msvcrt::__initenv.ptr() = envp as u64 };
    0
}

/// Calls each non-null function of the table `[start, end)`.
fn initterm(a: *const u32) -> u64 {
    let (mut p, end) = (arg(a, 0), arg(a, 1));
    while p < end {
        // SAFETY: a table of function pointers (or zeros) in the image.
        let f = unsafe { (p as usize as *const u32).read() };
        if f != 0 {
            call32(f, &[]);
        }
        p += 4;
    }
    0
}

fn onexit(a: *const u32) -> u64 {
    let f = arg(a, 0);
    // SAFETY: under the winrun lock.
    unsafe { (*EXIT_FUNCTIONS.ptr()).push(f as u64 | EXIT32) };
    f as u64
}

fn atexit(a: *const u32) -> u64 {
    onexit(a);
    0
}

fn iob() -> u32 {
    _iob32.ptr() as u32
}

fn qsort(a: *const u32) -> u64 {
    let (base, n, size, cmp) = (arg(a, 0), arg(a, 1), arg(a, 2), arg(a, 3));
    msvcrt::sort(base as usize as *mut u8, n as usize, size as usize, &mut |x, y| {
        call32(cmp, &[x as u32, y as u32]) as i32
    });
    0
}

/// `struct lconv` with 32-bit pointers: ten strings, eight characters,
/// then eight wide strings.
#[repr(C)]
struct Lconv32 {
    strings: [u32; 10],
    chars: [u8; 8],
    wide: [u32; 8],
}

static LCONV32: msvcrt::Global<Lconv32> =
    msvcrt::Global::new(Lconv32 { strings: [0; 10], chars: [0; 8], wide: [0; 8] });

fn localeconv(_a: *const u32) -> u64 {
    let l = msvcrt::localeconv() as *const Lconv;
    // SAFETY: `localeconv` returns its static `Lconv`, whose strings are
    // static too (below 4 GiB, in winrun's image); under the winrun lock.
    unsafe {
        let out = &mut *LCONV32.ptr();
        for i in 0..10 {
            out.strings[i] = (*l).strings[i] as u32;
        }
        out.chars = (*l).chars;
        for i in 0..8 {
            out.wide[i] = (*l).wide[i] as u32;
        }
    }
    LCONV32.ptr() as u64
}
