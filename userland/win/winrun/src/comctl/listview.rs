//! The list view (`SysListView32`): items with an icon, a label and
//! sub-item texts, shown as large icons, small icons, a list or a
//! report with columns (through a header child). Selection, the focus
//! item, keyboard and mouse handling, sorting through the program's
//! comparison function, callback texts (`LVN_GETDISPINFO`), owner-data
//! lists, check boxes and custom draw follow the documented behaviour.

use super::header as hdr;
use super::imagelist::{self, ILD_TRANSPARENT};
use super::{CLR_DEFAULT, CLR_NONE, Global, get32, get64, put32, put64};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, DLGC_WANTARROWS, DLGC_WANTCHARS, GRAY_TEXT, TEXT, WHITE, begin_paint, client,
    draw, fill, frame, hi, lo, width_of,
};
use crate::gdi;
use crate::scroll;
use crate::threads;
use crate::user::{self, vk, wm, ws};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_gfx::Rect;

// ---- Messages --------------------------------------------------------------

const LVM_GETBKCOLOR: u32 = 0x1000;
const LVM_SETBKCOLOR: u32 = 0x1001;
const LVM_GETIMAGELIST: u32 = 0x1002;
const LVM_SETIMAGELIST: u32 = 0x1003;
const LVM_GETITEMCOUNT: u32 = 0x1004;
const LVM_GETITEMA: u32 = 0x1005;
const LVM_SETITEMA: u32 = 0x1006;
const LVM_INSERTITEMA: u32 = 0x1007;
const LVM_DELETEITEM: u32 = 0x1008;
const LVM_DELETEALLITEMS: u32 = 0x1009;
const LVM_GETCALLBACKMASK: u32 = 0x100a;
const LVM_SETCALLBACKMASK: u32 = 0x100b;
const LVM_GETNEXTITEM: u32 = 0x100c;
const LVM_FINDITEMA: u32 = 0x100d;
const LVM_GETITEMRECT: u32 = 0x100e;
const LVM_SETITEMPOSITION: u32 = 0x100f;
const LVM_GETITEMPOSITION: u32 = 0x1010;
const LVM_GETSTRINGWIDTHA: u32 = 0x1011;
const LVM_HITTEST: u32 = 0x1012;
const LVM_ENSUREVISIBLE: u32 = 0x1013;
const LVM_SCROLL: u32 = 0x1014;
const LVM_REDRAWITEMS: u32 = 0x1015;
const LVM_ARRANGE: u32 = 0x1016;
const LVM_EDITLABELA: u32 = 0x1017;
const LVM_GETEDITCONTROL: u32 = 0x1018;
const LVM_GETCOLUMNA: u32 = 0x1019;
const LVM_SETCOLUMNA: u32 = 0x101a;
const LVM_INSERTCOLUMNA: u32 = 0x101b;
const LVM_DELETECOLUMN: u32 = 0x101c;
const LVM_GETCOLUMNWIDTH: u32 = 0x101d;
const LVM_SETCOLUMNWIDTH: u32 = 0x101e;
const LVM_GETHEADER: u32 = 0x101f;
const LVM_GETVIEWRECT: u32 = 0x1022;
const LVM_GETTEXTCOLOR: u32 = 0x1023;
const LVM_SETTEXTCOLOR: u32 = 0x1024;
const LVM_GETTEXTBKCOLOR: u32 = 0x1025;
const LVM_SETTEXTBKCOLOR: u32 = 0x1026;
const LVM_GETTOPINDEX: u32 = 0x1027;
const LVM_GETCOUNTPERPAGE: u32 = 0x1028;
const LVM_GETORIGIN: u32 = 0x1029;
const LVM_UPDATE: u32 = 0x102a;
const LVM_SETITEMSTATE: u32 = 0x102b;
const LVM_GETITEMSTATE: u32 = 0x102c;
const LVM_GETITEMTEXTA: u32 = 0x102d;
const LVM_SETITEMTEXTA: u32 = 0x102e;
const LVM_SETITEMCOUNT: u32 = 0x102f;
const LVM_SORTITEMS: u32 = 0x1030;
const LVM_SETITEMPOSITION32: u32 = 0x1031;
const LVM_GETSELECTEDCOUNT: u32 = 0x1032;
const LVM_GETITEMSPACING: u32 = 0x1033;
const LVM_GETISEARCHSTRINGA: u32 = 0x1034;
const LVM_SETICONSPACING: u32 = 0x1035;
const LVM_SETEXTENDEDLISTVIEWSTYLE: u32 = 0x1036;
const LVM_GETEXTENDEDLISTVIEWSTYLE: u32 = 0x1037;
const LVM_GETSUBITEMRECT: u32 = 0x1038;
const LVM_SUBITEMHITTEST: u32 = 0x1039;
const LVM_SETCOLUMNORDERARRAY: u32 = 0x103a;
const LVM_GETCOLUMNORDERARRAY: u32 = 0x103b;
const LVM_SETHOTITEM: u32 = 0x103c;
const LVM_GETHOTITEM: u32 = 0x103d;
const LVM_GETSELECTIONMARK: u32 = 0x1042;
const LVM_SETSELECTIONMARK: u32 = 0x1043;
const LVM_GETITEMW: u32 = 0x104b;
const LVM_SETITEMW: u32 = 0x104c;
const LVM_INSERTITEMW: u32 = 0x104d;
const LVM_SORTITEMSEX: u32 = 0x1051;
const LVM_FINDITEMW: u32 = 0x1053;
const LVM_GETSTRINGWIDTHW: u32 = 0x1057;
const LVM_GETCOLUMNW: u32 = 0x105f;
const LVM_SETCOLUMNW: u32 = 0x1060;
const LVM_INSERTCOLUMNW: u32 = 0x1061;
const LVM_GETITEMTEXTW: u32 = 0x1073;
const LVM_SETITEMTEXTW: u32 = 0x1074;
const LVM_GETISEARCHSTRINGW: u32 = 0x1075;
const LVM_EDITLABELW: u32 = 0x1076;
const LVM_SETVIEW: u32 = 0x108e;
const LVM_GETVIEW: u32 = 0x108f;
const LVM_ISITEMVISIBLE: u32 = 0x10b6;

// ---- Styles and flags ------------------------------------------------------

const LVS_REPORT: u32 = 0x1;
const LVS_SMALLICON: u32 = 0x2;
const LVS_LIST: u32 = 0x3;
const LVS_TYPEMASK: u32 = 0x3;
const LVS_SINGLESEL: u32 = 0x4;
const LVS_SHOWSELALWAYS: u32 = 0x8;
const LVS_SORTASCENDING: u32 = 0x10;
const LVS_SORTDESCENDING: u32 = 0x20;
const LVS_SHAREIMAGELISTS: u32 = 0x40;
const LVS_OWNERDATA: u32 = 0x1000;
const LVS_NOSCROLL: u32 = 0x2000;
const LVS_NOCOLUMNHEADER: u32 = 0x4000;
const LVS_NOSORTHEADER: u32 = 0x8000;

const LVS_EX_GRIDLINES: u32 = 0x1;
const LVS_EX_SUBITEMIMAGES: u32 = 0x2;
const LVS_EX_CHECKBOXES: u32 = 0x4;
const LVS_EX_FULLROWSELECT: u32 = 0x20;
const LVS_EX_ONECLICKACTIVATE: u32 = 0x40;

const LVIF_TEXT: u32 = 0x1;
const LVIF_IMAGE: u32 = 0x2;
const LVIF_PARAM: u32 = 0x4;
const LVIF_STATE: u32 = 0x8;
const LVIF_INDENT: u32 = 0x10;
const LVIF_DI_SETITEM: u32 = 0x1000;

const LVIS_FOCUSED: u32 = 0x1;
const LVIS_SELECTED: u32 = 0x2;
const LVIS_STATEIMAGEMASK: u32 = 0xf000;

const LVNI_FOCUSED: u32 = 0x1;
const LVNI_SELECTED: u32 = 0x2;
const LVNI_ABOVE: u32 = 0x100;
const LVNI_BELOW: u32 = 0x200;
const LVNI_TOLEFT: u32 = 0x400;
const LVNI_TORIGHT: u32 = 0x800;

const LVFI_PARAM: u32 = 0x1;
const LVFI_STRING: u32 = 0x2;
const LVFI_SUBSTRING: u32 = 0x4;
const LVFI_PARTIAL: u32 = 0x8;
const LVFI_WRAP: u32 = 0x20;

const LVIR_BOUNDS: i32 = 0;
const LVIR_ICON: i32 = 1;
const LVIR_LABEL: i32 = 2;

const LVHT_NOWHERE: u32 = 0x1;
const LVHT_ONITEMICON: u32 = 0x2;
const LVHT_ONITEMLABEL: u32 = 0x4;
const LVHT_ONITEMSTATEICON: u32 = 0x8;
const LVHT_ABOVE: u32 = 0x8;
const LVHT_BELOW: u32 = 0x10;
const LVHT_TORIGHT: u32 = 0x20;
const LVHT_TOLEFT: u32 = 0x40;

const LVCF_FMT: u32 = 0x1;
const LVCF_WIDTH: u32 = 0x2;
const LVCF_TEXT: u32 = 0x4;
const LVCF_SUBITEM: u32 = 0x8;
const LVCF_IMAGE: u32 = 0x10;
const LVCF_ORDER: u32 = 0x20;

const LVSCW_AUTOSIZE: i32 = -1;
const LVSCW_AUTOSIZE_USEHEADER: i32 = -2;

const LVSIL_NORMAL: usize = 0;
const LVSIL_SMALL: usize = 1;
const LVSIL_STATE: usize = 2;

const LPSTR_TEXTCALLBACK: u64 = u64::MAX;
const I_IMAGECALLBACK: i32 = -1;

// ---- Notifications ---------------------------------------------------------

const NM_CLICK: i32 = -2;
const NM_DBLCLK: i32 = -3;
const NM_RETURN: i32 = -4;
const NM_RCLICK: i32 = -5;
const NM_SETFOCUS: i32 = -7;
const NM_KILLFOCUS: i32 = -8;
const NM_CUSTOMDRAW: i32 = -12;

const LVN_ITEMCHANGING: i32 = -100;
const LVN_ITEMCHANGED: i32 = -101;
const LVN_INSERTITEM: i32 = -102;
const LVN_DELETEITEM: i32 = -103;
const LVN_DELETEALLITEMS: i32 = -104;
const LVN_COLUMNCLICK: i32 = -108;
const LVN_BEGINDRAG: i32 = -109;
const LVN_ITEMACTIVATE: i32 = -114;
const LVN_GETDISPINFOA: i32 = -150;
const LVN_KEYDOWN: i32 = -155;
const LVN_GETDISPINFOW: i32 = -177;

// Header notifications the list view listens to (ANSI; Unicode is 20
// lower).
const HDN_ITEMCHANGED: i32 = -301;
const HDN_ITEMCLICK: i32 = -302;
const HDN_DIVIDERDBLCLICK: i32 = -305;
const HDN_ENDTRACK: i32 = -307;
const HDN_TRACK: i32 = -308;

// Custom draw.
const CDDS_PREPAINT: u32 = 0x1;
const CDDS_POSTPAINT: u32 = 0x2;
const CDDS_ITEM: u32 = 0x10000;
const CDDS_SUBITEM: u32 = 0x20000;
const CDRF_SKIPDEFAULT: i64 = 0x4;
const CDRF_NOTIFYPOSTPAINT: i64 = 0x10;
const CDRF_NOTIFYITEMDRAW: i64 = 0x20;
const CDRF_NOTIFYSUBITEMDRAW: i64 = 0x20;
const CDIS_SELECTED: u32 = 0x1;
const CDIS_FOCUS: u32 = 0x10;

const HDS_BUTTONS: u32 = 0x2;
const HDS_HIDDEN: u32 = 0x8;

const LVCFMT_JUSTIFYMASK: i32 = 0x3;
const LVCFMT_RIGHT: i32 = 0x1;
const LVCFMT_CENTER: i32 = 0x2;

/// Light gray of a selection without the focus.
const SEL_INACTIVE: u32 = 0xd9d9d9;
const GRID: u32 = 0xe5e5e5;
/// Pixels the pointer moves with the button down before a drag starts.
const DRAG: i32 = 4;
/// Milliseconds after which typed characters start a new search.
const SEARCH_MS: u64 = 1000;
/// The longest callback text asked for.
const TEXT_MAX: usize = 260;

// ---- State -----------------------------------------------------------------

#[derive(Clone, Default)]
struct Item {
    /// `None`: the parent supplies the text (`LPSTR_TEXTCALLBACK`).
    text: Option<String>,
    image: i32,
    lparam: u64,
    state: u32,
    indent: i32,
    /// Sub-item texts, from sub-item 1; `None` is a callback.
    subs: Vec<Option<String>>,
    sub_images: Vec<i32>,
    /// Position set with `LVM_SETITEMPOSITION` (icon views).
    pos: Option<(i32, i32)>,
}

