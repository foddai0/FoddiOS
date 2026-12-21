//! Windows and drawing for 32-bit programs (ADR-0081): the 32-bit forms
//! of user32 and gdi32 structures, and the calls from winrun into the
//! program's window procedures.
//!
//! winrun's window manager is written for x64 programs: it keeps
//! procedures as 64-bit addresses and passes 64-bit structures. For a
//! 32-bit program, procedures get reverse thunks (`win32::proc64`), whose
//! calls arrive in [`proc_entry`]; there the parameters of the messages
//! that point to structures with pointers or handles in them
//! (`CREATESTRUCT`, `WINDOWPOS`, `NCCALCSIZE_PARAMS`) are given to the
//! program in their 32-bit form. When the program hands such a message on
//! to `DefWindowProc` or `CallWindowProc`, the 64-bit original goes to
//! winrun, with the program's changes. Functions whose own arguments are
//! such structures (`WNDCLASS`, `MSG`, `PAINTSTRUCT`) have adapters here
//! that convert them.

use crate::api::thunk32::{Fn32, arg, call_export, custom, f, named};
use crate::threads;
use crate::win32::{self, call32};
use alloc::vec::Vec;

/// Kinds of reverse thunks: a window procedure (message parameters
/// converted), or a procedure whose four arguments pass as they are.
pub const KIND_WNDPROC: u32 = 0;
pub const KIND_PLAIN: u32 = 1;
/// A `SUBCLASSPROC`: a window procedure with two more arguments.
pub const KIND_SUBCLASS: u32 = 2;

const WM_CREATE: u32 = 0x0001;
const WM_WINDOWPOSCHANGING: u32 = 0x0046;
const WM_WINDOWPOSCHANGED: u32 = 0x0047;
const WM_NCCREATE: u32 = 0x0081;
const WM_NCCALCSIZE: u32 = 0x0083;
const WM_NOTIFY: u32 = 0x004e;

const GWLP_WNDPROC: i32 = -4;
const GWLP_HINSTANCE: i32 = -6;

fn rd(at: u64) -> u32 {
    // SAFETY: callers pass addresses of structures the program or winrun
    // passed, sized for the fields read.
    unsafe { (at as usize as *const u32).read_unaligned() }
}

fn wr(at: u64, v: u32) {
    // SAFETY: as for `rd`, for the fields written.
    unsafe { (at as usize as *mut u32).write_unaligned(v) }
}

fn rd64(at: u64) -> u64 {
    // SAFETY: as for `rd`.
    unsafe { (at as usize as *const u64).read_unaligned() }
}

fn wr64(at: u64, v: u64) {
    // SAFETY: as for `wr`.
    unsafe { (at as usize as *mut u64).write_unaligned(v) }
}

/// A 32-bit handle or signed value widened, as Windows does (so that -1
/// stays -1).
pub fn wide(v: u32) -> u64 {
    v as i32 as i64 as u64
}

fn user32(name: &str, a: &[u64]) -> u64 {
    call_export("user32.dll", name, a)
}

// ---- Messages to the program's window procedures ---------------------------

/// A message parameter given to the program in its 32-bit form: the copy,
/// the 64-bit original, the message and the fields of the structure.
#[derive(Clone, Copy)]
pub struct Converted {
    copy: u32,
    original: u64,
    message: u32,
    fields: &'static [Field],
}

/// Per thread: the converted parameters of the messages being handled.
pub struct State32 {
    converted: Vec<Converted>,
    /// The last messages handed out by `GetMessage` and `PeekMessage`,
    /// with their private word (see `msg64`).
    fetched: [([u32; 7], u32); FETCHED],
    next_fetched: usize,
}

/// How many fetched messages keep their private word.
const FETCHED: usize = 8;

impl State32 {
    pub const NEW: State32 =
        State32 { converted: Vec::new(), fetched: [([0; 7], 0); FETCHED], next_fetched: 0 };
}

fn converted() -> &'static mut Vec<Converted> {
    &mut threads::current().gui32.converted
}

/// `WINDOWPOS`: hwnd, insert-after, x, y, cx, cy, flags; 28 bytes for
/// 32-bit programs, 40 for x64 ones.
const WINDOWPOS: &[Field] =
    &[P(0, 0), P(4, 8), D(8, 16), D(12, 20), D(16, 24), D(20, 28), D(24, 32)];

/// `CREATESTRUCT`: create parameter, instance, menu, parent, cy, cx, y, x,
/// style, name, class, extended style; 48 bytes, 80.
const CREATESTRUCT: &[Field] = &[
    P(0, 0),
    M(4, 8),
    P(8, 16),
    P(12, 24),
    D(16, 32),
    D(20, 36),
    D(24, 40),
    D(28, 44),
    D(32, 48),
    P(36, 56),
    P(40, 64),
    D(44, 72),
];

/// `NCCALCSIZE_PARAMS` with its `WINDOWPOS` right after it (in both
/// forms): three rectangles and the pointer, which is set apart.
const NCCALCSIZE: &[Field] = &[
    D(0, 0),
    D(4, 4),
    D(8, 8),
    D(12, 12),
    D(16, 16),
    D(20, 20),
    D(24, 24),
    D(28, 28),
    D(32, 32),
    D(36, 36),
    D(40, 40),
    D(44, 44),
];

