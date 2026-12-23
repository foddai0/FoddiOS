//! MSVCRT.dll: the C runtime of Windows programs built with MinGW-w64 and
//! of older Visual C++ programs. Written from the C standard and Microsoft's
//! C runtime reference.
//!
//! Standard output and error lead to the console (see `console.rs`);
//! files come with the file stage.

#![allow(non_snake_case, non_upper_case_globals, clippy::missing_safety_doc)]

use super::conio::{_cputs, _getch, _getche, _getwch, _getwche, _kbhit, _ungetch, _ungetwch};
use super::printf::{self, VaList, variadic};
use super::seh::__C_specific_handler;
use super::seh::{_setjmp, _setjmpex, longjmp};
use super::ucrt::vfwprintf;
use super::{cstr, exports, nls, wstr};
use crate::memory::HEAP;
use crate::process;
use crate::threads::call_out;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicU8, Ordering};
use libfoddi::syscall;

exports! {
    __C_specific_handler, ___lc_codepage_func, ___mb_cur_max_func, __getmainargs, __iob_func, __p__commode, __p__fmode, __pctype_func, __set_app_type, __setusermatherr, __wgetmainargs, _XcptFilter, _amsg_exit, _ismbblead, _beginthread, _beginthreadex, _endthread, _endthreadex, fclose, feof, ferror, fgetc, fgets, fopen, fread, fseek, ftell, getc, remove, rename, rewind, _c_exit, _cexit, _errno, _exit, _initterm, _initterm_e, _lock, _msize, _onexit, _snprintf, _strdup, _stricmp, _strnicmp, _unlock, _vsnprintf, abort, atexit, atoi, atol, calloc, clock, exit, fflush, fprintf, fputc, fputs, fputwc, fputws, putwc, putwchar, vwprintf, vfwprintf, wprintf, fwprintf, free, fwrite, getchar, getenv, _read, isalnum, isalpha, isdigit, islower, isprint, isspace, isupper, isxdigit, localeconv, malloc, memchr, memcmp, memcpy, memmove, memset, printf, putc, putchar, puts, qsort, rand, realloc, setlocale, _wsetlocale, signal, snprintf, sprintf, srand, strcat, strchr, strcmp, strcpy, strcspn, strpbrk, strspn, strdup, strerror, strlen, strncat, strncmp, strncpy, strrchr, strstr, strtol, strtoul, _strtoi64, _strtoui64, strtoll, strtoull, tolower, toupper, vfprintf, vprintf, vsnprintf, vsprintf, wcscat, wcschr, wcscmp, wcscpy, wcslen, wcsncmp, wcsncpy, wcsrchr, wcsstr, _wcsicmp, _wcsnicmp, towlower, towupper, _getch, _getwch, _getche, _getwche, _kbhit, _ungetch, _ungetwch, _cputs, _setjmp, _setjmpex, longjmp, _wgetenv, _putenv, _wputenv, _putenv_s, _wputenv_s, getenv_s, _wgetenv_s, _dupenv_s, _wdupenv_s, __p__environ, __p__wenviron;
    data: __initenv, __mb_cur_max, __winitenv, _environ, _wenviron, _acmdln, _commode, _fmode, _iob, _pctype, _wcmdln,
}

/// A static the program may write to (a C global it imports).
#[repr(transparent)]
pub struct Global<T>(UnsafeCell<T>);

// SAFETY: winrun touches them while holding its lock (`threads`); what the
// program does with its imported variables is its own business, as in C.
unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub(super) const fn new(v: T) -> Global<T> {
        Global(UnsafeCell::new(v))
    }
    pub(super) fn ptr(&self) -> *mut T {
        self.0.get()
    }
}

// Imported data: the import address table holds the address of each.
pub(super) static _fmode: Global<i32> = Global::new(0);
pub(super) static _commode: Global<i32> = Global::new(0);
static __mb_cur_max: Global<i32> = Global::new(1);
pub(super) static __initenv: Global<u64> = Global::new(0);
/// The C runtime's `environ` arrays, rebuilt from `crate::env` when it
/// changes (old arrays stay valid: a program may still hold them).
pub(super) static _environ: Global<u64> = Global::new(0);
pub(super) static _wenviron: Global<u64> = Global::new(0);
static ENVIRON_GENERATION: Global<[u64; 2]> = Global::new([u64::MAX; 2]);
pub(super) static __winitenv: Global<u64> = Global::new(0);
/// The command line, as `GetCommandLineA`/`W` return it (the start-up
/// code of GUI programs reads these to find `WinMain`'s argument).
static _acmdln: Global<u64> = Global::new(0);
static _wcmdln: Global<u64> = Global::new(0);
static ERRNO: Global<i32> = Global::new(0);
static RAND: Global<u32> = Global::new(1);
pub(super) static EXIT_FUNCTIONS: Global<Vec<u64>> = Global::new(Vec::new());

/// `FILE` as the Microsoft runtime lays it out (48 bytes); only its
/// address matters to us: entries 0, 1, 2 are stdin, stdout, stderr.
#[repr(C)]
pub struct IoBuf([u64; 6]);

pub(super) static _iob: Global<[IoBuf; 3]> =
    Global::new([IoBuf([0; 6]), IoBuf([0; 6]), IoBuf([0; 6])]);

/// `_iob` of 32-bit programs: three 32-byte `FILE`s.
pub(super) static _iob32: Global<[u32; 24]> = Global::new([0; 24]);

pub(super) fn stream(file: *const IoBuf) -> Option<usize> {
    let f = file as u64;
    let base32 = _iob32.ptr() as u64;
    if f >= base32 && f < base32 + 3 * 32 && (f - base32).is_multiple_of(32) {
        return Some(((f - base32) / 32) as usize);
    }
    let base = _iob.ptr() as u64;
    (f >= base && f < base + 3 * 48 && (f - base).is_multiple_of(48))
        .then(|| ((f - base) / 48) as usize)
}

/// A `FILE` opened with `fopen`: lives in the heap, 48 bytes like the
/// runtime's own and followed by its lock, marked so it can be told from other pointers.
#[repr(C)]
pub(super) struct FileStream {
    pub(super) magic: u64,
    pub(super) handle: u64,
    /// Bit 0: end of file seen; bit 1: error.
    pub(super) flags: u64,
    /// Its descriptor plus one once `_fileno` gave it one (`crtio`), else 0.
    pub(super) fd: u64,
    /// A byte given back with `ungetc`, plus one, else 0.
    pub(super) pushback: u64,
    rest: u64,
}

/// A `FileStream` and the 40-byte critical section after it.
pub(super) const STREAM_SIZE: usize = 48 + 40;

pub(super) const STREAM_MAGIC: u64 = 0x4d41_4552_5453_4f46; // "FOSTREAM"

pub(super) fn file_stream(file: *const IoBuf) -> Option<&'static mut FileStream> {
    let p = file as *mut u8;
    if HEAP.size(p) != Some(STREAM_SIZE as u64) {
        return None;
    }
    // SAFETY: a heap block of that size; checked by its marker below.
    let s = unsafe { &mut *(p as *mut FileStream) };
    (s.magic == STREAM_MAGIC).then_some(s)
}

pub(super) fn write_stream(file: *const IoBuf, bytes: &[u8]) -> bool {
    match stream(file) {
        Some(n @ (1 | 2)) => return process::std_write(n, bytes),
        Some(_) => {}
        None => {
            if let Some(s) = file_stream(file) {
                let ok = crate::files::file(s.handle).is_some_and(|f| f.write(bytes).is_ok());
                if !ok {
                    s.flags |= 2;
                }
                return ok;
            }
        }
    }
    set_errno(9); // EBADF
    false
}

pub(super) fn set_errno(e: i32) {
    // SAFETY: single-threaded.
    unsafe { *ERRNO.ptr() = e };
}

pub(super) const EOF: i32 = -1;

// ---- Start-up and exit ----------------------------------------------------

pub(super) type Callback = extern "win64" fn();

/// Builds `argv` from the command line (split at spaces, with quotes).
pub(super) fn arguments() -> Vec<Vec<u8>> {
    let line = &process::get().command_line;
    let line = &line[..line.len().saturating_sub(1)];
    let mut args = Vec::new();
    let mut cur = Vec::new();
    let (mut quoted, mut any) = (false, false);
    for &c in line {
        match c {
            b'"' => {
                quoted = !quoted;
                any = true;
            }
            b' ' | b'\t' if !quoted => {
                if any {
                    args.push(core::mem::take(&mut cur));
                    any = false;
                }
            }
            _ => {
                cur.push(c);
                any = true;
            }
        }
    }
    if any {
        args.push(cur);
    }
    args
}

