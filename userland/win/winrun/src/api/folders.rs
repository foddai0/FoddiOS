//! Known folders: the user profile tree (`C:\Users\<name>\Desktop`,
//! `Documents`, `AppData\Roaming`...) and the system folders, as
//! SHELL32.dll (`SHGetKnownFolderPath`, `SHGetFolderPath`,
//! `SHGetSpecialFolderPath`, `SHCreateDirectoryEx`) and USERENV.dll
//! (`GetUserProfileDirectory`) report them; from Microsoft's public
//! documentation (day 9 of the Windows plan, ADR-0040).
//!
//! The profile belongs to the user chosen at setup (`env::user_name`).
//! Folders of the profile and the shared data folders are created the first
//! time a program asks for one, as Windows creates them when a user first
//! signs in; system folders (`C:\Windows`, `C:\Program Files`) are only
//! created when the program asks for it with the create flag.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::envapi::{Unit, answer};
use super::{cstr, exports, wstr};
use crate::memory::HEAP;
use crate::{env, files};
use alloc::string::String;

type BOOL = i32;
type HRESULT = i32;
const S_OK: HRESULT = 0;
const E_INVALIDARG: HRESULT = 0x8007_0057_u32 as i32;
const E_OUTOFMEMORY: HRESULT = 0x8007_000e_u32 as i32;
/// HRESULT_FROM_WIN32(ERROR_FILE_NOT_FOUND): an unknown known folder.
const E_FILE_NOT_FOUND: HRESULT = 0x8007_0002_u32 as i32;

exports! {
    SHCreateDirectory, SHCreateDirectoryExA, SHCreateDirectoryExW, SHGetFolderPathA,
    SHGetFolderPathAndSubDirA, SHGetFolderPathAndSubDirW, SHGetFolderPathW,
    SHGetKnownFolderPath, SHGetSpecialFolderPathA, SHGetSpecialFolderPathW,
}

/// USERENV.dll.
pub mod userenv {
    use super::*;

    exports! {
        GetAllUsersProfileDirectoryA, GetAllUsersProfileDirectoryW,
        GetDefaultUserProfileDirectoryA, GetDefaultUserProfileDirectoryW,
        GetProfilesDirectoryA, GetProfilesDirectoryW, GetUserProfileDirectoryA,
        GetUserProfileDirectoryW,
    }

    /// The answer of the USERENV functions: TRUE and the length with its
    /// NUL, or FALSE with ERROR_INSUFFICIENT_BUFFER and the size needed.
    fn give<T: Unit>(text: &str, buf: *mut T, size: *mut u32) -> BOOL {
        if size.is_null() {
            return super::super::kernel32::fail(super::super::error::INVALID_PARAMETER, 0);
        }
        // SAFETY: the program passed a pointer to the size of its buffer.
        let have = unsafe { size.read_unaligned() };
        let n = answer(text, buf, have);
        let fits = !buf.is_null() && n as usize == T::encode(text).len();
        // SAFETY: as above.
        unsafe { size.write_unaligned(if fits { n + 1 } else { n }) };
        if fits {
            1
        } else {
            super::super::kernel32::fail(super::super::error::INSUFFICIENT_BUFFER, 0)
        }
    }

    extern "win64" fn GetUserProfileDirectoryA(_token: u64, buf: *mut u8, size: *mut u32) -> BOOL {
        give(&profile(), buf, size)
    }

    extern "win64" fn GetUserProfileDirectoryW(_token: u64, buf: *mut u16, size: *mut u32) -> BOOL {
        give(&profile(), buf, size)
    }

    extern "win64" fn GetProfilesDirectoryA(buf: *mut u8, size: *mut u32) -> BOOL {
        give(PROFILES, buf, size)
    }

    extern "win64" fn GetProfilesDirectoryW(buf: *mut u16, size: *mut u32) -> BOOL {
        give(PROFILES, buf, size)
    }

