//! The LISTBOX and COMBOBOX controls, from Microsoft's public documentation
//! of their styles, messages and notifications.
//!
//! A list box keeps its items (text and a value for each) and draws the
//! ones that fit, with a vertical scroll bar when it has `WS_VSCROLL`. A
//! combo box keeps its own items and shows the selected one; its drop-down
//! list is a list box made when it opens, as a child of the top-level
//! window placed under the combo box, which holds the mouse until it
//! closes. `CBS_DROPDOWN` combo boxes type into an EDIT child.

use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, BORDER, DLGC_WANTARROWS, DLGC_WANTCHARS, FACE, GRAY_TEXT, TEXT, WHITE,
    begin_paint, client, ctl_colour, draw, fill, frame, hi, line_height, lo, style, width_of,
};
use crate::scroll;
use crate::user::{self, Create, vk, wm, ws};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;

// ---- Messages, styles and notifications ------------------------------------

pub const LB_ADDSTRING: u32 = 0x0180;
pub const LB_INSERTSTRING: u32 = 0x0181;
pub const LB_DELETESTRING: u32 = 0x0182;
pub const LB_RESETCONTENT: u32 = 0x0184;
pub const LB_SETSEL: u32 = 0x0185;
pub const LB_SETCURSEL: u32 = 0x0186;
pub const LB_GETSEL: u32 = 0x0187;
pub const LB_GETCURSEL: u32 = 0x0188;
pub const LB_GETTEXT: u32 = 0x0189;
pub const LB_GETTEXTLEN: u32 = 0x018a;
pub const LB_GETCOUNT: u32 = 0x018b;
pub const LB_SELECTSTRING: u32 = 0x018c;
pub const LB_GETTOPINDEX: u32 = 0x018e;
pub const LB_FINDSTRING: u32 = 0x018f;
pub const LB_GETSELCOUNT: u32 = 0x0190;
pub const LB_GETSELITEMS: u32 = 0x0191;
pub const LB_SETTOPINDEX: u32 = 0x0197;
pub const LB_GETITEMRECT: u32 = 0x0198;
pub const LB_GETITEMDATA: u32 = 0x0199;
pub const LB_SETITEMDATA: u32 = 0x019a;
pub const LB_SETCARETINDEX: u32 = 0x019e;
pub const LB_GETCARETINDEX: u32 = 0x019f;
pub const LB_SETITEMHEIGHT: u32 = 0x01a0;
pub const LB_GETITEMHEIGHT: u32 = 0x01a1;
pub const LB_FINDSTRINGEXACT: u32 = 0x01a2;
const LB_ERR: i64 = -1;

const LBN_SELCHANGE: u32 = 1;
const LBN_DBLCLK: u32 = 2;
const LBN_SETFOCUS: u32 = 4;
const LBN_KILLFOCUS: u32 = 5;

const LBS_NOTIFY: u32 = 0x1;
const LBS_SORT: u32 = 0x2;
const LBS_MULTIPLESEL: u32 = 0x8;
const LBS_OWNERDRAW: u32 = 0x30;
const LBS_HASSTRINGS: u32 = 0x40;
const LBS_EXTENDEDSEL: u32 = 0x800;

pub const CB_GETEDITSEL: u32 = 0x0140;
pub const CB_LIMITTEXT: u32 = 0x0141;
pub const CB_SETEDITSEL: u32 = 0x0142;
pub const CB_ADDSTRING: u32 = 0x0143;
pub const CB_DELETESTRING: u32 = 0x0144;
pub const CB_GETCOUNT: u32 = 0x0146;
pub const CB_GETCURSEL: u32 = 0x0147;
pub const CB_GETLBTEXT: u32 = 0x0148;
pub const CB_GETLBTEXTLEN: u32 = 0x0149;
pub const CB_INSERTSTRING: u32 = 0x014a;
pub const CB_RESETCONTENT: u32 = 0x014b;
pub const CB_FINDSTRING: u32 = 0x014c;
pub const CB_SELECTSTRING: u32 = 0x014d;
pub const CB_SETCURSEL: u32 = 0x014e;
pub const CB_SHOWDROPDOWN: u32 = 0x014f;
pub const CB_GETITEMDATA: u32 = 0x0150;
pub const CB_SETITEMDATA: u32 = 0x0151;
pub const CB_GETDROPPEDCONTROLRECT: u32 = 0x0152;
pub const CB_SETITEMHEIGHT: u32 = 0x0153;
pub const CB_GETITEMHEIGHT: u32 = 0x0154;
pub const CB_GETDROPPEDSTATE: u32 = 0x0157;
pub const CB_FINDSTRINGEXACT: u32 = 0x0158;
pub const CB_SETDROPPEDWIDTH: u32 = 0x0160;
const CB_ERR: i64 = -1;

const CBN_SELCHANGE: u32 = 1;
const CBN_SETFOCUS: u32 = 3;
const CBN_KILLFOCUS: u32 = 4;
const CBN_EDITCHANGE: u32 = 5;
const CBN_EDITUPDATE: u32 = 6;
const CBN_DROPDOWN: u32 = 7;
const CBN_CLOSEUP: u32 = 8;
const CBN_SELENDOK: u32 = 9;
const CBN_SELENDCANCEL: u32 = 10;

