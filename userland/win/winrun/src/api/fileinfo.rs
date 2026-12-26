//! KERNEL32.dll, more about files: byte-range locks, what a handle or a
//! path is (`GetFileInformationByHandle(Ex)`, `GetFileAttributesEx`,
//! `GetFinalPathNameByHandle`), changing it (`SetFileInformationByHandle`),
//! the extended search and copy functions, and drives and volumes.
//! Written from Microsoft's API documentation.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::fileapi::{a, copy, done, find_next, path_out, w};
use super::kernel32::fail;
use super::{error, exports};
use crate::files::{self, OpenFile, werr};
use crate::process;
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::fs;
use libfoddi::syscall::{EAGAIN, EINVAL, ENOENT};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;

exports! {
    CopyFileExA, CopyFileExW, FindFirstFileExA, FindFirstFileExW, GetDiskFreeSpaceA,
    GetDiskFreeSpaceExA, GetDiskFreeSpaceExW, GetDiskFreeSpaceW, GetDriveTypeA, GetDriveTypeW,
    GetFileAttributesExA, GetFileAttributesExW, GetFileInformationByHandle,
    GetFileInformationByHandleEx, GetFileTime, GetFinalPathNameByHandleA,
    GetFinalPathNameByHandleW, GetLogicalDriveStringsA, GetLogicalDriveStringsW, GetLogicalDrives,
    GetVolumeInformationA, GetVolumeInformationW, LockFile, LockFileEx, SetFileAttributesA,
    SetFileAttributesW, SetFileInformationByHandle, SetFileTime, UnlockFile, UnlockFileEx,
}

/// Writes `bytes` to the program's buffer `out`.
fn put(out: *mut u8, bytes: &[u8]) {
    // SAFETY: the program passed a structure at least this large (each
    // caller checks the size it was given, or the type fixes it).
    unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len()) };
}

fn put_u32(out: *mut u32, v: u32) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a DWORD.
        unsafe { out.write_unaligned(v) };
    }
}

fn put_u64(out: *mut u64, v: u64) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a ULARGE_INTEGER.
        unsafe { out.write_unaligned(v) };
    }
}

/// The volume serial number Windows programs see for a mount.
fn serial(mount: &str) -> u32 {
    if mount == "disk" { 0xF0DD_0C01 } else { 0xF0DD_0B01 }
}

/// A file id that stays the same for a path: FNV-1a of its upper-case
/// form (FAT has no inode numbers; the path is what names a file).
fn file_index(path: &str) -> u64 {
    path.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| {
        (h ^ b.to_ascii_uppercase() as u64).wrapping_mul(0x100_0000_01b3)
    })
}

// ---- Byte-range locks --------------------------------------------------------

const LOCKFILE_FAIL_IMMEDIATELY: u32 = 1;
const LOCKFILE_EXCLUSIVE_LOCK: u32 = 2;

/// Locks or unlocks a range of the file behind `handle`. Filesystems
/// without locks (the read-only boot image) accept every lock.
fn lock(handle: u64, offset: u64, len: u64, flags: u64, wait: bool) -> BOOL {
    loop {
        let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
        let m = match files::mount(f.mount) {
            Ok(m) => m,
            Err(e) => return fail(e, FALSE),
        };
        match m.lock(&f.info, offset, len, flags) {
            Ok(()) | Err(EINVAL) => return TRUE,
            Err(ENOENT) => return fail(werr::NOT_LOCKED, FALSE),
            Err(EAGAIN) if wait => {
                crate::threads::call_out(|| libfoddi::syscall::sleep_ms(10));
            }
            Err(e) => return fail(files::win_error(e), FALSE),
        }
    }
}

fn split(low: u32, high: u32) -> u64 {
    ((high as u64) << 32) | low as u64
}

/// The offset in an OVERLAPPED (`Offset` at 16, `OffsetHigh` at 20).
fn overlapped_offset(ov: *const u8) -> Option<u64> {
    if ov.is_null() {
        return None;
    }
    // SAFETY: the program passed an OVERLAPPED (32 bytes).
    let (low, high) = unsafe {
        ((ov.add(16) as *const u32).read_unaligned(), (ov.add(20) as *const u32).read_unaligned())
    };
    Some(split(low, high))
}

extern "win64" fn LockFile(
    handle: u64,
    off_low: u32,
    off_high: u32,
    len_low: u32,
    len_high: u32,
) -> BOOL {
    lock(handle, split(off_low, off_high), split(len_low, len_high), fs::LOCK_EXCLUSIVE, false)
}

