//! ADVAPI32.dll: the registry functions, from Microsoft's public
//! documentation of each one. The keys and values live in `registry`.
//!
//! Names are compared without regard to case. The ANSI ("A") functions
//! take names in the ANSI code page (UTF-8 here) and convert string data
//! (REG_SZ, REG_EXPAND_SZ, REG_MULTI_SZ) to and from the UTF-16 that the
//! registry stores, as Windows does.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::{cstr, exports, utf16_to_string, wstr};
use crate::files::{self, Object};
use crate::registry::{self, Hive, Key, REG_EXPAND_SZ, REG_MULTI_SZ, REG_SZ, Value};
use alloc::string::String;
use alloc::vec::Vec;

type LSTATUS = u32;
const SUCCESS: LSTATUS = 0;
const ERROR_INVALID_HANDLE: LSTATUS = 6;
const ERROR_INVALID_PARAMETER: LSTATUS = 87;
const ERROR_MORE_DATA: LSTATUS = 234;
const ERROR_NO_MORE_ITEMS: LSTATUS = 259;
const ERROR_UNSUPPORTED_TYPE: LSTATUS = 1630;

exports! {
    RegCloseKey, RegCreateKeyA, RegCreateKeyExA, RegCreateKeyExW, RegCreateKeyW,
    RegDeleteKeyA, RegDeleteKeyExA, RegDeleteKeyExW, RegDeleteKeyW, RegDeleteTreeA,
    RegDeleteTreeW, RegDeleteValueA, RegDeleteValueW, RegEnumKeyExA, RegEnumKeyExW,
    RegEnumValueA, RegEnumValueW, RegFlushKey, RegGetValueA, RegGetValueW, RegOpenKeyA,
    RegOpenKeyExA, RegOpenKeyExW, RegOpenKeyW, RegQueryInfoKeyA, RegQueryInfoKeyW,
    RegQueryValueExA, RegQueryValueExW, RegSetValueExA, RegSetValueExW,
}

/// An open key, behind a handle.
pub struct OpenKey {
    hive: Hive,
    path: Vec<String>,
}

const HKEY_CLASSES_ROOT: u64 = 0x8000_0000;
const HKEY_CURRENT_USER: u64 = 0x8000_0001;
const HKEY_LOCAL_MACHINE: u64 = 0x8000_0002;

/// Where a key handle points: a predefined key (the 32-bit values are
/// sign-extended in 64-bit programs) or an opened one.
fn key_of(hkey: u64) -> Result<(Hive, Vec<String>), LSTATUS> {
    match hkey & 0xffff_ffff {
        HKEY_CURRENT_USER => return Ok((Hive::CurrentUser, Vec::new())),
        HKEY_LOCAL_MACHINE => return Ok((Hive::LocalMachine, Vec::new())),
        HKEY_CLASSES_ROOT => {
            return Ok((Hive::LocalMachine, registry::split("SOFTWARE\\Classes")));
        }
        _ => {}
    }
    match files::get(hkey) {
        Some(Object::Key(k)) => Ok((k.hive, k.path.clone())),
        _ => Err(ERROR_INVALID_HANDLE),
    }
}

/// The key `subkey` below `hkey`.
fn below(hkey: u64, subkey: &Option<String>) -> Result<(Hive, Vec<String>), LSTATUS> {
    let (hive, mut path) = key_of(hkey)?;
    if let Some(s) = subkey {
        path.extend(registry::split(s));
    }
    Ok((hive, path))
}

fn text(p: *const u8, wide: bool) -> Option<String> {
    if p.is_null() {
        return None;
    }
    // SAFETY: a NUL-terminated string of the program.
    Some(unsafe {
        if wide {
            utf16_to_string(wstr(p as *const u16))
        } else {
            String::from_utf8_lossy(cstr(p)).into_owned()
        }
    })
}

fn store_u32(out: *mut u32, v: u32) {
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a DWORD.
        unsafe { out.write_unaligned(v) };
    }
}

fn read_u32(p: *const u32) -> u32 {
    // SAFETY: the program passed a pointer to a DWORD.
    unsafe { p.read_unaligned() }
}

fn is_string(kind: u32) -> bool {
    matches!(kind, REG_SZ | REG_EXPAND_SZ | REG_MULTI_SZ)
}