const CBS_TYPEMASK: u32 = 0x3;
const CBS_DROPDOWNLIST: u32 = 0x3;
const CBS_SORT: u32 = 0x100;
const CBS_HASSTRINGS: u32 = 0x200;

const EN_CHANGE: u32 = 0x0300;
const EN_UPDATE: u32 = 0x0400;

const WM_CTLCOLORLISTBOX: u32 = 0x0134;
const WM_GETDLGCODE: u32 = 0x0087;

/// Whether a list message's lparam is text for a control of style `st`
/// (owner-drawn controls without `HASSTRINGS` keep values instead).
pub fn takes_text(message: u32, st: u32) -> bool {
    let combo = (0x0140..0x0170).contains(&message);
    st & LBS_OWNERDRAW == 0 || st & if combo { CBS_HASSTRINGS } else { LBS_HASSTRINGS } != 0
}

// ---- State ---------------------------------------------------------------------

#[derive(Clone)]
struct Item {
    text: String,
    data: u64,
    selected: bool,
}

#[derive(Default)]
struct List {
    items: Vec<Item>,
    /// The focused item (for single selection, the selected one).
    caret: Option<usize>,
    /// Where a Shift selection starts.
    anchor: usize,
    top: usize,
    item_height: i32,
    /// The combo box this list drops down from.
    combo: u64,
}

#[derive(Default)]
struct Combo {
    items: Vec<Item>,
    cur: Option<usize>,
    /// The drop-down list while open.
    list: u64,
    /// The EDIT child of a `CBS_DROPDOWN` combo box.
    edit: u64,
    /// Height of the open list (from the height the program gave).
    drop_height: i32,
}

struct State {
    lists: BTreeMap<u64, List>,
    combos: BTreeMap<u64, Combo>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global =
    Global(UnsafeCell::new(State { lists: BTreeMap::new(), combos: BTreeMap::new() }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no caller keeps the reference across a call
    // into the program.
    unsafe { &mut *STATE.0.get() }
}

fn list(h: u64) -> &'static mut List {
    state()
        .lists
        .entry(h)
        .or_insert_with(|| List { item_height: default_item_height(h), ..List::default() })
}

fn combo(h: u64) -> &'static mut Combo {
    state().combos.entry(h).or_default()
}

fn default_item_height(h: u64) -> i32 {
    let dc = begin_dc(h);
    let lh = line_height(dc);
    crate::gdi::delete(dc);
    lh
}

/// A DC of `h` with its font, without validating it.
fn begin_dc(h: u64) -> u64 {
    let font = user::window(h).map_or(0, |w| w.font);
    let dc = crate::gdi::new_dc(crate::gdi::Target::Window { hwnd: h, whole: false });
    if let Some(d) = crate::gdi::dc(dc) {
        d.font = if font != 0 { font } else { crate::gdi::stock(crate::gdi::DEFAULT_GUI_FONT) };
        d.bk_mode = 1;
    }
    dc
}

/// Reads the text (or value) a list message carries.
fn arg_text(h: u64, message: u32, lparam: u64) -> Option<String> {
    if !takes_text(message, style(h)) {
        return None;
    }
    if lparam == 0 {
        return Some(String::new());
    }
    Some(user::read_text(lparam, true))
}

fn new_item(h: u64, message: u32, lparam: u64) -> Item {
    match arg_text(h, message, lparam) {
        Some(text) => Item { text, data: 0, selected: false },
        None => Item { text: String::new(), data: lparam, selected: false },
    }
}

/// Where a new item goes in a sorted list.
fn sorted_at(items: &[Item], text: &str) -> usize {
    let key = text.to_lowercase();
    items.iter().position(|i| i.text.to_lowercase() > key).unwrap_or(items.len())
}

/// The first item from `start` (wrapping) whose text starts with `prefix`
/// (or equals it, `exact`), without regard to case.
fn find(items: &[Item], start: i64, prefix: &str, exact: bool) -> Option<usize> {
    let n = items.len();
    if n == 0 {
        return None;
    }
    let p = prefix.to_lowercase();
    let first = if start < 0 || start as usize >= n { 0 } else { (start as usize + 1) % n };
    (0..n).map(|k| (first + k) % n).find(|&i| {
        let t = items[i].text.to_lowercase();
        if exact { t == p } else { t.starts_with(&p) }
    })
}

/// Copies item text into the program's buffer (`LB_GETTEXT`), returning
/// its length; the buffer is as large as `LB_GETTEXTLEN` said.
fn put_text(item: &Item, buf: u64, h: u64, message: u32) -> i64 {
    if !takes_text(message, style(h)) {
        // SAFETY: the program's buffer holds the value.
        unsafe { (buf as *mut u64).write_unaligned(item.data) };
        return 8;
    }
    let n = item.text.encode_utf16().count();
    user::write_text(&item.text, buf, n + 1, true) as i64
}

