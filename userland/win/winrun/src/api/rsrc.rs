//! KERNEL32.dll's resource functions, from Microsoft's public
//! documentation: `FindResource`, `LoadResource`, `LockResource`,
//! `SizeofResource`. Resources are read from the mapped image
//! (`resources`); an `HRSRC` is the address of the resource's data entry
//! and an `HGLOBAL` the address of its bytes, which never move.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::resources::{self, Id};

exports! {
    EnumResourceNamesW, FindResourceA, FindResourceExA, FindResourceExW, FindResourceW, FreeResource, LoadResource,
    LockResource, SizeofResource,
}

type BOOL = i32;

fn find(module: u64, kind: u64, name: u64, lang: Option<u16>, unicode: bool) -> u64 {
    let r =
        resources::find(module, &Id::from_arg(kind, unicode), &Id::from_arg(name, unicode), lang);
    if r.is_none() {
        crate::process::set_last_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
    }
    r.unwrap_or(0)
}

extern "win64" fn FindResourceA(module: u64, name: u64, kind: u64) -> u64 {
    find(module, kind, name, None, false)
}

pub(super) extern "win64" fn FindResourceW(module: u64, name: u64, kind: u64) -> u64 {
    find(module, kind, name, None, true)
}

extern "win64" fn FindResourceExA(module: u64, kind: u64, name: u64, lang: u16) -> u64 {
    find(module, kind, name, Some(lang), false)
}

extern "win64" fn FindResourceExW(module: u64, kind: u64, name: u64, lang: u16) -> u64 {
    find(module, kind, name, Some(lang), true)
}

pub(super) extern "win64" fn LoadResource(module: u64, hrsrc: u64) -> u64 {
    if hrsrc == 0 {
        return 0;
    }
    resources::data(hrsrc, module).map_or(0, |(at, _)| at)
}

extern "win64" fn LockResource(data: u64) -> u64 {
    data
}

pub(super) extern "win64" fn SizeofResource(module: u64, hrsrc: u64) -> u32 {
    if hrsrc == 0 {
        return 0;
    }
    resources::data(hrsrc, module).map_or(0, |(_, size)| size)
}

extern "win64" fn FreeResource(_data: u64) -> BOOL {
    0
}

/// `EnumResourceNamesW`: calls `callback(module, type, name, param)` for
/// each resource of the type, until it returns FALSE. A string name is
/// passed as a NUL-terminated copy, a number as `MAKEINTRESOURCE`.
extern "win64" fn EnumResourceNamesW(module: u64, kind: u64, callback: u64, param: u64) -> BOOL {
    const ERROR_RESOURCE_DATA_NOT_FOUND: u32 = 1812;
    const ERROR_RESOURCE_TYPE_NOT_FOUND: u32 = 1813;
    let Some(base) = resources::module_base(module) else {
        crate::process::set_last_error(ERROR_RESOURCE_DATA_NOT_FOUND);
        return 0;
    };
    let Some(names) = resources::names(base, &Id::from_arg(kind, true)) else {
        crate::process::set_last_error(ERROR_RESOURCE_TYPE_NOT_FOUND);
        return 0;
    };
    if callback == 0 {
        crate::process::set_last_error(87);
        return 0;
    }
    // SAFETY: the program's ENUMRESNAMEPROCW.
    let f: extern "win64" fn(u64, u64, u64, u64) -> BOOL =
        unsafe { core::mem::transmute(callback) };
    for name in names {
        let text: alloc::vec::Vec<u16>;
        let arg = match name {
            Ok(n) => n as u64,
            Err(units) => {
                text = units.into_iter().chain([0]).collect();
                text.as_ptr() as u64
            }
        };
        if crate::threads::call_out(|| f(module, kind, arg, param)) == 0 {
            break;
        }
    }
    1
}
