//! The tab control (`SysTabControl32`): a row of tabs over a display
//! area. Picking a tab asks the parent with `TCN_SELCHANGING` and tells
//! it with `TCN_SELCHANGE`; the program shows the page itself, placing
//! it with `TCM_ADJUSTRECT`.

use super::imagelist::{self, ILD_TRANSPARENT};
use super::{CLR_DEFAULT, CLR_NONE, Global, get32, get64, header, put32, put64};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, BORDER, DLGC_WANTARROWS, FACE, TEXT, WHITE, begin_paint, client, draw, fill,
    frame, hi, lo, width_of,
};
use crate::gdi;
use crate::user::{self, vk, wm};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

const TCM_GETIMAGELIST: u32 = 0x1302;
const TCM_SETIMAGELIST: u32 = 0x1303;
const TCM_GETITEMCOUNT: u32 = 0x1304;
const TCM_GETITEMA: u32 = 0x1305;
const TCM_SETITEMA: u32 = 0x1306;
const TCM_INSERTITEMA: u32 = 0x1307;
const TCM_DELETEITEM: u32 = 0x1308;
const TCM_DELETEALLITEMS: u32 = 0x1309;
const TCM_GETITEMRECT: u32 = 0x130a;
const TCM_GETCURSEL: u32 = 0x130b;
const TCM_SETCURSEL: u32 = 0x130c;
const TCM_HITTEST: u32 = 0x130d;
const TCM_SETITEMEXTRA: u32 = 0x130e;
const TCM_ADJUSTRECT: u32 = 0x1328;
const TCM_SETITEMSIZE: u32 = 0x1329;
const TCM_SETPADDING: u32 = 0x132b;
const TCM_GETROWCOUNT: u32 = 0x132c;
const TCM_GETCURFOCUS: u32 = 0x132f;
const TCM_SETCURFOCUS: u32 = 0x1330;
const TCM_SETMINTABWIDTH: u32 = 0x1331;
const TCM_GETITEMW: u32 = 0x133c;
const TCM_SETITEMW: u32 = 0x133d;
const TCM_INSERTITEMW: u32 = 0x133e;

const TCIF_TEXT: u32 = 0x1;
const TCIF_IMAGE: u32 = 0x2;
const TCIF_PARAM: u32 = 0x8;
const TCIF_STATE: u32 = 0x10;

const TCS_BOTTOM: u32 = 0x2;
const TCS_FIXEDWIDTH: u32 = 0x400;

const TCHT_NOWHERE: u32 = 0x1;
const TCHT_ONITEM: u32 = 0x6;

const TCN_KEYDOWN: i32 = -550;
const TCN_SELCHANGE: i32 = -551;
const TCN_SELCHANGING: i32 = -552;

#[derive(Clone, Default)]
struct Item {
    text: String,
    image: i32,
    lparam: u64,
    state: u32,
}

struct Tabs {
    items: Vec<Item>,
    current: Option<usize>,
    focus: Option<usize>,
    images: u64,
    size: (i32, i32),
    padding: (i32, i32),
    min_width: i32,
}

static STATE: Global<BTreeMap<u64, Tabs>> = Global::new(BTreeMap::new());

fn tabs(h: u64) -> Option<&'static mut Tabs> {
    STATE.get().get_mut(&h)
}

fn row_height(h: u64) -> i32 {
    let t = tabs(h).map_or((0, 0), |t| t.size);
    if t.1 > 0 { t.1 } else { super::font_line_height(super::font_of(h)) + 8 }
}

/// The tabs' rectangles, in one row.
fn layout(h: u64) -> Vec<Rect> {
    let font = super::font_of(h);
    let rh = row_height(h);
    let bottom = controls::style(h) & TCS_BOTTOM != 0;
    let y = if bottom { client(h).h - rh } else { 0 };
    let Some(t) = tabs(h) else { return Vec::new() };
    let img = imagelist::get(t.images).map_or(0, |l| l.w + 4);
    let fixed = controls::style(h) & TCS_FIXEDWIDTH != 0;
    let mut x = 2;
    t.items
        .iter()
        .map(|it| {
            let natural = super::font_text_width(font, &it.text)
                + 2 * t.padding.0
                + if it.image >= 0 { img } else { 0 };
            let w = if fixed && t.size.0 > 0 { t.size.0 } else { natural.max(t.min_width) };
            let r = Rect::new(x, y, w, rh);
            x += w;
            r
        })
        .collect()
}