/// UTF-16 string data (as stored) to UTF-8 bytes, NULs kept.
fn to_ansi(data: &[u8]) -> Vec<u8> {
    let units: Vec<u16> = data.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
    let mut out = Vec::new();
    for c in core::char::decode_utf16(units) {
        let mut buf = [0u8; 4];
        out.extend_from_slice(
            c.unwrap_or(char::REPLACEMENT_CHARACTER).encode_utf8(&mut buf).as_bytes(),
        );
    }
    out
}

/// UTF-8 bytes from an "A" function to the UTF-16 that is stored.
fn from_ansi(data: &[u8]) -> Vec<u8> {
    String::from_utf8_lossy(data).encode_utf16().flat_map(u16::to_le_bytes).collect()
}

fn new_handle(hive: Hive, path: Vec<String>, out: *mut u64) {
    let h = files::insert(Object::Key(OpenKey { hive, path }));
    // SAFETY: the program passed a pointer to an HKEY.
    unsafe { out.write_unaligned(h) };
}

fn open(hkey: u64, subkey: *const u8, out: *mut u64, wide: bool) -> LSTATUS {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (hive, path) = match below(hkey, &text(subkey, wide)) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if registry::view(hive).find(&path).is_none() {
        return registry::NOT_FOUND;
    }
    new_handle(hive, path, out);
    SUCCESS
}

extern "win64" fn RegOpenKeyExA(
    hkey: u64,
    subkey: *const u8,
    _o: u32,
    _sam: u32,
    out: *mut u64,
) -> LSTATUS {
    open(hkey, subkey, out, false)
}

pub(super) extern "win64" fn RegOpenKeyExW(
    hkey: u64,
    subkey: *const u16,
    _o: u32,
    _sam: u32,
    out: *mut u64,
) -> LSTATUS {
    open(hkey, subkey as *const u8, out, true)
}

extern "win64" fn RegOpenKeyA(hkey: u64, subkey: *const u8, out: *mut u64) -> LSTATUS {
    open(hkey, subkey, out, false)
}

extern "win64" fn RegOpenKeyW(hkey: u64, subkey: *const u16, out: *mut u64) -> LSTATUS {
    open(hkey, subkey as *const u8, out, true)
}

fn create(
    hkey: u64,
    subkey: *const u8,
    out: *mut u64,
    disposition: *mut u32,
    wide: bool,
) -> LSTATUS {
    if out.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let (hive, path) = match below(hkey, &text(subkey, wide)) {
        Ok(k) => k,
        Err(e) => return e,
    };
    match registry::create(hive, &path) {
        Ok(existed) => {
            store_u32(disposition, if existed { 2 } else { 1 }); // REG_OPENED / REG_CREATED
            new_handle(hive, path, out);
            SUCCESS
        }
        Err(e) => e,
    }
}

extern "win64" fn RegCreateKeyExA(
    hkey: u64,
    subkey: *const u8,
    _reserved: u32,
    _class: u64,
    _options: u32,
    _sam: u32,
    _sa: u64,
    out: *mut u64,
    disposition: *mut u32,
) -> LSTATUS {
    create(hkey, subkey, out, disposition, false)
}

pub(super) extern "win64" fn RegCreateKeyExW(
    hkey: u64,
    subkey: *const u16,
    _reserved: u32,
    _class: u64,
    _options: u32,
    _sam: u32,
    _sa: u64,
    out: *mut u64,
    disposition: *mut u32,
) -> LSTATUS {
    create(hkey, subkey as *const u8, out, disposition, true)
}

extern "win64" fn RegCreateKeyA(hkey: u64, subkey: *const u8, out: *mut u64) -> LSTATUS {
    create(hkey, subkey, out, core::ptr::null_mut(), false)
}

extern "win64" fn RegCreateKeyW(hkey: u64, subkey: *const u16, out: *mut u64) -> LSTATUS {
    create(hkey, subkey as *const u8, out, core::ptr::null_mut(), true)
}

extern "win64" fn RegCloseKey(hkey: u64) -> LSTATUS {
    if hkey & 0xffff_ffff >= 0x8000_0000 && hkey & 0xffff_ffff <= 0x8000_0006 {
        return SUCCESS;
    }
    match files::get(hkey) {
        Some(Object::Key(_)) => {
            files::close(hkey);
            SUCCESS
        }
        _ => ERROR_INVALID_HANDLE,
    }
}

extern "win64" fn RegFlushKey(_hkey: u64) -> LSTATUS {
    SUCCESS
}