#[derive(Clone, Copy, Default)]
struct Column {
    sub: usize,
    fmt: i32,
    image: i32,
}

struct Press {
    item: Option<usize>,
    x: i32,
    y: i32,
    dragged: bool,
    /// Select only this item when the button comes up (a click on one
    /// of several selected items, which could have started a drag).
    select_on_up: bool,
    right: bool,
}

struct List {
    items: Vec<Item>,
    /// Owner data: the item count and the states the control keeps.
    virtual_count: usize,
    virtual_states: BTreeMap<usize, u32>,
    cols: Vec<Column>,
    header: u64,
    images: [u64; 3],
    ex: u32,
    bk: u32,
    text: u32,
    text_bk: u32,
    callback_mask: u32,
    /// First visible row (report, icon views) or column (list view).
    top: usize,
    /// Report view: pixels scrolled sideways.
    xscroll: i32,
    mark: Option<usize>,
    hot: Option<usize>,
    press: Option<Press>,
    search: String,
    search_at: u64,
    /// List view: the column width (0: from the labels).
    list_width: i32,
    spacing: (i32, i32),
}

static STATE: Global<BTreeMap<u64, List>> = Global::new(BTreeMap::new());

fn lv(h: u64) -> Option<&'static mut List> {
    STATE.get().get_mut(&h)
}

fn owner_data(h: u64) -> bool {
    controls::style(h) & LVS_OWNERDATA != 0
}

fn view(h: u64) -> u32 {
    controls::style(h) & LVS_TYPEMASK
}

fn count(h: u64) -> usize {
    let od = owner_data(h);
    lv(h).map_or(0, |l| if od { l.virtual_count } else { l.items.len() })
}

fn state_of(h: u64, i: usize) -> u32 {
    let od = owner_data(h);
    lv(h).map_or(0, |l| {
        if od {
            l.virtual_states.get(&i).copied().unwrap_or(0)
        } else {
            l.items.get(i).map_or(0, |it| it.state)
        }
    })
}

fn store_state(h: u64, i: usize, s: u32) {
    let od = owner_data(h);
    let Some(l) = lv(h) else { return };
    if od {
        if s == 0 {
            l.virtual_states.remove(&i);
        } else {
            l.virtual_states.insert(i, s);
        }
    } else if let Some(it) = l.items.get_mut(i) {
        it.state = s;
    }
}

fn lparam_of(h: u64, i: usize) -> u64 {
    lv(h).and_then(|l| l.items.get(i)).map_or(0, |it| it.lparam)
}

// ---- Notifications ---------------------------------------------------------

/// Sends an `NMLISTVIEW` notification.
#[allow(clippy::too_many_arguments)]
fn notify_lv(
    h: u64,
    code: i32,
    item: i32,
    sub: i32,
    new: u32,
    old: u32,
    changed: u32,
    pt: (i32, i32),
) -> i64 {
    let mut b = [0u8; 64];
    put32(&mut b, 24, item as u32);
    put32(&mut b, 28, sub as u32);
    put32(&mut b, 32, new);
    put32(&mut b, 36, old);
    put32(&mut b, 40, changed);
    put32(&mut b, 44, pt.0 as u32);
    put32(&mut b, 48, pt.1 as u32);
    if item >= 0 {
        put64(&mut b, 56, lparam_of(h, item as usize));
    }
    super::notify_parent(h, code, &mut b)
}

/// Sends an `NMITEMACTIVATE` notification (`NM_CLICK` and its kin).
fn notify_activate(h: u64, code: i32, item: Option<usize>, sub: i32, pt: (i32, i32)) -> i64 {
    let mut b = [0u8; 72];
    put32(&mut b, 24, item.map_or(-1, |i| i as i32) as u32);
    put32(&mut b, 28, sub as u32);
    put32(&mut b, 44, pt.0 as u32);
    put32(&mut b, 48, pt.1 as u32);
    if let Some(i) = item {
        put32(&mut b, 32, state_of(h, i));
        put64(&mut b, 56, lparam_of(h, i));
    }
    let mut keys = 0;
    if user::key_down(vk::SHIFT) {
        keys |= 0x4; // LVKF_SHIFT
    }
    if user::key_down(vk::CONTROL) {
        keys |= 0x2; // LVKF_CONTROL
    }
    put32(&mut b, 64, keys);
    super::notify_parent(h, code, &mut b)
}

fn notify_plain(h: u64, code: i32) -> i64 {
    let mut b = [0u8; 24];
    super::notify_parent(h, code, &mut b)
}

/// Asks the parent for an item's text and image (`LVN_GETDISPINFO`).
fn dispinfo(h: u64, i: usize, sub: usize, mask: u32) -> (String, i32) {
    let parent = super::parent_of(h);
    let uni = controls::unicode(parent);
    let mut b = vec![0u8; 112 + TEXT_MAX * 2];
    let text_at = b.as_ptr() as u64 + 112;
    put32(&mut b, 24, mask);
    put32(&mut b, 28, i as u32);
    put32(&mut b, 32, sub as u32);
    put32(&mut b, 36, state_of(h, i));
    put64(&mut b, 48, text_at);
    put32(&mut b, 56, TEXT_MAX as u32);
    put64(&mut b, 64, lparam_of(h, i));
    super::notify_parent(h, if uni { LVN_GETDISPINFOW } else { LVN_GETDISPINFOA }, &mut b);
    let back = get32(&b, 24);
    let p = get64(&b, 48);
    let text = if mask & LVIF_TEXT == 0 || p == 0 || p == LPSTR_TEXTCALLBACK {
        String::new()
    } else {
        user::read_text(p, uni)
    };
    let image = get32(&b, 60) as i32;
    if back & LVIF_DI_SETITEM != 0
        && !owner_data(h)
        && let Some(it) = lv(h).and_then(|l| l.items.get_mut(i))
    {
        if mask & LVIF_TEXT != 0 {
            if sub == 0 {
                it.text = Some(text.clone());
            } else if let Some(s) = it.subs.get_mut(sub - 1) {
                *s = Some(text.clone());
            }
        }
        if mask & LVIF_IMAGE != 0 && sub == 0 {
            it.image = image;
        }
    }
    (text, image)
}

/// The text of item `i`'s sub-item `sub` (0: the label).
fn text_of(h: u64, i: usize, sub: usize) -> String {
    if owner_data(h) {
        return dispinfo(h, i, sub, LVIF_TEXT).0;
    }
    let Some(it) = lv(h).and_then(|l| l.items.get(i)) else { return String::new() };
    let stored = if sub == 0 { Some(&it.text) } else { it.subs.get(sub - 1) };
    match stored {
        Some(Some(s)) => s.clone(),
        Some(None) => dispinfo(h, i, sub, LVIF_TEXT).0,
        None => String::new(),
    }
}

fn image_of(h: u64, i: usize, sub: usize) -> i32 {
    if owner_data(h) {
        return dispinfo(h, i, sub, LVIF_IMAGE).1;
    }
    let Some(it) = lv(h).and_then(|l| l.items.get(i)) else { return -1 };
    let image = if sub == 0 { it.image } else { it.sub_images.get(sub - 1).copied().unwrap_or(-1) };
    if image == I_IMAGECALLBACK { dispinfo(h, i, sub, LVIF_IMAGE).1 } else { image }
}

// ---- Geometry --------------------------------------------------------------

fn image_size(h: u64, which: usize) -> Option<(i32, i32)> {
    let l = lv(h)?.images[which];
    imagelist::get(l).map(|l| (l.w, l.h))
}

fn line(h: u64) -> i32 {
    super::font_line_height(super::font_of(h))
}

fn row_height(h: u64) -> i32 {
    let mut r = line(h) + 4;
    if let Some((_, ih)) = image_size(h, LVSIL_SMALL) {
        r = r.max(ih + 2);
    }
    if let Some((_, ih)) = image_size(h, LVSIL_STATE) {
        r = r.max(ih + 2);
    }
    if lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0) {
        r = r.max(18);
    }
    r
}

fn header_height(h: u64) -> i32 {
    let Some(hd) = lv(h).map(|l| l.header) else { return 0 };
    if view(h) != LVS_REPORT || hd == 0 || !user::window(hd).is_some_and(|w| w.visible) {
        return 0;
    }
    super::rect_of(hd).h
}

/// The area items are drawn in.
fn area(h: u64) -> Rect {
    let c = client(h);
    let top = header_height(h);
    Rect::new(0, top, c.w, (c.h - top).max(0))
}

/// Width of the check box, state image, indent and small icon in front
/// of a label in the small views.
fn lead(h: u64, i: usize) -> i32 {
    let mut x = 2;
    if lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0) {
        x += 16;
    } else if let Some((w, _)) = image_size(h, LVSIL_STATE) {
        x += w;
    }
    if !owner_data(h) {
        let indent = lv(h).and_then(|l| l.items.get(i)).map_or(0, |it| it.indent);
        x += indent * image_size(h, LVSIL_SMALL).map_or(16, |s| s.0);
    }
    if let Some((w, _)) = image_size(h, LVSIL_SMALL) {
        x += w + 2;
    }
    x
}

/// List and small icon views: the cell width.
fn cell_width(h: u64) -> i32 {
    if let Some(w) = lv(h).map(|l| l.list_width).filter(|w| *w > 0) {
        return w;
    }
    let font = super::font_of(h);
    let mut widest = 0;
    if !owner_data(h) {
        let texts: Vec<Option<String>> =
            lv(h).map(|l| l.items.iter().map(|it| it.text.clone()).collect()).unwrap_or_default();
        for t in texts {
            widest = widest.max(t.map_or(100, |t| super::font_text_width(font, &t)));
        }
    } else {
        widest = 100;
    }
    (widest + lead(h, 0) + 12).clamp(40, 400)
}

/// Icon view: the cell size.
fn icon_cell(h: u64) -> (i32, i32) {
    if let Some(s) = lv(h).map(|l| l.spacing).filter(|s| s.0 > 0 && s.1 > 0) {
        return s;
    }
    let (iw, ih) = image_size(h, LVSIL_NORMAL).unwrap_or((32, 32));
    ((iw + 43).max(75), ih + 2 * line(h) + 12)
}

/// Cells per row (icon views) or rows per column (list view).
fn per_line(h: u64) -> usize {
    let a = area(h);
    match view(h) {
        LVS_LIST => (a.h / row_height(h)).max(1) as usize,
        LVS_SMALLICON => (a.w / cell_width(h)).max(1) as usize,
        LVS_REPORT => 1,
        _ => (a.w / icon_cell(h).0).max(1) as usize,
    }
}

/// The step from one scroll line to the next, in pixels.
fn line_step(h: u64) -> i32 {
    match view(h) {
        LVS_LIST => cell_width(h),
        LVS_REPORT | LVS_SMALLICON => row_height(h),
        _ => icon_cell(h).1,
    }
}

/// Scroll lines (rows or list columns) the area shows whole.
fn page(h: u64) -> usize {
    let a = area(h);
    let room = if view(h) == LVS_LIST { a.w } else { a.h };
    (room / line_step(h).max(1)).max(1) as usize
}

fn lines(h: u64) -> usize {
    let n = count(h);
    match view(h) {
        LVS_REPORT => n,
        _ => n.div_ceil(per_line(h)),
    }
}

/// Item `i`'s line (row or list column) and place in it.
fn cell(h: u64, i: usize) -> (usize, usize) {
    match view(h) {
        LVS_REPORT => (i, 0),
        _ => {
            let per = per_line(h);
            (i / per, i % per)
        }
    }
}

/// Total width of the report columns.
fn columns_width(h: u64) -> i32 {
    let Some(hd) = lv(h).map(|l| l.header) else { return 0 };
    hdr::layout(hd).last().map_or(0, |(_, r)| r.right())
}

/// The bounds of item `i`, in client coordinates.
fn bounds(h: u64, i: usize) -> Rect {
    let a = area(h);
    let top = lv(h).map_or(0, |l| l.top) as i32;
    let (line_no, place) = cell(h, i);
    let rh = row_height(h);
    match view(h) {
        LVS_REPORT => {
            let xs = lv(h).map_or(0, |l| l.xscroll);
            Rect::new(-xs, a.y + (line_no as i32 - top) * rh, columns_width(h), rh)
        }
        LVS_LIST => {
            let cw = cell_width(h);
            Rect::new((line_no as i32 - top) * cw, a.y + place as i32 * rh, cw, rh)
        }
        LVS_SMALLICON => {
            let cw = cell_width(h);
            if let Some((x, y)) = lv(h).and_then(|l| l.items.get(i)).and_then(|it| it.pos) {
                return Rect::new(x, y - top * rh, cw, rh);
            }
            Rect::new(place as i32 * cw, a.y + (line_no as i32 - top) * rh, cw, rh)
        }
        _ => {
            let (cw, ch) = icon_cell(h);
            if let Some((x, y)) = lv(h).and_then(|l| l.items.get(i)).and_then(|it| it.pos) {
                return Rect::new(x, y - top * ch, cw, ch);
            }
            Rect::new(place as i32 * cw, a.y + (line_no as i32 - top) * ch, cw, ch)
        }
    }
}

