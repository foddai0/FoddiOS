//! The tree view (`SysTreeView32`): a hierarchy of labelled items with
//! icons, expand buttons, connecting lines and check boxes. Items are
//! opaque handles; the parent hears about selection, expansion,
//! deletion and clicks through `WM_NOTIFY`, and can supply texts,
//! images and child counts on demand (`TVN_GETDISPINFO`).

use super::imagelist::{self, ILD_TRANSPARENT};
use super::{CLR_DEFAULT, CLR_NONE, Global, get32, get64, put32, put64};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, DLGC_WANTARROWS, DLGC_WANTCHARS, GRAY_TEXT, TEXT, WHITE, begin_paint, client,
    draw, fill, frame, hi, lo,
};
use crate::gdi;
use crate::scroll;
use crate::threads;
use crate::user::{self, vk, wm};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_gfx::Rect;

// ---- Messages --------------------------------------------------------------

const TVM_INSERTITEMA: u32 = 0x1100;
const TVM_DELETEITEM: u32 = 0x1101;
const TVM_EXPAND: u32 = 0x1102;
const TVM_GETITEMRECT: u32 = 0x1104;
const TVM_GETCOUNT: u32 = 0x1105;
const TVM_GETINDENT: u32 = 0x1106;
const TVM_SETINDENT: u32 = 0x1107;
const TVM_GETIMAGELIST: u32 = 0x1108;
const TVM_SETIMAGELIST: u32 = 0x1109;
const TVM_GETNEXTITEM: u32 = 0x110a;
const TVM_SELECTITEM: u32 = 0x110b;
const TVM_GETITEMA: u32 = 0x110c;
const TVM_SETITEMA: u32 = 0x110d;
const TVM_EDITLABELA: u32 = 0x110e;
const TVM_GETEDITCONTROL: u32 = 0x110f;
const TVM_GETVISIBLECOUNT: u32 = 0x1110;
const TVM_HITTEST: u32 = 0x1111;
const TVM_SORTCHILDREN: u32 = 0x1113;
const TVM_ENSUREVISIBLE: u32 = 0x1114;
const TVM_SORTCHILDRENCB: u32 = 0x1115;
const TVM_ENDEDITLABELNOW: u32 = 0x1116;
const TVM_GETISEARCHSTRINGA: u32 = 0x1117;
const TVM_SETTOOLTIPS: u32 = 0x1118;
const TVM_GETTOOLTIPS: u32 = 0x1119;
const TVM_SETINSERTMARK: u32 = 0x111a;
const TVM_SETITEMHEIGHT: u32 = 0x111b;
const TVM_GETITEMHEIGHT: u32 = 0x111c;
const TVM_SETBKCOLOR: u32 = 0x111d;
const TVM_SETTEXTCOLOR: u32 = 0x111e;
const TVM_GETBKCOLOR: u32 = 0x111f;
const TVM_GETTEXTCOLOR: u32 = 0x1120;
const TVM_GETITEMSTATE: u32 = 0x1127;
const TVM_SETLINECOLOR: u32 = 0x1128;
const TVM_GETLINECOLOR: u32 = 0x1129;
const TVM_SETEXTENDEDSTYLE: u32 = 0x112c;
const TVM_GETEXTENDEDSTYLE: u32 = 0x112d;
const TVM_INSERTITEMW: u32 = 0x1132;
const TVM_GETITEMW: u32 = 0x113e;
const TVM_SETITEMW: u32 = 0x113f;
const TVM_GETISEARCHSTRINGW: u32 = 0x1140;
const TVM_EDITLABELW: u32 = 0x1141;

// ---- Styles and flags ------------------------------------------------------

const TVS_HASBUTTONS: u32 = 0x1;
const TVS_HASLINES: u32 = 0x2;
const TVS_LINESATROOT: u32 = 0x4;
const TVS_DISABLEDRAGDROP: u32 = 0x10;
const TVS_SHOWSELALWAYS: u32 = 0x20;
const TVS_CHECKBOXES: u32 = 0x100;
const TVS_SINGLEEXPAND: u32 = 0x400;
const TVS_FULLROWSELECT: u32 = 0x1000;
const TVS_NOSCROLL: u32 = 0x2000;

const TVIF_TEXT: u32 = 0x1;
const TVIF_IMAGE: u32 = 0x2;
const TVIF_PARAM: u32 = 0x4;
const TVIF_STATE: u32 = 0x8;
const TVIF_HANDLE: u32 = 0x10;
const TVIF_SELECTEDIMAGE: u32 = 0x20;
const TVIF_CHILDREN: u32 = 0x40;
const TVIF_INTEGRAL: u32 = 0x80;
const TVIF_DI_SETITEM: u32 = 0x1000;

const TVIS_SELECTED: u32 = 0x2;
const TVIS_DROPHILITED: u32 = 0x8;
const TVIS_EXPANDED: u32 = 0x20;
const TVIS_EXPANDEDONCE: u32 = 0x40;
const TVIS_STATEIMAGEMASK: u32 = 0xf000;

pub const TVI_ROOT: u64 = (-0x10000i64) as u64;
const TVI_FIRST: u64 = (-0xffffi64) as u64;
const TVI_LAST: u64 = (-0xfffei64) as u64;
const TVI_SORT: u64 = (-0xfffdi64) as u64;

const TVGN_ROOT: u32 = 0x0;
const TVGN_NEXT: u32 = 0x1;
const TVGN_PREVIOUS: u32 = 0x2;
const TVGN_PARENT: u32 = 0x3;
const TVGN_CHILD: u32 = 0x4;
const TVGN_FIRSTVISIBLE: u32 = 0x5;
const TVGN_NEXTVISIBLE: u32 = 0x6;
const TVGN_PREVIOUSVISIBLE: u32 = 0x7;
const TVGN_DROPHILITE: u32 = 0x8;
const TVGN_CARET: u32 = 0x9;
const TVGN_LASTVISIBLE: u32 = 0xa;

const TVE_COLLAPSE: u32 = 0x1;
const TVE_EXPAND: u32 = 0x2;
const TVE_TOGGLE: u32 = 0x3;
const TVE_COLLAPSERESET: u32 = 0x8000;

const TVSIL_NORMAL: usize = 0;
const TVSIL_STATE: usize = 2;

const TVHT_NOWHERE: u32 = 0x1;
const TVHT_ONITEMICON: u32 = 0x2;
const TVHT_ONITEMLABEL: u32 = 0x4;
const TVHT_ONITEMINDENT: u32 = 0x8;
const TVHT_ONITEMBUTTON: u32 = 0x10;
const TVHT_ONITEMRIGHT: u32 = 0x20;
const TVHT_ONITEMSTATEICON: u32 = 0x40;
const TVHT_ABOVE: u32 = 0x100;
const TVHT_BELOW: u32 = 0x200;
const TVHT_TORIGHT: u32 = 0x400;
const TVHT_TOLEFT: u32 = 0x800;

const TVC_UNKNOWN: u32 = 0x0;
const TVC_BYMOUSE: u32 = 0x1;
const TVC_BYKEYBOARD: u32 = 0x2;

const LPSTR_TEXTCALLBACK: u64 = u64::MAX;
const I_IMAGECALLBACK: i32 = -1;
const I_CHILDRENCALLBACK: i32 = -1;

// ---- Notifications ---------------------------------------------------------

const NM_CLICK: i32 = -2;
const NM_DBLCLK: i32 = -3;
const NM_RETURN: i32 = -4;
const NM_RCLICK: i32 = -5;
const NM_SETFOCUS: i32 = -7;
const NM_KILLFOCUS: i32 = -8;
const NM_CUSTOMDRAW: i32 = -12;