/// The data of a value as the caller gets it: string data converted for
/// "A" functions.
fn data_for(v: &Value, wide: bool) -> Vec<u8> {
    if !wide && is_string(v.kind) { to_ansi(&v.data) } else { v.data.clone() }
}

/// Copies `data` out with the usual size protocol: `size` in, needed size
/// out; ERROR_MORE_DATA when the buffer is too small.
fn copy_data(data: &[u8], out: *mut u8, size: *mut u32) -> LSTATUS {
    if size.is_null() {
        return if out.is_null() { SUCCESS } else { ERROR_INVALID_PARAMETER };
    }
    let room = read_u32(size) as usize;
    store_u32(size, data.len() as u32);
    if out.is_null() {
        return SUCCESS;
    }
    if room < data.len() {
        return ERROR_MORE_DATA;
    }
    // SAFETY: the program passed `room` writable bytes.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    SUCCESS
}

fn find_value(hkey: u64, subkey: Option<String>, name: Option<String>) -> Result<Value, LSTATUS> {
    let (hive, path) = below(hkey, &subkey)?;
    let view = registry::view(hive);
    let key = view.find(&path).ok_or(registry::NOT_FOUND)?;
    key.value(name.as_deref().unwrap_or("")).cloned().ok_or(registry::NOT_FOUND)
}

fn query(
    hkey: u64,
    name: *const u8,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
    wide: bool,
) -> LSTATUS {
    match find_value(hkey, None, text(name, wide)) {
        Ok(v) => {
            store_u32(kind, v.kind);
            copy_data(&data_for(&v, wide), data, size)
        }
        Err(e) => e,
    }
}

extern "win64" fn RegQueryValueExA(
    hkey: u64,
    name: *const u8,
    _reserved: u64,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    query(hkey, name, kind, data, size, false)
}

pub(super) extern "win64" fn RegQueryValueExW(
    hkey: u64,
    name: *const u16,
    _reserved: u64,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    query(hkey, name as *const u8, kind, data, size, true)
}

/// `RRF_RT_*` bits of `RegGetValue` by value type.
fn type_flag(kind: u32) -> u32 {
    match kind {
        0 => 0x1,
        REG_SZ => 0x2,
        REG_EXPAND_SZ => 0x4,
        registry::REG_BINARY => 0x8,
        registry::REG_DWORD => 0x10,
        REG_MULTI_SZ => 0x20,
        registry::REG_QWORD => 0x40,
        _ => 0,
    }
}

fn get_value(
    hkey: u64,
    subkey: *const u8,
    name: *const u8,
    flags: u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
    wide: bool,
) -> LSTATUS {
    let v = match find_value(hkey, text(subkey, wide), text(name, wide)) {
        Ok(v) => v,
        Err(e) => return e,
    };
    if type_flag(v.kind) & flags & 0xffff == 0 {
        return ERROR_UNSUPPORTED_TYPE;
    }
    store_u32(kind, v.kind);
    let mut bytes = data_for(&v, wide);
    // Strings come back terminated even if stored without the NUL.
    if is_string(v.kind) {
        let unit = if wide { 2 } else { 1 };
        if bytes.len() < unit || bytes[bytes.len() - unit..].iter().any(|&b| b != 0) {
            bytes.extend(core::iter::repeat_n(0, unit));
        }
    }
    copy_data(&bytes, data, size)
}

extern "win64" fn RegGetValueA(
    hkey: u64,
    subkey: *const u8,
    name: *const u8,
    flags: u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    get_value(hkey, subkey, name, flags, kind, data, size, false)
}

extern "win64" fn RegGetValueW(
    hkey: u64,
    subkey: *const u16,
    name: *const u16,
    flags: u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    get_value(hkey, subkey as *const u8, name as *const u8, flags, kind, data, size, true)
}