/// The icon and label rectangles of item `i` (the label of the first
/// column in report view).
fn parts(h: u64, i: usize) -> (Rect, Rect) {
    let b = bounds(h, i);
    if view(h) == LVS_LIST || view(h) == LVS_SMALLICON || view(h) == LVS_REPORT {
        let first_w =
            if view(h) == LVS_REPORT { sub_rect(h, i, 0).map_or(0, |r| r.w) } else { b.w };
        let x0 = if view(h) == LVS_REPORT { sub_rect(h, i, 0).map_or(b.x, |r| r.x) } else { b.x };
        let l = lead(h, i);
        let iw = image_size(h, LVSIL_SMALL).map_or(0, |s| s.0);
        let icon = Rect::new(x0 + l - iw - 2, b.y, iw, b.h);
        let label = Rect::new(x0 + l, b.y, (first_w - l).max(0), b.h);
        return (icon, label);
    }
    let (iw, ih) = image_size(h, LVSIL_NORMAL).unwrap_or((32, 32));
    let icon = Rect::new(b.x + (b.w - iw) / 2, b.y + 2, iw, ih);
    let label = Rect::new(b.x + 2, b.y + ih + 4, b.w - 4, b.h - ih - 6);
    (icon, label)
}

/// Report view: the rectangle of column `col` in item `i`'s row.
fn sub_rect(h: u64, i: usize, col: usize) -> Option<Rect> {
    let hd = lv(h)?.header;
    let r = hdr::item_rect(hd, col)?;
    let b = bounds(h, i);
    Some(Rect::new(r.x + b.x, b.y, r.w, b.h))
}

/// The check box (or state image) of item `i`, if it shows one.
fn check_rect(h: u64, i: usize) -> Option<Rect> {
    let checks = lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0);
    let state_w = image_size(h, LVSIL_STATE).map(|s| s.0);
    if !checks && state_w.is_none() {
        return None;
    }
    let (icon, label) = parts(h, i);
    if view(h) == LVS_ICON_VIEW {
        return Some(Rect::new(icon.x - 16, icon.y, 16, 16));
    }
    let w = if checks { 16 } else { state_w.unwrap_or(16) };
    let x0 = label.x - (lead(h, i) - 2);
    Some(Rect::new(x0, label.y + (label.h - 16) / 2, w, 16))
}

const LVS_ICON_VIEW: u32 = 0;

/// Which item, part and column are at (x, y).
fn hit(h: u64, x: i32, y: i32) -> (Option<usize>, u32, usize) {
    let a = area(h);
    let n = count(h);
    if y < a.y {
        return (None, LVHT_ABOVE, 0);
    }
    if y >= a.bottom() && view(h) != LVS_LIST {
        return (None, LVHT_BELOW, 0);
    }
    if x < 0 {
        return (None, LVHT_TOLEFT, 0);
    }
    if x >= a.right() {
        return (None, LVHT_TORIGHT, 0);
    }
    // Only the visible lines can be under the pointer.
    let top = lv(h).map_or(0, |l| l.top);
    let per = per_line(h);
    let first = if view(h) == LVS_REPORT { top } else { top * per };
    let last = (first + (page(h) + 1) * per).min(n);
    let positioned =
        !owner_data(h) && lv(h).is_some_and(|l| l.items.iter().any(|it| it.pos.is_some()));
    let range: Vec<usize> = if positioned { (0..n).collect() } else { (first..last).collect() };
    for i in range {
        let b = bounds(h, i);
        if !b.contains(x, y) {
            continue;
        }
        let (icon, label) = parts(h, i);
        let mut col = 0;
        if view(h) == LVS_REPORT {
            let hd = lv(h).map_or(0, |l| l.header);
            let xs = lv(h).map_or(0, |l| l.xscroll);
            if let Some((c, _)) =
                hdr::layout(hd).into_iter().find(|(_, r)| x + xs >= r.x && x + xs < r.right())
            {
                col = c;
            }
        }
        if check_rect(h, i).is_some_and(|r| r.contains(x, y)) && col == 0 {
            return (Some(i), LVHT_ONITEMSTATEICON, col);
        }
        if icon.contains(x, y) && col == 0 {
            return (Some(i), LVHT_ONITEMICON, col);
        }
        let full = lv(h).is_some_and(|l| l.ex & LVS_EX_FULLROWSELECT != 0);
        if view(h) == LVS_REPORT && col != 0 {
            // Outside the first column the row counts only with full
            // row select; sub-item hit tests still name the column.
            return (
                if full { Some(i) } else { None },
                if full { LVHT_ONITEMLABEL } else { LVHT_NOWHERE },
                col,
            );
        }
        if label.contains(x, y) || view(h) != LVS_REPORT || full {
            return (Some(i), LVHT_ONITEMLABEL, col);
        }
        return (None, LVHT_NOWHERE, col);
    }
    (None, LVHT_NOWHERE, 0)
}

// ---- Scrolling ---------------------------------------------------------------

fn scroll_bar(h: u64) -> u32 {
    if view(h) == LVS_LIST { scroll::SB_HORZ } else { scroll::SB_VERT }
}

fn update_scroll(h: u64) {
    if controls::style(h) & LVS_NOSCROLL != 0 {
        return;
    }
    let total = lines(h);
    let pg = page(h);
    let bar = scroll_bar(h);
    let other = if bar == scroll::SB_VERT { scroll::SB_HORZ } else { scroll::SB_VERT };
    let top = lv(h).map_or(0, |l| l.top);
    let mask = scroll::SIF_RANGE | scroll::SIF_PAGE | scroll::SIF_POS;
    scroll::set(
        h,
        bar,
        mask,
        scroll::Values { min: 0, max: total as i32 - 1, page: pg as u32, pos: top as i32 },
        true,
    );
    if view(h) == LVS_REPORT {
        let w = columns_width(h);
        let xs = lv(h).map_or(0, |l| l.xscroll);
        let room = client(h).w;
        scroll::set(
            h,
            other,
            mask,
            scroll::Values { min: 0, max: w - 1, page: room.max(0) as u32, pos: xs },
            true,
        );
    } else {
        scroll::set(h, other, mask, scroll::Values { min: 0, max: 0, page: 0, pos: 0 }, true);
    }
}

fn scroll_to(h: u64, to: i64) {
    let last = lines(h).saturating_sub(page(h)) as i64;
    let to = to.clamp(0, last.max(0)) as usize;
    let Some(l) = lv(h) else { return };
    if l.top != to {
        l.top = to;
        user::invalidate(h, None, true);
    }
    update_scroll(h);
}

fn scroll_x(h: u64, to: i32) {
    let room = client(h).w;
    let max = (columns_width(h) - room).max(0);
    let to = to.clamp(0, max);
    let Some(l) = lv(h) else { return };
    if l.xscroll != to {
        l.xscroll = to;
        place_header(h);
        user::invalidate(h, None, true);
    }
    update_scroll(h);
}

/// Scrolls so that item `i` is visible (whole unless `partial`).
fn ensure_visible(h: u64, i: usize, partial: bool) {
    if i >= count(h) {
        return;
    }
    let (line_no, _) = cell(h, i);
    let top = lv(h).map_or(0, |l| l.top);
    let pg = page(h);
    let _ = partial;
    if line_no < top {
        scroll_to(h, line_no as i64);
    } else if line_no >= top + pg {
        scroll_to(h, (line_no + 1 - pg) as i64);
    }
}

fn on_scroll(h: u64, msg: u32, wparam: u64) {
    let vertical = msg == wm::VSCROLL;
    let code = (wparam & 0xffff) as u32;
    if view(h) == LVS_REPORT && !vertical {
        let xs = lv(h).map_or(0, |l| l.xscroll);
        let room = client(h).w;
        let to = match code {
            scroll::SB_LINEUP => xs - 20,
            scroll::SB_LINEDOWN => xs + 20,
            scroll::SB_PAGEUP => xs - room,
            scroll::SB_PAGEDOWN => xs + room,
            scroll::SB_THUMBTRACK | scroll::SB_THUMBPOSITION => (wparam >> 16) as u16 as i32,
            scroll::SB_TOP => 0,
            scroll::SB_BOTTOM => i32::MAX / 2,
            _ => xs,
        };
        scroll_x(h, to);
        return;
    }
    if (scroll_bar(h) == scroll::SB_VERT) != vertical {
        return;
    }
    let top = lv(h).map_or(0, |l| l.top) as i64;
    let pg = page(h) as i64;
    let to = match code {
        scroll::SB_LINEUP => top - 1,
        scroll::SB_LINEDOWN => top + 1,
        scroll::SB_PAGEUP => top - pg,
        scroll::SB_PAGEDOWN => top + pg,
        scroll::SB_THUMBTRACK | scroll::SB_THUMBPOSITION => (wparam >> 16) as u16 as i64,
        scroll::SB_TOP => 0,
        scroll::SB_BOTTOM => lines(h) as i64,
        _ => top,
    };
    scroll_to(h, to);
}

/// Places the header over the report columns, scrolled with them.
fn place_header(h: u64) {
    let Some(hd) = lv(h).map(|l| l.header).filter(|&x| x != 0) else { return };
    let show = view(h) == LVS_REPORT && controls::style(h) & LVS_NOCOLUMNHEADER == 0;
    user::show(hd, show);
    if !show {
        return;
    }
    let xs = lv(h).map_or(0, |l| l.xscroll);
    let w = client(h).w.max(columns_width(h) - xs) + xs;
    user::set_rect(hd, Some((-xs, 0)), Some((w, hdr::height(hd))));
}

fn relayout(h: u64) {
    place_header(h);
    let last = lines(h).saturating_sub(page(h));
    if let Some(l) = lv(h)
        && l.top > last
    {
        l.top = last;
    }
    update_scroll(h);
    user::invalidate(h, None, true);
}

// ---- Selection ---------------------------------------------------------------

/// Changes the state bits `mask` of item `i` to `new`, asking the parent
/// first; returns whether the state changed.
fn change(h: u64, i: usize, new: u32, mask: u32) -> bool {
    let old = state_of(h, i);
    let next = (old & !mask) | (new & mask);
    if next == old {
        return false;
    }
    let od = owner_data(h);
    if !od && notify_lv(h, LVN_ITEMCHANGING, i as i32, 0, next, old, LVIF_STATE, (0, 0)) != 0 {
        return false;
    }
    store_state(h, i, next);
    if next & LVIS_FOCUSED != 0
        && let Some(l) = lv(h)
    {
        l.mark = l.mark.or(Some(i));
    }
    redraw_item(h, i);
    notify_lv(h, LVN_ITEMCHANGED, i as i32, 0, next, old, LVIF_STATE, (0, 0));
    true
}

fn redraw_item(h: u64, i: usize) {
    let b = bounds(h, i);
    let c = client(h);
    user::invalidate(h, Some(Rect::new(0, b.y, c.w, b.h).union_or(b)), true);
}

trait UnionOr {
    fn union_or(self, other: Rect) -> Rect;
}

impl UnionOr for Rect {
    /// The smallest rectangle holding both.
    fn union_or(self, o: Rect) -> Rect {
        let x = self.x.min(o.x);
        let y = self.y.min(o.y);
        Rect::new(x, y, self.right().max(o.right()) - x, self.bottom().max(o.bottom()) - y)
    }
}

/// The items whose state has any of the bits `mask`.
fn with_state(h: u64, mask: u32) -> Vec<usize> {
    if owner_data(h) {
        return lv(h)
            .map(|l| {
                l.virtual_states.iter().filter(|(_, s)| *s & mask != 0).map(|(i, _)| *i).collect()
            })
            .unwrap_or_default();
    }
    lv(h)
        .map(|l| {
            l.items
                .iter()
                .enumerate()
                .filter(|(_, it)| it.state & mask != 0)
                .map(|(i, _)| i)
                .collect()
        })
        .unwrap_or_default()
}

fn focused(h: u64) -> Option<usize> {
    with_state(h, LVIS_FOCUSED).first().copied()
}

/// `LVM_SETITEMSTATE` for one item, or all of them.
fn set_state(h: u64, i: Option<usize>, state: u32, mask: u32) {
    let targets: Vec<usize> = match i {
        Some(i) => vec![i],
        None => (0..count(h)).collect(),
    };
    for t in targets {
        if mask & state & LVIS_FOCUSED != 0 {
            for f in with_state(h, LVIS_FOCUSED) {
                if f != t {
                    change(h, f, 0, LVIS_FOCUSED);
                }
            }
        }
        if mask & state & LVIS_SELECTED != 0 && controls::style(h) & LVS_SINGLESEL != 0 {
            for s in with_state(h, LVIS_SELECTED) {
                if s != t {
                    change(h, s, 0, LVIS_SELECTED);
                }
            }
        }
        change(h, t, state, mask);
    }
}