    extern "win64" fn GetDefaultUserProfileDirectoryA(buf: *mut u8, size: *mut u32) -> BOOL {
        give("C:\\Users\\Default", buf, size)
    }

    extern "win64" fn GetDefaultUserProfileDirectoryW(buf: *mut u16, size: *mut u32) -> BOOL {
        give("C:\\Users\\Default", buf, size)
    }

    extern "win64" fn GetAllUsersProfileDirectoryA(buf: *mut u8, size: *mut u32) -> BOOL {
        give("C:\\ProgramData", buf, size)
    }

    extern "win64" fn GetAllUsersProfileDirectoryW(buf: *mut u16, size: *mut u32) -> BOOL {
        give("C:\\ProgramData", buf, size)
    }
}

const PROFILES: &str = "C:\\Users";

/// The user's profile folder.
pub fn profile() -> String {
    alloc::format!("{PROFILES}\\{}", env::user_name())
}

/// Where a folder is: inside the profile, or a fixed path.
#[derive(Clone, Copy)]
enum Base {
    Profile,
    Fixed,
}

/// A known folder: its FOLDERID, its CSIDL (or -1), where it is, and
/// whether it is created when missing.
struct Known {
    id: (u32, u16, u16, [u8; 8]),
    csidl: i32,
    base: Base,
    path: &'static str,
    create: bool,
}

const fn k(
    id: (u32, u16, u16, [u8; 8]),
    csidl: i32,
    base: Base,
    path: &'static str,
    create: bool,
) -> Known {
    Known { id, csidl, base, path, create }
}

use Base::{Fixed, Profile};

const START_MENU: &str = "AppData\\Roaming\\Microsoft\\Windows\\Start Menu";

