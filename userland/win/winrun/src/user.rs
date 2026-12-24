//! USER: windows, window classes, message queues and input, the state
//! behind user32 (`api::user32`).
//!
//! Written from Microsoft's public documentation of windows and messages.
//! A top-level window is a display surface of the size of its client area
//! (the display server draws the title bar and border); without a display
//! (programs started by init, and tests) it is a pixel buffer in memory, so
//! a program runs and draws the same way. Child windows draw into their
//! top-level window's pixels.
//!
//! Each thread that uses windows has a message queue. Messages sent to a
//! window of another thread wait until that thread takes them (in
//! `GetMessage`, `PeekMessage` or its own `SendMessage`), as on Windows.
//! The thread that created the first top-level window reads the display's
//! events and turns them into input messages for the windows' threads.
//!
//! All of this state is protected by the winrun lock (see `threads`):
//! nothing here keeps a reference to a window across a call into the
//! program, which may destroy it.

use crate::gdi;
use crate::threads;
use alloc::boxed::Box;
use alloc::collections::VecDeque;
use alloc::string::String;
use alloc::sync::Arc;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicI64, AtomicU8, AtomicU32, Ordering};
use foddi_gfx::Rect;
use libfoddi::display::{
    Display, EventKind, FLAG_DECORATED, FLAG_RESIZABLE, LAYER_NORMAL, PLACE_AUTO, Surface,
    TITLE_HEIGHT, key,
};
use libfoddi::ipc::{self, Handle};
use libfoddi::{println, syscall};

// ---- Messages and styles ---------------------------------------------------

#[allow(dead_code)]
pub mod wm {
    pub const NULL: u32 = 0x0000;
    pub const CREATE: u32 = 0x0001;
    pub const DESTROY: u32 = 0x0002;
    pub const MOVE: u32 = 0x0003;
    pub const SIZE: u32 = 0x0005;
    pub const ACTIVATE: u32 = 0x0006;
    pub const SETFOCUS: u32 = 0x0007;
    pub const KILLFOCUS: u32 = 0x0008;
    pub const ENABLE: u32 = 0x000a;
    pub const SETTEXT: u32 = 0x000c;
    pub const GETTEXT: u32 = 0x000d;
    pub const GETTEXTLENGTH: u32 = 0x000e;
    pub const PAINT: u32 = 0x000f;
    pub const CLOSE: u32 = 0x0010;
    pub const QUIT: u32 = 0x0012;
    pub const ERASEBKGND: u32 = 0x0014;
    pub const SHOWWINDOW: u32 = 0x0018;
    pub const SETCURSOR: u32 = 0x0020;
    pub const MOUSEACTIVATE: u32 = 0x0021;
    pub const GETMINMAXINFO: u32 = 0x0024;
    pub const SETFONT: u32 = 0x0030;
    pub const GETFONT: u32 = 0x0031;
    pub const WINDOWPOSCHANGED: u32 = 0x0047;
    pub const NCCREATE: u32 = 0x0081;
    pub const NCCALCSIZE: u32 = 0x0083;
    pub const NCDESTROY: u32 = 0x0082;
    pub const NCHITTEST: u32 = 0x0084;
    pub const KEYDOWN: u32 = 0x0100;
    pub const KEYUP: u32 = 0x0101;
    pub const CHAR: u32 = 0x0102;
    pub const SYSKEYDOWN: u32 = 0x0104;
    pub const SYSKEYUP: u32 = 0x0105;
    pub const SYSCHAR: u32 = 0x0106;
    pub const COMMAND: u32 = 0x0111;
    pub const SYSCOMMAND: u32 = 0x0112;
    pub const TIMER: u32 = 0x0113;
    pub const HSCROLL: u32 = 0x0114;
    pub const VSCROLL: u32 = 0x0115;
    pub const MOUSEMOVE: u32 = 0x0200;
    pub const LBUTTONDOWN: u32 = 0x0201;
    pub const LBUTTONUP: u32 = 0x0202;
    pub const LBUTTONDBLCLK: u32 = 0x0203;
    pub const RBUTTONDOWN: u32 = 0x0204;
    pub const RBUTTONUP: u32 = 0x0205;
    pub const MBUTTONDOWN: u32 = 0x0207;
    pub const MBUTTONUP: u32 = 0x0208;
    pub const MOUSEWHEEL: u32 = 0x020a;
    pub const CAPTURECHANGED: u32 = 0x0215;
    pub const USER: u32 = 0x0400;
}

#[allow(dead_code)]
pub mod ws {
    pub const OVERLAPPED: u32 = 0;
    pub const POPUP: u32 = 0x8000_0000;
    pub const CHILD: u32 = 0x4000_0000;
    pub const VISIBLE: u32 = 0x1000_0000;
    pub const DISABLED: u32 = 0x0800_0000;
    pub const CAPTION: u32 = 0x00c0_0000;
    pub const BORDER: u32 = 0x0080_0000;
    pub const THICKFRAME: u32 = 0x0004_0000;
    pub const EX_CLIENTEDGE: u32 = 0x0000_0200;
}

pub const CS_DBLCLKS: u32 = 0x0008;
pub const SC_CLOSE: u64 = 0xf060;
/// `CW_USEDEFAULT` as the 32-bit int it is.
pub const CW_USEDEFAULT: i32 = i32::MIN;

/// Bits on a queue's notification object.
const POSTED_BIT: u64 = 2;
const TIMER_BIT: u64 = 4;

/// Default size of a top-level window.
const DEFAULT_SIZE: (i32, i32) = (640, 480);
/// Screen size without a display.
pub const HEADLESS_SCREEN: (i32, i32) = (1280, 800);

// ---- Classes and windows ---------------------------------------------------

pub struct Class {
    /// As registered; compared without regard to case.
    pub name: String,
    pub atom: u16,
    pub style: u32,
    pub wndproc: u64,
    pub cls_extra: Vec<u8>,
    pub wnd_extra: usize,
    pub instance: u64,
    pub icon: u64,
    pub icon_small: u64,
    pub cursor: u64,
    pub background: u64,
    pub menu_name: u64,
    /// Registered with the "W" function: its window procedure gets
    /// UTF-16 text.
    pub unicode: bool,
}

pub enum Backing {
    Surface(Surface),
    Memory(Box<[u32]>),
}

/// What a top-level window has besides the common fields.
pub struct Top {
    pub backing: Backing,
    pub width: i32,
    pub height: i32,
    /// Drawn and not yet shown on the display (client coordinates).
    pub dirty: Option<Rect>,
}

pub struct Window {
    pub handle: u64,
    pub class: usize,
    pub wndproc: u64,
    pub unicode: bool,
    pub style: u32,
    pub ex_style: u32,
    pub parent: u64,
    pub owner: u64,
    /// The control id of a child window, the menu of a top-level one.
    pub id: u64,
    pub instance: u64,
    /// Window rectangle: screen coordinates for a top-level window, the
    /// parent's client coordinates for a child.
    pub rect: Rect,
    pub text: String,
    pub extra: Vec<u8>,
    pub user_data: u64,
    pub thread: u32,
    pub visible: bool,
    /// Needs painting (client coordinates) and whether to erase first.
    pub update: Option<Rect>,
    pub erase: bool,
    pub top: Option<Top>,
    pub font: u64,
    pub destroying: bool,
    /// Properties (`SetProp`): name atom or string, value.
    pub props: Vec<(String, u64)>,
    /// Scroll bars: horizontal, vertical, and a SCROLLBAR control's own.
    pub scroll: [crate::scroll::Bar; 3],
    /// Place among the siblings: higher is above (`winpos`).
    pub z: i64,
    /// A child window whose procedure answered `WM_NCCALCSIZE` itself:
    /// the insets it chose, in place of borders and scroll bars (Chromium's
    /// windows draw no frame).
    pub frame: Option<(i32, i32, i32, i32)>,
}

impl Window {
    /// The decorations the display server draws around a top-level
    /// window (left, top, right, bottom): none for a child.
    pub fn deco(&self) -> (i32, i32, i32, i32) {
        if self.parent == 0 && self.style & ws::CAPTION == ws::CAPTION {
            (1, TITLE_HEIGHT, 1, 1)
        } else {
            (0, 0, 0, 0)
        }
    }

    /// Height of the menu bar winrun draws at the top of a top-level
    /// window's pixels.
    pub fn menu_height(&self) -> i32 {
        if self.parent == 0 && crate::menus::is_menu(self.id) {
            crate::menus::BAR_HEIGHT
        } else {
            0
        }
    }

    /// Size of a top-level window's pixels: menu bar and client area.
    pub fn buffer_size(&self) -> (i32, i32) {
        let (l, t, r, b) = self.deco();
        ((self.rect.w - l - r).max(1), (self.rect.h - t - b).max(1))
    }

    /// The non-client insets (left, top, right, bottom): decorations,
    /// menu bar, border and scroll bars.
    pub fn insets(&self) -> (i32, i32, i32, i32) {
        if let Some(f) = self.frame {
            return f;
        }
        let (l, t, mut r, mut b) = self.border();
        if self.style & crate::scroll::WS_VSCROLL != 0 {
            r += crate::scroll::SIZE;
        }
        if self.style & crate::scroll::WS_HSCROLL != 0 {
            b += crate::scroll::SIZE;
        }
        (l, t, r, b)
    }