fn set(hkey: u64, name: *const u8, kind: u32, data: *const u8, size: u32, wide: bool) -> LSTATUS {
    let (hive, path) = match key_of(hkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if data.is_null() && size != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let bytes = if data.is_null() {
        Vec::new()
    } else {
        // SAFETY: the program passed `size` readable bytes.
        unsafe { core::slice::from_raw_parts(data, size as usize) }.to_vec()
    };
    let bytes = if !wide && is_string(kind) { from_ansi(&bytes) } else { bytes };
    let name = text(name, wide).unwrap_or_default();
    match registry::set_value(hive, &path, Value { name, kind, data: bytes }) {
        Ok(()) => SUCCESS,
        Err(e) => e,
    }
}

extern "win64" fn RegSetValueExA(
    hkey: u64,
    name: *const u8,
    _reserved: u32,
    kind: u32,
    data: *const u8,
    size: u32,
) -> LSTATUS {
    set(hkey, name, kind, data, size, false)
}

pub(super) extern "win64" fn RegSetValueExW(
    hkey: u64,
    name: *const u16,
    _reserved: u32,
    kind: u32,
    data: *const u8,
    size: u32,
) -> LSTATUS {
    set(hkey, name as *const u8, kind, data, size, true)
}

fn delete_value(hkey: u64, name: *const u8, wide: bool) -> LSTATUS {
    let (hive, path) = match key_of(hkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    match registry::delete_value(hive, &path, &text(name, wide).unwrap_or_default()) {
        Ok(()) => SUCCESS,
        Err(e) => e,
    }
}

extern "win64" fn RegDeleteValueA(hkey: u64, name: *const u8) -> LSTATUS {
    delete_value(hkey, name, false)
}

extern "win64" fn RegDeleteValueW(hkey: u64, name: *const u16) -> LSTATUS {
    delete_value(hkey, name as *const u8, true)
}

fn delete_key(hkey: u64, subkey: *const u8, tree: bool, wide: bool) -> LSTATUS {
    let subkey = text(subkey, wide);
    if !tree && subkey.as_deref().unwrap_or("").is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let (hive, path) = match below(hkey, &subkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    if tree && subkey.is_none() {
        // RegDeleteTree without a subkey empties the key itself.
        let r = registry::change(hive, &path, false, |k| {
            k.subkeys.clear();
            k.values.clear();
            Ok(())
        });
        return r.err().unwrap_or(SUCCESS);
    }
    registry::delete_key(hive, &path, tree).err().unwrap_or(SUCCESS)
}

/// `NtDeleteKey`: deletes the open key `hkey` itself, which must have no
/// subkeys.
pub(super) fn delete_open_key(hkey: u64) -> LSTATUS {
    match key_of(hkey) {
        Ok((hive, path)) => registry::delete_key(hive, &path, false).err().unwrap_or(SUCCESS),
        Err(e) => e,
    }
}

extern "win64" fn RegDeleteKeyA(hkey: u64, subkey: *const u8) -> LSTATUS {
    delete_key(hkey, subkey, false, false)
}

extern "win64" fn RegDeleteKeyW(hkey: u64, subkey: *const u16) -> LSTATUS {
    delete_key(hkey, subkey as *const u8, false, true)
}

extern "win64" fn RegDeleteKeyExA(hkey: u64, subkey: *const u8, _sam: u32, _r: u32) -> LSTATUS {
    delete_key(hkey, subkey, false, false)
}

extern "win64" fn RegDeleteKeyExW(hkey: u64, subkey: *const u16, _sam: u32, _r: u32) -> LSTATUS {
    delete_key(hkey, subkey as *const u8, false, true)
}

extern "win64" fn RegDeleteTreeA(hkey: u64, subkey: *const u8) -> LSTATUS {
    delete_key(hkey, subkey, true, false)
}

extern "win64" fn RegDeleteTreeW(hkey: u64, subkey: *const u16) -> LSTATUS {
    delete_key(hkey, subkey as *const u8, true, true)
}

/// The key behind a handle, as stored now.
fn current(hkey: u64) -> Result<Key, LSTATUS> {
    let (hive, path) = key_of(hkey)?;
    registry::view(hive).find(&path).cloned().ok_or(registry::NOT_FOUND)
}

/// Copies a name out with the character-count protocol: `count` in
/// (room, with the NUL), length without the NUL out.
fn copy_name(name: &str, out: *mut u8, count: *mut u32, wide: bool) -> LSTATUS {
    if out.is_null() || count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let room = read_u32(count) as usize;
    if wide {
        let units: Vec<u16> = name.encode_utf16().collect();
        if units.len() + 1 > room {
            return ERROR_MORE_DATA;
        }
        // SAFETY: the program passed room for `room` characters.
        unsafe {
            let out = out as *mut u16;
            core::ptr::copy_nonoverlapping(units.as_ptr(), out, units.len());
            out.add(units.len()).write(0);
        }
        store_u32(count, units.len() as u32);
    } else {
        let bytes = name.as_bytes();
        if bytes.len() + 1 > room {
            return ERROR_MORE_DATA;
        }
        // SAFETY: as above.
        unsafe {
            core::ptr::copy_nonoverlapping(bytes.as_ptr(), out, bytes.len());
            out.add(bytes.len()).write(0);
        }
        store_u32(count, bytes.len() as u32);
    }
    SUCCESS
}

fn enum_key(hkey: u64, index: u32, name: *mut u8, count: *mut u32, wide: bool) -> LSTATUS {
    let key = match current(hkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    match key.subkeys.get(index as usize) {
        Some(k) => copy_name(&k.name, name, count, wide),
        None => ERROR_NO_MORE_ITEMS,
    }
}

extern "win64" fn RegEnumKeyExA(
    hkey: u64,
    index: u32,
    name: *mut u8,
    count: *mut u32,
    _reserved: u64,
    _class: u64,
    _class_count: *mut u32,
    _time: u64,
) -> LSTATUS {
    enum_key(hkey, index, name, count, false)
}

extern "win64" fn RegEnumKeyExW(
    hkey: u64,
    index: u32,
    name: *mut u16,
    count: *mut u32,
    _reserved: u64,
    _class: u64,
    _class_count: *mut u32,
    _time: u64,
) -> LSTATUS {
    enum_key(hkey, index, name as *mut u8, count, true)
}

fn enum_value(
    hkey: u64,
    index: u32,
    name: *mut u8,
    count: *mut u32,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
    wide: bool,
) -> LSTATUS {
    let key = match current(hkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let Some(v) = key.values.get(index as usize) else { return ERROR_NO_MORE_ITEMS };
    let r = copy_name(&v.name, name, count, wide);
    if r != SUCCESS {
        return r;
    }
    store_u32(kind, v.kind);
    copy_data(&data_for(v, wide), data, size)
}

extern "win64" fn RegEnumValueA(
    hkey: u64,
    index: u32,
    name: *mut u8,
    count: *mut u32,
    _reserved: u64,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    enum_value(hkey, index, name, count, kind, data, size, false)
}

extern "win64" fn RegEnumValueW(
    hkey: u64,
    index: u32,
    name: *mut u16,
    count: *mut u32,
    _reserved: u64,
    kind: *mut u32,
    data: *mut u8,
    size: *mut u32,
) -> LSTATUS {
    enum_value(hkey, index, name as *mut u8, count, kind, data, size, true)
}

fn query_info(
    hkey: u64,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value: *mut u32,
    time: *mut u64,
    wide: bool,
) -> LSTATUS {
    let key = match current(hkey) {
        Ok(k) => k,
        Err(e) => return e,
    };
    let len = |s: &str| if wide { s.encode_utf16().count() } else { s.len() } as u32;
    store_u32(subkeys, key.subkeys.len() as u32);
    store_u32(max_subkey, key.subkeys.iter().map(|k| len(&k.name)).max().unwrap_or(0));
    store_u32(values, key.values.len() as u32);
    store_u32(max_value_name, key.values.iter().map(|v| len(&v.name)).max().unwrap_or(0));
    store_u32(
        max_value,
        key.values.iter().map(|v| data_for(v, wide).len() as u32).max().unwrap_or(0),
    );
    if !time.is_null() {
        // SAFETY: the program passed a pointer to a FILETIME.
        unsafe { time.write_unaligned(0) };
    }
    SUCCESS
}

extern "win64" fn RegQueryInfoKeyA(
    hkey: u64,
    _class: u64,
    class_count: *mut u32,
    _reserved: u64,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    max_class: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value: *mut u32,
    _security: *mut u32,
    time: *mut u64,
) -> LSTATUS {
    store_u32(class_count, 0);
    store_u32(max_class, 0);
    query_info(hkey, subkeys, max_subkey, values, max_value_name, max_value, time, false)
}

extern "win64" fn RegQueryInfoKeyW(
    hkey: u64,
    _class: u64,
    class_count: *mut u32,
    _reserved: u64,
    subkeys: *mut u32,
    max_subkey: *mut u32,
    max_class: *mut u32,
    values: *mut u32,
    max_value_name: *mut u32,
    max_value: *mut u32,
    _security: *mut u32,
    time: *mut u64,
) -> LSTATUS {
    store_u32(class_count, 0);
    store_u32(max_class, 0);
    query_info(hkey, subkeys, max_subkey, values, max_value_name, max_value, time, true)
}
