//! The Universal C Runtime (ucrtbase.dll and its `api-ms-win-crt-*` API
//! sets), which programs built with Visual C++ 2015 and later (and
//! MinGW-w64 in UCRT mode) use instead of msvcrt.dll. Written from
//! Microsoft's public documentation of the CRT.
//!
//! Most C functions behave as in msvcrt, so the lookup falls back to
//! `msvcrt.rs`; this module adds what the UCRT does differently: the
//! start-up interface (`_configure_narrow_argv`, `__p___argv`,
//! `_initialize_onexit_table`...), the `__stdio_common_*` printf entry
//! points with their option flags, and functions instead of exported
//! variables (`__acrt_iob_func`, `__p__environ`, `__daylight`...).

#![allow(non_snake_case, non_upper_case_globals)]

use alloc::vec::Vec;

use super::msvcrt::{self, __initenv, __winitenv, _commode, _fmode, Global, IoBuf};
use super::printf::{self, VaList};
use super::{exports, wstr};

exports! {
    __acrt_iob_func, __daylight, __dstbias, __p___argc, __p___argv, __p___wargv, __p__commode,
    __p__environ, __p__fmode, __p__wenviron, __stdio_common_vfprintf, __stdio_common_vfwprintf,
    __stdio_common_vsnprintf_s, __stdio_common_vsprintf, __stdio_common_vsprintf_s,
    __timezone, __tzname, _callnewh, _configthreadlocale, _configure_narrow_argv,
    _configure_wide_argv, _crt_at_quick_exit, _crt_atexit, _execute_onexit_table,
    _get_fmode, _get_initial_narrow_environment, _get_initial_wide_environment,
    _initialize_narrow_environment, _initialize_onexit_table, _initialize_wide_environment,
    _invalid_parameter_noinfo, _invalid_parameter_noinfo_noreturn, _query_new_mode,
    _register_onexit_function, _register_thread_local_exe_atexit_callback, _seh_filter_exe,
    _seh_filter_dll, _is_c_termination_complete, _set_app_type, _set_fmode, _set_invalid_parameter_handler, _set_new_mode, _tzset,
    quick_exit, terminate,
}

/// The lookup for ucrtbase.dll: this module, then the functions shared
/// with msvcrt.
pub fn lookup_all(name: &[u8]) -> Option<usize> {
    lookup(name).or_else(|| msvcrt::lookup(name))
}

// ---- Arguments and environment ---------------------------------------------

static ARGC: Global<i32> = Global::new(0);
static ARGV: Global<u64> = Global::new(0);
static WARGV: Global<u64> = Global::new(0);
static ENVIRON: Global<u64> = Global::new(0);
static WENVIRON: Global<u64> = Global::new(0);

/// `_configure_narrow_argv`: builds `__argc` and `__argv` from the command
/// line (the mode, expand wildcards or not, makes no difference here).
extern "win64" fn _configure_narrow_argv(_mode: i32) -> i32 {
    let (n, list) = msvcrt::leak_array(msvcrt::arguments());
    // SAFETY: single-threaded.
    unsafe {
        *ARGC.ptr() = n as i32;
        *ARGV.ptr() = list;
    }
    0
}

extern "win64" fn _configure_wide_argv(_mode: i32) -> i32 {
    let args: Vec<Vec<u16>> = msvcrt::arguments()
        .into_iter()
        .map(|a| alloc::string::String::from_utf8_lossy(&a).encode_utf16().collect())
        .collect();
    let (n, list) = msvcrt::leak_array(args);
    // SAFETY: single-threaded.
    unsafe {
        *ARGC.ptr() = n as i32;
        *WARGV.ptr() = list;
    }
    0
}

extern "win64" fn __p___argc() -> *mut i32 {
    ARGC.ptr()
}

extern "win64" fn __p___argv() -> *mut u64 {
    ARGV.ptr()
}

extern "win64" fn __p___wargv() -> *mut u64 {
    WARGV.ptr()
}

