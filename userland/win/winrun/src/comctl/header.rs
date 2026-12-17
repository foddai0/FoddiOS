//! The header control (`SysHeader32`): a row of column titles that can
//! be clicked and resized by dragging their dividers. List views in
//! report view keep one as a child; programs can also make their own.

use super::imagelist::{self, ILD_TRANSPARENT};
use super::{CLR_DEFAULT, CLR_NONE, Global, get32, get64, header, put32, put64};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, BORDER, PRESSED, TEXT, WHITE, begin_paint, client, draw, fill, lo, width_of,
};
use crate::gdi;
use crate::user::{self, wm};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

const HDM_GETITEMCOUNT: u32 = 0x1200;
const HDM_INSERTITEMA: u32 = 0x1201;
const HDM_DELETEITEM: u32 = 0x1202;
const HDM_GETITEMA: u32 = 0x1203;
const HDM_SETITEMA: u32 = 0x1204;
const HDM_LAYOUT: u32 = 0x1205;
const HDM_HITTEST: u32 = 0x1206;
const HDM_GETITEMRECT: u32 = 0x1207;
const HDM_SETIMAGELIST: u32 = 0x1208;
const HDM_GETIMAGELIST: u32 = 0x1209;
const HDM_INSERTITEMW: u32 = 0x120a;
const HDM_GETITEMW: u32 = 0x120b;
const HDM_SETITEMW: u32 = 0x120c;
const HDM_ORDERTOINDEX: u32 = 0x120f;
const HDM_GETORDERARRAY: u32 = 0x1211;
const HDM_SETORDERARRAY: u32 = 0x1212;

pub const HDI_WIDTH: u32 = 0x1;
pub const HDI_TEXT: u32 = 0x2;
pub const HDI_FORMAT: u32 = 0x4;
pub const HDI_LPARAM: u32 = 0x8;
pub const HDI_IMAGE: u32 = 0x20;
pub const HDI_ORDER: u32 = 0x80;

pub const HDF_JUSTIFYMASK: i32 = 0x3;
pub const HDF_RIGHT: i32 = 0x1;
pub const HDF_CENTER: i32 = 0x2;
const HDF_SORTDOWN: i32 = 0x200;
const HDF_SORTUP: i32 = 0x400;
const HDF_IMAGE: i32 = 0x800;

const HDS_BUTTONS: u32 = 0x2;
const HDS_HIDDEN: u32 = 0x8;

const HHT_NOWHERE: u32 = 0x1;
const HHT_ONHEADER: u32 = 0x2;
const HHT_ONDIVIDER: u32 = 0x4;
const HHT_TOLEFT: u32 = 0x800;
const HHT_TORIGHT: u32 = 0x400;

// Notifications, ANSI then Unicode (20 lower).
const HDN_ITEMCHANGING: i32 = -300;
const HDN_ITEMCHANGED: i32 = -301;
const HDN_ITEMCLICK: i32 = -302;
const HDN_DIVIDERDBLCLICK: i32 = -305;
const HDN_BEGINTRACK: i32 = -306;
const HDN_ENDTRACK: i32 = -307;
const HDN_TRACK: i32 = -308;

/// How close to a divider the pointer grabs it.
const GRAB: i32 = 4;

#[derive(Clone, Default)]
pub struct Item {
    pub width: i32,
    pub text: String,
    pub format: i32,
    pub lparam: u64,
    pub image: i32,
    pub order: usize,
}

struct Header {
    items: Vec<Item>,
    images: u64,
    pressed: Option<usize>,
    /// Dragging a divider: item and the pointer's x at the start, with
    /// the width then.
    tracking: Option<(usize, i32, i32)>,
}

static STATE: Global<BTreeMap<u64, Header>> = Global::new(BTreeMap::new());

fn hd(h: u64) -> Option<&'static mut Header> {
    STATE.get().get_mut(&h)
}

/// The header's height for its font.
pub fn height(h: u64) -> i32 {
    super::font_line_height(super::font_of(h)) + 8
}

/// The items in display order, with their rectangles.
pub fn layout(h: u64) -> Vec<(usize, Rect)> {
    let ht = client(h).h;
    let Some(d) = hd(h) else { return Vec::new() };
    let mut order: Vec<usize> = (0..d.items.len()).collect();
    order.sort_by_key(|&i| d.items[i].order);
    let mut x = 0;
    order
        .into_iter()
        .map(|i| {
            let w = d.items[i].width.max(0);
            let r = Rect::new(x, 0, w, ht);
            x += w;
            (i, r)
        })
        .collect()
}

pub fn item_rect(h: u64, i: usize) -> Option<Rect> {
    layout(h).into_iter().find(|(k, _)| *k == i).map(|(_, r)| r)
}

