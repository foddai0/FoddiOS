//! The toolbar (`ToolbarWindow32`): a row of buttons with images from
//! an image list and optional text, separators, check buttons and
//! groups, drop-down buttons, hot tracking and tooltips.
//!
//! A click sends `WM_COMMAND` with the button's command id to the
//! parent (or the window `TB_SETPARENT` named), after `NM_CLICK`.
//! Images come from the program's image list (`TB_SETIMAGELIST`) or
//! from bitmaps added with `TB_ADDBITMAP`/`TB_LOADIMAGES`, which go
//! into a list of the toolbar's own; the standard bitmaps of
//! `HINST_COMMCTRL` are drawn by `glyphs`. With `TBSTYLE_TOOLTIPS` the
//! toolbar makes a tooltip control whose tools are its buttons; their
//! texts come from the parent through `TTN_GETDISPINFO`, or from the
//! button text.

use super::imagelist::{self, ILD_TRANSPARENT, Mask};
use super::{CLR_DEFAULT, CLR_NONE, Global, NM_CLICK, get32, get64, header, put32, put64, tooltip};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, BORDER, FACE, GRAY_TEXT, PRESSED, TEXT, begin_paint, client, draw, fill, frame,
    hi, lo, width_of,
};
use crate::gdi;
use crate::user::{self, wm, ws};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

const TB_ENABLEBUTTON: u32 = 0x0401;
const TB_CHECKBUTTON: u32 = 0x0402;
const TB_PRESSBUTTON: u32 = 0x0403;
const TB_HIDEBUTTON: u32 = 0x0404;
const TB_INDETERMINATE: u32 = 0x0405;
const TB_MARKBUTTON: u32 = 0x0406;
const TB_ISBUTTONENABLED: u32 = 0x0409;
const TB_ISBUTTONCHECKED: u32 = 0x040a;
const TB_ISBUTTONPRESSED: u32 = 0x040b;
const TB_ISBUTTONHIDDEN: u32 = 0x040c;
const TB_ISBUTTONINDETERMINATE: u32 = 0x040d;
const TB_ISBUTTONHIGHLIGHTED: u32 = 0x040e;
const TB_SETSTATE: u32 = 0x0411;
const TB_GETSTATE: u32 = 0x0412;
const TB_ADDBITMAP: u32 = 0x0413;
const TB_ADDBUTTONSA: u32 = 0x0414;
const TB_INSERTBUTTONA: u32 = 0x0415;
const TB_DELETEBUTTON: u32 = 0x0416;
const TB_GETBUTTON: u32 = 0x0417;
const TB_BUTTONCOUNT: u32 = 0x0418;
const TB_COMMANDTOINDEX: u32 = 0x0419;
const TB_ADDSTRINGA: u32 = 0x041c;
const TB_GETITEMRECT: u32 = 0x041d;
const TB_BUTTONSTRUCTSIZE: u32 = 0x041e;
const TB_SETBUTTONSIZE: u32 = 0x041f;
const TB_SETBITMAPSIZE: u32 = 0x0420;
const TB_AUTOSIZE: u32 = 0x0421;
const TB_GETTOOLTIPS: u32 = 0x0423;
const TB_SETTOOLTIPS: u32 = 0x0424;
const TB_SETPARENT: u32 = 0x0425;
const TB_GETROWS: u32 = 0x0428;
const TB_SETCMDID: u32 = 0x042a;
const TB_CHANGEBITMAP: u32 = 0x042b;
const TB_GETBITMAP: u32 = 0x042c;
const TB_GETBUTTONTEXTA: u32 = 0x042d;
const TB_SETINDENT: u32 = 0x042f;
const TB_SETIMAGELIST: u32 = 0x0430;
const TB_GETIMAGELIST: u32 = 0x0431;
const TB_LOADIMAGES: u32 = 0x0432;
const TB_GETRECT: u32 = 0x0433;
const TB_SETHOTIMAGELIST: u32 = 0x0434;
const TB_GETHOTIMAGELIST: u32 = 0x0435;
const TB_SETDISABLEDIMAGELIST: u32 = 0x0436;
const TB_GETDISABLEDIMAGELIST: u32 = 0x0437;
const TB_SETSTYLE: u32 = 0x0438;
const TB_GETSTYLE: u32 = 0x0439;
const TB_GETBUTTONSIZE: u32 = 0x043a;
const TB_SETBUTTONWIDTH: u32 = 0x043b;
const TB_SETMAXTEXTROWS: u32 = 0x043c;
const TB_GETTEXTROWS: u32 = 0x043d;
const TB_GETBUTTONINFOW: u32 = 0x043f;
const TB_SETBUTTONINFOW: u32 = 0x0440;
const TB_GETBUTTONINFOA: u32 = 0x0441;
const TB_SETBUTTONINFOA: u32 = 0x0442;
const TB_INSERTBUTTONW: u32 = 0x0443;
const TB_ADDBUTTONSW: u32 = 0x0444;
const TB_HITTEST: u32 = 0x0445;
const TB_SETDRAWTEXTFLAGS: u32 = 0x0446;
const TB_GETHOTITEM: u32 = 0x0447;
const TB_SETHOTITEM: u32 = 0x0448;
const TB_GETBUTTONTEXTW: u32 = 0x044b;
const TB_ADDSTRINGW: u32 = 0x044d;
const TB_GETMAXSIZE: u32 = 0x0453;
const TB_SETEXTENDEDSTYLE: u32 = 0x0454;
const TB_GETEXTENDEDSTYLE: u32 = 0x0455;
const TB_GETPADDING: u32 = 0x0456;
const TB_SETPADDING: u32 = 0x0457;