extern "win64" fn UnlockFile(
    handle: u64,
    off_low: u32,
    off_high: u32,
    len_low: u32,
    len_high: u32,
) -> BOOL {
    lock(handle, split(off_low, off_high), split(len_low, len_high), fs::LOCK_UNLOCK, false)
}

extern "win64" fn LockFileEx(
    handle: u64,
    flags: u32,
    _reserved: u32,
    len_low: u32,
    len_high: u32,
    ov: *const u8,
) -> BOOL {
    let Some(offset) = overlapped_offset(ov) else { return fail(error::INVALID_PARAMETER, FALSE) };
    let kind = if flags & LOCKFILE_EXCLUSIVE_LOCK != 0 { fs::LOCK_EXCLUSIVE } else { 0 };
    let wait = flags & LOCKFILE_FAIL_IMMEDIATELY == 0;
    lock(handle, offset, split(len_low, len_high), kind, wait)
}

extern "win64" fn UnlockFileEx(
    handle: u64,
    _reserved: u32,
    len_low: u32,
    len_high: u32,
    ov: *const u8,
) -> BOOL {
    let Some(offset) = overlapped_offset(ov) else { return fail(error::INVALID_PARAMETER, FALSE) };
    lock(handle, offset, split(len_low, len_high), fs::LOCK_UNLOCK, false)
}

// ---- What a file is ----------------------------------------------------------

fn attributes_of(f: &OpenFile) -> u32 {
    files::attributes(f.info.is_dir, f.mount != "disk")
}

/// BY_HANDLE_FILE_INFORMATION (52 bytes).
extern "win64" fn GetFileInformationByHandle(handle: u64, out: *mut u8) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let mut b = [0u8; 52];
    let t = files::filetime(f.info.modified).to_le_bytes();
    let index = file_index(&f.path);
    b[0..4].copy_from_slice(&attributes_of(f).to_le_bytes());
    b[4..12].copy_from_slice(&t);
    b[12..20].copy_from_slice(&t);
    b[20..28].copy_from_slice(&t);
    b[28..32].copy_from_slice(&serial(f.mount).to_le_bytes());
    b[32..36].copy_from_slice(&((f.info.size >> 32) as u32).to_le_bytes());
    b[36..40].copy_from_slice(&(f.info.size as u32).to_le_bytes());
    b[40..44].copy_from_slice(&1u32.to_le_bytes());
    b[44..48].copy_from_slice(&((index >> 32) as u32).to_le_bytes());
    b[48..52].copy_from_slice(&(index as u32).to_le_bytes());
    put(out, &b);
    TRUE
}

const FILE_BASIC_INFO: u32 = 0;
const FILE_STANDARD_INFO: u32 = 1;
const FILE_NAME_INFO: u32 = 2;
const FILE_RENAME_INFO: u32 = 3;
const FILE_DISPOSITION_INFO: u32 = 4;
const FILE_ALLOCATION_INFO: u32 = 5;
const FILE_END_OF_FILE_INFO: u32 = 6;
const FILE_ID_INFO: u32 = 18;
const FILE_DISPOSITION_INFO_EX: u32 = 21;

/// The path inside its volume ("\dir\file"), as FILE_NAME_INFO has it.
fn volume_path(path: &str) -> &str {
    path.get(2..).unwrap_or("\\")
}

