//! USER32.dll: windows, messages, painting and input, from Microsoft's
//! public documentation of each function. The state lives in `user`; the
//! drawing in `gdi`.
//!
//! The "A" functions take text in the ANSI code page, which is UTF-8 in
//! FoddiOS (as in the other DLLs); the "W" ones UTF-16.

#![allow(non_snake_case, clippy::too_many_arguments, clippy::upper_case_acronyms)]

use super::exports;
use super::printf::variadic;
use crate::controls;
use crate::gdi::{self, Object};
use crate::menus;
use crate::process;
use crate::resources::{self, Id};
use crate::scroll;
use crate::user::{self, Class, Create, Filter, Msg, read_text, wm, ws};
use crate::winpos;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;
use libfoddi::println;

exports! {
    TrackMouseEvent,
    EnableScrollBar, GetScrollInfo, GetScrollPos, GetScrollRange, ScrollWindow, ScrollWindowEx,
    SetScrollInfo, SetScrollPos, SetScrollRange, ShowScrollBar,
    AppendMenuA, AppendMenuW, CheckMenuItem, CheckMenuRadioItem, CreateAcceleratorTableA,
    CreateAcceleratorTableW, CreateMenu, CreatePopupMenu, DeleteMenu, DestroyAcceleratorTable,
    DestroyMenu, DrawMenuBar, EnableMenuItem, GetMenu, GetMenuItemCount, GetMenuItemID,
    GetMenuItemInfoA, GetMenuItemInfoW, GetMenuState, GetMenuStringA, GetMenuStringW,
    GetSubMenu, GetSystemMenu, InsertMenuA, InsertMenuItemA, InsertMenuItemW, InsertMenuW, IsMenu,
    LoadAcceleratorsA, LoadAcceleratorsW, LoadMenuA, LoadMenuIndirectA, LoadMenuIndirectW,
    LoadMenuW, ModifyMenuA, ModifyMenuW, RemoveMenu, SetMenu, SetMenuItemInfoA, SetMenuItemInfoW,
    TrackPopupMenu, TrackPopupMenuEx, TranslateAcceleratorA, TranslateAcceleratorW,
    AdjustWindowRect, AdjustWindowRectEx, BeginPaint, CheckDlgButton, CheckRadioButton,
    CloseClipboard, CountClipboardFormats, CreateDialogIndirectParamA, CreateDialogIndirectParamW,
    CreateDialogParamA, CreateDialogParamW, DefDlgProcA, DefDlgProcW, DialogBoxIndirectParamA,
    DialogBoxIndirectParamW, DialogBoxParamA, DialogBoxParamW, EmptyClipboard, EndDialog,
    EnumClipboardFormats, GetClipboardData, GetClipboardOwner, GetClipboardSequenceNumber, GetDlgItemInt, GetDlgItemTextA,
    GetDlgItemTextW, GetOpenClipboardWindow, IsClipboardFormatAvailable, IsDlgButtonChecked,
    LoadStringA, LoadStringW, MapDialogRect, OpenClipboard, RegisterClipboardFormatA,
    RegisterClipboardFormatW, SendDlgItemMessageA, SendDlgItemMessageW, SetClipboardData,
    SetDlgItemInt, SetDlgItemTextA, SetDlgItemTextW, CallWindowProcA, CallWindowProcW,
    CharLowerA, CharLowerW, CharNextA, CharNextW, CharUpperA, CharUpperW, ClientToScreen,
    CopyRect, CreateWindowExA, CreateWindowExW, DefWindowProcA, DefWindowProcW, DestroyWindow,
    DispatchMessageA, DispatchMessageW, DrawTextA, DrawTextW, EnableWindow, EndPaint,
    EnumChildWindows, EnumWindows, EqualRect, FillRect, FindWindowA, FindWindowW, FrameRect,
    GetActiveWindow, GetAsyncKeyState, GetCapture, GetClassInfoA, GetClassInfoExA,
    GetClassInfoExW, GetClassInfoW, GetClassLongPtrA, GetClassLongPtrW, GetClassNameA,
    GetClassNameW, GetClientRect, GetCursorPos, GetDC, GetDCEx, GetDesktopWindow, GetDlgCtrlID,
    GetDlgItem, GetDoubleClickTime, GetDpiForSystem, GetDpiForWindow, GetFocus,
    GetForegroundWindow, GetKeyState, GetMessageA, GetMessagePos, GetMessageTime, GetMessageW,
    GetParent, GetPropA, GetPropW, GetQueueStatus, GetSysColor, GetSysColorBrush,
    GetSystemMetrics, GetUpdateRect, GetWindow, GetWindowDC, GetWindowLongA, GetWindowLongPtrA,
    GetWindowLongPtrW, GetWindowLongW, GetWindowRect, GetWindowTextA, GetWindowTextLengthA,
    GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, InflateRect, IntersectRect,
    InvalidateRect, IsChild, IsDialogMessageA, IsDialogMessageW, IsIconic, IsProcessDPIAware,
    IsRectEmpty, IsWindow, IsWindowEnabled, IsWindowUnicode, IsWindowVisible, IsZoomed,
    KillTimer, MapWindowPoints, MessageBeep,
    MessageBoxA, MessageBoxExA, MessageBoxExW, MessageBoxW, MoveWindow, MsgWaitForMultipleObjects,
    MsgWaitForMultipleObjectsEx, OffsetRect, PeekMessageA, PeekMessageW, PostMessageA,
    PostMessageW, PostQuitMessage, PostThreadMessageA, PostThreadMessageW, PtInRect,
    RedrawWindow, RegisterClassA, RegisterClassExA, RegisterClassExW, RegisterClassW,
    ReleaseCapture, ReleaseDC, RemovePropA, RemovePropW, ScreenToClient, SendMessageA,
    SendMessageW, SendNotifyMessageA, SendNotifyMessageW, SetActiveWindow, SetCapture,
    SetClassLongPtrA, SetClassLongPtrW, SetFocus, SetForegroundWindow,
    SetProcessDPIAware, SetProcessDpiAwarenessContext, SetPropA, SetPropW, SetRect,
    SetRectEmpty, SetTimer, SetWindowLongA, SetWindowLongPtrA, SetWindowLongPtrW,
    SetWindowLongW, SetWindowPos, SetWindowTextA, SetWindowTextW, ShowWindow,
    SystemParametersInfoA, SystemParametersInfoW, TranslateMessage, UnionRect,
    UnregisterClassA, UnregisterClassW, UpdateWindow, ValidateRect, WaitMessage, wsprintfA,
    wsprintfW, wvsprintfA, wvsprintfW,
}

type BOOL = i32;

const WM_GETICON: u32 = 0x007f;
const WM_SETICON: u32 = 0x0080;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