/// The display area under (or above) the tabs, in client coordinates.
fn display_area(h: u64, r: Rect) -> Rect {
    let rh = row_height(h);
    if controls::style(h) & TCS_BOTTOM != 0 {
        Rect::new(r.x + 4, r.y + 4, r.w - 8, r.h - rh - 6)
    } else {
        Rect::new(r.x + 4, r.y + rh + 2, r.w - 8, r.h - rh - 6)
    }
}

/// Selects tab `i`, asking the parent first; `notify` false for
/// `TCM_SETCURSEL`, which tells nobody.
fn select(h: u64, i: usize, notify: bool) -> bool {
    let Some(t) = tabs(h) else { return false };
    if i >= t.items.len() || t.current == Some(i) {
        return false;
    }
    if notify {
        let mut buf = [0u8; 24];
        if super::notify_parent(h, TCN_SELCHANGING, &mut buf) != 0 {
            return false;
        }
    }
    if let Some(t) = tabs(h) {
        t.current = Some(i);
        t.focus = Some(i);
    }
    user::invalidate(h, None, false);
    if notify {
        let mut buf = [0u8; 24];
        super::notify_parent(h, TCN_SELCHANGE, &mut buf);
    }
    true
}

fn paint(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let bg = controls::ctl_colour(h, dc, 0x0138, FACE);
    fill(dc, r, bg);
    let area = display_area(h, r);
    let page = Rect::new(area.x - 2, area.y - 2, area.w + 4, area.h + 4);
    fill(dc, page, WHITE);
    frame(dc, page, BORDER);
    let rects = layout(h);
    let Some(t) = tabs(h) else {
        gdi::delete(dc);
        return;
    };
    let (items, current, images, pad) = (t.items.clone(), t.current, t.images, t.padding.0);
    for (i, (it, tr)) in items.iter().zip(rects).enumerate() {
        let selected = current == Some(i);
        let tr = if selected {
            Rect::new(tr.x - 2, tr.y, tr.w + 4, tr.h + 2)
        } else {
            Rect::new(tr.x, tr.y + 2, tr.w, tr.h - 2)
        };
        fill(dc, tr, if selected { WHITE } else { 0xf0f0f0 });
        frame(dc, tr, BORDER);
        if selected {
            fill(dc, Rect::new(tr.x + 1, tr.bottom() - 2, tr.w - 2, 2), WHITE);
            fill(dc, Rect::new(tr.x, tr.y, tr.w, 2), ACCENT);
        }
        let mut x = tr.x + pad;
        if it.image >= 0 && images != 0 {
            let ih = imagelist::get(images).map_or(16, |l| l.h);
            imagelist::draw(
                images,
                it.image,
                dc,
                x,
                tr.y + (tr.h - ih) / 2,
                ILD_TRANSPARENT,
                CLR_DEFAULT,
                CLR_NONE,
                false,
            );
            x += imagelist::get(images).map_or(16, |l| l.w) + 4;
        }
        let ty = tr.y + (tr.h - controls::line_height(dc)) / 2;
        let tw = width_of(dc, &it.text);
        let tx = x.max(tr.x + (tr.w - tw) / 2);
        draw(dc, tx, ty, &it.text, TEXT);
    }
    gdi::delete(dc);
}

/// Reads a `TCITEM` into `it`.
///
/// # Safety
/// `p` points at a `TCITEM` (40 bytes).
unsafe fn read_item(p: u64, it: &mut Item, unicode: bool) {
    // SAFETY: the caller promises a TCITEM.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 40) };
    let mask = get32(b, 0);
    if mask & TCIF_STATE != 0 {
        let m = get32(b, 8);
        it.state = (it.state & !m) | (get32(b, 4) & m);
    }
    if mask & TCIF_TEXT != 0 {
        let tp = get64(b, 16);
        it.text = if tp == 0 { String::new() } else { user::read_text(tp, unicode) };
    }
    if mask & TCIF_IMAGE != 0 {
        it.image = get32(b, 28) as i32;
    }
    if mask & TCIF_PARAM != 0 {
        it.lparam = get64(b, 32);
    }
}