// ANSI codes; the Unicode ones are 49 lower.
const TVN_SELCHANGING: i32 = -401;
const TVN_SELCHANGED: i32 = -402;
const TVN_GETDISPINFO: i32 = -403;
const TVN_ITEMEXPANDING: i32 = -405;
const TVN_ITEMEXPANDED: i32 = -406;
const TVN_BEGINDRAG: i32 = -407;
const TVN_BEGINRDRAG: i32 = -408;
const TVN_DELETEITEM: i32 = -409;
const TVN_KEYDOWN: i32 = -412;
const TVN_SINGLEEXPAND: i32 = -415;
const UNICODE_SHIFT: i32 = 49;

const CDDS_PREPAINT: u32 = 0x1;
const CDDS_POSTPAINT: u32 = 0x2;
const CDDS_ITEM: u32 = 0x10000;
const CDRF_SKIPDEFAULT: i64 = 0x4;
const CDRF_NOTIFYPOSTPAINT: i64 = 0x10;
const CDRF_NOTIFYITEMDRAW: i64 = 0x20;
const CDIS_SELECTED: u32 = 0x1;
const CDIS_FOCUS: u32 = 0x10;

const SEL_INACTIVE: u32 = 0xd9d9d9;
const LINE: u32 = 0xa0a0a0;
const DRAG: i32 = 4;
const SEARCH_MS: u64 = 1000;
const TEXT_MAX: usize = 260;
/// Item handles: small, even, never mistaken for the `TVI_*` values.
const HANDLE_BASE: u64 = 0x7452_0000;

// ---- State -----------------------------------------------------------------

#[derive(Clone, Default)]
struct Node {
    parent: u64,
    children: Vec<u64>,
    /// `None`: the parent supplies the text.
    text: Option<String>,
    image: i32,
    selected_image: i32,
    /// `cChildren`: 0, 1, or `I_CHILDRENCALLBACK`; `None` until set.
    has_children: Option<i32>,
    lparam: u64,
    state: u32,
    integral: i32,
}

struct Press {
    item: u64,
    x: i32,
    y: i32,
    dragged: bool,
    right: bool,
}

struct Tree {
    nodes: BTreeMap<u64, Node>,
    roots: Vec<u64>,
    next: u64,
    selected: u64,
    drop: u64,
    /// The first visible row.
    top: usize,
    indent: i32,
    item_height: i32,
    images: [u64; 3],
    bk: u32,
    text: u32,
    line: u32,
    ex: u32,
    press: Option<Press>,
    search: String,
    search_at: u64,
}

static STATE: Global<BTreeMap<u64, Tree>> = Global::new(BTreeMap::new());

fn tv(h: u64) -> Option<&'static mut Tree> {
    STATE.get().get_mut(&h)
}

fn node(h: u64, item: u64) -> Option<&'static mut Node> {
    tv(h)?.nodes.get_mut(&item)
}

fn exists(h: u64, item: u64) -> bool {
    node(h, item).is_some()
}

fn style(h: u64) -> u32 {
    controls::style(h)
}

fn siblings(h: u64, parent: u64) -> Vec<u64> {
    let Some(t) = tv(h) else { return Vec::new() };
    if parent == 0 {
        t.roots.clone()
    } else {
        t.nodes.get(&parent).map(|n| n.children.clone()).unwrap_or_default()
    }
}

fn parent_of(h: u64, item: u64) -> u64 {
    node(h, item).map_or(0, |n| n.parent)
}

fn expanded(h: u64, item: u64) -> bool {
    node(h, item).is_some_and(|n| n.state & TVIS_EXPANDED != 0)
}

/// Whether `item` shows an expand button.
fn has_children(h: u64, item: u64) -> bool {
    let Some(n) = node(h, item) else { return false };
    match n.has_children {
        Some(I_CHILDRENCALLBACK) => dispinfo(h, item, TVIF_CHILDREN).2 != 0,
        Some(c) => c != 0,
        None => !n.children.is_empty(),
    }
}

/// The visible items, top to bottom, with their levels.
fn visible(h: u64) -> Vec<(u64, i32)> {
    let mut out = Vec::new();
    let mut stack: Vec<(u64, i32)> = siblings(h, 0).into_iter().rev().map(|i| (i, 0)).collect();
    while let Some((i, l)) = stack.pop() {
        out.push((i, l));
        if expanded(h, i) {
            for c in siblings(h, i).into_iter().rev() {
                stack.push((c, l + 1));
            }
        }
    }
    out
}

// ---- Notifications ---------------------------------------------------------

fn code(h: u64, a: i32) -> i32 {
    if controls::unicode(super::parent_of(h)) { a - UNICODE_SHIFT } else { a }
}

/// Writes a `TVITEM` describing `item` (handle, state, lParam) at `at`.
fn put_item(h: u64, b: &mut [u8], at: usize, item: u64) {
    if item == 0 {
        return;
    }
    let (state, lparam) = node(h, item).map_or((0, 0), |n| (n.state, n.lparam));
    put32(b, at, TVIF_HANDLE | TVIF_STATE | TVIF_PARAM);
    put64(b, at + 8, item);
    put32(b, at + 16, state);
    put32(b, at + 20, u32::MAX);
    put64(b, at + 48, lparam);
}

/// Sends an `NMTREEVIEW` notification.
fn notify_tv(h: u64, code_a: i32, action: u32, old: u64, new: u64, pt: (i32, i32)) -> i64 {
    let mut b = [0u8; 152];
    put32(&mut b, 24, action);
    put_item(h, &mut b, 32, old);
    put_item(h, &mut b, 88, new);
    put32(&mut b, 144, pt.0 as u32);
    put32(&mut b, 148, pt.1 as u32);
    super::notify_parent(h, code(h, code_a), &mut b)
}

fn notify_plain(h: u64, c: i32) -> i64 {
    let mut b = [0u8; 24];
    super::notify_parent(h, c, &mut b)
}

/// Asks the parent for an item's text, images or child count.
fn dispinfo(h: u64, item: u64, mask: u32) -> (String, (i32, i32), i32) {
    let parent = super::parent_of(h);
    let uni = controls::unicode(parent);
    let mut b = vec![0u8; 88 + TEXT_MAX * 2];
    let text_at = b.as_ptr() as u64 + 88;
    let (state, lparam) = node(h, item).map_or((0, 0), |n| (n.state, n.lparam));
    put32(&mut b, 24, mask);
    put64(&mut b, 32, item);
    put32(&mut b, 40, state);
    put32(&mut b, 44, u32::MAX);
    put64(&mut b, 48, text_at);
    put32(&mut b, 56, TEXT_MAX as u32);
    put64(&mut b, 72, lparam);
    super::notify_parent(
        h,
        if uni { TVN_GETDISPINFO - UNICODE_SHIFT } else { TVN_GETDISPINFO },
        &mut b,
    );
    let back = get32(&b, 24);
    let p = get64(&b, 48);
    let text = if mask & TVIF_TEXT == 0 || p == 0 || p == LPSTR_TEXTCALLBACK {
        String::new()
    } else {
        user::read_text(p, uni)
    };
    let images = (get32(&b, 60) as i32, get32(&b, 64) as i32);
    let children = get32(&b, 68) as i32;
    if back & TVIF_DI_SETITEM != 0
        && let Some(n) = node(h, item)
    {
        if mask & TVIF_TEXT != 0 {
            n.text = Some(text.clone());
        }
        if mask & TVIF_IMAGE != 0 {
            n.image = images.0;
        }
        if mask & TVIF_SELECTEDIMAGE != 0 {
            n.selected_image = images.1;
        }
        if mask & TVIF_CHILDREN != 0 {
            n.has_children = Some(children);
        }
    }
    (text, images, children)
}

fn text_of(h: u64, item: u64) -> String {
    match node(h, item).map(|n| n.text.clone()) {
        Some(Some(t)) => t,
        Some(None) => dispinfo(h, item, TVIF_TEXT).0,
        None => String::new(),
    }
}

