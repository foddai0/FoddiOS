//! Which Windows FoddiOS says it is, and version resources.
//!
//! FoddiOS answers as Windows 10 22H2 (10.0.19045), the release most
//! programs of today are tested on. As on Windows 8.1 and later,
//! `GetVersion(Ex)` and `VerifyVersionInfo` tell that only to programs
//! whose manifest declares Windows 10 support; others get the version
//! their manifest names (8.1), or 6.2 (Windows 8) without one.
//! `RtlGetVersion` (in `ntdll.rs`) always tells the truth. The registry
//! says the same (`registry.rs`).
//!
//! VERSION.dll reads `VS_VERSIONINFO` resources: `GetFileVersionInfo`
//! copies the resource of a program or DLL file and `VerQueryValue` finds
//! values in it. Written from Microsoft's documentation of these
//! functions and of the resource format.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::kernel32::fail;
use super::{error, exports};
use crate::resources::{self, Id};
use alloc::string::String;
use alloc::vec::Vec;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

pub const MAJOR: u32 = 10;
pub const MINOR: u32 = 0;
pub const BUILD: u32 = 19045;
const VER_PLATFORM_WIN32_NT: u32 = 2;
const VER_NT_WORKSTATION: u8 = 1;
const VER_SUITE_SINGLEUSERTS: u16 = 0x100;

exports! {
    GetVersion, GetVersionExA, GetVersionExW, VerifyVersionInfoA, VerifyVersionInfoW,
    VerSetConditionMask,
}

/// VERSION.dll.
pub mod dll {
    use super::*;
    exports! {
        GetFileVersionInfoA, GetFileVersionInfoExA, GetFileVersionInfoExW, GetFileVersionInfoSizeA,
        GetFileVersionInfoSizeExA, GetFileVersionInfoSizeExW, GetFileVersionInfoSizeW,
        GetFileVersionInfoW, VerQueryValueA, VerQueryValueW,
    }
}

// ---- The version a program is told ------------------------------------------

/// `supportedOS` ids of application manifests.
const WINDOWS_10: &[u8] = b"8e0f7a12-bfb3-4fe8-b9a5-48fd50a15a9a";
const WINDOWS_81: &[u8] = b"1f676c76-80e1-4239-95bb-83d0f6d0da78";

fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w.eq_ignore_ascii_case(needle))
}

/// (major, minor, build) as the program's manifest lets it see them.
pub fn apparent() -> (u32, u32, u32) {
    let base = crate::process::get().image_base;
    let manifest = resources::find(base, &Id::Num(24), &Id::Num(1), None)
        .and_then(|h| resources::data(h, base))
        .map(|(at, size)| {
            // SAFETY: the resource lies inside the mapped image.
            unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }
        });
    match manifest {
        Some(m) if contains(m, WINDOWS_10) => (MAJOR, MINOR, BUILD),
        Some(m) if contains(m, WINDOWS_81) => (6, 3, 9600),
        _ => (6, 2, 9200),
    }
}

/// Fills an OSVERSIONINFO(EX)A/W with `version`; false when its size
/// field names none of them.
pub fn fill_version_info(
    info: *mut u8,
    (major, minor, build): (u32, u32, u32),
    wide: bool,
) -> bool {
    if info.is_null() {
        return false;
    }
    // SAFETY: the size field comes first in every variant.
    let size = unsafe { (info as *const u32).read_unaligned() } as usize;
    let (plain, ex) = if wide { (276, 284) } else { (148, 156) };
    if size != plain && size != ex {
        return false;
    }
    let mut b = alloc::vec![0u8; size];
    b[0..4].copy_from_slice(&(size as u32).to_le_bytes());
    b[4..8].copy_from_slice(&major.to_le_bytes());
    b[8..12].copy_from_slice(&minor.to_le_bytes());
    b[12..16].copy_from_slice(&build.to_le_bytes());
    b[16..20].copy_from_slice(&VER_PLATFORM_WIN32_NT.to_le_bytes());
    // szCSDVersion stays empty: no service pack.
    if size == ex {
        // wServicePackMajor and Minor 0, then the suite and product type.
        b[plain + 4..plain + 6].copy_from_slice(&VER_SUITE_SINGLEUSERTS.to_le_bytes());
        b[plain + 6] = VER_NT_WORKSTATION;
    }
    // SAFETY: the program's structure has the size it declared.
    unsafe { core::ptr::copy_nonoverlapping(b.as_ptr(), info, size) };
    true
}

