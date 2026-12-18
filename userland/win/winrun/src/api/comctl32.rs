//! COMCTL32.dll: the common controls' functions, from Microsoft's public
//! documentation. The controls themselves are window classes in
//! `crate::comctl`; here are the functions programs call to set them up
//! (`InitCommonControls(Ex)`, `CreateToolbarEx`, `CreateStatusWindow`,
//! `CreateUpDownControl`), image lists, subclassing and
//! `_TrackMouseEvent`.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::exports;
use crate::comctl::imagelist::{self, Mask};
use crate::comctl::{self, CLR_DEFAULT, status, subclass, toolbar};
use crate::controls;
use crate::gdi;
use crate::user::{self, read_text, ws};
use foddi_gfx::Rect;

exports! {
    CreateStatusWindowA, CreateStatusWindowW, CreateToolbarEx, CreateUpDownControl,
    DefSubclassProc, DrawStatusTextA, DrawStatusTextW, GetWindowSubclass, ImageList_Add,
    ImageList_AddMasked, ImageList_Create, ImageList_Destroy, ImageList_Draw, ImageList_DrawEx,
    ImageList_Duplicate, ImageList_GetBkColor, ImageList_GetIconSize, ImageList_GetImageCount,
    ImageList_LoadImageA, ImageList_LoadImageW, ImageList_GetIcon, ImageList_Remove, ImageList_Replace, ImageList_ReplaceIcon,
    ImageList_SetBkColor, ImageList_SetIconSize, ImageList_SetImageCount, InitCommonControls,
    InitCommonControlsEx, InitMUILanguage, RemoveWindowSubclass, SetWindowSubclass,
    _TrackMouseEvent,
}

/// The functions COMCTL32 also exports by ordinal, with the ordinals the
/// documentation gives.
pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
    Some(match n {
        17 => b"InitCommonControls",
        410 => b"SetWindowSubclass",
        411 => b"GetWindowSubclass",
        412 => b"RemoveWindowSubclass",
        413 => b"DefSubclassProc",
        _ => return None,
    })
}

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

const TB_BUTTONSTRUCTSIZE: u32 = 0x041e;
const TB_SETBUTTONSIZE: u32 = 0x041f;
const TB_SETBITMAPSIZE: u32 = 0x0420;
const TB_ADDBITMAP: u32 = 0x0413;
const TB_ADDBUTTONSW: u32 = 0x0444;
const TB_AUTOSIZE: u32 = 0x0421;
const UDM_SETRANGE: u32 = 0x0465;
const UDM_SETPOS: u32 = 0x0467;
const UDM_SETBUDDY: u32 = 0x0469;

extern "win64" fn InitCommonControls() {
    controls::ensure_registered();
}

extern "win64" fn InitCommonControlsEx(p: *const u32) -> BOOL {
    controls::ensure_registered();
    // INITCOMMONCONTROLSEX: dwSize must be right.
    // SAFETY: the program passes the structure or null.
    if p.is_null() || unsafe { *p } != 8 {
        return FALSE;
    }
    TRUE
}

extern "win64" fn InitMUILanguage(_lang: u16) {}

extern "win64" fn CreateStatusWindowA(style: u32, text: u64, parent: u64, id: u32) -> u64 {
    status_window(style, &read_text(text, false), parent, id)
}

extern "win64" fn CreateStatusWindowW(style: u32, text: u64, parent: u64, id: u32) -> u64 {
    status_window(style, &read_text(text, true), parent, id)
}

fn status_window(style: u32, text: &str, parent: u64, id: u32) -> u64 {
    comctl::create_child(
        "msctls_statusbar32",
        text,
        style | ws::CHILD,
        Rect::default(),
        parent,
        id as u64,
        0,
    )
}

extern "win64" fn DrawStatusTextA(dc: u64, r: *const [i32; 4], text: u64, flags: u32) {
    draw_status(dc, r, &read_text(text, false), flags);
}

extern "win64" fn DrawStatusTextW(dc: u64, r: *const [i32; 4], text: u64, flags: u32) {
    draw_status(dc, r, &read_text(text, true), flags);
}