    /// The non-client insets without the scroll bars.
    pub fn border(&self) -> (i32, i32, i32, i32) {
        if self.parent == 0 {
            let (l, t, r, b) = self.deco();
            return (l, t + self.menu_height(), r, b);
        }
        if self.ex_style & ws::EX_CLIENTEDGE != 0 {
            (2, 2, 2, 2)
        } else if self.style & ws::BORDER != 0 {
            (1, 1, 1, 1)
        } else {
            (0, 0, 0, 0)
        }
    }

    /// Size of the client area.
    pub fn client_size(&self) -> (i32, i32) {
        let (l, t, r, b) = self.insets();
        ((self.rect.w - l - r).max(0), (self.rect.h - t - b).max(0))
    }

    pub fn client(&self) -> Rect {
        let (w, h) = self.client_size();
        Rect::new(0, 0, w, h)
    }
}

/// A message, as in `MSG`.
#[derive(Clone, Copy, Default)]
pub struct Msg {
    pub hwnd: u64,
    pub message: u32,
    pub wparam: u64,
    pub lparam: u64,
    pub time: u32,
    pub pt: (i32, i32),
    /// `MSG.lPrivate`: for key messages, the character and the modifier
    /// keys (see `key_private`).
    pub private: u32,
}

/// A message sent to a window of another thread, waiting for its answer.
pub struct Sent {
    pub msg: Msg,
    result: AtomicI64,
    done: AtomicU32,
}

struct Timer {
    hwnd: u64,
    id: u64,
    period: u64,
    due: u64,
    proc_: u64,
}

pub struct Queue {
    thread: u32,
    posted: VecDeque<Msg>,
    sent: VecDeque<Arc<Sent>>,
    quit: Option<u64>,
    timers: Vec<Timer>,
    notify: Handle,
    /// When the earliest timer armed on `notify` fires (ms since boot).
    armed: u64,
    /// The last message taken, for `GetMessagePos`/`GetMessageTime` and
    /// the key state.
    pub last: Msg,
}

struct State {
    classes: Vec<Option<Class>>,
    windows: Vec<Option<Box<Window>>>,
    queues: Vec<Queue>,
    display: Option<Display>,
    /// The thread that reads the display's events.
    display_thread: u32,
    focus: u64,
    active: u64,
    capture: u64,
    cursor: (i32, i32),
    /// The top-level window the pointer is over (its last mouse event).
    pointer_top: u64,
    buttons: u64,
    /// The last button press (button, time, x, y) for double clicks.
    last_click: (u32, u32, i32, i32),
    next_atom: u16,
    next_timer: u64,
    /// No display was given or it could not be reached.
    headless: bool,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State {
    classes: Vec::new(),
    windows: Vec::new(),
    queues: Vec::new(),
    display: None,
    display_thread: 0,
    focus: 0,
    active: 0,
    capture: 0,
    cursor: (0, 0),
    pointer_top: 0,
    buttons: 0,
    last_click: (0, 0, 0, 0),
    next_atom: 0xc000,
    next_timer: 1,
    headless: false,
}));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; callers do not keep the reference across a
    // call out of winrun.
    unsafe { &mut *STATE.0.get() }
}

const HWND_BASE: u64 = 0x0001_0000;

pub fn window(h: u64) -> Option<&'static mut Window> {
    let off = (h & 0xffff_ffff).checked_sub(HWND_BASE)?;
    if off % 4 != 0 {
        return None;
    }
    state().windows.get_mut((off / 4) as usize)?.as_deref_mut()
}

pub fn is_window(h: u64) -> bool {
    window(h).is_some()
}

/// All windows, in creation order (parents before their children).
pub fn all() -> Vec<u64> {
    state().windows.iter().flatten().map(|w| w.handle).collect()
}

/// The children of `h`, bottom first (in creation order unless
/// `SetWindowPos` moved them).
pub fn children(h: u64) -> Vec<u64> {
    let mut v: Vec<(i64, u64)> = state()
        .windows
        .iter()
        .flatten()
        .filter(|w| w.parent == h)
        .map(|w| (w.z, w.handle))
        .collect();
    v.sort();
    v.into_iter().map(|(_, x)| x).collect()
}

/// The z value of a new window: above everything made before.
fn next_z() -> i64 {
    static NEXT: core::sync::atomic::AtomicI64 = core::sync::atomic::AtomicI64::new(1 << 32);
    NEXT.fetch_add(1, core::sync::atomic::Ordering::Relaxed)
}

/// The top-level window that `h` belongs to.
pub fn top_of(mut h: u64) -> Option<u64> {
    loop {
        let w = window(h)?;
        if w.parent == 0 {
            return Some(h);
        }
        h = w.parent;
    }
}

/// Origin of `h`'s client area in its top-level window's client area.
pub fn client_origin(h: u64) -> Option<(i32, i32)> {
    let w = window(h)?;
    if w.parent == 0 {
        return Some((0, w.menu_height()));
    }
    let (px, py) = client_origin(w.parent)?;
    let (l, t, _, _) = w.insets();
    Some((px + w.rect.x + l, py + w.rect.y + t))
}

/// Screen position of `h`'s client area.
pub fn client_to_screen(h: u64) -> (i32, i32) {
    let Some(top) = top_of(h).and_then(window) else { return (0, 0) };
    let (l, t, _, _) = top.deco();
    let (tx, ty) = (top.rect.x + l, top.rect.y + t);
    let (ox, oy) = client_origin(h).unwrap_or((0, 0));
    (tx + ox, ty + oy)
}

pub fn class(i: usize) -> Option<&'static mut Class> {
    state().classes.get_mut(i)?.as_mut()
}

// ---- Classes ---------------------------------------------------------------

pub fn register_class(c: Class) -> u16 {
    let s = state();
    if find_class(&c.name).is_some() {
        return 0;
    }
    let atom = s.next_atom;
    s.next_atom += 1;
    s.classes.push(Some(Class { atom, ..c }));
    atom
}

/// A class by name, or by atom given as "#<n>" (see `class_name`).
pub fn find_class(name: &str) -> Option<usize> {
    crate::controls::ensure_registered();
    let atom = name.strip_prefix('#').and_then(|n| n.parse::<u16>().ok());
    state().classes.iter().position(|c| {
        // "#32770" is both a name (the dialog class) and an atom form.
        c.as_ref().is_some_and(|c| atom == Some(c.atom) || c.name.eq_ignore_ascii_case(name))
    })
}

pub fn unregister_class(name: &str) -> bool {
    let Some(i) = find_class(name) else { return false };
    if state().windows.iter().flatten().any(|w| w.class == i) {
        return false;
    }
    state().classes[i] = None;
    true
}

// ---- Queues ----------------------------------------------------------------

fn queue_index(thread: u32) -> usize {
    let s = state();
    if let Some(i) = s.queues.iter().position(|q| q.thread == thread) {
        return i;
    }
    let notify = ipc::notify_create().unwrap_or(0);
    s.queues.push(Queue {
        thread,
        posted: VecDeque::new(),
        sent: VecDeque::new(),
        quit: None,
        timers: Vec::new(),
        notify,
        armed: 0,
        last: Msg::default(),
    });
    s.queues.len() - 1
}

pub fn queue() -> &'static mut Queue {
    let i = queue_index(threads::current_id());
    &mut state().queues[i]
}

fn queue_of(thread: u32) -> &'static mut Queue {
    let i = queue_index(thread);
    &mut state().queues[i]
}

fn wake(q: &Queue) {
    if q.thread != threads::current_id() {
        let _ = ipc::notify_signal(q.notify, POSTED_BIT);
    }
}

pub fn now() -> u64 {
    syscall::time_now_ms()
}

fn stamp(mut m: Msg) -> Msg {
    m.time = now() as u32;
    m.pt = state().cursor;
    m
}

/// `PostMessage`: to the queue of the window's thread (or of the current
/// thread for `hwnd` 0).
pub fn post(hwnd: u64, message: u32, wparam: u64, lparam: u64) -> bool {
    let thread = if hwnd == 0 {
        threads::current_id()
    } else {
        match window(hwnd) {
            Some(w) => w.thread,
            None => return false,
        }
    };
    post_to_thread(thread, Msg { hwnd, message, wparam, lparam, ..Msg::default() })
}

pub fn post_to_thread(thread: u32, m: Msg) -> bool {
    let q = queue_of(thread);
    q.posted.push_back(stamp(m));
    wake(q);
    true
}

pub fn post_quit(code: u64) {
    queue().quit = Some(code);
}

// ---- Calling window procedures ---------------------------------------------

type WndProc = extern "win64" fn(u64, u32, u64, u64) -> i64;

/// Calls a window procedure of the program, without the winrun lock.
pub fn call_proc(proc_: u64, hwnd: u64, message: u32, wparam: u64, lparam: u64) -> i64 {
    if proc_ == 0 {
        return 0;
    }
    // SAFETY: a window procedure of the program (or one of winrun's own
    // exports, reached through its thunk).
    let f: WndProc = unsafe { core::mem::transmute(proc_) };
    threads::call_out(|| f(hwnd, message, wparam, lparam))
}