/// The structure a message's parameter points to, if it differs between
/// the two forms (window messages and the notifications of the common
/// controls).
fn incoming(msg: u32, wp: u64, lp: u64) -> Option<&'static [Field]> {
    match msg {
        WM_NCCREATE | WM_CREATE => Some(CREATESTRUCT),
        WM_WINDOWPOSCHANGING | WM_WINDOWPOSCHANGED => Some(WINDOWPOS),
        WM_NCCALCSIZE if wp != 0 => Some(NCCALCSIZE),
        WM_NOTIFY => Some(crate::cc32::notification(lp)),
        _ => None,
    }
}

/// Called by the reverse thunk of a 32-bit procedure, with its target and
/// kind in `tag` and the caller's further arguments at `more`.
pub extern "win64" fn proc_entry(
    hwnd: u64,
    msg: u64,
    wp: u64,
    lp: u64,
    tag: u64,
    more: *const u64,
) -> i64 {
    let target = tag as u32;
    let kind = (tag >> 32) as u32;
    let msg = msg as u32;
    let mut args = [hwnd as u32, msg, wp as u32, lp as u32, 0, 0];
    let n = if kind == KIND_SUBCLASS {
        // SAFETY: a SUBCLASSPROC has two more arguments, on the stack.
        unsafe {
            args[4] = *more as u32;
            args[5] = *more.add(1) as u32;
        }
        6
    } else {
        4
    };
    let fields = if kind == KIND_PLAIN || lp == 0 { None } else { incoming(msg, wp, lp) };
    let r = match fields {
        None => call32(target, &args[..n]),
        Some(fields) => {
            // Room for the largest structure (NMTTDISPINFO), and the
            // WINDOWPOS of WM_NCCALCSIZE after its rectangles.
            let mut buf = [0u32; 64];
            let copy = buf.as_mut_ptr() as u64;
            to32(fields, lp, copy);
            let pos64 = if fields.as_ptr() == NCCALCSIZE.as_ptr() { rd64(lp + 48) } else { 0 };
            if pos64 != 0 {
                to32(WINDOWPOS, pos64, copy + 52);
                wr(copy + 48, (copy + 52) as u32);
            }
            converted().push(Converted { copy: copy as u32, original: lp, message: msg, fields });
            args[3] = copy as u32;
            let r = call32(target, &args[..n]);
            converted().pop();
            to64(fields, copy, lp);
            if pos64 != 0 {
                to64(WINDOWPOS, copy + 52, pos64);
            }
            r
        }
    };
    // LRESULT is 32 bits wide here.
    r as u32 as i32 as i64
}

/// The parameter to pass to winrun for a message the program hands on:
/// the 64-bit original of a converted one (updated with the program's
/// changes), else the program's value. [`after`] copies winrun's changes
/// back once it has handled the message.
pub fn lparam64(msg: u32, lp: u32) -> (u64, Option<Converted>) {
    let Some(&c) = converted().iter().rev().find(|c| c.copy == lp && c.message == msg) else {
        return (wide(lp), None);
    };
    to64(c.fields, lp as u64, c.original);
    (c.original, Some(c))
}

pub fn after(c: Option<Converted>) {
    if let Some(c) = c {
        to32(c.fields, c.original, c.copy as u64);
    }
}

fn def_window_proc(a: *const u32, unicode: bool) -> u64 {
    let (h, msg, wp, lp) = (wide(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3));
    let (lp64, c) = lparam64(msg, lp);
    let r = crate::api::user32::def_window_proc(h, msg, wp, lp64, unicode);
    after(c);
    r as u64
}

fn def_window_proc_a(a: *const u32) -> u64 {
    def_window_proc(a, false)
}

fn def_window_proc_w(a: *const u32) -> u64 {
    def_window_proc(a, true)
}

/// `CallWindowProc(procedure, hwnd, message, wparam, lparam)`.
fn call_window_proc(a: *const u32) -> u64 {
    let p = win32::proc64(arg(a, 0), KIND_WNDPROC);
    let (h, msg, wp, lp) = (wide(arg(a, 1)), arg(a, 2), arg(a, 3) as u64, arg(a, 4));
    let own = win32::proc32(p);
    if own == arg(a, 0) && own as u64 != p {
        // One of the program's procedures: called as it is.
        return call32(own, &[h as u32, msg, wp as u32, lp]);
    }
    let (lp64, c) = lparam64(msg, lp);
    let r = crate::user::call_proc(p, h, msg, wp, lp64);
    after(c);
    r as u64
}

// ---- Window classes ---------------------------------------------------------

/// `WNDCLASS` (`ex` false) or `WNDCLASSEX` of a 32-bit program, in the x64
/// layout.
fn class64(p: u64, ex: bool) -> [u64; 10] {
    let mut c = [0u64; 10];
    let b = c.as_mut_ptr() as u64;
    let (src, dst) = if ex {
        wr(b, 80);
        wr(b + 4, rd(p + 4));
        (p + 8, b + 8)
    } else {
        wr(b, rd(p));
        (p + 4, b + 8)
    };
    wr64(dst, win32::proc64(rd(src), KIND_WNDPROC));
    wr(dst + 8, rd(src + 4));
    wr(dst + 12, rd(src + 8));
    wr64(dst + 16, win32::module64(rd(src + 12)));
    for i in 0..5 {
        // Icon, cursor, brush, menu name, class name.
        wr64(dst + 24 + 8 * i, wide(rd(src + 16 + 4 * i)));
    }
    if ex {
        wr64(dst + 64, wide(rd(src + 36)));
    }
    c
}