/// Leaks a NUL-terminated pointer array (lives as long as the program).
pub(super) fn leak_array<T: Copy + Default>(items: Vec<Vec<T>>) -> (usize, u64) {
    let n = items.len();
    let mut ptrs: Vec<u64> = items
        .into_iter()
        .map(|mut s| {
            s.push(T::default());
            s.leak().as_ptr() as u64
        })
        .collect();
    ptrs.push(0);
    (n, ptrs.leak().as_ptr() as u64)
}

unsafe fn put<T>(p: *mut T, v: T) {
    if !p.is_null() {
        // SAFETY: the program passed a valid pointer.
        unsafe { p.write_unaligned(v) };
    }
}

extern "win64" fn __getmainargs(
    argc: *mut i32,
    argv: *mut u64,
    env: *mut u64,
    _wild: i32,
    _info: u64,
) -> i32 {
    let (n, list) = leak_array(arguments());
    let envp = narrow_environ();
    // SAFETY: the start-up code passes pointers to its variables.
    unsafe {
        put(argc, n as i32);
        put(argv, list);
        put(env, envp);
        *__initenv.ptr() = envp;
    }
    0
}

extern "win64" fn __wgetmainargs(
    argc: *mut i32,
    argv: *mut u64,
    env: *mut u64,
    _wild: i32,
    _info: u64,
) -> i32 {
    let args: Vec<Vec<u16>> = arguments()
        .into_iter()
        .map(|a| alloc::string::String::from_utf8_lossy(&a).encode_utf16().collect())
        .collect();
    let (n, list) = leak_array(args);
    let envp = wide_environ();
    // SAFETY: as above.
    unsafe {
        put(argc, n as i32);
        put(argv, list);
        put(env, envp);
        *__winitenv.ptr() = envp;
    }
    0
}

extern "win64" fn __set_app_type(_kind: i32) {}

extern "win64" fn __setusermatherr(_handler: u64) {}

extern "win64" fn __p__fmode() -> *mut i32 {
    _fmode.ptr()
}

extern "win64" fn __p__commode() -> *mut i32 {
    _commode.ptr()
}

pub(super) extern "win64" fn _initterm(start: *const u64, end: *const u64) {
    let mut p = start;
    while p < end {
        // SAFETY: a table of function pointers (or zeros) in the image.
        let f = unsafe { p.read() };
        if f != 0 {
            // SAFETY: the program's own initializer.
            let f: Callback = unsafe { core::mem::transmute(f) };
            call_out(|| f());
        }
        // SAFETY: stays within [start, end].
        p = unsafe { p.add(1) };
    }
}

pub(super) extern "win64" fn _initterm_e(start: *const u64, end: *const u64) -> i32 {
    let mut p = start;
    while p < end {
        // SAFETY: as in `_initterm`, with functions returning int.
        let f = unsafe { p.read() };
        if f != 0 {
            // SAFETY: the program's own initializer.
            let f: extern "win64" fn() -> i32 = unsafe { core::mem::transmute(f) };
            let r = call_out(|| f());
            if r != 0 {
                return r;
            }
        }
        // SAFETY: stays within [start, end].
        p = unsafe { p.add(1) };
    }
    0
}

extern "win64" fn _onexit(f: u64) -> u64 {
    // SAFETY: single-threaded.
    unsafe { (*EXIT_FUNCTIONS.ptr()).push(f) };
    f
}

pub(super) extern "win64" fn atexit(f: u64) -> i32 {
    _onexit(f);
    0
}

/// Marks an `atexit` function of a 32-bit program in `EXIT_FUNCTIONS`.
pub(super) const EXIT32: u64 = 1 << 63;

/// Runs the functions registered with `atexit`, newest first.
pub(super) fn run_exit_functions() {
    // SAFETY: single-threaded; the borrow ends before the call.
    while let Some(f) = unsafe { (*EXIT_FUNCTIONS.ptr()).pop() } {
        if f & EXIT32 != 0 {
            crate::win32::call32(f as u32, &[]);
            continue;
        }
        // SAFETY: registered by the program.
        let f: Callback = unsafe { core::mem::transmute(f) };
        call_out(|| f());
    }
}

pub(super) extern "win64" fn exit(code: i32) -> ! {
    run_exit_functions();
    process::exit(code as u32)
}

pub(super) extern "win64" fn _exit(code: i32) -> ! {
    process::exit(code as u32)
}

pub(super) extern "win64" fn _cexit() {
    run_exit_functions();
}

pub(super) extern "win64" fn _c_exit() {}

extern "win64" fn _amsg_exit(code: i32) -> ! {
    libfoddi::println!("winrun: runtime error R60{code:02}");
    process::exit(255)
}

pub(crate) extern "win64" fn abort() -> ! {
    process::get()
        .console
        .write(b"\nThis application has requested the Runtime to terminate it.\n");
    process::exit(3)
}

/// The runtime's filter for exceptions that reach the start-up code: it
/// does not handle them (EXCEPTION_CONTINUE_SEARCH), so the default
/// unhandled-exception behaviour ends the program.
extern "win64" fn _XcptFilter(_code: u32, _info: u64) -> i32 {
    0
}

extern "win64" fn _lock(_n: i32) {}

extern "win64" fn _unlock(_n: i32) {}

/// SIG_DFL: signals are not delivered yet.
extern "win64" fn signal(_sig: i32, _handler: u64) -> u64 {
    0
}

pub(super) fn errno_ptr() -> *mut i32 {
    ERRNO.ptr()
}

extern "win64" fn _errno() -> *mut i32 {
    ERRNO.ptr()
}

// ---- Locale ---------------------------------------------------------------

/// The code page of LC_CTYPE: 0 in the "C" locale, UTF-8 otherwise.
pub(super) fn codepage() -> u32 {
    ___lc_codepage_func()
}

extern "win64" fn ___lc_codepage_func() -> u32 {
    if category_locale(2).is_some() { 65001 } else { 0 }
}

extern "win64" fn ___mb_cur_max_func() -> i32 {
    1
}

/// The locale of each C runtime category (LC_COLLATE 1 to LC_TIME 5):
/// 0 is "C", otherwise 1 + `nls::Locale` index.
static CATEGORIES: [AtomicU8; 6] = [const { AtomicU8::new(0) }; 6];

const LC_ALL: i32 = 0;
const LC_NUMERIC: i32 = 4;
const LC_MAX: i32 = 5;

pub(super) fn category_locale(cat: usize) -> Option<nls::Locale> {
    match CATEGORIES[cat].load(Ordering::Relaxed) {
        1 => Some(nls::Locale::EnUs),
        2 => Some(nls::Locale::ItIt),
        _ => None,
    }
}

fn locale_code(l: Option<nls::Locale>) -> u8 {
    match l {
        None => 0,
        Some(nls::Locale::EnUs) => 1,
        Some(nls::Locale::ItIt) => 2,
    }
}

fn c_name(l: Option<nls::Locale>) -> &'static str {
    match l {
        None => "C",
        Some(nls::Locale::EnUs) => "English_United States.utf8",
        Some(nls::Locale::ItIt) => "Italian_Italy.utf8",
    }
}

/// The name `setlocale` returns: one name when every category agrees,
/// otherwise "LC_COLLATE=...;LC_CTYPE=...;..." as the Microsoft runtimes do.
fn locale_name(cat: i32) -> alloc::string::String {
    const NAMES: [&str; 5] = ["LC_COLLATE", "LC_CTYPE", "LC_MONETARY", "LC_NUMERIC", "LC_TIME"];
    if cat != LC_ALL {
        return c_name(category_locale(cat as usize)).into();
    }
    let first = category_locale(1);
    if (2..=5).all(|c| category_locale(c) == first) {
        return c_name(first).into();
    }
    let parts: Vec<alloc::string::String> = (1..=5)
        .map(|c| alloc::format!("{}={}", NAMES[c - 1], c_name(category_locale(c))))
        .collect();
    parts.join(";")
}

/// Where `setlocale` keeps the name it returns (valid until the next call).
static LOCALE_NAME: Global<[u8; 160]> = Global::new([0; 160]);
static LOCALE_WNAME: Global<[u16; 160]> = Global::new([0; 160]);