/// `SendMessage`: calls the window procedure now when the window belongs
/// to this thread, else waits until its thread takes the message.
/// `unicode` tells how the caller passes text (`SendMessageA`/`W`).
pub fn send(hwnd: u64, message: u32, wparam: u64, lparam: u64, unicode: bool) -> i64 {
    let Some(w) = window(hwnd) else { return 0 };
    if w.thread == threads::current_id() {
        return deliver(hwnd, message, wparam, lparam, unicode);
    }
    let sent = Arc::new(Sent {
        msg: Msg { hwnd, message, wparam, lparam, ..Msg::default() },
        result: AtomicI64::new(0),
        done: AtomicU32::new(0),
    });
    let q = queue_of(w.thread);
    q.sent.push_back(sent.clone());
    let _ = ipc::notify_signal(q.notify, POSTED_BIT);
    while sent.done.load(Ordering::Acquire) == 0 {
        // Answer messages sent to this thread meanwhile (no deadlock when
        // two threads send to each other).
        handle_sent();
        if sent.done.load(Ordering::Acquire) != 0 {
            break;
        }
        threads::call_out(|| syscall::futex_wait(sent.done.as_ptr(), 0, 20));
    }
    sent.result.load(Ordering::Acquire)
}

/// Answers the messages other threads sent to this thread.
fn handle_sent() {
    while let Some(s) = queue().sent.pop_front() {
        let m = s.msg;
        let r = deliver(m.hwnd, m.message, m.wparam, m.lparam, false);
        s.result.store(r, Ordering::Release);
        s.done.store(1, Ordering::Release);
        syscall::futex_wake(s.done.as_ptr(), 1);
    }
}

/// Calls the window procedure of `hwnd`, converting text between the
/// caller's and the procedure's character sets where a message carries
/// text.
pub fn deliver(hwnd: u64, message: u32, wparam: u64, lparam: u64, unicode: bool) -> i64 {
    let Some(w) = window(hwnd) else { return 0 };
    let (proc_, proc_unicode) = (w.wndproc, w.unicode);
    let length_query = matches!(message, 0x018a | 0x0149);
    if proc_unicode == unicode || (lparam == 0 && !length_query) {
        return call_proc(proc_, hwnd, message, wparam, lparam);
    }
    match message {
        // EM_REPLACESEL carries text like WM_SETTEXT.
        wm::SETTEXT | 0x00c2 => {
            let text = read_text(lparam, unicode);
            let buf = encode(&text, proc_unicode);
            call_proc(proc_, hwnd, message, wparam, buf.as_ptr() as u64)
        }
        // List box and combo box messages with text.
        0x0180 | 0x0181 | 0x018c | 0x018f | 0x01a2 | 0x0143 | 0x014a | 0x014c | 0x014d | 0x0158
            if crate::lists::takes_text(message, w.style) =>
        {
            let text = read_text(lparam, unicode);
            let buf = encode(&text, proc_unicode);
            call_proc(proc_, hwnd, message, wparam, buf.as_ptr() as u64)
        }
        0x0189 | 0x0148 | 0x018a | 0x0149 if crate::lists::takes_text(message, w.style) => {
            // LB_GETTEXT, CB_GETLBTEXT and their lengths: the text is
            // fetched whole and converted.
            let len_msg = if message == 0x0189 || message == 0x018a { 0x018a } else { 0x0149 };
            let n = call_proc(proc_, hwnd, len_msg, wparam, 0);
            if n < 0 {
                return n;
            }
            let get_msg = if len_msg == 0x018a { 0x0189 } else { 0x0148 };
            let mut buf = alloc::vec![0u8; (n as usize + 1) * 4];
            call_proc(proc_, hwnd, get_msg, wparam, buf.as_mut_ptr() as u64);
            let text = read_text(buf.as_ptr() as u64, proc_unicode);
            let len = text_len(&text, unicode);
            if message == get_msg {
                write_text(&text, lparam, len + 1, unicode);
            }
            len as i64
        }
        wm::GETTEXT => {
            // Let the procedure fill a buffer of its own kind, then convert.
            let mut buf = alloc::vec![0u8; (wparam as usize + 1) * 4];
            let cap = if proc_unicode { buf.len() / 2 } else { buf.len() };
            call_proc(proc_, hwnd, message, cap as u64, buf.as_mut_ptr() as u64);
            let text = read_text(buf.as_ptr() as u64, proc_unicode);
            write_text(&text, lparam, wparam as usize, unicode) as i64
        }
        _ => call_proc(proc_, hwnd, message, wparam, lparam),
    }
}

// ---- Text helpers ----------------------------------------------------------

/// Reads a NUL-terminated string of the program (UTF-16 or UTF-8).
pub fn read_text(p: u64, unicode: bool) -> String {
    // SAFETY: the program passes a NUL-terminated string or null.
    unsafe {
        if unicode {
            crate::api::utf16_to_string(crate::api::wstr(p as *const u16))
        } else {
            String::from_utf8_lossy(crate::api::cstr(p as *const u8)).into_owned()
        }
    }
}

/// The NUL-terminated encoding of `s`, as bytes.
pub fn encode(s: &str, unicode: bool) -> Vec<u8> {
    if unicode {
        s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes).collect()
    } else {
        s.bytes().chain([0]).collect()
    }
}

/// Copies `s` to the program's buffer of `cap` characters (including the
/// NUL), truncated; returns the characters copied without the NUL.
pub fn write_text(s: &str, buf: u64, cap: usize, unicode: bool) -> usize {
    if buf == 0 || cap == 0 {
        return 0;
    }
    // SAFETY: the program's buffer holds `cap` characters.
    unsafe {
        if unicode {
            let out = core::slice::from_raw_parts_mut(buf as *mut u16, cap);
            let mut n = 0;
            for u in s.encode_utf16().take(cap - 1) {
                out[n] = u;
                n += 1;
            }
            out[n] = 0;
            n
        } else {
            let out = core::slice::from_raw_parts_mut(buf as *mut u8, cap);
            let mut n = s.len().min(cap - 1);
            while !s.is_char_boundary(n) {
                n -= 1;
            }
            out[..n].copy_from_slice(&s.as_bytes()[..n]);
            out[n] = 0;
            n
        }
    }
}

/// Length of `s` in the caller's characters.
pub fn text_len(s: &str, unicode: bool) -> usize {
    if unicode { s.encode_utf16().count() } else { s.len() }
}

// ---- Creating and destroying windows ---------------------------------------

pub struct Create {
    pub ex_style: u32,
    pub class: usize,
    pub name: String,
    pub style: u32,
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    pub parent: u64,
    pub menu: u64,
    pub instance: u64,
    pub param: u64,
    /// The caller's strings, passed on in `CREATESTRUCT`.
    pub name_ptr: u64,
    pub class_ptr: u64,
    pub unicode: bool,
}

/// The display, opened on first use if winrun was given one.
fn display() -> Option<&'static mut Display> {
    let s = state();
    if s.display.is_none() && !s.headless {
        let args = libfoddi::start_args();
        // A console program keeps the display for its console window.
        if args[2] != 1 || crate::window::get().is_some() {
            s.headless = true;
            return None;
        }
        match Display::connect(crate::DISPLAY) {
            Ok(d) => {
                foddi_gfx::theme::apply(d.appearance);
                s.display_thread = threads::current_id();
                // The display thread's queue waits on the display's
                // notification: events and posted messages wake it.
                let q = queue();
                let own = core::mem::replace(&mut q.notify, d.notification);
                let _ = ipc::cap_close(own);
                s.display = Some(d);
            }
            Err(e) => {
                println!("winrun: no display for windows: error {e}");
                s.headless = true;
            }
        }
    }
    state().display.as_mut()
}

/// Puts text on the display's system clipboard. Returns its sequence
/// number, or `None` without a display.
pub fn clipboard_set(text: &[u8]) -> Option<u64> {
    display()?.set_clipboard(text).ok()
}

/// The system clipboard's length and sequence number.
pub fn clipboard_info() -> Option<(usize, u64)> {
    display()?.clipboard_info().ok()
}

/// Reads the system clipboard into `buf`: its whole length and sequence.
pub fn clipboard_read(buf: &mut [u8]) -> Option<(usize, u64)> {
    display()?.clipboard(buf).ok()
}

/// Whether windows appear on a display (not only in memory).
pub fn has_display() -> bool {
    display().is_some()
}

pub fn screen_size() -> (i32, i32) {
    match display() {
        Some(d) => (d.width as i32, d.height as i32),
        None => HEADLESS_SCREEN,
    }
}