fn draw_status(dc: u64, r: *const [i32; 4], text: &str, flags: u32) {
    if r.is_null() {
        return;
    }
    // SAFETY: the program passes a RECT.
    let r = unsafe { *r };
    let rect = Rect::new(r[0], r[1], r[2] - r[0], r[3] - r[1]);
    let old = gdi::dc(dc).map(|d| {
        let f = d.font;
        if f == 0 {
            d.font = gdi::stock(gdi::DEFAULT_GUI_FONT);
        }
        f
    });
    status::draw_status_text(dc, rect, text, flags);
    if let (Some(d), Some(f)) = (gdi::dc(dc), old) {
        d.font = f;
    }
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateToolbarEx(
    parent: u64,
    style: u32,
    id: u32,
    bitmaps: i32,
    bm_inst: u64,
    bm_id: u64,
    buttons: u64,
    count: i32,
    dx_button: i32,
    dy_button: i32,
    dx_bitmap: i32,
    dy_bitmap: i32,
    struct_size: u32,
) -> u64 {
    let h = comctl::create_child(
        "ToolbarWindow32",
        "",
        style | ws::CHILD,
        Rect::default(),
        parent,
        id as u64,
        0,
    );
    if h == 0 {
        return 0;
    }
    let send = |m: u32, w: u64, l: u64| user::send(h, m, w, l, true);
    send(TB_BUTTONSTRUCTSIZE, struct_size as u64, 0);
    if dx_bitmap > 0 && dy_bitmap > 0 {
        send(TB_SETBITMAPSIZE, 0, user::make_lparam(dx_bitmap, dy_bitmap));
    }
    if dx_button > 0 && dy_button > 0 {
        send(TB_SETBUTTONSIZE, 0, user::make_lparam(dx_button, dy_button));
    }
    if bitmaps > 0 {
        let add = [bm_inst, bm_id];
        send(TB_ADDBITMAP, bitmaps as u64, add.as_ptr() as u64);
    }
    if count > 0 && buttons != 0 {
        send(TB_ADDBUTTONSW, count as u64, buttons);
    }
    send(TB_AUTOSIZE, 0, 0);
    h
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn CreateUpDownControl(
    style: u32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    parent: u64,
    id: i32,
    inst: u64,
    buddy: u64,
    upper: i32,
    lower: i32,
    pos: i32,
) -> u64 {
    let r = Rect::new(x, y, cx, cy);
    let h =
        comctl::create_child("msctls_updown32", "", style | ws::CHILD, r, parent, id as u64, inst);
    if h == 0 {
        return 0;
    }
    user::send(h, UDM_SETBUDDY, buddy, 0, true);
    user::send(h, UDM_SETRANGE, 0, user::make_lparam(upper, lower), true);
    user::send(h, UDM_SETPOS, 0, user::make_lparam(pos, 0), true);
    h
}

// ---- Subclassing and mouse tracking ----------------------------------------

extern "win64" fn SetWindowSubclass(h: u64, proc_: u64, id: u64, data: u64) -> BOOL {
    subclass::set(h, proc_, id, data) as BOOL
}

extern "win64" fn GetWindowSubclass(h: u64, proc_: u64, id: u64, data: *mut u64) -> BOOL {
    match subclass::get(h, proc_, id) {
        Some(d) => {
            if !data.is_null() {
                // SAFETY: the program passes a DWORD_PTR.
                unsafe { *data = d };
            }
            TRUE
        }
        None => FALSE,
    }
}

extern "win64" fn RemoveWindowSubclass(h: u64, proc_: u64, id: u64) -> BOOL {
    subclass::remove(h, proc_, id) as BOOL
}

extern "win64" fn DefSubclassProc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    subclass::def(h, msg, wparam, lparam)
}

extern "win64" fn _TrackMouseEvent(p: *mut u8) -> BOOL {
    // SAFETY: the program passes a TRACKMOUSEEVENT.
    unsafe { comctl::track_mouse(p) as BOOL }
}

// ---- Image lists -----------------------------------------------------------

extern "win64" fn ImageList_Create(cx: i32, cy: i32, flags: u32, _initial: i32, _grow: i32) -> u64 {
    imagelist::create(cx, cy, flags)
}

extern "win64" fn ImageList_Destroy(h: u64) -> BOOL {
    imagelist::destroy(h) as BOOL
}

extern "win64" fn ImageList_Duplicate(h: u64) -> u64 {
    imagelist::duplicate(h)
}

extern "win64" fn ImageList_GetImageCount(h: u64) -> i32 {
    imagelist::get(h).map_or(0, |l| l.images.len() as i32)
}

extern "win64" fn ImageList_SetImageCount(h: u64, n: u32) -> BOOL {
    let Some(l) = imagelist::get(h) else { return FALSE };
    let n = n as usize;
    if n < l.images.len() {
        l.images.truncate(n);
    } else {
        let more = n - l.images.len();
        imagelist::add_blank(h, more);
    }
    TRUE
}

extern "win64" fn ImageList_Add(h: u64, image: u64, mask: u64) -> i32 {
    imagelist::add_bitmap(h, image, mask, None)
}

extern "win64" fn ImageList_AddMasked(h: u64, image: u64, colour: u32) -> i32 {
    imagelist::add_bitmap(h, image, 0, Some(colour))
}

/// `ImageList_ReplaceIcon` (and `ImageList_AddIcon`, its macro with
/// index -1): the icon scaled to the list's size; pixels less than half
/// opaque become transparent.
extern "win64" fn ImageList_ReplaceIcon(h: u64, i: i32, icon: u64) -> i32 {
    let Some(ic) = crate::icons::get(icon) else { return -1 };
    let Some(l) = imagelist::get(h) else { return -1 };
    let px = crate::icons::scale(&ic.px, ic.width, ic.height, l.w, l.h);
    let image =
        (px.iter().map(|p| p & 0x00ff_ffff).collect(), px.iter().map(|p| p >> 24 < 128).collect());
    if i == -1 {
        l.images.push(image);
        return l.images.len() as i32 - 1;
    }
    match l.images.get_mut(i as usize) {
        Some(slot) if i >= 0 => {
            *slot = image;
            i
        }
        _ => -1,
    }
}

/// `ImageList_GetIcon`: a new icon of image `i`.
extern "win64" fn ImageList_GetIcon(h: u64, i: i32, _flags: u32) -> u64 {
    let Some(l) = imagelist::get(h) else { return 0 };
    let Some((px, mask)) = usize::try_from(i).ok().and_then(|i| l.images.get(i)) else { return 0 };
    let argb = px.iter().zip(mask).map(|(p, &m)| if m { 0 } else { 0xff00_0000 | p }).collect();
    crate::icons::from_pixels(l.w, l.h, argb)
}

extern "win64" fn ImageList_Replace(h: u64, i: i32, image: u64, mask: u64) -> BOOL {
    let Some(n) = imagelist::get(h).map(|l| l.images.len()) else { return FALSE };
    if i < 0 || i as usize >= n {
        return FALSE;
    }
    let at = imagelist::add_bitmap(h, image, mask, None);
    let Some(l) = imagelist::get(h) else { return FALSE };
    if at < 0 {
        return FALSE;
    }
    let new = l.images.remove(at as usize);
    l.images.truncate(at as usize);
    l.images[i as usize] = new;
    TRUE
}

extern "win64" fn ImageList_Remove(h: u64, i: i32) -> BOOL {
    let Some(l) = imagelist::get(h) else { return FALSE };
    if i == -1 {
        l.images.clear();
        return TRUE;
    }
    if i < 0 || i as usize >= l.images.len() {
        return FALSE;
    }
    l.images.remove(i as usize);
    TRUE
}

extern "win64" fn ImageList_Draw(h: u64, i: i32, dc: u64, x: i32, y: i32, style: u32) -> BOOL {
    imagelist::draw(h, i, dc, x, y, style, CLR_DEFAULT, CLR_DEFAULT, false) as BOOL
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn ImageList_DrawEx(
    h: u64,
    i: i32,
    dc: u64,
    x: i32,
    y: i32,
    _dx: i32,
    _dy: i32,
    bk: u32,
    fg: u32,
    style: u32,
) -> BOOL {
    imagelist::draw(h, i, dc, x, y, style, bk, fg, false) as BOOL
}

extern "win64" fn ImageList_GetIconSize(h: u64, cx: *mut i32, cy: *mut i32) -> BOOL {
    let Some(l) = imagelist::get(h) else { return FALSE };
    if cx.is_null() || cy.is_null() {
        return FALSE;
    }
    // SAFETY: the program passes two ints.
    unsafe {
        *cx = l.w;
        *cy = l.h;
    }
    TRUE
}

extern "win64" fn ImageList_SetIconSize(h: u64, cx: i32, cy: i32) -> BOOL {
    let Some(l) = imagelist::get(h) else { return FALSE };
    if cx <= 0 || cy <= 0 {
        return FALSE;
    }
    // A new size removes every image, as documented.
    l.w = cx;
    l.h = cy;
    l.images.clear();
    TRUE
}

extern "win64" fn ImageList_SetBkColor(h: u64, colour: u32) -> u32 {
    let Some(l) = imagelist::get(h) else { return comctl::CLR_NONE };
    core::mem::replace(&mut l.bk, colour)
}

extern "win64" fn ImageList_GetBkColor(h: u64) -> u32 {
    imagelist::get(h).map_or(comctl::CLR_NONE, |l| l.bk)
}

extern "win64" fn ImageList_LoadImageA(
    inst: u64,
    name: u64,
    cx: i32,
    grow: i32,
    mask: u32,
    kind: u32,
    flags: u32,
) -> u64 {
    let name = if name < 0x10000 { name } else { 0 };
    load_image(inst, name, cx, grow, mask, kind, flags)
}

extern "win64" fn ImageList_LoadImageW(
    inst: u64,
    name: u64,
    cx: i32,
    grow: i32,
    mask: u32,
    kind: u32,
    flags: u32,
) -> u64 {
    load_image(inst, name, cx, grow, mask, kind, flags)
}

/// `ImageList_LoadImage` for bitmap resources (`IMAGE_BITMAP`); the
/// image width is `cx` and the height the bitmap's.
fn load_image(inst: u64, name: u64, cx: i32, _grow: i32, mask: u32, kind: u32, _flags: u32) -> u64 {
    if kind != 0 || name == 0 {
        return 0;
    }
    let Some((w, h, px)) = toolbar::resource_bitmap(inst, name) else { return 0 };
    let cx = if cx > 0 { cx } else { h };
    let masked = mask != comctl::CLR_NONE;
    let list = imagelist::create(cx, h, if masked { imagelist::ILC_MASK } else { 0 });
    let m = if mask == CLR_DEFAULT {
        Mask::Colour(CLR_DEFAULT)
    } else if masked {
        Mask::Colour(gdi::pixel(mask))
    } else {
        Mask::None
    };
    imagelist::add_pixels(list, w, h, &px, m);
    list
}