fn register(a: *const u32, name: &str, ex: bool) -> u64 {
    let c = class64(arg(a, 0) as u64, ex);
    user32(name, &[c.as_ptr() as u64])
}

fn register_class_a(a: *const u32) -> u64 {
    register(a, "RegisterClassA", false)
}

fn register_class_w(a: *const u32) -> u64 {
    register(a, "RegisterClassW", false)
}

fn register_class_ex_a(a: *const u32) -> u64 {
    register(a, "RegisterClassExA", true)
}

fn register_class_ex_w(a: *const u32) -> u64 {
    register(a, "RegisterClassExW", true)
}

// ---- Window data ------------------------------------------------------------

/// Offsets in a dialog's extra bytes for 32-bit programs, and where
/// winrun keeps them.
const DWLP_MSGRESULT: i32 = 0;
const DWLP_DLGPROC: i32 = 4;
const DWLP_USER: i32 = 8;

fn window_long(a: *const u32, name: &str, set: bool) -> u64 {
    let (h, mut i) = (wide(arg(a, 0)), arg(a, 1) as i32);
    let mut v = if set { wide(arg(a, 2)) } else { 0 };
    let mut pointer = i == GWLP_WNDPROC || i == GWLP_HINSTANCE;
    let dialog = (DWLP_MSGRESULT..=DWLP_USER).contains(&i) && crate::controls::is_dialog(h);
    let dlgproc = dialog && i == DWLP_DLGPROC;
    if dialog {
        // The x64 layout: 8-byte slots.
        i *= 2;
        pointer = true;
    }
    if set && (i == GWLP_WNDPROC || dlgproc) {
        v = win32::proc64(arg(a, 2), KIND_WNDPROC);
    } else if set && i == GWLP_HINSTANCE {
        v = win32::module64(arg(a, 2));
    }
    // The pointer-sized forms keep all 64 bits of a procedure.
    let name = if pointer { &name.replace("Long", "LongPtr") } else { name };
    let r = user32(name, &[h, i as i64 as u64, v]);
    if dlgproc {
        return win32::proc32(r) as u64;
    }
    match i {
        GWLP_WNDPROC => win32::proc32(r) as u64,
        GWLP_HINSTANCE => win32::module32(r) as u64,
        _ => r as u32 as u64,
    }
}

fn get_window_long_a(a: *const u32) -> u64 {
    window_long(a, "GetWindowLongA", false)
}

fn get_window_long_w(a: *const u32) -> u64 {
    window_long(a, "GetWindowLongW", false)
}

fn set_window_long_a(a: *const u32) -> u64 {
    window_long(a, "SetWindowLongA", true)
}

fn set_window_long_w(a: *const u32) -> u64 {
    window_long(a, "SetWindowLongW", true)
}

// ---- Messages ---------------------------------------------------------------

/// `MSG`: hwnd, message, wparam, lparam, time, pt and a private word;
/// 48 bytes for x64 programs, 28 for 32-bit ones, which have no room for
/// the private word. The key messages of winrun keep the character they
/// type there, so the last fetched messages remember it, and a message the
/// program passes back unchanged gets it again.
fn msg64(p: u64) -> [u64; 6] {
    let mut m = [0u64; 6];
    let b = m.as_mut_ptr() as u64;
    let words = msg_words(p);
    let state = &threads::current().gui32;
    if let Some((_, private)) = state.fetched.iter().find(|(w, _)| *w == words && w[1] != 0) {
        wr(b + 44, *private);
    }
    wr64(b, wide(rd(p)));
    wr(b + 8, rd(p + 4));
    wr64(b + 16, rd(p + 8) as u64);
    wr64(b + 24, wide(rd(p + 12)));
    wr(b + 32, rd(p + 16));
    wr(b + 36, rd(p + 20));
    wr(b + 40, rd(p + 24));
    m
}

fn msg32(m: &[u64; 6], p: u64) {
    let b = m.as_ptr() as u64;
    wr(p, rd64(b) as u32);
    wr(p + 4, rd(b + 8));
    wr(p + 8, rd64(b + 16) as u32);
    wr(p + 12, rd64(b + 24) as u32);
    wr(p + 16, rd(b + 32));
    wr(p + 20, rd(b + 36));
    wr(p + 24, rd(b + 40));
    let state = &mut threads::current().gui32;
    let slot = state.next_fetched;
    state.fetched[slot] = (msg_words(p), rd(b + 44));
    state.next_fetched = (slot + 1) % FETCHED;
}

/// The seven words of a 32-bit `MSG`.
fn msg_words(p: u64) -> [u32; 7] {
    let mut w = [0u32; 7];
    for (i, word) in w.iter_mut().enumerate() {
        *word = rd(p + 4 * i as u64);
    }
    w
}

fn get_message(a: *const u32, name: &str) -> u64 {
    let mut m = [0u64; 6];
    let r =
        user32(name, &[m.as_mut_ptr() as u64, wide(arg(a, 1)), arg(a, 2) as u64, arg(a, 3) as u64]);
    msg32(&m, arg(a, 0) as u64);
    r
}