/// `GetVersion`: build << 16 | minor << 8 | major.
extern "win64" fn GetVersion() -> u32 {
    let (major, minor, build) = apparent();
    (build << 16) | (minor << 8) | major
}

extern "win64" fn GetVersionExA(info: *mut u8) -> BOOL {
    if fill_version_info(info, apparent(), false) {
        TRUE
    } else {
        fail(error::INVALID_PARAMETER, FALSE)
    }
}

extern "win64" fn GetVersionExW(info: *mut u8) -> BOOL {
    if fill_version_info(info, apparent(), true) {
        TRUE
    } else {
        fail(error::INVALID_PARAMETER, FALSE)
    }
}

// ---- VerifyVersionInfo --------------------------------------------------------

const VER_MINORVERSION: u32 = 0x1;
const VER_MAJORVERSION: u32 = 0x2;
const VER_BUILDNUMBER: u32 = 0x4;
const VER_PLATFORMID: u32 = 0x8;
const VER_SERVICEPACKMINOR: u32 = 0x10;
const VER_SERVICEPACKMAJOR: u32 = 0x20;
const VER_SUITENAME: u32 = 0x40;
const VER_PRODUCT_TYPE: u32 = 0x80;
const ERROR_OLD_WIN_VERSION: u32 = 1150;

const VER_EQUAL: u8 = 1;
const VER_GREATER: u8 = 2;
const VER_GREATER_EQUAL: u8 = 3;
const VER_LESS: u8 = 4;
const VER_LESS_EQUAL: u8 = 5;
const VER_AND: u8 = 6;
const VER_OR: u8 = 7;

/// The bit position of a `VER_*` type in a condition mask: three bits per
/// type, in the order of the type bits.
fn slot(type_bit: u32) -> Option<u32> {
    (type_bit.is_power_of_two() && type_bit <= VER_PRODUCT_TYPE)
        .then(|| type_bit.trailing_zeros() * 3)
}

pub(super) extern "win64" fn VerSetConditionMask(mask: u64, type_mask: u32, condition: u8) -> u64 {
    let mut mask = mask;
    for bit in 0..8 {
        let t = 1u32 << bit;
        if type_mask & t != 0
            && let Some(at) = slot(t)
        {
            mask = (mask & !(7 << at)) | (((condition & 7) as u64) << at);
        }
    }
    mask
}

fn condition(mask: u64, type_bit: u32) -> u8 {
    slot(type_bit).map_or(0, |at| ((mask >> at) & 7) as u8)
}

fn compare<T: Ord>(have: T, want: T, cond: u8) -> bool {
    match cond {
        VER_EQUAL => have == want,
        VER_GREATER => have > want,
        VER_GREATER_EQUAL => have >= want,
        VER_LESS => have < want,
        VER_LESS_EQUAL => have <= want,
        _ => false,
    }
}

/// The fields of an OSVERSIONINFOEX(A/W) that VerifyVersionInfo reads:
/// (major, minor, build, platform, service pack major, minor, suite,
/// product type).
fn read_request(info: *const u8, wide: bool) -> (u32, u32, u32, u32, u16, u16, u16, u8) {
    let plain = if wide { 276 } else { 148 };
    // SAFETY: the program passed an OSVERSIONINFOEX of this kind.
    unsafe {
        let u32_at = |o: usize| (info.add(o) as *const u32).read_unaligned();
        let u16_at = |o: usize| (info.add(o) as *const u16).read_unaligned();
        (
            u32_at(4),
            u32_at(8),
            u32_at(12),
            u32_at(16),
            u16_at(plain),
            u16_at(plain + 2),
            u16_at(plain + 4),
            *info.add(plain + 6),
        )
    }
}

