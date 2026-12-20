//! The common controls for 32-bit programs (ADR-0081): the structures
//! that COMCTL32's messages and notifications carry, in their 32-bit
//! form, and the COMCTL32 functions whose arguments differ.
//!
//! winrun's controls take and send the x64 forms. A message a 32-bit
//! program sends to a control with a structure that holds pointers or
//! handles (`LVITEM`, `TVINSERTSTRUCT`, `TBBUTTON`, `TTTOOLINFO`...) is
//! converted on the way in and copied back on the way out; a notification
//! (`WM_NOTIFY`) reaches the program's window procedure converted the
//! other way (`gui32::proc_entry`). Structures are given as lists of
//! fields with their offsets in both forms (`gui32::Field`), from
//! Microsoft's documentation of each one. Only the fields every version
//! of a structure has are copied, so that a program passing an older,
//! shorter version is not written past its end.

use crate::api::thunk32::{Fn32, arg, call_export, custom, f};
use crate::gui32::{self, D, Field, KIND_PLAIN, KIND_SUBCLASS, P, Proc, to32, to64, wide};
use crate::win32;
use alloc::string::String;
use alloc::vec;

fn rd(at: u64) -> u32 {
    // SAFETY: callers pass addresses inside structures the program or
    // winrun passed.
    unsafe { (at as usize as *const u32).read_unaligned() }
}

fn wr(at: u64, v: u32) {
    // SAFETY: as for `rd`.
    unsafe { (at as usize as *mut u32).write_unaligned(v) }
}

fn rd64(at: u64) -> u64 {
    // SAFETY: as for `rd`.
    unsafe { (at as usize as *const u64).read_unaligned() }
}

fn wr64(at: u64, v: u64) {
    // SAFETY: as for `rd`.
    unsafe { (at as usize as *mut u64).write_unaligned(v) }
}

/// The class name of window `h`, in lower case.
fn class_of(h: u64) -> String {
    crate::user::window(h)
        .and_then(|w| crate::user::class(w.class))
        .map(|c| c.name.to_ascii_lowercase())
        .unwrap_or_default()
}

// ---- Structures ------------------------------------------------------------

/// `NMHDR`: the window, its id, the code; 12 bytes here, 24 for x64.
const NMHDR: &[Field] = &[P(0, 0), P(4, 8), D(8, 16)];

/// `LVITEM` up to `iIndent` (40 bytes here, 52 of 88 for x64).
macro_rules! lvitem {
    ($a:expr, $b:expr) => {
        [
            D($a, $b),
            D($a + 4, $b + 4),
            D($a + 8, $b + 8),
            D($a + 12, $b + 12),
            D($a + 16, $b + 16),
            P($a + 20, $b + 24),
            D($a + 24, $b + 32),
            D($a + 28, $b + 36),
            P($a + 32, $b + 40),
            D($a + 36, $b + 48),
        ]
    };
}

/// `TVITEM`: 40 bytes here, 56 for x64.
macro_rules! tvitem {
    ($a:expr, $b:expr) => {
        [
            D($a, $b),
            P($a + 4, $b + 8),
            D($a + 8, $b + 16),
            D($a + 12, $b + 20),
            P($a + 16, $b + 24),
            D($a + 20, $b + 32),
            D($a + 24, $b + 36),
            D($a + 28, $b + 40),
            D($a + 32, $b + 44),
            P($a + 36, $b + 48),
        ]
    };
}

const LVITEM: &[Field] = &lvitem!(0, 0);
const TVITEM: &[Field] = &tvitem!(0, 0);

const TVINSERTSTRUCT: &[Field] = &{
    let t: [Field; 10] = tvitem!(8, 16);
    [P(0, 0), P(4, 8), t[0], t[1], t[2], t[3], t[4], t[5], t[6], t[7], t[8], t[9]]
};

/// `LVCOLUMN` up to `iOrder`: 32 bytes here, 40 for x64.
const LVCOLUMN: &[Field] =
    &[D(0, 0), D(4, 4), D(8, 8), P(12, 16), D(16, 24), D(20, 28), D(24, 32), D(28, 36)];

/// `TCITEM`: 28 bytes, 40.
const TCITEM: &[Field] = &[D(0, 0), D(4, 4), D(8, 8), P(12, 16), D(16, 24), D(20, 28), P(24, 32)];