fn get_message_a(a: *const u32) -> u64 {
    get_message(a, "GetMessageA")
}

fn get_message_w(a: *const u32) -> u64 {
    get_message(a, "GetMessageW")
}

fn peek_message(a: *const u32, name: &str) -> u64 {
    let mut m = [0u64; 6];
    let r = user32(
        name,
        &[
            m.as_mut_ptr() as u64,
            wide(arg(a, 1)),
            arg(a, 2) as u64,
            arg(a, 3) as u64,
            arg(a, 4) as u64,
        ],
    );
    if r as u32 != 0 {
        msg32(&m, arg(a, 0) as u64);
    }
    r
}

fn peek_message_a(a: *const u32) -> u64 {
    peek_message(a, "PeekMessageA")
}

fn peek_message_w(a: *const u32) -> u64 {
    peek_message(a, "PeekMessageW")
}

/// Functions taking a `MSG` pointer as argument `at` (the others as they
/// are).
fn with_msg(a: *const u32, name: &str, at: usize, n: usize) -> u64 {
    let m = msg64(arg(a, at) as u64);
    let mut v = [0u64; 3];
    for (i, slot) in v.iter_mut().enumerate().take(n) {
        *slot = if i == at { m.as_ptr() as u64 } else { wide(arg(a, i)) };
    }
    user32(name, &v[..n])
}

fn translate_message(a: *const u32) -> u64 {
    with_msg(a, "TranslateMessage", 0, 1)
}

fn dispatch_message_a(a: *const u32) -> u64 {
    with_msg(a, "DispatchMessageA", 0, 1) as u32 as u64
}

fn dispatch_message_w(a: *const u32) -> u64 {
    with_msg(a, "DispatchMessageW", 0, 1) as u32 as u64
}

fn is_dialog_message_a(a: *const u32) -> u64 {
    with_msg(a, "IsDialogMessageA", 1, 2)
}

fn is_dialog_message_w(a: *const u32) -> u64 {
    with_msg(a, "IsDialogMessageW", 1, 2)
}

fn translate_accelerator_a(a: *const u32) -> u64 {
    with_msg(a, "TranslateAcceleratorA", 2, 3)
}

fn translate_accelerator_w(a: *const u32) -> u64 {
    with_msg(a, "TranslateAcceleratorW", 2, 3)
}

/// `SetTimer(hwnd, id, ms, procedure)`.
fn set_timer(a: *const u32) -> u64 {
    let p = win32::proc64(arg(a, 3), KIND_PLAIN);
    user32("SetTimer", &[wide(arg(a, 0)), arg(a, 1) as u64, arg(a, 2) as u64, p])
}

// ---- Painting ---------------------------------------------------------------

/// `PAINTSTRUCT`: hdc, erase, the rectangle, two flags, 32 reserved bytes;
/// 72 bytes for x64 programs, 64 for 32-bit ones.
fn begin_paint(a: *const u32) -> u64 {
    let mut ps = [0u64; 9];
    let b = ps.as_mut_ptr() as u64;
    let dc = user32("BeginPaint", &[wide(arg(a, 0)), b]);
    let p = arg(a, 1) as u64;
    if p != 0 {
        wr(p, rd64(b) as u32);
        for i in 0..7 {
            wr(p + 4 + 4 * i, rd(b + 8 + 4 * i));
        }
    }
    dc
}

fn end_paint(a: *const u32) -> u64 {
    let mut ps = [0u64; 9];
    let b = ps.as_mut_ptr() as u64;
    let p = arg(a, 1) as u64;
    if p != 0 {
        wr64(b, wide(rd(p)));
        for i in 0..7 {
            wr(b + 8 + 4 * i, rd(p + 4 + 4 * i));
        }
    }
    user32("EndPaint", &[wide(arg(a, 0)), b])
}

/// `CreateDIBSection(dc, info, usage, bits, section, offset)`: the bits
/// pointer comes back in a 4-byte slot.
fn create_dib_section(a: *const u32) -> u64 {
    let mut bits = 0u64;
    let out = if arg(a, 3) != 0 { &mut bits as *mut u64 as u64 } else { 0 };
    let r = call_export(
        "gdi32.dll",
        "CreateDIBSection",
        &[
            wide(arg(a, 0)),
            arg(a, 1) as u64,
            arg(a, 2) as u64,
            out,
            wide(arg(a, 4)),
            arg(a, 5) as u64,
        ],
    );
    if arg(a, 3) != 0 {
        if bits >> 32 != 0 {
            return 0;
        }
        wr(arg(a, 3) as u64, bits as u32);
    }
    r
}

// ---- Structures copied field by field ---------------------------------------

/// A field of a structure: its kind, its offset in the 32-bit form and in
/// the x64 form.
#[derive(Clone, Copy)]
pub enum Field {
    /// 32 bits in both forms.
    D(u64, u64),
    /// 16 bits.
    W(u64, u64),
    /// A pointer or handle (widened as a signed value).
    P(u64, u64),
    /// A procedure of the program (a hook).
    Proc(u64, u64),
    /// A module handle.
    M(u64, u64),
}

