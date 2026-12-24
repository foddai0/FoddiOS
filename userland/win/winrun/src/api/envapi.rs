//! KERNEL32.dll: environment variables, the computer's name, temporary
//! files and path searches, from Microsoft's public documentation of
//! `GetEnvironmentVariable`, `ExpandEnvironmentStrings`, `GetTempPath`,
//! `GetTempFileName` and `SearchPath`. The variables themselves live in
//! `crate::env`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::fail;
use super::{cstr, utf16_to_string, wstr};
use crate::env;
use crate::files::{self, werr};
use crate::memory::HEAP;
use crate::process::set_last_error;
use alloc::string::String;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    ExpandEnvironmentStringsA, ExpandEnvironmentStringsW, FreeEnvironmentStringsA,
    FreeEnvironmentStringsW, GetComputerNameA, GetComputerNameW, GetEnvironmentStrings,
    GetEnvironmentStringsA, GetEnvironmentStringsW, GetEnvironmentVariableA,
    GetEnvironmentVariableW, GetTempFileNameA, GetTempFileNameW, GetTempPath2A, GetTempPath2W,
    GetTempPathA, GetTempPathW, SearchPathA, SearchPathW, SetEnvironmentStringsW,
    SetEnvironmentVariableA, SetEnvironmentVariableW,
}

/// A NUL-terminated ANSI (UTF-8) string argument, `None` for null.
fn a(p: *const u8) -> Option<String> {
    // SAFETY: null or a NUL-terminated string from the program.
    (!p.is_null()).then(|| String::from_utf8_lossy(unsafe { cstr(p) }).into_owned())
}

/// A NUL-terminated UTF-16 string argument, `None` for null.
fn w(p: *const u16) -> Option<String> {
    // SAFETY: as above.
    (!p.is_null()).then(|| utf16_to_string(unsafe { wstr(p) }))
}

/// A character type of the A and W functions.
pub(super) trait Unit: Copy + Default {
    fn encode(s: &str) -> Vec<Self>;
}

impl Unit for u8 {
    fn encode(s: &str) -> Vec<u8> {
        s.as_bytes().to_vec()
    }
}

impl Unit for u16 {
    fn encode(s: &str) -> Vec<u16> {
        s.encode_utf16().collect()
    }
}

/// The usual answer of functions that fill a buffer of `size`
/// characters: the length copied (without the NUL) when it fits, else the
/// size needed (with the NUL) and nothing copied.
pub(super) fn answer<T: Unit>(text: &str, buf: *mut T, size: u32) -> u32 {
    let units = T::encode(text);
    if buf.is_null() || units.len() + 1 > size as usize {
        return units.len() as u32 + 1;
    }
    // SAFETY: the program passed a buffer of `size` characters.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
        buf.add(units.len()).write(T::default());
    }
    set_last_error(0);
    units.len() as u32
}

// ---- Variables -------------------------------------------------------------

fn get_variable<T: Unit>(name: Option<String>, buf: *mut T, size: u32) -> u32 {
    match name.and_then(|n| env::get(&n)) {
        Some(v) => answer(&v, buf, size),
        None => fail(error::ENVVAR_NOT_FOUND, 0),
    }
}

extern "win64" fn GetEnvironmentVariableA(name: *const u8, buf: *mut u8, size: u32) -> u32 {
    get_variable(a(name), buf, size)
}

extern "win64" fn GetEnvironmentVariableW(name: *const u16, buf: *mut u16, size: u32) -> u32 {
    get_variable(w(name), buf, size)
}

fn set_variable(name: Option<String>, value: Option<String>) -> BOOL {
    let Some(name) = name else { return fail(error::INVALID_PARAMETER, FALSE) };
    if value.is_none() && env::get(&name).is_none() {
        return fail(error::ENVVAR_NOT_FOUND, FALSE);
    }
    if env::set(&name, value.as_deref()) { TRUE } else { fail(error::INVALID_PARAMETER, FALSE) }
}

extern "win64" fn SetEnvironmentVariableA(name: *const u8, value: *const u8) -> BOOL {
    set_variable(a(name), a(value))
}

extern "win64" fn SetEnvironmentVariableW(name: *const u16, value: *const u16) -> BOOL {
    set_variable(w(name), w(value))
}