/// `HDITEM` up to `iOrder`: 36 bytes, 48.
const HDITEM: &[Field] =
    &[D(0, 0), D(4, 4), P(8, 8), P(12, 16), D(16, 24), D(20, 28), P(24, 32), D(28, 40), D(32, 44)];

/// `TBBUTTON`: 20 bytes, 32.
const TBBUTTON: &[Field] = &[D(0, 0), D(4, 4), D(8, 8), P(12, 16), P(16, 24)];

/// `TBADDBITMAP`: 8 bytes, 16.
const TBADDBITMAP: &[Field] = &[P(0, 0), P(4, 8)];

/// `TTTOOLINFO` up to `lParam` (the size first): 44 bytes, 64.
const TTTOOLINFO: &[Field] = &[
    D(4, 4),
    P(8, 8),
    P(12, 16),
    D(16, 24),
    D(20, 28),
    D(24, 32),
    D(28, 36),
    P(32, 40),
    P(36, 48),
    P(40, 56),
];

/// `TVSORTCB`: parent, comparison function, its parameter; 12 bytes, 24.
const TVSORTCB: &[Field] = &[P(0, 0), Proc(4, 8), P(8, 16)];

/// `TVHITTESTINFO`: point, flags, item; 16 bytes, 24.
const TVHITTESTINFO: &[Field] = &[D(0, 0), D(4, 4), D(8, 8), P(12, 16)];

/// `TRACKMOUSEEVENT`: 16 bytes, 24.
const TRACKMOUSEEVENT: &[Field] = &[D(4, 4), P(8, 8), D(12, 16)];

// ---- Notifications ---------------------------------------------------------

const NM_CLICK: i32 = -2;
const NM_DBLCLK: i32 = -3;
const NM_RCLICK: i32 = -5;
const NM_RDBLCLK: i32 = -6;

/// `NMLISTVIEW` (and `NMITEMACTIVATE`, `uKeyFlags` after it): item,
/// sub-item, new and old state, changed, point, lParam.
const NMLISTVIEW: &[Field] = &[
    P(0, 0),
    P(4, 8),
    D(8, 16),
    D(12, 24),
    D(16, 28),
    D(20, 32),
    D(24, 36),
    D(28, 40),
    D(32, 44),
    D(36, 48),
    P(40, 56),
];

const NMITEMACTIVATE: &[Field] = &{
    let l = NMLISTVIEW;
    [l[0], l[1], l[2], l[3], l[4], l[5], l[6], l[7], l[8], l[9], l[10], D(44, 64)]
};

const NMLVDISPINFO: &[Field] = &{
    let i: [Field; 10] = lvitem!(12, 24);
    [P(0, 0), P(4, 8), D(8, 16), i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9]]
};

/// `NMTREEVIEW`: action, old item, new item, drag point.
const NMTREEVIEW: &[Field] = &{
    let o: [Field; 10] = tvitem!(16, 32);
    let n: [Field; 10] = tvitem!(56, 88);
    [
        P(0, 0),
        P(4, 8),
        D(8, 16),
        D(12, 24),
        o[0],
        o[1],
        o[2],
        o[3],
        o[4],
        o[5],
        o[6],
        o[7],
        o[8],
        o[9],
        n[0],
        n[1],
        n[2],
        n[3],
        n[4],
        n[5],
        n[6],
        n[7],
        n[8],
        n[9],
        D(96, 144),
        D(100, 148),
    ]
};

const NMTVDISPINFO: &[Field] = &{
    let i: [Field; 10] = tvitem!(12, 24);
    [P(0, 0), P(4, 8), D(8, 16), i[0], i[1], i[2], i[3], i[4], i[5], i[6], i[7], i[8], i[9]]
};

/// `NMTTDISPINFOW`: text pointer, 80 characters, instance, flags, lParam.
const NMTTDISPINFO: &[Field] = &{
    let mut f = [D(0, 0); 47];
    f[0] = P(0, 0);
    f[1] = P(4, 8);
    f[2] = D(8, 16);
    f[3] = P(12, 24);
    let mut i = 0;
    while i < 40 {
        f[4 + i] = D(16 + 4 * i as u64, 32 + 4 * i as u64);
        i += 1;
    }
    f[44] = P(176, 192);
    f[45] = D(180, 200);
    f[46] = P(184, 208);
    f
};

/// `NMUPDOWN`: position and delta.
const NMUPDOWN: &[Field] = &[P(0, 0), P(4, 8), D(8, 16), D(12, 24), D(16, 28)];