fn image_of(h: u64, item: u64) -> i32 {
    let Some(n) = node(h, item) else { return -1 };
    let selected = n.state & TVIS_SELECTED != 0;
    let image = if selected { n.selected_image } else { n.image };
    if image != I_IMAGECALLBACK {
        return image;
    }
    let (_, (i, s), _) = dispinfo(h, item, if selected { TVIF_SELECTEDIMAGE } else { TVIF_IMAGE });
    if selected { s } else { i }
}

// ---- Geometry --------------------------------------------------------------

fn image_size(h: u64, which: usize) -> Option<(i32, i32)> {
    let l = tv(h)?.images[which];
    imagelist::get(l).map(|l| (l.w, l.h))
}

fn row_height(h: u64) -> i32 {
    if let Some(r) = tv(h).map(|t| t.item_height).filter(|r| *r > 0) {
        return r;
    }
    let mut r = super::font_line_height(super::font_of(h)) + 4;
    if let Some((_, ih)) = image_size(h, TVSIL_NORMAL) {
        r = r.max(ih + 2);
    }
    if style(h) & TVS_CHECKBOXES != 0 {
        r = r.max(18);
    }
    r
}

fn indent(h: u64) -> i32 {
    tv(h).map_or(19, |t| t.indent)
}

fn page(h: u64) -> usize {
    (client(h).h / row_height(h).max(1)).max(1) as usize
}

/// Where the parts of a row's item start: the button slot, the check
/// box, the icon and the label.
struct RowParts {
    button: Option<Rect>,
    check: Option<Rect>,
    icon: Option<Rect>,
    label: Rect,
}

fn row_of(h: u64, item: u64) -> Option<usize> {
    visible(h).iter().position(|(i, _)| *i == item)
}

fn row_rect(h: u64, row: usize) -> Rect {
    let top = tv(h).map_or(0, |t| t.top) as i32;
    let rh = row_height(h);
    Rect::new(0, (row as i32 - top) * rh, client(h).w, rh)
}

fn parts(h: u64, item: u64, row: usize, lvl: i32) -> RowParts {
    let r = row_rect(h, row);
    let ind = indent(h);
    let st = style(h);
    let root_slot = st & TVS_LINESATROOT != 0 && st & (TVS_HASLINES | TVS_HASBUTTONS) != 0;
    let mut x = 2 + lvl * ind + if root_slot { ind } else { 0 };
    let button = if st & TVS_HASBUTTONS != 0 && (lvl > 0 || root_slot) && has_children(h, item) {
        let cx = x - ind / 2;
        Some(Rect::new(cx - 5, r.y + r.h / 2 - 5, 9, 9))
    } else {
        None
    };
    let mut check = None;
    let state_w = image_size(h, TVSIL_STATE).map(|s| s.0);
    if st & TVS_CHECKBOXES != 0 || state_w.is_some() {
        let w = state_w.unwrap_or(16);
        check = Some(Rect::new(x, r.y + (r.h - 16) / 2, w, 16));
        x += w;
    }
    let mut icon = None;
    if let Some((iw, ih)) = image_size(h, TVSIL_NORMAL) {
        icon = Some(Rect::new(x, r.y + (r.h - ih) / 2, iw, ih));
        x += iw + 3;
    }
    let tw = super::font_text_width(super::font_of(h), &text_of(h, item)) + 6;
    RowParts { button, check, icon, label: Rect::new(x, r.y, tw, r.h) }
}

fn hit(h: u64, x: i32, y: i32) -> (u64, u32) {
    let c = client(h);
    if y < 0 {
        return (0, TVHT_ABOVE);
    }
    if y >= c.h {
        return (0, TVHT_BELOW);
    }
    if x < 0 {
        return (0, TVHT_TOLEFT);
    }
    if x >= c.w {
        return (0, TVHT_TORIGHT);
    }
    let top = tv(h).map_or(0, |t| t.top);
    let row = top + (y / row_height(h).max(1)) as usize;
    let v = visible(h);
    let Some(&(item, lvl)) = v.get(row) else { return (0, TVHT_NOWHERE) };
    let p = parts(h, item, row, lvl);
    if p.button.is_some_and(|b| x >= b.x - 3 && x < b.right() + 3) {
        return (item, TVHT_ONITEMBUTTON);
    }
    if p.check.is_some_and(|b| x >= b.x && x < b.right()) {
        return (item, TVHT_ONITEMSTATEICON);
    }
    if p.icon.is_some_and(|b| x >= b.x && x < b.right()) {
        return (item, TVHT_ONITEMICON);
    }
    if x >= p.label.x && x < p.label.right() {
        return (item, TVHT_ONITEMLABEL);
    }
    if x >= p.label.right() {
        return (item, TVHT_ONITEMRIGHT);
    }
    (item, TVHT_ONITEMINDENT)
}

// ---- Scrolling ---------------------------------------------------------------

fn update_scroll(h: u64) {
    if style(h) & TVS_NOSCROLL != 0 {
        return;
    }
    let total = visible(h).len() as i32;
    let top = tv(h).map_or(0, |t| t.top) as i32;
    let mask = scroll::SIF_RANGE | scroll::SIF_PAGE | scroll::SIF_POS;
    scroll::set(
        h,
        scroll::SB_VERT,
        mask,
        scroll::Values { min: 0, max: total - 1, page: page(h) as u32, pos: top },
        true,
    );
}

fn scroll_to(h: u64, to: i64) {
    let last = visible(h).len().saturating_sub(page(h)) as i64;
    let to = to.clamp(0, last.max(0)) as usize;
    let Some(t) = tv(h) else { return };
    if t.top != to {
        t.top = to;
        user::invalidate(h, None, true);
    }
    update_scroll(h);
}

fn refresh(h: u64) {
    let last = visible(h).len().saturating_sub(page(h));
    if let Some(t) = tv(h)
        && t.top > last
    {
        t.top = last;
    }
    update_scroll(h);
    user::invalidate(h, None, true);
}

/// Expands the ancestors of `item` and scrolls it into view.
fn ensure_visible(h: u64, item: u64) -> bool {
    let mut p = parent_of(h, item);
    let mut changed = false;
    while p != 0 {
        if !expanded(h, p) {
            expand(h, p, TVE_EXPAND, TVC_UNKNOWN, true);
            changed = true;
        }
        p = parent_of(h, p);
    }
    let Some(row) = row_of(h, item) else { return changed };
    let top = tv(h).map_or(0, |t| t.top);
    let pg = page(h);
    if row < top {
        scroll_to(h, row as i64);
    } else if row >= top + pg {
        scroll_to(h, (row + 1 - pg) as i64);
    }
    changed
}

// ---- Selection and expansion -------------------------------------------------

/// Moves the selection to `item` (0: none), asking the parent first.
fn select(h: u64, item: u64, action: u32) -> bool {
    let old = tv(h).map_or(0, |t| t.selected);
    if old == item {
        return true;
    }
    if notify_tv(h, TVN_SELCHANGING, action, old, item, (0, 0)) != 0 {
        return false;
    }
    if let Some(n) = node(h, old) {
        n.state &= !TVIS_SELECTED;
    }
    if let Some(n) = node(h, item) {
        n.state |= TVIS_SELECTED;
    }
    if let Some(t) = tv(h) {
        t.selected = item;
    }
    if item != 0 {
        ensure_visible(h, item);
    }
    user::invalidate(h, None, true);
    notify_tv(h, TVN_SELCHANGED, action, old, item, (0, 0));
    if style(h) & TVS_SINGLEEXPAND != 0 && action != TVC_UNKNOWN && item != 0 {
        single_expand(h, old, item);
    }
    true
}