/// Sets (or, for a null `locale`, queries) one category or all of them.
/// The locales are "C" and English and Italian under any of their usual
/// names; LC_NUMERIC moves printf's decimal point.
fn set_locale(cat: i32, locale: Option<&str>) -> Option<alloc::string::String> {
    if !(LC_ALL..=LC_MAX).contains(&cat) {
        return None;
    }
    if let Some(name) = locale {
        let (l, _) = nls::c_locale(name)?;
        let cats = if cat == LC_ALL { 1..=5 } else { cat as usize..=cat as usize };
        for c in cats {
            CATEGORIES[c].store(locale_code(l), Ordering::Relaxed);
        }
        nls::set_c_numeric(category_locale(LC_NUMERIC as usize));
    }
    Some(locale_name(cat))
}

extern "win64" fn setlocale(cat: i32, locale: *const u8) -> *const u8 {
    // SAFETY: null or a NUL-terminated string.
    let arg = (!locale.is_null())
        .then(|| alloc::string::String::from_utf8_lossy(unsafe { cstr(locale) }).into_owned());
    let Some(name) = set_locale(cat, arg.as_deref()) else { return core::ptr::null() };
    // SAFETY: winrun's lock is held; the buffer is static.
    unsafe {
        let buf = &mut *LOCALE_NAME.ptr();
        let n = name.len().min(buf.len() - 1);
        buf[..n].copy_from_slice(&name.as_bytes()[..n]);
        buf[n] = 0;
        buf.as_ptr()
    }
}

extern "win64" fn _wsetlocale(cat: i32, locale: *const u16) -> *const u16 {
    // SAFETY: null or a NUL-terminated string.
    let arg = (!locale.is_null())
        .then(|| alloc::string::String::from_utf16_lossy(unsafe { wstr(locale) }));
    let Some(name) = set_locale(cat, arg.as_deref()) else { return core::ptr::null() };
    // SAFETY: as in setlocale.
    unsafe {
        let buf = &mut *LOCALE_WNAME.ptr();
        let mut n = 0;
        for u in name.encode_utf16().take(buf.len() - 1) {
            buf[n] = u;
            n += 1;
        }
        buf[n] = 0;
        buf.as_ptr()
    }
}

/// `struct lconv`: ten strings, eight chars, then (in the UCRT) the
/// wide-character copies of the first, second, fourth to seventh, ninth and
/// tenth strings.
#[repr(C)]
pub(super) struct Lconv {
    pub(super) strings: [*const u8; 10],
    pub(super) chars: [u8; 8],
    pub(super) wide: [*const u16; 8],
}

/// Strings of one locale, NUL-terminated: decimal point, thousands
/// separator, grouping, international currency symbol, currency symbol,
/// monetary decimal point, monetary thousands separator, monetary grouping,
/// positive sign, negative sign.
type LconvStrings = [&'static [u8]; 10];

const C_STRINGS: LconvStrings =
    [b".\0", b"\0", b"\0", b"\0", b"\0", b"\0", b"\0", b"\0", b"\0", b"\0"];
const EN_STRINGS: LconvStrings =
    [b".\0", b",\0", b"\x03\0", b"USD\0", b"$\0", b".\0", b",\0", b"\x03\0", b"\0", b"-\0"];
const IT_STRINGS: LconvStrings = [
    b",\0",
    b".\0",
    b"\x03\0",
    b"EUR\0",
    "€\0".as_bytes(),
    b",\0",
    b".\0",
    b"\x03\0",
    b"\0",
    b"-\0",
];

fn lconv_strings(l: Option<nls::Locale>) -> &'static LconvStrings {
    match l {
        None => &C_STRINGS,
        Some(nls::Locale::EnUs) => &EN_STRINGS,
        Some(nls::Locale::ItIt) => &IT_STRINGS,
    }
}

/// int_frac_digits, frac_digits, p_cs_precedes, p_sep_by_space,
/// n_cs_precedes, n_sep_by_space, p_sign_posn, n_sign_posn.
fn lconv_chars(l: Option<nls::Locale>) -> [u8; 8] {
    match l {
        None => [127; 8],
        Some(nls::Locale::EnUs) => [2, 2, 1, 0, 1, 0, 3, 0],
        Some(nls::Locale::ItIt) => [2, 2, 0, 1, 0, 1, 1, 1],
    }
}

static LCONV: Global<Option<Lconv>> = Global::new(None);
/// Wide copies of the lconv strings, rebuilt by each `localeconv`.
static LCONV_WIDE: Global<[[u16; 8]; 8]> = Global::new([[0; 8]; 8]);

pub(super) extern "win64" fn localeconv() -> *const u8 {
    let numeric = lconv_strings(category_locale(LC_NUMERIC as usize));
    let monetary_locale = category_locale(3);
    let monetary = lconv_strings(monetary_locale);
    let mut strings = [core::ptr::null(); 10];
    for (i, s) in strings.iter_mut().enumerate() {
        *s = if i < 3 { numeric[i].as_ptr() } else { monetary[i].as_ptr() };
    }
    // SAFETY: winrun's lock is held; LCONV and LCONV_WIDE are static.
    unsafe {
        let wide = &mut *LCONV_WIDE.ptr();
        let mut ptrs = [core::ptr::null(); 8];
        for (w, &i) in [0usize, 1, 3, 4, 5, 6, 8, 9].iter().enumerate() {
            let src = if i < 3 { numeric[i] } else { monetary[i] };
            let text = core::str::from_utf8(&src[..src.len() - 1]).unwrap_or("");
            wide[w] = [0; 8];
            for (k, u) in text.encode_utf16().take(7).enumerate() {
                wide[w][k] = u;
            }
            ptrs[w] = wide[w].as_ptr();
        }
        *LCONV.ptr() = Some(Lconv { strings, chars: lconv_chars(monetary_locale), wide: ptrs });
        (*LCONV.ptr()).as_ref().unwrap() as *const Lconv as *const u8
    }
}

// Character classes: _UPPER 1, _LOWER 2, _DIGIT 4, _SPACE 8, _PUNCT 0x10,
// _CONTROL 0x20, _BLANK 0x40, _HEX 0x80, _ALPHA 0x100.
const fn class(c: u8) -> u16 {
    let mut f = 0;
    if c.is_ascii_uppercase() {
        f |= 0x101;
    }
    if c.is_ascii_lowercase() {
        f |= 0x102;
    }
    if c.is_ascii_digit() {
        f |= 4;
    }
    if matches!(c, b' ' | b'\t' | b'\n' | 0x0b | 0x0c | b'\r') {
        f |= 8;
    }
    if c.is_ascii_punctuation() {
        f |= 0x10;
    }
    if c < 0x20 || c == 0x7f {
        f |= 0x20;
    }
    if c == b' ' {
        f |= 0x40;
    }
    if c.is_ascii_hexdigit() {
        f |= 0x80;
    }
    f
}

/// The class table: entry 0 is EOF, then characters 0–255.
static CTYPE: [u16; 257] = {
    let mut t = [0u16; 257];
    let mut i = 0;
    while i < 256 {
        t[i + 1] = class(i as u8);
        i += 1;
    }
    t
};

/// `_pctype` points at the entry of character 0.
static _pctype: Global<*const u16> = Global::new(core::ptr::null());

extern "win64" fn __pctype_func() -> *const u16 {
    // SAFETY: single-threaded; the table is static.
    unsafe {
        *_pctype.ptr() = CTYPE.as_ptr().add(1);
        *_pctype.ptr()
    }
}

/// Sets `_pctype` before the program starts (it may read it directly).
pub fn init() {
    __pctype_func();
    let p = crate::process::get();
    // SAFETY: winrun's own statics, before the program runs.
    unsafe {
        *_acmdln.ptr() = p.command_line.as_ptr() as u64;
        *_wcmdln.ptr() = p.command_line_w.as_ptr() as u64;
    }
}

/// `__p__acmdln` for 32-bit programs: the address of `_acmdln`, which
/// then points at the command line below 4 GiB (whose low half they read).
pub(crate) fn acmdln32() -> u32 {
    // SAFETY: winrun's own static, under the winrun lock.
    unsafe {
        *_acmdln.ptr() = crate::process::get().command_line.as_ptr() as u64;
        _acmdln.ptr() as u32
    }
}

/// `_ismbblead`: the multibyte code page is UTF-8, which has no lead bytes
/// in the DBCS sense.
extern "win64" fn _ismbblead(_c: u32) -> i32 {
    0
}

pub(super) fn ctype(c: i32, mask: u16) -> i32 {
    if (-1..=255).contains(&c) { (CTYPE[(c + 1) as usize] & mask) as i32 } else { 0 }
}

