//! KERNEL32.dll, files: handles, reading and writing, directories and
//! searches, on the drives described in `files.rs`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::kernel32::{copy_out, fail, store};
use super::{cstr, exports, utf16_to_string, wstr};
use crate::files::{self, Object, werr};
use crate::mapping;
use crate::process::{self, STDERR, STDIN, STDOUT, set_last_error};
use alloc::string::String;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_BROKEN_PIPE: u32 = 109;
const ERROR_NO_DATA: u32 = 232;
const INVALID_FILE_ATTRIBUTES: u32 = u32::MAX;
const INVALID_SET_FILE_POINTER: u32 = u32::MAX;
const GENERIC_READ: u32 = 0x8000_0000;
const GENERIC_WRITE: u32 = 0x4000_0000;
const GENERIC_ALL: u32 = 0x1000_0000;
const FILE_READ_DATA: u32 = 0x1;
const FILE_WRITE_DATA: u32 = 0x2;
const FILE_APPEND_DATA: u32 = 0x4;

exports! {
    CloseHandle, CopyFileA, CopyFileW, CreateDirectoryA, CreateDirectoryW, CreateFileA,
    CreateFileW, DeleteFileA, DeleteFileW, FindClose, FindFirstFileA, FindFirstFileW,
    FindNextFileA, FindNextFileW, FlushFileBuffers, GetCurrentDirectoryA, GetCurrentDirectoryW,
    GetFileAttributesA, GetFileAttributesW, GetFileSize, GetFileSizeEx, GetFileType,
    GetFullPathNameA, GetFullPathNameW, MoveFileA, MoveFileExA, MoveFileExW, MoveFileW, ReadFile,
    RemoveDirectoryA, RemoveDirectoryW, SetCurrentDirectoryA, SetCurrentDirectoryW, SetEndOfFile,
    SetFilePointer, SetFilePointerEx, WriteFile,
}

/// An ANSI (UTF-8) path argument.
pub(super) fn a(p: *const u8) -> String {
    // SAFETY: the program passes a NUL-terminated string.
    String::from_utf8_lossy(unsafe { cstr(p) }).into_owned()
}

/// A UTF-16 path argument.
pub(super) fn w(p: *const u16) -> String {
    // SAFETY: the program passes a NUL-terminated string.
    utf16_to_string(unsafe { wstr(p) })
}

