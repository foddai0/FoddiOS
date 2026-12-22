//! The few Win32 declarations the client needs, written from Microsoft's
//! public documentation of the API (names, values and layouts are the
//! interface of the operating system).

#![allow(non_snake_case, non_camel_case_types, clippy::upper_case_acronyms)]

use core::ffi::c_void;

pub type HWND = isize;
pub type HANDLE = isize;
pub type WPARAM = usize;
pub type LPARAM = isize;
pub type LRESULT = isize;
pub type WNDPROC = unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT;

#[repr(C)]
pub struct WNDCLASSEXW {
    pub cbSize: u32,
    pub style: u32,
    pub lpfnWndProc: Option<WNDPROC>,
    pub cbClsExtra: i32,
    pub cbWndExtra: i32,
    pub hInstance: HANDLE,
    pub hIcon: HANDLE,
    pub hCursor: HANDLE,
    pub hbrBackground: HANDLE,
    pub lpszMenuName: *const u16,
    pub lpszClassName: *const u16,
    pub hIconSm: HANDLE,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct POINT {
    pub x: i32,
    pub y: i32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct RECT {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

#[repr(C)]
#[derive(Default)]
pub struct MSG {
    pub hwnd: HWND,
    pub message: u32,
    pub wParam: WPARAM,
    pub lParam: LPARAM,
    pub time: u32,
    pub pt: POINT,
}

#[repr(C)]
pub struct PAINTSTRUCT {
    pub hdc: HANDLE,
    pub fErase: i32,
    pub rcPaint: RECT,
    pub fRestore: i32,
    pub fIncUpdate: i32,
    pub rgbReserved: [u8; 32],
}

#[repr(C)]
pub struct BITMAPINFOHEADER {
    pub biSize: u32,
    pub biWidth: i32,
    pub biHeight: i32,
    pub biPlanes: u16,
    pub biBitCount: u16,
    pub biCompression: u32,
    pub biSizeImage: u32,
    pub biXPelsPerMeter: i32,
    pub biYPelsPerMeter: i32,
    pub biClrUsed: u32,
    pub biClrImportant: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MINMAXINFO {
    pub ptReserved: POINT,
    pub ptMaxSize: POINT,
    pub ptMaxPosition: POINT,
    pub ptMinTrackSize: POINT,
    pub ptMaxTrackSize: POINT,
}

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct MONITORINFO {
    pub cbSize: u32,
    pub rcMonitor: RECT,
    pub rcWork: RECT,
    pub dwFlags: u32,
}

/// What a low-level keyboard hook is told about a key.
#[repr(C)]
pub struct KBDLLHOOKSTRUCT {
    pub vkCode: u32,
    pub scanCode: u32,
    pub flags: u32,
    pub time: u32,
    pub dwExtraInfo: usize,
}

pub type MONITORENUMPROC = unsafe extern "system" fn(HANDLE, HANDLE, *mut RECT, LPARAM) -> i32;
pub type HOOKPROC = unsafe extern "system" fn(i32, WPARAM, LPARAM) -> LRESULT;

pub const WM_DESTROY: u32 = 0x0002;
pub const WM_SIZE: u32 = 0x0005;
pub const WM_KILLFOCUS: u32 = 0x0008;
pub const WM_PAINT: u32 = 0x000f;
pub const WM_CLOSE: u32 = 0x0010;
pub const WM_ERASEBKGND: u32 = 0x0014;
pub const WM_GETMINMAXINFO: u32 = 0x0024;
pub const WM_SETFONT: u32 = 0x0030;
pub const WM_KEYDOWN: u32 = 0x0100;
pub const WM_KEYUP: u32 = 0x0101;
pub const WM_SYSKEYDOWN: u32 = 0x0104;
pub const WM_SYSKEYUP: u32 = 0x0105;
pub const WM_COMMAND: u32 = 0x0111;
pub const WM_MOUSEMOVE: u32 = 0x0200;
pub const WM_XBUTTONUP: u32 = 0x020c;
pub const WM_MOUSEWHEEL: u32 = 0x020a;
pub const WM_MOUSEHWHEEL: u32 = 0x020e;
pub const WM_EXITSIZEMOVE: u32 = 0x0232;
pub const WM_ENTERSIZEMOVE: u32 = 0x0231;
pub const WM_APP: u32 = 0x8000;
pub const WM_DISPLAYCHANGE: u32 = 0x007e;
pub const WM_SYSCOMMAND: u32 = 0x0112;
pub const WM_TIMER: u32 = 0x0113;
pub const WM_DPICHANGED: u32 = 0x02e0;
pub const WM_CLIPBOARDUPDATE: u32 = 0x031d;
pub const CF_UNICODETEXT: u32 = 13;
pub const GMEM_MOVEABLE: u32 = 2;
pub const BM_SETCHECK: u32 = 0x00f1;

pub const SIZE_MINIMIZED: usize = 1;

pub const MK_LBUTTON: usize = 0x01;
pub const MK_RBUTTON: usize = 0x02;
pub const MK_MBUTTON: usize = 0x10;
pub const MK_XBUTTON1: usize = 0x20;
pub const MK_XBUTTON2: usize = 0x40;

pub const VK_F4: usize = 0x73;
pub const VK_RETURN: usize = 0x0d;
pub const VK_LMENU: i32 = 0xa4;
pub const VK_RMENU: i32 = 0xa5;
pub const VK_TAB: u32 = 0x09;
pub const VK_ESCAPE: u32 = 0x1b;
pub const VK_LWIN: u32 = 0x5b;
pub const VK_RWIN: u32 = 0x5c;
pub const LLKHF_EXTENDED: u32 = 0x01;
pub const WH_KEYBOARD_LL: i32 = 13;
pub const VK_CONTROL: usize = 0x11;
pub const VK_MENU: usize = 0x12;
pub const VK_CAPITAL: i32 = 0x14;
pub const VK_NUMLOCK: i32 = 0x90;
pub const VK_SCROLL: i32 = 0x91;

pub const WS_OVERLAPPEDWINDOW: u32 = 0x00cf_0000;
pub const WS_VISIBLE: u32 = 0x1000_0000;
pub const WS_POPUP: u32 = 0x8000_0000;
pub const WS_EX_TOPMOST: u32 = 0x0000_0008;
pub const WS_EX_TOOLWINDOW: u32 = 0x0000_0080;
pub const WS_EX_NOACTIVATE: u32 = 0x0800_0000;
pub const BS_AUTOCHECKBOX: u32 = 0x0003;
pub const BS_PUSHLIKE: u32 = 0x1000;
pub const GWL_STYLE: i32 = -16;
pub const SWP_NOZORDER: u32 = 0x0004;
pub const SWP_NOACTIVATE: u32 = 0x0010;
pub const SWP_FRAMECHANGED: u32 = 0x0020;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_MINIMIZE: i32 = 6;
pub const MF_STRING: u32 = 0x0000;
pub const MF_SEPARATOR: u32 = 0x0800;
pub const MF_CHECKED: u32 = 0x0008;
pub const MONITORINFOF_PRIMARY: u32 = 1;
pub const MDT_EFFECTIVE_DPI: u32 = 0;
pub const DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2: isize = -4;
pub const WS_CHILD: u32 = 0x4000_0000;
pub const WS_TABSTOP: u32 = 0x0001_0000;
pub const WS_CLIPCHILDREN: u32 = 0x0200_0000;
pub const WS_EX_CLIENTEDGE: u32 = 0x0000_0200;
pub const ES_AUTOHSCROLL: u32 = 0x0080;
pub const ES_PASSWORD: u32 = 0x0020;
pub const BS_DEFPUSHBUTTON: u32 = 0x0001;
pub const CW_USEDEFAULT: i32 = 0x8000_0000u32 as i32;
pub const SW_SHOW: i32 = 5;
pub const SW_HIDE: i32 = 0;
pub const IDC_ARROW: *const u16 = 32512 as *const u16;
pub const COLOR_WINDOW: isize = 5;
pub const BLACK_BRUSH: i32 = 4;
pub const MB_YESNO: u32 = 0x4;
pub const MB_ICONWARNING: u32 = 0x30;
pub const MB_ICONQUESTION: u32 = 0x20;
pub const MB_DEFBUTTON2: u32 = 0x100;
pub const IDYES: i32 = 6;
pub const BN_CLICKED: usize = 0;
pub const DIB_RGB_COLORS: u32 = 0;
pub const BCRYPT_USE_SYSTEM_PREFERRED_RNG: u32 = 2;

#[link(name = "kernel32")]
unsafe extern "system" {
    pub fn GetModuleHandleW(name: *const u16) -> HANDLE;
    pub fn GlobalAlloc(flags: u32, bytes: usize) -> HANDLE;
    pub fn GlobalFree(mem: HANDLE) -> HANDLE;
    pub fn GlobalLock(mem: HANDLE) -> *mut core::ffi::c_void;
    pub fn GlobalUnlock(mem: HANDLE) -> i32;
    pub fn GlobalSize(mem: HANDLE) -> usize;
    pub fn GetUserDefaultUILanguage() -> u16;
}

#[link(name = "user32")]
unsafe extern "system" {
    pub fn RegisterClassExW(class: *const WNDCLASSEXW) -> u16;
    pub fn CreateWindowExW(
        ex_style: u32,
        class: *const u16,
        name: *const u16,
        style: u32,
        x: i32,
        y: i32,
        w: i32,
        h: i32,
        parent: HWND,
        menu: HANDLE,
        instance: HANDLE,
        param: *const c_void,
    ) -> HWND;
    pub fn DefWindowProcW(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn GetMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32) -> i32;
    pub fn TranslateMessage(msg: *const MSG) -> i32;
    pub fn DispatchMessageW(msg: *const MSG) -> LRESULT;
    pub fn IsDialogMessageW(hwnd: HWND, msg: *mut MSG) -> i32;
    pub fn PostQuitMessage(code: i32);
    pub fn PostMessageW(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> i32;
    pub fn SendMessageW(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn ShowWindow(hwnd: HWND, cmd: i32) -> i32;
    pub fn DestroyWindow(hwnd: HWND) -> i32;
    pub fn EnableWindow(hwnd: HWND, enable: i32) -> i32;
    pub fn SetFocus(hwnd: HWND) -> HWND;
    pub fn SetWindowTextW(hwnd: HWND, text: *const u16) -> i32;
    pub fn GetWindowTextW(hwnd: HWND, text: *mut u16, max: i32) -> i32;
    pub fn GetWindowTextLengthW(hwnd: HWND) -> i32;
    pub fn GetClientRect(hwnd: HWND, rect: *mut RECT) -> i32;
    pub fn InvalidateRect(hwnd: HWND, rect: *const RECT, erase: i32) -> i32;
    pub fn BeginPaint(hwnd: HWND, ps: *mut PAINTSTRUCT) -> HANDLE;
    pub fn EndPaint(hwnd: HWND, ps: *const PAINTSTRUCT) -> i32;
    pub fn FillRect(hdc: HANDLE, rect: *const RECT, brush: HANDLE) -> i32;
    pub fn LoadCursorW(instance: HANDLE, name: *const u16) -> HANDLE;
    pub fn MessageBoxW(hwnd: HWND, text: *const u16, caption: *const u16, kind: u32) -> i32;
    pub fn GetKeyState(key: i32) -> i16;
    pub fn GetMessageTime() -> i32;
    pub fn PeekMessageW(msg: *mut MSG, hwnd: HWND, min: u32, max: u32, remove: u32) -> i32;
    pub fn GetKeyboardLayout(thread: u32) -> HANDLE;
    pub fn SetCapture(hwnd: HWND) -> HWND;
    pub fn ReleaseCapture() -> i32;
    pub fn GetCapture() -> HWND;
    pub fn AddClipboardFormatListener(hwnd: HWND) -> i32;
    pub fn OpenClipboard(owner: HWND) -> i32;
    pub fn CloseClipboard() -> i32;
    pub fn EmptyClipboard() -> i32;
    pub fn GetClipboardData(format: u32) -> HANDLE;
    pub fn SetClipboardData(format: u32, mem: HANDLE) -> HANDLE;
    pub fn MoveWindow(hwnd: HWND, x: i32, y: i32, w: i32, h: i32, repaint: i32) -> i32;
    pub fn AdjustWindowRectEx(rect: *mut RECT, style: u32, menu: i32, ex_style: u32) -> i32;
    pub fn SetProcessDpiAwarenessContext(context: isize) -> i32;
    pub fn GetDpiForWindow(hwnd: HWND) -> u32;
    pub fn EnumDisplayMonitors(
        hdc: HANDLE,
        clip: *const RECT,
        callback: Option<MONITORENUMPROC>,
        data: LPARAM,
    ) -> i32;
    pub fn GetMonitorInfoW(monitor: HANDLE, info: *mut MONITORINFO) -> i32;
    pub fn SetWindowLongPtrW(hwnd: HWND, index: i32, value: isize) -> isize;
    pub fn SetWindowPos(hwnd: HWND, after: HWND, x: i32, y: i32, w: i32, h: i32, flags: u32)
    -> i32;
    pub fn GetWindowRect(hwnd: HWND, rect: *mut RECT) -> i32;
    pub fn ClientToScreen(hwnd: HWND, point: *mut POINT) -> i32;
    pub fn GetCursorPos(point: *mut POINT) -> i32;
    pub fn SetTimer(hwnd: HWND, id: usize, ms: u32, callback: isize) -> usize;
    pub fn KillTimer(hwnd: HWND, id: usize) -> i32;
    pub fn SetWindowsHookExW(
        kind: i32,
        callback: Option<HOOKPROC>,
        module: HANDLE,
        thread: u32,
    ) -> HANDLE;
    pub fn UnhookWindowsHookEx(hook: HANDLE) -> i32;
    pub fn CallNextHookEx(hook: HANDLE, code: i32, w: WPARAM, l: LPARAM) -> LRESULT;
    pub fn GetForegroundWindow() -> HWND;
    pub fn GetAsyncKeyState(key: i32) -> i16;
    pub fn GetSystemMenu(hwnd: HWND, revert: i32) -> HANDLE;
    pub fn AppendMenuW(menu: HANDLE, flags: u32, id: usize, text: *const u16) -> i32;
    pub fn CheckMenuItem(menu: HANDLE, id: u32, flags: u32) -> u32;
    pub fn RegisterClipboardFormatW(name: *const u16) -> u32;
    pub fn IsClipboardFormatAvailable(format: u32) -> i32;
}

#[link(name = "shcore")]
unsafe extern "system" {
    pub fn GetDpiForMonitor(monitor: HANDLE, kind: u32, x: *mut u32, y: *mut u32) -> i32;
}

#[link(name = "gdi32")]
unsafe extern "system" {
    pub fn GetStockObject(object: i32) -> HANDLE;
    pub fn DeleteObject(object: HANDLE) -> i32;
    #[allow(clippy::too_many_arguments)]
    pub fn CreateFontW(
        height: i32,
        width: i32,
        escapement: i32,
        orientation: i32,
        weight: i32,
        italic: u32,
        underline: u32,
        strike_out: u32,
        char_set: u32,
        out_precision: u32,
        clip_precision: u32,
        quality: u32,
        pitch_and_family: u32,
        face: *const u16,
    ) -> HANDLE;
    pub fn SetDIBitsToDevice(
        hdc: HANDLE,
        x: i32,
        y: i32,
        w: u32,
        h: u32,
        src_x: i32,
        src_y: i32,
        start_scan: u32,
        lines: u32,
        bits: *const c_void,
        info: *const BITMAPINFOHEADER,
        usage: u32,
    ) -> i32;
}

#[link(name = "bcrypt")]
unsafe extern "system" {
    pub fn BCryptGenRandom(algorithm: HANDLE, buffer: *mut u8, len: u32, flags: u32) -> i32;
}

/// A set of sockets for `select` (Winsock's layout: a count and an array).
#[repr(C)]
pub struct FD_SET {
    pub fd_count: u32,
    pub fd_array: [usize; 64],
}

#[repr(C)]
pub struct TIMEVAL {
    pub tv_sec: i32,
    pub tv_usec: i32,
}

#[link(name = "ws2_32")]
unsafe extern "system" {
    pub fn select(
        count: i32,
        read: *mut FD_SET,
        write: *mut FD_SET,
        except: *mut FD_SET,
        timeout: *const TIMEVAL,
    ) -> i32;
}

/// `text` as the UTF-16 string with a final zero that the API takes.
pub fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(core::iter::once(0)).collect()
}