extern "win64" fn isalpha(c: i32) -> i32 {
    ctype(c, 0x103)
}
extern "win64" fn isupper(c: i32) -> i32 {
    ctype(c, 1)
}
extern "win64" fn islower(c: i32) -> i32 {
    ctype(c, 2)
}
extern "win64" fn isdigit(c: i32) -> i32 {
    ctype(c, 4)
}
extern "win64" fn isxdigit(c: i32) -> i32 {
    ctype(c, 0x80)
}
extern "win64" fn isspace(c: i32) -> i32 {
    ctype(c, 8)
}
extern "win64" fn isalnum(c: i32) -> i32 {
    ctype(c, 0x107)
}
extern "win64" fn isprint(c: i32) -> i32 {
    ((0x20..0x7f).contains(&c)) as i32
}
extern "win64" fn tolower(c: i32) -> i32 {
    if (b'A' as i32..=b'Z' as i32).contains(&c) { c + 32 } else { c }
}
extern "win64" fn toupper(c: i32) -> i32 {
    if (b'a' as i32..=b'z' as i32).contains(&c) { c - 32 } else { c }
}

// ---- Memory ---------------------------------------------------------------

pub(super) extern "win64" fn malloc(size: usize) -> *mut u8 {
    let p = HEAP.alloc(size.max(1) as u64);
    if p.is_null() {
        set_errno(12); // ENOMEM
    }
    p
}

extern "win64" fn calloc(n: usize, size: usize) -> *mut u8 {
    let Some(total) = n.checked_mul(size) else {
        set_errno(12);
        return core::ptr::null_mut();
    };
    let p = malloc(total);
    if !p.is_null() {
        // SAFETY: the block holds `total` bytes.
        unsafe { core::ptr::write_bytes(p, 0, total) };
    }
    p
}

pub(super) extern "win64" fn realloc(p: *mut u8, size: usize) -> *mut u8 {
    if p.is_null() {
        return malloc(size);
    }
    if size == 0 {
        free(p);
        return core::ptr::null_mut();
    }
    HEAP.realloc(p, size as u64)
}

pub(super) extern "win64" fn free(p: *mut u8) {
    if !p.is_null() {
        HEAP.free(p);
    }
}

extern "win64" fn _msize(p: *mut u8) -> usize {
    HEAP.size(p).map_or(usize::MAX, |s| s as usize)
}

// ---- Memory and string functions ------------------------------------------
//
// Safety for all of these: the program passes valid pointers, as C requires.

extern "win64" fn memcpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    // SAFETY: see above; C forbids overlap here, `copy` tolerates it anyway.
    unsafe { core::ptr::copy(src, dst, n) };
    dst
}

extern "win64" fn memmove(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    // SAFETY: see above.
    unsafe { core::ptr::copy(src, dst, n) };
    dst
}

extern "win64" fn memset(dst: *mut u8, c: i32, n: usize) -> *mut u8 {
    // SAFETY: see above.
    unsafe { core::ptr::write_bytes(dst, c as u8, n) };
    dst
}

extern "win64" fn memcmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    // SAFETY: see above.
    let (a, b) = unsafe { (core::slice::from_raw_parts(a, n), core::slice::from_raw_parts(b, n)) };
    a.iter().zip(b).find(|(x, y)| x != y).map_or(0, |(x, y)| *x as i32 - *y as i32)
}

extern "win64" fn memchr(p: *const u8, c: i32, n: usize) -> *const u8 {
    // SAFETY: see above.
    let s = unsafe { core::slice::from_raw_parts(p, n) };
    s.iter().position(|&b| b == c as u8).map_or(core::ptr::null(), |i| p.wrapping_add(i))
}

extern "win64" fn strlen(s: *const u8) -> usize {
    // SAFETY: see above.
    unsafe { cstr(s) }.len()
}

extern "win64" fn wcslen(s: *const u16) -> usize {
    // SAFETY: see above.
    unsafe { wstr(s) }.len()
}

fn compare(a: &[u8], b: &[u8]) -> i32 {
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

extern "win64" fn strcmp(a: *const u8, b: *const u8) -> i32 {
    // SAFETY: see above.
    unsafe { compare(cstr(a), cstr(b)) }
}

extern "win64" fn strncmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    // SAFETY: see above.
    let (a, b) = unsafe { (cstr(a), cstr(b)) };
    compare(&a[..a.len().min(n)], &b[..b.len().min(n)])
}

/// `_stricmp`: compares in the "C" locale, ignoring ASCII case.
extern "win64" fn _stricmp(a: *const u8, b: *const u8) -> i32 {
    // SAFETY: see above.
    let (a, b) = unsafe { (cstr(a), cstr(b)) };
    let lower = |s: &[u8]| s.iter().map(u8::to_ascii_lowercase).collect::<Vec<u8>>();
    compare(&lower(a), &lower(b))
}

extern "win64" fn _strnicmp(a: *const u8, b: *const u8, n: usize) -> i32 {
    // SAFETY: see above.
    let (a, b) = unsafe { (cstr(a), cstr(b)) };
    let lower = |s: &[u8]| s.iter().take(n).map(u8::to_ascii_lowercase).collect::<Vec<u8>>();
    compare(&lower(a), &lower(b))
}

