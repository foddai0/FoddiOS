//! More KERNEL32.dll functions that Chromium's browser imports: paths,
//! volumes and DOS device names, firmware and power state, consoles,
//! module lists and string folding. Written from Microsoft's documentation
//! of each function.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{self as k32, fail};
use crate::process::CURRENT_PROCESS;
use alloc::string::String;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_INVALID_FUNCTION: u32 = 1;
const ERROR_NO_MORE_FILES: u32 = 18;

exports! {
    CreateHardLinkW, FindFirstVolumeW, FindNextVolumeW, FindVolumeClose, FoldStringW,
    FreeConsole, GetConsoleDisplayMode, GetFirmwareType, GetShortPathNameW,
    GetVolumeNameForVolumeMountPointW, GetVolumePathNamesForVolumeNameW, K32GetModuleFileNameExW,
    Module32FirstW, Module32NextW, QueryDosDeviceW, QueryFullProcessImageNameA, SetDllDirectoryW,
    SetThreadExecutionState,
}

/// The NT device that stands for drive `C:` (and the one other names use,
/// `K32GetMappedFileNameW` in `ntreg.rs`).
pub const SYSTEM_VOLUME_DEVICE: &str = "\\Device\\HarddiskVolume1";

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a value of this type.
        unsafe { out.write_unaligned(v) };
    }
}

/// Writes `text` and a NUL into `buf` of `size` units. Returns the length
/// written, or the size needed (with the NUL) when it does not fit, as the
/// path functions do.
fn path_out(text: &str, buf: *mut u16, size: u32) -> u32 {
    let units: Vec<u16> = text.encode_utf16().collect();
    if buf.is_null() || (size as usize) <= units.len() {
        return units.len() as u32 + 1;
    }
    // SAFETY: the program's buffer holds `size` units.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
        buf.add(units.len()).write(0);
    }
    units.len() as u32
}

/// FoddiOS's file systems keep long names only, so the short form of a
/// path is the path itself (as on Windows volumes without 8.3 names).
extern "win64" fn GetShortPathNameW(path: *const u16, out: *mut u16, size: u32) -> u32 {
    if path.is_null() {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let p = super::fileapi::w(path);
    if crate::files::stat(&p).is_err() {
        return fail(error::FILE_NOT_FOUND, 0);
    }
    path_out(&p, out, size)
}

/// DLLs are found in the program's folder and the system's; an extra
/// folder is not searched, so setting one changes nothing.
extern "win64" fn SetDllDirectoryW(_path: *const u16) -> BOOL {
    TRUE
}

/// `FIRMWARE_TYPE`: unknown (winrun does not ask the kernel how it
/// booted).
extern "win64" fn GetFirmwareType(out: *mut u32) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    put(out, 0);
    TRUE
}

/// The display is not turned off or the computer put to sleep for a
/// program, so the state asked for is recorded and the previous one
/// returned.
extern "win64" fn SetThreadExecutionState(flags: u32) -> u32 {
    use core::sync::atomic::{AtomicU32, Ordering};
    const ES_CONTINUOUS: u32 = 0x8000_0000;
    static STATE: AtomicU32 = AtomicU32::new(ES_CONTINUOUS);
    if flags & ES_CONTINUOUS != 0 {
        STATE.swap(flags, Ordering::Relaxed)
    } else {
        STATE.load(Ordering::Relaxed)
    }
}

extern "win64" fn FreeConsole() -> BOOL {
    TRUE
}

/// The console is a window, never full screen.
extern "win64" fn GetConsoleDisplayMode(mode: *mut u32) -> BOOL {
    if mode.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    put(mode, 0);
    TRUE
}

/// FAT volumes have no hard links.
extern "win64" fn CreateHardLinkW(_new: *const u16, _existing: *const u16, _sa: u64) -> BOOL {
    fail(ERROR_INVALID_FUNCTION, FALSE)
}

/// Volume GUID names are not given out: there are none to list.
extern "win64" fn FindFirstVolumeW(_name: *mut u16, _size: u32) -> u64 {
    fail(ERROR_NO_MORE_FILES, INVALID_HANDLE_VALUE)
}

extern "win64" fn FindNextVolumeW(_find: u64, _name: *mut u16, _size: u32) -> BOOL {
    fail(ERROR_NO_MORE_FILES, FALSE)
}

extern "win64" fn FindVolumeClose(_find: u64) -> BOOL {
    TRUE
}

extern "win64" fn GetVolumeNameForVolumeMountPointW(
    _mount: *const u16,
    _out: *mut u16,
    _size: u32,
) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