/// Fills the fields a `TCITEM`'s mask asks for.
///
/// # Safety
/// `p` points at a `TCITEM`.
unsafe fn write_item(p: u64, it: &Item, unicode: bool) {
    // SAFETY: the caller promises a TCITEM.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 40) };
    let mask = get32(b, 0);
    if mask & TCIF_STATE != 0 {
        put32(b, 4, it.state & get32(b, 8));
    }
    if mask & TCIF_TEXT != 0 {
        let (tp, cap) = (get64(b, 16), get32(b, 24) as usize);
        if tp != 0 && cap > 0 {
            user::write_text(&it.text, tp, cap, unicode);
        }
    }
    if mask & TCIF_IMAGE != 0 {
        put32(b, 28, it.image as u32);
    }
    if mask & TCIF_PARAM != 0 {
        put64(b, 32, it.lparam);
    }
}

fn hit(h: u64, x: i32, y: i32) -> Option<usize> {
    layout(h).iter().position(|r| r.contains(x, y))
}

pub extern "win64" fn tab_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE.get().insert(
                h,
                Tabs {
                    items: Vec::new(),
                    current: None,
                    focus: None,
                    images: 0,
                    size: (0, 0),
                    padding: (6, 3),
                    min_width: 42,
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::NCDESTROY => {
            STATE.get().remove(&h);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::PAINT => {
            paint(h);
            0
        }
        wm::ERASEBKGND => 1,
        0x0087 => DLGC_WANTARROWS,
        wm::LBUTTONDOWN => {
            if let Some(i) = hit(h, lo(lparam), hi(lparam)) {
                user::set_focus(h);
                select(h, i, true);
            }
            0
        }
        wm::KEYDOWN => {
            let mut buf = [0u8; 32];
            header(&mut buf, h, super::id_of(h), TCN_KEYDOWN);
            buf[24..26].copy_from_slice(&(wparam as u16).to_le_bytes());
            super::notify_to(super::parent_of(h), &mut buf);
            let Some(t) = tabs(h) else { return 0 };
            let (n, cur) = (t.items.len(), t.current.unwrap_or(0));
            let to = match wparam as u32 {
                vk::LEFT if cur > 0 => Some(cur - 1),
                vk::RIGHT if cur + 1 < n => Some(cur + 1),
                vk::HOME if n > 0 => Some(0),
                vk::END if n > 0 => Some(n - 1),
                _ => None,
            };
            if let Some(i) = to {
                select(h, i, true);
            }
            0
        }
        TCM_GETIMAGELIST => tabs(h).map_or(0, |t| t.images as i64),
        TCM_SETIMAGELIST => {
            let Some(t) = tabs(h) else { return 0 };
            let old = core::mem::replace(&mut t.images, lparam);
            user::invalidate(h, None, false);
            old as i64
        }
        TCM_GETITEMCOUNT => tabs(h).map_or(0, |t| t.items.len() as i64),
        TCM_INSERTITEMA | TCM_INSERTITEMW => {
            let mut it = Item { image: -1, ..Item::default() };
            if lparam != 0 {
                // SAFETY: the program passes a TCITEM.
                unsafe { read_item(lparam, &mut it, msg == TCM_INSERTITEMW) };
            }
            let Some(t) = tabs(h) else { return -1 };
            let at = (wparam as usize).min(t.items.len());
            t.items.insert(at, it);
            match t.current {
                None => t.current = Some(0),
                Some(c) if c >= at && t.items.len() > 1 => t.current = Some(c + 1),
                _ => {}
            }
            t.focus = t.current;
            user::invalidate(h, None, false);
            at as i64
        }
        TCM_GETITEMA | TCM_GETITEMW => {
            let Some(it) = tabs(h).and_then(|t| t.items.get(wparam as usize)).cloned() else {
                return 0;
            };
            if lparam != 0 {
                // SAFETY: the program passes a TCITEM.
                unsafe { write_item(lparam, &it, msg == TCM_GETITEMW) };
            }
            1
        }
        TCM_SETITEMA | TCM_SETITEMW => {
            let Some(it) = tabs(h).and_then(|t| t.items.get_mut(wparam as usize)) else { return 0 };
            if lparam != 0 {
                // SAFETY: the program passes a TCITEM.
                unsafe { read_item(lparam, it, msg == TCM_SETITEMW) };
            }
            user::invalidate(h, None, false);
            1
        }
        TCM_DELETEITEM => {
            let Some(t) = tabs(h) else { return 0 };
            let i = wparam as usize;
            if i >= t.items.len() {
                return 0;
            }
            t.items.remove(i);
            t.current = match t.current {
                Some(c) if c == i => None,
                Some(c) if c > i => Some(c - 1),
                c => c,
            };
            user::invalidate(h, None, false);
            1
        }
        TCM_DELETEALLITEMS => {
            if let Some(t) = tabs(h) {
                t.items.clear();
                t.current = None;
            }
            user::invalidate(h, None, false);
            1
        }
        TCM_GETITEMRECT => {
            let Some(r) = layout(h).get(wparam as usize).copied() else { return 0 };
            if lparam != 0 {
                // SAFETY: the program passes a RECT.
                unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            }
            1
        }
        TCM_GETCURSEL => tabs(h).and_then(|t| t.current).map_or(-1, |c| c as i64),
        TCM_SETCURSEL => {
            let old = tabs(h).and_then(|t| t.current).map_or(-1, |c| c as i64);
            if select(h, wparam as usize, false) || old == wparam as i64 { old } else { -1 }
        }
        TCM_GETCURFOCUS => tabs(h).and_then(|t| t.focus).map_or(-1, |c| c as i64),
        TCM_SETCURFOCUS => {
            select(h, wparam as usize, true);
            0
        }
        TCM_HITTEST => {
            if lparam == 0 {
                return -1;
            }
            // SAFETY: the program passes a TCHITTESTINFO: point, flags.
            let b = unsafe { core::slice::from_raw_parts_mut(lparam as *mut u8, 12) };
            let i = hit(h, get32(b, 0) as i32, get32(b, 4) as i32);
            put32(b, 8, if i.is_some() { TCHT_ONITEM } else { TCHT_NOWHERE });
            i.map_or(-1, |i| i as i64)
        }
        TCM_SETITEMEXTRA => 1,
        TCM_ADJUSTRECT => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a RECT.
            let r = unsafe { &mut *(lparam as *mut [i32; 4]) };
            let rh = row_height(h);
            let bottom = controls::style(h) & TCS_BOTTOM != 0;
            let (top_gap, bottom_gap) = if bottom { (4, rh + 2) } else { (rh + 2, 4) };
            if wparam != 0 {
                *r = [r[0] - 4, r[1] - top_gap, r[2] + 4, r[3] + bottom_gap];
            } else {
                *r = [r[0] + 4, r[1] + top_gap, r[2] - 4, r[3] - bottom_gap];
            }
            0
        }
        TCM_SETITEMSIZE => {
            let Some(t) = tabs(h) else { return 0 };
            let old = user::make_lparam(t.size.0, t.size.1) as i64;
            t.size = (lo(lparam), hi(lparam));
            user::invalidate(h, None, false);
            old
        }
        TCM_SETPADDING => {
            if let Some(t) = tabs(h) {
                t.padding = (lo(lparam), hi(lparam));
            }
            0
        }
        TCM_SETMINTABWIDTH => {
            let Some(t) = tabs(h) else { return 0 };
            let w = if (lparam as i32) < 0 { 42 } else { lparam as i32 };
            core::mem::replace(&mut t.min_width, w) as i64
        }
        TCM_GETROWCOUNT => 1,
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