static KNOWN: &[Known] = &[
    k(
        (0x5E6C858F, 0x0E22, 0x4760, [0x9A, 0xFE, 0xEA, 0x33, 0x17, 0xB6, 0x71, 0x73]),
        0x28,
        Profile,
        "",
        true,
    ),
    k(
        (0xB4BFCC3A, 0xDB2C, 0x424C, [0xB0, 0x29, 0x7F, 0xE9, 0x9A, 0x87, 0xC6, 0x41]),
        0x10,
        Profile,
        "Desktop",
        true,
    ),
    k(
        (0xFDD39AD0, 0x238F, 0x46AF, [0xAD, 0xB4, 0x6C, 0x85, 0x48, 0x03, 0x69, 0xC7]),
        0x05,
        Profile,
        "Documents",
        true,
    ),
    k(
        (0x374DE290, 0x123F, 0x4565, [0x91, 0x64, 0x39, 0xC4, 0x92, 0x5E, 0x46, 0x7B]),
        -1,
        Profile,
        "Downloads",
        true,
    ),
    k(
        (0x4BD8D571, 0x6D19, 0x48D3, [0xBE, 0x97, 0x42, 0x22, 0x20, 0x08, 0x0E, 0x43]),
        0x0d,
        Profile,
        "Music",
        true,
    ),
    k(
        (0x33E28130, 0x4E1E, 0x4676, [0x83, 0x5A, 0x98, 0x39, 0x5C, 0x3B, 0xC3, 0xBB]),
        0x27,
        Profile,
        "Pictures",
        true,
    ),
    k(
        (0x18989B1D, 0x99B5, 0x455B, [0x84, 0x1C, 0xAB, 0x7C, 0x74, 0xE4, 0xDD, 0xFC]),
        0x0e,
        Profile,
        "Videos",
        true,
    ),
    k(
        (0x1777F761, 0x68AD, 0x4D8A, [0x87, 0xBD, 0x30, 0xB7, 0x59, 0xFA, 0x33, 0xDD]),
        0x06,
        Profile,
        "Favorites",
        true,
    ),
    k(
        (0x3EB685DB, 0x65F9, 0x4CF6, [0xA0, 0x3A, 0xE3, 0xEF, 0x65, 0x72, 0x9F, 0x3D]),
        0x1a,
        Profile,
        "AppData\\Roaming",
        true,
    ),
    k(
        (0xF1B32785, 0x6FBA, 0x4FCF, [0x9D, 0x55, 0x7B, 0x8E, 0x7F, 0x15, 0x70, 0x91]),
        0x1c,
        Profile,
        "AppData\\Local",
        true,
    ),
    k(
        (0xA520A1A4, 0x1780, 0x4FF6, [0xBD, 0x18, 0x16, 0x73, 0x43, 0xC5, 0xAF, 0x16]),
        -1,
        Profile,
        "AppData\\LocalLow",
        true,
    ),
    k(
        (0x5CD7AEE2, 0x2219, 0x4A67, [0xB8, 0x5D, 0x6C, 0x9C, 0xE1, 0x56, 0x60, 0xCB]),
        -1,
        Profile,
        "AppData\\Local\\Programs",
        true,
    ),
    k(
        (0x625B53C3, 0xAB48, 0x4EC1, [0xBA, 0x1F, 0xA1, 0xEF, 0x41, 0x46, 0xFC, 0x19]),
        0x0b,
        Profile,
        START_MENU,
        true,
    ),
    k(
        (0xA77F5D77, 0x2E2B, 0x44C3, [0xA6, 0xA2, 0xAB, 0xA6, 0x01, 0x05, 0x4A, 0x51]),
        0x02,
        Profile,
        "AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs",
        true,
    ),
    k(
        (0xB97D20BB, 0xF46A, 0x4C97, [0xBA, 0x10, 0x5E, 0x36, 0x08, 0x43, 0x08, 0x54]),
        0x07,
        Profile,
        "AppData\\Roaming\\Microsoft\\Windows\\Start Menu\\Programs\\Startup",
        true,
    ),
    k(
        (0x8983036C, 0x27C0, 0x404B, [0x8F, 0x08, 0x10, 0x2D, 0x10, 0xDC, 0xFD, 0x74]),
        0x09,
        Profile,
        "AppData\\Roaming\\Microsoft\\Windows\\SendTo",
        true,
    ),
    k(
        (0xAE50C081, 0xEBD2, 0x438A, [0x86, 0x55, 0x8A, 0x09, 0x2E, 0x34, 0x98, 0x7A]),
        0x08,
        Profile,
        "AppData\\Roaming\\Microsoft\\Windows\\Recent",
        true,
    ),
    k(
        (0xA63293E8, 0x664E, 0x48DB, [0xA0, 0x79, 0xDF, 0x75, 0x9E, 0x05, 0x09, 0xF7]),
        0x15,
        Profile,
        "AppData\\Roaming\\Microsoft\\Windows\\Templates",
        true,
    ),
    k(
        (0x352481E8, 0x33BE, 0x4251, [0xBA, 0x85, 0x60, 0x07, 0xCA, 0xED, 0xCF, 0x9D]),
        0x20,
        Profile,
        "AppData\\Local\\Microsoft\\Windows\\INetCache",
        true,
    ),
    k(
        (0x2B0F765D, 0xC0E9, 0x4171, [0x90, 0x8E, 0x08, 0xA6, 0x11, 0xB8, 0x4F, 0xF6]),
        0x21,
        Profile,
        "AppData\\Local\\Microsoft\\Windows\\INetCookies",
        true,
    ),
    k(
        (0xD9DC8A3B, 0xB784, 0x432E, [0xA7, 0x81, 0x5A, 0x11, 0x30, 0xA7, 0x59, 0x63]),
        0x22,
        Profile,
        "AppData\\Local\\Microsoft\\Windows\\History",
        true,
    ),
    k(
        (0x62AB5D82, 0xFDC1, 0x4DC3, [0xA9, 0xDD, 0x07, 0x0D, 0x1D, 0x49, 0x5D, 0x97]),
        0x23,
        Fixed,
        "C:\\ProgramData",
        true,
    ),
    k(
        (0xDFDF76A2, 0xC82A, 0x4D63, [0x90, 0x6A, 0x56, 0x44, 0xAC, 0x45, 0x73, 0x85]),
        -1,
        Fixed,
        "C:\\Users\\Public",
        true,
    ),
    k(
        (0xC4AA340D, 0xF20F, 0x4863, [0xAF, 0xEF, 0xF8, 0x7E, 0xF2, 0xE6, 0xBA, 0x25]),
        0x19,
        Fixed,
        "C:\\Users\\Public\\Desktop",
        true,
    ),
    k(
        (0xED4824AF, 0xDCE4, 0x45A8, [0x81, 0xE2, 0xFC, 0x79, 0x65, 0x08, 0x36, 0x34]),
        0x2e,
        Fixed,
        "C:\\Users\\Public\\Documents",
        true,
    ),
    k(
        (0xA4115719, 0xD62E, 0x491D, [0xAA, 0x7C, 0xE7, 0x4B, 0x8B, 0xE3, 0xB0, 0x67]),
        0x16,
        Fixed,
        "C:\\ProgramData\\Microsoft\\Windows\\Start Menu",
        true,
    ),
    k(
        (0x0139D44E, 0x6AFE, 0x49F2, [0x86, 0x90, 0x3D, 0xAF, 0xCA, 0xE6, 0xFF, 0xB8]),
        0x17,
        Fixed,
        "C:\\ProgramData\\Microsoft\\Windows\\Start Menu\\Programs",
        true,
    ),
    k(
        (0xF38BF404, 0x1D43, 0x42F2, [0x93, 0x05, 0x67, 0xDE, 0x0B, 0x28, 0xFC, 0x23]),
        0x24,
        Fixed,
        "C:\\Windows",
        false,
    ),
    k(
        (0x1AC14E77, 0x02E7, 0x4E5D, [0xB7, 0x44, 0x2E, 0xB1, 0xAE, 0x51, 0x98, 0xB7]),
        0x25,
        Fixed,
        "C:\\Windows\\System32",
        false,
    ),
    k(
        (0xFD228CB7, 0xAE11, 0x4AE3, [0x86, 0x4C, 0x16, 0xF3, 0x91, 0x0A, 0xB8, 0xFE]),
        0x14,
        Fixed,
        "C:\\Windows\\Fonts",
        false,
    ),
    k(
        (0x905E63B6, 0xC1BF, 0x494E, [0xB2, 0x9C, 0x65, 0xB7, 0x32, 0xD3, 0xD2, 0x1A]),
        0x26,
        Fixed,
        "C:\\Program Files",
        false,
    ),
    k(
        (0x7C5A40EF, 0xA0FB, 0x4BFC, [0x87, 0x4A, 0xC0, 0xF2, 0xE0, 0xB9, 0xFA, 0x8E]),
        0x2a,
        Fixed,
        "C:\\Program Files (x86)",
        false,
    ),
    k(
        (0xF7F1ED05, 0x9F6D, 0x47A2, [0xAA, 0xAE, 0x29, 0xD3, 0x17, 0xC6, 0xF0, 0x66]),
        0x2b,
        Fixed,
        "C:\\Program Files\\Common Files",
        false,
    ),
];