// ---- LISTBOX -------------------------------------------------------------------

fn multi(h: u64) -> bool {
    style(h) & (LBS_MULTIPLESEL | LBS_EXTENDEDSEL) != 0
}

fn rows(h: u64) -> usize {
    let ih = list(h).item_height.max(1);
    (client(h).h / ih).max(1) as usize
}

fn update_list_scroll(h: u64) {
    if style(h) & scroll::WS_VSCROLL == 0 {
        return;
    }
    let n = list(h).items.len() as i32;
    let top = list(h).top as i32;
    let page = rows(h) as u32;
    let mask = scroll::SIF_RANGE | scroll::SIF_PAGE | scroll::SIF_POS;
    scroll::set(
        h,
        scroll::SB_VERT,
        mask,
        scroll::Values { min: 0, max: (n - 1).max(0), page, pos: top },
        true,
    );
}

fn set_top(h: u64, top: i64) {
    let n = list(h).items.len();
    let last = n.saturating_sub(rows(h)) as i64;
    let top = top.clamp(0, last.max(0)) as usize;
    let l = list(h);
    if l.top != top {
        l.top = top;
        user::invalidate(h, None, true);
    }
    update_list_scroll(h);
}

/// Scrolls so that item `i` shows.
fn show_item(h: u64, i: usize) {
    let r = rows(h);
    let top = list(h).top;
    if i < top {
        set_top(h, i as i64);
    } else if i >= top + r {
        set_top(h, (i + 1 - r) as i64);
    }
}

fn notify_list(h: u64, code: u32) {
    if style(h) & LBS_NOTIFY != 0 {
        controls::notify(h, code);
    }
}

/// Selects only item `i` (single selection, or a plain click).
fn select_only(h: u64, i: Option<usize>) {
    let l = list(h);
    for (k, it) in l.items.iter_mut().enumerate() {
        it.selected = Some(k) == i;
    }
    l.caret = i;
    if let Some(i) = i {
        l.anchor = i;
    }
    user::invalidate(h, None, true);
    if let Some(i) = i {
        show_item(h, i);
    }
}

/// Moves to item `i` as the keyboard or the mouse do, with the
/// modifiers given, and tells the parent.
fn pick(h: u64, i: usize, shift: bool, ctrl: bool, toggle: bool) {
    let n = list(h).items.len();
    if i >= n {
        return;
    }
    let st = style(h);
    if st & LBS_MULTIPLESEL != 0 && toggle {
        let l = list(h);
        l.items[i].selected = !l.items[i].selected;
        l.caret = Some(i);
        user::invalidate(h, None, true);
    } else if st & LBS_EXTENDEDSEL != 0 && shift {
        let l = list(h);
        let (a, b) = (l.anchor.min(i), l.anchor.max(i));
        for (k, it) in l.items.iter_mut().enumerate() {
            it.selected = (a..=b).contains(&k) || (ctrl && it.selected);
        }
        l.caret = Some(i);
        user::invalidate(h, None, true);
    } else if st & LBS_EXTENDEDSEL != 0 && ctrl && toggle {
        let l = list(h);
        l.items[i].selected = !l.items[i].selected;
        l.caret = Some(i);
        l.anchor = i;
        user::invalidate(h, None, true);
    } else if st & LBS_MULTIPLESEL != 0 {
        // Arrow keys move the focus only.
        list(h).caret = Some(i);
        user::invalidate(h, None, true);
    } else {
        select_only(h, Some(i));
    }
    show_item(h, i);
    notify_list(h, LBN_SELCHANGE);
}

fn paint_list(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let bg = ctl_colour(h, dc, WM_CTLCOLORLISTBOX, WHITE);
    let ink = crate::gdi::dc(dc).map_or(TEXT, |d| crate::gdi::pixel(d.text_colour));
    fill(dc, r, bg);
    let focused = user::focus() == h;
    let enabled = style(h) & ws::DISABLED == 0;
    let l = list(h);
    let (ih, top, caret) = (l.item_height, l.top, l.caret);
    let items: Vec<Item> =
        l.items.iter().skip(top).take(r.h as usize / ih.max(1) as usize + 1).cloned().collect();
    let lh = line_height(dc);
    for (k, it) in items.iter().enumerate() {
        let y = k as i32 * ih;
        let row = Rect::new(0, y, r.w, ih);
        let colour = if !enabled {
            GRAY_TEXT
        } else if it.selected {
            fill(dc, row, ACCENT);
            WHITE
        } else {
            ink
        };
        draw(dc, 3, y + (ih - lh) / 2, &it.text, colour);
        if focused && multi(h) && caret == Some(top + k) {
            frame(dc, row, if it.selected { WHITE } else { TEXT });
        }
    }
    crate::gdi::delete(dc);
}