pub const TBSTATE_CHECKED: u8 = 0x01;
pub const TBSTATE_PRESSED: u8 = 0x02;
pub const TBSTATE_ENABLED: u8 = 0x04;
pub const TBSTATE_HIDDEN: u8 = 0x08;
const TBSTATE_INDETERMINATE: u8 = 0x10;
const TBSTATE_WRAP: u8 = 0x20;
const TBSTATE_MARKED: u8 = 0x80;

const BTNS_SEP: u8 = 0x01;
const BTNS_CHECK: u8 = 0x02;
const BTNS_GROUP: u8 = 0x04;
const BTNS_DROPDOWN: u8 = 0x08;
const BTNS_AUTOSIZE: u8 = 0x10;
const BTNS_SHOWTEXT: u8 = 0x40;
const BTNS_WHOLEDROPDOWN: u8 = 0x80;

const TBSTYLE_TOOLTIPS: u32 = 0x0100;
const TBSTYLE_WRAPABLE: u32 = 0x0200;
const TBSTYLE_LIST: u32 = 0x1000;

const TBSTYLE_EX_DRAWDDARROWS: u32 = 0x1;
const TBSTYLE_EX_MIXEDBUTTONS: u32 = 0x8;

const TBIF_IMAGE: u32 = 0x1;
const TBIF_TEXT: u32 = 0x2;
const TBIF_STATE: u32 = 0x4;
const TBIF_STYLE: u32 = 0x8;
const TBIF_LPARAM: u32 = 0x10;
const TBIF_COMMAND: u32 = 0x20;
const TBIF_SIZE: u32 = 0x40;
const TBIF_BYINDEX: u32 = 0x8000_0000;

const TBN_DROPDOWN: i32 = -710;

/// `HINST_COMMCTRL`: the standard bitmaps.
const HINST_COMMCTRL: u64 = u64::MAX;
const I_IMAGENONE: i32 = -2;

const SEPARATOR: i32 = 8;
const ARROW: i32 = 12;

#[derive(Clone, Default)]
pub struct Button {
    pub image: i32,
    pub command: i32,
    pub state: u8,
    pub style: u8,
    pub data: u64,
    pub text: Option<String>,
    /// Width set by `TBIF_SIZE`, 0 for the usual one.
    pub cx: i32,
    pub rect: Rect,
}

struct Toolbar {
    buttons: Vec<Button>,
    strings: Vec<String>,
    struct_size: usize,
    bitmap: (i32, i32),
    button: (i32, i32),
    button_set: bool,
    width_limits: (i32, i32),
    images: u64,
    own_images: u64,
    hot_images: u64,
    disabled_images: u64,
    ext_style: u32,
    text_rows: u32,
    indent: i32,
    padding: (i32, i32),
    notify: u64,
    tooltips: u64,
    hot: Option<usize>,
    pressed: Option<usize>,
    inside: bool,
    rows: u32,
    aligning: bool,
}

static STATE: Global<BTreeMap<u64, Toolbar>> = Global::new(BTreeMap::new());

fn bar(h: u64) -> Option<&'static mut Toolbar> {
    STATE.get().get_mut(&h)
}

fn new_toolbar(notify: u64) -> Toolbar {
    Toolbar {
        buttons: Vec::new(),
        strings: Vec::new(),
        struct_size: 32,
        bitmap: (16, 15),
        button: (24, 22),
        button_set: false,
        width_limits: (0, 0),
        images: 0,
        own_images: 0,
        hot_images: 0,
        disabled_images: 0,
        ext_style: 0,
        text_rows: 1,
        indent: 0,
        padding: (7, 6),
        notify,
        tooltips: 0,
        hot: None,
        pressed: None,
        inside: false,
        rows: 1,
        aligning: false,
    }
}

/// The image list the buttons draw from.
fn images(t: &Toolbar) -> u64 {
    if t.images != 0 { t.images } else { t.own_images }
}

/// The list `TB_ADDBITMAP` adds to: the program's, or the toolbar's own.
fn own_images(h: u64) -> u64 {
    let Some(t) = bar(h) else { return 0 };
    if t.images != 0 {
        return t.images;
    }
    if t.own_images == 0 {
        t.own_images = imagelist::create(t.bitmap.0, t.bitmap.1, imagelist::ILC_MASK);
    }
    t.own_images
}

// ---- Buttons ---------------------------------------------------------------

/// Reads `n` `TBBUTTON`s (32 bytes each on 64-bit Windows, or the size
/// `TB_BUTTONSTRUCTSIZE` gave).
///
/// # Safety
/// `p` points at `n` buttons of `size` bytes.
unsafe fn read_buttons(h: u64, p: u64, n: usize, size: usize, unicode: bool) -> Vec<Button> {
    let mut out = Vec::new();
    let size = size.max(20);
    for i in 0..n {
        // SAFETY: the caller promises `n` structures of `size` bytes.
        let b = unsafe { core::slice::from_raw_parts((p as usize + i * size) as *const u8, size) };
        let (data, string) = if size >= 32 { (get64(b, 16), get64(b, 24)) } else { (0, 0) };
        let text = match string as i64 {
            -1 => None,
            s if (0..0x10000).contains(&s) => {
                bar(h).and_then(|t| t.strings.get(s as usize).cloned())
            }
            _ => Some(user::read_text(string, unicode)),
        };
        out.push(Button {
            image: get32(b, 0) as i32,
            command: get32(b, 4) as i32,
            state: b[8],
            style: b[9],
            data,
            text,
            cx: 0,
            rect: Rect::default(),
        });
    }
    out
}

fn index_of(h: u64, command: u64) -> Option<usize> {
    bar(h)?.buttons.iter().position(|b| b.command == command as i32)
}

fn button(h: u64, command: u64) -> Option<&'static mut Button> {
    let i = index_of(h, command)?;
    bar(h)?.buttons.get_mut(i)
}