/// The items of a header, for the list view that owns it.
pub fn items(h: u64) -> Vec<Item> {
    hd(h).map(|d| d.items.clone()).unwrap_or_default()
}

/// Which item (and whether its right divider) is at x.
fn hit(h: u64, x: i32) -> (Option<usize>, bool) {
    let l = layout(h);
    for (k, (i, r)) in l.iter().enumerate() {
        if (x - r.right()).abs() <= GRAB && (k + 1 == l.len() || x >= r.right() - GRAB) {
            return (Some(*i), true);
        }
        if x >= r.x && x < r.right() {
            return (Some(*i), false);
        }
    }
    (None, false)
}

/// Sends a header notification with an `HDITEM` holding the width.
fn notify(h: u64, code_a: i32, i: usize, width: Option<i32>, button: i32) -> i64 {
    let parent = super::parent_of(h);
    let uni = controls::unicode(parent);
    let code = if uni { code_a - 20 } else { code_a };
    let mut item = [0u8; 72];
    if let Some(w) = width {
        put32(&mut item, 0, HDI_WIDTH);
        put32(&mut item, 4, w as u32);
    }
    let mut buf = [0u8; 40];
    header(&mut buf, h, super::id_of(h), code);
    put32(&mut buf, 24, i as u32);
    put32(&mut buf, 28, button as u32);
    if width.is_some() {
        put64(&mut buf, 32, item.as_mut_ptr() as u64);
    }
    super::notify_to(parent, &mut buf)
}

/// Reads an `HDITEM` into `it` (the fields its mask names).
///
/// # Safety
/// `p` points at an `HDITEM`.
unsafe fn read_item(p: u64, it: &mut Item, unicode: bool) -> u32 {
    // SAFETY: the caller promises an HDITEM (at least 48 bytes).
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 48) };
    let mask = get32(b, 0);
    if mask & HDI_WIDTH != 0 {
        it.width = get32(b, 4) as i32;
    }
    if mask & HDI_TEXT != 0 {
        let tp = get64(b, 8);
        it.text =
            if tp == 0 || tp == u64::MAX { String::new() } else { user::read_text(tp, unicode) };
    }
    if mask & HDI_FORMAT != 0 {
        it.format = get32(b, 28) as i32;
    }
    if mask & HDI_LPARAM != 0 {
        it.lparam = get64(b, 32);
    }
    if mask & HDI_IMAGE != 0 {
        it.image = get32(b, 40) as i32;
    }
    mask
}

/// Writes the fields an `HDITEM`'s mask asks for.
///
/// # Safety
/// `p` points at an `HDITEM`.
unsafe fn write_item(p: u64, it: &Item, unicode: bool) {
    // SAFETY: the caller promises an HDITEM (at least 48 bytes).
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 48) };
    let mask = get32(b, 0);
    if mask & HDI_WIDTH != 0 {
        put32(b, 4, it.width as u32);
    }
    if mask & HDI_TEXT != 0 {
        let (tp, cap) = (get64(b, 8), get32(b, 24) as usize);
        if tp != 0 && cap > 0 {
            user::write_text(&it.text, tp, cap, unicode);
        }
    }
    if mask & HDI_FORMAT != 0 {
        put32(b, 28, it.format as u32);
    }
    if mask & HDI_LPARAM != 0 {
        put64(b, 32, it.lparam);
    }
    if mask & HDI_IMAGE != 0 {
        put32(b, 40, it.image as u32);
    }
    if mask & HDI_ORDER != 0 {
        put32(b, 44, it.order as u32);
    }
}

fn paint(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    fill(dc, r, WHITE);
    let pressed = hd(h).and_then(|d| d.pressed);
    let images = hd(h).map_or(0, |d| d.images);
    let all = hd(h).map(|d| d.items.clone()).unwrap_or_default();
    for (i, ir) in layout(h) {
        let it = &all[i];
        if pressed == Some(i) {
            fill(dc, ir, PRESSED);
        }
        fill(dc, Rect::new(ir.right() - 1, ir.y + 3, 1, ir.h - 6), BORDER);
        let mut x = ir.x + 6;
        if it.format & HDF_IMAGE != 0 && images != 0 {
            let iy = ir.y + (ir.h - imagelist::get(images).map_or(16, |l| l.h)) / 2;
            imagelist::draw(
                images,
                it.image,
                dc,
                x,
                iy,
                ILD_TRANSPARENT,
                CLR_DEFAULT,
                CLR_NONE,
                false,
            );
            x += imagelist::get(images).map_or(16, |l| l.w) + 4;
        }
        let tw = width_of(dc, &it.text);
        let room = ir.right() - 6 - x;
        let tx = match it.format & HDF_JUSTIFYMASK {
            HDF_RIGHT => ir.right() - 6 - tw,
            HDF_CENTER => x + (room - tw) / 2,
            _ => x,
        };
        let ty = ir.y + (ir.h - controls::line_height(dc)) / 2;
        draw(dc, tx.max(x), ty, &it.text, TEXT);
        if it.format & (HDF_SORTUP | HDF_SORTDOWN) != 0 {
            let cx = ir.x + ir.w / 2;
            for k in 0..3 {
                let y = if it.format & HDF_SORTUP != 0 { 1 + k } else { 3 - k };
                fill(dc, Rect::new(cx - k, y, 2 * k + 1, 1), 0x808080);
            }
        }
    }
    fill(dc, Rect::new(0, r.h - 1, r.w, 1), BORDER);
    gdi::delete(dc);
}