/// `TVS_SINGLEEXPAND`: the newly selected item opens, the old one closes
/// unless it holds the new one.
fn single_expand(h: u64, old: u64, new: u64) {
    if notify_tv(h, TVN_SINGLEEXPAND, TVC_UNKNOWN, old, new, (0, 0)) != 0 {
        return;
    }
    let mut a = new;
    let mut holds = false;
    while a != 0 {
        if a == old {
            holds = true;
        }
        a = parent_of(h, a);
    }
    if old != 0 && !holds && exists(h, old) {
        expand(h, old, TVE_COLLAPSE, TVC_UNKNOWN, false);
    }
    expand(h, new, TVE_EXPAND, TVC_UNKNOWN, false);
}

/// Expands, collapses or toggles `item`; `by_message` follows
/// `TVM_EXPAND`, which notifies only before the first expansion.
fn expand(h: u64, item: u64, how: u32, action: u32, by_message: bool) -> bool {
    let Some(n) = node(h, item) else { return false };
    let is_open = n.state & TVIS_EXPANDED != 0;
    let once = n.state & TVIS_EXPANDEDONCE != 0;
    let open = match how & 3 {
        TVE_EXPAND => true,
        TVE_COLLAPSE => false,
        TVE_TOGGLE => !is_open,
        _ => return false,
    };
    if open == is_open && how & TVE_COLLAPSERESET == 0 {
        return false;
    }
    if open && !has_children(h, item) && siblings(h, item).is_empty() {
        return false;
    }
    let action_code = if open { TVE_EXPAND } else { TVE_COLLAPSE };
    let notify = !by_message || !once;
    if notify && notify_tv(h, TVN_ITEMEXPANDING, action_code, 0, item, (0, 0)) != 0 {
        return false;
    }
    if let Some(n) = node(h, item) {
        if open {
            n.state |= TVIS_EXPANDED | TVIS_EXPANDEDONCE;
        } else {
            n.state &= !TVIS_EXPANDED;
        }
    }
    if !open && how & TVE_COLLAPSERESET != 0 {
        for c in siblings(h, item) {
            delete(h, c);
        }
        if let Some(n) = node(h, item) {
            n.state &= !TVIS_EXPANDEDONCE;
        }
    }
    // A collapse that hides the selection selects the collapsed item.
    let sel = tv(h).map_or(0, |t| t.selected);
    if !open && sel != 0 && sel != item {
        let mut a = parent_of(h, sel);
        while a != 0 && a != item {
            a = parent_of(h, a);
        }
        if a == item {
            select(h, item, action);
        }
    }
    if notify {
        notify_tv(h, TVN_ITEMEXPANDED, action_code, 0, item, (0, 0));
    }
    refresh(h);
    true
}

fn toggle_check(h: u64, item: u64) {
    let Some(n) = node(h, item) else { return };
    let s = n.state & TVIS_STATEIMAGEMASK;
    n.state = (n.state & !TVIS_STATEIMAGEMASK) | if s == 0x2000 { 0x1000 } else { 0x2000 };
    user::invalidate(h, None, true);
}

// ---- Items -------------------------------------------------------------------

fn new_handle(h: u64) -> u64 {
    let Some(t) = tv(h) else { return 0 };
    t.next += 1;
    HANDLE_BASE + t.next * 8
}

fn read_text_arg(p: u64, unicode: bool) -> Option<String> {
    if p == LPSTR_TEXTCALLBACK {
        None
    } else if p == 0 {
        Some(String::new())
    } else {
        Some(user::read_text(p, unicode))
    }
}

/// Applies the fields of the `TVITEM` at `p` to `n`.
///
/// # Safety
/// `p` points at a `TVITEM`, or a `TVITEMEX` when the mask has
/// `TVIF_INTEGRAL`.
unsafe fn apply(n: &mut Node, p: u64, unicode: bool) {
    // SAFETY: the caller promises a TVITEM (56 bytes), or a TVITEMEX
    // (60 or more) for TVIF_INTEGRAL.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 56) };
    let mask = get32(b, 0);
    if mask & TVIF_TEXT != 0 {
        n.text = read_text_arg(get64(b, 24), unicode);
    }
    if mask & TVIF_IMAGE != 0 {
        n.image = get32(b, 36) as i32;
    }
    if mask & TVIF_SELECTEDIMAGE != 0 {
        n.selected_image = get32(b, 40) as i32;
    }
    if mask & TVIF_CHILDREN != 0 {
        n.has_children = Some(get32(b, 44) as i32);
    }
    if mask & TVIF_PARAM != 0 {
        n.lparam = get64(b, 48);
    }
    if mask & TVIF_STATE != 0 {
        let (state, state_mask) = (get32(b, 16), get32(b, 20));
        // The selection goes through TVM_SELECTITEM.
        let keep = TVIS_SELECTED;
        n.state = (n.state & !(state_mask & !keep)) | (state & state_mask & !keep);
    }
    if mask & TVIF_INTEGRAL != 0 {
        // SAFETY: as above; TVITEMEX has iIntegral at 56.
        n.integral = unsafe { *((p + 56) as *const i32) };
    }
}

fn insert(h: u64, p: u64, unicode: bool) -> u64 {
    if p == 0 {
        return 0;
    }
    // SAFETY: the program passes a TVINSERTSTRUCT.
    let (parent, after) = unsafe { (*(p as *const u64), *((p + 8) as *const u64)) };
    let parent = if parent == TVI_ROOT { 0 } else { parent };
    if parent != 0 && !exists(h, parent) {
        return 0;
    }
    let mut n = Node { parent, image: 0, selected_image: 0, ..Node::default() };
    // SAFETY: the item follows the two handles.
    unsafe { apply(&mut n, p + 16, unicode) };
    if style(h) & TVS_CHECKBOXES != 0 && n.state & TVIS_STATEIMAGEMASK == 0 {
        n.state |= 0x1000;
    }
    let list = siblings(h, parent);
    let at = match after {
        TVI_FIRST => 0,
        TVI_LAST | 0 => list.len(),
        TVI_SORT => {
            let key = n.text.clone().unwrap_or_default().to_lowercase();
            list.iter().position(|&s| text_of(h, s).to_lowercase() > key).unwrap_or(list.len())
        }
        a => list.iter().position(|&s| s == a).map_or(list.len(), |k| k + 1),
    };
    let handle = new_handle(h);
    let Some(t) = tv(h) else { return 0 };
    t.nodes.insert(handle, n);
    if parent == 0 {
        t.roots.insert(at, handle);
    } else if let Some(pn) = t.nodes.get_mut(&parent) {
        pn.children.insert(at, handle);
    }
    refresh(h);
    handle
}

/// Deletes `item` and its descendants, telling the parent about each.
fn delete(h: u64, item: u64) {
    for c in siblings(h, item) {
        delete(h, c);
    }
    if !exists(h, item) {
        return;
    }
    notify_tv(h, TVN_DELETEITEM, TVC_UNKNOWN, item, 0, (0, 0));
    let parent = parent_of(h, item);
    let sel = tv(h).map_or(0, |t| t.selected);
    if sel == item {
        // The next sibling, the previous one or the parent takes over.
        let list = siblings(h, parent);
        let k = list.iter().position(|&s| s == item).unwrap_or(0);
        let next = list
            .get(k + 1)
            .or(if k > 0 { list.get(k - 1) } else { None })
            .copied()
            .unwrap_or(parent);
        if let Some(t) = tv(h) {
            t.selected = 0;
        }
        if next != 0 {
            select(h, next, TVC_UNKNOWN);
        }
    }
    let Some(t) = tv(h) else { return };
    t.nodes.remove(&item);
    if t.drop == item {
        t.drop = 0;
    }
    if t.selected == item {
        t.selected = 0;
    }
    if parent == 0 {
        t.roots.retain(|&s| s != item);
    } else if let Some(pn) = t.nodes.get_mut(&parent) {
        pn.children.retain(|&s| s != item);
    }
}

fn delete_all(h: u64) {
    if let Some(t) = tv(h) {
        // Deleting everything moves the selection nowhere.
        if let Some(n) = t.nodes.get_mut(&t.selected) {
            n.state &= !TVIS_SELECTED;
        }
        t.selected = 0;
    }
    for r in siblings(h, 0) {
        delete(h, r);
    }
    if let Some(t) = tv(h) {
        t.top = 0;
    }
    refresh(h);
}

