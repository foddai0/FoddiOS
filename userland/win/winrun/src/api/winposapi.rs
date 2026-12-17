//! USER32 window management beyond creation: deferred positions,
//! placement, z order queries, windows under a point, monitors and DPI
//! (FoddiOS runs at 96 DPI on one desktop that may span several
//! screens; programs see one monitor per screen the display reports).
#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use super::user32::{AdjustWindowRectEx, DESKTOP, system_metrics};
use crate::user::{self, ws};
use crate::winpos;
use foddi_gfx::Rect;

exports! {
    AdjustWindowRectExForDpi, AreDpiAwarenessContextsEqual, BeginDeferWindowPos, BringWindowToTop,
    ChildWindowFromPoint, ChildWindowFromPointEx, CloseWindow, DeferWindowPos,
    EnableNonClientDpiScaling, EndDeferWindowPos, EnumDisplayMonitors, FlashWindow, FlashWindowEx,
    GetAncestor, GetAwarenessFromDpiAwarenessContext, GetDpiFromDpiAwarenessContext,
    GetLastActivePopup, GetMonitorInfoA, GetMonitorInfoW, GetSystemDpiForProcess,
    GetSystemMetricsForDpi, GetThreadDpiAwarenessContext, GetTopWindow, GetWindowDpiAwarenessContext,
    GetWindowPlacement, IsValidDpiAwarenessContext, IsWindowArranged, LockWindowUpdate,
    LogicalToPhysicalPoint, LogicalToPhysicalPointForPerMonitorDPI, MonitorFromPoint, MonitorFromRect,
    MonitorFromWindow, OpenIcon, PhysicalToLogicalPoint, PhysicalToLogicalPointForPerMonitorDPI,
    RealChildWindowFromPoint, SetThreadDpiAwarenessContext, SetWindowPlacement, ShowOwnedPopups,
    ShowWindowAsync, SystemParametersInfoForDpi, WindowFromPhysicalPoint, WindowFromPoint,
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

fn rd32(p: u64, off: u64) -> u32 {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *const u32).read_unaligned() }
}

fn wr32(p: u64, off: u64, v: u32) {
    // SAFETY: a structure of the program, large enough for the field.
    unsafe { ((p + off) as *mut u32).write_unaligned(v) }
}

fn put_rect(p: u64, off: u64, r: Rect) {
    wr32(p, off, r.x as u32);
    wr32(p, off + 4, r.y as u32);
    wr32(p, off + 8, r.right() as u32);
    wr32(p, off + 12, r.bottom() as u32);
}

fn get_rect(p: u64, off: u64) -> Rect {
    let (l, t, r, b) = (
        rd32(p, off) as i32,
        rd32(p, off + 4) as i32,
        rd32(p, off + 8) as i32,
        rd32(p, off + 12) as i32,
    );
    Rect::new(l, t, r - l, b - t)
}

/// A `POINT` passed by value: x in the low half, y in the high half.
fn point(v: u64) -> (i32, i32) {
    (v as u32 as i32, (v >> 32) as u32 as i32)
}

// ---- Deferred positions and placement ------------------------------------------

extern "win64" fn BeginDeferWindowPos(_n: i32) -> u64 {
    winpos::begin_defer()
}

extern "win64" fn DeferWindowPos(
    d: u64,
    h: u64,
    after: u64,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    flags: u32,
) -> u64 {
    winpos::defer(d, h, after, (x, y, cx, cy), flags)
}

extern "win64" fn EndDeferWindowPos(d: u64) -> BOOL {
    winpos::end_defer(d) as BOOL
}