/// The environment is empty for now: a list with only its terminator.
extern "win64" fn _initialize_narrow_environment() -> i32 {
    let (_, envp) = msvcrt::leak_array::<u8>(Vec::new());
    // SAFETY: single-threaded.
    unsafe {
        *ENVIRON.ptr() = envp;
        *__initenv.ptr() = envp;
    }
    0
}

extern "win64" fn _initialize_wide_environment() -> i32 {
    let (_, envp) = msvcrt::leak_array::<u16>(Vec::new());
    // SAFETY: single-threaded.
    unsafe {
        *WENVIRON.ptr() = envp;
        *__winitenv.ptr() = envp;
    }
    0
}

extern "win64" fn _get_initial_narrow_environment() -> u64 {
    // SAFETY: single-threaded.
    if unsafe { *ENVIRON.ptr() } == 0 {
        _initialize_narrow_environment();
    }
    // SAFETY: as above.
    unsafe { *ENVIRON.ptr() }
}

extern "win64" fn _get_initial_wide_environment() -> u64 {
    // SAFETY: single-threaded.
    if unsafe { *WENVIRON.ptr() } == 0 {
        _initialize_wide_environment();
    }
    // SAFETY: as above.
    unsafe { *WENVIRON.ptr() }
}

extern "win64" fn __p__environ() -> *mut u64 {
    ENVIRON.ptr()
}

extern "win64" fn __p__wenviron() -> *mut u64 {
    WENVIRON.ptr()
}

// ---- Start-up and exit -----------------------------------------------------

extern "win64" fn _set_app_type(_kind: i32) {}

extern "win64" fn _set_invalid_parameter_handler(_handler: u64) -> u64 {
    0
}

/// A CRT function got an invalid parameter: the documented default ends
/// the program (STATUS_INVALID_CRUNTIME_PARAMETER).
extern "win64" fn _invalid_parameter_noinfo() {
    libfoddi::println!(
        "winrun: {}: invalid parameter to a C runtime function",
        crate::process::get().name
    );
    crate::process::exit(0xc000_0417)
}

extern "win64" fn _invalid_parameter_noinfo_noreturn() -> ! {
    _invalid_parameter_noinfo();
    crate::process::exit(0xc000_0417)
}

extern "win64" fn _configthreadlocale(_mode: i32) -> i32 {
    // _DISABLE_PER_THREAD_LOCALE: there is one locale.
    2
}

extern "win64" fn _set_new_mode(_mode: i32) -> i32 {
    0
}

extern "win64" fn _query_new_mode() -> i32 {
    0
}

/// No new handler is installed.
extern "win64" fn _callnewh(_size: usize) -> i32 {
    0
}

extern "win64" fn _crt_atexit(f: u64) -> i32 {
    msvcrt::atexit(f)
}

extern "win64" fn _crt_at_quick_exit(_f: u64) -> i32 {
    0
}

extern "win64" fn quick_exit(code: i32) -> ! {
    crate::process::exit(code as u32)
}

/// `std::terminate` of the C++ runtime: abort.
extern "win64" fn terminate() -> ! {
    msvcrt::abort()
}

/// The filter of the start-up code's `__except`: Windows' default for the
/// exception (end the program).
extern "win64" fn _seh_filter_exe(_code: u32, _pointers: u64) -> i32 {
    0
}

/// The same filter in the start-up code of DLLs.
extern "win64" fn _seh_filter_dll(code: u32, pointers: u64) -> i32 {
    _seh_filter_exe(code, pointers)
}

/// Whether the C runtime has finished ending the process: never while a
/// program still runs code.
extern "win64" fn _is_c_termination_complete() -> i32 {
    0
}

extern "win64" fn _register_thread_local_exe_atexit_callback(_callback: u64) {}

/// `_onexit_table_t`: first, last and end of an array of functions.
#[repr(C)]
struct OnexitTable {
    first: *mut u64,
    last: *mut u64,
    end: *mut u64,
}

extern "win64" fn _initialize_onexit_table(table: *mut OnexitTable) -> i32 {
    if table.is_null() {
        return -1;
    }
    // SAFETY: the program passed its table.
    let t = unsafe { &mut *table };
    t.first = core::ptr::null_mut();
    t.last = core::ptr::null_mut();
    t.end = core::ptr::null_mut();
    0
}