/// Selects only item `i` and gives it the focus.
fn select_only(h: u64, i: usize) {
    for s in with_state(h, LVIS_SELECTED) {
        if s != i {
            change(h, s, 0, LVIS_SELECTED);
        }
    }
    set_state(h, Some(i), LVIS_SELECTED | LVIS_FOCUSED, LVIS_SELECTED | LVIS_FOCUSED);
    if let Some(l) = lv(h) {
        l.mark = Some(i);
    }
}

fn select_range(h: u64, to: usize, keep: bool) {
    let mark = lv(h).and_then(|l| l.mark).unwrap_or(to);
    if controls::style(h) & LVS_SINGLESEL != 0 {
        select_only(h, to);
        return;
    }
    let (a, b) = (mark.min(to), mark.max(to));
    if !keep {
        for s in with_state(h, LVIS_SELECTED) {
            if s < a || s > b {
                change(h, s, 0, LVIS_SELECTED);
            }
        }
    }
    for k in a..=b {
        change(h, k, LVIS_SELECTED, LVIS_SELECTED);
    }
    set_state(h, Some(to), LVIS_FOCUSED, LVIS_FOCUSED);
    if let Some(l) = lv(h) {
        l.mark = Some(mark);
    }
}

fn move_focus(h: u64, i: usize) {
    set_state(h, Some(i), LVIS_FOCUSED, LVIS_FOCUSED);
}

fn toggle_check(h: u64, i: usize) {
    let s = state_of(h, i) & LVIS_STATEIMAGEMASK;
    let next = if s == 0x2000 { 0x1000 } else { 0x2000 };
    change(h, i, next, LVIS_STATEIMAGEMASK);
}

// ---- Painting ----------------------------------------------------------------

/// `s` shortened with an ellipsis to fit `room` pixels.
fn fit(dc: u64, s: &str, room: i32) -> String {
    if width_of(dc, s) <= room {
        return s.into();
    }
    let mut out: String = s.into();
    while !out.is_empty() {
        out.pop();
        let t = alloc::format!("{out}...");
        if width_of(dc, &t) <= room {
            return t;
        }
    }
    String::new()
}

/// Sends `NM_CUSTOMDRAW`; returns the answer and the colours (pixels)
/// the program chose.
#[allow(clippy::too_many_arguments)]
fn custom_draw(
    h: u64,
    stage: u32,
    dc: u64,
    r: Rect,
    item: u64,
    state: u32,
    sub: i32,
    colours: (u32, u32),
) -> (i64, u32, u32) {
    let mut b = [0u8; 136];
    put32(&mut b, 24, stage);
    put64(&mut b, 32, dc);
    put32(&mut b, 40, r.x as u32);
    put32(&mut b, 44, r.y as u32);
    put32(&mut b, 48, r.right() as u32);
    put32(&mut b, 52, r.bottom() as u32);
    put64(&mut b, 56, item);
    put32(&mut b, 64, state);
    if stage & CDDS_ITEM != 0 {
        put64(&mut b, 72, lparam_of(h, item as usize));
    }
    put32(&mut b, 80, gdi::colorref(colours.0));
    put32(&mut b, 84, if colours.1 == CLR_NONE { CLR_NONE } else { gdi::colorref(colours.1) });
    put32(&mut b, 88, sub as u32);
    let r = super::notify_parent(h, NM_CUSTOMDRAW, &mut b);
    let fg = get32(&b, 80);
    let bg = get32(&b, 84);
    let conv = |c: u32, d: u32| {
        if c == CLR_DEFAULT {
            d
        } else if c == CLR_NONE {
            CLR_NONE
        } else {
            gdi::pixel(c)
        }
    };
    (r, conv(fg, colours.0), conv(bg, colours.1))
}

fn draw_check(dc: u64, r: Rect, checked: bool) {
    let b = Rect::new(r.x + 2, r.y + 2, 13, 13);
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

struct Look {
    fg: u32,
    bg: u32,
    sel_fg: u32,
    sel_bg: u32,
    focus: bool,
}

/// Paints the lead (check box, state image, icon) and label of item `i`
/// in its first column or cell; `fg` and `bg` are the label colours.
fn paint_label(h: u64, dc: u64, i: usize, selected: bool, look: &Look, fg: u32, bg: u32) {
    let (icon, label) = parts(h, i);
    let st = state_of(h, i);
    if let Some(c) = check_rect(h, i) {
        let checks = lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0);
        let index = ((st & LVIS_STATEIMAGEMASK) >> 12) as i32;
        let state_list = lv(h).map_or(0, |l| l.images[LVSIL_STATE]);
        if checks && imagelist::get(state_list).is_none() {
            draw_check(dc, c, index == 2);
        } else if index > 0 {
            imagelist::draw(
                state_list,
                index - 1,
                dc,
                c.x,
                c.y,
                ILD_TRANSPARENT,
                CLR_DEFAULT,
                CLR_NONE,
                false,
            );
        }
    }
    let big = view(h) == LVS_ICON_VIEW;
    let list = lv(h).map_or(0, |l| l.images[if big { LVSIL_NORMAL } else { LVSIL_SMALL }]);
    if imagelist::get(list).is_some() {
        let image = image_of(h, i, 0);
        let lh = imagelist::get(list).map_or(16, |l| l.h);
        let y = if big { icon.y } else { icon.y + (icon.h - lh) / 2 };
        imagelist::draw(
            list,
            image,
            dc,
            icon.x,
            y,
            ILD_TRANSPARENT,
            CLR_DEFAULT,
            CLR_NONE,
            selected && look.focus,
        );
    }
    let text = text_of(h, i, 0);
    let lh = controls::line_height(dc);
    if big {
        let t = fit(dc, &text, label.w);
        let tw = width_of(dc, &t);
        let tr = Rect::new(label.x + (label.w - tw) / 2 - 2, label.y, tw + 4, lh + 2);
        if bg != CLR_NONE {
            fill(dc, tr, bg);
        }
        draw(dc, tr.x + 2, tr.y + 1, &t, fg);
        return;
    }
    let t = fit(dc, &text, label.w - 4);
    let full = view(h) == LVS_REPORT && lv(h).is_some_and(|l| l.ex & LVS_EX_FULLROWSELECT != 0);
    if bg != CLR_NONE && !full {
        let tw = if view(h) == LVS_REPORT { label.w } else { width_of(dc, &t) + 4 };
        fill(dc, Rect::new(label.x, label.y, tw, label.h), bg);
    }
    draw(dc, label.x + 2, label.y + (label.h - lh) / 2, &t, fg);
}

fn paint(h: u64) {
    let dc = begin_paint(h);
    let c = client(h);
    let (bk, text, text_bk, ex) =
        lv(h).map_or((WHITE, TEXT, CLR_NONE, 0), |l| (l.bk, l.text, l.text_bk, l.ex));
    if bk != CLR_NONE {
        fill(dc, c, bk);
    }
    let has_focus = user::focus() == h;
    let always = controls::style(h) & LVS_SHOWSELALWAYS != 0;
    let look = Look {
        fg: text,
        bg: text_bk,
        sel_fg: if has_focus { WHITE } else { TEXT },
        sel_bg: if has_focus { ACCENT } else { SEL_INACTIVE },
        focus: has_focus,
    };
    let (pre, _, _) = custom_draw(h, CDDS_PREPAINT, dc, c, 0, 0, 0, (look.fg, look.bg));
    if pre & CDRF_SKIPDEFAULT != 0 {
        gdi::delete(dc);
        return;
    }
    let per_item = pre & CDRF_NOTIFYITEMDRAW != 0;
    let n = count(h);
    let top = lv(h).map_or(0, |l| l.top);
    let per = per_line(h);
    let positioned =
        !owner_data(h) && lv(h).is_some_and(|l| l.items.iter().any(|it| it.pos.is_some()));
    let (first, last) = if positioned {
        (0, n)
    } else {
        let first = if view(h) == LVS_REPORT { top } else { top * per };
        (first.min(n), (first + (page(h) + 1) * per).min(n))
    };
    let report = view(h) == LVS_REPORT;
    let hd = lv(h).map_or(0, |l| l.header);
    let layout = if report { hdr::layout(hd) } else { Vec::new() };
    let cols: Vec<Column> = lv(h).map(|l| l.cols.clone()).unwrap_or_default();
    let full = ex & LVS_EX_FULLROWSELECT != 0;
    let a = area(h);
    for i in first..last {
        let b = bounds(h, i);
        if b.bottom() <= a.y || b.y >= a.bottom() || b.right() <= 0 || b.x >= c.w {
            continue;
        }
        let st = state_of(h, i);
        let selected = st & LVIS_SELECTED != 0 && (has_focus || always);
        let (mut fg, mut bg) =
            if selected { (look.sel_fg, look.sel_bg) } else { (look.fg, look.bg) };
        let mut per_sub = false;
        if per_item {
            let mut cd_state = 0;
            if selected {
                cd_state |= CDIS_SELECTED;
            }
            if st & LVIS_FOCUSED != 0 && has_focus {
                cd_state |= CDIS_FOCUS;
            }
            let (r, f, k) =
                custom_draw(h, CDDS_ITEM | CDDS_PREPAINT, dc, b, i as u64, cd_state, 0, (fg, bg));
            if r & CDRF_SKIPDEFAULT != 0 {
                continue;
            }
            (fg, bg) = (f, k);
            per_sub = r & CDRF_NOTIFYSUBITEMDRAW != 0 && report;
        }
        if report && full && bg != CLR_NONE {
            fill(dc, Rect::new(b.x, b.y, b.w, b.h), bg);
        }
        if report {
            for (col, r) in &layout {
                let rect = Rect::new(r.x + b.x, b.y, r.w, b.h);
                let sub = cols.get(*col).map_or(*col, |c| c.sub);
                let (mut sfg, mut sbg) = (fg, bg);
                if per_sub {
                    let (r, f, k) = custom_draw(
                        h,
                        CDDS_ITEM | CDDS_SUBITEM | CDDS_PREPAINT,
                        dc,
                        rect,
                        i as u64,
                        0,
                        sub as i32,
                        (fg, bg),
                    );
                    if r & CDRF_SKIPDEFAULT != 0 {
                        continue;
                    }
                    (sfg, sbg) = (f, k);
                }
                if sub == 0 {
                    paint_label(
                        h,
                        dc,
                        i,
                        selected,
                        &look,
                        sfg,
                        if full && sbg == bg { CLR_NONE } else { sbg },
                    );
                    continue;
                }
                if !selected || !full {
                    // Sub-items are not highlighted without full row
                    // select.
                    (sfg, sbg) = if per_sub { (sfg, sbg) } else { (look.fg, look.bg) };
                    if sbg != CLR_NONE {
                        fill(dc, rect, sbg);
                    }
                }
                let mut x = rect.x + 6;
                if ex & LVS_EX_SUBITEMIMAGES != 0 {
                    let small = lv(h).map_or(0, |l| l.images[LVSIL_SMALL]);
                    let image = image_of(h, i, sub);
                    if image >= 0
                        && let Some(l) = imagelist::get(small)
                    {
                        let (lw, lh) = (l.w, l.h);
                        imagelist::draw(
                            small,
                            image,
                            dc,
                            x,
                            rect.y + (rect.h - lh) / 2,
                            ILD_TRANSPARENT,
                            CLR_DEFAULT,
                            CLR_NONE,
                            false,
                        );
                        x += lw + 2;
                    }
                }
                let t = fit(dc, &text_of(h, i, sub), rect.right() - 6 - x);
                let tw = width_of(dc, &t);
                let fmt = cols.get(*col).map_or(0, |c| c.fmt);
                let tx = match fmt & LVCFMT_JUSTIFYMASK {
                    LVCFMT_RIGHT => rect.right() - 6 - tw,
                    LVCFMT_CENTER => x + (rect.right() - 6 - x - tw) / 2,
                    _ => x,
                };
                draw(dc, tx.max(x), rect.y + (rect.h - controls::line_height(dc)) / 2, &t, sfg);
            }
            if ex & LVS_EX_GRIDLINES != 0 {
                fill(dc, Rect::new(0, b.bottom() - 1, c.w, 1), GRID);
            }
        } else {
            paint_label(h, dc, i, selected, &look, fg, bg);
        }
        if st & LVIS_FOCUSED != 0 && has_focus {
            let fr = if report && !full { parts(h, i).1 } else { b };
            frame(dc, fr, GRAY_TEXT);
        }
    }
    if report && ex & LVS_EX_GRIDLINES != 0 {
        let xs = lv(h).map_or(0, |l| l.xscroll);
        for (_, r) in &layout {
            fill(dc, Rect::new(r.right() - 1 - xs, a.y, 1, a.h), GRID);
        }
    }
    if pre & CDRF_NOTIFYPOSTPAINT != 0 {
        custom_draw(h, CDDS_POSTPAINT, dc, c, 0, 0, 0, (look.fg, look.bg));
    }
    gdi::delete(dc);
}

// ---- Keyboard and mouse ------------------------------------------------------

