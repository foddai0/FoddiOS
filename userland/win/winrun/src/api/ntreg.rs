//! NTDLL.dll's registry functions (`NtCreateKey`, `NtOpenKeyEx`,
//! `NtQueryValueKey`, `NtSetValueKey`, `NtDeleteKey`,
//! `RtlFormatCurrentUserKeyPath`), written from Microsoft's documentation
//! of the `Zw*` registry routines and their structures (`OBJECT_ATTRIBUTES`,
//! `KEY_VALUE_*_INFORMATION`). They work on the same registry and key
//! handles as advapi32 (`advapi32.rs`): an NT key name such as
//! `\Registry\Machine\SOFTWARE\...` is turned into a predefined key and a
//! subkey.
//!
//! Also `K32GetMappedFileNameW` (psapi), which names the image file that
//! holds an address.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::advapi32::{
    RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW, delete_open_key,
};
use super::exports;
use super::kernel32::HeapAlloc;
use alloc::string::String;
use alloc::vec::Vec;

type NTSTATUS = u32;

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_BUFFER_OVERFLOW: NTSTATUS = 0x8000_0005;
const STATUS_UNSUCCESSFUL: NTSTATUS = 0xC000_0001;
const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000D;
const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017;
const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xC000_0023;
const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034;
const STATUS_OBJECT_PATH_SYNTAX_BAD: NTSTATUS = 0xC000_003B;
const STATUS_CANNOT_DELETE: NTSTATUS = 0xC000_0121;

const HKEY_CURRENT_USER: u64 = 0x8000_0001;
const HKEY_LOCAL_MACHINE: u64 = 0x8000_0002;
const HKEY_USERS: u64 = 0x8000_0003;

const ERROR_MORE_DATA: u32 = 234;

exports! {
    NtCreateKey, NtDeleteKey, NtOpenKey, NtOpenKeyEx, NtQueryValueKey, NtSetValueKey,
    RtlFormatCurrentUserKeyPath, ZwCreateKey, ZwDeleteKey, ZwOpenKey, ZwOpenKeyEx,
    ZwQueryValueKey, ZwSetValueKey, K32GetMappedFileNameW, NtResumeProcess, NtSuspendProcess,
}

/// A Win32 registry error as an NTSTATUS.
fn status(e: u32) -> NTSTATUS {
    match e {
        0 => STATUS_SUCCESS,
        2 | 3 => STATUS_OBJECT_NAME_NOT_FOUND,
        5 => STATUS_ACCESS_DENIED,
        6 => STATUS_INVALID_HANDLE,
        87 => STATUS_INVALID_PARAMETER,
        _ => STATUS_UNSUCCESSFUL,
    }
}

/// The text of a `UNICODE_STRING` (null: none).
fn unicode(s: *const u8) -> Option<Vec<u16>> {
    if s.is_null() {
        return None;
    }
    // SAFETY: the program passed a UNICODE_STRING: Length (bytes), then
    // the buffer at offset 8.
    unsafe {
        let len = (s as *const u16).read_unaligned() as usize / 2;
        let buf = (s.add(8) as *const u64).read_unaligned() as *const u16;
        if buf.is_null() {
            return Some(Vec::new());
        }
        Some(core::slice::from_raw_parts(buf, len).to_vec())
    }
}

/// A NUL-terminated copy, for the advapi32 functions.
fn terminated(mut units: Vec<u16>) -> Vec<u16> {
    units.push(0);
    units
}

/// `OBJECT_ATTRIBUTES` (Length, RootDirectory at 8, ObjectName at 16) as a
/// key to start from and a subkey below it.
fn key_name(attributes: *const u8) -> Result<(u64, Vec<u16>), NTSTATUS> {
    if attributes.is_null() {
        return Err(STATUS_INVALID_PARAMETER);
    }
    // SAFETY: the program passed an OBJECT_ATTRIBUTES.
    let (root, name) = unsafe {
        (
            (attributes.add(8) as *const u64).read_unaligned(),
            (attributes.add(16) as *const u64).read_unaligned() as *const u8,
        )
    };
    let name = String::from_utf16_lossy(&unicode(name).unwrap_or_default());
    if root != 0 {
        if name.starts_with('\\') {
            return Err(STATUS_OBJECT_PATH_SYNTAX_BAD);
        }
        return Ok((root, name.encode_utf16().collect()));
    }
    // An absolute name: \Registry\Machine\..., \Registry\User\<SID>\...
    let lower = name.to_ascii_lowercase();
    let rest =
        |prefix: &str| name[prefix.len()..].trim_start_matches('\\').encode_utf16().collect();
    if lower == "\\registry\\machine" || lower.starts_with("\\registry\\machine\\") {
        return Ok((HKEY_LOCAL_MACHINE, rest("\\registry\\machine")));
    }
    if lower == "\\registry\\user" {
        return Ok((HKEY_USERS, Vec::new()));
    }
    if let Some(after) = lower.strip_prefix("\\registry\\user\\") {
        // The one user's hive, by its SID (or the default profile's).
        let sid = after.split('\\').next().unwrap_or("");
        let prefix_len = "\\registry\\user\\".len() + sid.len();
        let below: Vec<u16> = name[prefix_len..].trim_start_matches('\\').encode_utf16().collect();
        let own = crate::security::to_string(&crate::security::user_sid()).to_ascii_lowercase();
        return if sid == own || sid == ".default" {
            Ok((HKEY_CURRENT_USER, below))
        } else {
            Err(STATUS_OBJECT_NAME_NOT_FOUND)
        };
    }
    Err(STATUS_OBJECT_PATH_SYNTAX_BAD)
}