// ---- Memory helpers ----------------------------------------------------------

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn rd64(p: u64, off: u64) -> u64 {
    // SAFETY: as for `rd32`.
    unsafe { ((p + off) as *const u64).read_unaligned() }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn wr64(p: u64, off: u64, v: u64) {
    // SAFETY: as for `wr32`.
    unsafe { ((p + off) as *mut u64).write_unaligned(v) }
}

/// A `RECT` of the program.
fn get_rect(p: u64) -> Option<Rect> {
    if p == 0 {
        return None;
    }
    let (l, t) = (rd32(p, 0) as i32, rd32(p, 4) as i32);
    let (r, b) = (rd32(p, 8) as i32, rd32(p, 12) as i32);
    Some(Rect::new(l, t, r - l, b - t))
}

fn ltrb(p: u64) -> (i32, i32, i32, i32) {
    (rd32(p, 0) as i32, rd32(p, 4) as i32, rd32(p, 8) as i32, rd32(p, 12) as i32)
}

fn put_ltrb(p: u64, l: i32, t: i32, r: i32, b: i32) {
    wr32(p, 0, l as u32);
    wr32(p, 4, t as u32);
    wr32(p, 8, r as u32);
    wr32(p, 12, b as u32);
}

fn put_rect(p: u64, r: Rect) {
    put_ltrb(p, r.x, r.y, r.right(), r.bottom());
}

/// A class or resource name: a string, or an atom / integer resource
/// (`MAKEINTATOM`, values below 0x10000) written "#<n>".
fn name_or_atom(p: u64, unicode: bool) -> String {
    if p < 0x1_0000 {
        return alloc::format!("#{p}");
    }
    read_text(p, unicode)
}

// ---- Classes -------------------------------------------------------------------

/// `WNDCLASS` (`ex` false, from offset 0 after `cbSize`) or `WNDCLASSEX`.
fn register(p: u64, ex: bool, unicode: bool) -> u16 {
    if p == 0 {
        process::set_last_error(super::error::INVALID_PARAMETER);
        return 0;
    }
    // WNDCLASSEX has cbSize first; the rest is laid out as WNDCLASS with
    // hIconSm at the end.
    let style = rd32(p, 4);
    let name_ptr = rd64(p, 64);
    let c = Class {
        name: name_or_atom(name_ptr, unicode),
        atom: 0,
        style: if ex { style } else { rd32(p, 0) },
        wndproc: rd64(p, 8),
        cls_extra: alloc::vec![0; rd32(p, 16) as i32 as usize & 0xffff],
        wnd_extra: rd32(p, 20) as i32 as usize & 0xffff,
        instance: rd64(p, 24),
        icon: rd64(p, 32),
        icon_small: if ex { rd64(p, 72) } else { 0 },
        cursor: rd64(p, 40),
        background: rd64(p, 48),
        menu_name: rd64(p, 56),
        unicode,
    };
    let atom = user::register_class(c);
    if atom == 0 {
        process::set_last_error(1410); // ERROR_CLASS_ALREADY_EXISTS
    }
    atom
}

extern "win64" fn RegisterClassA(p: u64) -> u16 {
    register(p, false, false)
}

extern "win64" fn RegisterClassW(p: u64) -> u16 {
    register(p, false, true)
}

extern "win64" fn RegisterClassExA(p: u64) -> u16 {
    register(p, true, false)
}

extern "win64" fn RegisterClassExW(p: u64) -> u16 {
    register(p, true, true)
}

extern "win64" fn UnregisterClassA(name: u64, _instance: u64) -> BOOL {
    user::unregister_class(&name_or_atom(name, false)) as BOOL
}

extern "win64" fn UnregisterClassW(name: u64, _instance: u64) -> BOOL {
    user::unregister_class(&name_or_atom(name, true)) as BOOL
}

/// Fills a `WNDCLASS` (`ex` false) or `WNDCLASSEX`.
fn class_info(name: u64, out: u64, ex: bool, unicode: bool) -> BOOL {
    let Some(c) = user::find_class(&name_or_atom(name, unicode)).and_then(user::class) else {
        process::set_last_error(1411); // ERROR_CLASS_DOES_NOT_EXIST
        return FALSE;
    };
    if ex {
        wr32(out, 4, c.style);
        wr64(out, 72, c.icon_small);
    } else {
        wr32(out, 0, c.style);
    }
    wr64(out, 8, c.wndproc);
    wr32(out, 16, c.cls_extra.len() as u32);
    wr32(out, 20, c.wnd_extra as u32);
    wr64(out, 24, c.instance);
    wr64(out, 32, c.icon);
    wr64(out, 40, c.cursor);
    wr64(out, 48, c.background);
    wr64(out, 56, c.menu_name);
    wr64(out, 64, name);
    c.atom as BOOL
}

extern "win64" fn GetClassInfoA(_instance: u64, name: u64, out: u64) -> BOOL {
    class_info(name, out, false, false)
}

extern "win64" fn GetClassInfoW(_instance: u64, name: u64, out: u64) -> BOOL {
    class_info(name, out, false, true)
}

extern "win64" fn GetClassInfoExA(_instance: u64, name: u64, out: u64) -> BOOL {
    class_info(name, out, true, false)
}

extern "win64" fn GetClassInfoExW(_instance: u64, name: u64, out: u64) -> BOOL {
    class_info(name, out, true, true)
}

fn class_name(h: u64, buf: u64, cap: i32, unicode: bool) -> i32 {
    let Some(c) = user::window(h).and_then(|w| user::class(w.class)) else { return 0 };
    user::write_text(&c.name.clone(), buf, cap.max(0) as usize, unicode) as i32
}

extern "win64" fn GetClassNameA(h: u64, buf: u64, cap: i32) -> i32 {
    class_name(h, buf, cap, false)
}

extern "win64" fn GetClassNameW(h: u64, buf: u64, cap: i32) -> i32 {
    class_name(h, buf, cap, true)
}

const GCLP_MENUNAME: i32 = -8;
const GCLP_HBRBACKGROUND: i32 = -10;
const GCLP_HCURSOR: i32 = -12;
const GCLP_HICON: i32 = -14;
const GCLP_HMODULE: i32 = -16;
const GCL_CBWNDEXTRA: i32 = -18;
const GCL_CBCLSEXTRA: i32 = -20;
const GCLP_WNDPROC: i32 = -24;
const GCL_STYLE: i32 = -26;
const GCW_ATOM: i32 = -32;
const GCLP_HICONSM: i32 = -34;

fn class_long(h: u64, index: i32, set: Option<u64>) -> u64 {
    let Some(c) = user::window(h).and_then(|w| user::class(w.class)) else { return 0 };
    let field: &mut u64 = match index {
        GCLP_MENUNAME => &mut c.menu_name,
        GCLP_HBRBACKGROUND => &mut c.background,
        GCLP_HCURSOR => &mut c.cursor,
        GCLP_HICON => &mut c.icon,
        GCLP_HMODULE => &mut c.instance,
        GCLP_WNDPROC => &mut c.wndproc,
        GCLP_HICONSM => &mut c.icon_small,
        GCL_STYLE => {
            let old = c.style as u64;
            if let Some(v) = set {
                c.style = v as u32;
            }
            return old;
        }
        GCW_ATOM => return c.atom as u64,
        GCL_CBWNDEXTRA => return c.wnd_extra as u64,
        GCL_CBCLSEXTRA => return c.cls_extra.len() as u64,
        i if i >= 0 && (i as usize) + 8 <= c.cls_extra.len() => {
            let at = i as usize;
            let old = u64::from_le_bytes(c.cls_extra[at..at + 8].try_into().unwrap_or([0; 8]));
            if let Some(v) = set {
                c.cls_extra[at..at + 8].copy_from_slice(&v.to_le_bytes());
            }
            return old;
        }
        _ => return 0,
    };
    let old = *field;
    if let Some(v) = set {
        *field = v;
    }
    old
}

extern "win64" fn GetClassLongPtrA(h: u64, index: i32) -> u64 {
    class_long(h, index, None)
}

extern "win64" fn GetClassLongPtrW(h: u64, index: i32) -> u64 {
    class_long(h, index, None)
}

extern "win64" fn SetClassLongPtrA(h: u64, index: i32, v: u64) -> u64 {
    class_long(h, index, Some(v))
}

extern "win64" fn SetClassLongPtrW(h: u64, index: i32, v: u64) -> u64 {
    class_long(h, index, Some(v))
}

// ---- Windows -------------------------------------------------------------------

fn create_window(
    ex_style: u32,
    class: u64,
    name: u64,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: u64,
    menu: u64,
    instance: u64,
    param: u64,
    unicode: bool,
) -> u64 {
    let class_name = name_or_atom(class, unicode);
    let Some(class_index) = user::find_class(&class_name) else {
        println!("winrun: CreateWindowEx: no window class '{class_name}'");
        process::set_last_error(1407); // ERROR_CANNOT_FIND_WND_CLASS
        return 0;
    };
    let text = if name == 0 { String::new() } else { name_or_atom(name, unicode) };
    // A top-level window without a menu of its own gets its class's.
    let mut menu = menu;
    if style & ws::CHILD == 0
        && menu == 0
        && let Some(c) = user::class(class_index)
        && c.menu_name != 0
    {
        let (name, cls_unicode) = (c.menu_name, c.unicode);
        let inst = if instance != 0 { instance } else { c.instance };
        menu = load_menu(inst, name, cls_unicode);
    }
    let h = user::create(Create {
        ex_style,
        class: class_index,
        name: text,
        style,
        x,
        y,
        w,
        h,
        parent,
        menu,
        instance,
        param,
        name_ptr: name,
        class_ptr: class,
        unicode,
    });
    if h == 0 {
        process::set_last_error(1400); // ERROR_INVALID_WINDOW_HANDLE
    }
    h
}

extern "win64" fn CreateWindowExA(
    ex_style: u32,
    class: u64,
    name: u64,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: u64,
    menu: u64,
    instance: u64,
    param: u64,
) -> u64 {
    create_window(ex_style, class, name, style, x, y, w, h, parent, menu, instance, param, false)
}

extern "win64" fn CreateWindowExW(
    ex_style: u32,
    class: u64,
    name: u64,
    style: u32,
    x: i32,
    y: i32,
    w: i32,
    h: i32,
    parent: u64,
    menu: u64,
    instance: u64,
    param: u64,
) -> u64 {
    create_window(ex_style, class, name, style, x, y, w, h, parent, menu, instance, param, true)
}

extern "win64" fn DestroyWindow(h: u64) -> BOOL {
    user::destroy(h) as BOOL
}

extern "win64" fn ShowWindow(h: u64, cmd: i32) -> BOOL {
    winpos::show_window(h, cmd) as BOOL
}

extern "win64" fn UpdateWindow(h: u64) -> BOOL {
    if !user::is_window(h) {
        return FALSE;
    }
    user::update_now(h);
    user::flush();
    TRUE
}

extern "win64" fn IsWindow(h: u64) -> BOOL {
    user::is_window(h) as BOOL
}

extern "win64" fn IsWindowVisible(h: u64) -> BOOL {
    user::is_visible(h) as BOOL
}

extern "win64" fn IsWindowEnabled(h: u64) -> BOOL {
    user::window(h).is_some_and(|w| w.style & ws::DISABLED == 0) as BOOL
}

extern "win64" fn IsWindowUnicode(h: u64) -> BOOL {
    user::window(h).is_some_and(|w| w.unicode) as BOOL
}

extern "win64" fn IsIconic(h: u64) -> BOOL {
    (winpos::shown(h) == winpos::Shown::Minimized) as BOOL
}

extern "win64" fn IsZoomed(h: u64) -> BOOL {
    (winpos::shown(h) == winpos::Shown::Maximized) as BOOL
}

extern "win64" fn EnableWindow(h: u64, enable: BOOL) -> BOOL {
    let Some(w) = user::window(h) else { return FALSE };
    let was_disabled = w.style & ws::DISABLED != 0;
    if enable != 0 {
        w.style &= !ws::DISABLED;
    } else {
        w.style |= ws::DISABLED;
    }
    let unicode = w.unicode;
    if was_disabled == (enable != 0) {
        user::send(h, wm::ENABLE, (enable != 0) as u64, 0, unicode);
    }
    was_disabled as BOOL
}

extern "win64" fn IsChild(parent: u64, h: u64) -> BOOL {
    user::is_child_of(h, parent) as BOOL
}

extern "win64" fn GetParent(h: u64) -> u64 {
    user::window(h).map_or(0, |w| if w.parent != 0 { w.parent } else { w.owner })
}

const GW_HWNDFIRST: u32 = 0;
const GW_HWNDLAST: u32 = 1;
const GW_HWNDNEXT: u32 = 2;
const GW_HWNDPREV: u32 = 3;
const GW_OWNER: u32 = 4;
const GW_CHILD: u32 = 5;

extern "win64" fn GetWindow(h: u64, cmd: u32) -> u64 {
    let Some(w) = user::window(h) else { return 0 };
    let owner = w.owner;
    // Z order, top first.
    let list: Vec<u64> = match cmd {
        GW_CHILD => return winpos::first_child(h),
        GW_OWNER => return owner,
        _ => winpos::z_order(h),
    };
    let at = list.iter().position(|&x| x == h);
    match cmd {
        GW_HWNDFIRST => list.first().copied().unwrap_or(0),
        GW_HWNDLAST => list.last().copied().unwrap_or(0),
        GW_HWNDNEXT => at.and_then(|i| list.get(i + 1)).copied().unwrap_or(0),
        GW_HWNDPREV => at.and_then(|i| i.checked_sub(1)).map_or(0, |i| list[i]),
        _ => 0,
    }
}

/// The desktop window: a handle that is not a window of the program.
pub(crate) const DESKTOP: u64 = 0x0001_0000 - 4;

extern "win64" fn GetDesktopWindow() -> u64 {
    DESKTOP
}

extern "win64" fn GetForegroundWindow() -> u64 {
    user::active()
}

extern "win64" fn SetForegroundWindow(h: u64) -> BOOL {
    if !user::is_window(h) {
        return FALSE;
    }
    user::activate(h);
    TRUE
}

extern "win64" fn GetActiveWindow() -> u64 {
    user::active()
}

extern "win64" fn SetActiveWindow(h: u64) -> u64 {
    let old = user::active();
    if user::is_window(h) {
        user::activate(h);
    }
    old
}

extern "win64" fn GetFocus() -> u64 {
    user::focus()
}

extern "win64" fn SetFocus(h: u64) -> u64 {
    if h != 0 && !user::is_window(h) {
        return 0;
    }
    user::set_focus(h)
}

extern "win64" fn SetCapture(h: u64) -> u64 {
    user::set_capture(h)
}

extern "win64" fn ReleaseCapture() -> BOOL {
    let old = user::set_capture(0);
    if old != 0 && user::is_window(old) {
        let u = user::window(old).is_some_and(|w| w.unicode);
        user::send(old, wm::CAPTURECHANGED, 0, 0, u);
    }
    TRUE
}

extern "win64" fn TrackMouseEvent(p: *mut u8) -> BOOL {
    // SAFETY: the program passes a TRACKMOUSEEVENT.
    unsafe { crate::comctl::track_mouse(p) as BOOL }
}

extern "win64" fn GetCapture() -> u64 {
    user::capture()
}

extern "win64" fn GetDlgItem(h: u64, id: i32) -> u64 {
    user::children(h)
        .into_iter()
        .find(|&c| user::window(c).is_some_and(|w| w.id as i32 == id))
        .unwrap_or(0)
}

extern "win64" fn GetDlgCtrlID(h: u64) -> i32 {
    user::window(h).map_or(0, |w| w.id as i32)
}

extern "win64" fn GetWindowThreadProcessId(h: u64, pid: *mut u32) -> u32 {
    let Some(w) = user::window(h) else { return 0 };
    if !pid.is_null() {
        // SAFETY: the program's DWORD.
        unsafe { *pid = libfoddi::syscall::getpid() as u32 };
    }
    w.thread
}

type EnumProc = extern "win64" fn(u64, u64) -> BOOL;

fn enum_windows(list: Vec<u64>, f: u64, param: u64) -> BOOL {
    if f == 0 {
        return FALSE;
    }
    // SAFETY: the program's callback.
    let f: EnumProc = unsafe { core::mem::transmute(f) };
    for h in list {
        if crate::threads::call_out(|| f(h, param)) == 0 {
            break;
        }
    }
    TRUE
}

extern "win64" fn EnumWindows(f: u64, param: u64) -> BOOL {
    let tops = user::all()
        .into_iter()
        .filter(|&h| user::window(h).is_some_and(|w| w.parent == 0))
        .collect();
    enum_windows(tops, f, param)
}

extern "win64" fn EnumChildWindows(h: u64, f: u64, param: u64) -> BOOL {
    let all = user::all().into_iter().filter(|&c| user::is_child_of(c, h)).collect();
    enum_windows(all, f, param)
}

fn find_window(class: u64, title: u64, unicode: bool) -> u64 {
    let class = (class != 0).then(|| name_or_atom(class, unicode));
    let title = (title != 0).then(|| read_text(title, unicode));
    user::all()
        .into_iter()
        .find(|&h| {
            let Some(w) = user::window(h) else { return false };
            let class_ok = class.as_ref().is_none_or(|c| user::find_class(c) == Some(w.class));
            w.parent == 0 && class_ok && title.as_ref().is_none_or(|t| *t == w.text)
        })
        .unwrap_or(0)
}

extern "win64" fn FindWindowA(class: u64, title: u64) -> u64 {
    find_window(class, title, false)
}

extern "win64" fn FindWindowW(class: u64, title: u64) -> u64 {
    find_window(class, title, true)
}

// ---- Window data -----------------------------------------------------------------

const GWLP_WNDPROC: i32 = -4;
const GWLP_HINSTANCE: i32 = -6;
const GWLP_HWNDPARENT: i32 = -8;
const GWLP_ID: i32 = -12;
const GWL_STYLE: i32 = -16;
const GWL_EXSTYLE: i32 = -20;
const GWLP_USERDATA: i32 = -21;

/// `GetWindowLong(Ptr)`/`SetWindowLong(Ptr)`: `size` is 4 or 8 for the
/// window extra bytes.
fn window_long(h: u64, index: i32, set: Option<u64>, size: usize, unicode: bool) -> u64 {
    let Some(w) = user::window(h) else {
        process::set_last_error(1400);
        return 0;
    };
    let swap = |field: &mut u64| {
        let old = *field;
        if let Some(v) = set {
            *field = v;
        }
        old
    };
    match index {
        GWLP_WNDPROC => {
            let old = w.wndproc;
            if let Some(v) = set {
                w.wndproc = v;
                w.unicode = unicode;
            }
            old
        }
        GWLP_HINSTANCE => swap(&mut w.instance),
        GWLP_HWNDPARENT => swap(&mut w.owner),
        GWLP_ID => swap(&mut w.id),
        GWLP_USERDATA => swap(&mut w.user_data),
        GWL_STYLE => {
            let old = w.style as u64;
            if let Some(v) = set {
                w.style = v as u32;
            }
            old
        }
        GWL_EXSTYLE => {
            let old = w.ex_style as u64;
            if let Some(v) = set {
                w.ex_style = v as u32;
            }
            old
        }
        i if i >= 0 && i as usize + size <= w.extra.len() => {
            let at = i as usize;
            let mut b = [0u8; 8];
            b[..size].copy_from_slice(&w.extra[at..at + size]);
            if let Some(v) = set {
                w.extra[at..at + size].copy_from_slice(&v.to_le_bytes()[..size]);
            }
            u64::from_le_bytes(b)
        }
        _ => {
            process::set_last_error(1413); // ERROR_INVALID_INDEX
            0
        }
    }
}

extern "win64" fn GetWindowLongPtrA(h: u64, i: i32) -> u64 {
    window_long(h, i, None, 8, false)
}

extern "win64" fn GetWindowLongPtrW(h: u64, i: i32) -> u64 {
    window_long(h, i, None, 8, true)
}

extern "win64" fn SetWindowLongPtrA(h: u64, i: i32, v: u64) -> u64 {
    window_long(h, i, Some(v), 8, false)
}

extern "win64" fn SetWindowLongPtrW(h: u64, i: i32, v: u64) -> u64 {
    window_long(h, i, Some(v), 8, true)
}

extern "win64" fn GetWindowLongA(h: u64, i: i32) -> i32 {
    window_long(h, i, None, 4, false) as i32
}

extern "win64" fn GetWindowLongW(h: u64, i: i32) -> i32 {
    window_long(h, i, None, 4, true) as i32
}

extern "win64" fn SetWindowLongA(h: u64, i: i32, v: i32) -> i32 {
    window_long(h, i, Some(v as u32 as u64), 4, false) as i32
}

extern "win64" fn SetWindowLongW(h: u64, i: i32, v: i32) -> i32 {
    window_long(h, i, Some(v as u32 as u64), 4, true) as i32
}

extern "win64" fn SetWindowTextA(h: u64, text: u64) -> BOOL {
    (user::send(h, wm::SETTEXT, 0, text, false) != 0) as BOOL
}

extern "win64" fn SetWindowTextW(h: u64, text: u64) -> BOOL {
    (user::send(h, wm::SETTEXT, 0, text, true) != 0) as BOOL
}

extern "win64" fn GetWindowTextA(h: u64, buf: u64, cap: i32) -> i32 {
    if cap <= 0 {
        return 0;
    }
    user::send(h, wm::GETTEXT, cap as u64, buf, false) as i32
}

extern "win64" fn GetWindowTextW(h: u64, buf: u64, cap: i32) -> i32 {
    if cap <= 0 {
        return 0;
    }
    user::send(h, wm::GETTEXT, cap as u64, buf, true) as i32
}

extern "win64" fn GetWindowTextLengthA(h: u64) -> i32 {
    user::window(h).map_or(0, |w| user::text_len(&w.text, false) as i32)
}

extern "win64" fn GetWindowTextLengthW(h: u64) -> i32 {
    user::window(h).map_or(0, |w| user::text_len(&w.text, true) as i32)
}

fn set_prop(h: u64, name: u64, value: u64, unicode: bool) -> BOOL {
    let Some(w) = user::window(h) else { return FALSE };
    let name = name_or_atom(name, unicode);
    match w.props.iter_mut().find(|p| p.0.eq_ignore_ascii_case(&name)) {
        Some(p) => p.1 = value,
        None => w.props.push((name, value)),
    }
    TRUE
}

fn get_prop(h: u64, name: u64, unicode: bool, remove: bool) -> u64 {
    let Some(w) = user::window(h) else { return 0 };
    let name = name_or_atom(name, unicode);
    let Some(i) = w.props.iter().position(|p| p.0.eq_ignore_ascii_case(&name)) else { return 0 };
    if remove { w.props.remove(i).1 } else { w.props[i].1 }
}

extern "win64" fn SetPropA(h: u64, name: u64, v: u64) -> BOOL {
    set_prop(h, name, v, false)
}

extern "win64" fn SetPropW(h: u64, name: u64, v: u64) -> BOOL {
    set_prop(h, name, v, true)
}

extern "win64" fn GetPropA(h: u64, name: u64) -> u64 {
    get_prop(h, name, false, false)
}

extern "win64" fn GetPropW(h: u64, name: u64) -> u64 {
    get_prop(h, name, true, false)
}

extern "win64" fn RemovePropA(h: u64, name: u64) -> u64 {
    get_prop(h, name, false, true)
}

extern "win64" fn RemovePropW(h: u64, name: u64) -> u64 {
    get_prop(h, name, true, true)
}

// ---- Geometry --------------------------------------------------------------------

extern "win64" fn GetClientRect(h: u64, out: u64) -> BOOL {
    let Some(w) = user::window(h) else { return FALSE };
    put_rect(out, w.client());
    TRUE
}

extern "win64" fn GetWindowRect(h: u64, out: u64) -> BOOL {
    if h == DESKTOP {
        let (w, h) = user::screen_size();
        put_ltrb(out, 0, 0, w, h);
        return TRUE;
    }
    let Some(w) = user::window(h) else { return FALSE };
    let r = w.rect;
    let (dx, dy) = if w.parent != 0 {
        let (px, py) = user::client_to_screen(w.parent);
        (px, py)
    } else {
        (0, 0)
    };
    put_ltrb(out, r.x + dx, r.y + dy, r.right() + dx, r.bottom() + dy);
    TRUE
}

extern "win64" fn SetWindowPos(
    h: u64,
    after: u64,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> BOOL {
    winpos::set_pos(h, after, x, y, cx, cy, flags) as BOOL
}

extern "win64" fn MoveWindow(h: u64, x: i32, y: i32, cx: i32, cy: i32, repaint: BOOL) -> BOOL {
    let flags = winpos::SWP_NOZORDER
        | winpos::SWP_NOACTIVATE
        | if repaint == 0 { winpos::SWP_NOREDRAW } else { 0 };
    winpos::set_pos(h, 0, x, y, cx, cy, flags) as BOOL
}

/// The non-client insets a window with these styles gets (see
/// `user::Window::insets`).
fn insets(style: u32, ex_style: u32) -> (i32, i32, i32, i32) {
    if style & ws::CHILD == 0 {
        if style & ws::CAPTION == ws::CAPTION {
            return (1, libfoddi::display::TITLE_HEIGHT, 1, 1);
        }
        return (0, 0, 0, 0);
    }
    if ex_style & ws::EX_CLIENTEDGE != 0 {
        (2, 2, 2, 2)
    } else if style & ws::BORDER != 0 {
        (1, 1, 1, 1)
    } else {
        (0, 0, 0, 0)
    }
}

pub(crate) extern "win64" fn AdjustWindowRectEx(
    p: u64,
    style: u32,
    menu: BOOL,
    ex_style: u32,
) -> BOOL {
    let (l, t, r, b) = ltrb(p);
    let (il, mut it, ir, ib) = insets(style, ex_style);
    if menu != 0 && style & ws::CHILD == 0 {
        it += menus::BAR_HEIGHT;
    }
    put_ltrb(p, l - il, t - it, r + ir, b + ib);
    TRUE
}

extern "win64" fn AdjustWindowRect(p: u64, style: u32, menu: BOOL) -> BOOL {
    AdjustWindowRectEx(p, style, menu, 0)
}

extern "win64" fn ClientToScreen(h: u64, pt: u64) -> BOOL {
    let (x, y) = user::client_to_screen(h);
    wr32(pt, 0, (rd32(pt, 0) as i32 + x) as u32);
    wr32(pt, 4, (rd32(pt, 4) as i32 + y) as u32);
    TRUE
}

extern "win64" fn ScreenToClient(h: u64, pt: u64) -> BOOL {
    let (x, y) = user::client_to_screen(h);
    wr32(pt, 0, (rd32(pt, 0) as i32 - x) as u32);
    wr32(pt, 4, (rd32(pt, 4) as i32 - y) as u32);
    TRUE
}

extern "win64" fn MapWindowPoints(from: u64, to: u64, pts: u64, n: u32) -> i32 {
    let origin = |h: u64| if h == 0 || h == DESKTOP { (0, 0) } else { user::client_to_screen(h) };
    let (fx, fy) = origin(from);
    let (tx, ty) = origin(to);
    let (dx, dy) = (fx - tx, fy - ty);
    for i in 0..n as u64 {
        wr32(pts, i * 8, (rd32(pts, i * 8) as i32 + dx) as u32);
        wr32(pts, i * 8 + 4, (rd32(pts, i * 8 + 4) as i32 + dy) as u32);
    }
    ((dx as u16 as u32) | (dy as u16 as u32) << 16) as i32
}

// ---- Window procedures and messages ------------------------------------------------

/// What `DefWindowProc` does, from the documentation of each message.
pub(crate) fn def_window_proc(h: u64, msg: u32, wparam: u64, lparam: u64, unicode: bool) -> i64 {
    match msg {
        wm::NCCREATE => {
            // CREATESTRUCT.lpszName at offset 56.
            if lparam != 0 && user::is_window(h) {
                let name = rd64(lparam, 56);
                if name >= 0x1_0000 {
                    let text = read_text(name, unicode);
                    if let Some(w) = user::window(h) {
                        w.text = text;
                    }
                }
            }
            1
        }
        wm::NCCALCSIZE => {
            // The standard frame: borders and scroll bars, from the window
            // rectangle given (the first RECT in both forms).
            user::NC_DEFAULT.store(true, core::sync::atomic::Ordering::Relaxed);
            if lparam != 0
                && let Some(w) = user::window(h)
            {
                let (l, t, r, b) = w.insets();
                // SAFETY: the sender passed a RECT (or NCCALCSIZE_PARAMS,
                // which starts with one).
                let rect = unsafe { &mut *(lparam as *mut [i32; 4]) };
                rect[0] += l;
                rect[1] += t;
                rect[2] -= r;
                rect[3] -= b;
            }
            0
        }
        wm::CLOSE => {
            user::destroy(h);
            0
        }
        wm::SYSCOMMAND => {
            if wparam & 0xfff0 == user::SC_CLOSE {
                user::send(h, wm::CLOSE, 0, 0, unicode);
            } else {
                winpos::system_command(h, wparam);
            }
            0
        }
        // WM_WINDOWPOSCHANGING: the size kept within the tracking sizes.
        0x0046 => {
            winpos::default_changing(h, lparam);
            0
        }
        wm::WINDOWPOSCHANGED => {
            winpos::default_changed(h, lparam);
            0
        }
        wm::SETTEXT => {
            let text = if lparam == 0 { String::new() } else { read_text(lparam, unicode) };
            if let Some(w) = user::window(h) {
                w.text = text;
            }
            user::set_title(h);
            1
        }
        wm::GETTEXT => {
            let Some(w) = user::window(h) else { return 0 };
            let text = w.text.clone();
            user::write_text(&text, lparam, wparam as usize, unicode) as i64
        }
        wm::GETTEXTLENGTH => user::window(h).map_or(0, |w| user::text_len(&w.text, unicode) as i64),
        wm::PAINT => {
            let mut ps = [0u8; 72];
            let p = ps.as_mut_ptr() as u64;
            if BeginPaint(h, p) != 0 {
                EndPaint(h, p);
            }
            0
        }
        wm::ERASEBKGND => {
            let Some(w) = user::window(h) else { return 0 };
            let brush = user::class(w.class).map_or(0, |c| c.background);
            let Some(colour) = brush_colour(brush) else { return 0 };
            let (cw, ch) = w.client_size();
            if let Some(dc) = gdi::dc(wparam) {
                let (l, t) = dc.to_logical(0, 0);
                dc.fill_rect(l, t, l + cw, t + ch, colour);
            }
            1
        }
        wm::ACTIVATE => {
            // The window takes the focus, unless one of its own windows
            // (a dialog's control) already has it.
            let f = user::focus();
            let inside = f != 0 && user::top_of(f) == Some(h);
            if wparam & 0xffff != 0 && !inside && user::window(h).is_some_and(|w| w.parent == 0) {
                user::set_focus(h);
            }
            0
        }
        // Input methods (ADR-0126): a composition's result becomes
        // WM_IME_CHAR, and WM_IME_CHAR becomes WM_CHAR.
        super::imm32::WM_IME_COMPOSITION if lparam & super::imm32::GCS_RESULTSTR as u64 != 0 => {
            for u in super::imm32::result_of(h) {
                user::send(h, super::imm32::WM_IME_CHAR, u as u64, 1, unicode);
            }
            0
        }
        super::imm32::WM_IME_CHAR => {
            user::post(h, wm::CHAR, wparam, lparam);
            0
        }
        wm::MOUSEACTIVATE => 1, // MA_ACTIVATE
        wm::NCHITTEST => 1,     // HTCLIENT
        wm::SETCURSOR => super::iconapi::def_set_cursor(h, wparam, lparam),
        WM_SETICON => crate::icons::set_window_icon(h, wparam, lparam) as i64,
        WM_GETICON => crate::icons::window_icon(h, wparam) as i64,
        wm::SETFONT => {
            if let Some(w) = user::window(h) {
                w.font = wparam;
            }
            0
        }
        wm::GETFONT => user::window(h).map_or(0, |w| w.font as i64),
        wm::MOUSEWHEEL => {
            // Unhandled: the parent may scroll.
            let parent = user::window(h).map_or(0, |w| w.parent);
            if parent != 0 {
                let u = user::window(parent).is_some_and(|w| w.unicode);
                return user::send(parent, msg, wparam, lparam, u);
            }
            0
        }
        _ => 0,
    }
}

extern "win64" fn DefWindowProcA(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    def_window_proc(h, msg, wparam, lparam, false)
}

extern "win64" fn DefWindowProcW(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    def_window_proc(h, msg, wparam, lparam, true)
}

extern "win64" fn CallWindowProcA(f: u64, h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::call_proc(f, h, msg, wparam, lparam)
}

extern "win64" fn CallWindowProcW(f: u64, h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::call_proc(f, h, msg, wparam, lparam)
}

extern "win64" fn SendMessageA(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::send(h, msg, wparam, lparam, false)
}

extern "win64" fn SendMessageW(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::send(h, msg, wparam, lparam, true)
}

extern "win64" fn SendNotifyMessageA(h: u64, msg: u32, wparam: u64, lparam: u64) -> BOOL {
    user::send(h, msg, wparam, lparam, false);
    TRUE
}

extern "win64" fn SendNotifyMessageW(h: u64, msg: u32, wparam: u64, lparam: u64) -> BOOL {
    user::send(h, msg, wparam, lparam, true);
    TRUE
}

extern "win64" fn PostMessageA(h: u64, msg: u32, wparam: u64, lparam: u64) -> BOOL {
    user::post(h, msg, wparam, lparam) as BOOL
}

pub(super) extern "win64" fn PostMessageW(h: u64, msg: u32, wparam: u64, lparam: u64) -> BOOL {
    user::post(h, msg, wparam, lparam) as BOOL
}

extern "win64" fn PostThreadMessageA(thread: u32, msg: u32, wparam: u64, lparam: u64) -> BOOL {
    user::post_to_thread(thread, Msg { message: msg, wparam, lparam, ..Msg::default() }) as BOOL
}

pub(super) extern "win64" fn PostThreadMessageW(
    thread: u32,
    msg: u32,
    wparam: u64,
    lparam: u64,
) -> BOOL {
    PostThreadMessageA(thread, msg, wparam, lparam)
}

extern "win64" fn PostQuitMessage(code: i32) {
    user::post_quit(code as i64 as u64);
}

/// `MSG`: hwnd, message, wParam, lParam, time, pt, lPrivate.
fn put_msg(p: u64, m: &Msg) {
    wr64(p, 0, m.hwnd);
    wr32(p, 8, m.message);
    wr32(p, 12, 0);
    wr64(p, 16, m.wparam);
    wr64(p, 24, m.lparam);
    wr32(p, 32, m.time);
    wr32(p, 36, m.pt.0 as u32);
    wr32(p, 40, m.pt.1 as u32);
    wr32(p, 44, m.private);
}

fn get_msg(p: u64) -> Msg {
    Msg {
        hwnd: rd64(p, 0),
        message: rd32(p, 8),
        wparam: rd64(p, 16),
        lparam: rd64(p, 24),
        time: rd32(p, 32),
        pt: (rd32(p, 36) as i32, rd32(p, 40) as i32),
        private: rd32(p, 44),
    }
}

fn get_message(p: u64, h: u64, min: u32, max: u32) -> BOOL {
    let filter = Filter { hwnd: h, min, max };
    let Some(m) = user::get_message(filter, true, true) else { return -1 };
    put_msg(p, &m);
    (m.message != wm::QUIT) as BOOL
}

extern "win64" fn GetMessageA(p: u64, h: u64, min: u32, max: u32) -> BOOL {
    get_message(p, h, min, max)
}

extern "win64" fn GetMessageW(p: u64, h: u64, min: u32, max: u32) -> BOOL {
    get_message(p, h, min, max)
}

fn peek_message(p: u64, h: u64, min: u32, max: u32, flags: u32) -> BOOL {
    let filter = Filter { hwnd: h, min, max };
    match user::get_message(filter, flags & 1 != 0, false) {
        Some(m) => {
            put_msg(p, &m);
            TRUE
        }
        None => FALSE,
    }
}

extern "win64" fn PeekMessageA(p: u64, h: u64, min: u32, max: u32, flags: u32) -> BOOL {
    peek_message(p, h, min, max, flags)
}

extern "win64" fn PeekMessageW(p: u64, h: u64, min: u32, max: u32, flags: u32) -> BOOL {
    peek_message(p, h, min, max, flags)
}

extern "win64" fn WaitMessage() -> BOOL {
    let filter = Filter { hwnd: 0, min: 0, max: 0 };
    if user::get_message(filter, false, false).is_none() {
        user::wait_for_messages(u64::MAX);
    }
    TRUE
}

/// `MsgWaitForMultipleObjects`: waits for messages (and, between checks,
/// for the objects). Returns `WAIT_OBJECT_0 + n` when messages are there.
extern "win64" fn MsgWaitForMultipleObjectsEx(
    n: u32,
    handles: *const u64,
    ms: u32,
    _mask: u32,
    _flags: u32,
) -> u32 {
    let start = user::now();
    loop {
        if n > 0 && !handles.is_null() {
            // SAFETY: the program's array of `n` handles.
            let hs = unsafe { core::slice::from_raw_parts(handles, n as usize) };
            for (i, &h) in hs.iter().enumerate() {
                if super::synch::poll(h) {
                    return i as u32;
                }
            }
        }
        let filter = Filter { hwnd: 0, min: 0, max: 0 };
        if user::get_message(filter, false, false).is_some() {
            return n;
        }
        let elapsed = user::now() - start;
        if ms != u32::MAX && elapsed >= ms as u64 {
            return 0x102; // WAIT_TIMEOUT
        }
        let left = if ms == u32::MAX { u64::MAX } else { ms as u64 - elapsed };
        // Objects are checked again at least every 10 ms.
        user::wait_for_messages(if n > 0 { left.min(10) } else { left });
    }
}

extern "win64" fn MsgWaitForMultipleObjects(
    n: u32,
    handles: *const u64,
    _all: BOOL,
    ms: u32,
    mask: u32,
) -> u32 {
    MsgWaitForMultipleObjectsEx(n, handles, ms, mask, 0)
}

extern "win64" fn GetQueueStatus(_flags: u32) -> u32 {
    let filter = Filter { hwnd: 0, min: 0, max: 0 };
    if user::get_message(filter, false, false).is_some() { 0x00ff_00ff } else { 0 }
}

extern "win64" fn TranslateMessage(p: u64) -> BOOL {
    user::translate(&get_msg(p)) as BOOL
}

extern "win64" fn DispatchMessageA(p: u64) -> i64 {
    user::dispatch(&get_msg(p), false)
}

extern "win64" fn DispatchMessageW(p: u64) -> i64 {
    user::dispatch(&get_msg(p), true)
}

extern "win64" fn IsDialogMessageA(h: u64, p: u64) -> BOOL {
    controls::is_dialog_message(h, &get_msg(p)) as BOOL
}

extern "win64" fn IsDialogMessageW(h: u64, p: u64) -> BOOL {
    controls::is_dialog_message(h, &get_msg(p)) as BOOL
}

extern "win64" fn GetMessagePos() -> u32 {
    let (x, y) = user::queue().last.pt;
    user::make_lparam(x, y) as u32
}

extern "win64" fn GetMessageTime() -> i32 {
    user::queue().last.time as i32
}

extern "win64" fn SetTimer(h: u64, id: u64, ms: u32, f: u64) -> u64 {
    user::set_timer(h, id, ms, f)
}

extern "win64" fn KillTimer(h: u64, id: u64) -> BOOL {
    user::kill_timer(h, id) as BOOL
}

// ---- Painting -------------------------------------------------------------------------

/// `PAINTSTRUCT`: hdc, fErase, rcPaint, fRestore, fIncUpdate, reserved.
extern "win64" fn BeginPaint(h: u64, ps: u64) -> u64 {
    let Some(w) = user::window(h) else { return 0 };
    let update = w.update.take().unwrap_or_else(|| w.client());
    let erase = core::mem::take(&mut w.erase);
    let unicode = w.unicode;
    let dc = gdi::new_dc(gdi::Target::Window { hwnd: h, whole: false });
    if let Some(d) = gdi::dc(dc) {
        d.paint = Some(update);
    }
    let erased = erase && user::send(h, wm::ERASEBKGND, dc, 0, unicode) != 0;
    if ps != 0 {
        wr64(ps, 0, dc);
        wr32(ps, 8, (erase && !erased) as u32);
        put_rect(ps + 12, update);
        wr32(ps, 28, 0);
        wr32(ps, 32, 0);
    }
    dc
}

extern "win64" fn EndPaint(_h: u64, ps: u64) -> BOOL {
    if ps != 0 {
        gdi::delete(rd64(ps, 0));
    }
    TRUE
}

extern "win64" fn GetDC(h: u64) -> u64 {
    gdi::new_dc(gdi::Target::Window { hwnd: if h == DESKTOP { 0 } else { h }, whole: false })
}

extern "win64" fn GetDCEx(h: u64, _clip: u64, _flags: u32) -> u64 {
    GetDC(h)
}

extern "win64" fn GetWindowDC(h: u64) -> u64 {
    gdi::new_dc(gdi::Target::Window { hwnd: if h == DESKTOP { 0 } else { h }, whole: true })
}

extern "win64" fn ReleaseDC(_h: u64, dc: u64) -> i32 {
    match gdi::dc(dc) {
        Some(d) if matches!(d.target, gdi::Target::Window { .. }) => gdi::delete(dc) as i32,
        _ => 0,
    }
}

extern "win64" fn InvalidateRect(h: u64, r: u64, erase: BOOL) -> BOOL {
    if h == 0 {
        for w in user::all() {
            user::invalidate(w, None, erase != 0);
        }
        return TRUE;
    }
    if !user::is_window(h) {
        return FALSE;
    }
    user::invalidate(h, get_rect(r), erase != 0);
    TRUE
}

extern "win64" fn ValidateRect(h: u64, r: u64) -> BOOL {
    user::validate(h, get_rect(r));
    TRUE
}

extern "win64" fn GetUpdateRect(h: u64, out: u64, _erase: BOOL) -> BOOL {
    let Some(w) = user::window(h) else { return FALSE };
    let u = w.update;
    if out != 0 {
        put_rect(out, u.unwrap_or_default());
    }
    u.is_some() as BOOL
}

const RDW_INVALIDATE: u32 = 0x1;
const RDW_ERASE: u32 = 0x4;
const RDW_VALIDATE: u32 = 0x8;
const RDW_UPDATENOW: u32 = 0x100;
const RDW_ERASENOW: u32 = 0x200;

extern "win64" fn RedrawWindow(h: u64, r: u64, _region: u64, flags: u32) -> BOOL {
    let targets = if h == 0 { user::all() } else { alloc::vec![h] };
    for w in targets {
        if flags & RDW_INVALIDATE != 0 {
            user::invalidate(w, get_rect(r), flags & RDW_ERASE != 0);
        }
        if flags & RDW_VALIDATE != 0 {
            user::validate(w, get_rect(r));
        }
        if flags & (RDW_UPDATENOW | RDW_ERASENOW) != 0 {
            user::update_now(w);
        }
    }
    user::flush();
    TRUE
}

/// The colour of a brush, or of a system colour given as index + 1 (as
/// in `WNDCLASS.hbrBackground`).
pub fn brush_colour(h: u64) -> Option<u32> {
    if h == 0 {
        return None;
    }
    if h <= 31 {
        return Some(gdi::pixel(sys_colour(h as u32 - 1)));
    }
    if let Some(i) = sys_brush_index(h) {
        return Some(gdi::pixel(sys_colour(i)));
    }
    match gdi::get(h) {
        Some(Object::Brush(c)) => *c,
        _ => None,
    }
}

extern "win64" fn FillRect(dc: u64, r: u64, brush: u64) -> i32 {
    let (Some(d), Some(colour)) = (gdi::dc(dc), brush_colour(brush)) else { return 0 };
    let (l, t, rr, b) = ltrb(r);
    d.fill_rect(l, t, rr, b, colour);
    1
}

pub(super) extern "win64" fn FrameRect(dc: u64, r: u64, brush: u64) -> i32 {
    let (Some(d), Some(colour)) = (gdi::dc(dc), brush_colour(brush)) else { return 0 };
    let (l, t, rr, b) = ltrb(r);
    if rr <= l || b <= t {
        return 1;
    }
    d.fill_rect(l, t, rr, t + 1, colour);
    d.fill_rect(l, b - 1, rr, b, colour);
    d.fill_rect(l, t, l + 1, b, colour);
    d.fill_rect(rr - 1, t, rr, b, colour);
    1
}

// DrawText formats.
const DT_CENTER: u32 = 0x1;
const DT_RIGHT: u32 = 0x2;
const DT_VCENTER: u32 = 0x4;
const DT_BOTTOM: u32 = 0x8;
const DT_WORDBREAK: u32 = 0x10;
const DT_SINGLELINE: u32 = 0x20;
const DT_CALCRECT: u32 = 0x400;
const DT_NOPREFIX: u32 = 0x800;

/// `DrawText`: lines (broken at new lines, and at spaces with
/// `DT_WORDBREAK`) aligned in the rectangle. Returns the text height.
fn draw_text(dc: u64, text: &str, r: u64, format: u32) -> i32 {
    let Some(d) = gdi::dc(dc) else { return 0 };
    let face = d.face();
    let font = gdi::face(face);
    let (l, t, rr, b) = ltrb(r);
    let text: String = if format & DT_NOPREFIX == 0 {
        // "&x" underlines x (shown plain here), "&&" is "&".
        let mut out = String::new();
        let mut chars = text.chars().peekable();
        while let Some(c) = chars.next() {
            if c == '&' {
                if chars.peek() == Some(&'&') {
                    chars.next();
                    out.push('&');
                }
                continue;
            }
            out.push(c);
        }
        out
    } else {
        text.into()
    };
    let width = rr - l;
    let mut lines: Vec<String> = Vec::new();
    let paragraphs: Vec<&str> = if format & DT_SINGLELINE != 0 {
        alloc::vec![text.as_str()]
    } else {
        text.split('\n').map(|s| s.trim_end_matches('\r')).collect()
    };
    for p in paragraphs {
        if format & DT_WORDBREAK != 0 && format & DT_SINGLELINE == 0 {
            let mut line = String::new();
            for word in p.split(' ') {
                let candidate = if line.is_empty() {
                    String::from(word)
                } else {
                    alloc::format!("{line} {word}")
                };
                if !line.is_empty() && gdi::text_width(face, &candidate) > width {
                    lines.push(core::mem::take(&mut line));
                    line = word.into();
                } else {
                    line = candidate;
                }
            }
            lines.push(line);
        } else {
            lines.push(p.into());
        }
    }
    let lh = font.line_height;
    let height = lh * lines.len() as i32;
    if format & DT_CALCRECT != 0 {
        let w = lines.iter().map(|s| gdi::text_width(face, s)).max().unwrap_or(0);
        put_ltrb(r, l, t, l + w, t + height);
        return height;
    }
    let mut y = t;
    if format & DT_SINGLELINE != 0 {
        if format & DT_VCENTER != 0 {
            y = t + (b - t - lh) / 2;
        } else if format & DT_BOTTOM != 0 {
            y = b - lh;
        }
    }
    let saved = d.text_align;
    d.text_align = 0;
    for line in &lines {
        let w = gdi::text_width(face, line);
        let x = if format & DT_CENTER != 0 {
            l + (width - w) / 2
        } else if format & DT_RIGHT != 0 {
            rr - w
        } else {
            l
        };
        d.text_out(x, y, line, None);
        y += lh;
    }
    d.text_align = saved;
    height
}

extern "win64" fn DrawTextA(dc: u64, text: u64, n: i32, r: u64, format: u32) -> i32 {
    let s = text_arg(text, n, false);
    draw_text(dc, &s, r, format)
}

extern "win64" fn DrawTextW(dc: u64, text: u64, n: i32, r: u64, format: u32) -> i32 {
    let s = text_arg(text, n, true);
    draw_text(dc, &s, r, format)
}

/// A string given with a length (-1: NUL-terminated).
pub fn text_arg(p: u64, n: i32, unicode: bool) -> String {
    if n < 0 {
        return read_text(p, unicode);
    }
    // SAFETY: the program's string of `n` characters.
    unsafe {
        if unicode {
            super::utf16_to_string(core::slice::from_raw_parts(p as *const u16, n as usize))
        } else {
            String::from_utf8_lossy(core::slice::from_raw_parts(p as *const u8, n as usize))
                .into_owned()
        }
    }
}

// ---- Rectangles ------------------------------------------------------------------------

extern "win64" fn SetRect(p: u64, l: i32, t: i32, r: i32, b: i32) -> BOOL {
    put_ltrb(p, l, t, r, b);
    TRUE
}

extern "win64" fn SetRectEmpty(p: u64) -> BOOL {
    put_ltrb(p, 0, 0, 0, 0);
    TRUE
}

extern "win64" fn CopyRect(dst: u64, src: u64) -> BOOL {
    let (l, t, r, b) = ltrb(src);
    put_ltrb(dst, l, t, r, b);
    TRUE
}

extern "win64" fn InflateRect(p: u64, dx: i32, dy: i32) -> BOOL {
    let (l, t, r, b) = ltrb(p);
    put_ltrb(p, l - dx, t - dy, r + dx, b + dy);
    TRUE
}

extern "win64" fn OffsetRect(p: u64, dx: i32, dy: i32) -> BOOL {
    let (l, t, r, b) = ltrb(p);
    put_ltrb(p, l + dx, t + dy, r + dx, b + dy);
    TRUE
}

extern "win64" fn IsRectEmpty(p: u64) -> BOOL {
    let (l, t, r, b) = ltrb(p);
    (r <= l || b <= t) as BOOL
}

extern "win64" fn EqualRect(a: u64, b: u64) -> BOOL {
    (ltrb(a) == ltrb(b)) as BOOL
}

/// `PtInRect` takes the POINT by value (8 bytes in a register).
extern "win64" fn PtInRect(p: u64, pt: u64) -> BOOL {
    let (x, y) = (pt as u32 as i32, (pt >> 32) as u32 as i32);
    let (l, t, r, b) = ltrb(p);
    (x >= l && x < r && y >= t && y < b) as BOOL
}

extern "win64" fn IntersectRect(out: u64, a: u64, b: u64) -> BOOL {
    let (al, at, ar, ab) = ltrb(a);
    let (bl, bt, br, bb) = ltrb(b);
    let (l, t, r, bo) = (al.max(bl), at.max(bt), ar.min(br), ab.min(bb));
    if r <= l || bo <= t {
        put_ltrb(out, 0, 0, 0, 0);
        return FALSE;
    }
    put_ltrb(out, l, t, r, bo);
    TRUE
}

extern "win64" fn UnionRect(out: u64, a: u64, b: u64) -> BOOL {
    let empty = |r: (i32, i32, i32, i32)| r.2 <= r.0 || r.3 <= r.1;
    let (ra, rb) = (ltrb(a), ltrb(b));
    let u = match (empty(ra), empty(rb)) {
        (true, true) => (0, 0, 0, 0),
        (true, false) => rb,
        (false, true) => ra,
        (false, false) => (ra.0.min(rb.0), ra.1.min(rb.1), ra.2.max(rb.2), ra.3.max(rb.3)),
    };
    put_ltrb(out, u.0, u.1, u.2, u.3);
    (!empty(u)) as BOOL
}

// ---- Input -------------------------------------------------------------------------------

extern "win64" fn GetKeyState(vk: i32) -> i16 {
    if user::key_down(vk as u32) { -0x8000 } else { 0 }
}

extern "win64" fn GetAsyncKeyState(vk: i32) -> i16 {
    GetKeyState(vk)
}

extern "win64" fn GetCursorPos(p: u64) -> BOOL {
    let (x, y) = user::cursor();
    wr32(p, 0, x as u32);
    wr32(p, 4, y as u32);
    TRUE
}

extern "win64" fn GetDoubleClickTime() -> u32 {
    500
}

extern "win64" fn MessageBeep(_kind: u32) -> BOOL {
    TRUE
}

// ---- System information --------------------------------------------------------------

/// `GetSystemMetrics`, for the DPI variants too.
pub(crate) fn system_metrics(index: i32) -> i32 {
    GetSystemMetrics(index)
}

extern "win64" fn GetSystemMetrics(index: i32) -> i32 {
    let (sw, sh) = user::screen_size();
    match index {
        0 | 16 | 61 | 78 => sw, // SM_CXSCREEN, CXFULLSCREEN, CXMAXIMIZED, CXVIRTUALSCREEN
        1 | 17 | 62 | 79 => sh, // SM_CYSCREEN, ...
        2 | 3 | 9 | 10 | 20 | 21 => scroll::SIZE, // scroll bar parts
        4 => libfoddi::display::TITLE_HEIGHT, // SM_CYCAPTION
        5..=8 => 1,             // borders and dialog frames
        11..=14 => 32,          // SM_CXICON.. SM_CYCURSOR
        15 => menus::BAR_HEIGHT, // SM_CYMENU
        19 => 1,                // SM_MOUSEPRESENT
        28 | 29 => 120,         // SM_CXMIN, SM_CYMIN
        32 | 33 => 4,           // SM_CXFRAME, SM_CYFRAME
        36 | 37 => 4,           // SM_CXDOUBLECLK
        43 => 3,                // SM_CMOUSEBUTTONS
        49 | 50 => 16,          // SM_CXSMICON
        75 => 1,                // SM_MOUSEWHEELPRESENT
        76 | 77 => 0,           // SM_XVIRTUALSCREEN
        80 | 81 => 1,           // SM_CMONITORS, SM_SAMEDISPLAYFORMAT
        _ => 0,
    }
}

/// System colours (`COLORREF`), a light theme close to Windows' default.
pub fn sys_colour(i: u32) -> u32 {
    match i {
        0 => 0xc8c8c8,                   // COLOR_SCROLLBAR
        1 => 0x000000,                   // COLOR_BACKGROUND
        2 | 27 => 0xd1b499,              // active caption
        3 | 28 => 0xdbcdbf,              // inactive caption
        4 | 15 | 25 | 30 => 0xf0f0f0,    // menu, button face, menu bar
        5 => 0xffffff,                   // COLOR_WINDOW
        6 => 0x646464,                   // COLOR_WINDOWFRAME
        7 | 8 | 9 | 18 | 23 => 0x000000, // texts
        10 | 11 => 0xb4b4b4,             // borders
        12 => 0xababab,                  // COLOR_APPWORKSPACE
        13 => 0xd77800,                  // COLOR_HIGHLIGHT
        14 => 0xffffff,                  // COLOR_HIGHLIGHTTEXT
        16 => 0xa0a0a0,                  // COLOR_BTNSHADOW
        17 => 0x6d6d6d,                  // COLOR_GRAYTEXT
        19 => 0x000000,                  // COLOR_INACTIVECAPTIONTEXT
        20 => 0xffffff,                  // COLOR_BTNHIGHLIGHT
        21 => 0x696969,                  // COLOR_3DDKSHADOW
        22 => 0xe3e3e3,                  // COLOR_3DLIGHT
        24 => 0xe1ffff,                  // COLOR_INFOBK
        26 => 0xcc6600,                  // COLOR_HOTLIGHT
        29 => 0xff9933,                  // COLOR_MENUHILIGHT
        _ => 0,
    }
}

extern "win64" fn GetSysColor(i: i32) -> u32 {
    sys_colour(i as u32)
}

/// System colour brushes: made on first use, never deleted.
struct SysBrushes(core::cell::UnsafeCell<[u64; 31]>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for SysBrushes {}

static SYS_BRUSHES: SysBrushes = SysBrushes(core::cell::UnsafeCell::new([0; 31]));

fn sys_brushes() -> &'static mut [u64; 31] {
    // SAFETY: see `SysBrushes`; no reference is kept across calls.
    unsafe { &mut *SYS_BRUSHES.0.get() }
}

fn sys_brush_index(h: u64) -> Option<u32> {
    sys_brushes().iter().position(|&b| b == h && b != 0).map(|i| i as u32)
}

pub(super) extern "win64" fn GetSysColorBrush(i: i32) -> u64 {
    let Some(slot) = sys_brushes().get_mut(i as usize) else { return 0 };
    if *slot == 0 {
        *slot = gdi::add(Object::Brush(Some(gdi::pixel(sys_colour(i as u32)))));
    }
    *slot
}

const SPI_GETNONCLIENTMETRICS: u32 = 0x29;
const SPI_GETWORKAREA: u32 = 0x30;

fn system_parameters(action: u32, _param: u32, out: u64, unicode: bool) -> BOOL {
    match action {
        SPI_GETWORKAREA => {
            let r = crate::winpos::work_area();
            put_ltrb(out, r.x, r.y, r.x + r.w, r.y + r.h);
            TRUE
        }
        SPI_GETNONCLIENTMETRICS => {
            // NONCLIENTMETRICS: cbSize, then metrics and five LOGFONTs; the
            // fonts are left as the default (all zero but the height).
            let size = rd32(out, 0) as usize;
            // SAFETY: the program's structure of `size` bytes.
            unsafe { core::ptr::write_bytes((out + 4) as *mut u8, 0, size.saturating_sub(4)) };
            let lf = if unicode { 92 } else { 60 };
            // iBorderWidth.. iMenuHeight: 9 ints, then LOGFONTs at
            // lfCaptionFont (offset 24), lfSmCaptionFont, lfMenuFont,
            // lfStatusFont, lfMessageFont.
            wr32(out, 4, 1);
            wr32(out, 8, 16);
            wr32(out, 12, 16);
            wr32(out, 16, 16);
            wr32(out, 20, libfoddi::display::TITLE_HEIGHT as u32);
            let mut at = 24u64;
            for i in 0..5 {
                if i == 1 {
                    // iSmCaptionWidth, iSmCaptionHeight after the caption font.
                    at += lf + 8;
                    continue;
                }
                if at + lf <= size as u64 {
                    wr32(out, at, (-14i32) as u32);
                    wr32(out, at + 16, 400);
                }
                at += lf;
                if i == 2 {
                    at += 8; // iMenuWidth, iMenuHeight
                }
            }
            TRUE
        }
        _ => FALSE,
    }
}

extern "win64" fn SystemParametersInfoA(action: u32, param: u32, out: u64, _ini: u32) -> BOOL {
    system_parameters(action, param, out, false)
}

/// `SystemParametersInfoW`, for `SystemParametersInfoForDpi`.
pub(crate) fn system_parameters_w(action: u32, param: u32, out: u64, ini: u32) -> BOOL {
    SystemParametersInfoW(action, param, out, ini)
}

extern "win64" fn SystemParametersInfoW(action: u32, param: u32, out: u64, _ini: u32) -> BOOL {
    system_parameters(action, param, out, true)
}

extern "win64" fn GetDpiForSystem() -> u32 {
    96
}

extern "win64" fn GetDpiForWindow(_h: u64) -> u32 {
    96
}

extern "win64" fn SetProcessDPIAware() -> BOOL {
    super::winposapi::set_awareness((-2i64) as u64);
    TRUE
}

extern "win64" fn SetProcessDpiAwarenessContext(ctx: u64) -> BOOL {
    super::winposapi::set_awareness(ctx) as BOOL
}

extern "win64" fn IsProcessDPIAware() -> BOOL {
    (super::winposapi::awareness_of(super::winposapi::awareness()) > 0) as BOOL
}

// ---- Message boxes -------------------------------------------------------------------

/// `MessageBox`: a dialog on the display. Without a display (programs
/// started by init, tests) it is written to the log and answered with its
/// first button (OK, Yes, Retry or Abort), so programs go on.
pub(crate) fn message_box(owner: u64, text: &str, caption: &str, kind: u32) -> i32 {
    println!("winrun: {} message box '{caption}': {text}", process::get().name);
    if user::has_display() {
        let lang = foddi_locale::Lang::from_index(libfoddi::start_args()[1] & 0xff);
        return controls::message_box(owner, text, caption, kind, lang) as i32;
    }
    match kind & 0xf {
        2 => 3,     // MB_ABORTRETRYIGNORE: IDABORT
        3 | 4 => 6, // MB_YESNO(CANCEL): IDYES
        5 => 4,     // MB_RETRYCANCEL: IDRETRY
        6 => 2,     // MB_CANCELTRYCONTINUE: IDCANCEL
        _ => 1,     // IDOK
    }
}

extern "win64" fn MessageBoxA(h: u64, text: u64, caption: u64, kind: u32) -> i32 {
    message_box(h, &read_text(text, false), &read_text(caption, false), kind)
}

extern "win64" fn MessageBoxW(h: u64, text: u64, caption: u64, kind: u32) -> i32 {
    message_box(h, &read_text(text, true), &read_text(caption, true), kind)
}

extern "win64" fn MessageBoxExA(h: u64, text: u64, caption: u64, kind: u32, _lang: u16) -> i32 {
    MessageBoxA(h, text, caption, kind)
}

extern "win64" fn MessageBoxExW(h: u64, text: u64, caption: u64, kind: u32, _lang: u16) -> i32 {
    MessageBoxW(h, text, caption, kind)
}

// ---- Strings -------------------------------------------------------------------------

/// `CharUpper`/`CharLower`: a string, or one character in the low word.
fn change_case(p: u64, upper: bool, unicode: bool) -> u64 {
    let conv = |c: char| -> char {
        let mut it: alloc::vec::Vec<char> =
            if upper { c.to_uppercase().collect() } else { c.to_lowercase().collect() };
        if it.len() == 1 { it.pop().unwrap_or(c) } else { c }
    };
    if p < 0x1_0000 {
        let c = char::from_u32(p as u32).map_or(p as u32, |c| conv(c) as u32);
        return c as u64;
    }
    // SAFETY: the program's NUL-terminated string, changed in place.
    unsafe {
        if unicode {
            let mut q = p as *mut u16;
            while *q != 0 {
                if let Some(c) = char::from_u32(*q as u32) {
                    let n = conv(c) as u32;
                    if n < 0x1_0000 {
                        *q = n as u16;
                    }
                }
                q = q.add(1);
            }
        } else {
            let mut q = p as *mut u8;
            while *q != 0 {
                *q = if upper { (*q).to_ascii_uppercase() } else { (*q).to_ascii_lowercase() };
                q = q.add(1);
            }
        }
    }
    p
}

extern "win64" fn CharUpperA(p: u64) -> u64 {
    change_case(p, true, false)
}

extern "win64" fn CharUpperW(p: u64) -> u64 {
    change_case(p, true, true)
}

extern "win64" fn CharLowerA(p: u64) -> u64 {
    change_case(p, false, false)
}

extern "win64" fn CharLowerW(p: u64) -> u64 {
    change_case(p, false, true)
}

extern "win64" fn CharNextA(p: *const u8) -> *const u8 {
    // SAFETY: the program's NUL-terminated UTF-8 string.
    unsafe {
        if *p == 0 {
            return p;
        }
        let mut q = p.add(1);
        while *q & 0xc0 == 0x80 {
            q = q.add(1);
        }
        q
    }
}

extern "win64" fn CharNextW(p: *const u16) -> *const u16 {
    // SAFETY: the program's NUL-terminated string.
    unsafe { if *p == 0 { p } else { p.add(1) } }
}

/// `wsprintfA`/`wvsprintfA`: printf formatting into a buffer of at most
/// 1024 bytes.
extern "win64" fn wvsprintfA(dst: *mut u8, fmt: *const u8, args: *const u64) -> i32 {
    super::msvcrt::print_to(dst, 1024, fmt, args, true)
}

/// `wsprintfW`: the format is UTF-16 and "%s"/"%c" take wide strings and
/// characters ("%S"/"%C" narrow ones): converted to the narrow form the
/// formatter reads, then back.
extern "win64" fn wvsprintfW(dst: *mut u16, fmt: *const u16, args: *const u64) -> i32 {
    // SAFETY: the program's NUL-terminated format.
    let f = super::utf16_to_string(unsafe { super::wstr(fmt) });
    let mut narrow = String::new();
    let mut chars = f.chars().peekable();
    while let Some(c) = chars.next() {
        narrow.push(c);
        if c != '%' {
            continue;
        }
        if chars.peek() == Some(&'%') {
            narrow.push(chars.next().unwrap_or('%'));
            continue;
        }
        // Flags, width, precision and size: copied; then the conversion.
        let mut sized = false;
        while let Some(&n) = chars.peek() {
            if "-+ #0123456789.*".contains(n) {
                narrow.push(n);
                chars.next();
            } else if "hlwI".contains(n) {
                sized = true;
                narrow.push(n);
                chars.next();
            } else {
                break;
            }
        }
        match chars.next() {
            Some(c @ ('s' | 'c')) => {
                if !sized {
                    narrow.push('l');
                }
                narrow.push(c);
            }
            Some('S') => narrow.push_str("hs"),
            Some('C') => narrow.push_str("hc"),
            Some(c) => narrow.push(c),
            None => {}
        }
    }
    narrow.push('\0');
    let mut out = [0u8; 4096];
    let n = super::msvcrt::print_to(out.as_mut_ptr(), out.len(), narrow.as_ptr(), args, true);
    let text = String::from_utf8_lossy(&out[..(n.max(0) as usize).min(out.len() - 1)]).into_owned();
    user::write_text(&text, dst as u64, 1024, true) as i32
}

variadic!(wsprintfA, 2, wvsprintfA);
variadic!(wsprintfW, 2, wvsprintfW);

// ---- Resources -------------------------------------------------------------------------

/// `LoadString`: with a buffer of 0 characters (W only), stores a pointer to
/// the read-only string itself and returns its length.
fn load_string(instance: u64, id: u32, buf: u64, cap: i32, unicode: bool) -> i32 {
    let Some((at, len)) = resources::string(instance, id) else {
        if buf != 0 && cap > 0 {
            user::write_text("", buf, cap as usize, unicode);
        }
        process::set_last_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
        return 0;
    };
    if unicode && cap == 0 && buf != 0 {
        wr64(buf, 0, at);
        return len as i32;
    }
    // SAFETY: the counted string inside the mapped resource section.
    let units = unsafe { core::slice::from_raw_parts(at as *const u16, len) };
    let s = super::utf16_to_string(units);
    user::write_text(&s, buf, cap.max(0) as usize, unicode) as i32
}

extern "win64" fn LoadStringA(instance: u64, id: u32, buf: u64, cap: i32) -> i32 {
    load_string(instance, id, buf, cap, false)
}

extern "win64" fn LoadStringW(instance: u64, id: u32, buf: u64, cap: i32) -> i32 {
    load_string(instance, id, buf, cap, true)
}

// ---- Dialogs ---------------------------------------------------------------------------

fn dialog_template(instance: u64, name: u64, unicode: bool) -> u64 {
    let id = Id::from_arg(name, unicode);
    resources::find(instance, &Id::Num(resources::RT_DIALOG), &id, None)
        .and_then(|r| resources::data(r, instance))
        .map_or(0, |(at, _)| at)
}

extern "win64" fn CreateDialogIndirectParamW(
    instance: u64,
    template: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> u64 {
    if template == 0 {
        return 0;
    }
    controls::create_dialog(instance, template, owner, f, param)
}

extern "win64" fn CreateDialogIndirectParamA(
    instance: u64,
    template: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> u64 {
    CreateDialogIndirectParamW(instance, template, owner, f, param)
}

extern "win64" fn CreateDialogParamW(
    instance: u64,
    name: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> u64 {
    CreateDialogIndirectParamW(instance, dialog_template(instance, name, true), owner, f, param)
}

extern "win64" fn CreateDialogParamA(
    instance: u64,
    name: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> u64 {
    CreateDialogIndirectParamW(instance, dialog_template(instance, name, false), owner, f, param)
}

extern "win64" fn DialogBoxIndirectParamW(
    instance: u64,
    template: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> i64 {
    if template == 0 {
        return -1;
    }
    let h = controls::create_dialog(instance, template, owner, f, param);
    if h == 0 {
        return -1;
    }
    controls::run_modal(h)
}

extern "win64" fn DialogBoxIndirectParamA(
    instance: u64,
    template: u64,
    owner: u64,
    f: u64,
    param: u64,
) -> i64 {
    DialogBoxIndirectParamW(instance, template, owner, f, param)
}

extern "win64" fn DialogBoxParamW(instance: u64, name: u64, owner: u64, f: u64, param: u64) -> i64 {
    DialogBoxIndirectParamW(instance, dialog_template(instance, name, true), owner, f, param)
}

extern "win64" fn DialogBoxParamA(instance: u64, name: u64, owner: u64, f: u64, param: u64) -> i64 {
    DialogBoxIndirectParamW(instance, dialog_template(instance, name, false), owner, f, param)
}

extern "win64" fn EndDialog(h: u64, result: i64) -> BOOL {
    controls::end_dialog(h, result) as BOOL
}

extern "win64" fn DefDlgProcA(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    controls::def_dlg_proc(h, msg, wparam, lparam, false)
}

extern "win64" fn DefDlgProcW(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    controls::def_dlg_proc(h, msg, wparam, lparam, true)
}

fn dlg_item(h: u64, id: i32) -> u64 {
    GetDlgItem(h, id)
}

extern "win64" fn GetDlgItemTextA(h: u64, id: i32, buf: u64, cap: i32) -> u32 {
    GetWindowTextA(dlg_item(h, id), buf, cap) as u32
}

extern "win64" fn GetDlgItemTextW(h: u64, id: i32, buf: u64, cap: i32) -> u32 {
    GetWindowTextW(dlg_item(h, id), buf, cap) as u32
}

extern "win64" fn SetDlgItemTextA(h: u64, id: i32, text: u64) -> BOOL {
    SetWindowTextA(dlg_item(h, id), text)
}

extern "win64" fn SetDlgItemTextW(h: u64, id: i32, text: u64) -> BOOL {
    SetWindowTextW(dlg_item(h, id), text)
}

extern "win64" fn GetDlgItemInt(h: u64, id: i32, ok: *mut BOOL, signed: BOOL) -> u32 {
    let text = user::window(dlg_item(h, id)).map(|w| String::from(w.text.trim()));
    let value = text.as_deref().and_then(|t| {
        if signed != 0 { t.parse::<i32>().ok().map(|v| v as u32) } else { t.parse::<u32>().ok() }
    });
    if !ok.is_null() {
        // SAFETY: the program's BOOL.
        unsafe { *ok = value.is_some() as BOOL };
    }
    value.unwrap_or(0)
}

extern "win64" fn SetDlgItemInt(h: u64, id: i32, value: u32, signed: BOOL) -> BOOL {
    let text =
        if signed != 0 { alloc::format!("{}", value as i32) } else { alloc::format!("{value}") };
    let buf = user::encode(&text, true);
    SetWindowTextW(dlg_item(h, id), buf.as_ptr() as u64)
}

extern "win64" fn CheckDlgButton(h: u64, id: i32, check: u32) -> BOOL {
    user::send(dlg_item(h, id), controls::BM_SETCHECK, check as u64, 0, true);
    TRUE
}

extern "win64" fn IsDlgButtonChecked(h: u64, id: i32) -> u32 {
    user::send(dlg_item(h, id), controls::BM_GETCHECK, 0, 0, true) as u32
}

extern "win64" fn CheckRadioButton(h: u64, first: i32, last: i32, check: i32) -> BOOL {
    for id in first..=last {
        user::send(dlg_item(h, id), controls::BM_SETCHECK, (id == check) as u64, 0, true);
    }
    TRUE
}

extern "win64" fn SendDlgItemMessageA(h: u64, id: i32, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::send(dlg_item(h, id), msg, wparam, lparam, false)
}

extern "win64" fn SendDlgItemMessageW(h: u64, id: i32, msg: u32, wparam: u64, lparam: u64) -> i64 {
    user::send(dlg_item(h, id), msg, wparam, lparam, true)
}

/// `MapDialogRect`: dialog units of the default font to pixels.
extern "win64" fn MapDialogRect(_h: u64, r: u64) -> BOOL {
    let face = gdi::DEFAULT_FACE;
    let w = gdi::text_width(face, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz");
    let (bx, by) = ((w / 26 + 1) / 2, gdi::face(face).line_height);
    let (l, t, rr, b) = ltrb(r);
    put_ltrb(r, l * bx / 4, t * by / 8, rr * bx / 4, b * by / 8);
    TRUE
}

// ---- Clipboard -------------------------------------------------------------------------

use crate::clipboard;
use crate::memory::HEAP;

extern "win64" fn OpenClipboard(owner: u64) -> BOOL {
    clipboard::open(owner) as BOOL
}

extern "win64" fn CloseClipboard() -> BOOL {
    clipboard::close() as BOOL
}

extern "win64" fn EmptyClipboard() -> BOOL {
    if !clipboard::is_open() {
        process::set_last_error(1418); // ERROR_CLIPBOARD_NOT_OPEN
        return FALSE;
    }
    for block in clipboard::empty() {
        HEAP.free(block as *mut u8);
    }
    TRUE
}

/// `SetClipboardData`: the clipboard takes the block (copied here, then
/// freed, as the system owns it after the call).
extern "win64" fn SetClipboardData(format: u32, mem: u64) -> u64 {
    if !clipboard::is_open() || mem == 0 {
        return 0;
    }
    if crate::jobs::ui_forbids(crate::jobs::UI_WRITE_CLIPBOARD) {
        process::set_last_error(super::error::ACCESS_DENIED);
        return 0;
    }
    let Some(size) = HEAP.size(mem as *mut u8) else { return 0 };
    // SAFETY: the program's global block of `size` bytes.
    let data = unsafe { core::slice::from_raw_parts(mem as *const u8, size as usize) }.to_vec();
    clipboard::set(format, data);
    HEAP.free(mem as *mut u8);
    mem
}

extern "win64" fn GetClipboardData(format: u32) -> u64 {
    if !clipboard::is_open() {
        return 0;
    }
    if crate::jobs::ui_forbids(crate::jobs::UI_READ_CLIPBOARD) {
        process::set_last_error(super::error::ACCESS_DENIED);
        return 0;
    }
    let Some(data) = clipboard::get(format) else { return 0 };
    let p = HEAP.alloc(data.len().max(1) as u64);
    if p.is_null() {
        return 0;
    }
    // SAFETY: a fresh block of at least `data.len()` bytes.
    unsafe { core::ptr::copy_nonoverlapping(data.as_ptr(), p, data.len()) };
    clipboard::remember(p as u64);
    p as u64
}

extern "win64" fn IsClipboardFormatAvailable(format: u32) -> BOOL {
    clipboard::has(format) as BOOL
}

extern "win64" fn CountClipboardFormats() -> i32 {
    clipboard::formats().len() as i32
}

extern "win64" fn EnumClipboardFormats(format: u32) -> u32 {
    let all = clipboard::formats();
    match format {
        0 => all.first().copied().unwrap_or(0),
        f => all.iter().position(|&x| x == f).and_then(|i| all.get(i + 1)).copied().unwrap_or(0),
    }
}

extern "win64" fn RegisterClipboardFormatA(name: u64) -> u32 {
    clipboard::register(&read_text(name, false))
}

extern "win64" fn RegisterClipboardFormatW(name: u64) -> u32 {
    clipboard::register(&read_text(name, true))
}

extern "win64" fn GetClipboardSequenceNumber() -> u32 {
    clipboard::sequence()
}

extern "win64" fn GetClipboardOwner() -> u64 {
    clipboard::owner()
}

extern "win64" fn GetOpenClipboardWindow() -> u64 {
    if clipboard::is_open() { clipboard::owner() } else { 0 }
}

// ---- Menus -----------------------------------------------------------------------------

const MF_BITMAP: u32 = 0x4;
const MF_OWNERDRAW: u32 = 0x100;
const TPM_RETURNCMD: u32 = 0x100;
const RT_MENU: u16 = 4;
const RT_ACCELERATOR: u16 = 9;
/// What an item's flags keep (`MF_*` state and kind bits).
const MF_KEEP: u32 = menus::MF_GRAYED
    | menus::MF_DISABLED
    | menus::MF_CHECKED
    | menus::MF_POPUP
    | menus::MF_SEPARATOR;

extern "win64" fn CreateMenu() -> u64 {
    menus::create()
}

extern "win64" fn CreatePopupMenu() -> u64 {
    menus::create()
}

extern "win64" fn DestroyMenu(h: u64) -> BOOL {
    menus::destroy(h) as BOOL
}

extern "win64" fn IsMenu(h: u64) -> BOOL {
    menus::is_menu(h) as BOOL
}

/// The item that `AppendMenu`, `InsertMenu` and `ModifyMenu` describe.
fn new_item(flags: u32, id: u64, item: u64, unicode: bool) -> menus::Item {
    let text = if flags & (menus::MF_SEPARATOR | MF_BITMAP | MF_OWNERDRAW) != 0 || item == 0 {
        String::new()
    } else {
        read_text(item, unicode)
    };
    menus::Item { flags: flags & MF_KEEP, id, text, data: 0 }
}

fn insert_menu(h: u64, pos: u32, flags: u32, id: u64, item: u64, unicode: bool) -> BOOL {
    let new = new_item(flags, id, item, unicode);
    if pos == u32::MAX {
        let Some(m) = menus::get(h) else { return FALSE };
        m.items.push(new);
        return TRUE;
    }
    let by_position = flags & menus::MF_BYPOSITION != 0;
    if by_position {
        let Some(m) = menus::get(h) else { return FALSE };
        let at = (pos as usize).min(m.items.len());
        m.items.insert(at, new);
        return TRUE;
    }
    let Some((menu, i)) = menus::find(h, pos, false) else { return FALSE };
    let Some(m) = menus::get(menu) else { return FALSE };
    m.items.insert(i, new);
    TRUE
}

extern "win64" fn AppendMenuA(h: u64, flags: u32, id: u64, item: u64) -> BOOL {
    insert_menu(h, u32::MAX, flags, id, item, false)
}

extern "win64" fn AppendMenuW(h: u64, flags: u32, id: u64, item: u64) -> BOOL {
    insert_menu(h, u32::MAX, flags, id, item, true)
}

extern "win64" fn InsertMenuA(h: u64, pos: u32, flags: u32, id: u64, item: u64) -> BOOL {
    insert_menu(h, pos, flags, id, item, false)
}

extern "win64" fn InsertMenuW(h: u64, pos: u32, flags: u32, id: u64, item: u64) -> BOOL {
    insert_menu(h, pos, flags, id, item, true)
}

/// The item `item` names (`MF_BYPOSITION` in `flags`, else a command id).
fn menu_item(h: u64, item: u32, flags: u32) -> Option<&'static mut menus::Item> {
    let (menu, i) = menus::find(h, item, flags & menus::MF_BYPOSITION != 0)?;
    menus::get(menu)?.items.get_mut(i)
}

fn modify_menu(h: u64, pos: u32, flags: u32, id: u64, item: u64, unicode: bool) -> BOOL {
    let new = new_item(flags, id, item, unicode);
    let Some(it) = menu_item(h, pos, flags) else { return FALSE };
    let data = it.data;
    *it = menus::Item { data, ..new };
    TRUE
}

extern "win64" fn ModifyMenuA(h: u64, pos: u32, flags: u32, id: u64, item: u64) -> BOOL {
    modify_menu(h, pos, flags, id, item, false)
}

extern "win64" fn ModifyMenuW(h: u64, pos: u32, flags: u32, id: u64, item: u64) -> BOOL {
    modify_menu(h, pos, flags, id, item, true)
}

fn remove_menu(h: u64, pos: u32, flags: u32, destroy: bool) -> BOOL {
    let Some((menu, i)) = menus::find(h, pos, flags & menus::MF_BYPOSITION != 0) else {
        return FALSE;
    };
    let Some(m) = menus::get(menu) else { return FALSE };
    let it = m.items.remove(i);
    if destroy && it.flags & menus::MF_POPUP != 0 {
        menus::destroy(it.id);
    }
    TRUE
}

extern "win64" fn RemoveMenu(h: u64, pos: u32, flags: u32) -> BOOL {
    remove_menu(h, pos, flags, false)
}

extern "win64" fn DeleteMenu(h: u64, pos: u32, flags: u32) -> BOOL {
    remove_menu(h, pos, flags, true)
}

extern "win64" fn GetMenu(h: u64) -> u64 {
    user::window(h).filter(|w| w.parent == 0 && menus::is_menu(w.id)).map_or(0, |w| w.id)
}

extern "win64" fn SetMenu(h: u64, menu: u64) -> BOOL {
    if menu != 0 && !menus::is_menu(menu) {
        return FALSE;
    }
    user::set_menu(h, menu) as BOOL
}

extern "win64" fn DrawMenuBar(h: u64) -> BOOL {
    menus::draw_bar(h);
    TRUE
}

extern "win64" fn GetSystemMenu(_h: u64, _revert: BOOL) -> u64 {
    0
}

extern "win64" fn GetSubMenu(h: u64, pos: i32) -> u64 {
    let Some(m) = menus::get(h) else { return 0 };
    m.items.get(pos as usize).filter(|i| i.flags & menus::MF_POPUP != 0).map_or(0, |i| i.id)
}

extern "win64" fn GetMenuItemCount(h: u64) -> i32 {
    menus::get(h).map_or(-1, |m| m.items.len() as i32)
}

extern "win64" fn GetMenuItemID(h: u64, pos: i32) -> u32 {
    let Some(m) = menus::get(h) else { return u32::MAX };
    match m.items.get(pos as usize) {
        Some(i) if i.flags & menus::MF_POPUP == 0 => i.id as u32,
        _ => u32::MAX,
    }
}

extern "win64" fn EnableMenuItem(h: u64, item: u32, flags: u32) -> i32 {
    let Some(it) = menu_item(h, item, flags) else { return -1 };
    let mask = menus::MF_GRAYED | menus::MF_DISABLED;
    let old = it.flags & mask;
    it.flags = it.flags & !mask | flags & mask;
    old as i32
}

extern "win64" fn CheckMenuItem(h: u64, item: u32, flags: u32) -> u32 {
    let Some(it) = menu_item(h, item, flags) else { return u32::MAX };
    let old = it.flags & menus::MF_CHECKED;
    it.flags = it.flags & !menus::MF_CHECKED | flags & menus::MF_CHECKED;
    old
}

extern "win64" fn CheckMenuRadioItem(
    h: u64,
    first: u32,
    last: u32,
    check: u32,
    flags: u32,
) -> BOOL {
    let mut found = false;
    for item in first..=last {
        if let Some(it) = menu_item(h, item, flags) {
            if item == check {
                it.flags |= menus::MF_CHECKED;
                found = true;
            } else {
                it.flags &= !menus::MF_CHECKED;
            }
        }
    }
    found as BOOL
}

extern "win64" fn GetMenuState(h: u64, item: u32, flags: u32) -> u32 {
    let Some(it) = menu_item(h, item, flags) else { return u32::MAX };
    if it.flags & menus::MF_POPUP != 0 {
        let count = menus::get(it.id).map_or(0, |m| m.items.len() as u32);
        return count << 8 | it.flags & 0xff;
    }
    it.flags
}

fn get_menu_string(h: u64, item: u32, buf: u64, cap: i32, flags: u32, unicode: bool) -> i32 {
    let Some(it) = menu_item(h, item, flags) else { return 0 };
    let text = it.text.clone();
    if buf == 0 || cap <= 0 {
        return if unicode { text.encode_utf16().count() as i32 } else { text.len() as i32 };
    }
    user::write_text(&text, buf, cap as usize, unicode) as i32
}

extern "win64" fn GetMenuStringA(h: u64, item: u32, buf: u64, cap: i32, flags: u32) -> i32 {
    get_menu_string(h, item, buf, cap, flags, false)
}

extern "win64" fn GetMenuStringW(h: u64, item: u32, buf: u64, cap: i32, flags: u32) -> i32 {
    get_menu_string(h, item, buf, cap, flags, true)
}

// MENUITEMINFO (80 bytes): cbSize, fMask, fType, fState, wID, hSubMenu at
// 24, hbmpChecked, hbmpUnchecked, dwItemData at 48, dwTypeData at 56, cch at
// 64, hbmpItem.
const MIIM_STATE: u32 = 0x1;
const MIIM_ID: u32 = 0x2;
const MIIM_SUBMENU: u32 = 0x4;
const MIIM_TYPE: u32 = 0x10;
const MIIM_DATA: u32 = 0x20;
const MIIM_STRING: u32 = 0x40;
const MIIM_FTYPE: u32 = 0x100;
const MFT_KIND: u32 = MF_BITMAP | MF_OWNERDRAW | menus::MF_SEPARATOR;

/// Applies a `MENUITEMINFO` to `it`.
fn set_item_info(it: &mut menus::Item, p: u64, unicode: bool) {
    let mask = rd32(p, 4);
    if mask & (MIIM_TYPE | MIIM_FTYPE) != 0 {
        it.flags = it.flags & !menus::MF_SEPARATOR | rd32(p, 8) & menus::MF_SEPARATOR;
    }
    if mask & MIIM_STATE != 0 {
        let st = rd32(p, 12);
        it.flags = it.flags & !(menus::MF_GRAYED | menus::MF_DISABLED | menus::MF_CHECKED)
            | st & (menus::MF_GRAYED | menus::MF_DISABLED | menus::MF_CHECKED);
    }
    if mask & MIIM_ID != 0 && it.flags & menus::MF_POPUP == 0 {
        it.id = rd32(p, 16) as u64;
    }
    if mask & MIIM_SUBMENU != 0 {
        let sub = rd64(p, 24);
        if sub != 0 {
            it.flags |= menus::MF_POPUP;
            it.id = sub;
        } else if it.flags & menus::MF_POPUP != 0 {
            it.flags &= !menus::MF_POPUP;
            it.id = rd32(p, 16) as u64;
        }
    }
    if mask & MIIM_DATA != 0 {
        it.data = rd64(p, 48);
    }
    let text = rd64(p, 56);
    let string = mask & MIIM_STRING != 0 || mask & MIIM_TYPE != 0 && rd32(p, 8) & MFT_KIND == 0;
    if string {
        it.text = if text == 0 { String::new() } else { read_text(text, unicode) };
    }
}

fn insert_menu_item(h: u64, item: u32, by_position: bool, p: u64, unicode: bool) -> BOOL {
    if p == 0 {
        return FALSE;
    }
    let mut new = menus::Item { flags: 0, id: 0, text: String::new(), data: 0 };
    set_item_info(&mut new, p, unicode);
    let (menu, at) = if by_position {
        (h, item as usize)
    } else {
        match menus::find(h, item, false) {
            Some(x) => x,
            None => (h, usize::MAX),
        }
    };
    let Some(m) = menus::get(menu) else { return FALSE };
    let at = at.min(m.items.len());
    m.items.insert(at, new);
    TRUE
}

extern "win64" fn InsertMenuItemA(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    insert_menu_item(h, item, by_position != 0, p, false)
}

extern "win64" fn InsertMenuItemW(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    insert_menu_item(h, item, by_position != 0, p, true)
}

fn set_menu_item_info(h: u64, item: u32, by_position: bool, p: u64, unicode: bool) -> BOOL {
    let flags = if by_position { menus::MF_BYPOSITION } else { 0 };
    let Some(it) = menu_item(h, item, flags) else { return FALSE };
    set_item_info(it, p, unicode);
    TRUE
}

extern "win64" fn SetMenuItemInfoA(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    set_menu_item_info(h, item, by_position != 0, p, false)
}

extern "win64" fn SetMenuItemInfoW(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    set_menu_item_info(h, item, by_position != 0, p, true)
}

fn get_menu_item_info(h: u64, item: u32, by_position: bool, p: u64, unicode: bool) -> BOOL {
    let flags = if by_position { menus::MF_BYPOSITION } else { 0 };
    let Some(it) = menu_item(h, item, flags) else { return FALSE };
    let it = it.clone();
    let mask = rd32(p, 4);
    if mask & (MIIM_TYPE | MIIM_FTYPE) != 0 {
        wr32(p, 8, it.flags & menus::MF_SEPARATOR);
    }
    if mask & MIIM_STATE != 0 {
        wr32(p, 12, it.flags & (menus::MF_GRAYED | menus::MF_DISABLED | menus::MF_CHECKED));
    }
    let popup = it.flags & menus::MF_POPUP != 0;
    if mask & MIIM_ID != 0 {
        wr32(p, 16, if popup { 0 } else { it.id as u32 });
    }
    if mask & MIIM_SUBMENU != 0 {
        wr64(p, 24, if popup { it.id } else { 0 });
    }
    if mask & MIIM_DATA != 0 {
        wr64(p, 48, it.data);
    }
    if mask & (MIIM_STRING | MIIM_TYPE) != 0 {
        let len = if unicode { it.text.encode_utf16().count() } else { it.text.len() };
        let buf = rd64(p, 56);
        let cap = rd32(p, 64) as usize;
        if buf != 0 && cap > 0 {
            let n = user::write_text(&it.text, buf, cap, unicode);
            wr32(p, 64, n as u32);
        } else {
            wr32(p, 64, len as u32);
        }
    }
    TRUE
}

extern "win64" fn GetMenuItemInfoA(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    get_menu_item_info(h, item, by_position != 0, p, false)
}

extern "win64" fn GetMenuItemInfoW(h: u64, item: u32, by_position: BOOL, p: u64) -> BOOL {
    get_menu_item_info(h, item, by_position != 0, p, true)
}

fn load_menu(instance: u64, name: u64, unicode: bool) -> u64 {
    let id = Id::from_arg(name, unicode);
    let Some(at) = resources::find(instance, &Id::Num(RT_MENU), &id, None)
        .and_then(|r| resources::data(r, instance))
        .map(|(at, _)| at)
    else {
        process::set_last_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
        return 0;
    };
    menus::load(at)
}

extern "win64" fn LoadMenuA(instance: u64, name: u64) -> u64 {
    load_menu(instance, name, false)
}

extern "win64" fn LoadMenuW(instance: u64, name: u64) -> u64 {
    load_menu(instance, name, true)
}

extern "win64" fn LoadMenuIndirectA(template: u64) -> u64 {
    if template == 0 { 0 } else { menus::load(template) }
}

extern "win64" fn LoadMenuIndirectW(template: u64) -> u64 {
    LoadMenuIndirectA(template)
}

/// `TrackPopupMenu(Ex)`: (x, y) on the screen.
fn track_popup(menu: u64, flags: u32, x: i32, y: i32, h: u64) -> i64 {
    let (cx, cy) = user::client_to_screen(h);
    let cmd = menus::track(h, menu, x - cx, y - cy, flags & TPM_RETURNCMD != 0);
    if flags & TPM_RETURNCMD != 0 { cmd as i64 } else { (cmd != 0) as i64 }
}

extern "win64" fn TrackPopupMenu(
    menu: u64,
    flags: u32,
    x: i32,
    y: i32,
    _r: i32,
    h: u64,
    _rect: u64,
) -> i64 {
    track_popup(menu, flags, x, y, h)
}

extern "win64" fn TrackPopupMenuEx(
    menu: u64,
    flags: u32,
    x: i32,
    y: i32,
    h: u64,
    _params: u64,
) -> i64 {
    track_popup(menu, flags, x, y, h)
}

// ---- Accelerators ----------------------------------------------------------------------

fn load_accelerators(instance: u64, name: u64, unicode: bool) -> u64 {
    let id = Id::from_arg(name, unicode);
    let Some((at, size)) = resources::find(instance, &Id::Num(RT_ACCELERATOR), &id, None)
        .and_then(|r| resources::data(r, instance))
    else {
        process::set_last_error(1814); // ERROR_RESOURCE_NAME_NOT_FOUND
        return 0;
    };
    // ACCELTABLEENTRY: fFlags, wAnsi, wId, padding; the last has 0x80.
    let mut entries = Vec::new();
    for i in 0..size as u64 / 8 {
        let e = at + i * 8;
        // SAFETY: inside the mapped resource.
        let (flags, key, cmd) = unsafe {
            (
                (e as *const u16).read_unaligned(),
                ((e + 2) as *const u16).read_unaligned(),
                ((e + 4) as *const u16).read_unaligned(),
            )
        };
        entries.push((flags & 0x7f, key, cmd));
        if flags & 0x80 != 0 {
            break;
        }
    }
    menus::load_accelerators(&entries)
}

extern "win64" fn LoadAcceleratorsA(instance: u64, name: u64) -> u64 {
    load_accelerators(instance, name, false)
}

extern "win64" fn LoadAcceleratorsW(instance: u64, name: u64) -> u64 {
    load_accelerators(instance, name, true)
}

/// `CreateAcceleratorTable`: from an array of `ACCEL` (fVirt BYTE, key and
/// cmd WORDs; 6 bytes).
extern "win64" fn CreateAcceleratorTableW(p: u64, n: i32) -> u64 {
    if p == 0 || n <= 0 {
        return 0;
    }
    let entries: Vec<(u16, u16, u16)> = (0..n as u64)
        .map(|i| {
            let e = p + i * 6;
            // SAFETY: the program's array of `n` ACCEL entries.
            unsafe {
                (
                    (e as *const u8).read() as u16,
                    ((e + 2) as *const u16).read_unaligned(),
                    ((e + 4) as *const u16).read_unaligned(),
                )
            }
        })
        .collect();
    menus::load_accelerators(&entries)
}

extern "win64" fn CreateAcceleratorTableA(p: u64, n: i32) -> u64 {
    CreateAcceleratorTableW(p, n)
}

extern "win64" fn DestroyAcceleratorTable(h: u64) -> BOOL {
    menus::destroy_accelerators(h) as BOOL
}

extern "win64" fn TranslateAcceleratorW(h: u64, table: u64, p: u64) -> i32 {
    if p == 0 || !user::is_window(h) {
        return 0;
    }
    menus::translate(h, table, &get_msg(p)) as i32
}

extern "win64" fn TranslateAcceleratorA(h: u64, table: u64, p: u64) -> i32 {
    TranslateAcceleratorW(h, table, p)
}

// ---- Scroll bars -----------------------------------------------------------------------

extern "win64" fn SetScrollInfo(h: u64, bar: u32, si: u64, redraw: BOOL) -> i32 {
    if si == 0 {
        return 0;
    }
    scroll::set_info(h, bar, si, redraw != 0)
}

extern "win64" fn GetScrollInfo(h: u64, bar: u32, si: u64) -> BOOL {
    (si != 0 && scroll::get_info(h, bar, si)) as BOOL
}

extern "win64" fn SetScrollPos(h: u64, bar: u32, pos: i32, redraw: BOOL) -> i32 {
    let old = scroll::get(h, bar).map_or(0, |b| b.pos);
    scroll::set(h, bar, scroll::SIF_POS, scroll::Values { pos, ..Default::default() }, redraw != 0);
    old
}

extern "win64" fn GetScrollPos(h: u64, bar: u32) -> i32 {
    scroll::get(h, bar).map_or(0, |b| b.pos)
}

extern "win64" fn SetScrollRange(h: u64, bar: u32, min: i32, max: i32, redraw: BOOL) -> BOOL {
    scroll::set(
        h,
        bar,
        scroll::SIF_RANGE,
        scroll::Values { min, max, ..Default::default() },
        redraw != 0,
    );
    TRUE
}

extern "win64" fn GetScrollRange(h: u64, bar: u32, min: u64, max: u64) -> BOOL {
    let Some(b) = scroll::get(h, bar) else { return FALSE };
    if min != 0 {
        wr32(min, 0, b.min as u32);
    }
    if max != 0 {
        wr32(max, 0, b.max as u32);
    }
    TRUE
}

extern "win64" fn ShowScrollBar(h: u64, bar: u32, show: BOOL) -> BOOL {
    match bar {
        scroll::SB_HORZ | scroll::SB_VERT => scroll::show(h, bar, show != 0),
        scroll::SB_BOTH => {
            scroll::show(h, scroll::SB_HORZ, show != 0);
            scroll::show(h, scroll::SB_VERT, show != 0);
        }
        _ => {
            user::show(h, show != 0);
        }
    }
    TRUE
}

extern "win64" fn EnableScrollBar(_h: u64, _bar: u32, _arrows: u32) -> BOOL {
    TRUE
}

/// `ScrollWindow(Ex)`: the program draws everything again, so the client
/// area (or the rectangle given) is invalidated rather than moved.
extern "win64" fn ScrollWindowEx(
    h: u64,
    _dx: i32,
    _dy: i32,
    scroll_rect: u64,
    _clip: u64,
    _rgn: u64,
    update: u64,
    flags: u32,
) -> i32 {
    let r = get_rect(scroll_rect);
    // SW_INVALIDATE 2, SW_ERASE 4: without them, the program is told of
    // the update rectangle and paints it itself.
    user::invalidate(h, r, flags & 4 != 0);
    if update != 0 {
        let r = r.unwrap_or_else(|| user::window(h).map_or(Rect::default(), |w| w.client()));
        put_rect(update, r);
    }
    2 // SIMPLEREGION
}

extern "win64" fn ScrollWindow(h: u64, dx: i32, dy: i32, r: u64, clip: u64) -> BOOL {
    ScrollWindowEx(h, dx, dy, r, clip, 0, 0, 2);
    TRUE
}