pub extern "win64" fn listbox_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::CREATE => {
            list(h);
            update_list_scroll(h);
            0
        }
        wm::NCDESTROY => {
            state().lists.remove(&h);
            0
        }
        wm::PAINT => {
            paint_list(h);
            0
        }
        wm::SIZE => {
            set_top(h, list(h).top as i64);
            0
        }
        WM_GETDLGCODE => DLGC_WANTARROWS | DLGC_WANTCHARS,
        wm::SETFOCUS | wm::KILLFOCUS => {
            user::invalidate(h, None, true);
            notify_list(h, if msg == wm::SETFOCUS { LBN_SETFOCUS } else { LBN_KILLFOCUS });
            0
        }
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            let (x, y) = (lo(lparam), hi(lparam));
            let combo = list(h).combo;
            if combo != 0 {
                if !client(h).contains(x, y) {
                    close_drop(combo, false);
                }
                return 0;
            }
            if user::focus() != h {
                user::set_focus(h);
            }
            let i = list(h).top + (y / list(h).item_height.max(1)).max(0) as usize;
            if i < list(h).items.len() {
                let shift = wparam & 0x4 != 0; // MK_SHIFT
                let ctrl = wparam & 0x8 != 0; // MK_CONTROL
                pick(h, i, shift, ctrl, true);
                if msg == wm::LBUTTONDBLCLK {
                    notify_list(h, LBN_DBLCLK);
                }
            }
            0
        }
        wm::MOUSEMOVE => {
            // A drop-down list follows the pointer.
            let combo = list(h).combo;
            let (x, y) = (lo(lparam), hi(lparam));
            if combo != 0 && client(h).contains(x, y) {
                let i = list(h).top + (y / list(h).item_height.max(1)) as usize;
                if i < list(h).items.len() && list(h).caret != Some(i) {
                    select_only(h, Some(i));
                }
            }
            0
        }
        wm::LBUTTONUP => {
            let combo = list(h).combo;
            let (x, y) = (lo(lparam), hi(lparam));
            if combo != 0 && client(h).contains(x, y) {
                close_drop(combo, true);
            }
            0
        }
        wm::KEYDOWN => {
            list_key(h, wparam as u32);
            0
        }
        wm::CHAR => {
            // Typing a letter goes to the next item starting with it.
            if let Some(c) = char::from_u32(wparam as u32).filter(|c| !c.is_control()) {
                let l = list(h);
                let start = l.caret.map_or(-1, |c| c as i64);
                let mut b = [0u8; 4];
                if let Some(i) = find(&l.items, start, c.encode_utf8(&mut b), false) {
                    pick(h, i, false, false, false);
                }
            }
            0
        }
        wm::MOUSEWHEEL => {
            let top = list(h).top as i64;
            set_top(h, top - 3 * (hi(wparam) / 120) as i64);
            0
        }
        wm::VSCROLL => {
            let top = list(h).top as i64;
            let r = rows(h) as i64;
            let to = match (wparam & 0xffff) as u32 {
                scroll::SB_LINEUP => top - 1,
                scroll::SB_LINEDOWN => top + 1,
                scroll::SB_PAGEUP => top - r,
                scroll::SB_PAGEDOWN => top + r,
                scroll::SB_THUMBTRACK | scroll::SB_THUMBPOSITION => (wparam >> 16) as u16 as i64,
                scroll::SB_TOP => 0,
                scroll::SB_BOTTOM => i64::MAX / 2,
                _ => top,
            };
            set_top(h, to);
            0
        }
        LB_ADDSTRING | LB_INSERTSTRING => {
            let item = new_item(h, msg, lparam);
            let l = list(h);
            let at = if msg == LB_ADDSTRING && style(h) & LBS_SORT != 0 && takes_text(msg, style(h))
            {
                sorted_at(&l.items, &item.text)
            } else if msg == LB_INSERTSTRING && (wparam as i32) >= 0 {
                (wparam as usize).min(l.items.len())
            } else {
                l.items.len()
            };
            l.items.insert(at, item);
            if let Some(c) = l.caret.filter(|&c| c >= at) {
                l.caret = Some(c + 1);
            }
            user::invalidate(h, None, true);
            update_list_scroll(h);
            at as i64
        }
        LB_DELETESTRING => {
            let l = list(h);
            let i = wparam as usize;
            if i >= l.items.len() {
                return LB_ERR;
            }
            l.items.remove(i);
            l.caret = match l.caret {
                Some(c) if c == i => None,
                Some(c) if c > i => Some(c - 1),
                c => c,
            };
            let n = l.items.len();
            set_top(h, list(h).top as i64);
            user::invalidate(h, None, true);
            n as i64
        }
        LB_RESETCONTENT => {
            let l = list(h);
            l.items.clear();
            (l.caret, l.top, l.anchor) = (None, 0, 0);
            user::invalidate(h, None, true);
            update_list_scroll(h);
            0
        }
        LB_GETCOUNT => list(h).items.len() as i64,
        LB_SETCURSEL => {
            if multi(h) {
                return LB_ERR;
            }
            let i = wparam as i32;
            if i < 0 || i as usize >= list(h).items.len() {
                select_only(h, None);
                return if i == -1 { 0 } else { LB_ERR };
            }
            select_only(h, Some(i as usize));
            i as i64
        }
        LB_GETCURSEL => {
            let l = list(h);
            if multi(h) {
                return l.caret.map_or(LB_ERR, |c| c as i64);
            }
            l.items.iter().position(|i| i.selected).map_or(LB_ERR, |i| i as i64)
        }
        LB_SETSEL => {
            if !multi(h) {
                return LB_ERR;
            }
            let l = list(h);
            let on = wparam != 0;
            if lparam as i32 == -1 {
                l.items.iter_mut().for_each(|i| i.selected = on);
            } else if let Some(it) = l.items.get_mut(lparam as usize) {
                it.selected = on;
                l.caret = Some(lparam as usize);
            } else {
                return LB_ERR;
            }
            user::invalidate(h, None, true);
            0
        }
        LB_GETSEL => list(h).items.get(wparam as usize).map_or(LB_ERR, |i| i.selected as i64),
        LB_GETSELCOUNT => {
            if !multi(h) {
                return LB_ERR;
            }
            list(h).items.iter().filter(|i| i.selected).count() as i64
        }
        LB_GETSELITEMS => {
            if !multi(h) || lparam == 0 {
                return LB_ERR;
            }
            let sel: Vec<i32> = list(h)
                .items
                .iter()
                .enumerate()
                .filter(|(_, i)| i.selected)
                .map(|(k, _)| k as i32)
                .collect();
            let n = sel.len().min(wparam as usize);
            for (k, &v) in sel.iter().take(n).enumerate() {
                // SAFETY: the program's array of `wparam` INTs.
                unsafe { ((lparam + k as u64 * 4) as *mut i32).write_unaligned(v) };
            }
            n as i64
        }
        LB_GETTEXT => {
            let Some(it) = list(h).items.get(wparam as usize).cloned() else { return LB_ERR };
            put_text(&it, lparam, h, msg)
        }
        LB_GETTEXTLEN => list(h)
            .items
            .get(wparam as usize)
            .map_or(LB_ERR, |i| i.text.encode_utf16().count() as i64),
        LB_FINDSTRING | LB_FINDSTRINGEXACT | LB_SELECTSTRING => {
            let text = arg_text(h, msg, lparam).unwrap_or_default();
            let found =
                find(&list(h).items, wparam as i32 as i64, &text, msg == LB_FINDSTRINGEXACT);
            match found {
                Some(i) if msg == LB_SELECTSTRING => {
                    if multi(h) {
                        return LB_ERR;
                    }
                    select_only(h, Some(i));
                    i as i64
                }
                Some(i) => i as i64,
                None => LB_ERR,
            }
        }
        LB_GETTOPINDEX => list(h).top as i64,
        LB_SETTOPINDEX => {
            set_top(h, wparam as i64);
            0
        }
        LB_GETITEMDATA => list(h).items.get(wparam as usize).map_or(LB_ERR, |i| i.data as i64),
        LB_SETITEMDATA => match list(h).items.get_mut(wparam as usize) {
            Some(i) => {
                i.data = lparam;
                0
            }
            None => LB_ERR,
        },
        LB_GETITEMRECT => {
            let l = list(h);
            let i = wparam as usize;
            if i >= l.items.len() || lparam == 0 {
                return LB_ERR;
            }
            let y = (i as i32 - l.top as i32) * l.item_height;
            let w = client(h).w;
            let v = [0, y, w, y + l.item_height];
            for (k, v) in v.iter().enumerate() {
                // SAFETY: the program's RECT.
                unsafe { ((lparam + k as u64 * 4) as *mut i32).write_unaligned(*v) };
            }
            1
        }
        LB_SETCARETINDEX => {
            if (wparam as usize) < list(h).items.len() {
                list(h).caret = Some(wparam as usize);
                show_item(h, wparam as usize);
                user::invalidate(h, None, true);
                0
            } else {
                LB_ERR
            }
        }
        LB_GETCARETINDEX => list(h).caret.map_or(0, |c| c as i64),
        LB_SETITEMHEIGHT => {
            list(h).item_height = (lparam as u16 as i32).max(1);
            set_top(h, list(h).top as i64);
            user::invalidate(h, None, true);
            0
        }
        LB_GETITEMHEIGHT => list(h).item_height as i64,
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