pub fn to64(fields: &[Field], p32: u64, p64: u64) {
    for &f in fields {
        match f {
            Field::D(a, b) => wr(p64 + b, rd(p32 + a)),
            Field::W(a, b) => {
                // SAFETY: inside both structures.
                unsafe {
                    ((p64 + b) as *mut u16)
                        .write_unaligned(((p32 + a) as *const u16).read_unaligned())
                }
            }
            Field::P(a, b) => wr64(p64 + b, wide(rd(p32 + a))),
            Field::Proc(a, b) => wr64(p64 + b, win32::proc64(rd(p32 + a), KIND_PLAIN)),
            Field::M(a, b) => wr64(p64 + b, win32::module64(rd(p32 + a))),
        }
    }
}

pub fn to32(fields: &[Field], p64: u64, p32: u64) {
    for &f in fields {
        match f {
            Field::D(a, b) => wr(p32 + a, rd(p64 + b)),
            Field::W(a, b) => {
                // SAFETY: inside both structures.
                unsafe {
                    ((p32 + a) as *mut u16)
                        .write_unaligned(((p64 + b) as *const u16).read_unaligned())
                }
            }
            Field::P(a, b) => wr(p32 + a, rd64(p64 + b) as u32),
            Field::M(a, b) => wr(p32 + a, win32::module32(rd64(p64 + b))),
            Field::Proc(..) => {}
        }
    }
}

/// Calls `dll!name` with a structure converted from the 32-bit form at
/// argument 0 (`size64` bytes in the x64 form, its size field first), and
/// copies it back.
fn with_struct(a: *const u32, dll: &str, name: &str, fields: &[Field], size64: u32) -> u64 {
    let p32 = arg(a, 0) as u64;
    if p32 == 0 {
        return call_export(dll, name, &[0]);
    }
    let mut buf = [0u64; 24];
    let b = buf.as_mut_ptr() as u64;
    wr(b, size64);
    to64(fields, p32, b);
    let r = call_export(dll, name, &[b]);
    to32(fields, b, p32);
    r
}

pub use Field::{D, M, P, Proc, W};

/// `CHOOSECOLOR`: 36 bytes for 32-bit programs, 72 for x64 ones.
const CHOOSECOLOR: &[Field] =
    &[P(4, 8), P(8, 16), D(12, 24), P(16, 32), D(20, 40), P(24, 48), Proc(28, 56), P(32, 64)];

/// `CHOOSEFONT`: 60 bytes, 104.
const CHOOSEFONT: &[Field] = &[
    P(4, 8),
    P(8, 16),
    P(12, 24),
    D(16, 32),
    D(20, 36),
    D(24, 40),
    P(28, 48),
    Proc(32, 56),
    P(36, 64),
    P(40, 72),
    P(44, 80),
    W(48, 88),
    D(52, 92),
    D(56, 96),
];

/// `OPENFILENAME`: 76 or 88 bytes, 136 or 152.
const OPENFILENAME: &[Field] = &[
    P(4, 8),
    P(8, 16),
    P(12, 24),
    P(16, 32),
    D(20, 40),
    D(24, 44),
    P(28, 48),
    D(32, 56),
    P(36, 64),
    D(40, 72),
    P(44, 80),
    P(48, 88),
    D(52, 96),
    W(56, 100),
    W(58, 102),
    P(60, 104),
    P(64, 112),
    Proc(68, 120),
    P(72, 128),
];

fn choose_color_w(a: *const u32) -> u64 {
    with_struct(a, "comdlg32.dll", "ChooseColorW", CHOOSECOLOR, 72)
}

fn choose_font_w(a: *const u32) -> u64 {
    with_struct(a, "comdlg32.dll", "ChooseFontW", CHOOSEFONT, 104)
}

fn open_file_name(a: *const u32, name: &str) -> u64 {
    let p32 = arg(a, 0) as u64;
    let size = if p32 != 0 && rd(p32) >= 88 { 152 } else { 136 };
    with_struct(a, "comdlg32.dll", name, OPENFILENAME, size)
}

fn get_open_file_name_a(a: *const u32) -> u64 {
    open_file_name(a, "GetOpenFileNameA")
}

fn get_open_file_name_w(a: *const u32) -> u64 {
    open_file_name(a, "GetOpenFileNameW")
}

fn get_save_file_name_a(a: *const u32) -> u64 {
    open_file_name(a, "GetSaveFileNameA")
}

fn get_save_file_name_w(a: *const u32) -> u64 {
    open_file_name(a, "GetSaveFileNameW")
}

/// `GetObject(object, size, out)`: a `BITMAP` (24 bytes here, 32 for x64
/// programs) holds a pointer; the other structures are the same in both.
fn get_object(a: *const u32, name: &str) -> u64 {
    let (h, size, out) = (wide(arg(a, 0)), arg(a, 1), arg(a, 2) as u64);
    if size != 24 || out == 0 {
        return call_export("gdi32.dll", name, &[h, size as u64, out]);
    }
    let mut bm = [0u64; 4];
    let b = bm.as_mut_ptr() as u64;
    let r = call_export("gdi32.dll", name, &[h, 32, b]);
    if r == 32 {
        for i in 0..4 {
            wr(out + 4 * i, rd(b + 4 * i));
        }
        wr(out + 16, rd(b + 16));
        wr(out + 20, rd64(b + 24) as u32);
        return 24;
    }
    r
}

fn get_object_a(a: *const u32) -> u64 {
    get_object(a, "GetObjectA")
}

fn get_object_w(a: *const u32) -> u64 {
    get_object(a, "GetObjectW")
}