fn mouse_down(h: u64, x: i32, double: bool) {
    let (i, divider) = hit(h, x);
    let Some(i) = i else { return };
    if divider {
        if double {
            notify(h, HDN_DIVIDERDBLCLICK, i, None, 0);
            return;
        }
        let w = hd(h).map_or(0, |d| d.items[i].width);
        if notify(h, HDN_BEGINTRACK, i, Some(w), 0) != 0 {
            return;
        }
        if let Some(d) = hd(h) {
            d.tracking = Some((i, x, w));
        }
    } else if controls::style(h) & HDS_BUTTONS != 0 {
        if let Some(d) = hd(h) {
            d.pressed = Some(i);
        }
        user::invalidate(h, None, false);
    }
    user::set_capture(h);
}

fn mouse_move(h: u64, x: i32) {
    let Some((i, start, w)) = hd(h).and_then(|d| d.tracking) else { return };
    let new = (w + x - start).max(0);
    if notify(h, HDN_TRACK, i, Some(new), 0) != 0 {
        return;
    }
    set_width(h, i, new);
}

/// Changes an item's width, telling the parent before and after.
pub fn set_width(h: u64, i: usize, w: i32) {
    if notify(h, HDN_ITEMCHANGING, i, Some(w), 0) != 0 {
        return;
    }
    if let Some(it) = hd(h).and_then(|d| d.items.get_mut(i)) {
        it.width = w;
    }
    user::invalidate(h, None, false);
    notify(h, HDN_ITEMCHANGED, i, Some(w), 0);
}

fn mouse_up(h: u64, x: i32) {
    if user::capture() == h {
        user::set_capture(0);
    }
    let Some(d) = hd(h) else { return };
    if let Some((i, start, w)) = d.tracking.take() {
        let new = (w + x - start).max(0);
        notify(h, HDN_ENDTRACK, i, Some(new), 0);
        return;
    }
    if let Some(i) = d.pressed.take() {
        user::invalidate(h, None, false);
        if hit(h, x).0 == Some(i) {
            notify(h, HDN_ITEMCLICK, i, None, 0);
        }
    }
}

fn insert(h: u64, at: usize, p: u64, unicode: bool) -> i64 {
    let mut it = Item { width: 100, ..Item::default() };
    // SAFETY: the program passes an HDITEM.
    unsafe { read_item(p, &mut it, unicode) };
    let Some(d) = hd(h) else { return -1 };
    let at = at.min(d.items.len());
    for x in d.items.iter_mut() {
        if x.order >= at {
            x.order += 1;
        }
    }
    it.order = at;
    d.items.insert(at, it);
    user::invalidate(h, None, false);
    at as i64
}