fn shows_text(t: &Toolbar, b: &Button, st: u32) -> bool {
    if t.text_rows == 0 || b.text.as_ref().is_none_or(|s| s.is_empty()) {
        return false;
    }
    if st & TBSTYLE_LIST != 0 && t.ext_style & TBSTYLE_EX_MIXEDBUTTONS != 0 {
        return b.style & BTNS_SHOWTEXT != 0;
    }
    true
}

fn has_arrow(t: &Toolbar, b: &Button) -> bool {
    b.style & BTNS_WHOLEDROPDOWN != 0
        || (b.style & BTNS_DROPDOWN != 0 && t.ext_style & TBSTYLE_EX_DRAWDDARROWS != 0)
}

/// Computes the buttons' rectangles and the number of rows.
fn layout(h: u64) {
    let st = controls::style(h);
    let font = super::font_of(h);
    let lh = super::font_line_height(font);
    let width = client(h).w;
    let Some(t) = bar(h) else { return };
    let list = st & TBSTYLE_LIST != 0;
    let any_text = t.buttons.iter().any(|b| shows_text(t, b, st));
    let (bw, bh) = t.bitmap;
    let mut btn_h = t.button.1.max(bh + t.padding.1);
    if any_text && !list {
        btn_h += lh;
    }
    let text_w = |b: &Button| b.text.as_ref().map_or(0, |s| super::font_text_width(font, s));
    // Without TBSTYLE_LIST every button is as wide as the widest text.
    let widest = t.buttons.iter().filter(|b| shows_text(t, b, st)).map(text_w).max().unwrap_or(0);
    let common_w = if list {
        t.button.0.max(bw + t.padding.0)
    } else {
        t.button.0.max(bw + t.padding.0).max(widest + 6)
    };
    let (mut x, mut y) = (t.indent, 2);
    let mut rows = 1;
    let n = t.buttons.len();
    for i in 0..n {
        let b = &t.buttons[i];
        if b.state & TBSTATE_HIDDEN != 0 {
            t.buttons[i].rect = Rect::default();
            continue;
        }
        let mut w = if b.style & BTNS_SEP != 0 {
            if b.image > 0 && b.image < 1000 { b.image } else { SEPARATOR }
        } else if b.cx > 0 {
            b.cx
        } else if list || b.style & BTNS_AUTOSIZE != 0 {
            let tw = if shows_text(t, b, st) { text_w(b) + 6 } else { 0 };
            let img = if b.image == I_IMAGENONE { 0 } else { bw };
            if list {
                (img + t.padding.0 + tw).max(if tw == 0 { common_w } else { 0 })
            } else {
                common_w.max(tw)
            }
        } else {
            common_w
        };
        if b.style & BTNS_SEP == 0 && has_arrow(t, b) {
            w += ARROW;
        }
        if b.style & BTNS_SEP == 0 {
            let (lo, hi) = t.width_limits;
            if lo > 0 {
                w = w.max(lo);
            }
            if hi > 0 {
                w = w.min(hi);
            }
        }
        if st & TBSTYLE_WRAPABLE != 0 && x > t.indent && x + w > width && width > 0 {
            x = t.indent;
            y += btn_h;
            rows += 1;
        }
        t.buttons[i].rect = Rect::new(x, y, w, btn_h);
        x += w;
        if t.buttons[i].state & TBSTATE_WRAP != 0 && i + 1 < n {
            x = t.indent;
            y += btn_h + if t.buttons[i].style & BTNS_SEP != 0 { SEPARATOR } else { 0 };
            rows += 1;
        }
    }
    t.rows = rows;
    let tools: Vec<(u64, Rect)> = t
        .buttons
        .iter()
        .filter(|b| b.style & BTNS_SEP == 0 && b.state & TBSTATE_HIDDEN == 0)
        .map(|b| (b.command as u32 as u64, b.rect))
        .collect();
    let tips = t.tooltips;
    if tips != 0 {
        tooltip::set_tools(tips, h, &tools);
    }
}

/// The toolbar's height: its rows of buttons and a margin.
fn height(h: u64) -> i32 {
    let Some(t) = bar(h) else { return 0 };
    let row_h = t.buttons.iter().find(|b| b.state & TBSTATE_HIDDEN == 0).map(|b| b.rect.h);
    let row_h = row_h.unwrap_or(t.button.1.max(t.bitmap.1 + t.padding.1));
    let bottom = t.buttons.iter().map(|b| b.rect.bottom()).max().unwrap_or(2 + row_h);
    bottom.max(2 + row_h) + 2
}

fn relayout(h: u64) {
    layout(h);
    autosize(h);
    user::invalidate(h, None, true);
}

fn autosize(h: u64) {
    let Some(t) = bar(h) else { return };
    if t.aligning {
        return;
    }
    t.aligning = true;
    super::align(h, height(h), false);
    layout(h);
    if let Some(t) = bar(h) {
        t.aligning = false;
    }
}

fn hit(h: u64, x: i32, y: i32) -> Option<usize> {
    bar(h)?.buttons.iter().position(|b| b.state & TBSTATE_HIDDEN == 0 && b.rect.contains(x, y))
}

fn usable(b: &Button) -> bool {
    b.style & BTNS_SEP == 0 && b.state & TBSTATE_ENABLED != 0 && b.state & TBSTATE_HIDDEN == 0
}

// ---- Painting --------------------------------------------------------------

