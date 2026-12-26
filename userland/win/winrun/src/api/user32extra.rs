//! USER32.dll: functions large programs (Chromium's content_shell first,
//! ADR-0133) call that the rest of winrun's USER32 does not have, from
//! Microsoft's public documentation of each.
//!
//! What FoddiOS has no counterpart for is said honestly: hooks and event
//! hooks are registered but never called (winrun does not deliver other
//! programs' input or events to a program), raw input, hot keys, layered
//! and shaped windows are refused, and notifications of power changes,
//! suspend and devices are registered but never come (FoddiOS does not
//! send them to Windows programs yet).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::kernel32::fail;
use crate::user;
use core::sync::atomic::{AtomicU64, Ordering};

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const ERROR_INVALID_WINDOW_HANDLE: u32 = 1400;
const ERROR_INVALID_PARAMETER: u32 = 87;
const ERROR_NOT_SUPPORTED: u32 = 50;
const ERROR_CALL_NOT_IMPLEMENTED: u32 = 120;

exports! {
    CharToOemBuffW, CharToOemW, OemToCharBuffW, OemToCharW,
    AddClipboardFormatListener, AllowSetForegroundWindow, CallNextHookEx, ClipCursor,
    CloseTouchInputHandle, DefRawInputProc, DisplayConfigGetDeviceInfo, DrawEdge, DrawFocusRect,
    DrawFrameControl, EnumDisplayDevicesA, EnumDisplayDevicesW, EnumDisplaySettingsA,
    EnumDisplaySettingsExW, EnumDisplaySettingsW, EnumThreadWindows, FindWindowExA, FindWindowExW,
    GetAutoRotationState, GetCaretBlinkTime, GetClipboardFormatNameW, GetDisplayConfigBufferSizes,
    GetGuiResources, GetLastInputInfo, GetLayeredWindowAttributes, GetMessageExtraInfo,
    GetPointerDevices, GetPointerPenInfo, GetPointerType, GetRawInputData,
    GetRawInputDeviceInfoW, GetRawInputDeviceList, GetWindowDisplayAffinity, GetWindowRgn,
    GetWindowRgnBox, InvertRect, NotifyWinEvent, PrintWindow, QueryDisplayConfig,
    RegisterDeviceNotificationW, RegisterHotKey, RegisterPowerSettingNotification,
    RegisterRawInputDevices, RegisterSuspendResumeNotification, RemoveClipboardFormatListener,
    SendMessageTimeoutA, SendMessageTimeoutW, SetCursorPos, SetMenuDefaultItem, SetParent,
    SetWinEventHook, SetWindowDisplayAffinity, SetWindowRgn, SetWindowsHookExA,
    SetWindowsHookExW, UnhookWinEvent, UnhookWindowsHookEx, UnregisterDeviceNotification,
    UnregisterHotKey, UnregisterPowerSettingNotification, UnregisterSuspendResumeNotification,
    UpdateLayeredWindow, WindowFromDC,
}

fn wr16(p: u64, at: u64, v: u16) {
    // SAFETY: callers pass the program's structure, large enough for `at`.
    unsafe { ((p + at) as *mut u16).write_unaligned(v) }
}

fn wr32(p: u64, at: u64, v: u32) {
    // SAFETY: as in `wr16`.
    unsafe { ((p + at) as *mut u32).write_unaligned(v) }
}

fn rd32(p: u64, at: u64) -> u32 {
    // SAFETY: as in `wr16`.
    unsafe { ((p + at) as *const u32).read_unaligned() }
}

fn put<T>(out: *mut T, v: T) {
    if !out.is_null() {
        // SAFETY: the program passed room for the value.
        unsafe { out.write_unaligned(v) };
    }
}

/// Handles of registrations that never fire (hooks, notifications): never 0.
static NEXT: AtomicU64 = AtomicU64::new(0x4F00_0001);

fn registration() -> u64 {
    NEXT.fetch_add(1, Ordering::Relaxed)
}

// ---- Hooks and events ---------------------------------------------------------

extern "win64" fn SetWindowsHookExW(_id: i32, proc_: u64, _module: u64, _thread: u32) -> u64 {
    if proc_ == 0 {
        return fail(ERROR_INVALID_PARAMETER, 0);
    }
    registration()
}