fn verify(info: *const u8, types: u32, mask: u64, wide: bool) -> BOOL {
    if info.is_null() || types == 0 {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    let (major, minor, build, platform, sp_major, sp_minor, suite, product) =
        read_request(info, wide);
    let (have_major, have_minor, have_build) = apparent();
    // Major, minor and service pack form one version, compared in that
    // order with the condition of the first of them that is asked about.
    let order = [
        (VER_MAJORVERSION, have_major, major),
        (VER_MINORVERSION, have_minor, minor),
        (VER_SERVICEPACKMAJOR, 0, sp_major as u32),
        (VER_SERVICEPACKMINOR, 0, sp_minor as u32),
    ];
    let asked: Vec<&(u32, u32, u32)> = order.iter().filter(|(t, ..)| types & t != 0).collect();
    let mut ok = true;
    if let Some(first) = asked.first() {
        let have: Vec<u32> = asked.iter().map(|a| a.1).collect();
        let want: Vec<u32> = asked.iter().map(|a| a.2).collect();
        ok &= compare(have, want, condition(mask, first.0));
    }
    if types & VER_BUILDNUMBER != 0 {
        ok &= compare(have_build, build, condition(mask, VER_BUILDNUMBER));
    }
    if types & VER_PLATFORMID != 0 {
        ok &= compare(VER_PLATFORM_WIN32_NT, platform, condition(mask, VER_PLATFORMID));
    }
    if types & VER_PRODUCT_TYPE != 0 {
        ok &= compare(VER_NT_WORKSTATION, product, condition(mask, VER_PRODUCT_TYPE));
    }
    if types & VER_SUITENAME != 0 {
        ok &= match condition(mask, VER_SUITENAME) {
            VER_AND => VER_SUITE_SINGLEUSERTS & suite == suite,
            VER_OR => VER_SUITE_SINGLEUSERTS & suite != 0,
            _ => false,
        };
    }
    if ok { TRUE } else { fail(ERROR_OLD_WIN_VERSION, FALSE) }
}

extern "win64" fn VerifyVersionInfoA(info: *const u8, types: u32, mask: u64) -> BOOL {
    verify(info, types, mask, false)
}

extern "win64" fn VerifyVersionInfoW(info: *const u8, types: u32, mask: u64) -> BOOL {
    verify(info, types, mask, true)
}

// ---- Version resources (VERSION.dll) -----------------------------------------

const RT_VERSION: u16 = 16;
const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;

/// The `VS_VERSIONINFO` resource of the program or DLL file at `path`.
/// Loaded images are read where they are mapped; other files are read
/// and laid out as an image (`LOAD_LIBRARY_AS_DATAFILE`).
fn version_resource(path: &str) -> Result<Vec<u8>, u32> {
    let full = crate::files::full_path(path)?;
    let p = crate::process::get();
    let base = if p.path.eq_ignore_ascii_case(&full) {
        Some(p.image_base)
    } else {
        p.dlls.iter().find(|m| m.path.eq_ignore_ascii_case(&full)).map(|m| m.base)
    };
    let from = |base: u64| -> Option<Vec<u8>> {
        let h = resources::find_any(base, &Id::Num(RT_VERSION))?;
        let (at, size) = resources::data_at(h, base);
        // SAFETY: the resource lies inside the image at `base`.
        Some(unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) }.to_vec())
    };
    if let Some(base) = base {
        return from(base).ok_or(ERROR_RESOURCE_TYPE_NOT_FOUND);
    }
    let file = match crate::files::read_all(&full) {
        Ok(f) => f,
        Err(e) => return builtin_version(path).ok_or(e),
    };
    let image = crate::loader::as_data(&file).ok_or(ERROR_RESOURCE_TYPE_NOT_FOUND)?;
    from(image.as_ptr() as u64).ok_or(ERROR_RESOURCE_TYPE_NOT_FOUND)
}