fn paint(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    fill(dc, r, FACE);
    let st = controls::style(h);
    let buttons: Vec<Button> = bar(h).map(|t| t.buttons.clone()).unwrap_or_default();
    let (hot, pressed, inside) =
        bar(h).map_or((None, None, false), |t| (t.hot, t.pressed, t.inside));
    for (i, b) in buttons.iter().enumerate() {
        if b.state & TBSTATE_HIDDEN != 0 || b.rect.is_empty() {
            continue;
        }
        let r = b.rect;
        if b.style & BTNS_SEP != 0 {
            if b.state & TBSTATE_WRAP == 0 {
                fill(dc, Rect::new(r.x + r.w / 2, r.y + 2, 1, r.h - 4), BORDER);
            }
            continue;
        }
        let enabled = b.state & TBSTATE_ENABLED != 0;
        let down = b.state & TBSTATE_PRESSED != 0 || (pressed == Some(i) && inside);
        let checked = b.state & TBSTATE_CHECKED != 0;
        if down || checked {
            fill(dc, r, PRESSED);
            frame(dc, r, ACCENT);
        } else if (hot == Some(i) && enabled) || b.state & TBSTATE_MARKED != 0 {
            fill(dc, r, 0xe5f1fb);
            frame(dc, r, 0x99c9ef);
        }
        let Some(t) = bar(h) else { break };
        let arrow = if has_arrow(t, b) { ARROW } else { 0 };
        let shift = if down { 1 } else { 0 };
        let (bw, bh) = t.bitmap;
        let list = st & TBSTYLE_LIST != 0;
        let list_h = if hot == Some(i) && t.hot_images != 0 { t.hot_images } else { images(t) };
        let disabled_list = t.disabled_images;
        let show_text = shows_text(t, b, st);
        let body = Rect::new(r.x, r.y, r.w - arrow, r.h);
        let (ix, iy) = if list {
            (body.x + 4, body.y + (body.h - bh) / 2)
        } else {
            (body.x + (body.w - bw) / 2, body.y + 3)
        };
        if b.image >= 0 {
            if !enabled && disabled_list != 0 {
                imagelist::draw(
                    disabled_list,
                    b.image,
                    dc,
                    ix + shift,
                    iy + shift,
                    ILD_TRANSPARENT,
                    CLR_DEFAULT,
                    CLR_NONE,
                    false,
                );
            } else {
                imagelist::draw(
                    list_h,
                    b.image,
                    dc,
                    ix + shift,
                    iy + shift,
                    ILD_TRANSPARENT,
                    CLR_DEFAULT,
                    CLR_NONE,
                    !enabled,
                );
            }
        }
        if show_text && let Some(s) = &b.text {
            let colour = if enabled { TEXT } else { GRAY_TEXT };
            let tw = width_of(dc, s);
            let lh = controls::line_height(dc);
            let (tx, ty) = if list {
                let img = if b.image == I_IMAGENONE { 0 } else { bw + 4 };
                (body.x + 4 + img, body.y + (body.h - lh) / 2)
            } else {
                (body.x + (body.w - tw) / 2, body.y + 3 + bh + 1)
            };
            draw(dc, tx + shift, ty + shift, s, colour);
        }
        if arrow > 0 {
            if b.style & BTNS_WHOLEDROPDOWN == 0 {
                fill(dc, Rect::new(r.right() - arrow, r.y + 3, 1, r.h - 6), BORDER);
            }
            let (cx, cy) = (r.right() - arrow / 2, r.y + r.h / 2);
            for k in 0..3 {
                fill(
                    dc,
                    Rect::new(cx - 2 + k, cy - 1 + k, 5 - 2 * k, 1),
                    if enabled { TEXT } else { GRAY_TEXT },
                );
            }
        }
    }
    gdi::delete(dc);
}

// ---- Clicks ----------------------------------------------------------------

fn notify_target(h: u64) -> u64 {
    bar(h).map_or(0, |t| t.notify)
}

fn send_command(h: u64, command: i32) {
    let target = notify_target(h);
    if target == 0 {
        return;
    }
    // NM_CLICK with an NMMOUSE: the item and the point.
    let mut buf = [0u8; 56];
    header(&mut buf, h, super::id_of(h), NM_CLICK);
    put64(&mut buf, 24, command as u32 as u64);
    super::notify_to(target, &mut buf);
    let unicode = controls::unicode(target);
    user::send(target, wm::COMMAND, command as u16 as u64, h, unicode);
}

/// Sends `TBN_DROPDOWN` for button `i`.
fn drop_down(h: u64, i: usize) -> i64 {
    let target = notify_target(h);
    let Some(b) = bar(h).and_then(|t| t.buttons.get(i)).cloned() else { return 0 };
    let mut buf = [0u8; 96];
    header(&mut buf, h, super::id_of(h), TBN_DROPDOWN);
    put32(&mut buf, 24, b.command as u32);
    put32(&mut buf, 32, b.image as u32);
    put32(&mut buf, 36, b.command as u32);
    buf[40] = b.state;
    buf[41] = b.style;
    put64(&mut buf, 48, b.data);
    let r = b.rect;
    put32(&mut buf, 80, r.x as u32);
    put32(&mut buf, 84, r.y as u32);
    put32(&mut buf, 88, r.right() as u32);
    put32(&mut buf, 92, r.bottom() as u32);
    super::notify_to(target, &mut buf)
}

/// A finished click on button `i`: check buttons and groups, then the
/// command.
fn clicked(h: u64, i: usize) {
    let Some(t) = bar(h) else { return };
    let Some(b) = t.buttons.get(i).cloned() else { return };
    if b.style & BTNS_CHECK != 0 {
        if b.style & BTNS_GROUP != 0 {
            // The contiguous run of group buttons around `i`.
            let is_group =
                |x: &Button| x.style & (BTNS_CHECK | BTNS_GROUP) == BTNS_CHECK | BTNS_GROUP;
            let mut s = i;
            while s > 0 && is_group(&t.buttons[s - 1]) {
                s -= 1;
            }
            let mut e = i;
            while e + 1 < t.buttons.len() && is_group(&t.buttons[e + 1]) {
                e += 1;
            }
            for k in s..=e {
                t.buttons[k].state &= !TBSTATE_CHECKED;
            }
            t.buttons[i].state |= TBSTATE_CHECKED;
        } else {
            t.buttons[i].state ^= TBSTATE_CHECKED;
        }
    }
    user::invalidate(h, None, true);
    send_command(h, b.command);
}