// ---- Dialogs and resources ---------------------------------------------------

/// `CreateDialogParam` and `DialogBoxParam` (A and W, and the `Indirect`
/// forms, whose templates are the same in both): `(instance, template,
/// parent, procedure, parameter)`.
fn dialog(a: *const u32, name: &str) -> u64 {
    let p = win32::proc64(arg(a, 3), KIND_WNDPROC);
    let r = user32(
        name,
        &[win32::module64(arg(a, 0)), arg(a, 1) as u64, wide(arg(a, 2)), p, wide(arg(a, 4))],
    );
    r as u32 as u64
}

fn create_dialog_param_a(a: *const u32) -> u64 {
    dialog(a, "CreateDialogParamA")
}

fn create_dialog_param_w(a: *const u32) -> u64 {
    dialog(a, "CreateDialogParamW")
}

fn create_dialog_indirect_param_a(a: *const u32) -> u64 {
    dialog(a, "CreateDialogIndirectParamA")
}

fn create_dialog_indirect_param_w(a: *const u32) -> u64 {
    dialog(a, "CreateDialogIndirectParamW")
}

fn dialog_box_param_a(a: *const u32) -> u64 {
    dialog(a, "DialogBoxParamA")
}

fn dialog_box_param_w(a: *const u32) -> u64 {
    dialog(a, "DialogBoxParamW")
}

fn dialog_box_indirect_param_a(a: *const u32) -> u64 {
    dialog(a, "DialogBoxIndirectParamA")
}

fn dialog_box_indirect_param_w(a: *const u32) -> u64 {
    dialog(a, "DialogBoxIndirectParamW")
}

/// `LoadString(instance, id, buffer, size)`: size 0 asks for a pointer to
/// the string itself, written to the buffer (4 bytes here).
fn load_string(a: *const u32, name: &str) -> u64 {
    let (m, id, buf, cap) =
        (win32::module64(arg(a, 0)), arg(a, 1) as u64, arg(a, 2) as u64, arg(a, 3));
    if cap != 0 {
        return user32(name, &[m, id, buf, cap as u64]);
    }
    let mut p = 0u64;
    let r = user32(name, &[m, id, &mut p as *mut u64 as u64, 0]);
    if buf != 0 {
        wr(buf, p as u32);
    }
    r
}

fn load_string_a(a: *const u32) -> u64 {
    load_string(a, "LoadStringA")
}

fn load_string_w(a: *const u32) -> u64 {
    load_string(a, "LoadStringW")
}

/// `GetMenuItemInfo`/`SetMenuItemInfo(menu, item, by position, info)`:
/// `MENUITEMINFO` is 48 bytes here, 80 for x64 programs.
const MENUITEMINFO: &[Field] = &[
    D(4, 4),
    D(8, 8),
    D(12, 12),
    D(16, 16),
    P(20, 24),
    P(24, 32),
    P(28, 40),
    P(32, 48),
    P(36, 56),
    D(40, 64),
    P(44, 72),
];

fn menu_item_info(a: *const u32, name: &str) -> u64 {
    let p32 = arg(a, 3) as u64;
    let mut buf = [0u64; 10];
    let b = buf.as_mut_ptr() as u64;
    wr(b, 80);
    if p32 != 0 {
        to64(MENUITEMINFO, p32, b);
    }
    let r = user32(
        name,
        &[wide(arg(a, 0)), arg(a, 1) as u64, arg(a, 2) as u64, if p32 != 0 { b } else { 0 }],
    );
    if p32 != 0 {
        to32(MENUITEMINFO, b, p32);
    }
    r
}

fn get_menu_item_info_a(a: *const u32) -> u64 {
    menu_item_info(a, "GetMenuItemInfoA")
}

fn get_menu_item_info_w(a: *const u32) -> u64 {
    menu_item_info(a, "GetMenuItemInfoW")
}

fn set_menu_item_info_a(a: *const u32) -> u64 {
    menu_item_info(a, "SetMenuItemInfoA")
}

fn set_menu_item_info_w(a: *const u32) -> u64 {
    menu_item_info(a, "SetMenuItemInfoW")
}

// ---- The tables -------------------------------------------------------------