/// The item a navigation key moves the focus to, from `cur`.
fn neighbour(h: u64, cur: usize, key: u32) -> Option<usize> {
    let n = count(h);
    if n == 0 {
        return None;
    }
    let per = per_line(h) as i64;
    let pg = page(h) as i64;
    let c = cur as i64;
    let to = match (view(h), key) {
        (_, vk::HOME) => 0,
        (_, vk::END) => n as i64 - 1,
        (LVS_REPORT, vk::UP) => c - 1,
        (LVS_REPORT, vk::DOWN) => c + 1,
        (LVS_REPORT, vk::PRIOR) => c - (pg - 1).max(1),
        (LVS_REPORT, vk::NEXT) => c + (pg - 1).max(1),
        (LVS_LIST, vk::UP) => c - 1,
        (LVS_LIST, vk::DOWN) => c + 1,
        (LVS_LIST, vk::LEFT) => c - per,
        (LVS_LIST, vk::RIGHT) => c + per,
        (LVS_LIST, vk::PRIOR) => c - per * (pg - 1).max(1),
        (LVS_LIST, vk::NEXT) => c + per * (pg - 1).max(1),
        (LVS_REPORT | LVS_LIST, _) => return None,
        (_, vk::LEFT) => c - 1,
        (_, vk::RIGHT) => c + 1,
        (_, vk::UP) => c - per,
        (_, vk::DOWN) => c + per,
        (_, vk::PRIOR) => c - per * (pg - 1).max(1),
        (_, vk::NEXT) => c + per * (pg - 1).max(1),
        _ => return None,
    };
    Some(to.clamp(0, n as i64 - 1) as usize)
}

fn key_down(h: u64, key: u32) {
    let mut b = [0u8; 32];
    b[24..26].copy_from_slice(&(key as u16).to_le_bytes());
    super::notify_parent(h, LVN_KEYDOWN, &mut b);
    let n = count(h);
    if n == 0 {
        return;
    }
    let ctrl = user::key_down(vk::CONTROL);
    let shift = user::key_down(vk::SHIFT);
    let cur = focused(h);
    match key {
        vk::SPACE => {
            let Some(i) = cur else { return };
            if lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0) && !ctrl {
                toggle_check(h, i);
            } else if ctrl {
                let on = state_of(h, i) & LVIS_SELECTED == 0;
                set_state(h, Some(i), if on { LVIS_SELECTED } else { 0 }, LVIS_SELECTED);
                if let Some(l) = lv(h) {
                    l.mark = Some(i);
                }
            } else {
                select_only(h, i);
            }
        }
        vk::RETURN => {
            notify_plain(h, NM_RETURN);
            if cur.is_some() || !with_state(h, LVIS_SELECTED).is_empty() {
                notify_activate(h, LVN_ITEMACTIVATE, cur, 0, (0, 0));
            }
        }
        0x41 if ctrl && controls::style(h) & LVS_SINGLESEL == 0 => {
            // Ctrl+A selects everything.
            set_state(h, None, LVIS_SELECTED, LVIS_SELECTED);
        }
        _ => {
            let Some(to) = (match cur {
                Some(c) => neighbour(h, c, key),
                None if matches!(
                    key,
                    vk::UP
                        | vk::DOWN
                        | vk::LEFT
                        | vk::RIGHT
                        | vk::HOME
                        | vk::END
                        | vk::PRIOR
                        | vk::NEXT
                ) =>
                {
                    Some(0)
                }
                None => None,
            }) else {
                if view(h) == LVS_REPORT && matches!(key, vk::LEFT | vk::RIGHT) {
                    let xs = lv(h).map_or(0, |l| l.xscroll);
                    scroll_x(h, xs + if key == vk::LEFT { -20 } else { 20 });
                }
                return;
            };
            if shift {
                select_range(h, to, ctrl);
            } else if ctrl {
                move_focus(h, to);
            } else {
                select_only(h, to);
            }
            ensure_visible(h, to, false);
        }
    }
}

/// Type-ahead: selects the next item whose label starts with the typed
/// characters.
fn type_char(h: u64, ch: char) {
    if ch.is_control() {
        return;
    }
    let now = user::now();
    let Some(l) = lv(h) else { return };
    if now.saturating_sub(l.search_at) > SEARCH_MS {
        l.search.clear();
    }
    l.search_at = now;
    l.search.extend(ch.to_lowercase());
    let wanted = l.search.clone();
    let n = count(h);
    if n == 0 {
        return;
    }
    let start = focused(h).unwrap_or(0);
    // A repeated single character steps through the matches.
    let repeat = wanted.chars().count() == 1;
    let from = if repeat { start + 1 } else { start };
    for k in 0..n {
        let i = (from + k) % n;
        if text_of(h, i, 0).to_lowercase().starts_with(&wanted) {
            select_only(h, i);
            ensure_visible(h, i, false);
            return;
        }
    }
}

fn button_down(h: u64, x: i32, y: i32, right: bool) {
    if user::focus() != h {
        user::set_focus(h);
    }
    let (item, flags, _) = hit(h, x, y);
    let ctrl = user::key_down(vk::CONTROL);
    let shift = user::key_down(vk::SHIFT);
    let mut select_on_up = false;
    match item {
        Some(i) if flags == LVHT_ONITEMSTATEICON && !right => {
            if lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0) {
                toggle_check(h, i);
            }
        }
        Some(i) if right => {
            if state_of(h, i) & LVIS_SELECTED == 0 {
                select_only(h, i);
            } else {
                move_focus(h, i);
            }
        }
        Some(i) if shift => select_range(h, i, ctrl),
        Some(i) if ctrl => {
            let on = state_of(h, i) & LVIS_SELECTED == 0;
            set_state(
                h,
                Some(i),
                if on { LVIS_SELECTED | LVIS_FOCUSED } else { LVIS_FOCUSED },
                LVIS_SELECTED | LVIS_FOCUSED,
            );
            if let Some(l) = lv(h) {
                l.mark = Some(i);
            }
        }
        Some(i) => {
            if state_of(h, i) & LVIS_SELECTED != 0 && with_state(h, LVIS_SELECTED).len() > 1 {
                move_focus(h, i);
                select_on_up = true;
            } else {
                select_only(h, i);
            }
        }
        None if !ctrl && !right => {
            for s in with_state(h, LVIS_SELECTED) {
                change(h, s, 0, LVIS_SELECTED);
            }
        }
        None => {}
    }
    if let Some(i) = item {
        ensure_visible(h, i, true);
    }
    if let Some(l) = lv(h) {
        l.press = Some(Press { item, x, y, dragged: false, select_on_up, right });
    }
    user::set_capture(h);
}

fn mouse_move(h: u64, x: i32, y: i32) {
    let Some(p) = lv(h).and_then(|l| l.press.as_mut()) else { return };
    if p.dragged || ((x - p.x).abs() <= DRAG && (y - p.y).abs() <= DRAG) {
        return;
    }
    p.dragged = true;
    let (item, px, py, right) = (p.item, p.x, p.y, p.right);
    if let Some(i) = item {
        if user::capture() == h {
            user::set_capture(0);
        }
        let code = if right { LVN_BEGINDRAG - 2 } else { LVN_BEGINDRAG }; // LVN_BEGINRDRAG is -111
        notify_lv(h, code, i as i32, 0, 0, 0, 0, (px, py));
    }
}

fn button_up(h: u64, x: i32, y: i32, right: bool) {
    let Some(p) = lv(h).and_then(|l| l.press.take()) else { return };
    if user::capture() == h {
        user::set_capture(0);
    }
    if p.dragged {
        return;
    }
    if p.select_on_up
        && let Some(i) = p.item
    {
        select_only(h, i);
    }
    let (item, _, sub) = hit(h, x, y);
    let item = item.filter(|i| Some(*i) == p.item);
    if right {
        notify_activate(h, NM_RCLICK, item, sub as i32, (x, y));
        // As DefWindowProc does, offer the context menu.
        let (sx, sy) = user::client_to_screen(h);
        let at = user::make_lparam(x + sx, y + sy);
        user::send(h, 0x007b, h, at, true);
        return;
    }
    notify_activate(h, NM_CLICK, item, sub as i32, (x, y));
    if item.is_some() && lv(h).is_some_and(|l| l.ex & LVS_EX_ONECLICKACTIVATE != 0) {
        notify_activate(h, LVN_ITEMACTIVATE, item, sub as i32, (x, y));
    }
}

fn double_click(h: u64, x: i32, y: i32) {
    let (item, flags, sub) = hit(h, x, y);
    if flags == LVHT_ONITEMSTATEICON && item.is_some() {
        // A double click on a check box is two clicks.
        button_down(h, x, y, false);
        return;
    }
    notify_activate(h, NM_DBLCLK, item, sub as i32, (x, y));
    if item.is_some() {
        notify_activate(h, LVN_ITEMACTIVATE, item, sub as i32, (x, y));
    }
}

// ---- Items -------------------------------------------------------------------

/// The fields of an `LVITEM`.
struct Fields {
    mask: u32,
    item: i32,
    sub: i32,
    state: u32,
    state_mask: u32,
    text_ptr: u64,
    text_cap: usize,
    image: i32,
    lparam: u64,
    indent: i32,
}

/// Reads an `LVITEM`.
///
/// # Safety
/// `p` points at an `LVITEM` (52 bytes or more).
unsafe fn read_fields(p: u64) -> Fields {
    // SAFETY: the caller promises an LVITEM.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 52) };
    Fields {
        mask: get32(b, 0),
        item: get32(b, 4) as i32,
        sub: get32(b, 8) as i32,
        state: get32(b, 12),
        state_mask: get32(b, 16),
        text_ptr: get64(b, 24),
        text_cap: get32(b, 32) as usize,
        image: get32(b, 36) as i32,
        lparam: get64(b, 40),
        indent: get32(b, 48) as i32,
    }
}

fn text_arg(p: u64, unicode: bool) -> Option<String> {
    if p == LPSTR_TEXTCALLBACK {
        None
    } else if p == 0 {
        Some(String::new())
    } else {
        Some(user::read_text(p, unicode))
    }
}

/// Where a new item with `text` goes in a sorted list view.
fn sorted_place(h: u64, text: &str) -> Option<usize> {
    let st = controls::style(h);
    let down = st & LVS_SORTDESCENDING != 0;
    if st & (LVS_SORTASCENDING | LVS_SORTDESCENDING) == 0 {
        return None;
    }
    let key = text.to_lowercase();
    let n = count(h);
    Some(
        (0..n)
            .find(|&i| {
                let t = text_of(h, i, 0).to_lowercase();
                if down { t < key } else { t > key }
            })
            .unwrap_or(n),
    )
}

fn insert_item(h: u64, p: u64, unicode: bool) -> i64 {
    if p == 0 || owner_data(h) {
        return -1;
    }
    // SAFETY: the program passes an LVITEM.
    let f = unsafe { read_fields(p) };
    if f.sub != 0 {
        return -1;
    }
    let mut it =
        Item { image: if f.mask & LVIF_IMAGE != 0 { f.image } else { 0 }, ..Item::default() };
    it.text =
        if f.mask & LVIF_TEXT != 0 { text_arg(f.text_ptr, unicode) } else { Some(String::new()) };
    if f.mask & LVIF_PARAM != 0 {
        it.lparam = f.lparam;
    }
    if f.mask & LVIF_INDENT != 0 {
        it.indent = f.indent;
    }
    let state = if f.mask & LVIF_STATE != 0 { f.state & f.state_mask } else { 0 };
    let n = count(h);
    let at = sorted_place(h, it.text.as_deref().unwrap_or(""))
        .unwrap_or((f.item.max(0) as usize).min(n));
    if lv(h).is_some_and(|l| l.ex & LVS_EX_CHECKBOXES != 0) && state & LVIS_STATEIMAGEMASK == 0 {
        it.state = 0x1000;
    }
    let Some(l) = lv(h) else { return -1 };
    l.items.insert(at, it);
    if let Some(m) = l.mark.as_mut()
        && *m >= at
    {
        *m += 1;
    }
    notify_lv(h, LVN_INSERTITEM, at as i32, 0, 0, 0, 0, (0, 0));
    if state != 0 {
        set_state(h, Some(at), state, f.state_mask);
    }
    update_scroll(h);
    user::invalidate(h, None, true);
    at as i64
}

fn delete_item(h: u64, i: usize) -> bool {
    if i >= count(h) {
        return false;
    }
    if !owner_data(h) {
        notify_lv(h, LVN_DELETEITEM, i as i32, 0, 0, 0, 0, (0, 0));
    }
    let od = owner_data(h);
    let Some(l) = lv(h) else { return false };
    if od {
        l.virtual_count -= 1;
        l.virtual_states = core::mem::take(&mut l.virtual_states)
            .into_iter()
            .filter(|(k, _)| *k != i)
            .map(|(k, s)| (if k > i { k - 1 } else { k }, s))
            .collect();
    } else if i < l.items.len() {
        l.items.remove(i);
    }
    l.mark = match l.mark {
        Some(m) if m == i => None,
        Some(m) if m > i => Some(m - 1),
        m => m,
    };
    relayout(h);
    true
}