fn mouse_down(h: u64, x: i32, y: i32) {
    let Some(i) = hit(h, x, y) else { return };
    let Some(t) = bar(h) else { return };
    let b = t.buttons[i].clone();
    if !usable(&b) {
        return;
    }
    if b.style & BTNS_WHOLEDROPDOWN != 0
        || (b.style & BTNS_DROPDOWN != 0 && (!has_arrow(t, &b) || x >= b.rect.right() - ARROW))
    {
        t.buttons[i].state |= TBSTATE_PRESSED;
        user::invalidate(h, None, true);
        drop_down(h, i);
        if let Some(b) = bar(h).and_then(|t| t.buttons.get_mut(i)) {
            b.state &= !TBSTATE_PRESSED;
        }
        user::invalidate(h, None, true);
        return;
    }
    t.pressed = Some(i);
    t.inside = true;
    user::set_capture(h);
    user::invalidate(h, None, true);
}

fn mouse_up(h: u64, x: i32, y: i32) {
    let Some(t) = bar(h) else { return };
    let Some(i) = t.pressed.take() else { return };
    if user::capture() == h {
        user::set_capture(0);
    }
    user::invalidate(h, None, true);
    if hit(h, x, y) == Some(i) {
        clicked(h, i);
    }
}

fn mouse_move(h: u64, x: i32, y: i32) {
    let under = hit(h, x, y);
    let Some(t) = bar(h) else { return };
    if let Some(i) = t.pressed {
        let inside = under == Some(i);
        if inside != t.inside {
            t.inside = inside;
            user::invalidate(h, None, true);
        }
        return;
    }
    let hot = under.filter(|&i| usable(&t.buttons[i]));
    if hot != t.hot {
        t.hot = hot;
        user::invalidate(h, None, true);
    }
}

// ---- Messages --------------------------------------------------------------

fn write_button(p: u64, b: &Button, string_index: i64) {
    // SAFETY: the program passes room for a TBBUTTON.
    let out = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 32) };
    put32(out, 0, b.image as u32);
    put32(out, 4, b.command as u32);
    out[8] = b.state;
    out[9] = b.style;
    out[10..16].fill(0);
    put64(out, 16, b.data);
    put64(out, 24, string_index as u64);
}

/// `TBBUTTONINFO`: get or set the fields `dwMask` names.
fn button_info(h: u64, command: u64, p: u64, set: bool, unicode: bool) -> i64 {
    if p == 0 {
        return -1;
    }
    // SAFETY: the program passes a TBBUTTONINFO (48 bytes).
    let info = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 48) };
    let mask = get32(info, 4);
    let i = if mask & TBIF_BYINDEX != 0 { Some(command as usize) } else { index_of(h, command) };
    let Some(i) = i.filter(|&i| bar(h).is_some_and(|t| i < t.buttons.len())) else { return -1 };
    let Some(b) = bar(h).map(|t| &mut t.buttons[i]) else { return -1 };
    if set {
        if mask & TBIF_COMMAND != 0 {
            b.command = get32(info, 8) as i32;
        }
        if mask & TBIF_IMAGE != 0 {
            b.image = get32(info, 12) as i32;
        }
        if mask & TBIF_STATE != 0 {
            b.state = info[16];
        }
        if mask & TBIF_STYLE != 0 {
            b.style = info[17];
        }
        if mask & TBIF_SIZE != 0 {
            b.cx = u16::from_le_bytes([info[18], info[19]]) as i32;
        }
        if mask & TBIF_LPARAM != 0 {
            b.data = get64(info, 24);
        }
        if mask & TBIF_TEXT != 0 {
            let tp = get64(info, 32);
            b.text = (tp != 0).then(|| user::read_text(tp, unicode));
        }
        relayout(h);
    } else {
        put32(info, 8, b.command as u32);
        put32(info, 12, b.image as u32);
        info[16] = b.state;
        info[17] = b.style;
        info[18..20].copy_from_slice(&(b.rect.w as u16).to_le_bytes());
        put64(info, 24, b.data);
        if mask & TBIF_TEXT != 0 {
            let (tp, cap) = (get64(info, 32), get32(info, 40) as usize);
            if tp != 0 && cap > 0 {
                user::write_text(b.text.as_deref().unwrap_or(""), tp, cap, unicode);
            }
        }
    }
    i as i64
}

fn add_strings(h: u64, hinst: u64, lparam: u64, unicode: bool) -> i64 {
    let Some(t) = bar(h) else { return -1 };
    let first = t.strings.len() as i64;
    if hinst != 0 {
        let Some(s) = super::resource_string(hinst, lparam as u32) else { return -1 };
        // A resource string can hold several, split at its first
        // character when that is not a letter or digit.
        let mut chars = s.chars();
        match chars.next() {
            Some(sep) if !sep.is_alphanumeric() => {
                let rest: String = chars.collect();
                t.strings.extend(rest.split(sep).filter(|p| !p.is_empty()).map(String::from));
            }
            _ => t.strings.push(s),
        }
        return first;
    }
    // A list of strings, each ended by a NUL, with an empty one last.
    let mut p = lparam;
    let unit = if unicode { 2 } else { 1 };
    loop {
        let s = user::read_text(p, unicode);
        if s.is_empty() {
            break;
        }
        p += (user::text_len(&s, unicode) as u64 + 1) * unit;
        t.strings.push(s);
    }
    first
}