/// The environment block: `NAME=value` strings, each ended by a NUL, and
/// one more NUL, in memory the program frees with
/// `FreeEnvironmentStrings`.
pub(super) fn block<T: Unit>() -> *mut T {
    let mut units: Vec<T> = Vec::new();
    for s in env::strings() {
        units.extend(T::encode(&s));
        units.push(T::default());
    }
    if units.is_empty() {
        units.push(T::default());
    }
    units.push(T::default());
    let bytes = units.len() * core::mem::size_of::<T>();
    let p = HEAP.alloc(bytes as u64) as *mut T;
    if p.is_null() {
        return fail(error::NOT_ENOUGH_MEMORY, p);
    }
    // SAFETY: a fresh block of `bytes` bytes.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), p, units.len()) };
    p
}

extern "win64" fn GetEnvironmentStringsA() -> *mut u8 {
    block()
}

/// The old name of `GetEnvironmentStringsA`.
extern "win64" fn GetEnvironmentStrings() -> *mut u8 {
    block()
}

extern "win64" fn GetEnvironmentStringsW() -> *mut u16 {
    block()
}

extern "win64" fn FreeEnvironmentStringsA(p: *mut u8) -> BOOL {
    if HEAP.free(p) { TRUE } else { fail(error::INVALID_PARAMETER, FALSE) }
}

pub(super) extern "win64" fn FreeEnvironmentStringsW(p: *mut u16) -> BOOL {
    FreeEnvironmentStringsA(p as *mut u8)
}

/// Reads an environment block (strings ended by an empty one).
pub fn read_block_w(p: *const u16) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = p;
    loop {
        // SAFETY: the program passed a block of NUL-terminated strings
        // ended by an empty one.
        let s = unsafe { wstr(at) };
        if s.is_empty() {
            return out;
        }
        out.push(utf16_to_string(s));
        // SAFETY: as above; the next string follows the NUL.
        at = unsafe { at.add(s.len() + 1) };
    }
}

/// The same for an ANSI block.
pub fn read_block_a(p: *const u8) -> Vec<String> {
    let mut out = Vec::new();
    let mut at = p;
    loop {
        // SAFETY: as in `read_block_w`.
        let s = unsafe { cstr(at) };
        if s.is_empty() {
            return out;
        }
        out.push(String::from_utf8_lossy(s).into_owned());
        // SAFETY: as above.
        at = unsafe { at.add(s.len() + 1) };
    }
}

extern "win64" fn SetEnvironmentStringsW(block: *const u16) -> BOOL {
    if block.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let strings = read_block_w(block);
    env::replace(env::parse(strings.iter().map(|s| s.as_str())));
    TRUE
}

/// Returns the size needed, with the NUL, whether or not it fitted.
fn expand<T: Unit>(text: Option<String>, buf: *mut T, size: u32) -> u32 {
    let Some(text) = text else { return fail(error::INVALID_PARAMETER, 0) };
    let out = env::expand(&text);
    let n = answer(&out, buf, size);
    if n as usize == T::encode(&out).len() { n + 1 } else { n }
}

extern "win64" fn ExpandEnvironmentStringsA(src: *const u8, buf: *mut u8, size: u32) -> u32 {
    expand(a(src), buf, size)
}

extern "win64" fn ExpandEnvironmentStringsW(src: *const u16, buf: *mut u16, size: u32) -> u32 {
    expand(w(src), buf, size)
}

// ---- The computer's name -----------------------------------------------------

/// `size` is in and out: the buffer's size, then the length (or the size
/// needed).
fn computer_name<T: Unit>(buf: *mut T, size: *mut u32) -> BOOL {
    if size.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passes the size of its buffer.
    let have = unsafe { size.read_unaligned() };
    let n = answer(env::COMPUTER_NAME, buf, have);
    // SAFETY: as above.
    unsafe { size.write_unaligned(n) };
    if n as usize == env::COMPUTER_NAME.len() { TRUE } else { fail(error::BUFFER_OVERFLOW, FALSE) }
}

extern "win64" fn GetComputerNameA(buf: *mut u8, size: *mut u32) -> BOOL {
    computer_name(buf, size)
}