/// `WINDOWPLACEMENT`: length, flags, showCmd, ptMinPosition,
/// ptMaxPosition, rcNormalPosition.
extern "win64" fn GetWindowPlacement(h: u64, p: u64) -> BOOL {
    if p == 0 || !user::is_window(h) {
        return FALSE;
    }
    let (cmd, min, max, normal, flags) = winpos::placement(h);
    wr32(p, 4, flags);
    wr32(p, 8, cmd);
    wr32(p, 12, min.0 as u32);
    wr32(p, 16, min.1 as u32);
    wr32(p, 20, max.0 as u32);
    wr32(p, 24, max.1 as u32);
    put_rect(p, 28, normal);
    TRUE
}

extern "win64" fn SetWindowPlacement(h: u64, p: u64) -> BOOL {
    if p == 0 || !user::is_window(h) {
        return FALSE;
    }
    winpos::set_placement(h, rd32(p, 8) as i32, get_rect(p, 28), rd32(p, 4));
    TRUE
}

extern "win64" fn ShowWindowAsync(h: u64, cmd: i32) -> BOOL {
    winpos::show_window(h, cmd) as BOOL
}

extern "win64" fn CloseWindow(h: u64) -> BOOL {
    // Despite its name, CloseWindow minimizes.
    if !user::is_window(h) {
        return FALSE;
    }
    winpos::show_window(h, winpos::SW_MINIMIZE);
    TRUE
}

extern "win64" fn OpenIcon(h: u64) -> BOOL {
    if !user::is_window(h) {
        return FALSE;
    }
    winpos::show_window(h, winpos::SW_RESTORE);
    TRUE
}

extern "win64" fn BringWindowToTop(h: u64) -> BOOL {
    winpos::set_pos(h, winpos::HWND_TOP, 0, 0, 0, 0, winpos::SWP_NOMOVE | winpos::SWP_NOSIZE)
        as BOOL
}

extern "win64" fn ShowOwnedPopups(h: u64, show: BOOL) -> BOOL {
    let owned: alloc::vec::Vec<u64> = user::all()
        .into_iter()
        .filter(|&o| user::window(o).is_some_and(|w| w.owner == h))
        .collect();
    for o in owned {
        user::show_ex(o, show != 0, false);
    }
    TRUE
}

extern "win64" fn IsWindowArranged(_h: u64) -> BOOL {
    FALSE
}

extern "win64" fn LockWindowUpdate(_h: u64) -> BOOL {
    TRUE
}

extern "win64" fn FlashWindow(h: u64, _invert: BOOL) -> BOOL {
    (user::active() == h) as BOOL
}

extern "win64" fn FlashWindowEx(p: u64) -> BOOL {
    if p == 0 {
        return FALSE;
    }
    // FLASHWINFO: cbSize, then the window at offset 8.
    // SAFETY: the program passes a FLASHWINFO.
    let h = unsafe { ((p + 8) as *const u64).read_unaligned() };
    (user::active() == h) as BOOL
}

// ---- Z order and windows under a point ---------------------------------------------

extern "win64" fn GetTopWindow(h: u64) -> u64 {
    if h == 0 || h == DESKTOP {
        return winpos::top_levels().first().copied().unwrap_or(0);
    }
    winpos::first_child(h)
}

const GA_PARENT: u32 = 1;
const GA_ROOT: u32 = 2;
const GA_ROOTOWNER: u32 = 3;

extern "win64" fn GetAncestor(h: u64, how: u32) -> u64 {
    let Some(w) = user::window(h) else { return 0 };
    match how {
        GA_PARENT => {
            if w.parent != 0 {
                w.parent
            } else {
                DESKTOP
            }
        }
        GA_ROOT => user::top_of(h).unwrap_or(0),
        GA_ROOTOWNER => {
            let mut r = user::top_of(h).unwrap_or(0);
            while let Some(o) = user::window(r).map(|w| w.owner).filter(|&o| o != 0) {
                r = user::top_of(o).unwrap_or(o);
            }
            r
        }
        _ => 0,
    }
}

extern "win64" fn GetLastActivePopup(h: u64) -> u64 {
    let a = user::active();
    if a != 0 && user::window(a).is_some_and(|w| w.owner == h) { a } else { h }
}