/// `TB_ADDBITMAP`: images from a bitmap handle, a bitmap resource or the
/// standard sets.
fn add_bitmap(h: u64, n: u64, p: u64) -> i64 {
    if p == 0 {
        return -1;
    }
    // SAFETY: the program passes a TBADDBITMAP (instance, id).
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, 16) };
    let (hinst, id) = (get64(b, 0), get64(b, 8));
    let list = own_images(h);
    let r = if hinst == HINST_COMMCTRL {
        imagelist::add_standard(list, id as u32)
    } else if hinst == 0 {
        match imagelist::bitmap_pixels(id) {
            Some((w, hh, px)) => imagelist::add_pixels(list, w, hh, &px, Mask::Colour(0xc0c0c0)),
            None => -1,
        }
    } else {
        add_resource_bitmap(list, hinst, id)
    };
    if r < 0 {
        return imagelist::add_blank(list, n as usize) as i64;
    }
    user::invalidate(h, None, true);
    r as i64
}

/// Adds the images of bitmap resource `id` of module `hinst`; light
/// gray is the background, as in toolbar bitmaps.
pub fn add_resource_bitmap(list: u64, hinst: u64, id: u64) -> i32 {
    let Some((w, hh, px)) = resource_bitmap(hinst, id) else { return -1 };
    imagelist::add_pixels(list, w, hh, &px, Mask::Colour(0xc0c0c0))
}

/// A `BITMAP` resource (a number or a name) decoded.
pub fn resource_bitmap(hinst: u64, id: u64) -> Option<(i32, i32, Vec<u32>)> {
    use crate::resources::{self, Id};
    let name = if id < 0x10000 { Id::Num(id as u16) } else { Id::from_arg(id, true) };
    let found = resources::find(hinst, &Id::Num(2), &name, None)?;
    let (at, size) = resources::data(found, hinst)?;
    // SAFETY: `resources::data` returns a span inside the mapped image.
    let bytes = unsafe { core::slice::from_raw_parts(at as *const u8, size as usize) };
    gdi::decode_dib(bytes)
}