extern "win64" fn GetComputerNameW(buf: *mut u16, size: *mut u32) -> BOOL {
    computer_name(buf, size)
}

// ---- Temporary files -------------------------------------------------------

/// The directory for temporary files, with a final backslash: TMP, TEMP or
/// USERPROFILE, else the Windows directory, as the documentation lists.
/// FoddiOS creates it when it is missing, so that programs can use it on a
/// fresh disk.
pub fn temp_dir() -> String {
    let dir = ["TMP", "TEMP", "USERPROFILE"]
        .iter()
        .find_map(|v| env::get(v).filter(|d| !d.is_empty()))
        .unwrap_or_else(|| "C:\\Windows".into());
    let mut dir = files::full_path(&dir).unwrap_or(dir);
    if files::stat(&dir).is_err() {
        // Each missing level, from the top.
        let mut at = 0;
        while let Some(i) = dir[at + 1..].find('\\').map(|i| i + at + 1) {
            let _ = files::create_dir(&dir[..i]);
            at = i;
        }
        let _ = files::create_dir(&dir);
    }
    if !dir.ends_with('\\') {
        dir.push('\\');
    }
    dir
}

extern "win64" fn GetTempPathA(size: u32, buf: *mut u8) -> u32 {
    answer(&temp_dir(), buf, size)
}

extern "win64" fn GetTempPathW(size: u32, buf: *mut u16) -> u32 {
    answer(&temp_dir(), buf, size)
}

/// The newer name; the same directory for programs that are not system
/// services.
extern "win64" fn GetTempPath2A(size: u32, buf: *mut u8) -> u32 {
    GetTempPathA(size, buf)
}

extern "win64" fn GetTempPath2W(size: u32, buf: *mut u16) -> u32 {
    GetTempPathW(size, buf)
}

const MAX_PATH: usize = 260;

/// `<dir>\<up to 3 prefix characters><hex number>.TMP`. With `unique` 0,
/// numbers are tried from one derived from the time until a file can be
/// created; it is then created, empty. Otherwise the name is only made.
fn temp_file_name(
    dir: Option<String>,
    prefix: Option<String>,
    unique: u32,
) -> Result<(String, u32), u32> {
    let dir = dir.ok_or(werr::INVALID_PARAMETER)?;
    let dir = files::full_path(&dir)?;
    let prefix: String = prefix.unwrap_or_default().chars().take(3).collect();
    let sep = if dir.ends_with('\\') { "" } else { "\\" };
    let name = |n: u32| alloc::format!("{dir}{sep}{prefix}{n:X}.TMP");
    if unique != 0 {
        let n = unique & 0xffff;
        return Ok((name(if n == 0 { unique } else { n }), unique));
    }
    let start = (libfoddi::syscall::uptime_ms() as u32 & 0xffff).max(1);
    let mut n = start;
    loop {
        let path = name(n);
        match files::open(&path, true, true, files::CREATE_NEW) {
            Ok((h, _)) => {
                files::close(h);
                return Ok((path, n));
            }
            Err(werr::FILE_EXISTS) | Err(werr::ALREADY_EXISTS) => {}
            Err(e) => return Err(e),
        }
        n = if n == 0xffff { 1 } else { n + 1 };
        if n == start {
            return Err(werr::FILE_EXISTS);
        }
    }
}

