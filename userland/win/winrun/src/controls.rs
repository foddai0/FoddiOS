//! The standard controls (BUTTON, STATIC, EDIT) and dialog boxes, written
//! from Microsoft's public documentation of their styles, messages and
//! notifications. They are ordinary window classes whose procedures live
//! in winrun; programs reach them through thunks like any other function,
//! so they can subclass them.
//!
//! Dialog boxes are built from `DLGTEMPLATE`/`DLGTEMPLATEEX` resources
//! (`create_dialog`), run modally by `dialog_box`, and handle the keyboard
//! (Tab, Enter, Escape) in `is_dialog_message`. Message boxes are dialogs
//! made in code when there is a display.

use crate::api::user32::{brush_colour, def_window_proc, sys_colour};
use crate::gdi::{self, Object, Target};
use crate::scroll;
use crate::user::{self, Class, Create, Filter, Msg, vk, wm, ws};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use foddi_gfx::Rect;

// ---- Messages, styles and notifications ------------------------------------

pub const WM_INITDIALOG: u32 = 0x0110;
pub const WM_GETDLGCODE: u32 = 0x0087;
pub const WM_CTLCOLOREDIT: u32 = 0x0133;
pub const WM_CTLCOLORSTATIC: u32 = 0x0138;
pub const DM_GETDEFID: u32 = 0x0400;

pub const BM_GETCHECK: u32 = 0x00f0;
pub const BM_SETCHECK: u32 = 0x00f1;
pub const BM_GETSTATE: u32 = 0x00f2;
pub const BM_SETSTATE: u32 = 0x00f3;
pub const BM_CLICK: u32 = 0x00f5;
const BN_CLICKED: u32 = 0;

const BS_TYPEMASK: u32 = 0xf;
const BS_DEFPUSHBUTTON: u32 = 1;
const BS_CHECKBOX: u32 = 2;
const BS_AUTOCHECKBOX: u32 = 3;
const BS_RADIOBUTTON: u32 = 4;
const BS_3STATE: u32 = 5;
const BS_AUTO3STATE: u32 = 6;
const BS_GROUPBOX: u32 = 7;
const BS_AUTORADIOBUTTON: u32 = 9;

const SS_TYPEMASK: u32 = 0x1f;
const SS_CENTER: u32 = 1;
const SS_RIGHT: u32 = 2;

pub const EM_GETSEL: u32 = 0x00b0;
pub const EM_SETSEL: u32 = 0x00b1;
pub const EM_SCROLLCARET: u32 = 0x00b7;
pub const EM_GETMODIFY: u32 = 0x00b8;
pub const EM_SETMODIFY: u32 = 0x00b9;
pub const EM_GETLINECOUNT: u32 = 0x00ba;
pub const EM_LINEINDEX: u32 = 0x00bb;
pub const EM_LINELENGTH: u32 = 0x00c1;
pub const EM_REPLACESEL: u32 = 0x00c2;
pub const EM_GETLINE: u32 = 0x00c4;
pub const EM_LIMITTEXT: u32 = 0x00c5;
pub const EM_LINEFROMCHAR: u32 = 0x00c9;
pub const EM_SETREADONLY: u32 = 0x00cf;
const EN_SETFOCUS: u32 = 0x0100;
const EN_KILLFOCUS: u32 = 0x0200;
const EN_CHANGE: u32 = 0x0300;
const EN_UPDATE: u32 = 0x0400;

const ES_CENTER: u32 = 0x1;
const ES_RIGHT: u32 = 0x2;
const ES_MULTILINE: u32 = 0x4;
const ES_AUTOHSCROLL: u32 = 0x80;
const ES_PASSWORD: u32 = 0x20;
const ES_READONLY: u32 = 0x800;
const ES_WANTRETURN: u32 = 0x1000;
const ES_NUMBER: u32 = 0x2000;

pub(crate) const DLGC_WANTARROWS: i64 = 0x1;
const DLGC_WANTALLKEYS: i64 = 0x4;
const DLGC_HASSETSEL: i64 = 0x8;
const DLGC_DEFPUSHBUTTON: i64 = 0x10;
const DLGC_UNDEFPUSHBUTTON: i64 = 0x20;
pub(crate) const DLGC_WANTCHARS: i64 = 0x80;
const DLGC_BUTTON: i64 = 0x2000;

pub const WS_TABSTOP: u32 = 0x0001_0000;
const WS_GROUP: u32 = 0x0002_0000;
const DS_SETFONT: u32 = 0x40;

pub const IDOK: u64 = 1;
pub const IDCANCEL: u64 = 2;

/// Offsets in a dialog's window extra bytes (`DLGWINDOWEXTRA`, 64-bit).
pub const DWLP_MSGRESULT: usize = 0;
pub const DWLP_DLGPROC: usize = 8;
const DIALOG_EXTRA: usize = 48;

// ---- Colours (pixels, 0x00RRGGBB) ------------------------------------------

pub(crate) const FACE: u32 = 0xf0f0f0;
pub(crate) const BORDER: u32 = 0xadadad;
pub(crate) const PRESSED: u32 = 0xcce4f7;
pub(crate) const ACCENT: u32 = 0x0078d7;
pub(crate) const TEXT: u32 = 0x000000;
pub(crate) const GRAY_TEXT: u32 = 0x6d6d6d;
pub(crate) const WHITE: u32 = 0xffffff;

// ---- Per-control state -----------------------------------------------------

struct Edit {
    caret: usize,
    anchor: usize,
    first_line: usize,
    x_scroll: i32,
    limit: usize,
    modified: bool,
    dragging: bool,
}

struct Dialog {
    ended: Option<i64>,
    font: u64,
}

struct State {
    registered: bool,
    edits: BTreeMap<u64, Edit>,
    /// Button check state (0, 1, 2) and pressed flag.
    buttons: BTreeMap<u64, (u32, bool)>,
    dialogs: BTreeMap<u64, Dialog>,
}

struct Global(UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(UnsafeCell::new(State {
    registered: false,
    edits: BTreeMap::new(),
    buttons: BTreeMap::new(),
    dialogs: BTreeMap::new(),
}));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no caller keeps the reference across a call
    // into the program.
    unsafe { &mut *STATE.0.get() }
}

/// The names of the built-in classes by their ordinal in dialog
/// templates.
pub fn class_by_ordinal(n: u16) -> Option<&'static str> {
    Some(match n {
        0x80 => "Button",
        0x81 => "Edit",
        0x82 => "Static",
        0x83 => "ListBox",
        0x84 => "ScrollBar",
        0x85 => "ComboBox",
        _ => return None,
    })
}