/// `CreateWindowEx`. Returns the window, or 0 if `WM_NCCREATE` or
/// `WM_CREATE` refused it.
pub fn create(c: Create) -> u64 {
    let s = state();
    let Some(cls) = class(c.class) else { return 0 };
    let child = c.style & ws::CHILD != 0;
    if child && window(c.parent).is_none() {
        return 0;
    }
    // A top-level window's "parent" is its owner.
    let (parent, owner) = if child { (c.parent, 0) } else { (0, c.parent) };
    let (mut x, mut y, mut w, mut h) = (c.x, c.y, c.w, c.h);
    if !child {
        if x == CW_USEDEFAULT {
            (x, y) = (PLACE_AUTO, PLACE_AUTO);
        }
        if w == CW_USEDEFAULT {
            (w, h) = DEFAULT_SIZE;
        }
    } else {
        if x == CW_USEDEFAULT {
            (x, y) = (0, 0);
        }
        if w == CW_USEDEFAULT {
            (w, h) = (0, 0);
        }
    }
    let slot = s.windows.iter().position(Option::is_none).unwrap_or_else(|| {
        s.windows.push(None);
        s.windows.len() - 1
    });
    let handle = HWND_BASE + slot as u64 * 4;
    let mut win = Box::new(Window {
        handle,
        class: c.class,
        wndproc: cls.wndproc,
        unicode: cls.unicode,
        style: c.style,
        ex_style: c.ex_style,
        parent,
        owner,
        id: c.menu,
        instance: c.instance,
        rect: Rect::new(x, y, w.max(0), h.max(0)),
        text: String::new(),
        extra: alloc::vec![0; cls.wnd_extra],
        user_data: 0,
        thread: threads::current_id(),
        visible: false,
        update: None,
        erase: false,
        top: None,
        font: 0,
        destroying: false,
        props: Vec::new(),
        scroll: Default::default(),
        z: next_z(),
        frame: None,
    });
    if !child {
        let (cw, ch) = win.buffer_size();
        let (l, t, _, _) = win.deco();
        let auto = x == PLACE_AUTO;
        let backing = match display() {
            Some(d) => {
                let mut flags = LAYER_NORMAL;
                if c.style & ws::CAPTION == ws::CAPTION {
                    flags |= FLAG_DECORATED;
                }
                if c.style & ws::THICKFRAME != 0 {
                    flags |= FLAG_RESIZABLE;
                }
                let (sx, sy) = if auto { (PLACE_AUTO, PLACE_AUTO) } else { (x + l, y + t) };
                match d.create(cw, ch, sx, sy, flags, &c.name) {
                    Ok(sf) => Backing::Surface(sf),
                    Err(e) => {
                        println!("winrun: no surface for a window: error {e}");
                        Backing::Memory(alloc::vec![0xffffff; (cw * ch) as usize].into())
                    }
                }
            }
            None => Backing::Memory(alloc::vec![0xffffff; (cw * ch) as usize].into()),
        };
        if auto {
            // Where the display puts it is not known: a plausible place.
            win.rect.x = 100;
            win.rect.y = 100;
        }
        win.top = Some(Top { backing, width: cw, height: ch, dirty: None });
    }
    win.text = c.name.clone();
    let rect = win.rect;
    s.windows[slot] = Some(win);
    // CREATESTRUCT, as the window procedure sees it.
    let mut cs = [0u8; 80];
    let put = |cs: &mut [u8; 80], at: usize, v: &[u8]| cs[at..at + v.len()].copy_from_slice(v);
    put(&mut cs, 0, &c.param.to_le_bytes());
    put(&mut cs, 8, &c.instance.to_le_bytes());
    put(&mut cs, 16, &c.menu.to_le_bytes());
    put(&mut cs, 24, &c.parent.to_le_bytes());
    put(&mut cs, 32, &rect.h.to_le_bytes());
    put(&mut cs, 36, &rect.w.to_le_bytes());
    put(&mut cs, 40, &rect.y.to_le_bytes());
    put(&mut cs, 44, &rect.x.to_le_bytes());
    put(&mut cs, 48, &c.style.to_le_bytes());
    let (name_buf, class_buf);
    let (name_ptr, class_ptr) = if c.unicode == cls_unicode(c.class) {
        (c.name_ptr, c.class_ptr)
    } else {
        name_buf = encode(&c.name, !c.unicode);
        class_buf = encode(&class(c.class).map_or(String::new(), |k| k.name.clone()), !c.unicode);
        (name_buf.as_ptr() as u64, class_buf.as_ptr() as u64)
    };
    put(&mut cs, 56, &name_ptr.to_le_bytes());
    put(&mut cs, 64, &class_ptr.to_le_bytes());
    put(&mut cs, 72, &c.ex_style.to_le_bytes());
    let csp = cs.as_ptr() as u64;
    let unicode = cls_unicode(c.class);
    // As on Windows, a sizable or captioned top-level window first gets
    // `WM_GETMINMAXINFO`, and its size stays within the tracking sizes.
    if parent == 0 && c.style & (ws::THICKFRAME | ws::CAPTION) != 0 {
        let m = crate::winpos::min_max(handle);
        let (min, max) = (m.min_track, m.max_track);
        if let Some(r) = window(handle).map(|w| w.rect) {
            let size = (r.w.clamp(min.0, max.0.max(min.0)), r.h.clamp(min.1, max.1.max(min.1)));
            if size != (r.w, r.h) {
                apply_rect(handle, None, Some(size));
            }
        }
    }
    if deliver(handle, wm::NCCREATE, 0, csp, unicode) == 0 {
        destroy(handle);
        return 0;
    }
    if parent != 0 {
        frame_of(handle, unicode);
    }
    if deliver(handle, wm::CREATE, 0, csp, unicode) == -1 {
        destroy(handle);
        return 0;
    }
    if !is_window(handle) {
        return 0;
    }
    let (cw, ch) = window(handle).map_or((0, 0), |w| w.client_size());
    deliver(handle, wm::SIZE, 0, make_lparam(cw, ch), unicode);
    deliver(handle, wm::MOVE, 0, make_lparam(rect.x, rect.y), unicode);
    if c.style & ws::VISIBLE != 0 {
        show(handle, true);
    }
    handle
}

/// Asks a child window's procedure for its client area (`WM_NCCALCSIZE`
/// with the window rectangle): one that does not leave it to
/// `DefWindowProc` gets the insets it answered.
fn frame_of(h: u64, unicode: bool) {
    let Some(r) = window(h).map(|w| w.rect) else { return };
    let mut rect = [r.x, r.y, r.right(), r.bottom()];
    NC_DEFAULT.store(false, core::sync::atomic::Ordering::Relaxed);
    deliver(h, wm::NCCALCSIZE, 0, rect.as_mut_ptr() as u64, unicode);
    if NC_DEFAULT.load(core::sync::atomic::Ordering::Relaxed) {
        return;
    }
    let insets = (rect[0] - r.x, rect[1] - r.y, r.right() - rect[2], r.bottom() - rect[3]);
    if let Some(w) = window(h)
        && insets.0 >= 0
        && insets.1 >= 0
        && insets.2 >= 0
        && insets.3 >= 0
    {
        w.frame = Some(insets);
    }
}

/// Set when `DefWindowProc` handles `WM_NCCALCSIZE`.
pub static NC_DEFAULT: core::sync::atomic::AtomicBool = core::sync::atomic::AtomicBool::new(false);

fn cls_unicode(i: usize) -> bool {
    class(i).is_some_and(|c| c.unicode)
}

pub fn make_lparam(lo: i32, hi: i32) -> u64 {
    (lo as u16 as u64) | (hi as u16 as u64) << 16
}

/// `DestroyWindow`.
pub fn destroy(h: u64) -> bool {
    let Some(w) = window(h) else { return false };
    if w.destroying {
        return true;
    }
    w.destroying = true;
    let unicode = w.unicode;
    if w.visible {
        show(h, false);
    }
    deliver(h, wm::DESTROY, 0, 0, unicode);
    for c in children(h) {
        destroy(c);
    }
    // Owned top-level windows go with their owner.
    let owned: Vec<u64> =
        state().windows.iter().flatten().filter(|w| w.owner == h).map(|w| w.handle).collect();
    for o in owned {
        destroy(o);
    }
    deliver(h, wm::NCDESTROY, 0, 0, unicode);
    crate::comctl::forget(h);
    crate::winpos::forget(h);
    crate::icons::window_gone(h);
    let s = state();
    if s.pointer_top == h {
        s.pointer_top = 0;
    }
    for q in s.queues.iter_mut() {
        q.timers.retain(|t| t.hwnd != h);
    }
    if s.focus == h {
        s.focus = 0;
    }
    if s.active == h {
        s.active = 0;
    }
    if s.capture == h {
        s.capture = 0;
    }
    let slot = ((h & 0xffff_ffff) - HWND_BASE) as usize / 4;
    if let Some(w) = s.windows[slot].take()
        && let Some(Top { backing: Backing::Surface(sf), .. }) = w.top
        && let Some(d) = s.display.as_ref()
    {
        let _ = d.destroy(sf);
    }
    true
}

/// Shows or hides `h`, activating a top-level window it shows. Returns
/// whether it was visible.
pub fn show(h: u64, visible: bool) -> bool {
    show_ex(h, visible, true)
}

/// The top-level window the pointer is over, or 0.
pub fn pointer_window() -> u64 {
    let h = state().pointer_top;
    if is_window(h) { h } else { 0 }
}

