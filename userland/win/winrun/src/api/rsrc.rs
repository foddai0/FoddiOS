//! KERNEL32.dll's resource functions, from Microsoft's public
//! documentation: `FindResource`, `LoadResource`, `LockResource`,
//! `SizeofResource`. Resources are read from the mapped image
//! (`resources`); an `HRSRC` is the address of the resource's data entry
//! and an `HGLOBAL` the address of its bytes, which never move.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::resources::{self, Id};

exports! {
    FindResourceA, FindResourceExA, FindResourceExW, FindResourceW, FreeResource, LoadResource,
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
