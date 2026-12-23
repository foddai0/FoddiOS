//! USER32.dll: window stations and desktops, from Microsoft's public
//! documentation of each function (ADR-0131).
//!
//! There is one window station, `WinSta0`, with the desktop `Default`
//! that FoddiOS shows. Programs can make and open others by name, set
//! them for a thread or process and ask about them; windows still all
//! appear on the one screen (a sandbox's hidden desktop is not hidden).
//! A child started with `STARTUPINFO.lpDesktop` reports that desktop as
//! its own.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::error;
use super::exports;
use super::kernel32::{fail, store};
use super::{utf16_to_string, wstr};
use crate::files::{self, Object};
use crate::process::set_last_error;
use crate::sync::{Kind, Waitable};
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    CloseDesktop, CloseWindowStation, CreateDesktopW, CreateWindowStationW,
    GetProcessWindowStation, GetThreadDesktop, GetUserObjectInformationW, OpenDesktopW,
    OpenInputDesktop, OpenWindowStationW, SetProcessWindowStation, SetThreadDesktop,
    SwitchDesktop,
}

pub const STATION: &str = "WinSta0";
pub const DESKTOP: &str = "Default";

/// The names winrun knows: window stations, and desktops as
/// "station\desktop".
struct Names(UnsafeCell<Vec<String>>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Names {}

static NAMES: Names = Names(UnsafeCell::new(Vec::new()));

fn names() -> &'static mut Vec<String> {
    // SAFETY: under the winrun lock; no reference is kept.
    unsafe { &mut *NAMES.0.get() }
}

/// This process's station and desktop handles, once asked for, and the
/// desktop the parent gave (`lpDesktop`).
struct Current(UnsafeCell<(u64, u64, Option<String>)>);

// SAFETY: only used under the winrun lock.
unsafe impl Sync for Current {}

static CURRENT: Current = Current(UnsafeCell::new((0, 0, None)));

fn current() -> &'static mut (u64, u64, Option<String>) {
    // SAFETY: under the winrun lock (or at start-up); no reference is kept.
    unsafe { &mut *CURRENT.0.get() }
}

/// The desktop the parent asked for, as "station\desktop" or "desktop".
pub fn start_on(desktop: &str) {
    current().2 = Some(desktop.into());
}

fn known(name: &str) -> bool {
    name.eq_ignore_ascii_case(STATION)
        || name.eq_ignore_ascii_case(&alloc::format!("{STATION}\\{DESKTOP}"))
        || names().iter().any(|n| n.eq_ignore_ascii_case(name))
}

fn object(name: String, desktop: bool) -> u64 {
    files::insert(Object::Waitable(Arc::new(Waitable::new(Kind::Station { name, desktop }))))
}

fn station_of(handle: u64) -> Option<(String, bool)> {
    match files::get(handle)? {
        Object::Waitable(w) => match w.kind() {
            Kind::Station { name, desktop } => Some((name.clone(), *desktop)),
            _ => None,
        },
        _ => None,
    }
}

/// A desktop's full name, in the process's window station.
fn full(name: &str) -> String {
    if name.contains('\\') { name.into() } else { alloc::format!("{STATION}\\{name}") }
}

fn wide_name(p: *const u16) -> String {
    // SAFETY: the program's string or null.
    utf16_to_string(unsafe { wstr(p) })
}

extern "win64" fn CreateWindowStationW(
    name: *const u16,
    _flags: u32,
    _access: u32,
    _sa: *const u8,
) -> u64 {
    let n = wide_name(name);
    let n = if n.is_empty() {
        alloc::format!("Service-0x0-{:x}$", crate::security::new_id())
    } else {
        n
    };
    if !known(&n) {
        names().push(n.clone());
    }
    set_last_error(0);
    object(n, false)
}