fn list_key(h: u64, key: u32) {
    let combo = list(h).combo;
    let n = list(h).items.len();
    if n == 0 {
        return;
    }
    let cur = list(h).caret;
    let r = rows(h);
    let to = match key {
        vk::UP => cur.map_or(0, |c| c.saturating_sub(1)),
        vk::DOWN => cur.map_or(0, |c| (c + 1).min(n - 1)),
        vk::PRIOR => cur.map_or(0, |c| c.saturating_sub(r.saturating_sub(1).max(1))),
        vk::NEXT => cur.map_or(0, |c| (c + r.saturating_sub(1).max(1)).min(n - 1)),
        vk::HOME => 0,
        vk::END => n - 1,
        vk::SPACE if style(h) & LBS_MULTIPLESEL != 0 => {
            if let Some(c) = cur {
                pick(h, c, false, false, true);
            }
            return;
        }
        vk::RETURN | vk::ESCAPE if combo != 0 => {
            close_drop(combo, key == vk::RETURN);
            return;
        }
        _ => return,
    };
    if combo != 0 {
        select_only(h, Some(to));
        return;
    }
    let shift = user::key_down(vk::SHIFT);
    let ctrl = user::key_down(vk::CONTROL);
    pick(h, to, shift, ctrl, false);
}