/// Registers the built-in classes, once.
pub fn ensure_registered() {
    let s = state();
    if s.registered {
        return;
    }
    s.registered = true;
    let reg = register_builtin;
    reg("Button", button_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("Static", static_proc as *const () as u64, 0, 0);
    reg("Edit", edit_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("#32770", dialog_proc as *const () as u64, DIALOG_EXTRA, 0);
    reg("ScrollBar", crate::scroll::scrollbar_proc as *const () as u64, 0, 0);
    reg("ListBox", crate::lists::listbox_proc as *const () as u64, 0, user::CS_DBLCLKS);
    reg("ComboBox", crate::lists::combobox_proc as *const () as u64, 0, user::CS_DBLCLKS);
    crate::comctl::register();
}

/// Registers a class whose procedure `f` is one of winrun's own.
pub(crate) fn register_builtin(name: &str, f: u64, extra: usize, style: u32) {
    let Some(proc_) = crate::threads::thunk(f) else { return };
    user::register_class(Class {
        name: name.into(),
        atom: 0,
        style,
        wndproc: proc_,
        cls_extra: Vec::new(),
        wnd_extra: extra,
        instance: 0,
        icon: 0,
        icon_small: 0,
        // The arrow, and the I-beam over edit controls, as in Windows.
        cursor: crate::icons::load(
            0,
            &crate::resources::Id::Num(if name == "Edit" { 32513 } else { 32512 }),
            true,
            crate::icons::ICON_SIZE,
            crate::icons::ICON_SIZE,
            true,
        ),
        background: 0,
        menu_name: 0,
        unicode: true,
    });
}

// ---- Helpers ---------------------------------------------------------------

pub(crate) fn style(h: u64) -> u32 {
    user::window(h).map_or(0, |w| w.style)
}

pub(crate) fn unicode(h: u64) -> bool {
    user::window(h).is_some_and(|w| w.unicode)
}

pub(crate) fn text(h: u64) -> String {
    user::window(h).map_or(String::new(), |w| w.text.clone())
}

/// Sends `WM_COMMAND` with a notification code to the control's parent.
pub(crate) fn notify(h: u64, code: u32) {
    let Some(w) = user::window(h) else { return };
    let (parent, id) = (w.parent, w.id);
    if parent == 0 {
        return;
    }
    let u = unicode(parent);
    user::send(parent, wm::COMMAND, (id & 0xffff) | (code as u64) << 16, h, u);
}

/// A DC for painting `h` with its font selected; validates the window.
pub(crate) fn begin_paint(h: u64) -> u64 {
    let font = user::window(h).map_or(0, |w| {
        w.update = None;
        w.erase = false;
        w.font
    });
    let dc = gdi::new_dc(Target::Window { hwnd: h, whole: false });
    if let Some(d) = gdi::dc(dc) {
        d.font = if font != 0 { font } else { gdi::stock(gdi::DEFAULT_GUI_FONT) };
        d.bk_mode = 1;
    }
    dc
}

/// The background colour the parent asks for with `WM_CTLCOLOR*`, or
/// `default`. The parent may also set the text colour in the DC.
pub(crate) fn ctl_colour(h: u64, dc: u64, msg: u32, default: u32) -> u32 {
    let parent = user::window(h).map_or(0, |w| w.parent);
    if parent == 0 {
        return default;
    }
    let brush = user::send(parent, msg, dc, h, unicode(parent)) as u64;
    brush_colour(brush).unwrap_or(default)
}

/// Removes the '&' that marks a mnemonic ("&&" is a plain '&').
fn strip_mnemonic(s: &str) -> String {
    let mut out = String::new();
    let mut chars = s.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '&' {
            if chars.peek() == Some(&'&') {
                chars.next();
                out.push('&');
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// The height of a line of text in a control: the font's cell (ascent
/// and descent), which packs lines as closely as Windows controls do.
pub(crate) fn line_height(dc: u64) -> i32 {
    gdi::dc(dc).map_or(16, |d| {
        let f = gdi::face(d.face());
        f.ascent + f.descent.abs()
    })
}

pub(crate) fn width_of(dc: u64, s: &str) -> i32 {
    gdi::dc(dc).map_or(0, |d| gdi::text_width(d.face(), s))
}

pub(crate) fn draw(dc: u64, x: i32, y: i32, s: &str, colour: u32) {
    if let Some(d) = gdi::dc(dc) {
        d.text_colour = gdi::colorref(colour);
        d.text_out(x, y, s, None);
    }
}

pub(crate) fn fill(dc: u64, r: Rect, colour: u32) {
    if let Some(d) = gdi::dc(dc) {
        d.fill_rect(r.x, r.y, r.right(), r.bottom(), colour);
    }
}

pub(crate) fn frame(dc: u64, r: Rect, colour: u32) {
    fill(dc, Rect::new(r.x, r.y, r.w, 1), colour);
    fill(dc, Rect::new(r.x, r.bottom() - 1, r.w, 1), colour);
    fill(dc, Rect::new(r.x, r.y, 1, r.h), colour);
    fill(dc, Rect::new(r.right() - 1, r.y, 1, r.h), colour);
}

pub(crate) fn client(h: u64) -> Rect {
    user::window(h).map_or(Rect::default(), |w| w.client())
}

pub(crate) fn lo(v: u64) -> i32 {
    v as u16 as i16 as i32
}

pub(crate) fn hi(v: u64) -> i32 {
    (v >> 16) as u16 as i16 as i32
}

// ---- STATIC ----------------------------------------------------------------

extern "win64" fn static_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::PAINT => {
            let dc = begin_paint(h);
            let r = client(h);
            let bg = ctl_colour(h, dc, WM_CTLCOLORSTATIC, FACE);
            fill(dc, r, bg);
            let colour = gdi::dc(dc).map_or(TEXT, |d| gdi::pixel(d.text_colour));
            let s = strip_mnemonic(&text(h));
            let lh = line_height(dc);
            let mut y = 0;
            for line in s.split('\n') {
                let line = line.trim_end_matches('\r');
                let w = width_of(dc, line);
                let x = match style(h) & SS_TYPEMASK {
                    SS_CENTER => (r.w - w) / 2,
                    SS_RIGHT => r.w - w,
                    _ => 0,
                };
                draw(dc, x, y, line, colour);
                y += lh;
            }
            gdi::delete(dc);
            0
        }
        wm::SETTEXT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            user::invalidate(h, None, true);
            r
        }
        wm::NCHITTEST => -1, // HTTRANSPARENT: clicks go to the parent
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

// ---- BUTTON ----------------------------------------------------------------

fn button_kind(h: u64) -> u32 {
    style(h) & BS_TYPEMASK
}

fn button_state(h: u64) -> &'static mut (u32, bool) {
    state().buttons.entry(h).or_insert((0, false))
}

/// A click: auto check boxes and radio buttons change, the parent hears
/// `BN_CLICKED`.
fn click(h: u64) {
    match button_kind(h) {
        BS_AUTOCHECKBOX => {
            let s = button_state(h);
            s.0 = if s.0 == 0 { 1 } else { 0 };
        }
        BS_AUTO3STATE => {
            let s = button_state(h);
            s.0 = (s.0 + 1) % 3;
        }
        BS_AUTORADIOBUTTON => {
            // Unchecks the other automatic radio buttons of its group.
            let parent = user::window(h).map_or(0, |w| w.parent);
            for sib in group_of(parent, h) {
                if sib != h && button_kind(sib) == BS_AUTORADIOBUTTON {
                    button_state(sib).0 = 0;
                    user::invalidate(sib, None, true);
                }
            }
            button_state(h).0 = 1;
        }
        _ => {}
    }
    user::invalidate(h, None, true);
    notify(h, BN_CLICKED);
}

/// The controls of `parent` in the same group as `h` (a group starts at a
/// control with `WS_GROUP`).
fn group_of(parent: u64, h: u64) -> Vec<u64> {
    let all = user::children(parent);
    let Some(at) = all.iter().position(|&c| c == h) else { return Vec::new() };
    let mut start = at;
    while start > 0 && style(all[start]) & WS_GROUP == 0 {
        start -= 1;
    }
    let mut end = at + 1;
    while end < all.len() && style(all[end]) & WS_GROUP == 0 {
        end += 1;
    }
    all[start..end].to_vec()
}

fn paint_button(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let (check, pressed) = *button_state(h);
    let focused = user::focus() == h;
    let enabled = style(h) & ws::DISABLED == 0;
    let label = strip_mnemonic(&text(h));
    let lh = line_height(dc);
    let ink = if enabled { TEXT } else { GRAY_TEXT };
    match button_kind(h) {
        BS_CHECKBOX | BS_AUTOCHECKBOX | BS_3STATE | BS_AUTO3STATE | BS_RADIOBUTTON
        | BS_AUTORADIOBUTTON => {
            let bg = ctl_colour(h, dc, WM_CTLCOLORSTATIC, FACE);
            fill(dc, r, bg);
            let size = 13;
            let y = (r.h - size) / 2;
            let radio = matches!(button_kind(h), BS_RADIOBUTTON | BS_AUTORADIOBUTTON);
            let box_ = Rect::new(0, y, size, size);
            if radio {
                if let Some(d) = gdi::dc(dc) {
                    let pen =
                        gdi::add(Object::Pen(gdi::Pen { style: 0, width: 1, colour: 0x333333 }));
                    let brush = gdi::add(Object::Brush(Some(WHITE)));
                    let (op, ob) = (d.pen, d.brush);
                    (d.pen, d.brush) = (pen, brush);
                    d.ellipse(0, y, size, y + size);
                    if check != 0 {
                        if let Some(Object::Brush(b)) = gdi::get(brush) {
                            *b = Some(0x333333);
                        }
                        d.pen = gdi::stock(gdi::NULL_PEN);
                        d.ellipse(3, y + 3, size - 3, y + size - 3);
                    }
                    (d.pen, d.brush) = (op, ob);
                    gdi::delete(pen);
                    gdi::delete(brush);
                }
            } else {
                fill(dc, box_, WHITE);
                frame(dc, box_, 0x333333);
                if check == 1 {
                    // A check mark: two strokes.
                    for i in 0..3 {
                        fill(dc, Rect::new(3 + i, y + 6 + i, 1, 2), 0x333333);
                    }
                    for i in 0..5 {
                        fill(dc, Rect::new(6 + i, y + 7 - i, 1, 2), 0x333333);
                    }
                } else if check == 2 {
                    fill(dc, Rect::new(3, y + 3, size - 6, size - 6), 0x333333);
                }
            }
            draw(dc, size + 6, (r.h - lh) / 2, &label, ink);
            if focused {
                let w = width_of(dc, &label);
                frame(dc, Rect::new(size + 4, (r.h - lh) / 2, w + 4, lh), 0x888888);
            }
        }
        BS_GROUPBOX => {
            let bg = ctl_colour(h, dc, WM_CTLCOLORSTATIC, FACE);
            let w = width_of(dc, &label);
            frame(dc, Rect::new(0, lh / 2, r.w, r.h - lh / 2), 0xdcdcdc);
            fill(dc, Rect::new(6, 0, w + 4, lh), bg);
            draw(dc, 8, 0, &label, ink);
        }
        kind => {
            let default = kind == BS_DEFPUSHBUTTON || focused;
            fill(dc, r, if pressed { PRESSED } else { 0xe1e1e1 });
            frame(dc, r, if default { ACCENT } else { BORDER });
            if default {
                frame(dc, Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2), ACCENT);
            }
            let w = width_of(dc, &label);
            draw(dc, (r.w - w) / 2, (r.h - lh) / 2, &label, ink);
        }
    }
    gdi::delete(dc);
}

extern "win64" fn button_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::PAINT => {
            paint_button(h);
            0
        }
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            if style(h) & ws::DISABLED == 0 {
                user::set_focus(h);
                user::set_capture(h);
                button_state(h).1 = true;
                user::invalidate(h, None, true);
            }
            0
        }
        wm::LBUTTONUP => {
            let was = core::mem::replace(&mut button_state(h).1, false);
            if user::capture() == h {
                user::set_capture(0);
            }
            user::invalidate(h, None, true);
            if was && client(h).contains(lo(lparam), hi(lparam)) {
                click(h);
            }
            0
        }
        wm::KEYDOWN if wparam as u32 == vk::SPACE => {
            click(h);
            0
        }
        wm::SETFOCUS | wm::KILLFOCUS => {
            user::invalidate(h, None, true);
            0
        }
        BM_CLICK => {
            click(h);
            0
        }
        BM_GETCHECK => button_state(h).0 as i64,
        BM_SETCHECK => {
            button_state(h).0 = wparam as u32;
            user::invalidate(h, None, true);
            0
        }
        BM_GETSTATE => {
            let (c, p) = *button_state(h);
            (c | if p { 4 } else { 0 } | if user::focus() == h { 8 } else { 0 }) as i64
        }
        BM_SETSTATE => {
            button_state(h).1 = wparam != 0;
            user::invalidate(h, None, true);
            0
        }
        WM_GETDLGCODE => {
            DLGC_BUTTON
                | match button_kind(h) {
                    BS_DEFPUSHBUTTON => DLGC_DEFPUSHBUTTON,
                    0 => DLGC_UNDEFPUSHBUTTON,
                    _ => 0,
                }
        }
        wm::SETTEXT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            user::invalidate(h, None, true);
            r
        }
        wm::NCDESTROY => {
            state().buttons.remove(&h);
            0
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

// ---- EDIT ------------------------------------------------------------------

fn edit(h: u64) -> &'static mut Edit {
    state().edits.entry(h).or_insert(Edit {
        caret: 0,
        anchor: 0,
        first_line: 0,
        x_scroll: 0,
        limit: 30_000,
        modified: false,
        dragging: false,
    })
}