fn delete_all(h: u64) {
    let n = count(h);
    if n == 0 {
        return;
    }
    if !owner_data(h) && notify_lv(h, LVN_DELETEALLITEMS, -1, 0, 0, 0, 0, (0, 0)) == 0 {
        for i in 0..n {
            notify_lv(h, LVN_DELETEITEM, i as i32, 0, 0, 0, 0, (0, 0));
        }
    }
    if let Some(l) = lv(h) {
        l.items.clear();
        l.virtual_count = 0;
        l.virtual_states.clear();
        l.mark = None;
        l.top = 0;
    }
    relayout(h);
}

fn get_item(h: u64, p: u64, unicode: bool) -> i64 {
    if p == 0 {
        return 0;
    }
    // SAFETY: the program passes an LVITEM.
    let f = unsafe { read_fields(p) };
    if f.item < 0 || f.item as usize >= count(h) {
        return 0;
    }
    let (i, sub) = (f.item as usize, f.sub.max(0) as usize);
    // SAFETY: as above.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 52) };
    if f.mask & LVIF_TEXT != 0 && f.text_ptr != 0 && f.text_cap > 0 {
        let stored_callback = !owner_data(h)
            && lv(h).and_then(|l| l.items.get(i)).is_some_and(|it| {
                if sub == 0 {
                    it.text.is_none()
                } else {
                    it.subs.get(sub - 1).is_some_and(|s| s.is_none())
                }
            });
        if stored_callback {
            put64(b, 24, LPSTR_TEXTCALLBACK);
        } else {
            user::write_text(&text_of(h, i, sub), f.text_ptr, f.text_cap, unicode);
        }
    }
    if f.mask & LVIF_IMAGE != 0 {
        let image = if owner_data(h) {
            image_of(h, i, sub)
        } else {
            lv(h).and_then(|l| l.items.get(i)).map_or(-1, |it| {
                if sub == 0 { it.image } else { it.sub_images.get(sub - 1).copied().unwrap_or(-1) }
            })
        };
        put32(b, 36, image as u32);
    }
    if sub == 0 {
        if f.mask & LVIF_PARAM != 0 {
            put64(b, 40, lparam_of(h, i));
        }
        if f.mask & LVIF_STATE != 0 {
            put32(b, 12, state_of(h, i) & f.state_mask);
        }
        if f.mask & LVIF_INDENT != 0 {
            put32(b, 48, lv(h).and_then(|l| l.items.get(i)).map_or(0, |it| it.indent) as u32);
        }
    }
    1
}

fn set_item(h: u64, f: &Fields, unicode: bool) -> i64 {
    if f.item < 0 || f.item as usize >= count(h) {
        return 0;
    }
    let (i, sub) = (f.item as usize, f.sub.max(0) as usize);
    if !owner_data(h) {
        let changes = f.mask & (LVIF_TEXT | LVIF_IMAGE | LVIF_PARAM | LVIF_INDENT);
        if changes != 0
            && sub == 0
            && notify_lv(h, LVN_ITEMCHANGING, i as i32, 0, 0, 0, changes, (0, 0)) != 0
        {
            return 0;
        }
        let Some(it) = lv(h).and_then(|l| l.items.get_mut(i)) else { return 0 };
        if f.mask & LVIF_TEXT != 0 {
            let t = text_arg(f.text_ptr, unicode);
            if sub == 0 {
                it.text = t;
            } else {
                if it.subs.len() < sub {
                    it.subs.resize(sub, Some(String::new()));
                }
                it.subs[sub - 1] = t;
            }
        }
        if f.mask & LVIF_IMAGE != 0 {
            if sub == 0 {
                it.image = f.image;
            } else {
                if it.sub_images.len() < sub {
                    it.sub_images.resize(sub, -1);
                }
                it.sub_images[sub - 1] = f.image;
            }
        }
        if sub == 0 {
            if f.mask & LVIF_PARAM != 0 {
                it.lparam = f.lparam;
            }
            if f.mask & LVIF_INDENT != 0 {
                it.indent = f.indent;
            }
        }
        if changes != 0 && sub == 0 {
            notify_lv(h, LVN_ITEMCHANGED, i as i32, 0, 0, 0, changes, (0, 0));
        }
    }
    if f.mask & LVIF_STATE != 0 && sub == 0 {
        set_state(h, Some(i), f.state, f.state_mask);
    }
    redraw_item(h, i);
    1
}

/// `LVM_GETNEXTITEM`.
fn next_item(h: u64, start: i32, flags: u32) -> i64 {
    let n = count(h);
    let dir = flags & (LVNI_ABOVE | LVNI_BELOW | LVNI_TOLEFT | LVNI_TORIGHT);
    let want = flags & (LVNI_SELECTED | LVNI_FOCUSED);
    let ok = |i: usize| {
        let s = state_of(h, i);
        (want & LVNI_SELECTED == 0 || s & LVIS_SELECTED != 0)
            && (want & LVNI_FOCUSED == 0 || s & LVIS_FOCUSED != 0)
    };
    if dir != 0 {
        if start < 0 || start as usize >= n {
            return -1;
        }
        let key = match dir {
            LVNI_ABOVE => vk::UP,
            LVNI_BELOW => vk::DOWN,
            LVNI_TOLEFT => vk::LEFT,
            _ => vk::RIGHT,
        };
        let mut cur = start as usize;
        while let Some(next) = neighbour(h, cur, key) {
            if next == cur {
                break;
            }
            if ok(next) {
                return next as i64;
            }
            cur = next;
        }
        return -1;
    }
    if want == LVNI_FOCUSED {
        return focused(h).filter(|&f| start < 0 || f > start as usize).map_or(-1, |f| f as i64);
    }
    if want & LVNI_SELECTED != 0 {
        let from = if start < 0 { 0 } else { start as usize + 1 };
        return with_state(h, LVIS_SELECTED)
            .into_iter()
            .find(|&i| i >= from && ok(i))
            .map_or(-1, |i| i as i64);
    }
    let from = if start < 0 { 0 } else { start as usize + 1 };
    if from < n { from as i64 } else { -1 }
}

/// `LVM_FINDITEM`.
fn find_item(h: u64, start: i32, p: u64, unicode: bool) -> i64 {
    if p == 0 {
        return -1;
    }
    // SAFETY: the program passes an LVFINDINFO.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 40) };
    let flags = get32(b, 0);
    let wanted = if flags & (LVFI_STRING | LVFI_PARTIAL | LVFI_SUBSTRING) != 0 {
        get64(b, 8)
            .checked_sub(0)
            .filter(|&x| x != 0)
            .map(|x| user::read_text(x, unicode).to_lowercase())
    } else {
        None
    };
    let lp = get64(b, 16);
    let n = count(h);
    let from = if start < 0 { 0 } else { start as usize + 1 };
    let order: Vec<usize> = if flags & LVFI_WRAP != 0 {
        (from..n).chain(0..from.min(n)).collect()
    } else {
        (from..n).collect()
    };
    if owner_data(h) && flags & LVFI_PARAM == 0 {
        // Owner data: the parent finds the item (LVN_ODFINDITEM).
        let uni = controls::unicode(super::parent_of(h));
        let mut nb = [0u8; 72];
        put32(&mut nb, 24, start as u32);
        nb[32..72].copy_from_slice(b);
        let r = super::notify_parent(h, if uni { -179 } else { -152 }, &mut nb);
        return r;
    }
    for i in order {
        let found = if flags & LVFI_PARAM != 0 {
            lparam_of(h, i) == lp
        } else if let Some(w) = &wanted {
            let t = text_of(h, i, 0).to_lowercase();
            if flags & (LVFI_PARTIAL | LVFI_SUBSTRING) != 0 {
                t.starts_with(w.as_str())
            } else {
                t == *w
            }
        } else {
            false
        };
        if found {
            return i as i64;
        }
    }
    -1
}

type Compare = extern "win64" fn(u64, u64, u64) -> i32;

/// A stable merge sort that never trusts the comparison to be
/// consistent (the program's function may not be).
fn merge_sort(keys: &mut Vec<usize>, less_eq: &mut dyn FnMut(usize, usize) -> bool) {
    let n = keys.len();
    let mut width = 1;
    let mut buf = keys.clone();
    while width < n {
        let mut out = 0;
        let mut lo_i = 0;
        while lo_i < n {
            let mid = (lo_i + width).min(n);
            let hi_i = (lo_i + 2 * width).min(n);
            let (mut a, mut b) = (lo_i, mid);
            while a < mid && b < hi_i {
                if less_eq(keys[a], keys[b]) {
                    buf[out] = keys[a];
                    a += 1;
                } else {
                    buf[out] = keys[b];
                    b += 1;
                }
                out += 1;
            }
            while a < mid {
                buf[out] = keys[a];
                a += 1;
                out += 1;
            }
            while b < hi_i {
                buf[out] = keys[b];
                b += 1;
                out += 1;
            }
            lo_i = hi_i;
        }
        core::mem::swap(keys, &mut buf);
        width *= 2;
    }
}

/// `LVM_SORTITEMS` (by `lParam`) and `LVM_SORTITEMSEX` (by index).
fn sort(h: u64, data: u64, f: u64, by_index: bool) -> i64 {
    if f == 0 || owner_data(h) {
        return 0;
    }
    let n = count(h);
    let params: Vec<u64> =
        lv(h).map(|l| l.items.iter().map(|it| it.lparam).collect()).unwrap_or_default();
    // SAFETY: the program passes a PFNLVCOMPARE.
    let cmp: Compare = unsafe { core::mem::transmute(f) };
    let mut order: Vec<usize> = (0..n).collect();
    merge_sort(&mut order, &mut |a, b| {
        let (x, y) = if by_index { (a as u64, b as u64) } else { (params[a], params[b]) };
        threads::call_out(|| cmp(x, y, data)) <= 0
    });
    let Some(l) = lv(h) else { return 0 };
    if l.items.len() != n {
        // The program changed the list while sorting.
        return 0;
    }
    let old = core::mem::take(&mut l.items);
    let mark = l.mark.and_then(|m| order.iter().position(|&o| o == m));
    l.items = order.iter().map(|&o| old[o].clone()).collect();
    l.mark = mark;
    user::invalidate(h, None, true);
    1
}

fn item_rect_msg(h: u64, i: usize, p: u64, sub: Option<usize>) -> i64 {
    if p == 0 || i >= count(h) {
        return 0;
    }
    // SAFETY: the program passes a RECT whose left (and top) fields say
    // what to measure.
    let r = unsafe { &mut *(p as *mut [i32; 4]) };
    let code = r[0];
    let rect = match sub {
        Some(s) if s > 0 && view(h) == LVS_REPORT => {
            let col = lv(h).and_then(|l| l.cols.iter().position(|c| c.sub == s)).unwrap_or(s);
            let Some(sr) = sub_rect(h, i, col) else { return 0 };
            sr
        }
        _ => {
            let (icon, label) = parts(h, i);
            match code {
                LVIR_ICON => icon,
                LVIR_LABEL => label,
                LVIR_BOUNDS if view(h) == LVS_REPORT && sub.is_some() => bounds(h, i),
                LVIR_BOUNDS => bounds(h, i),
                _ => {
                    // LVIR_SELECTBOUNDS: icon and label.
                    let x = icon.x.min(label.x);
                    Rect::new(x, label.y, label.right() - x, label.h)
                }
            }
        }
    };
    *r = [rect.x, rect.y, rect.right(), rect.bottom()];
    1
}

fn hit_test_msg(h: u64, p: u64, sub: bool) -> i64 {
    if p == 0 {
        return -1;
    }
    // SAFETY: the program passes an LVHITTESTINFO.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 20) };
    let (x, y) = (get32(b, 0) as i32, get32(b, 4) as i32);
    let (item, flags, col) = hit(h, x, y);
    let (item, flags) = if sub && item.is_none() && flags == LVHT_NOWHERE && view(h) == LVS_REPORT {
        // A sub-item hit test names the row even outside full row
        // select.
        let a = area(h);
        let rh = row_height(h);
        let top = lv(h).map_or(0, |l| l.top);
        let row = if y >= a.y { top + ((y - a.y) / rh) as usize } else { usize::MAX };
        if row < count(h) && x < columns_width(h) {
            (Some(row), LVHT_ONITEMLABEL)
        } else {
            (None, flags)
        }
    } else {
        (item, flags)
    };
    put32(b, 8, flags);
    put32(b, 12, item.map_or(-1, |i| i as i32) as u32);
    if sub {
        let s = lv(h).and_then(|l| l.cols.get(col)).map_or(col, |c| c.sub);
        put32(b, 16, s as u32);
    }
    item.map_or(-1, |i| i as i64)
}

// ---- Columns -------------------------------------------------------------------