/// USER32.dll (`stdcall`).
pub const USER32: &[Fn32] = &[
    f("AppendMenuA", "huup", b'u'),
    f("AppendMenuW", "huup", b'u'),
    f("CheckDlgButton", "hiu", b'u'),
    f("CheckMenuItem", "huu", b'u'),
    f("CheckMenuRadioItem", "huuuu", b'u'),
    f("CheckRadioButton", "hiii", b'u'),
    f("CloseClipboard", "", b'u'),
    f("CreateAcceleratorTableA", "pi", b'h'),
    f("CreateAcceleratorTableW", "pi", b'h'),
    custom("CreateDialogIndirectParamA", "mphpi", create_dialog_indirect_param_a),
    custom("CreateDialogIndirectParamW", "mphpi", create_dialog_indirect_param_w),
    custom("CreateDialogParamA", "mphpi", create_dialog_param_a),
    custom("CreateDialogParamW", "mphpi", create_dialog_param_w),
    f("CreateMenu", "", b'h'),
    f("CreatePopupMenu", "", b'h'),
    f("DefDlgProcA", "huui", b'i'),
    f("DefDlgProcW", "huui", b'i'),
    f("DeleteMenu", "huu", b'u'),
    f("DestroyAcceleratorTable", "h", b'u'),
    f("DestroyMenu", "h", b'u'),
    custom("DialogBoxIndirectParamA", "mphpi", dialog_box_indirect_param_a),
    custom("DialogBoxIndirectParamW", "mphpi", dialog_box_indirect_param_w),
    custom("DialogBoxParamA", "mphpi", dialog_box_param_a),
    custom("DialogBoxParamW", "mphpi", dialog_box_param_w),
    f("DrawMenuBar", "h", b'u'),
    f("EmptyClipboard", "", b'u'),
    f("EndDialog", "hi", b'u'),
    f("GetClassNameA", "hpi", b'i'),
    f("GetClassNameW", "hpi", b'i'),
    f("GetClipboardData", "u", b'h'),
    f("GetDlgCtrlID", "h", b'i'),
    f("GetDlgItemInt", "hipu", b'u'),
    f("GetDlgItemTextA", "hipi", b'u'),
    f("GetDlgItemTextW", "hipi", b'u'),
    f("GetMenu", "h", b'h'),
    f("GetMenuItemCount", "h", b'i'),
    f("GetMenuItemID", "hi", b'u'),
    custom("GetMenuItemInfoA", "huup", get_menu_item_info_a),
    custom("GetMenuItemInfoW", "huup", get_menu_item_info_w),
    f("GetMenuState", "huu", b'u'),
    f("GetMenuStringA", "hupiu", b'i'),
    f("GetMenuStringW", "hupiu", b'i'),
    f("GetSubMenu", "hi", b'h'),
    f("InsertMenuA", "huuup", b'u'),
    f("InsertMenuW", "huuup", b'u'),
    f("IsClipboardFormatAvailable", "u", b'u'),
    f("IsDlgButtonChecked", "hi", b'u'),
    f("IsMenu", "h", b'u'),
    custom("LoadStringA", "mupi", load_string_a),
    custom("LoadStringW", "mupi", load_string_w),
    f("ModifyMenuA", "huuup", b'u'),
    f("ModifyMenuW", "huuup", b'u'),
    f("OpenClipboard", "h", b'u'),
    f("RemoveMenu", "huu", b'u'),
    f("ScreenToClient", "hp", b'u'),
    f("ClientToScreen", "hp", b'u'),
    custom("SendDlgItemMessageA", "hiuui", crate::cc32::send_dlg_item_message_a),
    custom("SendDlgItemMessageW", "hiuui", crate::cc32::send_dlg_item_message_w),
    f("SetClipboardData", "uh", b'h'),
    f("SetDlgItemInt", "hiuu", b'u'),
    f("SetDlgItemTextA", "hip", b'u'),
    f("SetDlgItemTextW", "hip", b'u'),
    f("SetMenu", "hh", b'u'),
    custom("SetMenuItemInfoA", "huup", set_menu_item_info_a),
    custom("SetMenuItemInfoW", "huup", set_menu_item_info_w),
    f("TrackPopupMenu", "huiiihp", b'i'),
    f("AdjustWindowRect", "puu", b'u'),
    f("AdjustWindowRectEx", "puuu", b'u'),
    custom("BeginPaint", "hp", begin_paint),
    custom("CallWindowProcA", "phuui", call_window_proc),
    custom("CallWindowProcW", "phuui", call_window_proc),
    f("CreateWindowExA", "uppuiiiihhmp", b'h'),
    f("CreateWindowExW", "uppuiiiihhmp", b'h'),
    custom("DefWindowProcA", "huui", def_window_proc_a),
    custom("DefWindowProcW", "huui", def_window_proc_w),
    f("DestroyWindow", "h", b'u'),
    custom("DispatchMessageA", "p", dispatch_message_a),
    custom("DispatchMessageW", "p", dispatch_message_w),
    f("DrawTextA", "hpipu", b'i'),
    f("DrawTextW", "hpipu", b'i'),
    f("EnableMenuItem", "huu", b'u'),
    f("EnableWindow", "hu", b'u'),
    custom("EndPaint", "hp", end_paint),
    f("FillRect", "hph", b'i'),
    f("GetClientRect", "hp", b'u'),
    f("GetDC", "h", b'h'),
    f("GetDlgItem", "hi", b'h'),
    f("GetFocus", "", b'h'),
    custom("GetMessageA", "phuu", get_message_a),
    custom("GetMessageW", "phuu", get_message_w),
    f("GetParent", "h", b'h'),
    f("GetSysColor", "i", b'u'),
    f("GetSysColorBrush", "i", b'h'),
    f("GetSystemMetrics", "i", b'i'),
    custom("GetWindowLongA", "hi", get_window_long_a),
    custom("GetWindowLongW", "hi", get_window_long_w),
    f("GetWindowRect", "hp", b'u'),
    f("GetWindowTextA", "hpi", b'i'),
    f("GetWindowTextLengthA", "h", b'i'),
    f("GetWindowTextLengthW", "h", b'i'),
    f("GetWindowTextW", "hpi", b'i'),
    f("GetWindowThreadProcessId", "hp", b'u'),
    f("InvalidateRect", "hpu", b'u'),
    custom("IsDialogMessageA", "hp", is_dialog_message_a),
    custom("IsDialogMessageW", "hp", is_dialog_message_w),
    f("IsWindow", "h", b'u'),
    f("IsWindowVisible", "h", b'u'),
    f("KillTimer", "hu", b'u'),
    f("LoadAcceleratorsA", "mp", b'h'),
    f("LoadAcceleratorsW", "mp", b'h'),
    f("LoadCursorA", "mp", b'h'),
    f("LoadCursorW", "mp", b'h'),
    f("LoadIconA", "mp", b'h'),
    f("LoadIconW", "mp", b'h'),
    f("MessageBoxA", "hppu", b'i'),
    f("MessageBoxW", "hppu", b'i'),
    f("MoveWindow", "hiiiiu", b'u'),
    custom("PeekMessageA", "phuuu", peek_message_a),
    custom("PeekMessageW", "phuuu", peek_message_w),
    f("PostMessageA", "huui", b'u'),
    f("PostMessageW", "huui", b'u'),
    f("PostQuitMessage", "i", b'v'),
    f("PostThreadMessageA", "uuui", b'u'),
    f("PostThreadMessageW", "uuui", b'u'),
    custom("RegisterClassA", "p", register_class_a),
    custom("RegisterClassExA", "p", register_class_ex_a),
    custom("RegisterClassExW", "p", register_class_ex_w),
    custom("RegisterClassW", "p", register_class_w),
    f("ReleaseDC", "hh", b'i'),
    custom("SendMessageA", "huui", crate::cc32::send_message_a),
    custom("SendMessageW", "huui", crate::cc32::send_message_w),
    f("SetWindowPos", "hhiiiiu", b'u'),
    custom("TrackMouseEvent", "p", crate::cc32::track_mouse_event_user),
    f("MapWindowPoints", "hhpu", b'i'),
    f("SetFocus", "h", b'h'),
    custom("SetTimer", "huup", set_timer),
    custom("SetWindowLongA", "hii", set_window_long_a),
    custom("SetWindowLongW", "hii", set_window_long_w),
    f("SetWindowTextA", "hp", b'u'),
    f("SetWindowTextW", "hp", b'u'),
    f("ShowWindow", "hi", b'u'),
    f("SystemParametersInfoA", "uupu", b'u'),
    f("SystemParametersInfoW", "uupu", b'u'),
    custom("TranslateAcceleratorA", "hhp", translate_accelerator_a),
    custom("TranslateAcceleratorW", "hhp", translate_accelerator_w),
    custom("TranslateMessage", "p", translate_message),
    f("UpdateWindow", "h", b'u'),
    named("wsprintfA", "wvsprintfA", "pp.", b'i'),
    named("wsprintfW", "wvsprintfW", "pp.", b'i'),
    f("wvsprintfA", "ppp", b'i'),
    f("wvsprintfW", "ppp", b'i'),
];