fn store_handle(out: *mut u64, h: u64) {
    // SAFETY: the program passed a pointer to a HANDLE.
    unsafe { out.write_unaligned(h) };
}

extern "win64" fn NtCreateKey(
    out: *mut u64,
    _access: u32,
    attributes: *const u8,
    _title: u32,
    _class: *const u8,
    _options: u32,
    disposition: *mut u32,
) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (root, sub) = match key_name(attributes) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let sub = terminated(sub);
    let mut h = 0u64;
    let e = RegCreateKeyExW(root, sub.as_ptr(), 0, 0, 0, 0, 0, &mut h, disposition);
    if e == 0 {
        store_handle(out, h);
    }
    status(e)
}

extern "win64" fn NtOpenKeyEx(
    out: *mut u64,
    _access: u32,
    attributes: *const u8,
    _o: u32,
) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let (root, sub) = match key_name(attributes) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let sub = terminated(sub);
    let mut h = 0u64;
    let e = RegOpenKeyExW(root, sub.as_ptr(), 0, 0, &mut h);
    if e == 0 {
        store_handle(out, h);
    }
    status(e)
}

extern "win64" fn NtOpenKey(out: *mut u64, access: u32, attributes: *const u8) -> NTSTATUS {
    NtOpenKeyEx(out, access, attributes, 0)
}

extern "win64" fn NtDeleteKey(key: u64) -> NTSTATUS {
    match delete_open_key(key) {
        5 => STATUS_CANNOT_DELETE,
        e => status(e),
    }
}

/// `KEY_VALUE_INFORMATION_CLASS`.
const KEY_VALUE_BASIC: u32 = 0;
const KEY_VALUE_FULL: u32 = 1;
const KEY_VALUE_PARTIAL: u32 = 2;

extern "win64" fn NtQueryValueKey(
    key: u64,
    name: *const u8,
    class: u32,
    info: *mut u8,
    length: u32,
    result: *mut u32,
) -> NTSTATUS {
    let name = terminated(unicode(name).unwrap_or_default());
    let name_bytes = (name.len() as u32 - 1) * 2;
    // The value's type and size first, then its data.
    let (mut kind, mut size) = (0u32, 0u32);
    let e = RegQueryValueExW(key, name.as_ptr(), 0, &mut kind, core::ptr::null_mut(), &mut size);
    if e != 0 && e != ERROR_MORE_DATA {
        return status(e);
    }
    let mut data = alloc::vec![0u8; size as usize];
    if size > 0 {
        let e = RegQueryValueExW(key, name.as_ptr(), 0, &mut kind, data.as_mut_ptr(), &mut size);
        if e != 0 {
            return status(e);
        }
        data.truncate(size as usize);
    }
    let words = |v: &[u32]| v.iter().flat_map(|w| w.to_le_bytes()).collect::<Vec<u8>>();
    let name_le: Vec<u8> = name[..name.len() - 1].iter().flat_map(|u| u.to_le_bytes()).collect();
    // (fixed header, whole structure)
    let (header, whole) = match class {
        KEY_VALUE_BASIC => {
            let mut b = words(&[0, kind, name_bytes]);
            let h = b.len();
            b.extend_from_slice(&name_le);
            (h, b)
        }
        KEY_VALUE_FULL => {
            // Data after the name, 8-byte aligned as Windows places it.
            let offset = (20 + name_bytes).next_multiple_of(8);
            let mut b = words(&[0, kind, offset, size, name_bytes]);
            let h = b.len();
            b.extend_from_slice(&name_le);
            b.resize(offset as usize, 0);
            b.extend_from_slice(&data);
            (h, b)
        }
        KEY_VALUE_PARTIAL => {
            let mut b = words(&[0, kind, size]);
            let h = b.len();
            b.extend_from_slice(&data);
            (h, b)
        }
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    if !result.is_null() {
        // SAFETY: the program passed a pointer to a ULONG.
        unsafe { result.write_unaligned(whole.len() as u32) };
    }
    let fits = (length as usize).min(whole.len());
    if length as usize >= header && !info.is_null() {
        // SAFETY: the program's buffer holds `length` bytes.
        unsafe { core::ptr::copy_nonoverlapping(whole.as_ptr(), info, fits) };
    }
    if (length as usize) < header {
        STATUS_BUFFER_TOO_SMALL
    } else if (length as usize) < whole.len() {
        STATUS_BUFFER_OVERFLOW
    } else {
        STATUS_SUCCESS
    }
}

extern "win64" fn NtSetValueKey(
    key: u64,
    name: *const u8,
    _title: u32,
    kind: u32,
    data: *const u8,
    size: u32,
) -> NTSTATUS {
    let name = terminated(unicode(name).unwrap_or_default());
    status(RegSetValueExW(key, name.as_ptr(), 0, kind, data, size))
}

/// `\Registry\User\<the user's SID>`, in a string the caller frees with
/// `RtlFreeUnicodeString`.
extern "win64" fn RtlFormatCurrentUserKeyPath(out: *mut u8) -> NTSTATUS {
    if out.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let sid = crate::security::to_string(&crate::security::user_sid());
    let text: Vec<u16> =
        alloc::format!("\\Registry\\User\\{sid}").encode_utf16().chain([0]).collect();
    let bytes = text.len() * 2;
    let p = HeapAlloc(0, 0, bytes);
    if p.is_null() {
        return STATUS_NO_MEMORY;
    }
    // SAFETY: `p` holds `bytes` bytes; `out` is the program's
    // UNICODE_STRING (Length, MaximumLength, then the buffer at 8).
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr() as *const u8, p, bytes);
        (out as *mut u16).write_unaligned((bytes - 2) as u16);
        (out.add(2) as *mut u16).write_unaligned(bytes as u16);
        (out.add(8) as *mut u64).write_unaligned(p as u64);
    }
    STATUS_SUCCESS
}