/// The version resource of a DLL winrun provides itself (`kernel32.dll`,
/// named alone or in the system folder), which has no file: the Windows
/// version FoddiOS answers as (`MAJOR.MINOR.BUILD`), as `VS_VERSIONINFO`
/// with a `VS_FIXEDFILEINFO` and no strings.
fn builtin_version(path: &str) -> Option<Vec<u8>> {
    let lower = path.to_ascii_lowercase();
    let name = lower.strip_prefix("c:\\windows\\system32\\").unwrap_or(&lower);
    if name.contains('\\') || name.contains('/') || super::find(name.as_bytes()).is_none() {
        return None;
    }
    let ms = (MAJOR << 16) | MINOR;
    let ls = BUILD << 16;
    let mut fixed = Vec::new();
    for v in [0xFEEF_04BD_u32, 0x0001_0000, ms, ls, ms, ls, 0x3f, 0, 0x0004_0004, 2, 0, 0, 0] {
        fixed.extend_from_slice(&v.to_le_bytes());
    }
    // US English, Unicode: the language and code page of the (absent)
    // strings, which readers look up first.
    let translation = version_block("Translation", &[0x09, 0x04, 0xb0, 0x04], 0, &[]);
    let var_info = version_block("VarFileInfo", &[], 1, &translation);
    Some(version_block("VS_VERSION_INFO", &fixed, 0, &var_info))
}

/// One block of a version resource: its length, value length and type,
/// its key, then its value and its children, each aligned to 4 bytes.
fn version_block(key: &str, value: &[u8], kind: u16, children: &[u8]) -> Vec<u8> {
    let mut b: Vec<u8> = alloc::vec![0; 6];
    for u in key.encode_utf16().chain([0]) {
        b.extend_from_slice(&u.to_le_bytes());
    }
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    b.extend_from_slice(value);
    while !b.len().is_multiple_of(4) {
        b.push(0);
    }
    b.extend_from_slice(children);
    let len = b.len() as u16;
    b[0..2].copy_from_slice(&len.to_le_bytes());
    // A binary value's length is in bytes (a text one's would be in units).
    b[2..4].copy_from_slice(&(value.len() as u16).to_le_bytes());
    b[4..6].copy_from_slice(&kind.to_le_bytes());
    b
}