pub extern "win64" fn header_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE
                .get()
                .insert(h, Header { items: Vec::new(), images: 0, pressed: None, tracking: None });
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
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            mouse_down(h, lo(lparam), msg == wm::LBUTTONDBLCLK);
            0
        }
        wm::MOUSEMOVE => {
            mouse_move(h, lo(lparam));
            0
        }
        wm::LBUTTONUP => {
            mouse_up(h, lo(lparam));
            0
        }
        wm::CAPTURECHANGED => {
            if let Some(d) = hd(h) {
                d.pressed = None;
                d.tracking = None;
            }
            0
        }
        HDM_GETITEMCOUNT => hd(h).map_or(0, |d| d.items.len() as i64),
        HDM_INSERTITEMA | HDM_INSERTITEMW => {
            insert(h, wparam as usize, lparam, msg == HDM_INSERTITEMW)
        }
        HDM_DELETEITEM => {
            let Some(d) = hd(h) else { return 0 };
            let i = wparam as usize;
            if i >= d.items.len() {
                return 0;
            }
            let order = d.items.remove(i).order;
            for x in d.items.iter_mut() {
                if x.order > order {
                    x.order -= 1;
                }
            }
            user::invalidate(h, None, false);
            1
        }
        HDM_GETITEMA | HDM_GETITEMW => {
            let Some(it) = hd(h).and_then(|d| d.items.get(wparam as usize)).cloned() else {
                return 0;
            };
            if lparam != 0 {
                // SAFETY: the program passes an HDITEM.
                unsafe { write_item(lparam, &it, msg == HDM_GETITEMW) };
            }
            1
        }
        HDM_SETITEMA | HDM_SETITEMW => {
            let Some(mut it) = hd(h).and_then(|d| d.items.get(wparam as usize)).cloned() else {
                return 0;
            };
            // SAFETY: the program passes an HDITEM.
            let mask = unsafe { read_item(lparam, &mut it, msg == HDM_SETITEMW) };
            let changes_width = mask & HDI_WIDTH != 0;
            if changes_width {
                let w = it.width;
                if let Some(old) = hd(h).and_then(|d| d.items.get_mut(wparam as usize)) {
                    let keep = old.width;
                    *old = Item { width: keep, ..it };
                }
                set_width(h, wparam as usize, w);
            } else if let Some(old) = hd(h).and_then(|d| d.items.get_mut(wparam as usize)) {
                *old = it;
            }
            user::invalidate(h, None, false);
            1
        }
        HDM_LAYOUT => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes an HDLAYOUT: a RECT and a
            // WINDOWPOS to fill.
            let (rp, wp) = unsafe { (*(lparam as *const u64), *((lparam + 8) as *const u64)) };
            if rp == 0 || wp == 0 {
                return 0;
            }
            // SAFETY: as above.
            let r = unsafe { &mut *(rp as *mut [i32; 4]) };
            let ht = if controls::style(h) & HDS_HIDDEN != 0 { 0 } else { height(h) };
            // SAFETY: as above; WINDOWPOS is 40 bytes.
            let pos = unsafe { core::slice::from_raw_parts_mut(wp as *mut u8, 40) };
            put64(pos, 0, h);
            put64(pos, 8, 0);
            put32(pos, 16, r[0] as u32);
            put32(pos, 20, r[1] as u32);
            put32(pos, 24, (r[2] - r[0]) as u32);
            put32(pos, 28, ht as u32);
            put32(pos, 32, 0x0004 | 0x0010); // SWP_NOZORDER | SWP_NOACTIVATE
            r[1] += ht;
            1
        }
        HDM_HITTEST => {
            if lparam == 0 {
                return -1;
            }
            // SAFETY: the program passes an HDHITTESTINFO: point, flags,
            // item.
            let b = unsafe { core::slice::from_raw_parts_mut(lparam as *mut u8, 16) };
            let (x, y) = (get32(b, 0) as i32, get32(b, 4) as i32);
            let width = layout(h).last().map_or(0, |(_, r)| r.right());
            let (i, divider) =
                if (0..client(h).h).contains(&y) { hit(h, x) } else { (None, false) };
            let flags = match i {
                Some(_) if divider => HHT_ONDIVIDER,
                Some(_) => HHT_ONHEADER,
                None if x < 0 => HHT_TOLEFT,
                None if x >= width => HHT_TORIGHT,
                None => HHT_NOWHERE,
            };
            put32(b, 8, flags);
            put32(b, 12, i.map_or(-1, |i| i as i32) as u32);
            i.map_or(-1, |i| i as i64)
        }
        HDM_GETITEMRECT => {
            let Some(r) = item_rect(h, wparam as usize) else { return 0 };
            if lparam != 0 {
                // SAFETY: the program passes a RECT.
                unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            }
            1
        }
        HDM_SETIMAGELIST => {
            let Some(d) = hd(h) else { return 0 };
            core::mem::replace(&mut d.images, lparam) as i64
        }
        HDM_GETIMAGELIST => hd(h).map_or(0, |d| d.images as i64),
        HDM_ORDERTOINDEX => hd(h)
            .and_then(|d| d.items.iter().position(|x| x.order == wparam as usize))
            .map_or(wparam as i64, |i| i as i64),
        HDM_GETORDERARRAY | HDM_SETORDERARRAY => {
            let Some(d) = hd(h) else { return 0 };
            let n = d.items.len();
            if wparam as usize != n || lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes `n` ints.
            let a = unsafe { core::slice::from_raw_parts_mut(lparam as *mut i32, n) };
            if msg == HDM_GETORDERARRAY {
                for (i, it) in d.items.iter().enumerate() {
                    if it.order < n {
                        a[it.order] = i as i32;
                    }
                }
            } else {
                for (order, &i) in a.iter().enumerate() {
                    if let Some(it) = d.items.get_mut(i as usize) {
                        it.order = order;
                    }
                }
                user::invalidate(h, None, false);
            }
            1
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