/// The window at screen point (x, y): the deepest visible child of the
/// topmost visible top-level window there.
fn window_at(x: i32, y: i32) -> u64 {
    for t in winpos::top_levels() {
        let Some(w) = user::window(t) else { continue };
        if !w.visible || winpos::shown(t) == winpos::Shown::Minimized || !w.rect.contains(x, y) {
            continue;
        }
        let (sx, sy) = user::client_to_screen(t);
        if x < sx || y < sy {
            return t;
        }
        return user::hit(t, x - sx, y - sy).0;
    }
    0
}

extern "win64" fn WindowFromPoint(p: u64) -> u64 {
    let (x, y) = point(p);
    window_at(x, y)
}

extern "win64" fn WindowFromPhysicalPoint(p: u64) -> u64 {
    WindowFromPoint(p)
}

const CWP_SKIPINVISIBLE: u32 = 0x1;
const CWP_SKIPDISABLED: u32 = 0x2;
const CWP_SKIPTRANSPARENT: u32 = 0x4;

/// The direct child of `h` at client point `p`, or `h`, or 0 outside.
fn child_at(h: u64, p: u64, flags: u32) -> u64 {
    let (x, y) = point(p);
    let Some(w) = user::window(h) else { return 0 };
    let c = w.client();
    if !c.contains(x, y) {
        return 0;
    }
    for k in user::children(h).into_iter().rev() {
        let Some(cw) = user::window(k) else { continue };
        if flags & CWP_SKIPINVISIBLE != 0 && !cw.visible {
            continue;
        }
        if flags & CWP_SKIPDISABLED != 0 && cw.style & ws::DISABLED != 0 {
            continue;
        }
        if flags & CWP_SKIPTRANSPARENT != 0 && cw.ex_style & 0x20 != 0 {
            continue;
        }
        if cw.rect.contains(x, y) {
            return k;
        }
    }
    h
}

extern "win64" fn ChildWindowFromPoint(h: u64, p: u64) -> u64 {
    child_at(h, p, 0)
}

extern "win64" fn ChildWindowFromPointEx(h: u64, p: u64, flags: u32) -> u64 {
    child_at(h, p, flags)
}

extern "win64" fn RealChildWindowFromPoint(h: u64, p: u64) -> u64 {
    child_at(h, p, CWP_SKIPINVISIBLE | CWP_SKIPTRANSPARENT)
}

// ---- Monitors ------------------------------------------------------------------

/// The one monitor's handle.
pub const MONITOR: u64 = 0x4d4f_4e00;
const MONITOR_DEFAULTTONULL: u32 = 0;

fn screen() -> Rect {
    let (w, h) = user::screen_size();
    Rect::new(0, 0, w, h)
}

extern "win64" fn MonitorFromWindow(h: u64, flags: u32) -> u64 {
    if user::window(h).is_none() && flags == MONITOR_DEFAULTTONULL {
        return 0;
    }
    MONITOR
}

extern "win64" fn MonitorFromPoint(p: u64, flags: u32) -> u64 {
    let (x, y) = point(p);
    if !screen().contains(x, y) && flags == MONITOR_DEFAULTTONULL {
        return 0;
    }
    MONITOR
}

extern "win64" fn MonitorFromRect(p: u64, flags: u32) -> u64 {
    if p == 0 {
        return 0;
    }
    if get_rect(p, 0).intersect(&screen()).is_empty() && flags == MONITOR_DEFAULTTONULL {
        return 0;
    }
    MONITOR
}

/// `MONITORINFO(EX)`: cbSize, rcMonitor, rcWork, dwFlags, then the
/// device name in the EX form.
fn monitor_info(m: u64, p: u64, unicode: bool) -> BOOL {
    if m != MONITOR || p == 0 {
        return FALSE;
    }
    let size = rd32(p, 0);
    put_rect(p, 4, screen());
    put_rect(p, 20, winpos::work_area());
    wr32(p, 36, 1); // MONITORINFOF_PRIMARY
    let ex = if unicode { 40 + 64 } else { 40 + 32 };
    if size as u64 >= ex {
        user::write_text("\\\\.\\DISPLAY1", p + 40, 32, unicode);
    }
    TRUE
}