pub extern "win64" fn toolbar_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE.get().insert(h, new_toolbar(super::parent_of(h)));
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::CREATE => {
            if controls::style(h) & TBSTYLE_TOOLTIPS != 0 {
                let tips = super::create_child(
                    "tooltips_class32",
                    "",
                    ws::CHILD,
                    Rect::default(),
                    h,
                    0,
                    0,
                );
                if let Some(t) = bar(h) {
                    t.tooltips = tips;
                }
            }
            0
        }
        wm::NCDESTROY => {
            if let Some(t) = STATE.get().remove(&h)
                && t.own_images != 0
            {
                imagelist::destroy(t.own_images);
            }
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::SIZE => {
            if bar(h).is_some_and(|t| !t.aligning) {
                autosize(h);
            }
            0
        }
        wm::SETFONT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            relayout(h);
            r
        }
        wm::PAINT => {
            paint(h);
            0
        }
        wm::ERASEBKGND => 1,
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            mouse_down(h, lo(lparam), hi(lparam));
            0
        }
        wm::LBUTTONUP => {
            mouse_up(h, lo(lparam), hi(lparam));
            0
        }
        wm::MOUSEMOVE => {
            mouse_move(h, lo(lparam), hi(lparam));
            0
        }
        super::WM_MOUSELEAVE => {
            if let Some(t) = bar(h)
                && t.hot.take().is_some()
            {
                user::invalidate(h, None, true);
            }
            0
        }
        wm::CAPTURECHANGED => {
            if let Some(t) = bar(h)
                && t.pressed.take().is_some()
            {
                user::invalidate(h, None, true);
            }
            0
        }
        super::WM_NOTIFY => {
            // The tooltip asks for a button's text: ask the parent, or
            // use the button's own.
            if lparam == 0 {
                return 0;
            }
            // SAFETY: WM_NOTIFY carries an NMHDR.
            let hdr = unsafe { core::slice::from_raw_parts(lparam as *const u8, 24) };
            let (from, id, code) = (get64(hdr, 0), get64(hdr, 8), get32(hdr, 16) as i32);
            if code == tooltip::TTN_GETDISPINFOW && from == bar(h).map_or(0, |t| t.tooltips) {
                let (mut text, _) = tooltip::query(notify_target(h), from, id, 0, 0);
                if text.is_empty() {
                    text = button(h, id).and_then(|b| b.text.clone()).unwrap_or_default();
                }
                // SAFETY: the tooltip sent an NMTTDISPINFOW.
                unsafe { tooltip::answer_dispinfo(lparam, &text) };
                return 0;
            }
            // Other notifications from the tooltip go to the parent.
            super::notify_to(notify_target(h), unsafe {
                // SAFETY: an NMHDR-led structure; only the header is read
                // by the code that forwards it.
                core::slice::from_raw_parts_mut(lparam as *mut u8, 24)
            })
        }
        TB_BUTTONSTRUCTSIZE => {
            if let Some(t) = bar(h) {
                t.struct_size = (wparam as usize).clamp(20, 64);
            }
            0
        }
        TB_ADDBUTTONSA | TB_ADDBUTTONSW | TB_INSERTBUTTONA | TB_INSERTBUTTONW => {
            let insert = matches!(msg, TB_INSERTBUTTONA | TB_INSERTBUTTONW);
            let unicode = matches!(msg, TB_ADDBUTTONSW | TB_INSERTBUTTONW);
            let n = if insert { 1 } else { wparam as usize };
            if lparam == 0 || n > 4096 {
                return 0;
            }
            let size = bar(h).map_or(32, |t| t.struct_size);
            // SAFETY: the program passes `n` TBBUTTONs.
            let new = unsafe { read_buttons(h, lparam, n, size, unicode) };
            let Some(t) = bar(h) else { return 0 };
            if insert {
                let at = (wparam as usize).min(t.buttons.len());
                t.buttons.splice(at..at, new);
            } else {
                t.buttons.extend(new);
            }
            relayout(h);
            1
        }
        TB_DELETEBUTTON => {
            let Some(t) = bar(h) else { return 0 };
            if (wparam as usize) >= t.buttons.len() {
                return 0;
            }
            t.buttons.remove(wparam as usize);
            t.hot = None;
            t.pressed = None;
            relayout(h);
            1
        }
        TB_GETBUTTON => {
            let Some(b) = bar(h).and_then(|t| t.buttons.get(wparam as usize)).cloned() else {
                return 0;
            };
            if lparam != 0 {
                let index = b
                    .text
                    .as_ref()
                    .and_then(|s| bar(h)?.strings.iter().position(|x| x == s))
                    .map_or(-1, |i| i as i64);
                write_button(lparam, &b, index);
            }
            1
        }
        TB_BUTTONCOUNT => bar(h).map_or(0, |t| t.buttons.len() as i64),
        TB_COMMANDTOINDEX => index_of(h, wparam).map_or(-1, |i| i as i64),
        TB_ENABLEBUTTON | TB_CHECKBUTTON | TB_PRESSBUTTON | TB_HIDEBUTTON | TB_INDETERMINATE
        | TB_MARKBUTTON => {
            let bit = match msg {
                TB_ENABLEBUTTON => TBSTATE_ENABLED,
                TB_CHECKBUTTON => TBSTATE_CHECKED,
                TB_PRESSBUTTON => TBSTATE_PRESSED,
                TB_HIDEBUTTON => TBSTATE_HIDDEN,
                TB_INDETERMINATE => TBSTATE_INDETERMINATE,
                _ => TBSTATE_MARKED,
            };
            let Some(b) = button(h, wparam) else { return 0 };
            if lparam as u16 != 0 {
                b.state |= bit;
            } else {
                b.state &= !bit;
            }
            if msg == TB_HIDEBUTTON {
                relayout(h);
            } else {
                user::invalidate(h, None, true);
            }
            1
        }
        TB_ISBUTTONENABLED
        | TB_ISBUTTONCHECKED
        | TB_ISBUTTONPRESSED
        | TB_ISBUTTONHIDDEN
        | TB_ISBUTTONINDETERMINATE
        | TB_ISBUTTONHIGHLIGHTED => {
            let bit = match msg {
                TB_ISBUTTONENABLED => TBSTATE_ENABLED,
                TB_ISBUTTONCHECKED => TBSTATE_CHECKED,
                TB_ISBUTTONPRESSED => TBSTATE_PRESSED,
                TB_ISBUTTONHIDDEN => TBSTATE_HIDDEN,
                TB_ISBUTTONINDETERMINATE => TBSTATE_INDETERMINATE,
                _ => TBSTATE_MARKED,
            };
            button(h, wparam).map_or(-1, |b| (b.state & bit) as i64)
        }
        TB_SETSTATE => {
            let Some(b) = button(h, wparam) else { return 0 };
            let hidden = (b.state ^ lparam as u8) & TBSTATE_HIDDEN != 0;
            b.state = lparam as u8;
            if hidden {
                relayout(h);
            } else {
                user::invalidate(h, None, true);
            }
            1
        }
        TB_GETSTATE => button(h, wparam).map_or(-1, |b| b.state as i64),
        TB_ADDBITMAP => add_bitmap(h, wparam, lparam),
        TB_LOADIMAGES => {
            let list = own_images(h);
            if lparam == HINST_COMMCTRL {
                imagelist::add_standard(list, wparam as u32);
            }
            user::invalidate(h, None, true);
            bar(h).map_or(0, |t| imagelist::get(images(t)).map_or(0, |l| l.images.len() as i64))
        }
        TB_ADDSTRINGA | TB_ADDSTRINGW => add_strings(h, wparam, lparam, msg == TB_ADDSTRINGW),
        TB_GETITEMRECT | TB_GETRECT => {
            let i = if msg == TB_GETRECT { index_of(h, wparam) } else { Some(wparam as usize) };
            let Some(b) = i.and_then(|i| bar(h)?.buttons.get(i)) else { return 0 };
            if lparam != 0 {
                let r = b.rect;
                // SAFETY: the program passes a RECT.
                unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            }
            1
        }
        TB_SETBUTTONSIZE => {
            if let Some(t) = bar(h) {
                let (w, hh) = (lo(lparam), hi(lparam));
                t.button =
                    (if w > 0 { w } else { t.button.0 }, if hh > 0 { hh } else { t.button.1 });
                t.button_set = true;
            }
            relayout(h);
            1
        }
        TB_GETBUTTONSIZE => {
            let Some(t) = bar(h) else { return 0 };
            let b = t.buttons.iter().find(|b| b.style & BTNS_SEP == 0 && !b.rect.is_empty());
            let (w, hh) = b.map_or(t.button, |b| (b.rect.w, b.rect.h));
            user::make_lparam(w, hh) as i64
        }
        TB_SETBUTTONWIDTH => {
            if let Some(t) = bar(h) {
                t.width_limits = (lo(lparam), hi(lparam));
            }
            relayout(h);
            1
        }
        TB_SETBITMAPSIZE => {
            if let Some(t) = bar(h) {
                t.bitmap = (lo(lparam).max(1), hi(lparam).max(1));
                if !t.button_set {
                    t.button = (t.bitmap.0 + 7, t.bitmap.1 + 6);
                }
            }
            relayout(h);
            1
        }
        TB_AUTOSIZE => {
            autosize(h);
            user::invalidate(h, None, true);
            0
        }
        TB_GETTOOLTIPS => bar(h).map_or(0, |t| t.tooltips as i64),
        TB_SETTOOLTIPS => {
            if let Some(t) = bar(h) {
                t.tooltips = wparam;
            }
            layout(h);
            0
        }
        TB_SETPARENT => {
            let Some(t) = bar(h) else { return 0 };
            core::mem::replace(&mut t.notify, wparam) as i64
        }
        TB_GETROWS => bar(h).map_or(1, |t| t.rows as i64),
        TB_SETCMDID => {
            let Some(b) = bar(h).and_then(|t| t.buttons.get_mut(wparam as usize)) else { return 0 };
            b.command = lparam as i32;
            1
        }
        TB_CHANGEBITMAP => {
            let Some(b) = button(h, wparam) else { return 0 };
            b.image = lparam as i32;
            user::invalidate(h, None, true);
            1
        }
        TB_GETBITMAP => button(h, wparam).map_or(0, |b| b.image as i64),
        TB_GETBUTTONTEXTA | TB_GETBUTTONTEXTW => {
            let unicode = msg == TB_GETBUTTONTEXTW;
            let Some(b) = button(h, wparam) else { return -1 };
            let s = b.text.clone().unwrap_or_default();
            let len = user::text_len(&s, unicode);
            if lparam != 0 {
                user::write_text(&s, lparam, len + 1, unicode);
            }
            len as i64
        }
        TB_SETINDENT => {
            if let Some(t) = bar(h) {
                t.indent = wparam as i32;
            }
            relayout(h);
            1
        }
        TB_SETIMAGELIST | TB_SETHOTIMAGELIST | TB_SETDISABLEDIMAGELIST => {
            let Some(t) = bar(h) else { return 0 };
            let slot = match msg {
                TB_SETIMAGELIST => &mut t.images,
                TB_SETHOTIMAGELIST => &mut t.hot_images,
                _ => &mut t.disabled_images,
            };
            let old = core::mem::replace(slot, lparam);
            if msg == TB_SETIMAGELIST
                && let Some(l) = imagelist::get(lparam)
            {
                t.bitmap = (l.w, l.h);
                if !t.button_set {
                    t.button = (l.w + 7, l.h + 6);
                }
            }
            relayout(h);
            old as i64
        }
        TB_GETIMAGELIST => bar(h).map_or(0, |t| images(t) as i64),
        TB_GETHOTIMAGELIST => bar(h).map_or(0, |t| t.hot_images as i64),
        TB_GETDISABLEDIMAGELIST => bar(h).map_or(0, |t| t.disabled_images as i64),
        TB_SETSTYLE => {
            if let Some(w) = user::window(h) {
                w.style = lparam as u32;
            }
            relayout(h);
            0
        }
        TB_GETSTYLE => controls::style(h) as i64,
        TB_SETMAXTEXTROWS => {
            if let Some(t) = bar(h) {
                t.text_rows = wparam as u32;
            }
            relayout(h);
            1
        }
        TB_GETTEXTROWS => bar(h).map_or(0, |t| t.text_rows as i64),
        TB_GETBUTTONINFOW | TB_GETBUTTONINFOA => {
            button_info(h, wparam, lparam, false, msg == TB_GETBUTTONINFOW)
        }
        TB_SETBUTTONINFOW | TB_SETBUTTONINFOA => {
            (button_info(h, wparam, lparam, true, msg == TB_SETBUTTONINFOW) >= 0) as i64
        }
        TB_HITTEST => {
            if lparam == 0 {
                return -1;
            }
            // SAFETY: the program passes a POINT.
            let p = unsafe { *(lparam as *const [i32; 2]) };
            match hit(h, p[0], p[1]) {
                Some(i) if bar(h).is_some_and(|t| t.buttons[i].style & BTNS_SEP != 0) => {
                    -(i as i64) - 1
                }
                Some(i) => i as i64,
                None => -1 - bar(h).map_or(0, |t| t.buttons.len() as i64),
            }
        }
        TB_SETDRAWTEXTFLAGS => 0,
        TB_GETHOTITEM => bar(h).and_then(|t| t.hot).map_or(-1, |i| i as i64),
        TB_SETHOTITEM => {
            let Some(t) = bar(h) else { return -1 };
            let old = t.hot.map_or(-1, |i| i as i64);
            t.hot = usize::try_from(wparam as i64).ok().filter(|&i| i < t.buttons.len());
            user::invalidate(h, None, true);
            old
        }
        TB_GETMAXSIZE => {
            let Some(t) = bar(h) else { return 0 };
            let w = t.buttons.iter().map(|b| b.rect.right()).max().unwrap_or(0);
            let hh = t.buttons.iter().map(|b| b.rect.bottom()).max().unwrap_or(0);
            if lparam != 0 {
                // SAFETY: the program passes a SIZE.
                unsafe { *(lparam as *mut [i32; 2]) = [w, hh] };
            }
            1
        }
        TB_SETEXTENDEDSTYLE => {
            let Some(t) = bar(h) else { return 0 };
            let old = t.ext_style;
            t.ext_style = if wparam != 0 {
                (old & !(wparam as u32)) | (lparam as u32 & wparam as u32)
            } else {
                lparam as u32
            };
            relayout(h);
            old as i64
        }
        TB_GETEXTENDEDSTYLE => bar(h).map_or(0, |t| t.ext_style as i64),
        TB_GETPADDING => bar(h).map_or(0, |t| user::make_lparam(t.padding.0, t.padding.1) as i64),
        TB_SETPADDING => {
            let Some(t) = bar(h) else { return 0 };
            let old = user::make_lparam(t.padding.0, t.padding.1) as i64;
            t.padding = (lo(lparam), hi(lparam));
            relayout(h);
            old
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