/// Shows display pointer shape `shape` (`POINTER_*`) over top-level
/// window `h`.
pub fn set_pointer(h: u64, shape: u64) {
    if let Some(Some(Top { backing: Backing::Surface(sf), .. })) = window(h).map(|w| &w.top)
        && let Some(d) = state().display.as_ref()
    {
        let _ = d.set_cursor(sf, shape);
    }
}

/// Shows or hides the display surface of top-level window `h` without
/// changing whether Windows calls it visible (minimized windows).
pub fn surface_show(h: u64, visible: bool) {
    if let Some(Some(Top { backing: Backing::Surface(sf), .. })) = window(h).map(|w| &w.top)
        && let Some(d) = state().display.as_ref()
    {
        if visible {
            update_now(h);
            present_window(h);
        }
        let _ = d.show(sf, visible);
    }
}

/// Makes top-level window `h` inactive, taking the focus away.
pub fn deactivate(h: u64) {
    let s = state();
    if s.active != h {
        return;
    }
    s.active = 0;
    let u = window(h).is_some_and(|w| w.unicode);
    deliver(h, wm::ACTIVATE, 0, 0, u);
    set_focus(0);
}

/// Shows or hides `h`; `activate` activates a top-level window shown.
pub fn show_ex(h: u64, visible: bool, activate_it: bool) -> bool {
    let Some(w) = window(h) else { return false };
    let was = w.visible;
    if was == visible {
        return was;
    }
    w.visible = visible;
    let unicode = w.unicode;
    deliver(h, wm::SHOWWINDOW, visible as u64, 0, unicode);
    if visible {
        invalidate(h, None, true);
    } else if let Some(p) = window(h).map(|w| w.parent).filter(|&p| p != 0) {
        invalidate(p, None, true);
    }
    // A minimized window stays off the display.
    if !(visible && crate::winpos::shown(h) == crate::winpos::Shown::Minimized) {
        surface_show(h, visible);
    }
    if visible && activate_it && window(h).is_some_and(|w| w.parent == 0) {
        activate(h);
    }
    if !visible && state().active == h {
        deactivate(h);
    }
    was
}

/// Makes `h` the active window and gives it the focus.
pub fn activate(h: u64) {
    let s = state();
    if s.active == h {
        return;
    }
    let old = core::mem::replace(&mut s.active, h);
    if old != 0 && is_window(old) {
        let u = window(old).is_some_and(|w| w.unicode);
        deliver(old, wm::ACTIVATE, 0, h, u);
    }
    let u = window(h).is_some_and(|w| w.unicode);
    // WA_ACTIVE; DefWindowProc gives the focus to the window.
    deliver(h, wm::ACTIVATE, 1, old, u);
}

/// `SetFocus`: returns the window that had the focus.
pub fn set_focus(h: u64) -> u64 {
    let s = state();
    let old = s.focus;
    if old == h {
        return old;
    }
    s.focus = h;
    // Input contexts follow the focus (ADR-0126): WM_IME_SETCONTEXT,
    // inactive then active with the whole user interface shown.
    const ISC_SHOWUIALL: u64 = 0xc000_000f;
    if old != 0 && is_window(old) {
        let u = window(old).is_some_and(|w| w.unicode);
        deliver(old, crate::api::imm32::WM_IME_SETCONTEXT, 0, ISC_SHOWUIALL, u);
        deliver(old, wm::KILLFOCUS, h, 0, u);
    }
    if h != 0 {
        let u = window(h).is_some_and(|w| w.unicode);
        deliver(h, crate::api::imm32::WM_IME_SETCONTEXT, 1, ISC_SHOWUIALL, u);
        deliver(h, wm::SETFOCUS, old, 0, u);
    }
    old
}

pub fn focus() -> u64 {
    state().focus
}

pub fn active() -> u64 {
    state().active
}

pub fn set_capture(h: u64) -> u64 {
    core::mem::replace(&mut state().capture, h)
}

pub fn capture() -> u64 {
    state().capture
}

pub fn cursor() -> (i32, i32) {
    state().cursor
}

/// New position and/or size (window rectangle, in the parent's client
/// coordinates or on the screen), through `SetWindowPos`.
pub fn set_rect(h: u64, x: Option<(i32, i32)>, size: Option<(i32, i32)>) {
    use crate::winpos::{SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE, SWP_NOZORDER};
    let mut flags = SWP_NOZORDER | SWP_NOACTIVATE;
    if x.is_none() {
        flags |= SWP_NOMOVE;
    }
    if size.is_none() {
        flags |= SWP_NOSIZE;
    }
    let (px, py) = x.unwrap_or((0, 0));
    let (cx, cy) = size.unwrap_or((0, 0));
    crate::winpos::set_pos(h, 0, px, py, cx, cy, flags);
}

/// Changes the rectangle of `h` and its display surface, without
/// messages but repainting; `winpos::set_pos` tells the window.
pub fn apply_rect(h: u64, x: Option<(i32, i32)>, size: Option<(i32, i32)>) {
    let Some(w) = window(h) else { return };
    let old = w.rect;
    if let Some((x, y)) = x {
        w.rect.x = x;
        w.rect.y = y;
    }
    if let Some((cx, cy)) = size {
        w.rect.w = cx.max(0);
        w.rect.h = cy.max(0);
    }
    let (rect, parent) = (w.rect, w.parent);
    let (bw, bh) = w.buffer_size();
    let (l, t, _, _) = w.deco();
    if let Some(top) = w.top.as_mut() {
        let (cw, ch) = (bw, bh);
        if (cw, ch) != (top.width, top.height) {
            match &mut top.backing {
                Backing::Surface(sf) => {
                    if let Some(d) = state().display.as_mut()
                        && d.resize(sf, cw, ch).is_ok()
                    {
                        sf.pixels().fill(0xffffff);
                        let _ = d.resized(sf);
                    }
                }
                Backing::Memory(m) => *m = alloc::vec![0xffffff; (cw * ch) as usize].into(),
            }
            (top.width, top.height) = (cw, ch);
        }
        if x.is_some()
            && let Backing::Surface(sf) = &top.backing
            && let Some(d) = state().display.as_ref()
        {
            let _ = d.move_to(sf, rect.x + l, rect.y + t);
        }
    }
    if rect.w != old.w || rect.h != old.h {
        crate::menus::draw_bar(h);
        invalidate(h, None, true);
    }
    if parent != 0 {
        invalidate(parent, None, true);
    }
}

/// `SetMenu`: gives top-level window `h` a menu bar (0 for none); the
/// client area shrinks or grows by the bar's height.
pub fn set_menu(h: u64, menu: u64) -> bool {
    let Some(w) = window(h) else { return false };
    if w.parent != 0 {
        return false;
    }
    let old = w.client_size();
    w.id = menu;
    let (new, unicode) = (w.client_size(), w.unicode);
    if new != old {
        deliver(h, wm::SIZE, 0, make_lparam(new.0, new.1), unicode);
    }
    invalidate(h, None, true);
    crate::menus::draw_bar(h);
    true
}

// ---- Painting --------------------------------------------------------------

/// Adds `r` (client coordinates; `None` for all of it) to the update
/// region of `h` and of the children it covers.
pub fn invalidate(h: u64, r: Option<Rect>, erase: bool) {
    let Some(w) = window(h) else { return };
    let client = w.client();
    let r = r.map_or(client, |r| r.intersect(&client));
    if r.is_empty() {
        return;
    }
    w.update = Some(w.update.map_or(r, |u| u.union(&r)));
    w.erase |= erase;
    for c in children(h) {
        let Some(cw) = window(c) else { continue };
        let (l, t, _, _) = cw.insets();
        let cr = Rect::new(cw.rect.x + l, cw.rect.y + t, cw.client_size().0, cw.client_size().1);
        let hit = cr.intersect(&r);
        if !hit.is_empty() {
            invalidate(c, Some(Rect::new(hit.x - cr.x, hit.y - cr.y, hit.w, hit.h)), erase);
        }
    }
}

pub fn validate(h: u64, r: Option<Rect>) {
    if let Some(w) = window(h) {
        match r {
            Some(r) if w.update.is_some_and(|u| !r.intersect(&u).eq(&u)) => {}
            _ => {
                w.update = None;
                w.erase = false;
            }
        }
    }
}

/// Whether `h` and all its parents are visible.
pub fn is_visible(mut h: u64) -> bool {
    loop {
        let Some(w) = window(h) else { return false };
        if !w.visible {
            return false;
        }
        if w.parent == 0 {
            return true;
        }
        h = w.parent;
    }
}

/// The next window of this thread that needs painting.
fn needs_paint(filter: u64) -> Option<u64> {
    let me = threads::current_id();
    state()
        .windows
        .iter()
        .flatten()
        .filter(|w| w.thread == me && w.update.is_some() && (filter == 0 || w.handle == filter))
        .map(|w| w.handle)
        .find(|&h| is_visible(h))
}