extern "win64" fn GetVolumePathNamesForVolumeNameW(
    _volume: *const u16,
    _out: *mut u16,
    _size: u32,
    _len: *mut u32,
) -> BOOL {
    fail(error::NOT_SUPPORTED, FALSE)
}

/// `QueryDosDeviceW`: `C:` is `\Device\HarddiskVolume1`. Without a name,
/// the list of DOS device names (only `C:`).
extern "win64" fn QueryDosDeviceW(name: *const u16, out: *mut u16, size: u32) -> u32 {
    let text: String = if name.is_null() {
        "C:".into()
    } else {
        match super::fileapi::w(name).to_ascii_uppercase().as_str() {
            "C:" => SYSTEM_VOLUME_DEVICE.into(),
            _ => return fail(error::FILE_NOT_FOUND, 0),
        }
    };
    // A list of NUL-terminated strings, ended by one more NUL.
    let units: Vec<u16> = text.encode_utf16().chain([0, 0]).collect();
    if out.is_null() || (size as usize) < units.len() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program's buffer holds `size` units.
    unsafe { core::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len()) };
    units.len() as u32
}

extern "win64" fn K32GetModuleFileNameExW(
    process: u64,
    module: u64,
    buf: *mut u16,
    size: u32,
) -> u32 {
    if process != CURRENT_PROCESS {
        return fail(error::ACCESS_DENIED, 0);
    }
    k32::GetModuleFileNameW(module, buf, size)
}

extern "win64" fn QueryFullProcessImageNameA(
    process: u64,
    _flags: u32,
    buf: *mut u8,
    size: *mut u32,
) -> BOOL {
    if process != CURRENT_PROCESS || size.is_null() {
        return fail(error::ACCESS_DENIED, FALSE);
    }
    // SAFETY: the program passed the size of `buf`.
    let cap = unsafe { size.read_unaligned() };
    let n = k32::GetModuleFileNameA(0, buf, cap);
    if n == 0 || n >= cap {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    put(size, n);
    TRUE
}

/// Tool Help module snapshots are not made (`CreateToolhelp32Snapshot`
/// refuses), so there is no module to list.
extern "win64" fn Module32FirstW(_snapshot: u64, _entry: u64) -> BOOL {
    fail(ERROR_NO_MORE_FILES, FALSE)
}

extern "win64" fn Module32NextW(_snapshot: u64, _entry: u64) -> BOOL {
    fail(ERROR_NO_MORE_FILES, FALSE)
}

/// `FoldStringW` with `MAP_FOLDDIGITS` (other digits to 0-9) and
/// `MAP_FOLDCZONE` (compatibility forms): the fullwidth forms of ASCII
/// (U+FF01..U+FF5E) become ASCII, the fullwidth and Arabic-Indic digits
/// become 0-9. Other text is copied as it is.
extern "win64" fn FoldStringW(
    flags: u32,
    src: *const u16,
    len: i32,
    dst: *mut u16,
    size: i32,
) -> i32 {
    const MAP_FOLDCZONE: u32 = 0x10;
    const MAP_FOLDDIGITS: u32 = 0x80;
    if src.is_null() || flags == 0 {
        return fail(error::INVALID_PARAMETER, 0);
    }
    // SAFETY: `len` units of the program's text, or NUL-terminated when -1.
    let mut text: Vec<u16> = unsafe {
        if len < 0 {
            let mut n = 0;
            while src.add(n).read() != 0 {
                n += 1;
            }
            core::slice::from_raw_parts(src, n + 1).to_vec()
        } else {
            core::slice::from_raw_parts(src, len as usize).to_vec()
        }
    };
    for c in text.iter_mut() {
        let folded = match *c {
            0xff10..=0xff19 if flags & (MAP_FOLDDIGITS | MAP_FOLDCZONE) != 0 => *c - 0xff10 + 0x30,
            0x0660..=0x0669 if flags & MAP_FOLDDIGITS != 0 => *c - 0x0660 + 0x30,
            0x06f0..=0x06f9 if flags & MAP_FOLDDIGITS != 0 => *c - 0x06f0 + 0x30,
            0xff01..=0xff5e if flags & MAP_FOLDCZONE != 0 => *c - 0xff01 + 0x21,
            other => other,
        };
        *c = folded;
    }
    if size == 0 {
        return text.len() as i32;
    }
    if dst.is_null() || (size as usize) < text.len() {
        return fail(error::INSUFFICIENT_BUFFER, 0);
    }
    // SAFETY: the program's buffer holds `size` units.
    unsafe { core::ptr::copy_nonoverlapping(text.as_ptr(), dst, text.len()) };
    text.len() as i32
}