fn get_temp_file_name<T: Unit>(
    dir: Option<String>,
    prefix: Option<String>,
    unique: u32,
    out: *mut T,
) -> u32 {
    match temp_file_name(dir, prefix, unique) {
        Ok((path, n)) => {
            if answer(&path, out, MAX_PATH as u32) as usize > MAX_PATH {
                return fail(werr::FILENAME_EXCED_RANGE, 0);
            }
            set_last_error(0);
            n
        }
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn GetTempFileNameA(
    dir: *const u8,
    prefix: *const u8,
    unique: u32,
    out: *mut u8,
) -> u32 {
    get_temp_file_name(a(dir), a(prefix), unique, out)
}

extern "win64" fn GetTempFileNameW(
    dir: *const u16,
    prefix: *const u16,
    unique: u32,
    out: *mut u16,
) -> u32 {
    get_temp_file_name(w(dir), w(prefix), unique, out)
}

// ---- Searching for files -------------------------------------------------------

/// The directories `SearchPath` looks in without a path: the program's,
/// the current one, the system directories, then those of `PATH`.
pub fn search_dirs() -> Vec<String> {
    let p = crate::process::get();
    let mut dirs: Vec<String> = Vec::new();
    if let Some((d, _)) = p.path.rsplit_once('\\') {
        dirs.push(d.into());
    }
    dirs.push(p.cwd.clone());
    dirs.push("C:\\Windows\\System32".into());
    dirs.push("C:\\Windows".into());
    if let Some(path) = env::get("PATH") {
        dirs.extend(path.split(';').filter(|d| !d.is_empty()).map(|d| d.trim_matches('"').into()));
    }
    dirs
}

/// The full path of the first existing file named `file` (with `ext`
/// added when it has no extension).
pub fn search(path: Option<&str>, file: &str, ext: Option<&str>) -> Option<String> {
    let name_part = file.rsplit(['\\', '/']).next().unwrap_or(file);
    let file = match ext {
        Some(e) if !name_part.contains('.') => alloc::format!("{file}{e}"),
        _ => file.into(),
    };
    let exists = |p: &str| files::stat(p).is_ok_and(|(dir, ..)| !dir);
    if file.contains(['\\', '/', ':']) {
        let full = files::full_path(&file).ok()?;
        return exists(&full).then_some(full);
    }
    let dirs = match path {
        Some(p) => p.split(';').filter(|d| !d.is_empty()).map(String::from).collect(),
        None => search_dirs(),
    };
    dirs.iter().find_map(|d| {
        let sep = if d.ends_with('\\') { "" } else { "\\" };
        let full = files::full_path(&alloc::format!("{d}{sep}{file}")).ok()?;
        exists(&full).then_some(full)
    })
}

fn search_path<T: Unit>(
    path: Option<String>,
    file: Option<String>,
    ext: Option<String>,
    size: u32,
    buf: *mut T,
    file_part: *mut *mut T,
) -> u32 {
    let Some(file) = file.filter(|f| !f.is_empty()) else {
        return fail(error::INVALID_PARAMETER, 0);
    };
    let Some(found) = search(path.as_deref(), &file, ext.as_deref()) else {
        return fail(werr::FILE_NOT_FOUND, 0);
    };
    let n = answer(&found, buf, size);
    if n as usize == T::encode(&found).len() && !file_part.is_null() {
        let dir_len = found.rfind('\\').map_or(0, |i| i + 1);
        let offset = T::encode(&found[..dir_len]).len();
        // SAFETY: inside the buffer just filled; the program passed room
        // for a pointer.
        unsafe { file_part.write_unaligned(buf.add(offset)) };
    }
    n
}

extern "win64" fn SearchPathA(
    path: *const u8,
    file: *const u8,
    ext: *const u8,
    size: u32,
    buf: *mut u8,
    file_part: *mut *mut u8,
) -> u32 {
    search_path(a(path), a(file), a(ext), size, buf, file_part)
}

extern "win64" fn SearchPathW(
    path: *const u16,
    file: *const u16,
    ext: *const u16,
    size: u32,
    buf: *mut u16,
    file_part: *mut *mut u16,
) -> u32 {
    search_path(w(path), w(file), w(ext), size, buf, file_part)
}

// ---- The user's name (ADVAPI32.dll) ------------------------------------------

/// `size` is in and out: the buffer's size, then the characters copied
/// with the NUL (or the size needed).
fn user_name<T: Unit>(buf: *mut T, size: *mut u32) -> BOOL {
    if size.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let name = env::user_name();
    // SAFETY: the program passes the size of its buffer.
    let have = unsafe { size.read_unaligned() };
    let n = answer(&name, buf, have);
    let fits = n as usize == T::encode(&name).len();
    // SAFETY: as above.
    unsafe { size.write_unaligned(if fits { n + 1 } else { n }) };
    if fits { TRUE } else { fail(error::INSUFFICIENT_BUFFER, FALSE) }
}

pub(super) extern "win64" fn GetUserNameA(buf: *mut u8, size: *mut u32) -> BOOL {
    user_name(buf, size)
}

pub(super) extern "win64" fn GetUserNameW(buf: *mut u16, size: *mut u32) -> BOOL {
    user_name(buf, size)
}
