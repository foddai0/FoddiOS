//! KERNEL32.dll, file mappings: `CreateFileMapping`, `OpenFileMapping`,
//! `MapViewOfFile` and friends, over `mapping.rs`. Written from
//! Microsoft's documentation of memory-mapped files.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::fileapi::{a, w};
use super::kernel32::fail;
use super::{error, exports};
use crate::files::{self, Object, werr};
use crate::mapping::{self, Access};
use crate::process::set_last_error;
use alloc::string::String;
use alloc::sync::Arc;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;
const INVALID_HANDLE_VALUE: u64 = u64::MAX;
const ERROR_FILE_INVALID: u32 = 1006;
const ERROR_INVALID_ADDRESS: u32 = 487;

const PAGE_READONLY: u32 = 0x02;
const PAGE_READWRITE: u32 = 0x04;
const PAGE_WRITECOPY: u32 = 0x08;
const PAGE_EXECUTE_READ: u32 = 0x20;
const PAGE_EXECUTE_READWRITE: u32 = 0x40;
const PAGE_EXECUTE_WRITECOPY: u32 = 0x80;

const FILE_MAP_COPY: u32 = 0x01;
const FILE_MAP_WRITE: u32 = 0x02;
const FILE_MAP_EXECUTE: u32 = 0x20;

exports! {
    CreateFileMappingA, CreateFileMappingW, FlushViewOfFile, MapViewOfFile, MapViewOfFileEx,
    OpenFileMappingA, OpenFileMappingW, UnmapViewOfFile,
}

fn name_of(name: Option<String>) -> Option<String> {
    name.filter(|n| !n.is_empty()).map(|n| {
        // "Local\" and "Global\" name the same objects inside one process.
        let n = n.strip_prefix("Local\\").or_else(|| n.strip_prefix("Global\\")).unwrap_or(&n);
        n.into()
    })
}

fn create(file: u64, protect: u32, high: u32, low: u32, name: Option<String>) -> u64 {
    let name = name_of(name);
    if let Some(n) = &name
        && let Some(m) = mapping::find(n)
    {
        // An existing mapping of that name: a new handle to it.
        let h = files::insert(Object::Mapping(m));
        set_last_error(werr::ALREADY_EXISTS);
        return h;
    }
    let (access, executable) = match protect & 0xff {
        PAGE_READONLY => (Access::Read, false),
        PAGE_READWRITE => (Access::Write, false),
        PAGE_WRITECOPY => (Access::Copy, false),
        PAGE_EXECUTE_READ => (Access::Read, true),
        PAGE_EXECUTE_READWRITE => (Access::Write, true),
        PAGE_EXECUTE_WRITECOPY => (Access::Copy, true),
        _ => return fail(error::INVALID_PARAMETER, 0),
    };
    let mut size = ((high as u64) << 32) | low as u64;
    let path = if file == INVALID_HANDLE_VALUE || file == 0 {
        // Backed by the paging file: the size must be given.
        if size == 0 {
            return fail(error::INVALID_PARAMETER, 0);
        }
        None
    } else {
        let Some(f) = files::file(file) else { return fail(werr::INVALID_HANDLE, 0) };
        if !f.can_read || (access == Access::Write && !f.can_write) {
            return fail(werr::ACCESS_DENIED, 0);
        }
        if size == 0 {
            if f.info.size == 0 {
                return fail(ERROR_FILE_INVALID, 0);
            }
            size = f.info.size;
        } else if size > f.info.size {
            // The file grows to the mapping's size, which needs writing.
            if access != Access::Write {
                return fail(werr::ACCESS_DENIED, 0);
            }
            let pos = f.pos;
            f.pos = size;
            let r = f.set_end();
            f.pos = pos;
            if let Err(e) = r {
                return fail(e, 0);
            }
        }
        Some(f.path.clone())
    };
    match mapping::create(path, size, access, executable, name) {
        Ok(m) => {
            set_last_error(0);
            files::insert(Object::Mapping(m))
        }
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn CreateFileMappingA(
    file: u64,
    _sec: u64,
    protect: u32,
    high: u32,
    low: u32,
    name: *const u8,
) -> u64 {
    create(file, protect, high, low, (!name.is_null()).then(|| a(name)))
}

extern "win64" fn CreateFileMappingW(
    file: u64,
    _sec: u64,
    protect: u32,
    high: u32,
    low: u32,
    name: *const u16,
) -> u64 {
    create(file, protect, high, low, (!name.is_null()).then(|| w(name)))
}

fn open(name: Option<String>) -> u64 {
    let Some(name) = name_of(name) else { return fail(error::INVALID_PARAMETER, 0) };
    match mapping::find(&name) {
        Some(m) => files::insert(Object::Mapping(m)),
        None => fail(werr::FILE_NOT_FOUND, 0),
    }
}

extern "win64" fn OpenFileMappingA(_access: u32, _inherit: BOOL, name: *const u8) -> u64 {
    open((!name.is_null()).then(|| a(name)))
}

extern "win64" fn OpenFileMappingW(_access: u32, _inherit: BOOL, name: *const u16) -> u64 {
    open((!name.is_null()).then(|| w(name)))
}

fn mapping_of(handle: u64) -> Option<Arc<mapping::Mapping>> {
    match files::get(handle)? {
        Object::Mapping(m) => Some(m.clone()),
        _ => None,
    }
}

extern "win64" fn MapViewOfFile(handle: u64, access: u32, high: u32, low: u32, len: usize) -> u64 {
    MapViewOfFileEx(handle, access, high, low, len, 0)
}

extern "win64" fn MapViewOfFileEx(
    handle: u64,
    access: u32,
    high: u32,
    low: u32,
    len: usize,
    at: u64,
) -> u64 {
    let Some(m) = mapping_of(handle) else { return fail(werr::INVALID_HANDLE, 0) };
    if at != 0 {
        // Views go where winrun puts them.
        return fail(ERROR_INVALID_ADDRESS, 0);
    }
    if access & FILE_MAP_EXECUTE != 0 && !m.executable {
        return fail(werr::ACCESS_DENIED, 0);
    }
    let copy = access & FILE_MAP_COPY != 0 && access & FILE_MAP_WRITE == 0;
    let write = access & FILE_MAP_WRITE != 0 || copy;
    let offset = ((high as u64) << 32) | low as u64;
    match mapping::map_view(&m, offset, len as u64, write, copy) {
        Ok(addr) => addr,
        Err(e) => fail(e, 0),
    }
}

extern "win64" fn UnmapViewOfFile(addr: u64) -> BOOL {
    if mapping::unmap_view(addr) { TRUE } else { fail(ERROR_INVALID_ADDRESS, FALSE) }
}

extern "win64" fn FlushViewOfFile(addr: u64, len: usize) -> BOOL {
    if mapping::flush_view(addr, len as u64) { TRUE } else { fail(ERROR_INVALID_ADDRESS, FALSE) }
}