/// Builds an `HDITEMW` for the header; the text buffer must outlive it.
fn hd_item(mask: u32, width: i32, text: &[u16], fmt: i32) -> [u8; 72] {
    let mut b = [0u8; 72];
    put32(&mut b, 0, mask);
    put32(&mut b, 4, width as u32);
    put64(&mut b, 8, text.as_ptr() as u64);
    put32(&mut b, 24, text.len() as u32);
    put32(&mut b, 28, fmt as u32);
    b
}

fn header_send(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let hd = lv(h).map_or(0, |l| l.header);
    if hd == 0 {
        return 0;
    }
    user::send(hd, msg, wparam, lparam, true)
}

fn insert_column(h: u64, at: usize, p: u64, unicode: bool) -> i64 {
    if p == 0 {
        return -1;
    }
    // SAFETY: the program passes an LVCOLUMN.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 40) };
    let mask = get32(b, 0);
    let fmt = if mask & LVCF_FMT != 0 { get32(b, 4) as i32 } else { 0 };
    let text = if mask & LVCF_TEXT != 0 && get64(b, 16) != 0 {
        user::read_text(get64(b, 16), unicode)
    } else {
        String::new()
    };
    let width = if mask & LVCF_WIDTH != 0 {
        get32(b, 8) as i32
    } else {
        super::font_text_width(super::font_of(h), &text) + 12
    };
    let n = lv(h).map_or(0, |l| l.cols.len());
    let at = at.min(n);
    let sub = if mask & LVCF_SUBITEM != 0 { get32(b, 28) as usize } else { at };
    let image = if mask & LVCF_IMAGE != 0 { get32(b, 32) as i32 } else { -1 };
    // The first column is always left aligned.
    let hfmt = if at == 0 { 0 } else { fmt & LVCFMT_JUSTIFYMASK };
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut item = hd_item(hdr::HDI_WIDTH | hdr::HDI_TEXT | hdr::HDI_FORMAT, width, &units, hfmt);
    let r = header_send(h, 0x120a, at as u64, item.as_mut_ptr() as u64);
    if r < 0 {
        return -1;
    }
    if let Some(l) = lv(h) {
        l.cols.insert(at, Column { sub, fmt: hfmt, image });
    }
    if mask & LVCF_ORDER != 0 {
        set_order(h, at, get32(b, 36) as usize);
    }
    relayout(h);
    at as i64
}

fn set_order(h: u64, col: usize, order: usize) {
    let n = lv(h).map_or(0, |l| l.cols.len());
    let mut a = vec![0i32; n];
    header_send(h, 0x1211, n as u64, a.as_mut_ptr() as u64);
    let Some(from) = a.iter().position(|&c| c as usize == col) else { return };
    let c = a.remove(from);
    a.insert(order.min(n - 1), c);
    header_send(h, 0x1212, n as u64, a.as_mut_ptr() as u64);
}

fn get_column(h: u64, col: usize, p: u64, unicode: bool) -> i64 {
    let Some(c) = lv(h).and_then(|l| l.cols.get(col)).copied() else { return 0 };
    if p == 0 {
        return 0;
    }
    let hd = lv(h).map_or(0, |l| l.header);
    let items = hdr::items(hd);
    let Some(hi_item) = items.get(col) else { return 0 };
    // SAFETY: the program passes an LVCOLUMN.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 40) };
    let mask = get32(b, 0);
    if mask & LVCF_FMT != 0 {
        put32(b, 4, c.fmt as u32);
    }
    if mask & LVCF_WIDTH != 0 {
        put32(b, 8, hi_item.width as u32);
    }
    if mask & LVCF_TEXT != 0 {
        user::write_text(&hi_item.text, get64(b, 16), get32(b, 24) as usize, unicode);
    }
    if mask & LVCF_SUBITEM != 0 {
        put32(b, 28, c.sub as u32);
    }
    if mask & LVCF_IMAGE != 0 {
        put32(b, 32, c.image as u32);
    }
    if mask & LVCF_ORDER != 0 {
        put32(b, 36, hi_item.order as u32);
    }
    1
}

fn set_column(h: u64, col: usize, p: u64, unicode: bool) -> i64 {
    if p == 0 || lv(h).is_none_or(|l| col >= l.cols.len()) {
        return 0;
    }
    // SAFETY: the program passes an LVCOLUMN.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 40) };
    let mask = get32(b, 0);
    let mut hmask = 0;
    let mut fmt = 0;
    if mask & LVCF_FMT != 0 {
        fmt = if col == 0 { 0 } else { get32(b, 4) as i32 & LVCFMT_JUSTIFYMASK };
        hmask |= hdr::HDI_FORMAT;
        if let Some(c) = lv(h).and_then(|l| l.cols.get_mut(col)) {
            c.fmt = fmt;
        }
    }
    let width = get32(b, 8) as i32;
    if mask & LVCF_WIDTH != 0 {
        hmask |= hdr::HDI_WIDTH;
    }
    let text = if mask & LVCF_TEXT != 0 && get64(b, 16) != 0 {
        user::read_text(get64(b, 16), unicode)
    } else {
        String::new()
    };
    if mask & LVCF_TEXT != 0 {
        hmask |= hdr::HDI_TEXT;
    }
    if mask & LVCF_SUBITEM != 0
        && let Some(c) = lv(h).and_then(|l| l.cols.get_mut(col))
    {
        c.sub = get32(b, 28) as usize;
    }
    if mask & LVCF_IMAGE != 0
        && let Some(c) = lv(h).and_then(|l| l.cols.get_mut(col))
    {
        c.image = get32(b, 32) as i32;
    }
    let units: Vec<u16> = text.encode_utf16().chain([0]).collect();
    let mut item = hd_item(hmask, width, &units, fmt);
    header_send(h, 0x120c, col as u64, item.as_mut_ptr() as u64);
    if mask & LVCF_ORDER != 0 {
        set_order(h, col, get32(b, 36) as usize);
    }
    relayout(h);
    1
}

/// The width that shows every text of column `col` (and its title when
/// `with_title`).
fn auto_width(h: u64, col: usize, with_title: bool) -> i32 {
    let font = super::font_of(h);
    let sub = lv(h).and_then(|l| l.cols.get(col)).map_or(col, |c| c.sub);
    let mut w = 0;
    for i in 0..count(h) {
        let t = text_of(h, i, sub);
        let extra = if sub == 0 { lead(h, i) + 6 } else { 12 };
        w = w.max(super::font_text_width(font, &t) + extra);
    }
    if with_title {
        let hd = lv(h).map_or(0, |l| l.header);
        if let Some(it) = hdr::items(hd).get(col) {
            w = w.max(super::font_text_width(font, &it.text) + 12);
        }
    }
    w
}

fn set_column_width(h: u64, col: usize, w: i32) -> i64 {
    if view(h) == LVS_LIST {
        if let Some(l) = lv(h) {
            l.list_width = w.max(0);
        }
        relayout(h);
        return 1;
    }
    let n = lv(h).map_or(0, |l| l.cols.len());
    if col >= n {
        return 0;
    }
    let w = match w {
        LVSCW_AUTOSIZE => auto_width(h, col, false),
        LVSCW_AUTOSIZE_USEHEADER => {
            let hd = lv(h).map_or(0, |l| l.header);
            let layout = hdr::layout(hd);
            let is_last = layout.last().is_some_and(|(c, _)| *c == col);
            let fit = auto_width(h, col, true);
            if is_last {
                let before = layout.iter().find(|(c, _)| *c == col).map_or(0, |(_, r)| r.x);
                fit.max(client(h).w - before)
            } else {
                fit
            }
        }
        w => w.max(0),
    };
    let mut item = hd_item(hdr::HDI_WIDTH, w, &[0], 0);
    header_send(h, 0x120c, col as u64, item.as_mut_ptr() as u64);
    relayout(h);
    1
}

/// `WM_NOTIFY` from the header: column clicks and width changes.
fn header_notify(h: u64, p: u64) -> i64 {
    // SAFETY: the header sends an NMHEADER (40 bytes).
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 40) };
    let code = get32(b, 16) as i32;
    let col = get32(b, 24) as i32;
    // Unicode codes are 20 lower than the ANSI ones.
    let a = if (-339..=-320).contains(&code) { code + 20 } else { code };
    // The list view's parent sees the header's notifications too.
    let parent = super::parent_of(h);
    let r = super::notify_to(parent, b);
    match a {
        HDN_ITEMCLICK => {
            if controls::style(h) & LVS_NOSORTHEADER == 0 {
                notify_lv(h, LVN_COLUMNCLICK, -1, col, 0, 0, 0, (0, 0));
            }
        }
        HDN_ITEMCHANGED | HDN_TRACK | HDN_ENDTRACK => {
            update_scroll(h);
            user::invalidate(h, None, true);
        }
        HDN_DIVIDERDBLCLICK => {
            set_column_width(h, col.max(0) as usize, LVSCW_AUTOSIZE);
        }
        _ => {}
    }
    r
}

// ---- The window procedure --------------------------------------------------------

fn create(h: u64) {
    let st = controls::style(h);
    let mut hstyle = ws::CHILD | ws::VISIBLE;
    if st & LVS_NOSORTHEADER == 0 {
        hstyle |= HDS_BUTTONS;
    }
    if st & LVS_NOCOLUMNHEADER != 0 {
        hstyle |= HDS_HIDDEN;
    }
    let instance = user::window(h).map_or(0, |w| w.instance);
    let hd = super::create_child(
        "SysHeader32",
        "",
        hstyle,
        Rect::new(0, 0, client(h).w, 20),
        h,
        0,
        instance,
    );
    if let Some(l) = lv(h) {
        l.header = hd;
    }
    let font = super::font_of(h);
    if font != 0 && hd != 0 {
        user::send(hd, wm::SETFONT, font, 0, true);
    }
    relayout(h);
}

fn colour_arg(c: u64) -> u32 {
    let c = c as u32;
    if c == CLR_NONE { CLR_NONE } else { gdi::pixel(c) }
}

fn colour_ret(c: u32) -> i64 {
    if c == CLR_NONE { CLR_NONE as i64 } else { gdi::colorref(c) as i64 }
}