fn chars(h: u64) -> Vec<char> {
    text(h).chars().collect()
}

/// Whether a multi-line edit wraps long lines at its right edge: it
/// does unless it scrolls sideways (ES_AUTOHSCROLL or WS_HSCROLL).
fn wraps(h: u64) -> bool {
    let st = style(h);
    st & ES_MULTILINE != 0 && st & (ES_AUTOHSCROLL | scroll::WS_HSCROLL) == 0
}

/// Start index of each line shown on screen: "\r\n" or "\n" ends a
/// line, and so does the right edge of an edit that wraps words.
fn line_starts(h: u64, c: &[char]) -> Vec<usize> {
    let mut v = alloc::vec![0];
    let room = client(h).w - 2 * MARGIN;
    if !wraps(h) || room <= 0 {
        for (i, &ch) in c.iter().enumerate() {
            if ch == '\n' {
                v.push(i + 1);
            }
        }
        return v;
    }
    let dc = edit_dc(h);
    let mut s = 0;
    while s <= c.len() {
        let mut e = c[s..].iter().position(|&ch| ch == '\n').map_or(c.len(), |n| s + n);
        let next = e + 1;
        if e > s && c[e - 1] == '\r' {
            e -= 1;
        }
        wrap_line(h, dc, c, s, e, room, &mut v);
        if next > c.len() {
            break;
        }
        v.push(next);
        s = next;
    }
    gdi::delete(dc);
    v
}

/// Breaks the text from `s` to `e` (one line, no line break) into pieces
/// at most `room` pixels wide, pushing the start of each new piece. A
/// piece ends after the last space that fits; a word wider than the
/// whole line is broken between characters.
fn wrap_line(h: u64, dc: u64, c: &[char], s: usize, e: usize, room: i32, v: &mut Vec<usize>) {
    let width = |a: usize, b: usize| width_of(dc, &shown(h, &c[a..b]));
    let mut start = s;
    let mut w = 0;
    let mut after_space = None;
    let mut i = s;
    while i < e {
        let cw = width(i, i + 1);
        if c[i] == ' ' {
            // Spaces hang past the edge instead of starting a line.
            w += cw;
            after_space = Some(i + 1);
            i += 1;
            continue;
        }
        if w + cw > room && i > start {
            let b = match after_space {
                Some(b) if b > start => b,
                _ => i,
            };
            v.push(b);
            start = b;
            after_space = None;
            w = width(b, i);
            continue;
        }
        w += cw;
        i += 1;
    }
}

/// The characters of line `i` shown on screen (without the line break).
fn line_range(c: &[char], starts: &[usize], i: usize) -> (usize, usize) {
    let s = starts[i];
    let mut e = starts.get(i + 1).map_or(c.len(), |&n| if c[n - 1] == '\n' { n - 1 } else { n });
    if e > s && c.get(e - 1) == Some(&'\r') {
        e -= 1;
    }
    (s, e.max(s))
}

/// The last position the caret can take on line `i`: its end, or for a
/// line that wraps, the place before its last character (the end itself
/// is the start of the next line).
fn line_end(c: &[char], starts: &[usize], i: usize) -> usize {
    let (s, e) = line_range(c, starts, i);
    if starts.get(i + 1) == Some(&e) && e > s { e - 1 } else { e }
}

fn line_of(starts: &[usize], pos: usize) -> usize {
    starts.iter().rposition(|&s| s <= pos).unwrap_or(0)
}

fn shown(h: u64, s: &[char]) -> String {
    if style(h) & ES_PASSWORD != 0 { s.iter().map(|_| '*').collect() } else { s.iter().collect() }
}

fn set_text(h: u64, c: &[char]) {
    if let Some(w) = user::window(h) {
        w.text = c.iter().collect();
    }
}