// ---- COMBOBOX ------------------------------------------------------------------

fn field_height(h: u64) -> i32 {
    default_item_height(h) + 6
}

fn is_droplist(h: u64) -> bool {
    style(h) & CBS_TYPEMASK == CBS_DROPDOWNLIST
}

/// The selection field's text follows the selected item.
fn show_current(h: u64) {
    let c = combo(h);
    let text = c.cur.and_then(|i| c.items.get(i)).map_or(String::new(), |i| i.text.clone());
    let edit = c.edit;
    if edit != 0 {
        let buf = user::encode(&text, true);
        user::send(edit, wm::SETTEXT, 0, buf.as_ptr() as u64, true);
    } else if let Some(w) = user::window(h) {
        w.text = text;
    }
    user::invalidate(h, None, true);
}

fn set_cur(h: u64, i: Option<usize>, notify: bool) {
    let c = combo(h);
    if c.cur == i {
        return;
    }
    c.cur = i;
    show_current(h);
    if notify {
        controls::notify(h, CBN_SELCHANGE);
    }
}

/// Opens the drop-down list under the combo box.
fn open_drop(h: u64) {
    if combo(h).list != 0 {
        return;
    }
    controls::notify(h, CBN_DROPDOWN);
    let Some(top) = user::top_of(h) else { return };
    let Some((ox, oy)) = user::client_origin(h) else { return };
    let Some((tx, ty)) = user::client_origin(top) else { return };
    let Some(w) = user::window(h) else { return };
    let (width, font) = (w.rect.w, w.font);
    let (top_w, top_h) = user::window(top).map_or((0, 0), |t| t.client_size());
    let ih = default_item_height(h);
    let c = combo(h);
    let n = c.items.len().max(1) as i32;
    let want = (n * ih + 2).min(c.drop_height.max(ih * 4 + 2));
    // In the top-level window's client coordinates, below the field or
    // above it if there is no room.
    let (x, mut y) = (ox - tx, oy - ty + field_height(h));
    let height = want.min(top_h.max(want));
    if y + height > top_h && oy - ty - height >= 0 {
        y = oy - ty - height;
    }
    let mut st = ws::CHILD | ws::BORDER | LBS_NOTIFY;
    if n * ih + 2 > height {
        st |= scroll::WS_VSCROLL;
    }
    let Some(class) = user::find_class("ListBox") else { return };
    let lb = user::create(Create {
        ex_style: 0,
        class,
        name: String::new(),
        style: st,
        x: x.min(top_w - width).max(0),
        y,
        w: width,
        h: height,
        parent: top,
        menu: 0,
        instance: 0,
        param: 0,
        name_ptr: 0,
        class_ptr: 0,
        unicode: true,
    });
    if lb == 0 {
        return;
    }
    if let Some(w) = user::window(lb) {
        w.font = font;
    }
    let (items, cur) = (combo(h).items.clone(), combo(h).cur);
    let l = list(lb);
    l.items = items.into_iter().map(|i| Item { selected: false, ..i }).collect();
    l.combo = h;
    l.item_height = ih;
    combo(h).list = lb;
    select_only(lb, cur);
    update_list_scroll(lb);
    user::show(lb, true);
    user::set_capture(lb);
    user::invalidate(h, None, true);
}

/// Closes the drop-down list, choosing its selected item (`ok`) or not.
fn close_drop(h: u64, ok: bool) {
    let lb = core::mem::take(&mut combo(h).list);
    if lb == 0 {
        return;
    }
    let chosen = list(lb).caret;
    if user::capture() == lb {
        user::set_capture(0);
    }
    user::destroy(lb);
    if let Some(top) = user::top_of(h) {
        // What the list covered.
        user::invalidate(top, None, true);
    }
    if ok {
        controls::notify(h, CBN_SELENDOK);
        set_cur(h, chosen, true);
    } else {
        controls::notify(h, CBN_SELENDCANCEL);
    }
    controls::notify(h, CBN_CLOSEUP);
    user::invalidate(h, None, true);
}

/// The window being painted is under an open drop-down list: paint the
/// list again after it.
pub fn repaint_over(painted: u64) {
    let open: Vec<u64> = state().combos.values().map(|c| c.list).filter(|&l| l != 0).collect();
    for lb in open {
        if lb != painted && user::top_of(lb) == user::top_of(painted) {
            user::invalidate(lb, None, true);
        }
    }
}

fn arrow_rect(h: u64) -> Rect {
    let r = client(h);
    Rect::new(r.w - scroll::SIZE, 0, scroll::SIZE, r.h)
}