/// `NMMOUSE` (clicks on toolbars and status bars): item, data, point,
/// hit information.
const NMMOUSE: &[Field] =
    &[P(0, 0), P(4, 8), D(8, 16), P(12, 24), P(16, 32), D(20, 40), D(24, 44), P(28, 48)];

/// The fields of the notification at `lp` (x64 form), by its sender's
/// class and its code.
pub fn notification(lp: u64) -> &'static [Field] {
    let code = rd(lp + 16) as i32;
    let class = class_of(rd64(lp));
    let click = matches!(code, NM_CLICK | NM_DBLCLK | NM_RCLICK | NM_RDBLCLK);
    match class.as_str() {
        "syslistview32" => match code {
            -105 | -106 | -150 | -151 | -178..=-175 => NMLVDISPINFO,
            -114 => NMITEMACTIVATE,
            -113..=-100 => NMLISTVIEW,
            _ if click => NMITEMACTIVATE,
            _ => NMHDR,
        },
        "systreeview32" => match code {
            -403 | -404 | -452 | -453 => NMTVDISPINFO,
            -409..=-401 | -458..=-450 => NMTREEVIEW,
            _ => NMHDR,
        },
        // TTN_GETDISPINFOW (the A form's text field is half as long).
        "tooltips_class32" if code == -530 => NMTTDISPINFO,
        "msctls_updown32" if code == -722 => NMUPDOWN,
        "toolbarwindow32" | "msctls_statusbar32" if click => NMMOUSE,
        _ => NMHDR,
    }
}

// ---- Messages to the controls ----------------------------------------------