/// `UpdateWindow`: sends `WM_PAINT` now to `h` and its children that need
/// it.
pub fn update_now(h: u64) {
    let mut list = alloc::vec![h];
    let mut i = 0;
    while i < list.len() {
        list.extend(children(list[i]));
        i += 1;
    }
    for w in list {
        if window(w).is_some_and(|x| x.update.is_some()) && is_visible(w) {
            let u = window(w).is_some_and(|x| x.unicode);
            paint_frame(w);
            deliver(w, wm::PAINT, 0, 0, u);
            crate::lists::repaint_over(w);
            // A procedure that does not paint must not loop forever.
            validate(w, None);
        }
    }
}

/// Draws the border of a child window with `WS_BORDER` (one dark line)
/// or `WS_EX_CLIENTEDGE` (a sunken edge of two lines).
fn paint_frame(h: u64) {
    let Some(w) = window(h) else { return };
    let (l, _, _, _) = w.border();
    if w.parent == 0 {
        crate::menus::draw_bar(h);
    } else if l != 0 {
        draw_border(h, l);
    }
    crate::scroll::paint(h);
}

/// Draws the non-client parts of `h` again now (scroll bars changed).
pub fn invalidate_frame(h: u64) {
    if is_visible(h) {
        paint_frame(h);
    }
}

fn draw_border(h: u64, l: i32) {
    let Some(w) = window(h) else { return };
    let (ww, wh) = (w.rect.w, w.rect.h);
    let dc = gdi::new_dc(gdi::Target::Window { hwnd: h, whole: true });
    if let Some(d) = gdi::dc(dc) {
        let frame = |inset: i32, colour: u32| {
            let (a, b) = (inset, ww - inset);
            let (c, e) = (inset, wh - inset);
            d.fill_rect(a, c, b, c + 1, colour);
            d.fill_rect(a, e - 1, b, e, colour);
            d.fill_rect(a, c, a + 1, e, colour);
            d.fill_rect(b - 1, c, b, e, colour);
        };
        if l == 1 {
            frame(0, 0x646464);
        } else {
            frame(0, 0xa0a0a0);
            frame(1, 0x696969);
        }
    }
    gdi::delete(dc);
}

/// Where a DC of `h` draws (see `gdi::Dc::view`): its client area, or its
/// whole window for a child with `whole`.
pub fn view(h: u64, whole: bool) -> Option<gdi::View> {
    let top_h = top_of(h)?;
    let (ox, oy) = client_origin(h)?;
    let w = window(h)?;
    let (mut x, mut y, mut cw, mut ch) = (ox, oy, w.client_size().0, w.client_size().1);
    if whole && w.parent != 0 {
        let (l, t, _, _) = w.insets();
        (x, y, cw, ch) = (ox - l, oy - t, w.rect.w, w.rect.h);
    } else if whole {
        // A top-level window's pixels: its menu bar and client area.
        (x, y) = (0, 0);
        (cw, ch) = w.buffer_size();
    }
    // Clipped by every parent's client area.
    let mut clip = Rect::new(x, y, cw, ch);
    let mut p = w.parent;
    while p != 0 {
        let pw = window(p)?;
        let (px, py) = client_origin(p)?;
        let (pcw, pch) = pw.client_size();
        clip = clip.intersect(&Rect::new(px, py, pcw, pch));
        p = pw.parent;
    }
    let top = window(top_h)?.top.as_mut()?;
    let (tw, th) = (top.width, top.height);
    let base = match &mut top.backing {
        Backing::Surface(sf) => sf.pixels().as_mut_ptr(),
        Backing::Memory(m) => m.as_mut_ptr(),
    };
    // SAFETY: the buffer holds `tw * th` pixels and lives as long as the
    // window; DCs re-resolve their view for every drawing call.
    let px = unsafe { gdi::Pixels::new(base, tw, th, tw as isize) };
    let clip = clip.intersect(&Rect::new(0, 0, tw, th));
    Some(gdi::View { px, org: (x, y), clip })
}

/// Something was drawn into `h`'s pixels at `r` (top-level client
/// coordinates).
pub fn damage(h: u64, r: Rect) {
    if r.is_empty() {
        return;
    }
    let Some(top) = top_of(h).and_then(window).and_then(|w| w.top.as_mut()) else { return };
    top.dirty = Some(top.dirty.map_or(r, |d| d.union(&r)));
}

/// Shows on the display what was drawn into a top-level window.
fn present_window(h: u64) {
    let Some(w) = window(h) else { return };
    let visible = w.visible;
    if w.top.as_ref().is_some_and(|t| t.dirty.is_some()) && crate::menus::is_open(h) {
        // The program drew over the open menu.
        crate::menus::redraw();
    }
    let Some(w) = window(h) else { return };
    let Some(top) = w.top.as_mut() else { return };
    let Some(r) = top.dirty.take() else { return };
    if let Backing::Surface(sf) = &top.backing
        && visible
        && let Some(d) = state().display.as_ref()
    {
        let _ = d.present(sf, r.x, r.y, r.w, r.h);
    }
}

fn present_all() {
    let me = threads::current_id();
    let tops: Vec<u64> = state()
        .windows
        .iter()
        .flatten()
        .filter(|w| w.thread == me && w.top.as_ref().is_some_and(|t| t.dirty.is_some()))
        .map(|w| w.handle)
        .collect();
    for h in tops {
        present_window(h);
    }
}

// ---- Timers ----------------------------------------------------------------

/// `SetTimer`: returns the timer id.
pub fn set_timer(hwnd: u64, id: u64, ms: u32, proc_: u64) -> u64 {
    let (thread, id) = if hwnd == 0 {
        let s = state();
        let id = if id != 0 && queue().timers.iter().any(|t| t.hwnd == 0 && t.id == id) {
            id
        } else {
            s.next_timer += 1;
            s.next_timer + 0x7000
        };
        (threads::current_id(), id)
    } else {
        match window(hwnd) {
            Some(w) => (w.thread, id),
            None => return 0,
        }
    };
    let q = queue_of(thread);
    q.timers.retain(|t| !(t.hwnd == hwnd && t.id == id));
    let period = (ms as u64).clamp(10, 0x7fff_ffff);
    q.timers.push(Timer { hwnd, id, period, due: now() + period, proc_ });
    wake(q);
    id
}

pub fn kill_timer(hwnd: u64, id: u64) -> bool {
    let thread = match window(hwnd) {
        Some(w) => w.thread,
        None => threads::current_id(),
    };
    let q = queue_of(thread);
    let before = q.timers.len();
    q.timers.retain(|t| !(t.hwnd == hwnd && t.id == id));
    q.timers.len() != before
}

// ---- Getting messages ------------------------------------------------------

/// Message filter of `GetMessage`/`PeekMessage`.
#[derive(Clone, Copy)]
pub struct Filter {
    pub hwnd: u64,
    pub min: u32,
    pub max: u32,
}

impl Filter {
    fn matches(&self, m: &Msg) -> bool {
        let hwnd_ok = match self.hwnd {
            0 => true,
            // -1: messages for no window (PostThreadMessage).
            h if h as i64 == -1 || h & 0xffff_ffff == 0xffff_ffff => m.hwnd == 0,
            h => m.hwnd == h || is_child_of(m.hwnd, h),
        };
        let range_ok =
            (self.min == 0 && self.max == 0) || (m.message >= self.min && m.message <= self.max);
        hwnd_ok && range_ok
    }

    fn wants(&self, message: u32) -> bool {
        (self.min == 0 && self.max == 0) || (message >= self.min && message <= self.max)
    }
}

pub fn is_child_of(mut h: u64, parent: u64) -> bool {
    while let Some(w) = window(h) {
        if w.parent == parent {
            return true;
        }
        h = w.parent;
    }
    false
}

/// `GetMessage` (`wait`) or `PeekMessage`: the next message for this
/// thread, removed from the queue with `remove`.
pub fn get_message(filter: Filter, remove: bool, wait: bool) -> Option<Msg> {
    loop {
        handle_sent();
        if state().display_thread == threads::current_id() {
            pump_display();
            handle_sent();
        }
        let q = queue();
        if let Some(i) = q.posted.iter().position(|m| filter.matches(m)) {
            let m = if remove { q.posted.remove(i)? } else { q.posted[i] };
            q.last = m;
            if remove {
                set_cursor_for(&m);
            }
            return Some(m);
        }
        if let Some(code) = q.quit
            && filter.wants(wm::QUIT)
        {
            if remove {
                q.quit = None;
            }
            let m = stamp(Msg { message: wm::QUIT, wparam: code, ..Msg::default() });
            q.last = m;
            return Some(m);
        }
        if filter.wants(wm::PAINT)
            && let Some(h) =
                needs_paint(if filter.hwnd as i64 == -1 { u64::MAX } else { filter.hwnd })
        {
            let m = stamp(Msg { hwnd: h, message: wm::PAINT, ..Msg::default() });
            queue().last = m;
            return Some(m);
        }
        let t = now();
        let q = queue();
        if filter.wants(wm::TIMER)
            && let Some(i) = q
                .timers
                .iter()
                .position(|x| x.due <= t && (filter.hwnd == 0 || x.hwnd == filter.hwnd))
        {
            let timer = &mut q.timers[i];
            if remove {
                timer.due = t + timer.period;
            }
            let m = stamp(Msg {
                hwnd: timer.hwnd,
                message: wm::TIMER,
                wparam: timer.id,
                lparam: timer.proc_,
                ..Msg::default()
            });
            q.last = m;
            return Some(m);
        }
        present_all();
        if !wait {
            return None;
        }
        wait_for_messages(u64::MAX);
    }
}