extern "win64" fn SetWindowsHookExA(id: i32, proc_: u64, module: u64, thread: u32) -> u64 {
    SetWindowsHookExW(id, proc_, module, thread)
}

extern "win64" fn UnhookWindowsHookEx(_hook: u64) -> BOOL {
    TRUE
}

extern "win64" fn CallNextHookEx(_hook: u64, _code: i32, _wparam: u64, _lparam: u64) -> i64 {
    0
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn SetWinEventHook(
    _min: u32,
    _max: u32,
    _module: u64,
    proc_: u64,
    _process: u32,
    _thread: u32,
    _flags: u32,
) -> u64 {
    if proc_ == 0 {
        return 0;
    }
    registration()
}

extern "win64" fn UnhookWinEvent(_hook: u64) -> BOOL {
    TRUE
}

/// Nobody listens for accessibility events yet.
extern "win64" fn NotifyWinEvent(_event: u32, _window: u64, _object: i32, _child: i32) {}

// ---- Notifications ------------------------------------------------------------

extern "win64" fn RegisterDeviceNotificationW(_recipient: u64, _filter: u64, _flags: u32) -> u64 {
    registration()
}

extern "win64" fn UnregisterDeviceNotification(_handle: u64) -> BOOL {
    TRUE
}

extern "win64" fn RegisterPowerSettingNotification(
    _recipient: u64,
    _guid: u64,
    _flags: u32,
) -> u64 {
    registration()
}

extern "win64" fn UnregisterPowerSettingNotification(_handle: u64) -> BOOL {
    TRUE
}

extern "win64" fn RegisterSuspendResumeNotification(_recipient: u64, _flags: u32) -> u64 {
    registration()
}

extern "win64" fn UnregisterSuspendResumeNotification(_handle: u64) -> BOOL {
    TRUE
}

extern "win64" fn AddClipboardFormatListener(h: u64) -> BOOL {
    if !user::is_window(h) {
        return fail(ERROR_INVALID_WINDOW_HANDLE, FALSE);
    }
    TRUE
}

extern "win64" fn RemoveClipboardFormatListener(_h: u64) -> BOOL {
    TRUE
}

// ---- Input ------------------------------------------------------------------------

extern "win64" fn AllowSetForegroundWindow(_process: u32) -> BOOL {
    TRUE
}

/// The pointer is never confined.
extern "win64" fn ClipCursor(_rect: u64) -> BOOL {
    TRUE
}

/// Moving the pointer is the user's: refused.
extern "win64" fn SetCursorPos(_x: i32, _y: i32) -> BOOL {
    fail(ERROR_NOT_SUPPORTED, FALSE)
}

extern "win64" fn RegisterHotKey(_h: u64, _id: i32, _modifiers: u32, _key: u32) -> BOOL {
    fail(ERROR_NOT_SUPPORTED, FALSE)
}

extern "win64" fn UnregisterHotKey(_h: u64, _id: i32) -> BOOL {
    fail(ERROR_INVALID_PARAMETER, FALSE)
}

extern "win64" fn GetLastInputInfo(info: u64) -> BOOL {
    if info == 0 || rd32(info, 0) < 8 {
        return fail(ERROR_INVALID_PARAMETER, FALSE);
    }
    // Input times are not kept: the last input is now (the user counts
    // as present).
    wr32(info, 4, user::now() as u32);
    TRUE
}

extern "win64" fn GetMessageExtraInfo() -> i64 {
    0
}

extern "win64" fn GetCaretBlinkTime() -> u32 {
    530
}

extern "win64" fn CloseTouchInputHandle(_handle: u64) -> BOOL {
    TRUE
}

/// No pointer devices (pens, touch screens).
extern "win64" fn GetPointerDevices(count: *mut u32, _devices: u64) -> BOOL {
    put(count, 0);
    TRUE
}

extern "win64" fn GetPointerType(_id: u32, _kind: *mut u32) -> BOOL {
    fail(ERROR_INVALID_PARAMETER, FALSE)
}

extern "win64" fn GetPointerPenInfo(_id: u32, _info: u64) -> BOOL {
    fail(ERROR_INVALID_PARAMETER, FALSE)
}

// Raw input: no devices are offered, so no WM_INPUT comes.
extern "win64" fn RegisterRawInputDevices(_devices: u64, _count: u32, _size: u32) -> BOOL {
    fail(ERROR_NOT_SUPPORTED, FALSE)
}

extern "win64" fn GetRawInputDeviceList(_list: u64, count: *mut u32, _size: u32) -> u32 {
    put(count, 0);
    0
}

extern "win64" fn GetRawInputData(
    _input: u64,
    _command: u32,
    _data: u64,
    _size: *mut u32,
    _header: u32,
) -> u32 {
    fail(ERROR_INVALID_PARAMETER, u32::MAX)
}

extern "win64" fn GetRawInputDeviceInfoW(
    _device: u64,
    _command: u32,
    _data: u64,
    _size: *mut u32,
) -> u32 {
    fail(ERROR_INVALID_PARAMETER, u32::MAX)
}

extern "win64" fn DefRawInputProc(_inputs: u64, _count: i32, _header: u32) -> i64 {
    0
}

// ---- Windows ----------------------------------------------------------------------

extern "win64" fn SetParent(child: u64, parent: u64) -> u64 {
    if parent != 0 && !user::is_window(parent) {
        return fail(ERROR_INVALID_WINDOW_HANDLE, 0);
    }
    let Some(w) = user::window(child) else { return fail(ERROR_INVALID_WINDOW_HANDLE, 0) };
    let old = w.parent;
    w.parent = parent;
    if old == 0 { super::user32::DESKTOP } else { old }
}

extern "win64" fn EnumThreadWindows(thread: u32, f: u64, param: u64) -> BOOL {
    if f == 0 {
        return FALSE;
    }
    // SAFETY: the program passes a WNDENUMPROC.
    let f: extern "win64" fn(u64, u64) -> BOOL = unsafe { core::mem::transmute(f) };
    let list: alloc::vec::Vec<u64> = user::all()
        .into_iter()
        .filter(|&h| user::window(h).is_some_and(|w| w.parent == 0 && w.thread == thread))
        .collect();
    for h in list {
        if crate::threads::call_out(|| f(h, param)) == 0 {
            return FALSE;
        }
    }
    TRUE
}

fn find_window_ex(parent: u64, after: u64, class: u64, title: u64, unicode: bool) -> u64 {
    let parent = if parent == super::user32::DESKTOP { 0 } else { parent };
    // A class name, or an atom (below 64 Ki).
    let class = (class != 0).then(|| {
        if class < 0x1_0000 { Err(class as u16) } else { Ok(user::read_text(class, unicode)) }
    });
    let title = (title != 0).then(|| user::read_text(title, unicode));
    let mut list: alloc::vec::Vec<u64> = if parent == 0 {
        user::all()
            .into_iter()
            .filter(|&h| user::window(h).is_some_and(|w| w.parent == 0))
            .collect()
    } else {
        user::children(parent)
    };
    if after != 0 {
        match list.iter().position(|&h| h == after) {
            Some(i) => drop(list.drain(..=i)),
            None => return 0,
        }
    }
    list.into_iter()
        .find(|&h| {
            let Some(w) = user::window(h) else { return false };
            let class_ok = match &class {
                None => true,
                Some(Ok(c)) => user::find_class(c) == Some(w.class),
                Some(Err(atom)) => user::class(w.class).is_some_and(|k| k.atom == *atom),
            };
            class_ok && title.as_ref().is_none_or(|t| *t == w.text)
        })
        .unwrap_or(0)
}

extern "win64" fn FindWindowExW(parent: u64, after: u64, class: u64, title: u64) -> u64 {
    find_window_ex(parent, after, class, title, true)
}

extern "win64" fn FindWindowExA(parent: u64, after: u64, class: u64, title: u64) -> u64 {
    find_window_ex(parent, after, class, title, false)
}

#[allow(clippy::too_many_arguments)]
fn send_timeout(
    h: u64,
    msg: u32,
    wparam: u64,
    lparam: u64,
    result: *mut u64,
    unicode: bool,
) -> i64 {
    if !user::is_window(h) {
        return fail(ERROR_INVALID_WINDOW_HANDLE, 0);
    }
    let r = user::send(h, msg, wparam, lparam, unicode);
    put(result, r as u64);
    1
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn SendMessageTimeoutW(
    h: u64,
    msg: u32,
    wparam: u64,
    lparam: u64,
    _flags: u32,
    _timeout: u32,
    result: *mut u64,
) -> i64 {
    send_timeout(h, msg, wparam, lparam, result, true)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn SendMessageTimeoutA(
    h: u64,
    msg: u32,
    wparam: u64,
    lparam: u64,
    _flags: u32,
    _timeout: u32,
    result: *mut u64,
) -> i64 {
    send_timeout(h, msg, wparam, lparam, result, false)
}

extern "win64" fn SetMenuDefaultItem(_menu: u64, _item: u32, _by_position: u32) -> BOOL {
    TRUE
}

// Windows are rectangles and opaque in winrun.
extern "win64" fn GetWindowRgn(_h: u64, _region: u64) -> i32 {
    0 // ERROR: no region
}

extern "win64" fn GetWindowRgnBox(_h: u64, _rect: u64) -> i32 {
    0
}

extern "win64" fn SetWindowRgn(_h: u64, _region: u64, _redraw: BOOL) -> i32 {
    fail(ERROR_NOT_SUPPORTED, 0)
}

extern "win64" fn GetLayeredWindowAttributes(
    _h: u64,
    _key: *mut u32,
    _alpha: *mut u8,
    _flags: *mut u32,
) -> BOOL {
    fail(ERROR_INVALID_PARAMETER, FALSE)
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn UpdateLayeredWindow(
    _h: u64,
    _dst: u64,
    _pos: u64,
    _size: u64,
    _src: u64,
    _src_pos: u64,
    _key: u32,
    _blend: u64,
    _flags: u32,
) -> BOOL {
    fail(ERROR_NOT_SUPPORTED, FALSE)
}

extern "win64" fn GetWindowDisplayAffinity(h: u64, affinity: *mut u32) -> BOOL {
    if !user::is_window(h) {
        return fail(ERROR_INVALID_WINDOW_HANDLE, FALSE);
    }
    put(affinity, 0); // WDA_NONE
    TRUE
}

/// Keeping a window out of screen captures is not provided.
extern "win64" fn SetWindowDisplayAffinity(_h: u64, affinity: u32) -> BOOL {
    if affinity == 0 { TRUE } else { fail(ERROR_NOT_SUPPORTED, FALSE) }
}

extern "win64" fn PrintWindow(_h: u64, _dc: u64, _flags: u32) -> BOOL {
    fail(ERROR_NOT_SUPPORTED, FALSE)
}

extern "win64" fn WindowFromDC(_dc: u64) -> u64 {
    0
}

/// GR_USEROBJECTS counts the program's windows; GDI objects are not counted.
extern "win64" fn GetGuiResources(_process: u64, flags: u32) -> u32 {
    if flags == 1 { user::all().len() as u32 } else { 0 }
}

extern "win64" fn GetClipboardFormatNameW(_format: u32, _buf: u64, _len: i32) -> i32 {
    fail(ERROR_INVALID_PARAMETER, 0)
}

// ---- Drawing helpers --------------------------------------------------------------

const COLOR_3DSHADOW: i32 = 16;
const COLOR_3DHIGHLIGHT: i32 = 20;
const DSTINVERT: u32 = 0x0055_0009;
const BF_ADJUST: u32 = 0x2000;

fn rect(r: u64) -> [i32; 4] {
    // SAFETY: the program's RECT.
    unsafe { (r as *const [i32; 4]).read_unaligned() }
}

extern "win64" fn InvertRect(dc: u64, r: u64) -> BOOL {
    if r == 0 {
        return FALSE;
    }
    let [l, t, rr, b] = rect(r);
    super::gdi32::PatBlt(dc, l, t, rr - l, b - t, DSTINVERT)
}

/// A dotted focus rectangle, drawn as an inverted frame.
extern "win64" fn DrawFocusRect(dc: u64, r: u64) -> BOOL {
    if r == 0 {
        return FALSE;
    }
    let [l, t, rr, b] = rect(r);
    let p = |x, y, w, h| super::gdi32::PatBlt(dc, x, y, w, h, DSTINVERT);
    p(l, t, rr - l, 1);
    p(l, b - 1, rr - l, 1);
    p(l, t + 1, 1, b - t - 2);
    p(rr - 1, t + 1, 1, b - t - 2);
    TRUE
}

/// A raised or sunken edge as two-colour frame lines, the whole rectangle.
extern "win64" fn DrawEdge(dc: u64, r: u64, edge: u32, flags: u32) -> BOOL {
    if r == 0 {
        return FALSE;
    }
    let sunken = edge & 0x2 != 0; // BDR_SUNKENOUTER
    let (light, dark) = (
        super::user32::GetSysColorBrush(COLOR_3DHIGHLIGHT),
        super::user32::GetSysColorBrush(COLOR_3DSHADOW),
    );
    let (top_left, bottom_right) = if sunken { (dark, light) } else { (light, dark) };
    super::user32::FrameRect(dc, r, bottom_right);
    let [l, t, rr, b] = rect(r);
    let inner = [l, t, rr - 1, b - 1];
    super::user32::FrameRect(dc, inner.as_ptr() as u64, top_left);
    if flags & BF_ADJUST != 0 {
        // SAFETY: the program's RECT, made smaller by the edge drawn.
        unsafe { (r as *mut [i32; 4]).write_unaligned([l + 1, t + 1, rr - 1, b - 1]) };
    }
    TRUE
}

/// Frame controls (caption buttons, check marks) are not drawn.
extern "win64" fn DrawFrameControl(_dc: u64, _r: u64, _kind: u32, _state: u32) -> BOOL {
    fail(ERROR_CALL_NOT_IMPLEMENTED, FALSE)
}

// ---- Displays ---------------------------------------------------------------------

const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x1;
const DISPLAY_DEVICE_ACTIVE: u32 = 0x1;
const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x4;

/// Fills a DISPLAY_DEVICE (W: strings of 32, 128, 128, 128 characters).
fn display_device(device: u64, index: u32, dd: u64, unicode: bool) -> BOOL {
    if dd == 0 || index != 0 {
        return FALSE;
    }
    let width: u64 = if unicode { 2 } else { 1 };
    let size = 4 + (32 + 128 + 128 + 128) * width + 4;
    if (rd32(dd, 0) as u64) < size {
        return FALSE;
    }
    let adapter = device == 0;
    if !adapter && user::read_text(device, unicode) != "\\\\.\\DISPLAY1" {
        return FALSE;
    }
    let (name, label, flags) = if adapter {
        (
            "\\\\.\\DISPLAY1",
            "FoddiOS Display",
            DISPLAY_DEVICE_ATTACHED_TO_DESKTOP | DISPLAY_DEVICE_PRIMARY_DEVICE,
        )
    } else {
        (
            "\\\\.\\DISPLAY1\\Monitor0",
            "Generic Monitor",
            DISPLAY_DEVICE_ACTIVE | DISPLAY_DEVICE_ATTACHED_TO_DESKTOP,
        )
    };
    // SAFETY: the program's DISPLAY_DEVICE of `size` bytes (checked).
    unsafe { core::ptr::write_bytes((dd + 4) as *mut u8, 0, (size - 4) as usize) };
    user::write_text(name, dd + 4, 32, unicode);
    user::write_text(label, dd + 4 + 32 * width, 128, unicode);
    wr32(dd, 4 + 160 * width, flags);
    TRUE
}

extern "win64" fn EnumDisplayDevicesW(device: u64, index: u32, dd: u64, _flags: u32) -> BOOL {
    display_device(device, index, dd, true)
}

extern "win64" fn EnumDisplayDevicesA(device: u64, index: u32, dd: u64, _flags: u32) -> BOOL {
    display_device(device, index, dd, false)
}

const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
const ENUM_REGISTRY_SETTINGS: u32 = u32::MAX - 1;
const DM_POSITION: u32 = 0x20;
const DM_BITSPERPEL: u32 = 0x4_0000;
const DM_PELSWIDTH: u32 = 0x8_0000;
const DM_PELSHEIGHT: u32 = 0x10_0000;
const DM_DISPLAYFREQUENCY: u32 = 0x40_0000;

/// Fills a DEVMODE with the one mode: the screen as it is, 32 bits, 60 Hz.
fn display_settings(mode: u32, dm: u64, unicode: bool) -> BOOL {
    if dm == 0 || !(mode == 0 || mode == ENUM_CURRENT_SETTINGS || mode == ENUM_REGISTRY_SETTINGS) {
        return FALSE;
    }
    // The DEVMODE offsets after the two name arrays (32 characters each).
    let shift: u64 = if unicode { 0 } else { 64 };
    let at = |o: u64| o - if o >= 102 { shift } else { shift / 2 };
    let size: u16 = if unicode { 220 } else { 156 };
    // SAFETY: the program's DEVMODE: at least `dmSize` bytes as Windows
    // requires, which is this size for the structure without extras.
    unsafe { core::ptr::write_bytes(dm as *mut u8, 0, size as usize) };
    user::write_text("\\\\.\\DISPLAY1", dm, 32, unicode);
    wr16(dm, at(64), 0x0401); // dmSpecVersion
    wr16(dm, at(68), size);
    wr32(
        dm,
        at(72),
        DM_POSITION | DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
    );
    let (w, h) = user::screen_size();
    wr32(dm, at(168), 32);
    wr32(dm, at(172), w as u32);
    wr32(dm, at(176), h as u32);
    wr32(dm, at(184), 60);
    TRUE
}

extern "win64" fn EnumDisplaySettingsW(_device: u64, mode: u32, dm: u64) -> BOOL {
    display_settings(mode, dm, true)
}

extern "win64" fn EnumDisplaySettingsA(_device: u64, mode: u32, dm: u64) -> BOOL {
    display_settings(mode, dm, false)
}

extern "win64" fn EnumDisplaySettingsExW(_device: u64, mode: u32, dm: u64, _flags: u32) -> BOOL {
    display_settings(mode, dm, true)
}

// The display configuration API (paths and modes) is not provided:
// programs fall back to EnumDisplayDevices and the monitor functions.
extern "win64" fn GetDisplayConfigBufferSizes(
    _flags: u32,
    _paths: *mut u32,
    _modes: *mut u32,
) -> i32 {
    ERROR_NOT_SUPPORTED as i32
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn QueryDisplayConfig(
    _flags: u32,
    _paths: *mut u32,
    _path_info: u64,
    _modes: *mut u32,
    _mode_info: u64,
    _topology: u64,
) -> i32 {
    ERROR_NOT_SUPPORTED as i32
}

extern "win64" fn DisplayConfigGetDeviceInfo(_packet: u64) -> i32 {
    ERROR_NOT_SUPPORTED as i32
}

const AR_NOSENSOR: u32 = 0x10;

extern "win64" fn GetAutoRotationState(state: *mut u32) -> BOOL {
    put(state, AR_NOSENSOR);
    TRUE
}

// ---- OEM text -----------------------------------------------------------------

/// The OEM code page is UTF-8 here (`GetOEMCP`), which cannot keep a
/// character per byte as these functions need: ASCII is copied, other
/// characters become '?' (and '?' bytes U+003F back).
fn to_oem(src: *const u16, dst: *mut u8, len: usize) {
    for i in 0..len {
        // SAFETY: `len` units of the program's text and room for `len` bytes.
        unsafe {
            let c = src.add(i).read_unaligned();
            dst.add(i).write(if c < 0x80 { c as u8 } else { b'?' });
        }
    }
}

fn from_oem(src: *const u8, dst: *mut u16, len: usize) {
    for i in 0..len {
        // SAFETY: `len` bytes of the program's text and room for `len` units.
        unsafe {
            let b = src.add(i).read();
            dst.add(i).write_unaligned(if b < 0x80 { b as u16 } else { 0xfffd });
        }
    }
}

extern "win64" fn CharToOemBuffW(src: *const u16, dst: *mut u8, len: u32) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(87, 0);
    }
    to_oem(src, dst, len as usize);
    TRUE
}

extern "win64" fn CharToOemW(src: *const u16, dst: *mut u8) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(87, 0);
    }
    // SAFETY: the program's NUL-terminated text.
    let len = unsafe { super::wstr(src) }.len();
    to_oem(src, dst, len + 1);
    TRUE
}

extern "win64" fn OemToCharBuffW(src: *const u8, dst: *mut u16, len: u32) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(87, 0);
    }
    from_oem(src, dst, len as usize);
    TRUE
}

extern "win64" fn OemToCharW(src: *const u8, dst: *mut u16) -> BOOL {
    if src.is_null() || dst.is_null() {
        return fail(87, 0);
    }
    let mut len = 0;
    // SAFETY: the program's NUL-terminated text.
    while unsafe { src.add(len).read() } != 0 {
        len += 1;
    }
    from_oem(src, dst, len + 1);
    TRUE
}