/// How a message's parameter is converted.
enum Out {
    /// A structure (`lp`), with the fields, the x64 size and, if it has
    /// one, the value of its size field.
    Struct(&'static [Field], usize, Option<u32>),
    /// `wp` structures at `lp`, with their 32-bit and x64 sizes.
    Array(&'static [Field], u64, usize),
    /// `lp` is a comparison function.
    Compare,
    /// `TVM_GETITEMRECT`: the item handle comes in the rectangle.
    ItemRect,
    /// `TB_BUTTONSTRUCTSIZE`: the x64 size.
    ButtonSize,
}

fn outgoing(class: &str, msg: u32) -> Option<Out> {
    use Out::*;
    Some(match (class, msg) {
        // LVM_GETITEM, SETITEM, INSERTITEM, GETITEMTEXT, SETITEMTEXT,
        // SETITEMSTATE (A and W).
        ("syslistview32", 0x1005..=0x1007 | 0x102b | 0x102d | 0x102e)
        | ("syslistview32", 0x104b..=0x104d | 0x1073 | 0x1074) => Struct(LVITEM, 88, None),
        // LVM_GETCOLUMN, SETCOLUMN, INSERTCOLUMN.
        ("syslistview32", 0x1019..=0x101b | 0x105f..=0x1061) => Struct(LVCOLUMN, 56, None),
        // LVM_SORTITEMS, LVM_SORTITEMSEX.
        ("syslistview32", 0x1030 | 0x1051) => Compare,
        // TVM_INSERTITEM.
        ("systreeview32", 0x1100 | 0x1132) => Struct(TVINSERTSTRUCT, 16 + 80, None),
        // TVM_GETITEM, TVM_SETITEM.
        ("systreeview32", 0x110c | 0x110d | 0x113e | 0x113f) => Struct(TVITEM, 80, None),
        ("systreeview32", 0x1104) => ItemRect,
        ("systreeview32", 0x1111) => Struct(TVHITTESTINFO, 24, None),
        ("systreeview32", 0x1115) => Struct(TVSORTCB, 24, None),
        // TCM_GETITEM, SETITEM, INSERTITEM.
        ("systabcontrol32", 0x1305..=0x1307 | 0x133c..=0x133e) => Struct(TCITEM, 40, None),
        // HDM_INSERTITEM, GETITEM, SETITEM.
        ("sysheader32", 0x1201 | 0x1203 | 0x1204 | 0x120a..=0x120c) => Struct(HDITEM, 72, None),
        // TB_ADDBUTTONS, TB_INSERTBUTTON, TB_GETBUTTON.
        ("toolbarwindow32", 0x0414 | 0x0444) => Array(TBBUTTON, 20, 32),
        ("toolbarwindow32", 0x0415 | 0x0417 | 0x0443) => Struct(TBBUTTON, 32, None),
        ("toolbarwindow32", 0x0413) => Struct(TBADDBITMAP, 16, None),
        ("toolbarwindow32", 0x041e) => ButtonSize,
        // TTM_ADDTOOL, DELTOOL, NEWTOOLRECT, GETTOOLINFO, SETTOOLINFO,
        // GETTEXT, UPDATETIPTEXT, ENUMTOOLS, GETCURRENTTOOL (A and W).
        (
            "tooltips_class32",
            0x0404..=0x0406 | 0x0408 | 0x0409 | 0x040b | 0x040c | 0x040e | 0x040f,
        )
        | ("tooltips_class32", 0x0432..=0x0436 | 0x0438 | 0x0439 | 0x043a | 0x043b) => {
            Struct(TTTOOLINFO, 72, Some(72))
        }
        _ => return None,
    })
}

/// `SendMessage` for 32-bit programs: messages to the common controls
/// get their structures converted; the rest are passed as they are (and
/// a message the program's window procedure handed on goes back with its
/// 64-bit original, see `gui32::lparam64`).
fn send_message(h: u64, msg: u32, wp: u32, lp: u32, name: &str) -> u64 {
    let user32 =
        |wp64: u64, lp64: u64| call_export("user32.dll", name, &[h, msg as u64, wp64, lp64]);
    let out = if lp != 0 { outgoing(&class_of(h), msg) } else { None };
    let Some(out) = out else {
        if msg == 0x041e && class_of(h) == "toolbarwindow32" {
            return user32(32, wide(lp));
        }
        let (lp64, c) = gui32::lparam64(msg, lp);
        let r = user32(wp as u64, lp64);
        gui32::after(c);
        return r as u32 as u64;
    };
    let lp32 = lp as u64;
    let r = match out {
        Out::Struct(fields, size, size_field) => {
            let mut buf = vec![0u64; size.div_ceil(8)];
            let b = buf.as_mut_ptr() as u64;
            if let Some(s) = size_field {
                wr(b, s);
            }
            to64(fields, lp32, b);
            let r = user32(wp as u64, b);
            to32(fields, b, lp32);
            r
        }
        Out::Array(fields, size32, size64) => {
            let n = (wp as usize).min(4096);
            let mut buf = vec![0u64; (n * size64).div_ceil(8)];
            let b = buf.as_mut_ptr() as u64;
            for i in 0..n as u64 {
                to64(fields, lp32 + i * size32, b + i * size64 as u64);
            }
            let r = user32(wp as u64, b);
            for i in 0..n as u64 {
                to32(fields, b + i * size64 as u64, lp32 + i * size32);
            }
            r
        }
        Out::Compare => user32(wide(wp), win32::proc64(lp, KIND_PLAIN)),
        Out::ItemRect => {
            let mut rect = [0u64; 2];
            let b = rect.as_mut_ptr() as u64;
            wr64(b, wide(rd(lp32)));
            let r = user32(wp as u64, b);
            for i in 0..4 {
                wr(lp32 + 4 * i, rd(b + 4 * i));
            }
            r
        }
        Out::ButtonSize => user32(32, 0),
    };
    // LRESULT is 32 bits wide here (handles and pointers fit).
    r as u32 as u64
}

pub fn send_message_a(a: *const u32) -> u64 {
    send_message(wide(arg(a, 0)), arg(a, 1), arg(a, 2), arg(a, 3), "SendMessageA")
}

pub fn send_message_w(a: *const u32) -> u64 {
    send_message(wide(arg(a, 0)), arg(a, 1), arg(a, 2), arg(a, 3), "SendMessageW")
}

fn send_dlg_item(a: *const u32, name: &str) -> u64 {
    let item =
        call_export("user32.dll", "GetDlgItem", &[wide(arg(a, 0)), arg(a, 1) as i32 as i64 as u64]);
    if item == 0 {
        return 0;
    }
    send_message(item, arg(a, 2), arg(a, 3), arg(a, 4), name)
}

pub fn send_dlg_item_message_a(a: *const u32) -> u64 {
    send_dlg_item(a, "SendMessageA")
}

pub fn send_dlg_item_message_w(a: *const u32) -> u64 {
    send_dlg_item(a, "SendMessageW")
}

// ---- COMCTL32 functions ----------------------------------------------------

fn comctl32(name: &str, a: &[u64]) -> u64 {
    call_export("comctl32.dll", name, a)
}

/// `SetWindowSubclass(hwnd, procedure, id, data)`.
fn set_window_subclass(a: *const u32) -> u64 {
    let p = win32::proc64(arg(a, 1), KIND_SUBCLASS);
    comctl32("SetWindowSubclass", &[wide(arg(a, 0)), p, arg(a, 2) as u64, arg(a, 3) as u64])
}

/// `GetWindowSubclass(hwnd, procedure, id, data out)`: the data comes
/// back in a 4-byte slot.
fn get_window_subclass(a: *const u32) -> u64 {
    let p = win32::proc64(arg(a, 1), KIND_SUBCLASS);
    let mut data = 0u64;
    let r = comctl32(
        "GetWindowSubclass",
        &[wide(arg(a, 0)), p, arg(a, 2) as u64, &mut data as *mut u64 as u64],
    );
    if r as u32 != 0 && arg(a, 3) != 0 {
        wr(arg(a, 3) as u64, data as u32);
    }
    r
}

fn remove_window_subclass(a: *const u32) -> u64 {
    let p = win32::proc64(arg(a, 1), KIND_SUBCLASS);
    comctl32("RemoveWindowSubclass", &[wide(arg(a, 0)), p, arg(a, 2) as u64])
}

fn def_subclass_proc(a: *const u32) -> u64 {
    let (h, msg, wp, lp) = (wide(arg(a, 0)), arg(a, 1), arg(a, 2) as u64, arg(a, 3));
    let (lp64, c) = gui32::lparam64(msg, lp);
    let r = comctl32("DefSubclassProc", &[h, msg as u64, wp, lp64]);
    gui32::after(c);
    r as u32 as u64
}

fn track_mouse_event(a: *const u32, dll: &str, name: &str) -> u64 {
    let p32 = arg(a, 0) as u64;
    if p32 == 0 {
        return 0;
    }
    let mut buf = [0u64; 3];
    let b = buf.as_mut_ptr() as u64;
    wr(b, 24);
    to64(TRACKMOUSEEVENT, p32, b);
    let r = call_export(dll, name, &[b]);
    to32(TRACKMOUSEEVENT, b, p32);
    r
}

fn track_mouse_event_cc(a: *const u32) -> u64 {
    track_mouse_event(a, "comctl32.dll", "_TrackMouseEvent")
}

pub fn track_mouse_event_user(a: *const u32) -> u64 {
    track_mouse_event(a, "user32.dll", "TrackMouseEvent")
}

/// COMCTL32.dll (`stdcall`).
pub const COMCTL32: &[Fn32] = &[
    f("CreateStatusWindowA", "iphu", b'h'),
    f("CreateStatusWindowW", "iphu", b'h'),
    custom("DefSubclassProc", "huui", def_subclass_proc),
    f("DrawStatusTextA", "hppu", b'v'),
    f("DrawStatusTextW", "hppu", b'v'),
    custom("GetWindowSubclass", "hpup", get_window_subclass),
    f("ImageList_Add", "hhh", b'i'),
    f("ImageList_AddMasked", "hhu", b'i'),
    f("ImageList_Create", "iiuii", b'h'),
    f("ImageList_Destroy", "h", b'u'),
    f("ImageList_Draw", "hihiiu", b'u'),
    f("ImageList_DrawEx", "hihiiiiuuu", b'u'),
    f("ImageList_Duplicate", "h", b'h'),
    f("ImageList_GetBkColor", "h", b'u'),
    f("ImageList_GetIcon", "hiu", b'h'),
    f("ImageList_GetIconSize", "hpp", b'u'),
    f("ImageList_GetImageCount", "h", b'i'),
    f("ImageList_LoadImageA", "mpiiuuu", b'h'),
    f("ImageList_LoadImageW", "mpiiuuu", b'h'),
    f("ImageList_Remove", "hi", b'u'),
    f("ImageList_Replace", "hihh", b'u'),
    f("ImageList_ReplaceIcon", "hih", b'i'),
    f("ImageList_SetBkColor", "hu", b'u'),
    f("ImageList_SetIconSize", "hii", b'u'),
    f("ImageList_SetImageCount", "hu", b'u'),
    f("InitCommonControls", "", b'v'),
    f("InitCommonControlsEx", "p", b'u'),
    f("InitMUILanguage", "u", b'v'),
    custom("RemoveWindowSubclass", "hpu", remove_window_subclass),
    custom("SetWindowSubclass", "hpuu", set_window_subclass),
    custom("_TrackMouseEvent", "p", track_mouse_event_cc),
];