fn get_item(h: u64, p: u64, unicode: bool) -> i64 {
    if p == 0 {
        return 0;
    }
    // SAFETY: the program passes a TVITEM.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 56) };
    let item = get64(b, 8);
    let Some(n) = node(h, item).cloned() else { return 0 };
    let mask = get32(b, 0);
    if mask & TVIF_TEXT != 0 {
        let (tp, cap) = (get64(b, 24), get32(b, 32) as usize);
        if n.text.is_none() && tp == 0 {
            put64(b, 24, LPSTR_TEXTCALLBACK);
        } else {
            user::write_text(&text_of(h, item), tp, cap, unicode);
        }
    }
    if mask & TVIF_IMAGE != 0 {
        put32(b, 36, n.image as u32);
    }
    if mask & TVIF_SELECTEDIMAGE != 0 {
        put32(b, 40, n.selected_image as u32);
    }
    if mask & TVIF_CHILDREN != 0 {
        let c = match n.has_children {
            Some(c) => c,
            None => (!n.children.is_empty()) as i32,
        };
        put32(b, 44, c as u32);
    }
    if mask & TVIF_PARAM != 0 {
        put64(b, 48, n.lparam);
    }
    if mask & TVIF_STATE != 0 {
        put32(b, 16, n.state & get32(b, 20));
    }
    if mask & TVIF_INTEGRAL != 0 {
        // SAFETY: TVIF_INTEGRAL means a TVITEMEX.
        unsafe { *((p + 56) as *mut i32) = n.integral.max(1) };
    }
    1
}

fn set_item(h: u64, p: u64, unicode: bool) -> i64 {
    if p == 0 {
        return 0;
    }
    // SAFETY: the program passes a TVITEM.
    let item = unsafe { *((p + 8) as *const u64) };
    let Some(n) = node(h, item) else { return 0 };
    let was = n.state;
    // SAFETY: as above.
    unsafe { apply(n, p, unicode) };
    let now = n.state;
    if (was ^ now) & TVIS_EXPANDED != 0 {
        refresh(h);
    }
    if (was ^ now) & TVIS_DROPHILITED != 0
        && let Some(t) = tv(h)
    {
        t.drop = if now & TVIS_DROPHILITED != 0 { item } else { 0 };
    }
    user::invalidate(h, None, true);
    1
}

fn next_item(h: u64, how: u32, item: u64) -> u64 {
    let v = || visible(h);
    match how {
        TVGN_ROOT => siblings(h, 0).first().copied().unwrap_or(0),
        TVGN_NEXT | TVGN_PREVIOUS => {
            if !exists(h, item) {
                return 0;
            }
            let list = siblings(h, parent_of(h, item));
            let k = list.iter().position(|&s| s == item).unwrap_or(0);
            if how == TVGN_NEXT {
                list.get(k + 1).copied().unwrap_or(0)
            } else if k > 0 {
                list[k - 1]
            } else {
                0
            }
        }
        TVGN_PARENT => parent_of(h, item),
        TVGN_CHILD => {
            let p = if item == TVI_ROOT { 0 } else { item };
            if p != 0 && !exists(h, p) {
                return 0;
            }
            siblings(h, p).first().copied().unwrap_or(0)
        }
        TVGN_FIRSTVISIBLE => {
            let top = tv(h).map_or(0, |t| t.top);
            v().get(top).map_or(0, |x| x.0)
        }
        TVGN_NEXTVISIBLE | TVGN_PREVIOUSVISIBLE => {
            let list = v();
            let Some(k) = list.iter().position(|x| x.0 == item) else { return 0 };
            if how == TVGN_NEXTVISIBLE {
                list.get(k + 1).map_or(0, |x| x.0)
            } else if k > 0 {
                list[k - 1].0
            } else {
                0
            }
        }
        TVGN_LASTVISIBLE => v().last().map_or(0, |x| x.0),
        TVGN_DROPHILITE => tv(h).map_or(0, |t| t.drop),
        TVGN_CARET => tv(h).map_or(0, |t| t.selected),
        _ => 0,
    }
}

type Compare = extern "win64" fn(u64, u64, u64) -> i32;

/// A stable merge sort that copes with an inconsistent comparison.
fn merge_sort(keys: &mut Vec<u64>, less_eq: &mut dyn FnMut(u64, u64) -> bool) {
    let n = keys.len();
    let mut width = 1;
    let mut buf = keys.clone();
    while width < n {
        let mut out = 0;
        let mut start = 0;
        while start < n {
            let mid = (start + width).min(n);
            let end = (start + 2 * width).min(n);
            let (mut a, mut b) = (start, mid);
            while a < mid || b < end {
                let take_a = b >= end || (a < mid && less_eq(keys[a], keys[b]));
                buf[out] = if take_a { keys[a] } else { keys[b] };
                if take_a {
                    a += 1;
                } else {
                    b += 1;
                }
                out += 1;
            }
            start = end;
        }
        core::mem::swap(keys, &mut buf);
        width *= 2;
    }
}

/// Sorts the children of `parent` by text, or with the program's
/// comparison of their `lParam`s.
fn sort_children(h: u64, parent: u64, recurse: bool, cb: Option<(u64, u64)>) -> bool {
    let parent = if parent == TVI_ROOT { 0 } else { parent };
    if parent != 0 && !exists(h, parent) {
        return false;
    }
    let mut list = siblings(h, parent);
    match cb {
        Some((f, data)) => {
            // SAFETY: the program passes a PFNTVCOMPARE.
            let cmp: Compare = unsafe { core::mem::transmute(f) };
            let params: BTreeMap<u64, u64> =
                list.iter().map(|&i| (i, node(h, i).map_or(0, |n| n.lparam))).collect();
            merge_sort(&mut list, &mut |a, b| {
                let (x, y) = (params[&a], params[&b]);
                threads::call_out(|| cmp(x, y, data)) <= 0
            });
        }
        None => {
            let texts: BTreeMap<u64, String> =
                list.iter().map(|&i| (i, text_of(h, i).to_lowercase())).collect();
            merge_sort(&mut list, &mut |a, b| texts[&a] <= texts[&b]);
        }
    }
    let Some(t) = tv(h) else { return false };
    // The program may have changed the tree from its comparison.
    let current = if parent == 0 {
        &mut t.roots
    } else if let Some(n) = t.nodes.get_mut(&parent) {
        &mut n.children
    } else {
        return false;
    };
    if current.len() != list.len() || !list.iter().all(|i| current.contains(i)) {
        return false;
    }
    *current = list.clone();
    if recurse {
        for c in list {
            sort_children(h, c, true, cb);
        }
    }
    user::invalidate(h, None, true);
    true
}

// ---- Painting ------------------------------------------------------------------

fn dotted_v(dc: u64, x: i32, y0: i32, y1: i32, c: u32) {
    let mut y = y0 + ((y0 ^ x) & 1);
    while y < y1 {
        fill(dc, Rect::new(x, y, 1, 1), c);
        y += 2;
    }
}

fn dotted_h(dc: u64, x0: i32, x1: i32, y: i32, c: u32) {
    let mut x = x0 + ((x0 ^ y) & 1);
    while x < x1 {
        fill(dc, Rect::new(x, y, 1, 1), c);
        x += 2;
    }
}