/// Replaces the selection with `s`, as typing or `EM_REPLACESEL` do.
fn replace_selection(h: u64, s: &str, notify_parent: bool) {
    let mut c = chars(h);
    let e = edit(h);
    let (a, b) = (e.anchor.min(e.caret).min(c.len()), e.anchor.max(e.caret).min(c.len()));
    let room = e.limit.saturating_sub(c.len() - (b - a));
    let insert: Vec<char> = s.chars().take(room).collect();
    let n = insert.len();
    c.splice(a..b, insert);
    e.caret = a + n;
    e.anchor = e.caret;
    e.modified = true;
    set_text(h, &c);
    scroll_to_caret(h);
    user::invalidate(h, None, true);
    if notify_parent {
        notify(h, EN_UPDATE);
        notify(h, EN_CHANGE);
    }
}

fn edit_dc(h: u64) -> u64 {
    let font = user::window(h).map_or(0, |w| w.font);
    let dc = gdi::new_dc(Target::Window { hwnd: h, whole: false });
    if let Some(d) = gdi::dc(dc) {
        d.font = if font != 0 { font } else { gdi::stock(gdi::DEFAULT_GUI_FONT) };
    }
    dc
}

const MARGIN: i32 = 3;

/// The pixel x of position `pos` in its line, before scrolling.
fn x_of(h: u64, dc: u64, c: &[char], starts: &[usize], pos: usize) -> i32 {
    let (s, _) = line_range(c, starts, line_of(starts, pos));
    width_of(dc, &shown(h, &c[s..pos.max(s)]))
}

fn scroll_to_caret(h: u64) {
    let c = chars(h);
    let starts = line_starts(h, &c);
    let dc = edit_dc(h);
    let lh = line_height(dc);
    let r = client(h);
    let caret = edit(h).caret.min(c.len());
    let x = x_of(h, dc, &c, &starts, caret);
    gdi::delete(dc);
    let e = edit(h);
    let line = line_of(&starts, caret);
    let rows = ((r.h - 2) / lh.max(1)).max(1) as usize;
    if line < e.first_line {
        e.first_line = line;
    } else if line >= e.first_line + rows {
        e.first_line = line + 1 - rows;
    }
    let room = (r.w - 2 * MARGIN).max(1);
    if x - e.x_scroll > room {
        e.x_scroll = x - room + room / 3;
    } else if x < e.x_scroll {
        e.x_scroll = (x - room / 3).max(0);
    }
    update_scroll(h);
}

/// How many lines a multi-line edit shows.
fn edit_rows(h: u64) -> usize {
    let dc = edit_dc(h);
    let lh = line_height(dc);
    gdi::delete(dc);
    ((client(h).h - 2) / lh.max(1)).max(1) as usize
}

/// Shows line `to` (clamped) at the top of a multi-line edit.
fn scroll_lines(h: u64, to: i64) {
    if style(h) & ES_MULTILINE == 0 {
        return;
    }
    let lines = line_starts(h, &chars(h)).len();
    let rows = edit_rows(h);
    let last = lines.saturating_sub(rows) as i64;
    let to = to.clamp(0, last.max(0)) as usize;
    let e = edit(h);
    if e.first_line != to {
        e.first_line = to;
        user::invalidate(h, None, true);
    }
    update_scroll(h);
}

/// Sets a multi-line edit's vertical scroll bar from its text and view.
fn update_scroll(h: u64) {
    if style(h) & scroll::WS_VSCROLL == 0 || style(h) & ES_MULTILINE == 0 {
        return;
    }
    let lines = line_starts(h, &chars(h)).len() as i32;
    let rows = edit_rows(h) as u32;
    let first = edit(h).first_line as i32;
    let mask = scroll::SIF_RANGE | scroll::SIF_PAGE | scroll::SIF_POS | scroll::SIF_DISABLENOSCROLL;
    scroll::set(
        h,
        scroll::SB_VERT,
        mask,
        scroll::Values { min: 0, max: lines - 1, page: rows, pos: first },
        true,
    );
}

/// The text position under the client point (x, y).
fn hit(h: u64, x: i32, y: i32) -> usize {
    let c = chars(h);
    let starts = line_starts(h, &c);
    let dc = edit_dc(h);
    let lh = line_height(dc);
    let e = edit(h);
    let multiline = style(h) & ES_MULTILINE != 0;
    let line = if multiline {
        (e.first_line as i32 + (y - 1).max(0) / lh.max(1)).min(starts.len() as i32 - 1) as usize
    } else {
        0
    };
    let (s, _) = line_range(&c, &starts, line);
    let end = line_end(&c, &starts, line);
    let target = x - MARGIN + e.x_scroll;
    let mut pos = end;
    for i in s..end {
        let a = width_of(dc, &shown(h, &c[s..i]));
        let b = width_of(dc, &shown(h, &c[s..i + 1]));
        if target < (a + b) / 2 {
            pos = i;
            break;
        }
    }
    gdi::delete(dc);
    pos
}

fn paint_edit(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let st = style(h);
    let readonly = st & ES_READONLY != 0 || st & ws::DISABLED != 0;
    let msg = if readonly { WM_CTLCOLORSTATIC } else { WM_CTLCOLOREDIT };
    let bg = ctl_colour(h, dc, msg, if readonly { FACE } else { WHITE });
    let ink = gdi::dc(dc).map_or(TEXT, |d| gdi::pixel(d.text_colour));
    fill(dc, r, bg);
    let c = chars(h);
    let starts = line_starts(h, &c);
    let lh = line_height(dc);
    let e = edit(h);
    let (first, xs) = (e.first_line, e.x_scroll);
    let (sa, sb) = (e.anchor.min(e.caret), e.anchor.max(e.caret));
    let caret = e.caret.min(c.len());
    let focused = user::focus() == h;
    let multiline = st & ES_MULTILINE != 0;
    let top = if multiline { 1 } else { (r.h - lh) / 2 };
    let mut y = top;
    for line in first..starts.len() {
        if y >= r.h {
            break;
        }
        let (s, end) = line_range(&c, &starts, line);
        let full = shown(h, &c[s..end]);
        let width = width_of(dc, &full);
        let x0 = match st & (ES_CENTER | ES_RIGHT) {
            ES_CENTER if !multiline => (r.w - width) / 2,
            ES_RIGHT if !multiline => r.w - MARGIN - width,
            _ => MARGIN - xs,
        };
        draw(dc, x0, y, &full, ink);
        // The selected part, drawn over in the highlight colours.
        let (a, b) = (sa.clamp(s, end), sb.clamp(s, end));
        if focused && a < b {
            let xa = x0 + width_of(dc, &shown(h, &c[s..a]));
            let sel = shown(h, &c[a..b]);
            fill(dc, Rect::new(xa, y, width_of(dc, &sel), lh), ACCENT);
            draw(dc, xa, y, &sel, WHITE);
        }
        if focused && sa == sb && line_of(&starts, caret) == line {
            let xc = x0 + width_of(dc, &shown(h, &c[s..caret.max(s)]));
            fill(dc, Rect::new(xc, y, 1, lh), TEXT);
        }
        y += lh;
        if !multiline {
            break;
        }
    }
    gdi::delete(dc);
}

fn move_caret(h: u64, to: usize, extend: bool) {
    let e = edit(h);
    e.caret = to;
    if !extend {
        e.anchor = to;
    }
    scroll_to_caret(h);
    user::invalidate(h, None, true);
}