/// `K32GetMappedFileNameW`: the device path of the image file that holds
/// `address` in this process (`\Device\HarddiskVolume1\...` for `C:`).
/// Memory that no image file backs is not a mapped file.
extern "win64" fn K32GetMappedFileNameW(
    process: u64,
    address: u64,
    buf: *mut u16,
    size: u32,
) -> u32 {
    use crate::process::{CURRENT_PROCESS, set_last_error};
    const ERROR_INVALID_HANDLE: u32 = 6;
    const ERROR_FILE_INVALID: u32 = 1006;
    const ERROR_INSUFFICIENT_BUFFER: u32 = 122;
    if process != CURRENT_PROCESS {
        set_last_error(ERROR_INVALID_HANDLE);
        return 0;
    }
    let Some(base) = crate::modules::image_at(address).map(|i| i.base) else {
        set_last_error(ERROR_FILE_INVALID);
        return 0;
    };
    let mut path = [0u16; 520];
    let n =
        super::kernel32::GetModuleFileNameW(base, path.as_mut_ptr(), path.len() as u32) as usize;
    let dos = String::from_utf16_lossy(&path[..n]);
    let Some(rest) = dos.get(2..).filter(|_| dos.as_bytes().get(1) == Some(&b':')) else {
        set_last_error(ERROR_FILE_INVALID);
        return 0;
    };
    let device: Vec<u16> =
        alloc::format!("{}{rest}", super::k32more::SYSTEM_VOLUME_DEVICE).encode_utf16().collect();
    if buf.is_null() || size == 0 {
        set_last_error(ERROR_INSUFFICIENT_BUFFER);
        return 0;
    }
    let count = device.len().min(size as usize - 1);
    // SAFETY: the program's buffer holds `size` characters.
    unsafe {
        core::ptr::copy_nonoverlapping(device.as_ptr(), buf, count);
        buf.add(count).write(0);
    }
    count as u32
}

extern "win64" fn ZwCreateKey(
    out: *mut u64,
    access: u32,
    attributes: *const u8,
    title: u32,
    class: *const u8,
    options: u32,
    disposition: *mut u32,
) -> NTSTATUS {
    NtCreateKey(out, access, attributes, title, class, options, disposition)
}

extern "win64" fn ZwOpenKey(out: *mut u64, access: u32, attributes: *const u8) -> NTSTATUS {
    NtOpenKey(out, access, attributes)
}

extern "win64" fn ZwOpenKeyEx(
    out: *mut u64,
    access: u32,
    attributes: *const u8,
    o: u32,
) -> NTSTATUS {
    NtOpenKeyEx(out, access, attributes, o)
}

extern "win64" fn ZwDeleteKey(key: u64) -> NTSTATUS {
    NtDeleteKey(key)
}

extern "win64" fn ZwQueryValueKey(
    key: u64,
    name: *const u8,
    class: u32,
    info: *mut u8,
    length: u32,
    result: *mut u32,
) -> NTSTATUS {
    NtQueryValueKey(key, name, class, info, length, result)
}

extern "win64" fn ZwSetValueKey(
    key: u64,
    name: *const u8,
    title: u32,
    kind: u32,
    data: *const u8,
    size: u32,
) -> NTSTATUS {
    NtSetValueKey(key, name, title, kind, data, size)
}

const STATUS_NOT_IMPLEMENTED: u32 = 0xC000_0002;

/// Suspending a whole process is not provided: crash reporters then
/// read the process while it runs (they log the failure and go on).
extern "win64" fn NtSuspendProcess(_process: u64) -> u32 {
    STATUS_NOT_IMPLEMENTED
}

extern "win64" fn NtResumeProcess(_process: u64) -> u32 {
    STATUS_NOT_IMPLEMENTED
}