extern "win64" fn wcscmp(a: *const u16, b: *const u16) -> i32 {
    // SAFETY: see above.
    let (a, b) = unsafe { (wstr(a), wstr(b)) };
    for i in 0..a.len().max(b.len()) {
        let (x, y) = (a.get(i).copied().unwrap_or(0), b.get(i).copied().unwrap_or(0));
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

/// Compares at most `n` UTF-16 units, optionally without regard to case.
fn wide_compare(a: *const u16, b: *const u16, n: usize, fold: bool) -> i32 {
    // SAFETY: NUL-terminated strings of the program.
    let (a, b) = unsafe { (wstr(a), wstr(b)) };
    let f = |c: u16| if fold { wide_lower(c) } else { c };
    for i in 0..a.len().max(b.len()).min(n) {
        let (x, y) = (f(a.get(i).copied().unwrap_or(0)), f(b.get(i).copied().unwrap_or(0)));
        if x != y {
            return x as i32 - y as i32;
        }
    }
    0
}

fn wide_lower(c: u16) -> u16 {
    char::from_u32(c as u32)
        .and_then(|ch| ch.to_lowercase().next())
        .filter(|l| (*l as u32) < 0x1_0000)
        .map_or(c, |l| l as u16)
}

fn wide_upper(c: u16) -> u16 {
    char::from_u32(c as u32)
        .and_then(|ch| {
            let mut u = ch.to_uppercase();
            let first = u.next();
            if u.next().is_some() { None } else { first }
        })
        .filter(|l| (*l as u32) < 0x1_0000)
        .map_or(c, |l| l as u16)
}

extern "win64" fn wcsncmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    wide_compare(a, b, n, false)
}

extern "win64" fn _wcsicmp(a: *const u16, b: *const u16) -> i32 {
    wide_compare(a, b, usize::MAX, true)
}

extern "win64" fn _wcsnicmp(a: *const u16, b: *const u16, n: usize) -> i32 {
    wide_compare(a, b, n, true)
}

extern "win64" fn towlower(c: u32) -> u32 {
    wide_lower(c as u16) as u32
}

extern "win64" fn towupper(c: u32) -> u32 {
    wide_upper(c as u16) as u32
}

extern "win64" fn wcsncpy(dst: *mut u16, src: *const u16, n: usize) -> *mut u16 {
    // SAFETY: the program's string and a buffer of `n` units, padded with
    // NULs as the C standard says.
    unsafe {
        let s = wstr(src);
        for i in 0..n {
            *dst.add(i) = s.get(i).copied().unwrap_or(0);
        }
    }
    dst
}

extern "win64" fn wcscat(dst: *mut u16, src: *const u16) -> *mut u16 {
    // SAFETY: the program's strings; `dst` has room for both.
    unsafe {
        let n = wstr(dst).len();
        let s = wstr(src);
        core::ptr::copy(s.as_ptr(), dst.add(n), s.len());
        *dst.add(n + s.len()) = 0;
    }
    dst
}

extern "win64" fn wcschr(s: *const u16, c: u16) -> *const u16 {
    // SAFETY: the program's string; the NUL counts as part of it.
    let w = unsafe { wstr(s) };
    if c == 0 {
        // SAFETY: one past the last unit is the NUL.
        return unsafe { s.add(w.len()) };
    }
    w.iter().position(|&x| x == c).map_or(core::ptr::null(), |i| unsafe { s.add(i) })
}

extern "win64" fn wcsrchr(s: *const u16, c: u16) -> *const u16 {
    // SAFETY: as for `wcschr`.
    let w = unsafe { wstr(s) };
    if c == 0 {
        // SAFETY: as above.
        return unsafe { s.add(w.len()) };
    }
    w.iter().rposition(|&x| x == c).map_or(core::ptr::null(), |i| unsafe { s.add(i) })
}

extern "win64" fn wcsstr(s: *const u16, sub: *const u16) -> *const u16 {
    // SAFETY: the program's strings.
    let (w, n) = unsafe { (wstr(s), wstr(sub)) };
    if n.is_empty() {
        return s;
    }
    w.windows(n.len()).position(|win| win == n).map_or(core::ptr::null(), |i| unsafe { s.add(i) })
}

extern "win64" fn strcpy(dst: *mut u8, src: *const u8) -> *mut u8 {
    // SAFETY: see above; the NUL is copied too.
    unsafe { core::ptr::copy(src, dst, cstr(src).len() + 1) };
    dst
}

extern "win64" fn wcscpy(dst: *mut u16, src: *const u16) -> *mut u16 {
    // SAFETY: see above.
    unsafe { core::ptr::copy(src, dst, wstr(src).len() + 1) };
    dst
}

extern "win64" fn strncpy(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    // SAFETY: see above; C pads with NULs up to `n`.
    unsafe {
        let s = cstr(src);
        let k = s.len().min(n);
        core::ptr::copy(src, dst, k);
        core::ptr::write_bytes(dst.add(k), 0, n - k);
    }
    dst
}

extern "win64" fn strcat(dst: *mut u8, src: *const u8) -> *mut u8 {
    // SAFETY: see above.
    unsafe { strcpy(dst.add(cstr(dst).len()), src) };
    dst
}

extern "win64" fn strncat(dst: *mut u8, src: *const u8, n: usize) -> *mut u8 {
    // SAFETY: see above.
    unsafe {
        let end = dst.add(cstr(dst).len());
        let k = cstr(src).len().min(n);
        core::ptr::copy(src, end, k);
        end.add(k).write(0);
    }
    dst
}

extern "win64" fn strchr(s: *const u8, c: i32) -> *const u8 {
    // SAFETY: see above; the terminating NUL can be found too.
    let t = unsafe { core::slice::from_raw_parts(s, cstr(s).len() + 1) };
    t.iter().position(|&b| b == c as u8).map_or(core::ptr::null(), |i| s.wrapping_add(i))
}

extern "win64" fn strrchr(s: *const u8, c: i32) -> *const u8 {
    // SAFETY: see above.
    let t = unsafe { core::slice::from_raw_parts(s, cstr(s).len() + 1) };
    t.iter().rposition(|&b| b == c as u8).map_or(core::ptr::null(), |i| s.wrapping_add(i))
}

extern "win64" fn strstr(h: *const u8, n: *const u8) -> *const u8 {
    // SAFETY: see above.
    let (hs, ns) = unsafe { (cstr(h), cstr(n)) };
    if ns.is_empty() {
        return h;
    }
    hs.windows(ns.len()).position(|w| w == ns).map_or(core::ptr::null(), |i| h.wrapping_add(i))
}

/// Length of the start of `s` made of bytes in `set` (`accept`) or not
/// in it.
fn span(s: *const u8, set: *const u8, accept: bool) -> usize {
    // SAFETY: NUL-terminated strings.
    let (s, set) = unsafe { (cstr(s), cstr(set)) };
    s.iter().position(|b| set.contains(b) != accept).unwrap_or(s.len())
}

extern "win64" fn strspn(s: *const u8, set: *const u8) -> usize {
    span(s, set, true)
}

extern "win64" fn strcspn(s: *const u8, set: *const u8) -> usize {
    span(s, set, false)
}

extern "win64" fn strpbrk(s: *const u8, set: *const u8) -> *const u8 {
    let n = span(s, set, false);
    // SAFETY: `n` is at most the string length.
    if unsafe { *s.add(n) } == 0 { core::ptr::null() } else { s.wrapping_add(n) }
}

extern "win64" fn strdup(s: *const u8) -> *mut u8 {
    // SAFETY: see above.
    let n = unsafe { cstr(s) }.len() + 1;
    let p = malloc(n);
    if !p.is_null() {
        // SAFETY: both hold `n` bytes.
        unsafe { core::ptr::copy_nonoverlapping(s, p, n) };
    }
    p
}

extern "win64" fn _strdup(s: *const u8) -> *mut u8 {
    strdup(s)
}

/// Parses an integer as `strtol` does; returns (value, bytes used, overflow).
fn parse_integer(s: &[u8], mut base: u32) -> (u64, bool, usize, bool) {
    let mut i = 0;
    while i < s.len() && class(s[i]) & 8 != 0 {
        i += 1;
    }
    let mut neg = false;
    if i < s.len() && (s[i] == b'+' || s[i] == b'-') {
        neg = s[i] == b'-';
        i += 1;
    }
    if (base == 0 || base == 16) && s[i..].len() >= 2 && s[i] == b'0' && (s[i + 1] | 0x20) == b'x' {
        base = 16;
        i += 2;
    } else if base == 0 && s.get(i) == Some(&b'0') {
        base = 8;
    } else if base == 0 {
        base = 10;
    }
    let start = i;
    let mut v: u64 = 0;
    let mut overflow = false;
    while let Some(d) = s.get(i).and_then(|&c| (c as char).to_digit(base)) {
        match v.checked_mul(base as u64).and_then(|x| x.checked_add(d as u64)) {
            Some(x) => v = x,
            None => overflow = true,
        }
        i += 1;
    }
    if i == start {
        return (0, false, 0, false);
    }
    (v, neg, i, overflow)
}

extern "win64" fn strtol(s: *const u8, end: *mut *const u8, base: i32) -> i32 {
    // SAFETY: see above.
    let (v, neg, used, overflow) = parse_integer(unsafe { cstr(s) }, base as u32);
    // SAFETY: optional out pointer.
    unsafe { put(end, s.wrapping_add(used)) };
    let limit = if neg { 1u64 << 31 } else { (1u64 << 31) - 1 };
    if overflow || v > limit {
        set_errno(34); // ERANGE
        return if neg { i32::MIN } else { i32::MAX };
    }
    if neg { (v as i64).wrapping_neg() as i32 } else { v as i32 }
}

extern "win64" fn strtoul(s: *const u8, end: *mut *const u8, base: i32) -> u32 {
    // SAFETY: see above.
    let (v, neg, used, overflow) = parse_integer(unsafe { cstr(s) }, base as u32);
    // SAFETY: optional out pointer.
    unsafe { put(end, s.wrapping_add(used)) };
    if overflow || v > u32::MAX as u64 {
        set_errno(34);
        return u32::MAX;
    }
    if neg { (v as u32).wrapping_neg() } else { v as u32 }
}

extern "win64" fn _strtoi64(s: *const u8, end: *mut *const u8, base: i32) -> i64 {
    // SAFETY: see above.
    let (v, neg, used, overflow) = parse_integer(unsafe { cstr(s) }, base as u32);
    // SAFETY: optional out pointer.
    unsafe { put(end, s.wrapping_add(used)) };
    let limit = if neg { 1u64 << 63 } else { (1u64 << 63) - 1 };
    if overflow || v > limit {
        set_errno(34);
        return if neg { i64::MIN } else { i64::MAX };
    }
    if neg { (v as i64).wrapping_neg() } else { v as i64 }
}

extern "win64" fn _strtoui64(s: *const u8, end: *mut *const u8, base: i32) -> u64 {
    // SAFETY: see above.
    let (v, neg, used, overflow) = parse_integer(unsafe { cstr(s) }, base as u32);
    // SAFETY: optional out pointer.
    unsafe { put(end, s.wrapping_add(used)) };
    if overflow {
        set_errno(34);
        return u64::MAX;
    }
    if neg { v.wrapping_neg() } else { v }
}

extern "win64" fn strtoll(s: *const u8, end: *mut *const u8, base: i32) -> i64 {
    _strtoi64(s, end, base)
}

extern "win64" fn strtoull(s: *const u8, end: *mut *const u8, base: i32) -> u64 {
    _strtoui64(s, end, base)
}

extern "win64" fn atoi(s: *const u8) -> i32 {
    strtol(s, core::ptr::null_mut(), 10)
}

extern "win64" fn atol(s: *const u8) -> i32 {
    strtol(s, core::ptr::null_mut(), 10)
}

static ERROR_TEXTS: &[(i32, &[u8])] = &[
    (0, b"No error\0"),
    (2, b"No such file or directory\0"),
    (9, b"Bad file descriptor\0"),
    (12, b"Not enough space\0"),
    (13, b"Permission denied\0"),
    (22, b"Invalid argument\0"),
    (34, b"Result too large\0"),
];

extern "win64" fn strerror(e: i32) -> *const u8 {
    strerror_text(e)
}

/// The message of an errno value, NUL-terminated.
pub(super) fn strerror_text(e: i32) -> *const u8 {
    ERROR_TEXTS
        .iter()
        .find(|(n, _)| *n == e)
        .map_or(c"Unknown error".as_ptr() as *const u8, |(_, t)| t.as_ptr())
}

/// Sorts with the program's comparison function (insertion sort into a
/// copy, stable and simple; fine for the sizes console programs sort).
extern "win64" fn qsort(
    base: *mut u8,
    n: usize,
    size: usize,
    cmp: extern "win64" fn(*const u8, *const u8) -> i32,
) {
    // The program's comparison, called without the winrun lock.
    sort(base, n, size, &mut |a, b| call_out(|| cmp(a, b)));
}

/// Sorts `n` elements of `size` bytes at `base` (insertion sort: stable,
/// and the arrays programs sort this way are small).
pub(super) fn sort(
    base: *mut u8,
    n: usize,
    size: usize,
    cmp: &mut dyn FnMut(*const u8, *const u8) -> i32,
) {
    if n < 2 || size == 0 {
        return;
    }
    let mut tmp = alloc::vec![0u8; size];
    for i in 1..n {
        // SAFETY: elements i and j are inside the array of `n` elements.
        unsafe {
            core::ptr::copy_nonoverlapping(base.add(i * size), tmp.as_mut_ptr(), size);
            let mut j = i;
            while j > 0 && cmp(base.add((j - 1) * size), tmp.as_ptr()) > 0 {
                core::ptr::copy_nonoverlapping(base.add((j - 1) * size), base.add(j * size), size);
                j -= 1;
            }
            core::ptr::copy_nonoverlapping(tmp.as_ptr(), base.add(j * size), size);
        }
    }
}

/// The linear congruential generator the C standard gives as an example.
extern "win64" fn rand() -> i32 {
    // SAFETY: single-threaded.
    unsafe {
        let s = RAND.ptr();
        *s = (*s).wrapping_mul(1_103_515_245).wrapping_add(12345);
        ((*s >> 16) & 0x7fff) as i32
    }
}

extern "win64" fn srand(seed: u32) {
    // SAFETY: single-threaded.
    unsafe { *RAND.ptr() = seed };
}

/// CLOCKS_PER_SEC is 1000.
extern "win64" fn clock() -> i32 {
    syscall::uptime_ms() as i32
}

// ---- Standard input and output --------------------------------------------

extern "win64" fn __iob_func() -> *mut IoBuf {
    _iob.ptr() as *mut IoBuf
}

pub(super) fn stdout() -> *const IoBuf {
    // SAFETY: entry 1 of the static array.
    unsafe { (_iob.ptr() as *const IoBuf).add(1) }
}

extern "win64" fn fwrite(data: *const u8, size: usize, n: usize, file: *const IoBuf) -> usize {
    let Some(total) = size.checked_mul(n) else { return 0 };
    if total == 0 {
        return 0;
    }
    // SAFETY: the program passes `size * n` bytes.
    let bytes = unsafe { core::slice::from_raw_parts(data, total) };
    if write_stream(file, bytes) { n } else { 0 }
}

extern "win64" fn fputc(c: i32, file: *const IoBuf) -> i32 {
    if write_stream(file, &[c as u8]) { c & 0xff } else { EOF }
}

/// Wide characters go to the stream as UTF-8, like the wide printf.
extern "win64" fn fputwc(c: u16, file: *const IoBuf) -> u16 {
    let ch = char::from_u32(c.into()).unwrap_or(char::REPLACEMENT_CHARACTER);
    let mut b = [0u8; 4];
    if write_stream(file, ch.encode_utf8(&mut b).as_bytes()) { c } else { 0xffff }
}

extern "win64" fn putwc(c: u16, file: *const IoBuf) -> u16 {
    fputwc(c, file)
}

extern "win64" fn putwchar(c: u16) -> u16 {
    fputwc(c, stdout())
}

extern "win64" fn fputws(s: *const u16, file: *const IoBuf) -> i32 {
    // SAFETY: a NUL-terminated UTF-16 string.
    let text = super::utf16_to_string(unsafe { wstr(s) });
    if write_stream(file, text.as_bytes()) { 0 } else { EOF }
}

extern "win64" fn vwprintf(fmt: *const u16, args: *const u64) -> i32 {
    super::ucrt::vfwprintf(stdout(), fmt, args)
}

extern "win64" fn putc(c: i32, file: *const IoBuf) -> i32 {
    fputc(c, file)
}

extern "win64" fn putchar(c: i32) -> i32 {
    fputc(c, stdout())
}

extern "win64" fn fputs(s: *const u8, file: *const IoBuf) -> i32 {
    // SAFETY: a NUL-terminated string.
    if write_stream(file, unsafe { cstr(s) }) { 0 } else { EOF }
}

extern "win64" fn puts(s: *const u8) -> i32 {
    // SAFETY: a NUL-terminated string.
    let ok = write_stream(stdout(), unsafe { cstr(s) }) && write_stream(stdout(), b"\n");
    if ok { 0 } else { EOF }
}

extern "win64" fn fflush(_file: *const IoBuf) -> i32 {
    0
}

// ---- Environment -----------------------------------------------------------

/// The narrow `environ` array, up to date.
pub(super) fn narrow_environ() -> u64 {
    let generation = crate::env::generation();
    // SAFETY: under the winrun lock.
    unsafe {
        if (*ENVIRON_GENERATION.ptr())[0] != generation {
            let items = crate::env::strings().into_iter().map(|s| s.into_bytes()).collect();
            *_environ.ptr() = leak_array::<u8>(items).1;
            (*ENVIRON_GENERATION.ptr())[0] = generation;
        }
        *_environ.ptr()
    }
}

/// The wide `_wenviron` array, up to date.
pub(super) fn wide_environ() -> u64 {
    let generation = crate::env::generation();
    // SAFETY: under the winrun lock.
    unsafe {
        if (*ENVIRON_GENERATION.ptr())[1] != generation {
            let items = crate::env::strings().iter().map(|s| s.encode_utf16().collect()).collect();
            *_wenviron.ptr() = leak_array::<u16>(items).1;
            (*ENVIRON_GENERATION.ptr())[1] = generation;
        }
        *_wenviron.ptr()
    }
}

/// The value part of the `environ` entry for `name`, if any.
fn find_env<T: Copy + Into<u32>>(list: u64, name: &str) -> *const T {
    let name: Vec<u32> = name.chars().map(|c| c.to_ascii_uppercase() as u32).collect();
    let mut i = 0;
    loop {
        // SAFETY: a NUL-terminated array of NUL-terminated strings built by
        // `narrow_environ` or `wide_environ`.
        let entry = unsafe { *(list as *const *const T).add(i) };
        if entry.is_null() {
            return core::ptr::null();
        }
        let mut j = 0;
        loop {
            // SAFETY: inside the entry, which has its NUL.
            let c: u32 = unsafe { *entry.add(j) }.into();
            if j == name.len() {
                if c == '=' as u32 {
                    // SAFETY: as above.
                    return unsafe { entry.add(j + 1) };
                }
                break;
            }
            let upper = char::from_u32(c).map_or(c, |ch| ch.to_ascii_uppercase() as u32);
            if c == 0 || upper != name[j] {
                break;
            }
            j += 1;
        }
        i += 1;
    }
}

pub(super) extern "win64" fn getenv(name: *const u8) -> *const u8 {
    // SAFETY: the program passes a NUL-terminated name.
    let name = alloc::string::String::from_utf8_lossy(unsafe { super::cstr(name) }).into_owned();
    find_env::<u8>(narrow_environ(), &name)
}

pub(super) extern "win64" fn _wgetenv(name: *const u16) -> *const u16 {
    // SAFETY: as above.
    let name = super::utf16_to_string(unsafe { super::wstr(name) });
    find_env::<u16>(wide_environ(), &name)
}

/// `NAME=value`; an empty value removes the variable. 0 or -1.
fn putenv(item: &str) -> i32 {
    let Some((name, value)) = item.split_once('=') else {
        set_errno(22);
        return -1;
    };
    let value = (!value.is_empty()).then_some(value);
    if crate::env::set(name, value) {
        0
    } else {
        set_errno(22); // EINVAL
        -1
    }
}

pub(super) extern "win64" fn _putenv(item: *const u8) -> i32 {
    // SAFETY: a NUL-terminated string.
    putenv(&alloc::string::String::from_utf8_lossy(unsafe { super::cstr(item) }))
}

pub(super) extern "win64" fn _wputenv(item: *const u16) -> i32 {
    // SAFETY: as above.
    putenv(&super::utf16_to_string(unsafe { super::wstr(item) }))
}

fn putenv_s(name: alloc::string::String, value: alloc::string::String) -> i32 {
    let value = (!value.is_empty()).then_some(value.as_str());
    if crate::env::set(&name, value) { 0 } else { 22 }
}

pub(super) extern "win64" fn _putenv_s(name: *const u8, value: *const u8) -> i32 {
    // SAFETY: NUL-terminated strings.
    let (n, v) = unsafe { (super::cstr(name), super::cstr(value)) };
    putenv_s(
        alloc::string::String::from_utf8_lossy(n).into_owned(),
        alloc::string::String::from_utf8_lossy(v).into_owned(),
    )
}

pub(super) extern "win64" fn _wputenv_s(name: *const u16, value: *const u16) -> i32 {
    // SAFETY: as above.
    let (n, v) = unsafe { (super::wstr(name), super::wstr(value)) };
    putenv_s(super::utf16_to_string(n), super::utf16_to_string(v))
}

/// Copies a found value into `buf` (`size` characters): errno 34
/// (ERANGE) when it does not fit; `len` gets the size needed, NUL
/// included, or 0 when the variable does not exist.
fn copy_env_value<T: Copy + Default + PartialEq>(
    len: *mut usize,
    buf: *mut T,
    size: usize,
    value: *const T,
) -> i32 {
    let n = if value.is_null() {
        0
    } else {
        let mut n = 0;
        // SAFETY: a NUL-terminated value inside an environ entry.
        while unsafe { *value.add(n) } != T::default() {
            n += 1;
        }
        n + 1
    };
    // SAFETY: the program passes valid pointers.
    unsafe {
        put(len, n);
        if n == 0 {
            if !buf.is_null() && size > 0 {
                buf.write(T::default());
            }
            return 0;
        }
        if buf.is_null() || size < n {
            return 34;
        }
        core::ptr::copy_nonoverlapping(value, buf, n);
    }
    0
}

pub(super) extern "win64" fn getenv_s(
    len: *mut usize,
    buf: *mut u8,
    size: usize,
    name: *const u8,
) -> i32 {
    getenv_s_generic(len, buf, size, getenv(name))
}

pub(super) extern "win64" fn _wgetenv_s(
    len: *mut usize,
    buf: *mut u16,
    size: usize,
    name: *const u16,
) -> i32 {
    getenv_s_generic(len, buf, size, _wgetenv(name))
}

fn getenv_s_generic<T: Copy + Default + PartialEq>(
    len: *mut usize,
    buf: *mut T,
    size: usize,
    value: *const T,
) -> i32 {
    copy_env_value(len, buf, size, value)
}

/// A `malloc`ed copy of the value (null when the variable does not exist).
fn dupenv<T: Copy + Default + PartialEq>(
    out: *mut *mut T,
    len: *mut usize,
    value: *const T,
) -> i32 {
    let mut n = 0;
    if !value.is_null() {
        // SAFETY: as in `getenv_s`.
        while unsafe { *value.add(n) } != T::default() {
            n += 1;
        }
        n += 1;
    }
    let copy = if n == 0 {
        core::ptr::null_mut()
    } else {
        let p = malloc(n * core::mem::size_of::<T>()) as *mut T;
        if p.is_null() {
            return 12;
        }
        // SAFETY: a fresh block of `n` characters.
        unsafe { core::ptr::copy_nonoverlapping(value, p, n) };
        p
    };
    // SAFETY: the program passes valid pointers.
    unsafe {
        put(out, copy);
        put(len, n);
    }
    0
}

pub(super) extern "win64" fn _dupenv_s(out: *mut *mut u8, len: *mut usize, name: *const u8) -> i32 {
    dupenv(out, len, getenv(name))
}

pub(super) extern "win64" fn _wdupenv_s(
    out: *mut *mut u16,
    len: *mut usize,
    name: *const u16,
) -> i32 {
    dupenv(out, len, _wgetenv(name))
}

pub(super) extern "win64" fn __p__environ() -> *mut u64 {
    narrow_environ();
    _environ.ptr()
}

pub(super) extern "win64" fn __p__wenviron() -> *mut u64 {
    wide_environ();
    _wenviron.ptr()
}

/// Low-level read (`crtio.rs` has the descriptors).
extern "win64" fn _read(fd: i32, buf: *mut u8, n: u32) -> i32 {
    if buf.is_null() {
        set_errno(9);
        return -1;
    }
    // SAFETY: the program passed room for `n` bytes.
    let out = unsafe { core::slice::from_raw_parts_mut(buf, n as usize) };
    super::crtio::read_fd(fd, out)
}

/// Reads a byte of standard input (typed into the console window).
extern "win64" fn getchar() -> i32 {
    fgetc(_iob.ptr() as *const IoBuf)
}

pub(super) extern "win64" fn vfprintf(file: *const IoBuf, fmt: *const u8, args: *const u64) -> i32 {
    if stream(file) == Some(0) || (stream(file).is_none() && file_stream(file).is_none()) {
        set_errno(9);
        return -1;
    }
    let mut va = VaList::new(args);
    let mut ok = true;
    // SAFETY: the program's format and arguments.
    let n = unsafe {
        printf::format(fmt, &mut va, &mut |b| {
            ok &= write_stream(file, b);
        })
    };
    if ok { n as i32 } else { -1 }
}

// ---- Files ----------------------------------------------------------------

/// Opens a file: modes "r", "w", "a", with "+" and "b"/"t" (text and binary
/// are the same: no line-ending translation).
extern "win64" fn fopen(path: *const u8, mode: *const u8) -> *mut IoBuf {
    fopen_stream(path, mode)
}

pub(super) fn fopen_stream(path: *const u8, mode: *const u8) -> *mut IoBuf {
    // SAFETY: NUL-terminated strings.
    let (path, mode) = unsafe { (cstr(path), cstr(mode)) };
    let path = alloc::string::String::from_utf8_lossy(path);
    let plus = mode.contains(&b'+');
    let (read, write, disposition, append) = match mode.first() {
        Some(b'r') => (true, plus, crate::files::OPEN_EXISTING, false),
        Some(b'w') => (plus, true, crate::files::CREATE_ALWAYS, false),
        Some(b'a') => (plus, true, crate::files::OPEN_ALWAYS, true),
        _ => {
            set_errno(22);
            return core::ptr::null_mut();
        }
    };
    let handle = match crate::files::open(&path, read, write, disposition) {
        Ok((h, _)) => h,
        Err(e) => {
            set_errno(match e {
                2 | 3 => 2,   // ENOENT
                5 | 19 => 13, // EACCES
                _ => 22,
            });
            return core::ptr::null_mut();
        }
    };
    if let Some(f) = crate::files::file(handle) {
        f.append = append;
    }
    // In msvcrt.dll a `FILE` outside `_iob` is followed by the critical
    // section that `_lock_file` enters (MinGW's stdio does so inline).
    let p = HEAP.alloc(STREAM_SIZE as u64) as *mut FileStream;
    if p.is_null() {
        crate::files::close(handle);
        set_errno(12);
        return core::ptr::null_mut();
    }
    // SAFETY: a fresh block of `STREAM_SIZE` bytes; zeroes are an unlocked
    // critical section.
    unsafe {
        core::ptr::write_bytes(p as *mut u8, 0, STREAM_SIZE);
        p.write(FileStream { magic: STREAM_MAGIC, handle, flags: 0, fd: 0, pushback: 0, rest: 0 });
    }
    p as *mut IoBuf
}

extern "win64" fn fclose(file: *mut IoBuf) -> i32 {
    match file_stream(file) {
        Some(s) => {
            crate::files::close(s.handle);
            super::crtio::forget(s.fd);
            s.magic = 0;
            HEAP.free(file as *mut u8);
            0
        }
        None if stream(file).is_some() => 0,
        None => EOF,
    }
}

pub(super) fn read_stream(file: *const IoBuf, out: &mut [u8]) -> usize {
    // A byte given back with `ungetc` comes first.
    if let Some(c) = super::crtio::take_pushback(file)
        && let Some((first, rest)) = out.split_first_mut()
    {
        *first = c;
        return 1 + if rest.is_empty() { 0 } else { read_stream(file, rest) };
    }
    let Some(s) = file_stream(file) else {
        if stream(file) == Some(0) {
            return read_stdin(out);
        }
        set_errno(9);
        return 0;
    };
    match crate::files::file(s.handle).map(|f| f.read(out)) {
        Some(Ok(n)) => {
            if n < out.len() {
                s.flags |= 1;
            }
            n
        }
        _ => {
            s.flags |= 2;
            0
        }
    }
}

/// End of standard input seen (feof(stdin)).
pub(super) static STDIN_END: Global<bool> = Global::new(false);

/// Reads standard input. Fills `out` unless the input ends, like a
/// stream read; a line typed into the window comes in as it is.
fn read_stdin(out: &mut [u8]) -> usize {
    if super::crtio::binary(0) {
        return super::crtio::read_binary_stdin(out);
    }
    let mut n = 0;
    while n < out.len() {
        let got = crate::process::std_read(&mut out[n..]);
        if got == 0 {
            // SAFETY: single-threaded.
            unsafe { *STDIN_END.ptr() = true };
            break;
        }
        n += got;
        // Text mode: "\r\n" becomes "\n".
        if n >= 2 && out[n - 2] == b'\r' && out[n - 1] == b'\n' {
            out[n - 2] = b'\n';
            n -= 1;
        }
        if out[n - 1] == b'\n' {
            break;
        }
    }
    n
}

extern "win64" fn fread(buf: *mut u8, size: usize, n: usize, file: *const IoBuf) -> usize {
    let Some(total) = size.checked_mul(n) else { return 0 };
    if total == 0 {
        return 0;
    }
    // SAFETY: the program passed room for `size * n` bytes.
    let out = unsafe { core::slice::from_raw_parts_mut(buf, total) };
    read_stream(file, out) / size
}

extern "win64" fn fgetc(file: *const IoBuf) -> i32 {
    let mut b = [0u8];
    if read_stream(file, &mut b) == 1 { b[0] as i32 } else { EOF }
}

extern "win64" fn getc(file: *const IoBuf) -> i32 {
    fgetc(file)
}

/// Reads a line (with its newline) of at most `n - 1` bytes.
extern "win64" fn fgets(buf: *mut u8, n: i32, file: *const IoBuf) -> *mut u8 {
    if n <= 0 || buf.is_null() {
        return core::ptr::null_mut();
    }
    let mut i = 0usize;
    while i + 1 < n as usize {
        let c = fgetc(file);
        if c == EOF {
            break;
        }
        // SAFETY: below `n` bytes.
        unsafe { buf.add(i).write(c as u8) };
        i += 1;
        if c == b'\n' as i32 {
            break;
        }
    }
    if i == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: `i < n`.
    unsafe { buf.add(i).write(0) };
    buf
}

extern "win64" fn fseek(file: *const IoBuf, offset: i32, origin: i32) -> i32 {
    let Some(s) = file_stream(file) else { return -1 };
    match crate::files::file(s.handle).map(|f| f.seek(offset as i64, origin as u32)) {
        Some(Ok(_)) => {
            s.flags &= !1;
            0
        }
        _ => {
            set_errno(22);
            -1
        }
    }
}

extern "win64" fn ftell(file: *const IoBuf) -> i32 {
    let Some(s) = file_stream(file) else { return -1 };
    crate::files::file(s.handle).map_or(-1, |f| f.pos.min(i32::MAX as u64) as i32)
}

extern "win64" fn rewind(file: *const IoBuf) {
    fseek(file, 0, 0);
    if let Some(s) = file_stream(file) {
        s.flags = 0;
    }
}

extern "win64" fn feof(file: *const IoBuf) -> i32 {
    if stream(file) == Some(0) {
        // SAFETY: single-threaded.
        return unsafe { *STDIN_END.ptr() } as i32;
    }
    file_stream(file).map_or(0, |s| (s.flags & 1) as i32)
}

extern "win64" fn ferror(file: *const IoBuf) -> i32 {
    file_stream(file).map_or(0, |s| ((s.flags >> 1) & 1) as i32)
}

extern "win64" fn remove(path: *const u8) -> i32 {
    // SAFETY: a NUL-terminated string.
    let path = alloc::string::String::from_utf8_lossy(unsafe { cstr(path) });
    match crate::files::remove(&path, false) {
        Ok(()) => 0,
        Err(_) => {
            set_errno(2);
            -1
        }
    }
}

extern "win64" fn rename(from: *const u8, to: *const u8) -> i32 {
    // SAFETY: NUL-terminated strings.
    let (from, to) = unsafe { (cstr(from), cstr(to)) };
    let (from, to) =
        (alloc::string::String::from_utf8_lossy(from), alloc::string::String::from_utf8_lossy(to));
    match crate::files::rename(&from, &to, false) {
        Ok(()) => 0,
        Err(_) => {
            set_errno(13);
            -1
        }
    }
}

extern "win64" fn vprintf(fmt: *const u8, args: *const u64) -> i32 {
    vfprintf(stdout(), fmt, args)
}

/// Formats into `dst` of `cap` bytes. Returns the full length, or -1 when
/// it did not fit (Microsoft's `_vsnprintf`) when `c99` is false.
pub(super) fn print_to(
    dst: *mut u8,
    cap: usize,
    fmt: *const u8,
    args: *const u64,
    c99: bool,
) -> i32 {
    let mut va = VaList::new(args);
    let mut n = 0usize;
    // SAFETY: the program's format and arguments; writes stay below `cap`.
    let total = unsafe {
        printf::format(fmt, &mut va, &mut |b| {
            for &c in b {
                if n < cap {
                    dst.add(n).write(c);
                }
                n += 1;
            }
        })
    };
    if cap > 0 {
        let end = if c99 { total.min(cap - 1) } else { total.min(cap) };
        if end < cap {
            // SAFETY: inside the buffer.
            unsafe { dst.add(end).write(0) };
        } else if c99 {
            // SAFETY: inside the buffer.
            unsafe { dst.add(cap - 1).write(0) };
        }
    }
    if !c99 && total > cap { -1 } else { total as i32 }
}

extern "win64" fn vsprintf(dst: *mut u8, fmt: *const u8, args: *const u64) -> i32 {
    print_to(dst, usize::MAX / 2, fmt, args, true)
}

extern "win64" fn vsnprintf(dst: *mut u8, cap: usize, fmt: *const u8, args: *const u64) -> i32 {
    print_to(dst, cap, fmt, args, true)
}

extern "win64" fn _vsnprintf(dst: *mut u8, cap: usize, fmt: *const u8, args: *const u64) -> i32 {
    print_to(dst, cap, fmt, args, false)
}

variadic!(printf, 1, vprintf);
variadic!(fprintf, 2, vfprintf);
variadic!(wprintf, 1, vwprintf);
variadic!(fwprintf, 2, vfwprintf);
variadic!(sprintf, 2, vsprintf);
variadic!(snprintf, 3, vsnprintf);
variadic!(_snprintf, 3, _vsnprintf);

// ---- Threads ---------------------------------------------------------------

/// `_beginthreadex`: `CreateThread` with the C runtime's types. Returns the
/// thread handle, or 0 with `errno` set.
extern "win64" fn _beginthreadex(
    security: u64,
    stack_size: u32,
    start: u64,
    arg: u64,
    flags: u32,
    id_out: *mut u32,
) -> u64 {
    let h = super::synch::CreateThread(security, stack_size as u64, start, arg, flags, id_out);
    if h == 0 {
        set_errno(if start == 0 { 22 } else { 11 }); // EINVAL, EAGAIN
    }
    h
}

/// `_beginthread`: the start function returns nothing, so the thread's exit
/// code is undefined (as documented). Returns the handle or -1.
extern "win64" fn _beginthread(start: u64, stack_size: u32, arg: u64) -> u64 {
    match _beginthreadex(0, stack_size, start, arg, 0, core::ptr::null_mut()) {
        0 => u64::MAX,
        h => h,
    }
}

extern "win64" fn _endthreadex(code: u32) -> ! {
    super::synch::ExitThread(code)
}

extern "win64" fn _endthread() -> ! {
    super::synch::ExitThread(0)
}