extern "win64" fn GetMonitorInfoA(m: u64, p: u64) -> BOOL {
    monitor_info(m, p, false)
}

extern "win64" fn GetMonitorInfoW(m: u64, p: u64) -> BOOL {
    monitor_info(m, p, true)
}

type MonitorEnum = extern "win64" fn(u64, u64, u64, u64) -> BOOL;

extern "win64" fn EnumDisplayMonitors(_dc: u64, clip: u64, f: u64, data: u64) -> BOOL {
    if f == 0 {
        return FALSE;
    }
    let mut r = [0i32; 4];
    let s = screen();
    let area = if clip != 0 { get_rect(clip, 0).intersect(&s) } else { s };
    if area.is_empty() {
        return TRUE;
    }
    r.copy_from_slice(&[area.x, area.y, area.right(), area.bottom()]);
    // SAFETY: the program passes a MONITORENUMPROC.
    let f: MonitorEnum = unsafe { core::mem::transmute(f) };
    crate::threads::call_out(|| f(MONITOR, 0, r.as_mut_ptr() as u64, data));
    TRUE
}

// ---- DPI ---------------------------------------------------------------------------

/// `DPI_AWARENESS_CONTEXT` values are small negative numbers.
const CONTEXT_UNAWARE: u64 = (-1i64) as u64;
const CONTEXT_SYSTEM_AWARE: u64 = (-2i64) as u64;
const CONTEXT_PER_MONITOR_AWARE: u64 = (-3i64) as u64;
const CONTEXT_PER_MONITOR_AWARE_V2: u64 = (-4i64) as u64;
const CONTEXT_UNAWARE_GDISCALED: u64 = (-5i64) as u64;

/// The awareness the process asked for; at 96 DPI it changes nothing.
static AWARENESS: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(CONTEXT_UNAWARE);

pub fn set_awareness(ctx: u64) -> bool {
    if !valid(ctx) {
        return false;
    }
    AWARENESS.store(ctx, core::sync::atomic::Ordering::Relaxed);
    true
}

fn valid(ctx: u64) -> bool {
    matches!(
        ctx,
        CONTEXT_UNAWARE
            | CONTEXT_SYSTEM_AWARE
            | CONTEXT_PER_MONITOR_AWARE
            | CONTEXT_PER_MONITOR_AWARE_V2
            | CONTEXT_UNAWARE_GDISCALED
    )
}

/// `DPI_AWARENESS` of a context: unaware 0, system 1, per monitor 2.
pub fn awareness_of(ctx: u64) -> i32 {
    match ctx {
        CONTEXT_UNAWARE | CONTEXT_UNAWARE_GDISCALED => 0,
        CONTEXT_SYSTEM_AWARE => 1,
        CONTEXT_PER_MONITOR_AWARE | CONTEXT_PER_MONITOR_AWARE_V2 => 2,
        _ => -1,
    }
}

pub fn awareness() -> u64 {
    AWARENESS.load(core::sync::atomic::Ordering::Relaxed)
}

extern "win64" fn GetThreadDpiAwarenessContext() -> u64 {
    awareness()
}

extern "win64" fn SetThreadDpiAwarenessContext(ctx: u64) -> u64 {
    let old = awareness();
    if set_awareness(ctx) { old } else { 0 }
}

extern "win64" fn GetWindowDpiAwarenessContext(h: u64) -> u64 {
    if user::is_window(h) { awareness() } else { 0 }
}

extern "win64" fn GetAwarenessFromDpiAwarenessContext(ctx: u64) -> i32 {
    awareness_of(ctx)
}