fn edit_key(h: u64, key: u32) {
    let c = chars(h);
    let starts = line_starts(h, &c);
    let e = edit(h);
    let caret = e.caret.min(c.len());
    let shift = user::key_down(vk::SHIFT);
    let ctrl = user::key_down(vk::CONTROL);
    let line = line_of(&starts, caret);
    let (ls, _) = line_range(&c, &starts, line);
    let le = line_end(&c, &starts, line);
    let vertical = |to: usize| -> usize {
        let col = caret - ls;
        (starts[to] + col).min(line_end(&c, &starts, to))
    };
    let to = match key {
        vk::LEFT if ctrl => word_start(&c, caret),
        vk::RIGHT if ctrl => word_end(&c, caret),
        vk::LEFT => {
            if !shift && e.anchor != e.caret {
                e.anchor.min(e.caret)
            } else {
                let mut p = caret.saturating_sub(1);
                if p > 0 && c.get(p) == Some(&'\n') && c.get(p - 1) == Some(&'\r') {
                    p -= 1;
                }
                p
            }
        }
        vk::RIGHT => {
            if !shift && e.anchor != e.caret {
                e.anchor.max(e.caret)
            } else if c.get(caret) == Some(&'\r') && c.get(caret + 1) == Some(&'\n') {
                caret + 2
            } else {
                (caret + 1).min(c.len())
            }
        }
        vk::UP if line > 0 => vertical(line - 1),
        vk::DOWN if line + 1 < starts.len() => vertical(line + 1),
        vk::HOME => {
            if ctrl {
                0
            } else {
                ls
            }
        }
        vk::END => {
            if ctrl {
                c.len()
            } else {
                le
            }
        }
        vk::DELETE => {
            if style(h) & ES_READONLY != 0 {
                return;
            }
            if e.anchor == e.caret {
                let n = if c.get(caret) == Some(&'\r') && c.get(caret + 1) == Some(&'\n') {
                    2
                } else {
                    1
                };
                e.anchor = (caret + n).min(c.len());
            }
            replace_selection(h, "", true);
            return;
        }
        _ => return,
    };
    move_caret(h, to, shift);
}

/// Ctrl+Left: the start of the word before `pos` (skipping spaces).
fn word_start(c: &[char], pos: usize) -> usize {
    let mut p = pos;
    while p > 0 && c[p - 1].is_whitespace() {
        p -= 1;
    }
    while p > 0 && !c[p - 1].is_whitespace() {
        p -= 1;
    }
    p
}

/// Ctrl+Right: the start of the next word (after the spaces that follow
/// the current one).
fn word_end(c: &[char], pos: usize) -> usize {
    let mut p = pos;
    while p < c.len() && !c[p].is_whitespace() {
        p += 1;
    }
    while p < c.len() && c[p].is_whitespace() {
        p += 1;
    }
    p
}

fn edit_char(h: u64, ch: char) {
    let st = style(h);
    let readonly = st & ES_READONLY != 0;
    let multiline = st & ES_MULTILINE != 0;
    match ch {
        '\u{1}' => {
            // Ctrl+A: select everything.
            let n = chars(h).len();
            let e = edit(h);
            e.anchor = 0;
            e.caret = n;
            user::invalidate(h, None, true);
        }
        '\u{3}' => copy(h),
        '\u{18}' if !readonly => {
            copy(h);
            replace_selection(h, "", true);
        }
        '\u{16}' if !readonly => {
            if let Some(s) = crate::clipboard::text() {
                let s = if multiline { s } else { s.lines().next().unwrap_or("").into() };
                replace_selection(h, &s, true);
            }
        }
        '\u{8}' if !readonly => {
            let e = edit(h);
            if e.anchor == e.caret {
                let c = chars(h);
                let caret = e.caret.min(c.len());
                let n =
                    if caret >= 2 && c[caret - 1] == '\n' && c[caret - 2] == '\r' { 2 } else { 1 };
                e.anchor = caret.saturating_sub(n);
            }
            replace_selection(h, "", true);
        }
        '\r' if multiline && !readonly => replace_selection(h, "\r\n", true),
        '\t' if multiline && !readonly => replace_selection(h, "\t", true),
        c if !c.is_control() && !readonly => {
            if st & ES_NUMBER != 0 && !c.is_ascii_digit() {
                return;
            }
            let mut b = [0u8; 4];
            replace_selection(h, c.encode_utf8(&mut b), true);
        }
        _ => {}
    }
}

fn copy(h: u64) {
    if style(h) & ES_PASSWORD != 0 {
        return;
    }
    let c = chars(h);
    let e = edit(h);
    let (a, b) = (e.anchor.min(e.caret).min(c.len()), e.anchor.max(e.caret).min(c.len()));
    if a < b {
        crate::clipboard::set_text(&c[a..b].iter().collect::<String>());
    }
}