/// Before a mouse message from the mouse is handed out, the window under the pointer
/// chooses the cursor: `WM_SETCURSOR` (window, `HTCLIENT` and the mouse
/// message). Not while a window holds the capture, as in Windows.
fn set_cursor_for(m: &Msg) {
    let mouse =
        matches!(m.message, wm::MOUSEMOVE | wm::LBUTTONDOWN | wm::RBUTTONDOWN | wm::MBUTTONDOWN);
    if !mouse || m.private & FROM_MOUSE == 0 || m.hwnd == 0 || state().capture != 0 {
        return;
    }
    let u = window(m.hwnd).is_some_and(|w| w.unicode);
    const HTCLIENT: u64 = 1;
    send(m.hwnd, wm::SETCURSOR, m.hwnd, HTCLIENT | (m.message as u64) << 16, u);
}

/// Waits until something may have arrived for this thread, or `ms`.
pub fn wait_for_messages(ms: u64) {
    let t = now();
    let q = queue();
    let next = q.timers.iter().map(|x| x.due).min().unwrap_or(u64::MAX);
    let until = next.min(t.saturating_add(ms));
    if until != u64::MAX && (q.armed <= t || q.armed > until) {
        let delay = until.saturating_sub(t).clamp(1, 3_600_000);
        if ipc::notify_after(q.notify, TIMER_BIT, delay).is_ok() {
            q.armed = t + delay;
        }
    }
    if until <= t {
        return;
    }
    let n = q.notify;
    let _ = threads::call_out(|| ipc::notify_wait(n));
}

/// `DispatchMessage`.
pub fn dispatch(m: &Msg, unicode: bool) -> i64 {
    if m.message == wm::TIMER && m.lparam != 0 {
        // A timer with its own procedure: TimerProc(hwnd, WM_TIMER, id, time).
        return call_proc(m.lparam, m.hwnd, wm::TIMER, m.wparam, m.time as u64);
    }
    if m.hwnd == 0 {
        return 0;
    }
    if m.message == wm::PAINT {
        paint_frame(m.hwnd);
    }
    crate::comctl::relay(m);
    let r = deliver(m.hwnd, m.message, m.wparam, m.lparam, unicode);
    if m.message == wm::PAINT {
        crate::lists::repaint_over(m.hwnd);
        crate::comctl::repaint_over(m.hwnd);
        // A procedure that did not validate the window would get WM_PAINT
        // again and again; Windows erases it only for... none here.
        if window(m.hwnd).is_some_and(|w| w.update.is_some()) {
            validate(m.hwnd, None);
        }
    }
    r
}

// ---- Input -----------------------------------------------------------------

#[allow(dead_code)]
pub mod vk {
    pub const BACK: u32 = 0x08;
    pub const TAB: u32 = 0x09;
    pub const RETURN: u32 = 0x0d;
    pub const SHIFT: u32 = 0x10;
    pub const CONTROL: u32 = 0x11;
    pub const MENU: u32 = 0x12;
    pub const ESCAPE: u32 = 0x1b;
    pub const SPACE: u32 = 0x20;
    pub const PRIOR: u32 = 0x21;
    pub const NEXT: u32 = 0x22;
    pub const END: u32 = 0x23;
    pub const HOME: u32 = 0x24;
    pub const LEFT: u32 = 0x25;
    pub const UP: u32 = 0x26;
    pub const RIGHT: u32 = 0x27;
    pub const DOWN: u32 = 0x28;
    pub const DELETE: u32 = 0x2e;
    pub const F2: u32 = 0x71;
    pub const LBUTTON: u32 = 0x01;
    pub const RBUTTON: u32 = 0x02;
    pub const MBUTTON: u32 = 0x04;
}

/// `MSG.lPrivate` of a key message: the character it types (bits 0-20),
/// whether it types one (bit 31), Shift (bit 29) and Ctrl (bit 30).
pub fn key_private(ch: Option<char>, shift: bool, ctrl: bool) -> u32 {
    ch.map_or(0, |c| c as u32 | 1 << 31) | (shift as u32) << 29 | (ctrl as u32) << 30
}

/// The virtual key and character of a display key code.
pub(crate) fn translate_key(code: u32) -> (u32, Option<char>) {
    let base = code & !(key::SHIFT | key::CTRL);
    let ctrl = code & key::CTRL != 0;
    let vk = match base {
        key::ENTER => return (vk::RETURN, Some('\r')),
        key::TAB => return (vk::TAB, Some('\t')),
        key::BACKSPACE => return (vk::BACK, Some('\u{8}')),
        key::ESCAPE => return (vk::ESCAPE, Some('\u{1b}')),
        key::LEFT => vk::LEFT,
        key::RIGHT => vk::RIGHT,
        key::UP => vk::UP,
        key::DOWN => vk::DOWN,
        key::HOME => vk::HOME,
        key::END => vk::END,
        key::DELETE => vk::DELETE,
        key::PAGE_UP => vk::PRIOR,
        key::PAGE_DOWN => vk::NEXT,
        key::F2 => vk::F2,
        _ => {
            let Some(c) = char::from_u32(base) else { return (0, None) };
            let vk = match c {
                'a'..='z' => c as u32 - 32,
                'A'..='Z' | '0'..='9' | ' ' => c as u32,
                // The accented letters' keys of the Italian layout.
                'è' | 'é' | '[' | '{' => 0xba,
                'ò' | 'ç' | '@' => 0xc0,
                'à' | '°' | '#' => 0xde,
                'ù' | '§' => 0xbf,
                'ì' | '^' => 0xdd,
                _ => 0xe7, // VK_PACKET: a character without a key of its own
            };
            if ctrl && c.is_ascii_alphabetic() {
                // Ctrl+letter types the control character.
                return (vk, Some(char::from(c.to_ascii_uppercase() as u8 - b'@')));
            }
            return (vk, Some(c));
        }
    };
    (vk, None)
}

/// The deepest visible child of `h` at (x, y) in `h`'s client coordinates,
/// and the point in that window's client coordinates.
pub fn hit(h: u64, x: i32, y: i32) -> (u64, i32, i32) {
    for c in children(h).into_iter().rev() {
        let Some(w) = window(c) else { continue };
        if !w.visible || !w.rect.contains(x, y) {
            continue;
        }
        let (l, t, _, _) = w.insets();
        return hit(c, x - w.rect.x - l, y - w.rect.y - t);
    }
    (h, x, y)
}

/// Reads the display's events and queues them as input messages.
fn pump_display() {
    loop {
        let Some(d) = state().display.as_mut() else { return };
        let Some(e) = d.next_event() else { return };
        if e.kind == EventKind::AppearanceChanged as u32 {
            // Every client gets it; the work area follows the taskbar
            // (`winpos::work_area`).
            foddi_gfx::theme::apply(e.code);
            continue;
        }
        let Some(top) = state()
            .windows
            .iter()
            .flatten()
            .find(|w| matches!(&w.top, Some(Top { backing: Backing::Surface(s), .. }) if s.id == e.surface))
            .map(|w| w.handle)
        else {
            continue;
        };
        input(top, &e);
    }
}

/// `Msg::private` of mouse messages that came from the mouse (not from
/// `PostMessage`): they choose the cursor first (`WM_SETCURSOR`).
const FROM_MOUSE: u32 = 1 << 28;

/// The state of each virtual key (`GetKeyboardState`): bit 7 down, bit
/// 0 toggled, as the input arrives.
static KEYS: [AtomicU8; 256] = [const { AtomicU8::new(0) }; 256];

fn note_key(vk: u32, down: bool) {
    let k = &KEYS[(vk & 0xff) as usize];
    let old = k.load(Ordering::Relaxed);
    let new = if down { (old | 0x80) ^ ((old & 0x80 == 0) as u8) } else { old & !0x80 };
    k.store(new, Ordering::Relaxed);
}

/// `GetKeyboardState`: the keys, with Shift and Ctrl as the last key
/// message had them.
pub fn keyboard_state() -> [u8; 256] {
    let mut out = [0u8; 256];
    for (o, k) in out.iter_mut().zip(&KEYS) {
        *o = k.load(Ordering::Relaxed);
    }
    for vk in [vk::SHIFT, vk::CONTROL, vk::LBUTTON, vk::RBUTTON, vk::MBUTTON] {
        if key_down(vk) {
            out[vk as usize] |= 0x80;
        }
    }
    out
}

pub fn set_keyboard_state(keys: &[u8; 256]) {
    for (k, &v) in KEYS.iter().zip(keys) {
        k.store(v, Ordering::Relaxed);
    }
}