pub(super) fn done(r: Result<(), u32>) -> BOOL {
    match r {
        Ok(()) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

// ---- Handles ---------------------------------------------------------------

pub(super) extern "win64" fn CloseHandle(handle: u64) -> BOOL {
    match handle {
        STDIN | STDOUT | STDERR => TRUE,
        h if files::close(h) => TRUE,
        _ => fail(werr::INVALID_HANDLE, FALSE),
    }
}

/// FILE_TYPE_CHAR for the console, FILE_TYPE_DISK for files.
extern "win64" fn GetFileType(handle: u64) -> u32 {
    match handle {
        STDIN | STDOUT | STDERR => 2,
        h if files::file(h).is_some() => 1,
        h if matches!(files::get(h), Some(Object::Pipe(_) | Object::NamedPipe(_))) => 3,
        _ => fail(werr::INVALID_HANDLE, 0),
    }
}

const DELETE: u32 = 0x1_0000;
const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;

/// What an open with `access` does, in sharing-mode bits
/// (`fs::SHARE_READ` 1, `SHARE_WRITE` 2, `SHARE_DELETE` 4; the same
/// values as `FILE_SHARE_*`).
fn share_access(access: u32) -> u64 {
    if access & GENERIC_ALL != 0 {
        return 7;
    }
    let mut bits = 0;
    if access & (GENERIC_READ | FILE_READ_DATA) != 0 {
        bits |= 1;
    }
    if access & (GENERIC_WRITE | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0 {
        bits |= 2;
    }
    if access & DELETE != 0 {
        bits |= 4;
    }
    bits
}

const FILE_FLAG_BACKUP_SEMANTICS: u32 = 0x0200_0000;

fn open(path: String, access: u32, share: u32, disposition: u32, flags: u32) -> u64 {
    let read = access & (GENERIC_READ | GENERIC_ALL | FILE_READ_DATA) != 0;
    let write = access & (GENERIC_WRITE | GENERIC_ALL | FILE_WRITE_DATA | FILE_APPEND_DATA) != 0;
    if !(1..=5).contains(&disposition) {
        return fail(werr::INVALID_PARAMETER, INVALID_HANDLE_VALUE);
    }
    // The console's input buffer and active screen buffer.
    if path.eq_ignore_ascii_case("CONIN$") {
        return STDIN;
    }
    if path.eq_ignore_ascii_case("CONOUT$") {
        return STDOUT;
    }
    if let Some(name) = crate::npipe::pipe_name(&path) {
        return super::npipeapi::open_client(name, flags);
    }
    // Opens that touch no data (attributes only) take part in no sharing
    // check, as on Windows.
    let does = share_access(access);
    let claim = (does != 0).then_some((does, (share & 7) as u64));
    let dir_ok = flags & FILE_FLAG_BACKUP_SEMANTICS != 0;
    match files::open_shared_dir(&path, read, write, disposition, claim, dir_ok) {
        Ok((h, existed)) => {
            if let Some(f) = files::file(h) {
                f.append = access & FILE_APPEND_DATA != 0 && access & FILE_WRITE_DATA == 0;
                f.delete_on_close = flags & FILE_FLAG_DELETE_ON_CLOSE != 0;
            }
            // Windows reports ERROR_ALREADY_EXISTS when these dispositions
            // found the file, and clears the error otherwise.
            let replaced =
                existed && matches!(disposition, files::CREATE_ALWAYS | files::OPEN_ALWAYS);
            set_last_error(if replaced { werr::ALREADY_EXISTS } else { 0 });
            h
        }
        Err(e) => fail(e, INVALID_HANDLE_VALUE),
    }
}

extern "win64" fn CreateFileA(
    path: *const u8,
    access: u32,
    share: u32,
    sec: u64,
    disp: u32,
    flags: u32,
    _template: u64,
) -> u64 {
    super::kernel32::inheriting(sec, open(a(path), access, share, disp, flags))
}

pub(super) extern "win64" fn CreateFileW(
    path: *const u16,
    access: u32,
    share: u32,
    sec: u64,
    disp: u32,
    flags: u32,
    _template: u64,
) -> u64 {
    super::kernel32::inheriting(sec, open(w(path), access, share, disp, flags))
}

/// Reading at or past the end of a file, with an OVERLAPPED.
const ERROR_HANDLE_EOF: u32 = 38;

pub(super) extern "win64" fn ReadFile(
    handle: u64,
    buf: *mut u8,
    size: u32,
    read: *mut u32,
    overlapped: u64,
) -> BOOL {
    store(read, 0);
    if let Some(p) = crate::npipe::get(handle) {
        let out: &mut [u8] = if size == 0 {
            &mut []
        } else {
            // SAFETY: the program passed a buffer of `size` bytes.
            unsafe { core::slice::from_raw_parts_mut(buf, size as usize) }
        };
        return super::npipeapi::read(p, handle, out, read, overlapped);
    }
    if handle == STDIN {
        if size > 0 {
            // SAFETY: the program passed a buffer of `size` bytes.
            let out = unsafe { core::slice::from_raw_parts_mut(buf, size as usize) };
            store(read, process::std_read(out) as u32);
        }
        return TRUE;
    }
    if let Some(Object::Pipe(end)) = files::get(handle) {
        if end.write {
            return fail(werr::ACCESS_DENIED, FALSE);
        }
        // SAFETY: the program passed a buffer of `size` bytes.
        let out = unsafe { core::slice::from_raw_parts_mut(buf, size as usize) };
        return match end.read(out) {
            Ok(n) => {
                store(read, n as u32);
                TRUE
            }
            Err(_) => fail(ERROR_BROKEN_PIPE, FALSE),
        };
    }
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if size == 0 {
        return TRUE;
    }
    // What the program's views changed reaches the file first. The hook
    // opens the file again, which may move the handle table.
    if mapping::active() {
        let path = f.path.clone();
        mapping::before_read(&path);
    }
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if overlapped != 0 {
        f.pos = crate::aio::file_offset(overlapped);
        crate::aio::begin(overlapped);
    }
    // SAFETY: the program passed a buffer of `size` bytes.
    let out = unsafe { core::slice::from_raw_parts_mut(buf, size as usize) };
    let r = match f.read(out) {
        // An overlapped read at or past the end fails, as on Windows.
        Ok(0) if overlapped != 0 => Err(ERROR_HANDLE_EOF),
        r => r,
    };
    disk_done(handle, overlapped, &r);
    match r {
        Ok(n) => {
            store(read, n as u32);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

/// Ends an overlapped read or write of a disk file, which winrun does in
/// the call itself: the OVERLAPPED gets the result, its event is set and
/// a completion port bound to the handle gets a packet.
fn disk_done(handle: u64, overlapped: u64, r: &Result<usize, u32>) {
    if overlapped == 0 {
        return;
    }
    match *r {
        Ok(n) => crate::aio::finish(handle, overlapped, n as u64, 0, true),
        Err(e) => crate::aio::finish(handle, overlapped, 0, e, true),
    }
}

pub(super) extern "win64" fn WriteFile(
    handle: u64,
    data: *const u8,
    size: u32,
    written: *mut u32,
    overlapped: u64,
) -> BOOL {
    store(written, 0);
    let bytes: &[u8] = if data.is_null() || size == 0 {
        &[]
    } else {
        // SAFETY: the program passed `size` readable bytes.
        unsafe { core::slice::from_raw_parts(data, size as usize) }
    };
    if handle == STDOUT || handle == STDERR {
        let which = if handle == STDOUT { 1 } else { 2 };
        if !process::std_write(which, bytes) {
            return fail(ERROR_NO_DATA, FALSE);
        }
        store(written, size);
        return TRUE;
    }
    if let Some(p) = crate::npipe::get(handle) {
        return super::npipeapi::write(p, handle, bytes, written, overlapped);
    }
    if let Some(Object::Pipe(end)) = files::get(handle) {
        if !end.write {
            return fail(werr::ACCESS_DENIED, FALSE);
        }
        return match end.write(bytes) {
            Ok(n) => {
                store(written, n as u32);
                TRUE
            }
            Err(_) => fail(ERROR_NO_DATA, FALSE),
        };
    }
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if overlapped != 0 {
        f.pos = crate::aio::file_offset(overlapped);
        crate::aio::begin(overlapped);
    }
    let r = f.write(bytes);
    disk_done(handle, overlapped, &r);
    match r {
        Ok(n) => {
            store(written, n as u32);
            if mapping::active() {
                let (path, to) = (f.path.clone(), f.pos);
                mapping::after_write(&path, to - n as u64, to);
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn FlushFileBuffers(handle: u64) -> BOOL {
    // Writes go straight to the disk already.
    if files::file(handle).is_some() || handle == STDOUT || handle == STDERR {
        TRUE
    } else {
        fail(werr::INVALID_HANDLE, FALSE)
    }
}

extern "win64" fn GetFileSize(handle: u64, high: *mut u32) -> u32 {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, u32::MAX) };
    store(high, (f.info.size >> 32) as u32);
    set_last_error(0);
    f.info.size as u32
}

extern "win64" fn GetFileSizeEx(handle: u64, size: *mut i64) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if size.is_null() {
        return fail(werr::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: a pointer to a LARGE_INTEGER.
    unsafe { size.write_unaligned(f.info.size as i64) };
    TRUE
}

extern "win64" fn SetFilePointer(handle: u64, low: i32, high: *mut i32, method: u32) -> u32 {
    let Some(f) = files::file(handle) else {
        return fail(werr::INVALID_HANDLE, INVALID_SET_FILE_POINTER);
    };
    let distance = if high.is_null() {
        low as i64
    } else {
        // SAFETY: a pointer to a LONG.
        ((unsafe { high.read_unaligned() } as i64) << 32) | (low as u32 as i64)
    };
    match f.seek(distance, method) {
        Ok(pos) => {
            if !high.is_null() {
                // SAFETY: as above.
                unsafe { high.write_unaligned((pos >> 32) as i32) };
            }
            set_last_error(0);
            pos as u32
        }
        Err(e) => fail(e, INVALID_SET_FILE_POINTER),
    }
}

pub(super) extern "win64" fn SetFilePointerEx(
    handle: u64,
    distance: i64,
    new: *mut i64,
    method: u32,
) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    match f.seek(distance, method) {
        Ok(pos) => {
            if !new.is_null() {
                // SAFETY: a pointer to a LARGE_INTEGER.
                unsafe { new.write_unaligned(pos as i64) };
            }
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn SetEndOfFile(handle: u64) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    // A mapped file cannot be cut below what its mappings cover.
    if f.pos < f.info.size && mapping::active() && mapping::mapped_size(&f.path) > f.pos {
        return fail(werr::USER_MAPPED_FILE, FALSE);
    }
    done(f.set_end())
}

// ---- Paths and directories ---------------------------------------------------

fn attributes(path: String) -> u32 {
    match files::stat(&path) {
        Ok((is_dir, _, _, ro)) => files::attributes(is_dir, ro),
        Err(e) => fail(e, INVALID_FILE_ATTRIBUTES),
    }
}

extern "win64" fn GetFileAttributesA(path: *const u8) -> u32 {
    attributes(a(path))
}

extern "win64" fn GetFileAttributesW(path: *const u16) -> u32 {
    attributes(w(path))
}

extern "win64" fn CreateDirectoryA(path: *const u8, _sec: u64) -> BOOL {
    done(files::create_dir(&a(path)))
}

extern "win64" fn CreateDirectoryW(path: *const u16, _sec: u64) -> BOOL {
    done(files::create_dir(&w(path)))
}

extern "win64" fn RemoveDirectoryA(path: *const u8) -> BOOL {
    done(files::remove(&a(path), true))
}

extern "win64" fn RemoveDirectoryW(path: *const u16) -> BOOL {
    done(files::remove(&w(path), true))
}

extern "win64" fn DeleteFileA(path: *const u8) -> BOOL {
    done(files::remove(&a(path), false))
}

extern "win64" fn DeleteFileW(path: *const u16) -> BOOL {
    done(files::remove(&w(path), false))
}

const MOVEFILE_REPLACE_EXISTING: u32 = 1;

extern "win64" fn MoveFileA(from: *const u8, to: *const u8) -> BOOL {
    done(files::rename(&a(from), &a(to), false))
}

extern "win64" fn MoveFileW(from: *const u16, to: *const u16) -> BOOL {
    done(files::rename(&w(from), &w(to), false))
}

extern "win64" fn MoveFileExA(from: *const u8, to: *const u8, flags: u32) -> BOOL {
    done(files::rename(&a(from), &a(to), flags & MOVEFILE_REPLACE_EXISTING != 0))
}

pub(super) extern "win64" fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> BOOL {
    done(files::rename(&w(from), &w(to), flags & MOVEFILE_REPLACE_EXISTING != 0))
}

pub(super) fn copy(from: String, to: String, fail_if_exists: bool) -> Result<(), u32> {
    let (src, _) = files::open(&from, true, false, files::OPEN_EXISTING)?;
    let disposition = if fail_if_exists { files::CREATE_NEW } else { files::CREATE_ALWAYS };
    let dst = match files::open(&to, false, true, disposition) {
        Ok((h, _)) => h,
        Err(e) => {
            files::close(src);
            return Err(e);
        }
    };
    let mut buf = alloc::vec![0u8; 32 << 10];
    let result = loop {
        let n = match files::file(src).unwrap().read(&mut buf) {
            Ok(0) => break Ok(()),
            Ok(n) => n,
            Err(e) => break Err(e),
        };
        if let Err(e) = files::file(dst).unwrap().write(&buf[..n]) {
            break Err(e);
        }
    };
    files::close(src);
    files::close(dst);
    result
}

extern "win64" fn CopyFileA(from: *const u8, to: *const u8, fail_if_exists: BOOL) -> BOOL {
    done(copy(a(from), a(to), fail_if_exists != 0))
}

extern "win64" fn CopyFileW(from: *const u16, to: *const u16, fail_if_exists: BOOL) -> BOOL {
    done(copy(w(from), w(to), fail_if_exists != 0))
}

/// Copies `text` out, or returns the size needed (with the NUL) when the
/// buffer is too small, as the directory functions do.
pub(super) fn path_out<T: Copy + Default>(text: &[T], buf: *mut T, size: u32) -> u32 {
    if buf.is_null() || (size as usize) <= text.len() {
        return text.len() as u32 + 1;
    }
    copy_out(text, buf, size)
}

extern "win64" fn GetCurrentDirectoryA(size: u32, buf: *mut u8) -> u32 {
    let cwd = process::get().cwd.clone();
    path_out(cwd.as_bytes(), buf, size)
}

extern "win64" fn GetCurrentDirectoryW(size: u32, buf: *mut u16) -> u32 {
    let cwd: Vec<u16> = process::get().cwd.encode_utf16().collect();
    path_out(&cwd, buf, size)
}

fn set_cwd(path: String) -> BOOL {
    match files::full_path(&path).and_then(|full| match files::stat(&full) {
        Ok((true, ..)) => Ok(full),
        Ok(_) => Err(werr::DIRECTORY),
        Err(e) => Err(if e == werr::FILE_NOT_FOUND { werr::PATH_NOT_FOUND } else { e }),
    }) {
        Ok(full) => {
            process::get().cwd = full;
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn SetCurrentDirectoryA(path: *const u8) -> BOOL {
    set_cwd(a(path))
}

extern "win64" fn SetCurrentDirectoryW(path: *const u16) -> BOOL {
    set_cwd(w(path))
}

/// Writes the offset of the file name part when asked.
unsafe fn file_part<T>(buf: *mut T, full_len: usize, name_at: usize, part: *mut *mut T) {
    if !part.is_null() {
        // SAFETY: the program passed a pointer to a pointer.
        unsafe {
            part.write_unaligned(if name_at < full_len {
                buf.add(name_at)
            } else {
                core::ptr::null_mut()
            })
        };
    }
}

extern "win64" fn GetFullPathNameA(
    path: *const u8,
    size: u32,
    buf: *mut u8,
    part: *mut *mut u8,
) -> u32 {
    match files::full_path(&a(path)) {
        Ok(full) => {
            let n = path_out(full.as_bytes(), buf, size);
            if n as usize == full.len() {
                let at = full.rfind('\\').map_or(0, |i| i + 1);
                // SAFETY: the path was copied into `buf`.
                unsafe { file_part(buf, full.len(), at, part) };
            }
            n
        }
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn GetFullPathNameW(
    path: *const u16,
    size: u32,
    buf: *mut u16,
    part: *mut *mut u16,
) -> u32 {
    match files::full_path(&w(path)) {
        Ok(full) => {
            let wide: Vec<u16> = full.encode_utf16().collect();
            let n = path_out(&wide, buf, size);
            if n as usize == wide.len() {
                let at = wide.iter().rposition(|&c| c == b'\\' as u16).map_or(0, |i| i + 1);
                // SAFETY: the path was copied into `buf`.
                unsafe { file_part(buf, wide.len(), at, part) };
            }
            n
        }
        Err(e) => fail(e, 0),
    }
}

// ---- Directory searches ------------------------------------------------------

/// Fills a WIN32_FIND_DATAA (320 bytes) or WIN32_FIND_DATAW (592 bytes).
fn fill_find_data(e: &files::FoundEntry, out: *mut u8, wide: bool) {
    let mut b = [0u8; 592];
    let t = files::filetime(e.modified).to_le_bytes();
    b[0..4].copy_from_slice(&files::attributes(e.is_dir, e.read_only).to_le_bytes());
    b[4..12].copy_from_slice(&t);
    b[12..20].copy_from_slice(&t);
    b[20..28].copy_from_slice(&t);
    b[28..32].copy_from_slice(&((e.size >> 32) as u32).to_le_bytes());
    b[32..36].copy_from_slice(&(e.size as u32).to_le_bytes());
    let len = if wide {
        for (i, u) in e.name.encode_utf16().take(259).enumerate() {
            b[44 + i * 2..46 + i * 2].copy_from_slice(&u.to_le_bytes());
        }
        592
    } else {
        let n = e.name.len().min(259);
        b[44..44 + n].copy_from_slice(&e.name.as_bytes()[..n]);
        320
    };
    // SAFETY: the program passed a find data structure of this size.
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), out, len) };
}

pub(super) fn find_next(handle: u64, out: *mut u8, wide: bool) -> BOOL {
    let Some(Object::Search(s)) = files::get(handle) else {
        return fail(werr::INVALID_HANDLE, FALSE);
    };
    let Some(e) = s.entries.get(s.next) else { return fail(werr::NO_MORE_FILES, FALSE) };
    fill_find_data(e, out, wide);
    s.next += 1;
    TRUE
}

fn find_first(pattern: String, out: *mut u8, wide: bool) -> u64 {
    match files::find_first(&pattern) {
        Ok(h) => {
            find_next(h, out, wide);
            h
        }
        Err(e) => fail(e, INVALID_HANDLE_VALUE),
    }
}

extern "win64" fn FindFirstFileA(pattern: *const u8, out: *mut u8) -> u64 {
    find_first(a(pattern), out, false)
}

extern "win64" fn FindFirstFileW(pattern: *const u16, out: *mut u8) -> u64 {
    find_first(w(pattern), out, true)
}

extern "win64" fn FindNextFileA(handle: u64, out: *mut u8) -> BOOL {
    find_next(handle, out, false)
}

extern "win64" fn FindNextFileW(handle: u64, out: *mut u8) -> BOOL {
    find_next(handle, out, true)
}

extern "win64" fn FindClose(handle: u64) -> BOOL {
    match files::get(handle) {
        Some(Object::Search(_)) => {
            files::close(handle);
            TRUE
        }
        _ => fail(werr::INVALID_HANDLE, FALSE),
    }
}