extern "win64" fn edit_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::CREATE => {
            let n = chars(h).len();
            let e = edit(h);
            e.caret = n;
            e.anchor = n;
            0
        }
        wm::PAINT => {
            paint_edit(h);
            0
        }
        wm::SETTEXT => {
            def_window_proc(h, msg, wparam, lparam, true);
            let e = edit(h);
            (e.caret, e.anchor, e.first_line, e.x_scroll, e.modified) = (0, 0, 0, 0, false);
            user::invalidate(h, None, true);
            update_scroll(h);
            // Single-line edits tell the parent (multi-line ones do not).
            if style(h) & ES_MULTILINE == 0 {
                notify(h, EN_UPDATE);
                notify(h, EN_CHANGE);
            }
            1
        }
        wm::CHAR => {
            if let Some(c) = char::from_u32(wparam as u32) {
                edit_char(h, c);
            }
            0
        }
        wm::KEYDOWN => {
            edit_key(h, wparam as u32);
            0
        }
        wm::LBUTTONDOWN => {
            user::set_focus(h);
            user::set_capture(h);
            let p = hit(h, lo(lparam), hi(lparam));
            let shift = wparam & 4 != 0;
            edit(h).dragging = true;
            move_caret(h, p, shift);
            0
        }
        wm::LBUTTONDBLCLK => {
            // Selects the word under the pointer.
            let c = chars(h);
            let p = hit(h, lo(lparam), hi(lparam)).min(c.len());
            let word = |ch: &char| ch.is_alphanumeric() || *ch == '_';
            let mut a = p;
            while a > 0 && word(&c[a - 1]) {
                a -= 1;
            }
            let mut b = p;
            while b < c.len() && word(&c[b]) {
                b += 1;
            }
            let e = edit(h);
            (e.anchor, e.caret) = (a, b);
            user::invalidate(h, None, true);
            0
        }
        wm::MOUSEMOVE => {
            if edit(h).dragging {
                let p = hit(h, lo(lparam), hi(lparam));
                move_caret(h, p, true);
            }
            0
        }
        wm::LBUTTONUP => {
            edit(h).dragging = false;
            if user::capture() == h {
                user::set_capture(0);
            }
            0
        }
        wm::SETFOCUS => {
            user::invalidate(h, None, true);
            notify(h, EN_SETFOCUS);
            0
        }
        wm::KILLFOCUS => {
            user::invalidate(h, None, true);
            notify(h, EN_KILLFOCUS);
            0
        }
        WM_GETDLGCODE => {
            let mut code = DLGC_WANTCHARS | DLGC_HASSETSEL | DLGC_WANTARROWS;
            if style(h) & (ES_MULTILINE | ES_WANTRETURN) == ES_MULTILINE | ES_WANTRETURN {
                code |= DLGC_WANTALLKEYS;
            }
            code
        }
        EM_GETSEL => {
            let e = edit(h);
            let (a, b) = (e.anchor.min(e.caret) as u32, e.anchor.max(e.caret) as u32);
            if wparam != 0 {
                // SAFETY: the program's DWORD.
                unsafe { (wparam as *mut u32).write_unaligned(a) };
            }
            if lparam != 0 {
                // SAFETY: as above.
                unsafe { (lparam as *mut u32).write_unaligned(b) };
            }
            ((a & 0xffff) | (b & 0xffff) << 16) as i64
        }
        // EM_GETFIRSTVISIBLELINE
        0x00ce => edit(h).first_line as i64,
        // EM_LINESCROLL: lparam lines down.
        0x00b6 => {
            let first = edit(h).first_line as i64;
            scroll_lines(h, first + lparam as i32 as i64);
            1
        }
        wm::VSCROLL => {
            let rows = edit_rows(h);
            let lines = line_starts(h, &chars(h)).len();
            let e = edit(h);
            let first = e.first_line as i64;
            let to = match (wparam & 0xffff) as u32 {
                scroll::SB_LINEUP => first - 1,
                scroll::SB_LINEDOWN => first + 1,
                scroll::SB_PAGEUP => first - rows as i64,
                scroll::SB_PAGEDOWN => first + rows as i64,
                scroll::SB_THUMBTRACK | scroll::SB_THUMBPOSITION => (wparam >> 16) as u16 as i64,
                scroll::SB_TOP => 0,
                scroll::SB_BOTTOM => lines as i64,
                _ => first,
            };
            scroll_lines(h, to);
            0
        }
        wm::MOUSEWHEEL => {
            let notches = hi(wparam) / 120;
            let first = edit(h).first_line as i64;
            scroll_lines(h, first - 3 * notches as i64);
            0
        }
        wm::SIZE => {
            update_scroll(h);
            0
        }
        // WM_CUT, WM_COPY, WM_PASTE, WM_CLEAR: as Ctrl+X, Ctrl+C, Ctrl+V and
        // Delete on the selection.
        0x0300 => {
            edit_char(h, '\u{18}');
            0
        }
        0x0301 => {
            copy(h);
            0
        }
        0x0302 => {
            edit_char(h, '\u{16}');
            0
        }
        0x0303 => {
            if style(h) & ES_READONLY == 0 {
                replace_selection(h, "", true);
            }
            0
        }
        EM_SETSEL => {
            let n = chars(h).len();
            let (a, b) = (wparam as i64, lparam as i64);
            let e = edit(h);
            if a < 0 {
                e.anchor = e.caret;
            } else {
                let b = if b < 0 { n } else { (b as usize).min(n) };
                e.anchor = (a as usize).min(n);
                e.caret = b;
            }
            scroll_to_caret(h);
            user::invalidate(h, None, true);
            0
        }
        EM_REPLACESEL => {
            let s = user::read_text(lparam, true);
            replace_selection(h, &s, true);
            0
        }
        EM_GETMODIFY => edit(h).modified as i64,
        EM_SETMODIFY => {
            edit(h).modified = wparam != 0;
            0
        }
        EM_LIMITTEXT => {
            edit(h).limit = if wparam == 0 { 0x7fff_fffe } else { wparam as usize };
            0
        }
        EM_SETREADONLY => {
            if let Some(w) = user::window(h) {
                if wparam != 0 {
                    w.style |= ES_READONLY;
                } else {
                    w.style &= !ES_READONLY;
                }
            }
            user::invalidate(h, None, true);
            1
        }
        EM_GETLINECOUNT => line_starts(h, &chars(h)).len() as i64,
        EM_LINEINDEX => {
            let c = chars(h);
            let starts = line_starts(h, &c);
            let line =
                if wparam as i64 == -1 { line_of(&starts, edit(h).caret) } else { wparam as usize };
            starts.get(line).map_or(-1, |&s| s as i64)
        }
        EM_LINELENGTH => {
            let c = chars(h);
            let starts = line_starts(h, &c);
            let pos = if wparam as i64 == -1 { edit(h).caret } else { wparam as usize };
            let (s, e) = line_range(&c, &starts, line_of(&starts, pos.min(c.len())));
            (e - s) as i64
        }
        EM_LINEFROMCHAR => {
            let c = chars(h);
            let pos = if wparam as i64 == -1 { edit(h).caret } else { wparam as usize };
            line_of(&line_starts(h, &c), pos.min(c.len())) as i64
        }
        EM_GETLINE => {
            let c = chars(h);
            let starts = line_starts(h, &c);
            if wparam as usize >= starts.len() || lparam == 0 {
                return 0;
            }
            let (s, e) = line_range(&c, &starts, wparam as usize);
            // The first WORD of the buffer holds its size in characters.
            // SAFETY: the program's buffer, at least one WORD long.
            let cap = unsafe { (lparam as *const u16).read_unaligned() } as usize;
            let line: Vec<u16> =
                c[s..e].iter().collect::<String>().encode_utf16().take(cap).collect();
            // SAFETY: the buffer holds `cap` characters (not NUL-terminated).
            unsafe {
                core::ptr::copy_nonoverlapping(line.as_ptr(), lparam as *mut u16, line.len())
            };
            line.len() as i64
        }
        EM_SCROLLCARET => {
            scroll_to_caret(h);
            user::invalidate(h, None, true);
            0
        }
        wm::NCDESTROY => {
            state().edits.remove(&h);
            0
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

// ---- Dialogs ---------------------------------------------------------------

fn extra(h: u64, at: usize) -> u64 {
    user::window(h)
        .and_then(|w| {
            w.extra.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap_or([0; 8])))
        })
        .unwrap_or(0)
}

/// Whether `h` is a dialog with a dialog procedure (its extra bytes are
/// laid out as `DLGWINDOWEXTRA`).
pub fn is_dialog(h: u64) -> bool {
    user::window(h).is_some_and(|w| w.extra.len() >= DIALOG_EXTRA) && extra(h, DWLP_DLGPROC) != 0
}

fn set_extra(h: u64, at: usize, v: u64) {
    if let Some(w) = user::window(h)
        && let Some(b) = w.extra.get_mut(at..at + 8)
    {
        b.copy_from_slice(&v.to_le_bytes());
    }
}

/// `DefDlgProc`: calls the dialog procedure; what it does not handle gets
/// the dialog defaults, then `DefWindowProc`.
pub fn def_dlg_proc(h: u64, msg: u32, wparam: u64, lparam: u64, unicode: bool) -> i64 {
    let f = extra(h, DWLP_DLGPROC);
    if f != 0 {
        set_extra(h, DWLP_MSGRESULT, 0);
        let r = user::call_proc(f, h, msg, wparam, lparam);
        if r as i32 != 0 {
            // These return their value directly; the others through
            // DWLP_MSGRESULT.
            return match msg {
                WM_INITDIALOG | WM_CTLCOLOREDIT..=WM_CTLCOLORSTATIC | WM_GETDLGCODE => r,
                _ => extra(h, DWLP_MSGRESULT) as i64,
            };
        }
    }
    match msg {
        WM_INITDIALOG => 1,
        wm::CLOSE => {
            let cancel = user::children(h)
                .into_iter()
                .find(|&c| user::window(c).is_some_and(|w| w.id == IDCANCEL))
                .unwrap_or(0);
            user::post(h, wm::COMMAND, IDCANCEL, cancel);
            0
        }
        wm::ERASEBKGND => {
            let r = client(h);
            if let Some(d) = gdi::dc(wparam) {
                d.fill_rect(0, 0, r.w, r.h, gdi::pixel(sys_colour(15)));
            }
            1
        }
        DM_GETDEFID => {
            let def = user::children(h)
                .into_iter()
                .find(|&c| {
                    button_kind(c) == BS_DEFPUSHBUTTON
                        && user::class(class_index(c)).is_some_and(|k| k.name == "Button")
                })
                .and_then(|c| user::window(c).map(|w| w.id))
                .unwrap_or(IDOK);
            (0x534b << 16 | def) as i64 // DC_HASDEFID
        }
        _ => def_window_proc(h, msg, wparam, lparam, unicode),
    }
}

fn class_index(h: u64) -> usize {
    user::window(h).map_or(usize::MAX, |w| w.class)
}

extern "win64" fn dialog_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    def_dlg_proc(h, msg, wparam, lparam, true)
}

/// A dialog's font and its base units (average character width, line
/// height) for converting dialog units to pixels.
fn base_units(font: u64) -> (i32, i32) {
    let face = match gdi::get(font) {
        Some(Object::Font { face, .. }) => *face,
        _ => gdi::DEFAULT_FACE,
    };
    let w = gdi::text_width(face, "ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz");
    ((w / 26 + 1) / 2, gdi::face(face).line_height)
}

fn du(v: i16, base: i32, div: i32) -> i32 {
    v as i32 * base / div
}

/// Reads template fields one after the other.
struct Reader {
    at: u64,
}

impl Reader {
    fn u16(&mut self) -> u16 {
        // SAFETY: inside the program's template.
        let v = unsafe { (self.at as *const u16).read_unaligned() };
        self.at += 2;
        v
    }