pub extern "win64" fn listview_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE.get().insert(
                h,
                List {
                    items: Vec::new(),
                    virtual_count: 0,
                    virtual_states: BTreeMap::new(),
                    cols: Vec::new(),
                    header: 0,
                    images: [0; 3],
                    ex: 0,
                    bk: WHITE,
                    text: TEXT,
                    text_bk: CLR_NONE,
                    callback_mask: 0,
                    top: 0,
                    xscroll: 0,
                    mark: None,
                    hot: None,
                    press: None,
                    search: String::new(),
                    search_at: 0,
                    list_width: 0,
                    spacing: (0, 0),
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::CREATE => {
            create(h);
            0
        }
        wm::DESTROY => {
            delete_all(h);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::NCDESTROY => {
            if let Some(l) = STATE.get().remove(&h)
                && controls::style(h) & LVS_SHAREIMAGELISTS == 0
            {
                for list in l.images {
                    if list != 0 {
                        imagelist::destroy(list);
                    }
                }
            }
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::PAINT => {
            paint(h);
            0
        }
        wm::ERASEBKGND => 1,
        wm::SIZE => {
            relayout(h);
            0
        }
        wm::SETFONT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            header_send(h, wm::SETFONT, wparam, lparam);
            relayout(h);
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
            if let Some(l) = lv(h)
                && lparam != h
            {
                l.press = None;
            }
            0
        }
        wm::VSCROLL | wm::HSCROLL => {
            on_scroll(h, msg, wparam);
            0
        }
        wm::MOUSEWHEEL => {
            let notches = hi(wparam) / 120;
            let top = lv(h).map_or(0, |l| l.top) as i64;
            scroll_to(h, top - 3 * notches as i64);
            0
        }
        super::WM_NOTIFY => {
            let hd = lv(h).map_or(0, |l| l.header);
            if lparam != 0 && get64_at(lparam, 0) == hd && hd != 0 {
                return header_notify(h, lparam);
            }
            0
        }
        LVM_GETBKCOLOR => lv(h).map_or(0, |l| colour_ret(l.bk)),
        LVM_SETBKCOLOR | super::CCM_SETBKCOLOR => {
            if let Some(l) = lv(h) {
                l.bk = colour_arg(lparam);
            }
            user::invalidate(h, None, true);
            1
        }
        LVM_GETTEXTCOLOR => lv(h).map_or(0, |l| colour_ret(l.text)),
        LVM_SETTEXTCOLOR => {
            if let Some(l) = lv(h) {
                l.text = colour_arg(lparam);
            }
            user::invalidate(h, None, true);
            1
        }
        LVM_GETTEXTBKCOLOR => lv(h).map_or(0, |l| colour_ret(l.text_bk)),
        LVM_SETTEXTBKCOLOR => {
            if let Some(l) = lv(h) {
                l.text_bk = colour_arg(lparam);
            }
            user::invalidate(h, None, true);
            1
        }
        LVM_GETIMAGELIST => {
            lv(h).and_then(|l| l.images.get(wparam as usize).copied()).map_or(0, |x| x as i64)
        }
        LVM_SETIMAGELIST => {
            let Some(l) = lv(h) else { return 0 };
            let Some(slot) = l.images.get_mut(wparam as usize) else { return 0 };
            let old = core::mem::replace(slot, lparam);
            relayout(h);
            old as i64
        }
        LVM_GETITEMCOUNT => count(h) as i64,
        LVM_SETITEMCOUNT => {
            if owner_data(h) {
                if let Some(l) = lv(h) {
                    l.virtual_count = wparam as usize;
                    let n = wparam as usize;
                    l.virtual_states.retain(|k, _| *k < n);
                }
                relayout(h);
            }
            1
        }
        LVM_INSERTITEMA | LVM_INSERTITEMW => insert_item(h, lparam, msg == LVM_INSERTITEMW),
        LVM_DELETEITEM => delete_item(h, wparam as usize) as i64,
        LVM_DELETEALLITEMS => {
            delete_all(h);
            1
        }
        LVM_GETITEMA | LVM_GETITEMW => get_item(h, lparam, msg == LVM_GETITEMW),
        LVM_SETITEMA | LVM_SETITEMW => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes an LVITEM.
            let f = unsafe { read_fields(lparam) };
            set_item(h, &f, msg == LVM_SETITEMW)
        }
        LVM_GETITEMTEXTA | LVM_GETITEMTEXTW => {
            if lparam == 0 || wparam as usize >= count(h) {
                return 0;
            }
            // SAFETY: the program passes an LVITEM.
            let f = unsafe { read_fields(lparam) };
            let t = text_of(h, wparam as usize, f.sub.max(0) as usize);
            user::write_text(&t, f.text_ptr, f.text_cap, msg == LVM_GETITEMTEXTW) as i64
        }
        LVM_SETITEMTEXTA | LVM_SETITEMTEXTW => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes an LVITEM.
            let mut f = unsafe { read_fields(lparam) };
            f.item = wparam as i32;
            f.mask = LVIF_TEXT;
            set_item(h, &f, msg == LVM_SETITEMTEXTW)
        }
        LVM_SETITEMSTATE => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes an LVITEM.
            let f = unsafe { read_fields(lparam) };
            let i = if wparam as i64 as i32 == -1 { None } else { Some(wparam as usize) };
            if i.is_some_and(|i| i >= count(h)) {
                return 0;
            }
            set_state(h, i, f.state, f.state_mask);
            1
        }
        LVM_GETITEMSTATE => (state_of(h, wparam as usize) & lparam as u32) as i64,
        LVM_GETSELECTEDCOUNT => with_state(h, LVIS_SELECTED).len() as i64,
        LVM_GETNEXTITEM => next_item(h, wparam as i32, lparam as u32),
        LVM_FINDITEMA | LVM_FINDITEMW => find_item(h, wparam as i32, lparam, msg == LVM_FINDITEMW),
        LVM_GETITEMRECT => item_rect_msg(h, wparam as usize, lparam, None),
        LVM_GETSUBITEMRECT => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a RECT; top is the sub-item.
            let sub = unsafe { (*(lparam as *const [i32; 4]))[1] };
            item_rect_msg(h, wparam as usize, lparam, Some(sub.max(0) as usize))
        }
        LVM_GETITEMPOSITION => {
            if lparam == 0 || wparam as usize >= count(h) {
                return 0;
            }
            let b = bounds(h, wparam as usize);
            // SAFETY: the program passes a POINT.
            unsafe { *(lparam as *mut [i32; 2]) = [b.x, b.y] };
            1
        }
        LVM_SETITEMPOSITION | LVM_SETITEMPOSITION32 => {
            let (x, y) = if msg == LVM_SETITEMPOSITION {
                (lo(lparam), hi(lparam))
            } else if lparam != 0 {
                // SAFETY: the program passes a POINT.
                let p = unsafe { *(lparam as *const [i32; 2]) };
                (p[0], p[1])
            } else {
                return 0;
            };
            if matches!(view(h), LVS_REPORT | LVS_LIST) || owner_data(h) {
                return 0;
            }
            let step = line_step(h);
            let Some(l) = lv(h) else { return 0 };
            let top = l.top as i32;
            let Some(it) = l.items.get_mut(wparam as usize) else { return 0 };
            it.pos = Some((x, y + top * step));
            user::invalidate(h, None, true);
            1
        }
        LVM_ARRANGE => {
            if let Some(l) = lv(h) {
                for it in l.items.iter_mut() {
                    it.pos = None;
                }
            }
            relayout(h);
            1
        }
        LVM_HITTEST => hit_test_msg(h, lparam, false),
        LVM_SUBITEMHITTEST => hit_test_msg(h, lparam, true),
        LVM_ENSUREVISIBLE => {
            ensure_visible(h, wparam as usize, lparam != 0);
            1
        }
        LVM_SCROLL => {
            let (dx, dy) = (wparam as i32, lparam as i32);
            let step = line_step(h).max(1);
            if view(h) == LVS_LIST {
                let top = lv(h).map_or(0, |l| l.top) as i64;
                scroll_to(h, top + (dx / step) as i64);
            } else {
                let top = lv(h).map_or(0, |l| l.top) as i64;
                scroll_to(h, top + (dy / step) as i64);
                if view(h) == LVS_REPORT {
                    let xs = lv(h).map_or(0, |l| l.xscroll);
                    scroll_x(h, xs + dx);
                }
            }
            1
        }
        LVM_REDRAWITEMS | LVM_UPDATE => {
            user::invalidate(h, None, true);
            1
        }
        LVM_GETTOPINDEX => {
            let top = lv(h).map_or(0, |l| l.top);
            match view(h) {
                LVS_REPORT => top as i64,
                LVS_LIST => (top * per_line(h)) as i64,
                _ => 0,
            }
        }
        LVM_GETCOUNTPERPAGE => match view(h) {
            LVS_REPORT => page(h) as i64,
            LVS_LIST => (page(h) * per_line(h)) as i64,
            _ => count(h) as i64,
        },
        LVM_GETORIGIN => {
            if matches!(view(h), LVS_REPORT | LVS_LIST) || lparam == 0 {
                return 0;
            }
            let y = lv(h).map_or(0, |l| l.top) as i32 * line_step(h);
            // SAFETY: the program passes a POINT.
            unsafe { *(lparam as *mut [i32; 2]) = [0, y] };
            1
        }
        LVM_GETVIEWRECT => {
            if lparam == 0 || view(h) == LVS_REPORT {
                return 0;
            }
            let n = count(h);
            let mut r = Rect::new(0, 0, 0, 0);
            for i in 0..n {
                r = if i == 0 { bounds(h, i) } else { r.union_or(bounds(h, i)) };
            }
            // SAFETY: the program passes a RECT.
            unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            1
        }
        LVM_GETCALLBACKMASK => lv(h).map_or(0, |l| l.callback_mask as i64),
        LVM_SETCALLBACKMASK => {
            if let Some(l) = lv(h) {
                l.callback_mask = wparam as u32;
            }
            1
        }
        LVM_GETSTRINGWIDTHA | LVM_GETSTRINGWIDTHW => {
            if lparam == 0 {
                return 0;
            }
            let s = user::read_text(lparam, msg == LVM_GETSTRINGWIDTHW);
            super::font_text_width(super::font_of(h), &s) as i64
        }
        LVM_GETITEMSPACING => {
            let (w, ht) = if wparam != 0 { (cell_width(h), row_height(h)) } else { icon_cell(h) };
            ((ht as i64) << 16) | (w as i64 & 0xffff)
        }
        LVM_SETICONSPACING => {
            let (cx, cy) = (lo(lparam), hi(lparam));
            let old = icon_cell(h);
            if let Some(l) = lv(h) {
                l.spacing = if cx <= 0 || cy <= 0 { (0, 0) } else { (cx, cy) };
            }
            relayout(h);
            ((old.1 as i64) << 16) | (old.0 as i64 & 0xffff)
        }
        LVM_SETEXTENDEDLISTVIEWSTYLE => {
            let Some(l) = lv(h) else { return 0 };
            let mask = if wparam == 0 { u32::MAX } else { wparam as u32 };
            let old = l.ex;
            l.ex = (old & !mask) | (lparam as u32 & mask);
            let added_checks = l.ex & LVS_EX_CHECKBOXES != 0 && old & LVS_EX_CHECKBOXES == 0;
            if added_checks && !owner_data(h) {
                for it in l.items.iter_mut() {
                    if it.state & LVIS_STATEIMAGEMASK == 0 {
                        it.state |= 0x1000;
                    }
                }
            }
            relayout(h);
            old as i64
        }
        LVM_GETEXTENDEDLISTVIEWSTYLE => lv(h).map_or(0, |l| l.ex as i64),
        LVM_SETVIEW => {
            if wparam > 3 {
                // LV_VIEW_TILE is not supported.
                return -1;
            }
            let v = match wparam as u32 {
                0 => 0,
                1 => LVS_REPORT,
                2 => LVS_SMALLICON,
                _ => LVS_LIST,
            };
            if let Some(w) = user::window(h) {
                w.style = (w.style & !LVS_TYPEMASK) | v;
            }
            if let Some(l) = lv(h) {
                l.top = 0;
                l.xscroll = 0;
            }
            relayout(h);
            1
        }
        LVM_GETVIEW => match view(h) {
            LVS_REPORT => 1,
            LVS_SMALLICON => 2,
            LVS_LIST => 3,
            _ => 0,
        },
        LVM_GETSELECTIONMARK => lv(h).and_then(|l| l.mark).map_or(-1, |m| m as i64),
        LVM_SETSELECTIONMARK => {
            let Some(l) = lv(h) else { return -1 };
            let old = l.mark.map_or(-1, |m| m as i64);
            l.mark = if (lparam as i64 as i32) < 0 { None } else { Some(lparam as usize) };
            old
        }
        LVM_GETHOTITEM => lv(h).and_then(|l| l.hot).map_or(-1, |m| m as i64),
        LVM_SETHOTITEM => {
            let Some(l) = lv(h) else { return -1 };
            let old = l.hot.map_or(-1, |m| m as i64);
            l.hot = if (wparam as i64 as i32) < 0 { None } else { Some(wparam as usize) };
            old
        }
        LVM_ISITEMVISIBLE => {
            let i = wparam as usize;
            if i >= count(h) {
                return 0;
            }
            let (line_no, _) = cell(h, i);
            let top = lv(h).map_or(0, |l| l.top);
            (line_no >= top && line_no < top + page(h) + 1) as i64
        }
        LVM_GETCOLUMNA | LVM_GETCOLUMNW => {
            get_column(h, wparam as usize, lparam, msg == LVM_GETCOLUMNW)
        }
        LVM_SETCOLUMNA | LVM_SETCOLUMNW => {
            set_column(h, wparam as usize, lparam, msg == LVM_SETCOLUMNW)
        }
        LVM_INSERTCOLUMNA | LVM_INSERTCOLUMNW => {
            insert_column(h, wparam as usize, lparam, msg == LVM_INSERTCOLUMNW)
        }
        LVM_DELETECOLUMN => {
            let n = lv(h).map_or(0, |l| l.cols.len());
            if wparam as usize >= n {
                return 0;
            }
            header_send(h, 0x1202, wparam, 0);
            if let Some(l) = lv(h) {
                l.cols.remove(wparam as usize);
            }
            relayout(h);
            1
        }
        LVM_GETCOLUMNWIDTH => {
            if view(h) == LVS_LIST {
                return cell_width(h) as i64;
            }
            let hd = lv(h).map_or(0, |l| l.header);
            hdr::items(hd).get(wparam as usize).map_or(0, |it| it.width as i64)
        }
        LVM_SETCOLUMNWIDTH => set_column_width(h, wparam as usize, lparam as i16 as i32),
        LVM_GETHEADER => lv(h).map_or(0, |l| l.header as i64),
        LVM_GETCOLUMNORDERARRAY => header_send(h, 0x1211, wparam, lparam),
        LVM_SETCOLUMNORDERARRAY => {
            let r = header_send(h, 0x1212, wparam, lparam);
            user::invalidate(h, None, true);
            r
        }
        LVM_SORTITEMS => sort(h, wparam, lparam, false),
        LVM_SORTITEMSEX => sort(h, wparam, lparam, true),
        // Label editing is not supported yet.
        LVM_EDITLABELA | LVM_EDITLABELW | LVM_GETEDITCONTROL => 0,
        LVM_GETISEARCHSTRINGA | LVM_GETISEARCHSTRINGW => {
            let s = lv(h).map(|l| l.search.clone()).unwrap_or_default();
            if lparam != 0 {
                user::write_text(&s, lparam, s.chars().count() + 1, msg == LVM_GETISEARCHSTRINGW);
            }
            s.chars().count() as i64
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

fn get64_at(p: u64, at: u64) -> u64 {
    // SAFETY: the caller reads a field of a structure the sender passed
    // (an NMHDR).
    unsafe { *((p + at) as *const u64) }
}