extern "win64" fn OpenWindowStationW(name: *const u16, _inherit: BOOL, _access: u32) -> u64 {
    let n = wide_name(name);
    if !known(&n) {
        return fail(error::FILE_NOT_FOUND, 0);
    }
    object(n, false)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateDesktopW(
    name: *const u16,
    _device: *const u16,
    _mode: *const u8,
    _flags: u32,
    _access: u32,
    _sa: *const u8,
) -> u64 {
    let n = wide_name(name);
    if n.is_empty() {
        return fail(error::INVALID_PARAMETER, 0);
    }
    let n = full(&n);
    if !known(&n) {
        names().push(n.clone());
    }
    set_last_error(0);
    object(n, true)
}

extern "win64" fn OpenDesktopW(name: *const u16, _flags: u32, _inherit: BOOL, _access: u32) -> u64 {
    let n = full(&wide_name(name));
    if !known(&n) {
        return fail(error::FILE_NOT_FOUND, 0);
    }
    object(n, true)
}

extern "win64" fn OpenInputDesktop(_flags: u32, _inherit: BOOL, _access: u32) -> u64 {
    object(full(DESKTOP), true)
}

extern "win64" fn CloseDesktop(handle: u64) -> BOOL {
    if station_of(handle).is_some_and(|s| s.1) && handle != current().1 {
        files::close(handle);
    }
    TRUE
}

extern "win64" fn CloseWindowStation(handle: u64) -> BOOL {
    if station_of(handle).is_some_and(|s| !s.1) && handle != current().0 {
        files::close(handle);
    }
    TRUE
}

/// The handles stay valid for the process; closing them does nothing.
extern "win64" fn GetProcessWindowStation() -> u64 {
    let c = current();
    if c.0 == 0 {
        let station =
            c.2.as_deref()
                .and_then(|d| d.split_once('\\'))
                .map_or(STATION.into(), |(s, _)| s.into());
        c.0 = object(station, false);
    }
    c.0
}

extern "win64" fn GetThreadDesktop(_thread: u32) -> u64 {
    let c = current();
    if c.1 == 0 {
        let name = c.2.as_deref().map_or_else(|| full(DESKTOP), full);
        c.1 = object(name, true);
    }
    c.1
}

extern "win64" fn SetProcessWindowStation(handle: u64) -> BOOL {
    if station_of(handle).is_none_or(|s| s.1) {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    current().0 = handle;
    TRUE
}

extern "win64" fn SetThreadDesktop(handle: u64) -> BOOL {
    if station_of(handle).is_none_or(|s| !s.1) {
        return fail(error::INVALID_HANDLE, FALSE);
    }
    current().1 = handle;
    TRUE
}

/// Only the desktop FoddiOS shows can take the input.
extern "win64" fn SwitchDesktop(handle: u64) -> BOOL {
    match station_of(handle) {
        Some((n, true)) if n.eq_ignore_ascii_case(&full(DESKTOP)) => TRUE,
        Some(_) => fail(error::ACCESS_DENIED, FALSE),
        None => fail(error::INVALID_HANDLE, FALSE),
    }
}

/// `UOI_*`.
const UOI_FLAGS: u32 = 1;
const UOI_NAME: u32 = 2;
const UOI_TYPE: u32 = 3;
const UOI_USER_SID: u32 = 4;
const UOI_HEAPSIZE: u32 = 5;
const UOI_IO: u32 = 6;

extern "win64" fn GetUserObjectInformationW(
    handle: u64,
    index: u32,
    out: *mut u8,
    len: u32,
    needed: *mut u32,
) -> BOOL {
    let Some((name, desktop)) = station_of(handle) else {
        return fail(error::INVALID_HANDLE, FALSE);
    };
    let visible = name.eq_ignore_ascii_case(STATION) || name.eq_ignore_ascii_case(&full(DESKTOP));
    let mut data: Vec<u8> = Vec::new();
    let text = |s: &str, data: &mut Vec<u8>| {
        for u in s.encode_utf16().chain(Some(0)) {
            data.extend_from_slice(&u.to_le_bytes());
        }
    };
    match index {
        UOI_FLAGS => {
            data.extend_from_slice(&0u32.to_le_bytes());
            data.extend_from_slice(&0u32.to_le_bytes());
            // WSF_VISIBLE for the station FoddiOS shows; DF_ALLOWOTHERACCOUNTHOOK otherwise none.
            data.extend_from_slice(&((!desktop && visible) as u32).to_le_bytes());
        }
        UOI_NAME => text(name.rsplit('\\').next().unwrap_or(&name), &mut data),
        UOI_TYPE => text(if desktop { "Desktop" } else { "WindowStation" }, &mut data),
        UOI_USER_SID => {}
        UOI_HEAPSIZE => data.extend_from_slice(&(if desktop { 20480u32 } else { 0 }).to_le_bytes()),
        UOI_IO => data.extend_from_slice(&((desktop && visible) as u32).to_le_bytes()),
        _ => return fail(error::INVALID_PARAMETER, FALSE),
    }
    store(needed, data.len() as u32);
    if data.is_empty() {
        return TRUE;
    }
    if out.is_null() || (len as usize) < data.len() {
        return fail(error::INSUFFICIENT_BUFFER, FALSE);
    }
    // SAFETY: room for `data.len()` bytes, checked.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), out, data.len()) };
    TRUE
}