extern "win64" fn GetFileInformationByHandleEx(
    handle: u64,
    class: u32,
    out: *mut u8,
    size: u32,
) -> BOOL {
    if let Some(files::Object::NamedPipe(p)) = files::get(handle) {
        // A pipe's name is its path below the pipe file system:
        // `\NAME` for `\\.\pipe\NAME`.
        if class != FILE_NAME_INFO || out.is_null() {
            return fail(error::INVALID_PARAMETER, FALSE);
        }
        let name: Vec<u16> = alloc::format!("\\{}", p.name).encode_utf16().collect();
        let mut b: Vec<u8> = (name.len() as u32 * 2).to_le_bytes().to_vec();
        name.iter().for_each(|u| b.extend_from_slice(&u.to_le_bytes()));
        if b.len() > size as usize {
            return fail(234, FALSE); // ERROR_MORE_DATA
        }
        put(out, &b);
        return TRUE;
    }
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let mut b: Vec<u8> = Vec::new();
    match class {
        FILE_BASIC_INFO => {
            let t = files::filetime(f.info.modified).to_le_bytes();
            for _ in 0..4 {
                b.extend_from_slice(&t);
            }
            b.extend_from_slice(&attributes_of(f).to_le_bytes());
            b.extend_from_slice(&[0; 4]);
        }
        FILE_STANDARD_INFO => {
            let allocated = f.info.size.div_ceil(4096) * 4096;
            b.extend_from_slice(&allocated.to_le_bytes());
            b.extend_from_slice(&f.info.size.to_le_bytes());
            b.extend_from_slice(&1u32.to_le_bytes());
            b.push(f.delete_on_close as u8);
            b.push(f.info.is_dir as u8);
            b.extend_from_slice(&[0; 2]);
        }
        FILE_NAME_INFO => {
            let name: Vec<u16> = volume_path(&f.path).encode_utf16().collect();
            b.extend_from_slice(&(name.len() as u32 * 2).to_le_bytes());
            for u in &name {
                b.extend_from_slice(&u.to_le_bytes());
            }
            // The structure holds what fits; ERROR_MORE_DATA says the rest
            // did not.
            if b.len() > size as usize {
                if size >= 4 {
                    put(out, &b[..size as usize & !1]);
                }
                return fail(234, FALSE); // ERROR_MORE_DATA
            }
        }
        FILE_ID_INFO => {
            b.extend_from_slice(&(serial(f.mount) as u64).to_le_bytes());
            b.extend_from_slice(&file_index(&f.path).to_le_bytes());
            b.extend_from_slice(&[0; 8]);
        }
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    }
    if b.len() > size as usize {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    put(out, &b);
    TRUE
}

/// Reads `N` bytes of the program's structure at `at`.
fn read<const N: usize>(p: *const u8, at: usize) -> [u8; N] {
    let mut b = [0u8; N];
    // SAFETY: the program passed a structure of at least `at + N` bytes
    // (callers check its size).
    unsafe { core::ptr::copy_nonoverlapping(p.add(at), b.as_mut_ptr(), N) };
    b
}

extern "win64" fn SetFileInformationByHandle(
    handle: u64,
    class: u32,
    info: *const u8,
    size: u32,
) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    if info.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let need = match class {
        FILE_BASIC_INFO => 36,
        FILE_DISPOSITION_INFO => 1,
        FILE_DISPOSITION_INFO_EX => 4,
        FILE_ALLOCATION_INFO | FILE_END_OF_FILE_INFO => 8,
        FILE_RENAME_INFO => 20,
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    };
    if (size as usize) < need {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    match class {
        // FAT keeps one time, set by writing; attributes stay as they are.
        FILE_BASIC_INFO | FILE_ALLOCATION_INFO => TRUE,
        FILE_DISPOSITION_INFO => {
            f.delete_on_close = read::<1>(info, 0)[0] != 0;
            TRUE
        }
        FILE_DISPOSITION_INFO_EX => {
            // FILE_DISPOSITION_FLAG_DELETE.
            f.delete_on_close = u32::from_le_bytes(read(info, 0)) & 1 != 0;
            TRUE
        }
        FILE_END_OF_FILE_INFO => {
            let end = u64::from_le_bytes(read(info, 0));
            let pos = f.pos;
            f.pos = end;
            let r = f.set_end();
            f.pos = pos;
            done(r)
        }
        FILE_RENAME_INFO => {
            let replace = read::<1>(info, 0)[0] != 0;
            let len = u32::from_le_bytes(read(info, 16)) as usize / 2;
            if (size as usize) < 20 + len * 2 {
                return fail(error::INVALID_PARAMETER, FALSE);
            }
            // SAFETY: `len` UTF-16 units follow at 20, inside `size` bytes.
            let units = unsafe { core::slice::from_raw_parts(info.add(20) as *const u16, len) };
            let units: Vec<u16> = units.iter().map(|u| u16::from_le(*u)).collect();
            let to = String::from_utf16_lossy(&units);
            let from = f.path.clone();
            match files::rename(&from, &to, replace).and_then(|()| files::full_path(&to)) {
                Ok(full) => {
                    if let Some(f) = files::file(handle) {
                        f.path = full;
                    }
                    TRUE
                }
                Err(e) => fail(e, FALSE),
            }
        }
        _ => unreachable!(),
    }
}

extern "win64" fn GetFileTime(
    handle: u64,
    created: *mut u64,
    accessed: *mut u64,
    written: *mut u64,
) -> BOOL {
    let Some(f) = files::file(handle) else { return fail(werr::INVALID_HANDLE, FALSE) };
    let t = files::filetime(f.info.modified);
    put_u64(created, t);
    put_u64(accessed, t);
    put_u64(written, t);
    TRUE
}

/// FAT records the time of the last write itself; setting it is accepted
/// and has no effect.
extern "win64" fn SetFileTime(handle: u64, _c: u64, _a: u64, _w: u64) -> BOOL {
    if files::file(handle).is_some() { TRUE } else { fail(werr::INVALID_HANDLE, FALSE) }
}

/// WIN32_FILE_ATTRIBUTE_DATA (36 bytes) for `GetFileExInfoStandard`.
fn attributes_ex(path: String, level: u32, out: *mut u8) -> BOOL {
    if level != 0 || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    match files::stat(&path) {
        Ok((is_dir, size, modified, ro)) => {
            let mut b = [0u8; 36];
            let t = files::filetime(modified).to_le_bytes();
            b[0..4].copy_from_slice(&files::attributes(is_dir, ro).to_le_bytes());
            b[4..12].copy_from_slice(&t);
            b[12..20].copy_from_slice(&t);
            b[20..28].copy_from_slice(&t);
            b[28..32].copy_from_slice(&((size >> 32) as u32).to_le_bytes());
            b[32..36].copy_from_slice(&(size as u32).to_le_bytes());
            put(out, &b);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn GetFileAttributesExA(path: *const u8, level: u32, out: *mut u8) -> BOOL {
    attributes_ex(a(path), level, out)
}

extern "win64" fn GetFileAttributesExW(path: *const u16, level: u32, out: *mut u8) -> BOOL {
    attributes_ex(w(path), level, out)
}

/// FAT attributes other than read-only are not kept by FoddiOS; the call
/// succeeds for a path that exists.
fn set_attributes(path: String) -> BOOL {
    match files::stat(&path) {
        Ok(_) => TRUE,
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn SetFileAttributesA(path: *const u8, _attributes: u32) -> BOOL {
    set_attributes(a(path))
}

extern "win64" fn SetFileAttributesW(path: *const u16, _attributes: u32) -> BOOL {
    set_attributes(w(path))
}

const VOLUME_NAME_NONE: u32 = 4;

/// The handle's path: `\\?\C:\dir\file`, or `\dir\file` without the
/// volume.
fn final_path(handle: u64, flags: u32) -> Result<String, u32> {
    let f = files::file(handle).ok_or(werr::INVALID_HANDLE)?;
    Ok(if flags & VOLUME_NAME_NONE != 0 {
        volume_path(&f.path).into()
    } else {
        alloc::format!("\\\\?\\{}", f.path)
    })
}

extern "win64" fn GetFinalPathNameByHandleA(
    handle: u64,
    buf: *mut u8,
    size: u32,
    flags: u32,
) -> u32 {
    match final_path(handle, flags) {
        Ok(p) => path_out(p.as_bytes(), buf, size),
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn GetFinalPathNameByHandleW(
    handle: u64,
    buf: *mut u16,
    size: u32,
    flags: u32,
) -> u32 {
    match final_path(handle, flags) {
        Ok(p) => {
            let wide: Vec<u16> = p.encode_utf16().collect();
            path_out(&wide, buf, size)
        }
        Err(e) => fail(e, 0),
    }
}

// ---- Extended searches and copies --------------------------------------------

/// `FindFirstFileEx` with `FindExInfoStandard` or `FindExInfoBasic` (the
/// same structure; FoddiOS has no short names) and any search operation
/// (`FindExSearchLimitToDirectories` is advisory).
fn find_first_ex(pattern: String, level: u32, out: *mut u8, wide: bool) -> u64 {
    if level > 1 || out.is_null() {
        return fail(error::INVALID_PARAMETER, INVALID_HANDLE_VALUE);
    }
    match files::find_first(&pattern) {
        Ok(h) => {
            find_next(h, out, wide);
            h
        }
        Err(e) => fail(e, INVALID_HANDLE_VALUE),
    }
}

extern "win64" fn FindFirstFileExA(
    pattern: *const u8,
    level: u32,
    out: *mut u8,
    _op: u32,
    _filter: u64,
    _flags: u32,
) -> u64 {
    find_first_ex(a(pattern), level, out, false)
}

extern "win64" fn FindFirstFileExW(
    pattern: *const u16,
    level: u32,
    out: *mut u8,
    _op: u32,
    _filter: u64,
    _flags: u32,
) -> u64 {
    find_first_ex(w(pattern), level, out, true)
}

const COPY_FILE_FAIL_IF_EXISTS: u32 = 1;

/// The progress routine is not called (the copy is not cancellable).
extern "win64" fn CopyFileExA(
    from: *const u8,
    to: *const u8,
    _progress: u64,
    _data: u64,
    _cancel: u64,
    flags: u32,
) -> BOOL {
    done(copy(a(from), a(to), flags & COPY_FILE_FAIL_IF_EXISTS != 0))
}

extern "win64" fn CopyFileExW(
    from: *const u16,
    to: *const u16,
    _progress: u64,
    _data: u64,
    _cancel: u64,
    flags: u32,
) -> BOOL {
    done(copy(w(from), w(to), flags & COPY_FILE_FAIL_IF_EXISTS != 0))
}

// ---- Drives and volumes ------------------------------------------------------

/// The mount a root path (or the current directory, when null) is on.
fn root_mount(root: Option<String>) -> Result<&'static str, u32> {
    let path = root.unwrap_or_else(|| process::get().cwd.clone());
    let full = files::full_path(&path)?;
    match full.as_bytes()[0] {
        b'C' => Ok("disk"),
        b'Z' => Ok("boot"),
        _ => Err(werr::PATH_NOT_FOUND),
    }
}

/// (total, free) bytes of the volume.
fn space(root: Option<String>) -> Result<(u64, u64), u32> {
    let m = files::mount(root_mount(root)?)?;
    match m.statfs() {
        Ok(s) => Ok(s),
        // The boot image reports nothing: it is full and read-only.
        Err(_) => Ok((0, 0)),
    }
}

fn free_space_ex(root: Option<String>, avail: *mut u64, total: *mut u64, free: *mut u64) -> BOOL {
    match space(root) {
        Ok((t, f)) => {
            put_u64(avail, f);
            put_u64(total, t);
            put_u64(free, f);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn GetDiskFreeSpaceExA(
    root: *const u8,
    avail: *mut u64,
    total: *mut u64,
    free: *mut u64,
) -> BOOL {
    free_space_ex((!root.is_null()).then(|| a(root)), avail, total, free)
}

extern "win64" fn GetDiskFreeSpaceExW(
    root: *const u16,
    avail: *mut u64,
    total: *mut u64,
    free: *mut u64,
) -> BOOL {
    free_space_ex((!root.is_null()).then(|| w(root)), avail, total, free)
}

/// Reported as 4 KiB clusters of 8 sectors of 512 bytes.
fn free_space(
    root: Option<String>,
    sectors: *mut u32,
    bytes: *mut u32,
    free_clusters: *mut u32,
    clusters: *mut u32,
) -> BOOL {
    match space(root) {
        Ok((t, f)) => {
            put_u32(sectors, 8);
            put_u32(bytes, 512);
            put_u32(free_clusters, (f / 4096).min(u32::MAX as u64) as u32);
            put_u32(clusters, (t / 4096).min(u32::MAX as u64) as u32);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn GetDiskFreeSpaceA(
    root: *const u8,
    s: *mut u32,
    b: *mut u32,
    f: *mut u32,
    t: *mut u32,
) -> BOOL {
    free_space((!root.is_null()).then(|| a(root)), s, b, f, t)
}

extern "win64" fn GetDiskFreeSpaceW(
    root: *const u16,
    s: *mut u32,
    b: *mut u32,
    f: *mut u32,
    t: *mut u32,
) -> BOOL {
    free_space((!root.is_null()).then(|| w(root)), s, b, f, t)
}

const DRIVE_NO_ROOT_DIR: u32 = 1;
const DRIVE_FIXED: u32 = 3;
const DRIVE_CDROM: u32 = 5;

fn drive_type(root: Option<String>) -> u32 {
    match root_mount(root) {
        Ok("disk") => DRIVE_FIXED,
        Ok(_) => DRIVE_CDROM,
        Err(_) => DRIVE_NO_ROOT_DIR,
    }
}

extern "win64" fn GetDriveTypeA(root: *const u8) -> u32 {
    drive_type((!root.is_null()).then(|| a(root)))
}

extern "win64" fn GetDriveTypeW(root: *const u16) -> u32 {
    drive_type((!root.is_null()).then(|| w(root)))
}

/// Drives C: and Z:.
extern "win64" fn GetLogicalDrives() -> u32 {
    (1 << 2) | (1 << 25)
}

const DRIVE_STRINGS: &str = "C:\\\0Z:\\\0";

/// Returns the length without the final NUL, or the size needed.
fn drive_strings<T: Copy + From<u8>>(buf: *mut T, size: u32) -> u32 {
    let text: Vec<T> = DRIVE_STRINGS.bytes().map(T::from).collect();
    if buf.is_null() || (size as usize) <= text.len() {
        return text.len() as u32 + 1;
    }
    // SAFETY: the buffer holds `size` elements, more than the text and NUL.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), buf, text.len());
        buf.add(text.len()).write(T::from(0));
    }
    text.len() as u32
}

extern "win64" fn GetLogicalDriveStringsA(size: u32, buf: *mut u8) -> u32 {
    drive_strings(buf, size)
}

extern "win64" fn GetLogicalDriveStringsW(size: u32, buf: *mut u16) -> u32 {
    drive_strings(buf, size)
}

const FILE_CASE_PRESERVED_NAMES: u32 = 0x2;
const FILE_UNICODE_ON_DISK: u32 = 0x4;
const FILE_READ_ONLY_VOLUME: u32 = 0x8_0000;

/// (label, serial, file system name, flags) of the volume.
fn volume(root: Option<String>) -> Result<(String, u32, &'static str, u32), u32> {
    let name = root_mount(root)?;
    let m = files::mount(name)?;
    let mut buf = [0u8; 16];
    let label = String::from(m.label(&mut buf).unwrap_or(""));
    let flags = FILE_CASE_PRESERVED_NAMES | FILE_UNICODE_ON_DISK;
    Ok(if name == "disk" {
        (label, serial(name), "FAT32", flags)
    } else {
        (String::from("FODDIOS"), serial(name), "CDFS", flags | FILE_READ_ONLY_VOLUME)
    })
}

/// Copies `text` into a buffer of `size` elements with its NUL; false
/// when it does not fit. A null buffer asks for nothing.
fn fill<T: Copy + Default>(text: &[T], buf: *mut T, size: u32) -> bool {
    if buf.is_null() {
        return true;
    }
    if text.len() >= size as usize {
        return false;
    }
    // SAFETY: the buffer holds `size` elements, more than the text.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), buf, text.len());
        buf.add(text.len()).write(T::default());
    }
    true
}

#[allow(clippy::too_many_arguments)]
fn volume_information<T: Copy + Default>(
    root: Option<String>,
    label_buf: *mut T,
    label_size: u32,
    serial_out: *mut u32,
    max_component: *mut u32,
    flags_out: *mut u32,
    fs_buf: *mut T,
    fs_size: u32,
    encode: impl Fn(&str) -> Vec<T>,
) -> BOOL {
    match volume(root) {
        Ok((label, serial, fs_name, flags)) => {
            if !fill(&encode(&label), label_buf, label_size)
                || !fill(&encode(fs_name), fs_buf, fs_size)
            {
                return fail(error::BUFFER_OVERFLOW, FALSE);
            }
            put_u32(serial_out, serial);
            put_u32(max_component, 255);
            put_u32(flags_out, flags);
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn GetVolumeInformationA(
    root: *const u8,
    label: *mut u8,
    label_size: u32,
    serial: *mut u32,
    max_component: *mut u32,
    flags: *mut u32,
    fs_name: *mut u8,
    fs_size: u32,
) -> BOOL {
    let root = (!root.is_null()).then(|| a(root));
    volume_information(
        root,
        label,
        label_size,
        serial,
        max_component,
        flags,
        fs_name,
        fs_size,
        |s| s.bytes().collect(),
    )
}

#[allow(clippy::too_many_arguments)]
pub(super) extern "win64" fn GetVolumeInformationW(
    root: *const u16,
    label: *mut u16,
    label_size: u32,
    serial: *mut u32,
    max_component: *mut u32,
    flags: *mut u32,
    fs_name: *mut u16,
    fs_size: u32,
) -> BOOL {
    let root = (!root.is_null()).then(|| w(root));
    volume_information(
        root,
        label,
        label_size,
        serial,
        max_component,
        flags,
        fs_name,
        fs_size,
        |s| s.encode_utf16().collect(),
    )
}