fn paint_combo(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let focused = user::focus() == h;
    let enabled = style(h) & ws::DISABLED == 0;
    let droplist = is_droplist(h);
    let bg = if droplist { FACE } else { WHITE };
    fill(dc, r, bg);
    frame(dc, r, if focused { ACCENT } else { BORDER });
    let a = arrow_rect(h);
    // The arrow: a small triangle pointing down.
    let (cx, cy) = (a.x + a.w / 2, a.y + a.h / 2);
    for k in 0..4 {
        fill(
            dc,
            Rect::new(cx - 3 + k, cy - 1 + k, 7 - 2 * k, 1),
            if enabled { TEXT } else { GRAY_TEXT },
        );
    }
    if droplist {
        let text = user::window(h).map_or(String::new(), |w| w.text.clone());
        let lh = line_height(dc);
        let field = Rect::new(2, 2, a.x - 3, r.h - 4);
        let ink = if !enabled {
            GRAY_TEXT
        } else if focused {
            WHITE
        } else {
            TEXT
        };
        if focused && !text.is_empty() {
            fill(
                dc,
                Rect::new(field.x, field.y, width_of(dc, &text).min(field.w - 4) + 4, field.h),
                ACCENT,
            );
        }
        draw(dc, 4, (r.h - lh) / 2, &text, ink);
    }
    crate::gdi::delete(dc);
}

