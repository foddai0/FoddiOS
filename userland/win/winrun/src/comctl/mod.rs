//! The common controls of COMCTL32, written from Microsoft's public
//! documentation of their classes, styles, messages and notifications:
//! image lists, the toolbar, the status bar, tooltips, the progress bar,
//! the trackbar and the up-down control, window subclassing
//! (`SetWindowSubclass`) and `TrackMouseEvent`.
//!
//! Like the standard controls in `controls`, they are ordinary window
//! classes whose procedures live in winrun, registered with the
//! built-in classes; `InitCommonControls(Ex)` only has to make sure that
//! happened. They talk to their parents with `WM_NOTIFY` (an `NMHDR`
//! first) and, for the scrolling ones, `WM_HSCROLL`/`WM_VSCROLL`.

pub mod bars;
pub mod glyphs;
pub mod header;
pub mod imagelist;
pub mod listview;
pub mod status;
pub mod subclass;
pub mod tab;
pub mod toolbar;
pub mod tooltip;
pub mod treeview;

use crate::controls;
use crate::gdi::{self, Object};
use crate::user::{self, Create, Msg, wm};
use alloc::string::String;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;

pub const WM_NOTIFY: u32 = 0x004e;
pub const WM_MOUSEHOVER: u32 = 0x02a1;
pub const WM_MOUSELEAVE: u32 = 0x02a3;

// Messages every common control answers.
pub const CCM_SETBKCOLOR: u32 = 0x2001;
const CCM_SETUNICODEFORMAT: u32 = 0x2005;
const CCM_GETUNICODEFORMAT: u32 = 0x2006;
const CCM_SETVERSION: u32 = 0x2007;
const CCM_GETVERSION: u32 = 0x2008;

// Common control styles: where a bar sits in its parent.
pub const CCS_TOP: u32 = 0x1;
pub const CCS_NOMOVEY: u32 = 0x2;
pub const CCS_BOTTOM: u32 = 0x3;
pub const CCS_NORESIZE: u32 = 0x4;
pub const CCS_NOPARENTALIGN: u32 = 0x8;

// Notification codes shared by the controls.
pub const NM_CLICK: i32 = -2;

/// `CLR_NONE` and `CLR_DEFAULT`, as colours are passed to the controls.
pub const CLR_NONE: u32 = 0xffff_ffff;
pub const CLR_DEFAULT: u32 = 0xff00_0000;