/// CSIDL_DESKTOP is the desktop folder of the profile too.
const CSIDL_DESKTOP: i32 = 0;
const CSIDL_DESKTOPDIRECTORY: i32 = 0x10;
const CSIDL_FLAG_CREATE: i32 = 0x8000;
const CSIDL_FLAG_MASK: i32 = 0xff00;
const KF_FLAG_CREATE: u32 = 0x8000;

impl Known {
    fn full_path(&self) -> String {
        match self.base {
            Base::Fixed => self.path.into(),
            Base::Profile if self.path.is_empty() => profile(),
            Base::Profile => alloc::format!("{}\\{}", profile(), self.path),
        }
    }
}

/// Creates `dir` and each missing parent; true when it exists afterwards.
pub fn make_dirs(dir: &str) -> bool {
    if files::stat(dir).is_ok() {
        return true;
    }
    let mut at = 0;
    while let Some(i) = dir[at + 1..].find('\\').map(|i| i + at + 1) {
        let _ = files::create_dir(&dir[..i]);
        at = i;
    }
    let _ = files::create_dir(dir);
    files::stat(dir).is_ok()
}

/// The path of a known folder, created when it should be or `create`.
fn resolve(k: &Known, create: bool) -> String {
    let path = k.full_path();
    if k.create || create {
        make_dirs(&path);
    }
    path
}