/// The block `GetFileVersionInfo` hands out: the resource, then as much
/// room again for the ANSI copies `VerQueryValueA` makes of its strings.
fn info_size(path: String) -> u32 {
    match version_resource(&path) {
        Ok(r) => (r.len() * 2) as u32,
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn GetFileVersionInfoSizeA(path: *const u8, handle: *mut u32) -> u32 {
    super::kernel32::store(handle, 0);
    info_size(super::fileapi::a(path))
}

extern "win64" fn GetFileVersionInfoSizeW(path: *const u16, handle: *mut u32) -> u32 {
    super::kernel32::store(handle, 0);
    info_size(super::fileapi::w(path))
}

extern "win64" fn GetFileVersionInfoSizeExA(_flags: u32, path: *const u8, handle: *mut u32) -> u32 {
    GetFileVersionInfoSizeA(path, handle)
}

extern "win64" fn GetFileVersionInfoSizeExW(
    _flags: u32,
    path: *const u16,
    handle: *mut u32,
) -> u32 {
    GetFileVersionInfoSizeW(path, handle)
}

fn info(path: String, size: u32, out: *mut u8) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    match version_resource(&path) {
        Ok(r) => {
            let total = r.len() * 2;
            let mut block = alloc::vec![0u8; total];
            block[..r.len()].copy_from_slice(&r);
            let n = total.min(size as usize);
            // SAFETY: the program passed `size` bytes.
            unsafe { core::ptr::copy_nonoverlapping(block.as_ptr(), out, n) };
            TRUE
        }
        Err(e) => fail(e, FALSE),
    }
}

extern "win64" fn GetFileVersionInfoA(
    path: *const u8,
    _handle: u32,
    size: u32,
    out: *mut u8,
) -> BOOL {
    info(super::fileapi::a(path), size, out)
}

extern "win64" fn GetFileVersionInfoW(
    path: *const u16,
    _handle: u32,
    size: u32,
    out: *mut u8,
) -> BOOL {
    info(super::fileapi::w(path), size, out)
}

extern "win64" fn GetFileVersionInfoExA(
    _flags: u32,
    path: *const u8,
    handle: u32,
    size: u32,
    out: *mut u8,
) -> BOOL {
    GetFileVersionInfoA(path, handle, size, out)
}

extern "win64" fn GetFileVersionInfoExW(
    _flags: u32,
    path: *const u16,
    handle: u32,
    size: u32,
    out: *mut u8,
) -> BOOL {
    GetFileVersionInfoW(path, handle, size, out)
}

/// One node of a version resource: where its value is, the value's
/// length (bytes for binary values, characters for text), whether it is
/// text, and where its children are.
struct Node {
    value: usize,
    value_len: usize,
    text: bool,
    children: core::ops::Range<usize>,
    key: String,
}

fn rd16(b: &[u8], at: usize) -> Option<usize> {
    Some(u16::from_le_bytes(b.get(at..at + 2)?.try_into().ok()?) as usize)
}

fn align4(n: usize) -> usize {
    (n + 3) & !3
}

/// Reads the node at `at` of the resource `b` (its first `len` bytes).
fn node(b: &[u8], at: usize, len: usize) -> Option<Node> {
    let length = rd16(b, at)?;
    let value_len = rd16(b, at + 2)?;
    let text = rd16(b, at + 4)? == 1;
    let end = (at + length).min(len);
    let mut key = Vec::new();
    let mut p = at + 6;
    while p + 2 <= end {
        let c = rd16(b, p)? as u16;
        p += 2;
        if c == 0 {
            break;
        }
        key.push(c);
    }
    let value = align4(p);
    let value_bytes = if text { value_len * 2 } else { value_len };
    let children = align4(value + value_bytes).min(end)..end;
    Some(Node { value, value_len, text, children, key: String::from_utf16_lossy(&key) })
}

/// Finds `path` ("\\", "\\VarFileInfo\\Translation",
/// "\\StringFileInfo\\040904b0\\ProductName") in the block.
fn query(b: &[u8], path: &str) -> Option<Node> {
    let len = rd16(b, 0)?.min(b.len() / 2);
    let mut current = node(b, 0, len)?;
    for part in path.split('\\').filter(|p| !p.is_empty()) {
        let mut at = current.children.start;
        let mut found = None;
        while at + 6 <= current.children.end {
            let child = node(b, at, len)?;
            let size = rd16(b, at)?;
            if size == 0 {
                break;
            }
            if child.key.eq_ignore_ascii_case(part) {
                found = Some(child);
                break;
            }
            at = align4(at + size);
        }
        current = found?;
    }
    Some(current)
}

fn query_value(block: *mut u8, sub: String, out: *mut u64, out_len: *mut u32, wide: bool) -> BOOL {
    if block.is_null() || out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: a block from GetFileVersionInfo starts with its length.
    let len = unsafe { (block as *const u16).read_unaligned() } as usize;
    // SAFETY: the block holds the resource and as much room again.
    let b = unsafe { core::slice::from_raw_parts_mut(block, len * 2) };
    let Some(n) = query(&b[..], &sub) else { return fail(1813, FALSE) };
    let (addr, count) = if n.text && !wide {
        // An ANSI copy in the second half of the block, at the same offset.
        let units: Vec<u16> =
            (0..n.value_len).map(|i| rd16(b, n.value + i * 2).unwrap_or(0) as u16).collect();
        let text = String::from_utf16_lossy(&units);
        let text = text.trim_end_matches('\0');
        let at = len + n.value;
        let room = (n.value_len * 2).max(1);
        let bytes = &text.as_bytes()[..text.len().min(room - 1)];
        b[at..at + bytes.len()].copy_from_slice(bytes);
        b[at + bytes.len()] = 0;
        (block as u64 + at as u64, bytes.len() as u32 + 1)
    } else {
        (block as u64 + n.value as u64, n.value_len as u32)
    };
    // SAFETY: the program passed pointers for the address and the length.
    unsafe {
        out.write_unaligned(addr);
        if !out_len.is_null() {
            out_len.write_unaligned(count);
        }
    }
    if count == 0 { FALSE } else { TRUE }
}

extern "win64" fn VerQueryValueA(
    block: *mut u8,
    sub: *const u8,
    out: *mut u64,
    len: *mut u32,
) -> BOOL {
    query_value(block, super::fileapi::a(sub), out, len, false)
}

extern "win64" fn VerQueryValueW(
    block: *mut u8,
    sub: *const u16,
    out: *mut u64,
    len: *mut u32,
) -> BOOL {
    query_value(block, super::fileapi::w(sub), out, len, true)
}