/// A key typed by the program itself (`SendInput`, `keybd_event`): its
/// messages go to the window with the focus, as the keyboard's do.
pub fn synthesize_key(vk: u32, ch: Option<char>, up: bool) -> bool {
    let s = state();
    let target = if s.focus != 0 && is_window(s.focus) { s.focus } else { s.active };
    if target == 0 || !is_window(target) {
        return false;
    }
    let keys = keyboard_state();
    let private = key_private(
        ch,
        keys[vk::SHIFT as usize] & 0x80 != 0,
        keys[vk::CONTROL as usize] & 0x80 != 0,
    );
    let (message, lparam) = if up { (wm::KEYUP, 0xc000_0001) } else { (wm::KEYDOWN, 1) };
    queue_input(Msg {
        hwnd: target,
        message,
        wparam: vk as u64,
        lparam,
        private,
        ..Msg::default()
    });
    true
}

/// The keyboard layout the display uses now.
pub fn keyboard_layout() -> foddi_keymap::Layout {
    state().display.as_ref().and_then(|d| d.keyboard_layout().ok()).unwrap_or_default()
}

fn queue_input(mut m: Msg) {
    if (wm::MOUSEMOVE..=wm::MBUTTONDOWN + 2).contains(&m.message) {
        m.private |= FROM_MOUSE;
    }
    if matches!(m.message, wm::KEYDOWN | wm::KEYUP) {
        note_key(m.wparam as u32, m.message == wm::KEYDOWN);
    }
    let Some(w) = window(m.hwnd) else { return };
    let q = queue_of(w.thread);
    q.posted.push_back(stamp(m));
    wake(q);
}

fn input(top: u64, e: &libfoddi::display::Event) {
    let s = state();
    let kind = e.kind;
    let mods = |s: &State| s.buttons;
    if kind == EventKind::Key as u32 {
        if crate::menus::is_open(top) {
            crate::menus::key(top, translate_key(e.code).0);
            return;
        }
        let target = if s.focus != 0 && is_window(s.focus) { s.focus } else { top };
        let (vk, ch) = translate_key(e.code);
        let shift = e.code & key::SHIFT != 0;
        let ctrl = e.code & key::CTRL != 0;
        let private = key_private(ch, shift, ctrl);
        queue_input(Msg {
            hwnd: target,
            message: wm::KEYDOWN,
            wparam: vk as u64,
            lparam: 1,
            private,
            ..Msg::default()
        });
        queue_input(Msg {
            hwnd: target,
            message: wm::KEYUP,
            wparam: vk as u64,
            lparam: 0xc000_0001,
            private,
            ..Msg::default()
        });
        return;
    }
    if kind == EventKind::Close as u32 {
        queue_input(Msg { hwnd: top, message: wm::SYSCOMMAND, wparam: SC_CLOSE, ..Msg::default() });
        return;
    }
    if kind == EventKind::Focus as u32 {
        if e.code == 2 {
            // Minimized on the display.
            crate::winpos::hidden_by_user(top);
            return;
        }
        if e.code == 1 {
            crate::winpos::shown_again(top);
            activate(top);
        } else if s.active == top {
            s.active = 0;
            let u = window(top).is_some_and(|w| w.unicode);
            deliver(top, wm::ACTIVATE, 0, 0, u);
            set_focus(0);
        }
        return;
    }
    if kind == EventKind::Resize as u32 {
        crate::winpos::user_resize(top, e.x, e.y, e.code);
        update_now(top);
        present_window(top);
        return;
    }
    let mh = window(top).map_or(0, |w| w.menu_height());
    let screen = {
        let (sx, sy) = client_to_screen(top);
        (sx + e.x, sy + e.y - mh)
    };
    s.cursor = screen;
    s.pointer_top = top;
    if kind != EventKind::Scroll as u32
        && s.capture == 0
        && crate::menus::mouse(top, kind, e.x, e.y)
    {
        return;
    }
    if let Some(dh) = crate::scroll::dragging() {
        // A scroll bar's thumb follows the pointer until the button is up.
        let (cx, cy) = client_to_screen(dh);
        if kind == EventKind::MouseMove as u32 {
            if let Some((h, message, wparam)) = crate::scroll::drag_to(screen.0 - cx, screen.1 - cy)
            {
                queue_input(Msg { hwnd: h, message, wparam, ..Msg::default() });
            }
            return;
        }
        if kind == EventKind::ButtonUp as u32 {
            s.buttons &= !1;
            if let Some((h, message, wparam)) = crate::scroll::release() {
                queue_input(Msg { hwnd: h, message, wparam, ..Msg::default() });
                let end = crate::scroll::SB_ENDSCROLL as u64;
                queue_input(Msg { hwnd: h, message, wparam: end, ..Msg::default() });
            }
            return;
        }
    }
    let (target, x, y) = if s.capture != 0 && is_window(s.capture) {
        let (cx, cy) = client_to_screen(s.capture);
        (s.capture, screen.0 - cx, screen.1 - cy)
    } else {
        hit(top, e.x, e.y - mh)
    };
    let lparam = make_lparam(x, y);
    if kind == EventKind::MouseMove as u32 {
        queue_input(Msg {
            hwnd: target,
            message: wm::MOUSEMOVE,
            wparam: mods(s),
            lparam,
            ..Msg::default()
        });
    } else if kind == EventKind::ButtonDown as u32 || kind == EventKind::ButtonUp as u32 {
        let down = kind == EventKind::ButtonDown as u32;
        let (bit, base) = match e.code {
            1 => (2u64, wm::RBUTTONDOWN),
            2 => (0x10, wm::MBUTTONDOWN),
            _ => (1, wm::LBUTTONDOWN),
        };
        let mut message = if down { base } else { base + 1 };
        if down {
            s.buttons |= bit;
            let (b, t0, x0, y0) = s.last_click;
            let dbl = class(window(target).map_or(usize::MAX, |w| w.class))
                .is_some_and(|c| c.style & CS_DBLCLKS != 0);
            if dbl
                && b == e.code
                && e.time.wrapping_sub(t0) < 500
                && (x0 - screen.0).abs() <= 4
                && (y0 - screen.1).abs() <= 4
            {
                message = base + 2;
                s.last_click = (u32::MAX, 0, 0, 0);
            } else {
                s.last_click = (e.code, e.time, screen.0, screen.1);
            }
            if s.active != top {
                activate(top);
            }
            if e.code == 0
                && s.capture == 0
                && let Some((message, wparam)) = crate::scroll::press(target, x, y)
            {
                // On a scroll bar: the window hears WM_VSCROLL/WM_HSCROLL.
                if message != 0 {
                    queue_input(Msg { hwnd: target, message, wparam, ..Msg::default() });
                    if crate::scroll::dragging().is_none() {
                        s.buttons &= !bit;
                        let end = crate::scroll::SB_ENDSCROLL as u64;
                        queue_input(Msg { hwnd: target, message, wparam: end, ..Msg::default() });
                    }
                } else {
                    s.buttons &= !bit;
                }
                return;
            }
        } else {
            s.buttons &= !bit;
        }
        queue_input(Msg { hwnd: target, message, wparam: s.buttons, lparam, ..Msg::default() });
    } else if kind == EventKind::Scroll as u32 {
        let steps = e.code as i32;
        let delta = (-steps * 120) as i16 as u16 as u64;
        let target = if s.focus != 0 && is_window(s.focus) { s.focus } else { target };
        queue_input(Msg {
            hwnd: target,
            message: wm::MOUSEWHEEL,
            wparam: delta << 16 | s.buttons,
            lparam: make_lparam(screen.0, screen.1),
            ..Msg::default()
        });
    }
}

/// `GetKeyState`/`GetAsyncKeyState`: down (bit 15) for the modifier keys
/// of the message being handled and the mouse buttons held.
pub fn key_down(vk: u32) -> bool {
    let last = queue().last;
    let key_msg = matches!(last.message, wm::KEYDOWN | wm::KEYUP | wm::CHAR);
    match vk {
        vk::SHIFT => key_msg && last.private & 1 << 29 != 0,
        vk::CONTROL => key_msg && last.private & 1 << 30 != 0,
        vk::LBUTTON => state().buttons & 1 != 0,
        vk::RBUTTON => state().buttons & 2 != 0,
        vk::MBUTTON => state().buttons & 0x10 != 0,
        _ => KEYS[(vk & 0xff) as usize].load(Ordering::Relaxed) & 0x80 != 0,
    }
}

/// `TranslateMessage`: a key press that types a character queues
/// `WM_CHAR`, taken before anything else.
pub fn translate(m: &Msg) -> bool {
    if m.message != wm::KEYDOWN || m.private & 1 << 31 == 0 {
        return false;
    }
    let ch = m.private & 0x1f_ffff;
    let q = queue();
    q.posted.push_front(Msg {
        hwnd: m.hwnd,
        message: wm::CHAR,
        wparam: ch as u64,
        lparam: m.lparam,
        time: m.time,
        pt: m.pt,
        private: m.private,
    });
    true
}

/// Asks the display to show what was drawn, for programs that draw
/// outside `WM_PAINT` and never wait.
pub fn flush() {
    present_all();
}

pub fn set_title(h: u64) {
    let Some(w) = window(h) else { return };
    if let Some(Top { backing: Backing::Surface(sf), .. }) = &w.top
        && let Some(d) = state().display.as_ref()
    {
        let _ = d.set_title(sf, &w.text);
    }
}