extern "win64" fn _register_onexit_function(table: *mut OnexitTable, f: u64) -> i32 {
    if table.is_null() {
        return -1;
    }
    // SAFETY: the program passed its table, set up by the function above.
    let t = unsafe { &mut *table };
    // SAFETY: the pointers delimit one heap block (or are null).
    let (used, cap) = unsafe {
        if t.first.is_null() {
            (0, 0)
        } else {
            (t.last.offset_from(t.first) as usize, t.end.offset_from(t.first) as usize)
        }
    };
    if used == cap {
        let cap = (cap * 2).max(8);
        let p = msvcrt::realloc(t.first as *mut u8, cap * 8) as *mut u64;
        if p.is_null() {
            return -1;
        }
        t.first = p;
        // SAFETY: inside the new block.
        unsafe {
            t.last = p.add(used);
            t.end = p.add(cap);
        }
    }
    // SAFETY: `last < end`.
    unsafe {
        t.last.write(f);
        t.last = t.last.add(1);
    }
    0
}

/// Calls the table's functions, newest first, and empties it.
extern "win64" fn _execute_onexit_table(table: *mut OnexitTable) -> i32 {
    if table.is_null() {
        return -1;
    }
    // SAFETY: the program passed its table.
    let t = unsafe { &mut *table };
    let first = t.first;
    let mut p = t.last;
    t.first = core::ptr::null_mut();
    t.last = core::ptr::null_mut();
    t.end = core::ptr::null_mut();
    while !first.is_null() && p > first {
        // SAFETY: walking back through the registered entries.
        let f = unsafe {
            p = p.sub(1);
            p.read()
        };
        if f != 0 {
            // SAFETY: a function the program registered.
            let f: extern "win64" fn() = unsafe { core::mem::transmute(f) };
            crate::threads::call_out(|| f());
        }
    }
    msvcrt::free(first as *mut u8);
    0
}

// ---- stdio -----------------------------------------------------------------

extern "win64" fn __acrt_iob_func(index: u32) -> *mut IoBuf {
    // SAFETY: entries 0..3 of the static array.
    unsafe { (msvcrt::_iob.ptr() as *mut IoBuf).add(index.min(2) as usize) }
}

extern "win64" fn __p__fmode() -> *mut i32 {
    _fmode.ptr()
}

extern "win64" fn __p__commode() -> *mut i32 {
    _commode.ptr()
}

extern "win64" fn _set_fmode(mode: i32) -> i32 {
    // SAFETY: single-threaded.
    unsafe { *_fmode.ptr() = mode };
    0
}

extern "win64" fn _get_fmode(mode: *mut i32) -> i32 {
    if !mode.is_null() {
        // SAFETY: single-threaded; the program passed room for an int.
        unsafe { mode.write(*_fmode.ptr()) };
    }
    0
}

/// `_CRT_INTERNAL_PRINTF_STANDARD_SNPRINTF_BEHAVIOR`: return the full
/// length when the buffer is too small (C99), instead of -1.
const STANDARD_SNPRINTF: u64 = 0x2;

extern "win64" fn __stdio_common_vfprintf(
    _options: u64,
    file: *const IoBuf,
    fmt: *const u8,
    _locale: u64,
    args: *const u64,
) -> i32 {
    msvcrt::vfprintf(file, fmt, args)
}

/// `vsprintf`, `vsnprintf` and `_vsnprintf` of the UCRT. Returns the
/// length, or -1 when it did not fit (always NUL-terminated if there is
/// room, unless the legacy `_vsnprintf` behaviour is asked for).
extern "win64" fn __stdio_common_vsprintf(
    options: u64,
    dst: *mut u8,
    cap: usize,
    fmt: *const u8,
    _locale: u64,
    args: *const u64,
) -> i32 {
    if dst.is_null() {
        // Only the length is wanted.
        let mut va = VaList::new(args);
        // SAFETY: the program's format and arguments.
        return unsafe { printf::format(fmt, &mut va, &mut |_| {}) } as i32;
    }
    let n = msvcrt::print_to(dst, cap, fmt, args, true);
    if options & STANDARD_SNPRINTF != 0 || (n as usize) < cap { n } else { -1 }
}