    fn u32(&mut self) -> u32 {
        // SAFETY: as above.
        let v = unsafe { (self.at as *const u32).read_unaligned() };
        self.at += 4;
        v
    }

    fn i16(&mut self) -> i16 {
        self.u16() as i16
    }

    fn string(&mut self) -> String {
        let mut units = Vec::new();
        loop {
            let c = self.u16();
            if c == 0 {
                break;
            }
            units.push(c);
        }
        crate::api::utf16_to_string(&units)
    }

    /// `sz_Or_Ord`: nothing, an ordinal (0xFFFF then a number) or a string.
    fn name(&mut self) -> Option<Result<u16, String>> {
        // SAFETY: as above.
        let first = unsafe { (self.at as *const u16).read_unaligned() };
        match first {
            0 => {
                self.at += 2;
                None
            }
            0xffff => {
                self.at += 2;
                Some(Ok(self.u16()))
            }
            _ => Some(Err(self.string())),
        }
    }

    fn align(&mut self) {
        self.at = self.at.div_ceil(4) * 4;
    }
}

/// `CreateDialogIndirectParam`: makes the dialog and its controls from a
/// template, sends `WM_INITDIALOG`, and shows it if its style says so.
pub fn create_dialog(instance: u64, template: u64, owner: u64, dlgproc: u64, param: u64) -> u64 {
    ensure_registered();
    let mut r = Reader { at: template };
    let ex = {
        // SAFETY: the template's first DWORD.
        let head = unsafe { (template as *const u32).read_unaligned() };
        head == 0xffff_0001
    };
    let (mut style, ex_style, count);
    if ex {
        r.u32(); // dlgVer, signature
        r.u32(); // helpID
        ex_style = r.u32();
        style = r.u32();
    } else {
        style = r.u32();
        ex_style = r.u32();
    }
    count = r.u16();
    let (_x, _y, cx, cy) = (r.i16(), r.i16(), r.i16(), r.i16());
    let _menu = r.name();
    let class = r.name();
    let title = r.string();
    let mut font = 0;
    if style & DS_SETFONT != 0 {
        let points = r.u16() as i32;
        let weight = if ex {
            let w = r.u16() as u32;
            r.u16(); // italic, charset
            w
        } else {
            400
        };
        let _face = r.string();
        let face = gdi::match_face(-(points * 96 / 72).max(1), weight, false);
        font = gdi::add(Object::Font {
            face,
            log: gdi::LogFont {
                height: -(points * 96 / 72),
                weight,
                italic: false,
                underline: false,
                strike: false,
                fixed: false,
                face_name: [0; 32],
            },
        });
    }
    let (bx, by) = base_units(if font != 0 { font } else { gdi::stock(gdi::DEFAULT_GUI_FONT) });
    let (cw, ch) = (du(cx, bx, 4), du(cy, by, 8));
    // Dialogs are created hidden; WS_VISIBLE shows them after WM_INITDIALOG.
    let visible = style & ws::VISIBLE != 0;
    style &= !ws::VISIBLE;
    let class_name = match class {
        Some(Err(name)) => name,
        _ => "#32770".into(),
    };
    let Some(class_index) = user::find_class(&class_name) else { return 0 };
    let (il, it, ir, ib) = if style & ws::CHILD == 0 && style & ws::CAPTION == ws::CAPTION {
        (1, libfoddi::display::TITLE_HEIGHT, 1, 1)
    } else {
        (0, 0, 0, 0)
    };
    let h = user::create(Create {
        ex_style,
        class: class_index,
        name: title,
        style,
        x: user::CW_USEDEFAULT,
        y: 0,
        w: cw + il + ir,
        h: ch + it + ib,
        parent: owner,
        menu: 0,
        instance,
        param,
        name_ptr: 0,
        class_ptr: 0,
        unicode: true,
    });
    if h == 0 {
        return 0;
    }
    if let Some(w) = user::window(h)
        && w.extra.len() < DIALOG_EXTRA
    {
        w.extra.resize(DIALOG_EXTRA, 0);
    }
    set_extra(h, DWLP_DLGPROC, dlgproc);
    state().dialogs.insert(h, Dialog { ended: None, font });
    if let Some(w) = user::window(h) {
        w.font = font;
    }
    // The controls.
    for _ in 0..count {
        r.align();
        let (st, exs, id);
        if ex {
            r.u32(); // helpID
            exs = r.u32();
            st = r.u32();
        } else {
            st = r.u32();
            exs = r.u32();
        }
        let (x, y, w, hgt) = (r.i16(), r.i16(), r.i16(), r.i16());
        id = if ex { r.u32() as u64 } else { r.u16() as u64 };
        let class = match r.name() {
            Some(Ok(n)) => class_by_ordinal(n).unwrap_or("Static").into(),
            Some(Err(s)) => s,
            None => "Static".into(),
        };
        let text = match r.name() {
            Some(Err(s)) => s,
            _ => String::new(),
        };
        let extra_len = r.u16() as u64;
        let creation = if extra_len > 0 { r.at } else { 0 };
        r.at += extra_len;
        let Some(ci) = user::find_class(&class) else { continue };
        let c = user::create(Create {
            ex_style: exs,
            class: ci,
            name: text,
            style: st | ws::CHILD,
            x: du(x, bx, 4),
            y: du(y, by, 8),
            w: du(w, bx, 4),
            h: du(hgt, by, 8),
            parent: h,
            menu: id,
            instance,
            param: creation,
            name_ptr: 0,
            class_ptr: 0,
            unicode: true,
        });
        if c != 0 && font != 0 {
            user::send(c, wm::SETFONT, font, 0, true);
        }
    }
    let first = first_tab_stop(h);
    if user::send(h, WM_INITDIALOG, first, param, true) != 0 && first != 0 {
        user::set_focus(first);
    }
    if visible && user::is_window(h) {
        user::show(h, true);
    }
    h
}

fn first_tab_stop(h: u64) -> u64 {
    user::children(h)
        .into_iter()
        .find(|&c| style(c) & (WS_TABSTOP | ws::DISABLED) == WS_TABSTOP)
        .unwrap_or(0)
}

/// `EndDialog`.
pub fn end_dialog(h: u64, result: i64) -> bool {
    match state().dialogs.get_mut(&h) {
        Some(d) => {
            d.ended = Some(result);
            user::show(h, false);
            true
        }
        None => false,
    }
}

/// Runs a modal dialog until `EndDialog`; returns its result.
pub fn run_modal(h: u64) -> i64 {
    let owner = user::window(h).map_or(0, |w| w.owner);
    if let Some(o) = user::window(owner) {
        o.style |= ws::DISABLED;
    }
    user::show(h, true);
    let result = loop {
        if let Some(r) = state().dialogs.get(&h).and_then(|d| d.ended) {
            break r;
        }
        if !user::is_window(h) {
            break -1;
        }
        let Some(m) = user::get_message(Filter { hwnd: 0, min: 0, max: 0 }, true, true) else {
            continue;
        };
        if m.message == wm::QUIT {
            user::post_quit(m.wparam);
            break -1;
        }
        if !is_dialog_message(h, &m) {
            user::translate(&m);
            user::dispatch(&m, true);
        }
    };
    if let Some(o) = user::window(owner) {
        o.style &= !ws::DISABLED;
    }
    let font = state().dialogs.remove(&h).map_or(0, |d| d.font);
    user::destroy(h);
    if font != 0 {
        gdi::delete(font);
    }
    if user::is_window(owner) {
        user::activate(owner);
    }
    result
}