extern "win64" fn GetDpiFromDpiAwarenessContext(_ctx: u64) -> u32 {
    96
}

extern "win64" fn AreDpiAwarenessContextsEqual(a: u64, b: u64) -> BOOL {
    (awareness_of(a) == awareness_of(b) && awareness_of(a) >= 0) as BOOL
}

extern "win64" fn IsValidDpiAwarenessContext(ctx: u64) -> BOOL {
    valid(ctx) as BOOL
}

extern "win64" fn GetSystemDpiForProcess(_process: u64) -> u32 {
    96
}

extern "win64" fn EnableNonClientDpiScaling(_h: u64) -> BOOL {
    TRUE
}

/// The metrics scale with the DPI from 96.
extern "win64" fn GetSystemMetricsForDpi(index: i32, dpi: u32) -> i32 {
    let v = system_metrics(index);
    // Screen sizes and counts do not scale.
    let fixed = matches!(index, 0 | 1 | 16 | 17 | 43 | 61 | 62 | 75 | 76..=80 | 4096..);
    if fixed || dpi == 96 || dpi == 0 { v } else { (v as i64 * dpi as i64 / 96) as i32 }
}

extern "win64" fn AdjustWindowRectExForDpi(
    p: u64,
    style: u32,
    menu: BOOL,
    ex_style: u32,
    _dpi: u32,
) -> BOOL {
    AdjustWindowRectEx(p, style, menu, ex_style)
}

extern "win64" fn SystemParametersInfoForDpi(
    action: u32,
    param: u32,
    out: u64,
    ini: u32,
    _dpi: u32,
) -> BOOL {
    super::user32::system_parameters_w(action, param, out, ini)
}

extern "win64" fn LogicalToPhysicalPoint(_h: u64, _p: u64) -> BOOL {
    TRUE
}

extern "win64" fn PhysicalToLogicalPoint(_h: u64, _p: u64) -> BOOL {
    TRUE
}

extern "win64" fn LogicalToPhysicalPointForPerMonitorDPI(_h: u64, _p: u64) -> BOOL {
    TRUE
}

extern "win64" fn PhysicalToLogicalPointForPerMonitorDPI(_h: u64, _p: u64) -> BOOL {
    TRUE
}

// ---- SHCORE.dll ------------------------------------------------------------------

pub mod shcore {
    use super::*;
    exports! {
        GetDpiForMonitor, GetProcessDpiAwareness, GetScaleFactorForMonitor, SetProcessDpiAwareness,
    }

    const S_OK: u32 = 0;
    const E_INVALIDARG: u32 = 0x8007_0057;

    extern "win64" fn GetDpiForMonitor(m: u64, _kind: u32, x: u64, y: u64) -> u32 {
        if m != MONITOR || x == 0 || y == 0 {
            return E_INVALIDARG;
        }
        wr32(x, 0, 96);
        wr32(y, 0, 96);
        S_OK
    }

    /// `PROCESS_DPI_AWARENESS`: unaware 0, system 1, per monitor 2.
    extern "win64" fn SetProcessDpiAwareness(value: u32) -> u32 {
        let ctx = match value {
            0 => CONTEXT_UNAWARE,
            1 => CONTEXT_SYSTEM_AWARE,
            2 => CONTEXT_PER_MONITOR_AWARE,
            _ => return E_INVALIDARG,
        };
        set_awareness(ctx);
        S_OK
    }

    extern "win64" fn GetProcessDpiAwareness(_process: u64, out: u64) -> u32 {
        if out == 0 {
            return E_INVALIDARG;
        }
        wr32(out, 0, awareness_of(awareness()).max(0) as u32);
        S_OK
    }

    /// `DEVICE_SCALE_FACTOR`: 100 percent.
    extern "win64" fn GetScaleFactorForMonitor(_m: u64, out: u64) -> u32 {
        if out == 0 {
            return E_INVALIDARG;
        }
        wr32(out, 0, 100);
        S_OK
    }
}