/// `vsprintf_s`: like `vsprintf`, but an output that does not fit is an
/// error (the buffer becomes an empty string).
extern "win64" fn __stdio_common_vsprintf_s(
    _options: u64,
    dst: *mut u8,
    cap: usize,
    fmt: *const u8,
    _locale: u64,
    args: *const u64,
) -> i32 {
    if dst.is_null() || cap == 0 {
        return -1;
    }
    let n = msvcrt::print_to(dst, cap, fmt, args, true);
    if (n as usize) < cap {
        n
    } else {
        // SAFETY: `cap > 0`.
        unsafe { dst.write(0) };
        -1
    }
}

/// `_vsnprintf_s`: writes at most `count` characters (or as many as fit
/// with `_TRUNCATE`, `usize::MAX`) and returns -1 when it truncated.
extern "win64" fn __stdio_common_vsnprintf_s(
    _options: u64,
    dst: *mut u8,
    cap: usize,
    count: usize,
    fmt: *const u8,
    _locale: u64,
    args: *const u64,
) -> i32 {
    if dst.is_null() || cap == 0 {
        return -1;
    }
    let limit = cap.min(count.saturating_add(1));
    let n = msvcrt::print_to(dst, limit, fmt, args, true);
    if (n as usize) < limit { n } else { -1 }
}

/// `vfwprintf`: the format is UTF-16 and `%s`/`%c` take wide strings and
/// characters (`%S`/`%C` narrow ones), the opposite of `printf`. The
/// format is converted to UTF-8 with the conversions swapped; the output
/// goes to the stream in UTF-8 like the narrow functions.
extern "win64" fn __stdio_common_vfwprintf(
    _options: u64,
    file: *const IoBuf,
    fmt: *const u16,
    _locale: u64,
    args: *const u64,
) -> i32 {
    // SAFETY: a NUL-terminated UTF-16 format.
    let wide = super::utf16_to_string(unsafe { wstr(fmt) });
    let mut narrow: Vec<u8> = Vec::with_capacity(wide.len() + 8);
    let bytes = wide.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let b = bytes[i];
        narrow.push(b);
        i += 1;
        if b != b'%' {
            continue;
        }
        // Flags, width, precision and length; then the conversion.
        let mut modifier = false;
        while i < bytes.len() && b"-+ #0123456789.*hlwLIjzt".contains(&bytes[i]) {
            modifier |= b"hlwLIjzt".contains(&bytes[i]);
            narrow.push(bytes[i]);
            i += 1;
        }
        let Some(&conv) = bytes.get(i) else { break };
        i += 1;
        match conv {
            b's' | b'c' if !modifier => narrow.extend_from_slice(&[b'l', conv]),
            b'S' if !modifier => narrow.push(b's'),
            b'C' if !modifier => narrow.push(b'c'),
            _ => narrow.push(conv),
        }
    }
    narrow.push(0);
    msvcrt::vfprintf(file, narrow.as_ptr(), args)
}

// ---- Time zone -------------------------------------------------------------

static DAYLIGHT: Global<i32> = Global::new(0);
static TIMEZONE: Global<i32> = Global::new(0);
static DSTBIAS: Global<i32> = Global::new(0);
static TZNAME: Global<[u64; 2]> = Global::new([0; 2]);

/// Time is kept in UTC: no time zone, no daylight saving time.
extern "win64" fn _tzset() {
    static UTC: &[u8] = b"UTC\0";
    // SAFETY: single-threaded.
    unsafe { *TZNAME.ptr() = [UTC.as_ptr() as u64, UTC.as_ptr() as u64] };
}

extern "win64" fn __daylight() -> *mut i32 {
    DAYLIGHT.ptr()
}

extern "win64" fn __timezone() -> *mut i32 {
    TIMEZONE.ptr()
}

extern "win64" fn __dstbias() -> *mut i32 {
    DSTBIAS.ptr()
}

extern "win64" fn __tzname() -> *mut u64 {
    _tzset();
    TZNAME.ptr() as *mut u64
}