/// `IsDialogMessage`: Tab moves the focus, Enter presses the default
/// button, Escape cancels; other messages for the dialog are dispatched.
pub fn is_dialog_message(dlg: u64, m: &Msg) -> bool {
    if m.hwnd != dlg && !user::is_child_of(m.hwnd, dlg) {
        return false;
    }
    let code = |h: u64| user::send(h, WM_GETDLGCODE, m.wparam, 0, true);
    if m.message == wm::KEYDOWN {
        match m.wparam as u32 {
            vk::TAB => {
                let stops: Vec<u64> = user::children(dlg)
                    .into_iter()
                    .filter(|&c| {
                        style(c) & (WS_TABSTOP | ws::DISABLED) == WS_TABSTOP && user::is_visible(c)
                    })
                    .collect();
                if !stops.is_empty() {
                    let at = stops.iter().position(|&c| c == user::focus());
                    let back = user::key_down(vk::SHIFT);
                    let next = match at {
                        Some(i) if back => stops[(i + stops.len() - 1) % stops.len()],
                        Some(i) => stops[(i + 1) % stops.len()],
                        None => stops[0],
                    };
                    user::set_focus(next);
                    if user::class(class_index(next)).is_some_and(|k| k.name == "Edit") {
                        user::send(next, EM_SETSEL, 0, u64::MAX, true);
                    }
                }
                return true;
            }
            vk::RETURN if code(m.hwnd) & DLGC_WANTALLKEYS == 0 => {
                let def = user::send(dlg, DM_GETDEFID, 0, 0, true) as u64 & 0xffff;
                let ctl = user::children(dlg)
                    .into_iter()
                    .find(|&c| user::window(c).is_some_and(|w| w.id == def))
                    .unwrap_or(0);
                user::send(dlg, wm::COMMAND, def, ctl, true);
                return true;
            }
            vk::ESCAPE => {
                let ctl = user::children(dlg)
                    .into_iter()
                    .find(|&c| user::window(c).is_some_and(|w| w.id == IDCANCEL))
                    .unwrap_or(0);
                user::send(dlg, wm::COMMAND, IDCANCEL, ctl, true);
                return true;
            }
            _ => {}
        }
    }
    if m.message == wm::CHAR && matches!(m.wparam, 9 | 0x1b) {
        return true;
    }
    if m.message == wm::CHAR && m.wparam == 13 && code(m.hwnd) & DLGC_WANTALLKEYS == 0 {
        return true;
    }
    user::translate(m);
    user::dispatch(m, true);
    true
}

// ---- Message boxes ---------------------------------------------------------

/// The buttons of a message box type: (id, locale key).
fn box_buttons(kind: u32) -> &'static [(u64, &'static str)] {
    match kind & 0xf {
        1 => &[(1, "winrun.ok"), (2, "winrun.cancel")],
        2 => &[(3, "winrun.abort"), (4, "winrun.retry"), (5, "winrun.ignore")],
        3 => &[(6, "winrun.yes"), (7, "winrun.no"), (2, "winrun.cancel")],
        4 => &[(6, "winrun.yes"), (7, "winrun.no")],
        5 => &[(4, "winrun.retry"), (2, "winrun.cancel")],
        6 => &[(2, "winrun.cancel"), (10, "winrun.try_again"), (11, "winrun.continue")],
        _ => &[(1, "winrun.ok")],
    }
}

/// A dialog made in code: a captioned pop-up owned by `owner` with a
/// client area of `cw` x `ch` and dialog procedure `proc_` (a winrun
/// function). Fill it with `add_control` and run it with `run_modal`.
pub fn code_dialog(owner: u64, caption: &str, cw: i32, ch: i32, proc_: u64) -> u64 {
    make_code_dialog(owner, caption, cw, ch, proc_, false)
}

/// A dialog made in code, centred over its owner when it has one (as
/// the colour and font dialogs are on Windows).
pub fn code_dialog_centred(owner: u64, caption: &str, cw: i32, ch: i32, proc_: u64) -> u64 {
    make_code_dialog(owner, caption, cw, ch, proc_, true)
}

fn make_code_dialog(owner: u64, caption: &str, cw: i32, ch: i32, proc_: u64, centred: bool) -> u64 {
    ensure_registered();
    let Some(class) = user::find_class("#32770") else { return 0 };
    let (w, h) = (cw + 2, ch + libfoddi::display::TITLE_HEIGHT + 1);
    let (x, y) = match user::window(owner).filter(|_| centred) {
        Some(o) => {
            let r = o.rect;
            ((r.x + (r.w - w) / 2).max(0), (r.y + (r.h - h) / 2).max(0))
        }
        None => (user::CW_USEDEFAULT, 0),
    };
    let h = user::create(Create {
        ex_style: 0,
        class,
        name: caption.into(),
        style: ws::POPUP | ws::CAPTION,
        x,
        y,
        w,
        h,
        parent: owner,
        menu: 0,
        instance: 0,
        param: 0,
        name_ptr: 0,
        class_ptr: 0,
        unicode: true,
    });
    if h == 0 {
        return 0;
    }
    if let Some(w) = user::window(h) {
        w.extra.resize(DIALOG_EXTRA, 0);
    }
    if let Some(p) = crate::threads::thunk(proc_) {
        set_extra(h, DWLP_DLGPROC, p);
    }
    state().dialogs.insert(h, Dialog { ended: None, font: 0 });
    h
}

/// A control of a dialog made in code, with the default GUI font.
pub fn add_control(h: u64, class: &str, text: &str, style: u32, id: u64, r: Rect) -> u64 {
    let Some(ci) = user::find_class(class) else { return 0 };
    let c = user::create(Create {
        ex_style: 0,
        class: ci,
        name: text.into(),
        style: style | ws::CHILD | ws::VISIBLE,
        x: r.x,
        y: r.y,
        w: r.w,
        h: r.h,
        parent: h,
        menu: id,
        instance: 0,
        param: 0,
        name_ptr: 0,
        class_ptr: 0,
        unicode: true,
    });
    user::send(c, wm::SETFONT, gdi::stock(gdi::DEFAULT_GUI_FONT), 0, true);
    c
}

extern "win64" fn message_box_proc(h: u64, msg: u32, wparam: u64, _lparam: u64) -> i64 {
    if msg == wm::COMMAND {
        end_dialog(h, (wparam & 0xffff) as i64);
        return 1;
    }
    0
}

/// A message box on the display: a dialog with the text and the buttons
/// of `kind`, in the user's language. Returns the button pressed.
pub fn message_box(
    owner: u64,
    text: &str,
    caption: &str,
    kind: u32,
    lang: foddi_locale::Lang,
) -> i64 {
    let face = gdi::DEFAULT_FACE;
    let lh = gdi::face(face).line_height;
    let lines: Vec<&str> = text.split('\n').map(|l| l.trim_end_matches('\r')).collect();
    let text_w = lines.iter().map(|l| gdi::text_width(face, l)).max().unwrap_or(0);
    let buttons = box_buttons(kind);
    let (bw, bh, gap, pad) = (88, 28, 10, 20);
    let row_w = buttons.len() as i32 * (bw + gap) - gap;
    let cw = (text_w + 2 * pad).max(row_w + 2 * pad).clamp(260, 900);
    let text_h = lh * lines.len() as i32;
    let ch = pad + text_h + pad + bh + pad;
    let caption = if caption.is_empty() { foddi_locale::tr(lang, "winrun.error") } else { caption };
    let h = code_dialog(owner, caption, cw, ch, message_box_proc as *const () as u64);
    if h == 0 {
        return 0;
    }
    let make = |class: &str, text: &str, style: u32, id: u64, r: Rect| {
        add_control(h, class, text, style, id, r)
    };
    make("Static", text, 0, 0xffff, Rect::new(pad, pad, cw - 2 * pad, text_h));
    let default = ((kind >> 8) & 0xf) as usize; // MB_DEFBUTTON2 = 0x100...
    let mut x = cw - pad - row_w;
    let mut focus = 0;
    for (i, (id, key)) in buttons.iter().enumerate() {
        let style = WS_TABSTOP | if i == default { BS_DEFPUSHBUTTON } else { 0 };
        let b = make(
            "Button",
            foddi_locale::tr(lang, key),
            style,
            *id,
            Rect::new(x, ch - pad - bh, bw, bh),
        );
        if i == default.min(buttons.len() - 1) {
            focus = b;
        }
        x += bw + gap;
    }
    if focus != 0 {
        user::set_focus(focus);
    }
    run_modal(h)
}