/// State kept by one of the controls: only touched while holding the
/// winrun lock.
pub struct Global<T>(UnsafeCell<T>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl<T> Sync for Global<T> {}

impl<T> Global<T> {
    pub const fn new(v: T) -> Global<T> {
        Global(UnsafeCell::new(v))
    }

    /// The state. Callers do not keep the reference across a call into
    /// the program (which releases the lock).
    #[allow(clippy::mut_from_ref)]
    pub fn get(&self) -> &mut T {
        // SAFETY: see the `Sync` implementation; the winrun lock gives
        // one thread at a time, and no reference outlives a call out.
        unsafe { &mut *self.0.get() }
    }
}

/// Registers the common control classes; `controls::ensure_registered`
/// calls this once.
pub fn register() {
    use controls::register_builtin as reg;
    reg("ToolbarWindow32", toolbar::toolbar_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("msctls_statusbar32", status::status_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("tooltips_class32", tooltip::tooltip_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg(tooltip::TIP_CLASS, tooltip::tip_proc as *const () as u64, 0, 0);
    reg("msctls_progress32", bars::progress_proc as *const () as u64, 0, 0);
    reg("msctls_trackbar32", bars::trackbar_proc as *const () as u64, 0, 0);
    reg("msctls_updown32", bars::updown_proc as *const () as u64, 0, 0);
    reg("SysHeader32", header::header_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("SysListView32", listview::listview_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("SysTreeView32", treeview::treeview_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("SysTabControl32", tab::tab_proc as *const () as u64, 0, user::CS_DBLCLKS);
}

// ---- Helpers ---------------------------------------------------------------

/// The window a control notifies: its parent, or the owner of a pop-up.
pub fn parent_of(h: u64) -> u64 {
    user::window(h).map_or(0, |w| if w.parent != 0 { w.parent } else { w.owner })
}

pub fn id_of(h: u64) -> u64 {
    user::window(h).map_or(0, |w| w.id)
}

pub fn put32(buf: &mut [u8], at: usize, v: u32) {
    buf[at..at + 4].copy_from_slice(&v.to_le_bytes());
}

pub fn put64(buf: &mut [u8], at: usize, v: u64) {
    buf[at..at + 8].copy_from_slice(&v.to_le_bytes());
}

pub fn get32(buf: &[u8], at: usize) -> u32 {
    u32::from_le_bytes(buf[at..at + 4].try_into().unwrap_or([0; 4]))
}

pub fn get64(buf: &[u8], at: usize) -> u64 {
    u64::from_le_bytes(buf[at..at + 8].try_into().unwrap_or([0; 8]))
}

/// Fills the `NMHDR` at the start of `buf`.
pub fn header(buf: &mut [u8], from: u64, id: u64, code: i32) {
    put64(buf, 0, from);
    put64(buf, 8, id);
    put32(buf, 16, code as u32);
}

/// Sends `WM_NOTIFY` with `buf`, which starts with a filled `NMHDR`, to
/// `to`.
pub fn notify_to(to: u64, buf: &mut [u8]) -> i64 {
    if to == 0 {
        return 0;
    }
    let id = get64(buf, 8);
    user::send(to, WM_NOTIFY, id, buf.as_mut_ptr() as u64, controls::unicode(to))
}

/// Sends a notification `code` from control `h` to its parent; `buf`
/// holds the whole structure and gets its `NMHDR` filled here.
pub fn notify_parent(h: u64, code: i32, buf: &mut [u8]) -> i64 {
    header(buf, h, id_of(h), code);
    notify_to(parent_of(h), buf)
}

/// The height of a line of text in font `font` (0: the default GUI
/// font).
pub fn font_line_height(font: u64) -> i32 {
    let face = match gdi::get(font) {
        Some(Object::Font { face, .. }) => *face,
        _ => gdi::DEFAULT_FACE,
    };
    let f = gdi::face(face);
    f.ascent + f.descent.abs()
}

pub fn font_text_width(font: u64, s: &str) -> i32 {
    let face = match gdi::get(font) {
        Some(Object::Font { face, .. }) => *face,
        _ => gdi::DEFAULT_FACE,
    };
    gdi::text_width(face, s)
}

pub fn font_of(h: u64) -> u64 {
    user::window(h).map_or(0, |w| w.font)
}

/// The window rectangle of a child, in its parent's client coordinates.
pub fn rect_of(h: u64) -> Rect {
    user::window(h).map_or(Rect::default(), |w| w.rect)
}

/// Places a bar control (toolbar, status bar) along an edge of its
/// parent, as its `CCS_*` styles ask: the whole width and the bar's own
/// `height`, at the top or the bottom (`bottom` when the style does not
/// say).
pub fn align(h: u64, height: i32, bottom: bool) {
    let st = controls::style(h);
    let parent = parent_of(h);
    let (pw, ph) = user::window(parent).map_or((0, 0), |w| w.client_size());
    let r = rect_of(h);
    let (mut x, mut y, mut w, mut hh) = (r.x, r.y, r.w, r.h);
    if st & CCS_NORESIZE == 0 {
        x = 0;
        w = pw;
        hh = height;
    }
    if st & CCS_NOPARENTALIGN == 0 {
        match st & 3 {
            CCS_NOMOVEY => {}
            CCS_TOP => y = 0,
            CCS_BOTTOM => y = ph - hh,
            _ => y = if bottom { ph - hh } else { 0 },
        }
    }
    if (x, y, w, hh) != (r.x, r.y, r.w, r.h) {
        user::set_rect(h, Some((x, y)), Some((w, hh)));
    }
}

/// Makes a child window of one of the built-in classes.
#[allow(clippy::too_many_arguments)]
pub fn create_child(
    class: &str,
    text: &str,
    style: u32,
    r: Rect,
    parent: u64,
    id: u64,
    instance: u64,
) -> u64 {
    let Some(class) = user::find_class(class) else { return 0 };
    user::create(Create {
        ex_style: 0,
        class,
        name: text.into(),
        style,
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
        parent,
        menu: id,
        instance,
        param: 0,
        name_ptr: 0,
        class_ptr: 0,
        unicode: true,
    })
}

/// The messages every common control answers in the same way, or
/// `None` for the control to handle.
pub fn common_message(msg: u32, wparam: u64) -> Option<i64> {
    match msg {
        // The controls always store text as Unicode.
        CCM_SETUNICODEFORMAT | CCM_GETUNICODEFORMAT => Some(1),
        CCM_SETVERSION => Some(if wparam > 6 { -1 } else { 6 }),
        CCM_GETVERSION => Some(6),
        _ => None,
    }
}

/// Parses the "left\tcentre\tright" text of status bars and draws it in
/// `r`.
pub fn draw_tabbed(dc: u64, r: Rect, text: &str, colour: u32) {
    let lh = controls::line_height(dc);
    let y = r.y + (r.h - lh) / 2;
    for (i, part) in text.splitn(3, '\t').enumerate() {
        let w = controls::width_of(dc, part);
        let x = match i {
            0 => r.x,
            1 => r.x + (r.w - w) / 2,
            _ => r.right() - w,
        };
        controls::draw(dc, x, y, part, colour);
    }
}

// ---- Mouse tracking (TrackMouseEvent) --------------------------------------

const TME_HOVER: u32 = 0x1;
const TME_LEAVE: u32 = 0x2;
const TME_QUERY: u32 = 0x4000_0000;
const TME_CANCEL: u32 = 0x8000_0000;
const HOVER_DEFAULT: u32 = 0xffff_ffff;

#[derive(Default)]
struct Tracking {
    leave: u64,
    hover: u64,
    hover_ms: u32,
    hover_timer: u64,
}

static TRACKING: Global<Tracking> =
    Global::new(Tracking { leave: 0, hover: 0, hover_ms: 0, hover_timer: 0 });

/// `TrackMouseEvent` with a `TRACKMOUSEEVENT` the program passed.
///
/// # Safety
/// `p` points at a `TRACKMOUSEEVENT` (24 bytes) or is null.
pub unsafe fn track_mouse(p: *mut u8) -> bool {
    if p.is_null() {
        return false;
    }
    // SAFETY: the caller promises a TRACKMOUSEEVENT.
    let tme = unsafe { core::slice::from_raw_parts_mut(p, 24) };
    let flags = get32(tme, 4);
    let hwnd = get64(tme, 8);
    let t = TRACKING.get();
    if flags & TME_QUERY != 0 {
        let (mut f, mut w) = (0, 0);
        if t.leave != 0 {
            f |= TME_LEAVE;
            w = t.leave;
        }
        if t.hover != 0 {
            f |= TME_HOVER;
            w = t.hover;
        }
        put32(tme, 4, f);
        put64(tme, 8, w);
        put32(tme, 16, t.hover_ms);
        return true;
    }
    if !user::is_window(hwnd) {
        return false;
    }
    if flags & TME_CANCEL != 0 {
        if flags & TME_LEAVE != 0 && t.leave == hwnd {
            t.leave = 0;
        }
        if flags & TME_HOVER != 0 && t.hover == hwnd {
            stop_hover();
        }
        return true;
    }
    if flags & TME_LEAVE != 0 {
        t.leave = hwnd;
    }
    if flags & TME_HOVER != 0 {
        let ms = match get32(tme, 16) {
            HOVER_DEFAULT | 0 => 400,
            ms => ms,
        };
        stop_hover();
        let t = TRACKING.get();
        t.hover = hwnd;
        t.hover_ms = ms;
        if let Some(f) = crate::threads::thunk(hover_timer as *const () as u64) {
            t.hover_timer = user::set_timer(0, 0, ms, f);
        }
    }
    true
}

fn stop_hover() {
    let t = TRACKING.get();
    if t.hover_timer != 0 {
        user::kill_timer(0, t.hover_timer);
    }
    t.hover = 0;
    t.hover_timer = 0;
}

extern "win64" fn hover_timer(_h: u64, _msg: u32, _id: u64, _time: u64) -> i64 {
    let hwnd = TRACKING.get().hover;
    stop_hover();
    if hwnd != 0 && user::is_window(hwnd) {
        let (sx, sy) = user::cursor();
        let (ox, oy) = user::client_to_screen(hwnd);
        user::post(hwnd, WM_MOUSEHOVER, 0, user::make_lparam(sx - ox, sy - oy));
    }
    0
}

/// Sees every mouse message before its window does: tooltips that
/// watch their tools (`TTF_SUBCLASS`) and `TrackMouseEvent`.
pub fn relay(m: &Msg) {
    if !(wm::MOUSEMOVE..=0x020e).contains(&m.message) {
        return;
    }
    let t = TRACKING.get();
    if m.message == wm::MOUSEMOVE {
        if t.leave != 0 && t.leave != m.hwnd {
            let leave = core::mem::take(&mut t.leave);
            user::post(leave, WM_MOUSELEAVE, 0, 0);
        }
        if t.hover != 0 && t.hover != m.hwnd {
            stop_hover();
        }
    }
    tooltip::relay_all(m.hwnd, m.message, m.lparam);
}

/// A window is being destroyed: forget what refers to it.
pub fn forget(h: u64) {
    let t = TRACKING.get();
    if t.leave == h {
        t.leave = 0;
    }
    if t.hover == h {
        stop_hover();
    }
}

/// The window being painted may be under an open tooltip: paint the tip
/// again after it.
pub fn repaint_over(painted: u64) {
    tooltip::repaint_over(painted);
}

/// A string resource of `module` as text.
pub fn resource_string(module: u64, id: u32) -> Option<String> {
    let (at, len) = crate::resources::string(module, id)?;
    // SAFETY: `resources::string` returns a span inside the mapped image.
    let units = unsafe { core::slice::from_raw_parts(at as *const u16, len) };
    Some(String::from_utf16_lossy(units))
}