/// GDI32.dll (`stdcall`).
pub const GDI32: &[Fn32] = &[
    f("BitBlt", "hiiiihiiu", b'u'),
    f("CreateCompatibleBitmap", "hii", b'h'),
    f("CreateCompatibleDC", "h", b'h'),
    custom("CreateDIBSection", "hpupuu", create_dib_section),
    f("CreateFontIndirectA", "p", b'h'),
    f("CreateFontIndirectW", "p", b'h'),
    f("CreatePen", "iiu", b'h'),
    f("CreateSolidBrush", "u", b'h'),
    f("DeleteDC", "h", b'u'),
    f("DeleteObject", "h", b'u'),
    f("Ellipse", "hiiii", b'u'),
    f("GetDeviceCaps", "hi", b'i'),
    custom("GetObjectA", "hip", get_object_a),
    custom("GetObjectW", "hip", get_object_w),
    f("GetPixel", "hii", b'u'),
    f("GetStockObject", "i", b'h'),
    f("GetTextExtentPoint32A", "hpip", b'u'),
    f("GetTextExtentPoint32W", "hpip", b'u'),
    f("GetTextMetricsA", "hp", b'u'),
    f("GetTextMetricsW", "hp", b'u'),
    f("LineTo", "hii", b'u'),
    f("MoveToEx", "hiip", b'u'),
    f("Rectangle", "hiiii", b'u'),
    f("SelectObject", "hh", b'h'),
    f("SetBkColor", "hu", b'u'),
    f("SetBkMode", "hi", b'i'),
    f("SetPixel", "hiiu", b'u'),
    f("SetTextColor", "hu", b'u'),
    f("StretchDIBits", "hiiiiiiiippuu", b'i'),
    f("TextOutA", "hiipi", b'u'),
    f("TextOutW", "hiipi", b'u'),
];

/// COMDLG32.dll (`stdcall`).
pub const COMDLG32: &[Fn32] = &[
    custom("ChooseColorW", "p", choose_color_w),
    custom("ChooseFontW", "p", choose_font_w),
    f("CommDlgExtendedError", "", b'u'),
    custom("GetOpenFileNameA", "p", get_open_file_name_a),
    custom("GetOpenFileNameW", "p", get_open_file_name_w),
    custom("GetSaveFileNameA", "p", get_save_file_name_a),
    custom("GetSaveFileNameW", "p", get_save_file_name_w),
];

/// SHELL32.dll (`stdcall`).
pub const SHELL32: &[Fn32] =
    &[f("ShellExecuteA", "hppppi", b'h'), f("ShellExecuteW", "hppppi", b'h')];