fn draw_check(dc: u64, r: Rect, checked: bool) {
    let b = Rect::new(r.x + 1, r.y + 2, 13, 13);
    fill(dc, b, WHITE);
    frame(dc, b, 0x333333);
    if checked {
        for k in 0..3 {
            fill(dc, Rect::new(b.x + 3 + k, b.y + 6 + k, 1, 2), TEXT);
        }
        for k in 0..5 {
            fill(dc, Rect::new(b.x + 6 + k, b.y + 7 - k, 1, 2), TEXT);
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn custom_draw(
    h: u64,
    stage: u32,
    dc: u64,
    r: Rect,
    item: u64,
    state: u32,
    lvl: i32,
    colours: (u32, u32),
) -> (i64, u32, u32) {
    let mut b = [0u8; 96];
    put32(&mut b, 24, stage);
    put64(&mut b, 32, dc);
    put32(&mut b, 40, r.x as u32);
    put32(&mut b, 44, r.y as u32);
    put32(&mut b, 48, r.right() as u32);
    put32(&mut b, 52, r.bottom() as u32);
    put64(&mut b, 56, item);
    put32(&mut b, 64, state);
    put64(&mut b, 72, node(h, item).map_or(0, |n| n.lparam));
    put32(&mut b, 80, gdi::colorref(colours.0));
    put32(&mut b, 84, if colours.1 == CLR_NONE { CLR_NONE } else { gdi::colorref(colours.1) });
    put32(&mut b, 88, lvl as u32);
    let r = super::notify_parent(h, NM_CUSTOMDRAW, &mut b);
    let conv = |c: u32, d: u32| {
        if c == CLR_DEFAULT {
            d
        } else if c == CLR_NONE {
            CLR_NONE
        } else {
            gdi::pixel(c)
        }
    };
    (r, conv(get32(&b, 80), colours.0), conv(get32(&b, 84), colours.1))
}

fn paint(h: u64) {
    let dc = begin_paint(h);
    let c = client(h);
    let (bk, fg_default, line_c) = tv(h).map_or((WHITE, TEXT, LINE), |t| (t.bk, t.text, t.line));
    fill(dc, c, bk);
    let (pre, _, _) = custom_draw(h, CDDS_PREPAINT, dc, c, 0, 0, 0, (fg_default, CLR_NONE));
    if pre & CDRF_SKIPDEFAULT != 0 {
        gdi::delete(dc);
        return;
    }
    let st = style(h);
    let has_focus = user::focus() == h;
    let show_sel = has_focus || st & TVS_SHOWSELALWAYS != 0;
    let ind = indent(h);
    let v = visible(h);
    let top = tv(h).map_or(0, |t| t.top);
    let pg = page(h) + 1;
    let lines = st & TVS_HASLINES != 0;
    let root_slot = st & TVS_LINESATROOT != 0 && st & (TVS_HASLINES | TVS_HASBUTTONS) != 0;
    let drop = tv(h).map_or(0, |t| t.drop);
    for (row, &(item, lvl)) in v.iter().enumerate().skip(top).take(pg) {
        let r = row_rect(h, row);
        let p = parts(h, item, row, lvl);
        let mid = r.y + r.h / 2;
        if lines {
            // The item's own connector and the lines of its ancestors
            // that continue below.
            let slot_x = |l: i32| 2 + l * ind + if root_slot { ind } else { 0 } - ind / 2;
            let parent = parent_of(h, item);
            let sibs = siblings(h, parent);
            let last = sibs.last() == Some(&item);
            let first_root = parent == 0 && sibs.first() == Some(&item);
            if lvl > 0 || root_slot {
                let x = slot_x(lvl);
                dotted_v(
                    dc,
                    x,
                    if first_root { mid } else { r.y },
                    if last { mid + 1 } else { r.bottom() },
                    line_c,
                );
                dotted_h(dc, x, x + ind / 2 + 1, mid, line_c);
            }
            let mut a = parent;
            let mut l = lvl - 1;
            while a != 0 && l >= 0 {
                let asibs = siblings(h, parent_of(h, a));
                if asibs.last() != Some(&a) && (l > 0 || root_slot) {
                    dotted_v(dc, slot_x(l), r.y, r.bottom(), line_c);
                }
                a = parent_of(h, a);
                l -= 1;
            }
        }
        if let Some(b) = p.button {
            fill(dc, b, WHITE);
            frame(dc, b, 0x919191);
            fill(dc, Rect::new(b.x + 2, b.y + 4, 5, 1), TEXT);
            if !expanded(h, item) {
                fill(dc, Rect::new(b.x + 4, b.y + 2, 1, 5), TEXT);
            }
        }
        let state = node(h, item).map_or(0, |n| n.state);
        if let Some(cr) = p.check {
            let index = ((state & TVIS_STATEIMAGEMASK) >> 12) as i32;
            let list = tv(h).map_or(0, |t| t.images[TVSIL_STATE]);
            if imagelist::get(list).is_some() {
                if index > 0 {
                    imagelist::draw(
                        list,
                        index - 1,
                        dc,
                        cr.x,
                        cr.y,
                        ILD_TRANSPARENT,
                        CLR_DEFAULT,
                        CLR_NONE,
                        false,
                    );
                }
            } else if st & TVS_CHECKBOXES != 0 {
                draw_check(dc, cr, index == 2);
            }
        }
        let selected = state & TVIS_SELECTED != 0 && show_sel || item == drop;
        if let Some(ir) = p.icon {
            let list = tv(h).map_or(0, |t| t.images[TVSIL_NORMAL]);
            imagelist::draw(
                list,
                image_of(h, item),
                dc,
                ir.x,
                ir.y,
                ILD_TRANSPARENT,
                CLR_DEFAULT,
                CLR_NONE,
                false,
            );
        }
        let (mut fg, mut bg) = if selected {
            (
                if has_focus || item == drop { WHITE } else { TEXT },
                if has_focus || item == drop { ACCENT } else { SEL_INACTIVE },
            )
        } else {
            (fg_default, CLR_NONE)
        };
        if pre & CDRF_NOTIFYITEMDRAW != 0 {
            let mut cs = 0;
            if selected {
                cs |= CDIS_SELECTED;
            }
            if has_focus && state & TVIS_SELECTED != 0 {
                cs |= CDIS_FOCUS;
            }
            let (res, f, k) =
                custom_draw(h, CDDS_ITEM | CDDS_PREPAINT, dc, r, item, cs, lvl, (fg, bg));
            if res & CDRF_SKIPDEFAULT != 0 {
                continue;
            }
            (fg, bg) = (f, k);
        }
        let label = if st & TVS_FULLROWSELECT != 0 && !lines {
            Rect::new(p.label.x, r.y, c.w - p.label.x, r.h)
        } else {
            p.label
        };
        if bg != CLR_NONE {
            fill(dc, label, bg);
        }
        let lh = controls::line_height(dc);
        draw(dc, p.label.x + 3, r.y + (r.h - lh) / 2, &text_of(h, item), fg);
        if has_focus && state & TVIS_SELECTED != 0 {
            frame(dc, label, GRAY_TEXT);
        }
    }
    if pre & CDRF_NOTIFYPOSTPAINT != 0 {
        custom_draw(h, CDDS_POSTPAINT, dc, c, 0, 0, 0, (fg_default, CLR_NONE));
    }
    gdi::delete(dc);
}

// ---- Keyboard and mouse ------------------------------------------------------

fn key_down(h: u64, key: u32) {
    let mut b = [0u8; 32];
    b[24..26].copy_from_slice(&(key as u16).to_le_bytes());
    super::notify_parent(h, code(h, TVN_KEYDOWN), &mut b);
    let v = visible(h);
    if v.is_empty() {
        return;
    }
    let sel = tv(h).map_or(0, |t| t.selected);
    let row = v.iter().position(|x| x.0 == sel);
    let pg = page(h);
    let goto = |k: usize| v.get(k.min(v.len() - 1)).map_or(0, |x| x.0);
    let target = match (key, row) {
        (vk::UP, Some(r)) => Some(goto(r.saturating_sub(1))),
        (vk::DOWN, Some(r)) => Some(goto(r + 1)),
        (vk::UP | vk::DOWN, None) | (vk::HOME, _) => Some(v[0].0),
        (vk::END, _) => Some(v[v.len() - 1].0),
        (vk::PRIOR, Some(r)) => Some(goto(r.saturating_sub(pg.saturating_sub(1).max(1)))),
        (vk::NEXT, Some(r)) => Some(goto(r + pg.saturating_sub(1).max(1))),
        (vk::LEFT, Some(_)) => {
            if expanded(h, sel) {
                expand(h, sel, TVE_COLLAPSE, TVC_BYKEYBOARD, false);
                None
            } else {
                Some(parent_of(h, sel)).filter(|&p| p != 0)
            }
        }
        (vk::RIGHT, Some(_)) => {
            if !has_children(h, sel) && siblings(h, sel).is_empty() {
                None
            } else if !expanded(h, sel) {
                expand(h, sel, TVE_EXPAND, TVC_BYKEYBOARD, false);
                None
            } else {
                siblings(h, sel).first().copied()
            }
        }
        // Numeric keypad +, - and *.
        (0x6b, Some(_)) => {
            expand(h, sel, TVE_EXPAND, TVC_BYKEYBOARD, false);
            None
        }
        (0x6d, Some(_)) => {
            expand(h, sel, TVE_COLLAPSE, TVC_BYKEYBOARD, false);
            None
        }
        (0x6a, Some(_)) => {
            expand_all(h, sel);
            None
        }
        (vk::SPACE, Some(_)) if style(h) & TVS_CHECKBOXES != 0 => {
            toggle_check(h, sel);
            None
        }
        (vk::RETURN, _) => {
            notify_plain(h, NM_RETURN);
            None
        }
        _ => None,
    };
    if let Some(t) = target.filter(|&t| t != 0) {
        select(h, t, TVC_BYKEYBOARD);
    }
}

fn expand_all(h: u64, item: u64) {
    expand(h, item, TVE_EXPAND, TVC_BYKEYBOARD, false);
    for c in siblings(h, item) {
        expand_all(h, c);
    }
}

fn type_char(h: u64, ch: char) {
    if ch.is_control() {
        return;
    }
    let now = user::now();
    let Some(t) = tv(h) else { return };
    if now.saturating_sub(t.search_at) > SEARCH_MS {
        t.search.clear();
    }
    t.search_at = now;
    t.search.extend(ch.to_lowercase());
    let wanted = t.search.clone();
    let sel = t.selected;
    let v = visible(h);
    let n = v.len();
    let start = v.iter().position(|x| x.0 == sel).unwrap_or(0);
    let from = if wanted.chars().count() == 1 { start + 1 } else { start };
    for k in 0..n {
        let item = v[(from + k) % n].0;
        if text_of(h, item).to_lowercase().starts_with(&wanted) {
            select(h, item, TVC_BYKEYBOARD);
            return;
        }
    }
}

fn button_down(h: u64, x: i32, y: i32, right: bool) {
    if user::focus() != h {
        user::set_focus(h);
    }
    let (item, flags) = hit(h, x, y);
    if item != 0 && !right {
        match flags {
            TVHT_ONITEMBUTTON => {
                expand(h, item, TVE_TOGGLE, TVC_BYMOUSE, false);
            }
            TVHT_ONITEMSTATEICON if style(h) & TVS_CHECKBOXES != 0 => toggle_check(h, item),
            TVHT_ONITEMICON | TVHT_ONITEMLABEL => {
                select(h, item, TVC_BYMOUSE);
            }
            _ if style(h) & TVS_FULLROWSELECT != 0 => {
                select(h, item, TVC_BYMOUSE);
            }
            _ => {}
        }
    }
    if let Some(t) = tv(h) {
        t.press = Some(Press { item, x, y, dragged: false, right });
        if right && item != 0 {
            // A right click highlights the item until the button comes up.
            t.drop = item;
        }
    }
    if right {
        user::invalidate(h, None, true);
    }
    user::set_capture(h);
}

fn mouse_move(h: u64, x: i32, y: i32) {
    let Some(p) = tv(h).and_then(|t| t.press.as_mut()) else { return };
    if p.dragged || ((x - p.x).abs() <= DRAG && (y - p.y).abs() <= DRAG) {
        return;
    }
    p.dragged = true;
    let (item, px, py, right) = (p.item, p.x, p.y, p.right);
    if item != 0 && style(h) & TVS_DISABLEDRAGDROP == 0 {
        if user::capture() == h {
            user::set_capture(0);
        }
        if let Some(t) = tv(h) {
            t.drop = 0;
        }
        notify_tv(
            h,
            if right { TVN_BEGINRDRAG } else { TVN_BEGINDRAG },
            TVC_UNKNOWN,
            0,
            item,
            (px, py),
        );
    }
}

fn button_up(h: u64, x: i32, y: i32, right: bool) {
    let Some(p) = tv(h).and_then(|t| t.press.take()) else { return };
    if user::capture() == h {
        user::set_capture(0);
    }
    if right && let Some(t) = tv(h) {
        t.drop = 0;
        user::invalidate(h, None, true);
    }
    if p.dragged {
        return;
    }
    if right {
        if notify_plain(h, NM_RCLICK) == 0 {
            let (sx, sy) = user::client_to_screen(h);
            user::send(h, 0x007b, h, user::make_lparam(x + sx, y + sy), true);
        }
        return;
    }
    notify_plain(h, NM_CLICK);
}

fn double_click(h: u64, x: i32, y: i32) {
    let (item, flags) = hit(h, x, y);
    if flags == TVHT_ONITEMBUTTON {
        expand(h, item, TVE_TOGGLE, TVC_BYMOUSE, false);
        return;
    }
    if notify_plain(h, NM_DBLCLK) == 0
        && item != 0
        && matches!(flags, TVHT_ONITEMICON | TVHT_ONITEMLABEL)
    {
        expand(h, item, TVE_TOGGLE, TVC_BYMOUSE, false);
    }
}

// ---- The window procedure ------------------------------------------------------

fn colour_arg(c: u64) -> u32 {
    let c = c as u32;
    if c == CLR_NONE || c == CLR_DEFAULT { u32::MAX } else { gdi::pixel(c) }
}

fn colour_ret(c: u32) -> i64 {
    gdi::colorref(c) as i64
}

pub extern "win64" fn treeview_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE.get().insert(
                h,
                Tree {
                    nodes: BTreeMap::new(),
                    roots: Vec::new(),
                    next: 0,
                    selected: 0,
                    drop: 0,
                    top: 0,
                    indent: 19,
                    item_height: 0,
                    images: [0; 3],
                    bk: WHITE,
                    text: TEXT,
                    line: LINE,
                    ex: 0,
                    press: None,
                    search: String::new(),
                    search_at: 0,
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::DESTROY => {
            delete_all(h);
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
        wm::SIZE => {
            refresh(h);
            0
        }
        wm::SETFONT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            refresh(h);
            r
        }
        wm::SETFOCUS | wm::KILLFOCUS => {
            notify_plain(h, if msg == wm::SETFOCUS { NM_SETFOCUS } else { NM_KILLFOCUS });
            user::invalidate(h, None, true);
            0
        }
        0x0087 => DLGC_WANTARROWS | DLGC_WANTCHARS,
        wm::KEYDOWN => {
            key_down(h, wparam as u32);
            0
        }
        wm::CHAR => {
            if let Some(c) = char::from_u32(wparam as u32) {
                type_char(h, c);
            }
            0
        }
        wm::LBUTTONDOWN | wm::RBUTTONDOWN => {
            button_down(h, lo(lparam), hi(lparam), msg == wm::RBUTTONDOWN);
            0
        }
        wm::LBUTTONDBLCLK => {
            double_click(h, lo(lparam), hi(lparam));
            0
        }
        wm::MOUSEMOVE => {
            mouse_move(h, lo(lparam), hi(lparam));
            0
        }
        wm::LBUTTONUP | wm::RBUTTONUP => {
            button_up(h, lo(lparam), hi(lparam), msg == wm::RBUTTONUP);
            0
        }
        wm::CAPTURECHANGED => {
            if lparam != h
                && let Some(t) = tv(h)
            {
                t.press = None;
            }
            0
        }
        wm::VSCROLL => {
            let top = tv(h).map_or(0, |t| t.top) as i64;
            let pg = page(h) as i64;
            let to = match (wparam & 0xffff) as u32 {
                scroll::SB_LINEUP => top - 1,
                scroll::SB_LINEDOWN => top + 1,
                scroll::SB_PAGEUP => top - pg,
                scroll::SB_PAGEDOWN => top + pg,
                scroll::SB_THUMBTRACK | scroll::SB_THUMBPOSITION => (wparam >> 16) as u16 as i64,
                scroll::SB_TOP => 0,
                scroll::SB_BOTTOM => i64::MAX / 2,
                _ => top,
            };
            scroll_to(h, to);
            0
        }
        wm::MOUSEWHEEL => {
            let notches = hi(wparam) / 120;
            let top = tv(h).map_or(0, |t| t.top) as i64;
            scroll_to(h, top - 3 * notches as i64);
            0
        }
        TVM_INSERTITEMA | TVM_INSERTITEMW => insert(h, lparam, msg == TVM_INSERTITEMW) as i64,
        TVM_DELETEITEM => {
            if lparam == 0 || lparam == TVI_ROOT {
                delete_all(h);
                return 1;
            }
            if !exists(h, lparam) {
                return 0;
            }
            delete(h, lparam);
            refresh(h);
            1
        }
        TVM_EXPAND => expand(h, lparam, wparam as u32, TVC_UNKNOWN, true) as i64,
        TVM_GETITEMRECT => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a RECT whose first 8 bytes hold
            // the item.
            let item = unsafe { *(lparam as *const u64) };
            let v = visible(h);
            let Some(row) = v.iter().position(|x| x.0 == item) else { return 0 };
            let r =
                if wparam != 0 { parts(h, item, row, v[row].1).label } else { row_rect(h, row) };
            // SAFETY: as above.
            unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            1
        }
        TVM_GETCOUNT => tv(h).map_or(0, |t| t.nodes.len() as i64),
        TVM_GETINDENT => indent(h) as i64,
        TVM_SETINDENT => {
            if let Some(t) = tv(h) {
                t.indent = (wparam as i32).max(5);
            }
            refresh(h);
            1
        }
        TVM_GETIMAGELIST => {
            tv(h).and_then(|t| t.images.get(wparam as usize).copied()).map_or(0, |x| x as i64)
        }
        TVM_SETIMAGELIST => {
            let Some(t) = tv(h) else { return 0 };
            let Some(slot) = t.images.get_mut(wparam as usize) else { return 0 };
            let old = core::mem::replace(slot, lparam);
            refresh(h);
            old as i64
        }
        TVM_GETNEXTITEM => next_item(h, wparam as u32, lparam) as i64,
        TVM_SELECTITEM => match wparam as u32 & 0xff {
            TVGN_CARET => {
                if lparam != 0 && !exists(h, lparam) {
                    return 0;
                }
                select(h, lparam, TVC_UNKNOWN) as i64
            }
            TVGN_DROPHILITE => {
                if let Some(t) = tv(h) {
                    if let Some(n) = t.nodes.get_mut(&t.drop) {
                        n.state &= !TVIS_DROPHILITED;
                    }
                    t.drop = lparam;
                    if let Some(n) = t.nodes.get_mut(&lparam) {
                        n.state |= TVIS_DROPHILITED;
                    }
                }
                user::invalidate(h, None, true);
                1
            }
            TVGN_FIRSTVISIBLE => {
                ensure_visible(h, lparam);
                if let Some(row) = row_of(h, lparam) {
                    scroll_to(h, row as i64);
                }
                1
            }
            _ => 0,
        },
        TVM_GETITEMA | TVM_GETITEMW => get_item(h, lparam, msg == TVM_GETITEMW),
        TVM_SETITEMA | TVM_SETITEMW => set_item(h, lparam, msg == TVM_SETITEMW),
        TVM_GETITEMSTATE => node(h, wparam).map_or(0, |n| (n.state & lparam as u32) as i64),
        TVM_GETVISIBLECOUNT => page(h) as i64,
        TVM_HITTEST => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a TVHITTESTINFO.
            let b = unsafe { core::slice::from_raw_parts_mut(lparam as *mut u8, 24) };
            let (item, flags) = hit(h, get32(b, 0) as i32, get32(b, 4) as i32);
            put32(b, 8, if item == 0 && flags == 0 { TVHT_NOWHERE } else { flags });
            put64(b, 16, item);
            item as i64
        }
        TVM_SORTCHILDREN => sort_children(h, lparam, wparam != 0, None) as i64,
        TVM_SORTCHILDRENCB => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a TVSORTCB.
            let (parent, f, data) = unsafe {
                (
                    *(lparam as *const u64),
                    *((lparam + 8) as *const u64),
                    *((lparam + 16) as *const u64),
                )
            };
            if f == 0 {
                return 0;
            }
            sort_children(h, parent, wparam != 0, Some((f, data))) as i64
        }
        TVM_ENSUREVISIBLE => {
            if !exists(h, lparam) {
                return 0;
            }
            ensure_visible(h, lparam) as i64
        }
        TVM_GETITEMHEIGHT => row_height(h) as i64,
        TVM_SETITEMHEIGHT => {
            let old = row_height(h);
            if let Some(t) = tv(h) {
                t.item_height = if wparam as i16 == -1 { 0 } else { wparam as i16 as i32 };
            }
            refresh(h);
            old as i64
        }
        TVM_GETBKCOLOR => tv(h).map_or(-1, |t| colour_ret(t.bk)),
        TVM_SETBKCOLOR => {
            let Some(t) = tv(h) else { return -1 };
            let old = colour_ret(t.bk);
            let c = colour_arg(lparam);
            t.bk = if c == u32::MAX { WHITE } else { c };
            user::invalidate(h, None, true);
            old
        }
        TVM_GETTEXTCOLOR => tv(h).map_or(-1, |t| colour_ret(t.text)),
        TVM_SETTEXTCOLOR => {
            let Some(t) = tv(h) else { return -1 };
            let old = colour_ret(t.text);
            let c = colour_arg(lparam);
            t.text = if c == u32::MAX { TEXT } else { c };
            user::invalidate(h, None, true);
            old
        }
        TVM_GETLINECOLOR => tv(h).map_or(0, |t| colour_ret(t.line)),
        TVM_SETLINECOLOR => {
            let Some(t) = tv(h) else { return 0 };
            let old = colour_ret(t.line);
            let c = colour_arg(lparam);
            t.line = if c == u32::MAX { LINE } else { c };
            user::invalidate(h, None, true);
            old
        }
        TVM_SETEXTENDEDSTYLE => {
            let Some(t) = tv(h) else { return 0 };
            let mask = if wparam == 0 { u32::MAX } else { wparam as u32 };
            t.ex = (t.ex & !mask) | (lparam as u32 & mask);
            0
        }
        TVM_GETEXTENDEDSTYLE => tv(h).map_or(0, |t| t.ex as i64),
        TVM_GETISEARCHSTRINGA | TVM_GETISEARCHSTRINGW => {
            let s = tv(h).map(|t| t.search.clone()).unwrap_or_default();
            if lparam != 0 {
                user::write_text(&s, lparam, s.chars().count() + 1, msg == TVM_GETISEARCHSTRINGW);
            }
            s.chars().count() as i64
        }
        // Label editing and the built-in tooltips are not supported yet.
        TVM_EDITLABELA | TVM_EDITLABELW | TVM_GETEDITCONTROL | TVM_GETTOOLTIPS
        | TVM_SETTOOLTIPS => 0,
        TVM_ENDEDITLABELNOW | TVM_SETINSERTMARK => 1,
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