fn by_csidl(csidl: i32) -> Option<&'static Known> {
    let c = csidl & !CSIDL_FLAG_MASK;
    let c = if c == CSIDL_DESKTOP { CSIDL_DESKTOPDIRECTORY } else { c };
    KNOWN.iter().find(|k| k.csidl == c)
}

fn read_guid(p: *const u8) -> Option<(u32, u16, u16, [u8; 8])> {
    if p.is_null() {
        return None;
    }
    // SAFETY: the program passed a GUID (16 bytes).
    let b = unsafe { core::slice::from_raw_parts(p, 16) };
    let mut d4 = [0u8; 8];
    d4.copy_from_slice(&b[8..16]);
    Some((
        u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        u16::from_le_bytes([b[4], b[5]]),
        u16::from_le_bytes([b[6], b[7]]),
        d4,
    ))
}

/// Writes `path` with its NUL into a MAX_PATH buffer.
fn put_path<T: Unit>(path: &str, out: *mut T) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = T::encode(path);
    if units.len() >= 260 {
        return E_INVALIDARG;
    }
    // SAFETY: the program passed a buffer of MAX_PATH characters.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len());
        out.add(units.len()).write(T::default());
    }
    S_OK
}

/// The path of the folder `csidl` names (created with CSIDL_FLAG_CREATE).
pub(super) fn csidl_path(csidl: i32) -> Option<String> {
    by_csidl(csidl).map(|k| resolve(k, csidl & CSIDL_FLAG_CREATE != 0))
}

fn folder_path<T: Unit>(csidl: i32, out: *mut T) -> HRESULT {
    match by_csidl(csidl) {
        Some(k) => put_path(&resolve(k, csidl & CSIDL_FLAG_CREATE != 0), out),
        None => E_INVALIDARG,
    }
}

extern "win64" fn SHGetFolderPathA(
    _wnd: u64,
    csidl: i32,
    _token: u64,
    _flags: u32,
    out: *mut u8,
) -> HRESULT {
    folder_path(csidl, out)
}

extern "win64" fn SHGetFolderPathW(
    _wnd: u64,
    csidl: i32,
    _token: u64,
    _flags: u32,
    out: *mut u16,
) -> HRESULT {
    folder_path(csidl, out)
}

/// The folder, then `sub` inside it (created with CSIDL_FLAG_CREATE).
fn folder_and_sub<T: Unit>(csidl: i32, sub: Option<String>, out: *mut T) -> HRESULT {
    let Some(k) = by_csidl(csidl) else { return E_INVALIDARG };
    let create = csidl & CSIDL_FLAG_CREATE != 0;
    let mut path = resolve(k, create);
    if let Some(sub) = sub.filter(|s| !s.is_empty()) {
        path = alloc::format!("{path}\\{}", sub.trim_matches('\\'));
        if create && !make_dirs(&path) {
            return 0x8007_0005_u32 as i32; // E_ACCESSDENIED
        }
    }
    put_path(&path, out)
}