pub extern "win64" fn combobox_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::CREATE => {
            let Some(w) = user::window(h) else { return -1 };
            let (width, height, font) = (w.rect.w, w.rect.h, w.font);
            combo(h).drop_height = height - field_height(h);
            if !is_droplist(h) {
                // CBS_DROPDOWN and CBS_SIMPLE: an EDIT child to type in.
                if let Some(class) = user::find_class("Edit") {
                    let edit = user::create(Create {
                        ex_style: 0,
                        class,
                        name: String::new(),
                        style: ws::CHILD | ws::VISIBLE | 0x80, // ES_AUTOHSCROLL
                        x: 2,
                        y: 2,
                        w: width - scroll::SIZE - 3,
                        h: field_height(h) - 4,
                        parent: h,
                        menu: 1001,
                        instance: 0,
                        param: 0,
                        name_ptr: 0,
                        class_ptr: 0,
                        unicode: true,
                    });
                    if let Some(e) = user::window(edit) {
                        e.font = font;
                    }
                    combo(h).edit = edit;
                }
            }
            let fh = field_height(h);
            user::set_rect(h, None, Some((width, fh)));
            0
        }
        wm::NCDESTROY => {
            if let Some(c) = state().combos.remove(&h)
                && c.list != 0
            {
                user::destroy(c.list);
            }
            0
        }
        wm::PAINT => {
            paint_combo(h);
            0
        }
        wm::SETFONT => {
            let edit = combo(h).edit;
            if let Some(w) = user::window(h) {
                w.font = wparam;
            }
            if edit != 0 {
                user::send(edit, msg, wparam, lparam, true);
            }
            0
        }
        WM_GETDLGCODE => DLGC_WANTARROWS | DLGC_WANTCHARS,
        wm::SETFOCUS => {
            let edit = combo(h).edit;
            if edit != 0 {
                user::set_focus(edit);
            }
            user::invalidate(h, None, true);
            controls::notify(h, CBN_SETFOCUS);
            0
        }
        wm::KILLFOCUS => {
            if wparam != combo(h).list {
                close_drop(h, false);
            }
            user::invalidate(h, None, true);
            controls::notify(h, CBN_KILLFOCUS);
            0
        }
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            if user::focus() != h && combo(h).edit == 0 {
                user::set_focus(h);
            }
            let on_arrow = arrow_rect(h).contains(lo(lparam), hi(lparam));
            if combo(h).list != 0 {
                close_drop(h, false);
            } else if is_droplist(h) || on_arrow {
                open_drop(h);
            }
            0
        }
        wm::KEYDOWN => {
            let lb = combo(h).list;
            let key = wparam as u32;
            if lb != 0 {
                list_key(lb, key);
                return 0;
            }
            let n = combo(h).items.len();
            if n == 0 {
                return 0;
            }
            let cur = combo(h).cur;
            let to = match key {
                vk::UP => cur.map_or(0, |c| c.saturating_sub(1)),
                vk::DOWN => cur.map_or(0, |c| (c + 1).min(n - 1)),
                vk::HOME => 0,
                vk::END => n - 1,
                vk::F2 => {
                    open_drop(h);
                    return 0;
                }
                _ => return 0,
            };
            set_cur(h, Some(to), true);
            0
        }
        wm::CHAR => {
            if let Some(c) = char::from_u32(wparam as u32).filter(|c| !c.is_control())
                && is_droplist(h)
            {
                let items = &combo(h).items;
                let start = combo(h).cur.map_or(-1, |c| c as i64);
                let mut b = [0u8; 4];
                if let Some(i) = find(items, start, c.encode_utf8(&mut b), false) {
                    set_cur(h, Some(i), true);
                }
            }
            0
        }
        wm::COMMAND => {
            // From the EDIT child.
            if lparam == combo(h).edit && lparam != 0 {
                match (wparam >> 16) as u32 {
                    EN_CHANGE => controls::notify(h, CBN_EDITCHANGE),
                    EN_UPDATE => controls::notify(h, CBN_EDITUPDATE),
                    _ => {}
                }
            }
            0
        }
        wm::SETTEXT | wm::GETTEXT | wm::GETTEXTLENGTH if combo(h).edit != 0 => {
            user::send(combo(h).edit, msg, wparam, lparam, true)
        }
        wm::SETTEXT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            user::invalidate(h, None, true);
            r
        }
        CB_ADDSTRING | CB_INSERTSTRING => {
            let item = new_item(h, msg, lparam);
            let c = combo(h);
            let at = if msg == CB_ADDSTRING && style(h) & CBS_SORT != 0 && takes_text(msg, style(h))
            {
                sorted_at(&c.items, &item.text)
            } else if msg == CB_INSERTSTRING && (wparam as i32) >= 0 {
                (wparam as usize).min(c.items.len())
            } else {
                c.items.len()
            };
            c.items.insert(at, item);
            if let Some(k) = c.cur.filter(|&k| k >= at) {
                c.cur = Some(k + 1);
            }
            at as i64
        }
        CB_DELETESTRING => {
            let c = combo(h);
            let i = wparam as usize;
            if i >= c.items.len() {
                return CB_ERR;
            }
            c.items.remove(i);
            match c.cur {
                Some(k) if k == i => set_cur(h, None, false),
                Some(k) if k > i => c.cur = Some(k - 1),
                _ => {}
            }
            combo(h).items.len() as i64
        }
        CB_RESETCONTENT => {
            let c = combo(h);
            c.items.clear();
            c.cur = None;
            show_current(h);
            0
        }
        CB_GETCOUNT => combo(h).items.len() as i64,
        CB_GETCURSEL => combo(h).cur.map_or(CB_ERR, |c| c as i64),
        CB_SETCURSEL => {
            let i = wparam as i32;
            if i < 0 || i as usize >= combo(h).items.len() {
                set_cur(h, None, false);
                return CB_ERR;
            }
            set_cur(h, Some(i as usize), false);
            i as i64
        }
        CB_GETLBTEXT => {
            let Some(it) = combo(h).items.get(wparam as usize).cloned() else { return CB_ERR };
            put_text(&it, lparam, h, msg)
        }
        CB_GETLBTEXTLEN => combo(h)
            .items
            .get(wparam as usize)
            .map_or(CB_ERR, |i| i.text.encode_utf16().count() as i64),
        CB_FINDSTRING | CB_FINDSTRINGEXACT | CB_SELECTSTRING => {
            let text = arg_text(h, msg, lparam).unwrap_or_default();
            let found =
                find(&combo(h).items, wparam as i32 as i64, &text, msg == CB_FINDSTRINGEXACT);
            match found {
                Some(i) => {
                    if msg == CB_SELECTSTRING {
                        set_cur(h, Some(i), false);
                    }
                    i as i64
                }
                None => CB_ERR,
            }
        }
        CB_GETITEMDATA => combo(h).items.get(wparam as usize).map_or(CB_ERR, |i| i.data as i64),
        CB_SETITEMDATA => match combo(h).items.get_mut(wparam as usize) {
            Some(i) => {
                i.data = lparam;
                0
            }
            None => CB_ERR,
        },
        CB_SHOWDROPDOWN => {
            if wparam != 0 {
                open_drop(h);
            } else {
                close_drop(h, false);
            }
            1
        }
        CB_GETDROPPEDSTATE => (combo(h).list != 0) as i64,
        CB_GETITEMHEIGHT => {
            if wparam as i32 == -1 {
                field_height(h) as i64
            } else {
                default_item_height(h) as i64
            }
        }
        CB_SETITEMHEIGHT | CB_SETDROPPEDWIDTH | CB_LIMITTEXT => 0,
        CB_GETEDITSEL | CB_SETEDITSEL => {
            let edit = combo(h).edit;
            if edit == 0 {
                return CB_ERR;
            }
            if msg == CB_SETEDITSEL {
                let (a, b) = (lparam as u16 as i16 as i64, (lparam >> 16) as u16 as i16 as i64);
                return user::send(edit, controls::EM_SETSEL, a as u64, b as u64, true);
            }
            user::send(edit, controls::EM_GETSEL, wparam, lparam, true)
        }
        CB_GETDROPPEDCONTROLRECT => {
            if lparam == 0 {
                return 0;
            }
            let (x, y) = user::client_to_screen(h);
            let w = user::window(h).map_or(0, |w| w.rect.w);
            let v = [x, y, x + w, y + field_height(h) + combo(h).drop_height];
            for (k, v) in v.iter().enumerate() {
                // SAFETY: the program's RECT.
                unsafe { ((lparam + k as u64 * 4) as *mut i32).write_unaligned(*v) };
            }
            1
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