extern "win64" fn SHGetFolderPathAndSubDirA(
    _wnd: u64,
    csidl: i32,
    _token: u64,
    _flags: u32,
    sub: *const u8,
    out: *mut u8,
) -> HRESULT {
    // SAFETY: null or a NUL-terminated string.
    let sub = (!sub.is_null()).then(|| String::from_utf8_lossy(unsafe { cstr(sub) }).into_owned());
    folder_and_sub(csidl, sub, out)
}

extern "win64" fn SHGetFolderPathAndSubDirW(
    _wnd: u64,
    csidl: i32,
    _token: u64,
    _flags: u32,
    sub: *const u16,
    out: *mut u16,
) -> HRESULT {
    // SAFETY: null or a NUL-terminated string.
    let sub = (!sub.is_null()).then(|| String::from_utf16_lossy(unsafe { wstr(sub) }));
    folder_and_sub(csidl, sub, out)
}

extern "win64" fn SHGetSpecialFolderPathA(
    _wnd: u64,
    out: *mut u8,
    csidl: i32,
    create: BOOL,
) -> BOOL {
    let flag = if create != 0 { CSIDL_FLAG_CREATE } else { 0 };
    (folder_path(csidl | flag, out) == S_OK) as BOOL
}

extern "win64" fn SHGetSpecialFolderPathW(
    _wnd: u64,
    out: *mut u16,
    csidl: i32,
    create: BOOL,
) -> BOOL {
    let flag = if create != 0 { CSIDL_FLAG_CREATE } else { 0 };
    (folder_path(csidl | flag, out) == S_OK) as BOOL
}

/// The path in memory from `CoTaskMemAlloc` (winrun's heap), which the
/// program frees with `CoTaskMemFree`.
extern "win64" fn SHGetKnownFolderPath(
    id: *const u8,
    flags: u32,
    _token: u64,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program passed a pointer to a PWSTR.
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    let Some(k) = read_guid(id).and_then(|g| KNOWN.iter().find(|k| k.id == g)) else {
        return E_FILE_NOT_FOUND;
    };
    let path: alloc::vec::Vec<u16> =
        resolve(k, flags & KF_FLAG_CREATE != 0).encode_utf16().collect();
    let block = HEAP.alloc((path.len() as u64 + 1) * 2) as *mut u16;
    if block.is_null() {
        return E_OUTOFMEMORY;
    }
    // SAFETY: the block holds the path and its NUL.
    unsafe {
        core::ptr::copy_nonoverlapping(path.as_ptr(), block, path.len());
        block.add(path.len()).write(0);
        out.write_unaligned(block);
    }
    S_OK
}

/// Creates a folder and its missing parents: ERROR_SUCCESS,
/// ERROR_ALREADY_EXISTS, or ERROR_PATH_NOT_FOUND / ERROR_BAD_PATHNAME.
fn create_dirs(path: Option<String>) -> i32 {
    let Some(path) = path.filter(|p| !p.is_empty()) else { return 161 }; // ERROR_BAD_PATHNAME
    let Ok(full) = files::full_path(&path) else { return 161 };
    let full = String::from(full.trim_end_matches('\\'));
    if files::stat(&full).is_ok() {
        return 183; // ERROR_ALREADY_EXISTS
    }
    if make_dirs(&full) { 0 } else { 3 } // ERROR_PATH_NOT_FOUND
}

extern "win64" fn SHCreateDirectoryExA(_wnd: u64, path: *const u8, _sa: u64) -> i32 {
    // SAFETY: null or a NUL-terminated string.
    create_dirs(
        (!path.is_null()).then(|| String::from_utf8_lossy(unsafe { cstr(path) }).into_owned()),
    )
}

extern "win64" fn SHCreateDirectoryExW(_wnd: u64, path: *const u16, _sa: u64) -> i32 {
    // SAFETY: null or a NUL-terminated string.
    create_dirs((!path.is_null()).then(|| String::from_utf16_lossy(unsafe { wstr(path) })))
}

extern "win64" fn SHCreateDirectory(_wnd: u64, path: *const u16) -> i32 {
    SHCreateDirectoryExW(0, path, 0)
}
