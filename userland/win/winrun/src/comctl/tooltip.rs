//! The tooltip control (`tooltips_class32`): tools (a window, or a
//! rectangle of one) with a text each, shown in a small box near the
//! pointer after it rests on a tool.
//!
//! The program's tooltip window keeps the tools and answers the
//! `TTM_*` messages, but is never shown itself: being a pop-up, it
//! would be a window of its own on the display. The box is a child of
//! the tool's top-level window (`TIP_CLASS`), made when the tip shows
//! and destroyed when it hides, painted again after the windows under
//! it like an open combo box list. Tools see the mouse through
//! `TTM_RELAYEVENT` or, with `TTF_SUBCLASS`, directly
//! (`comctl::relay`). Text asked for with `LPSTR_TEXTCALLBACK` comes
//! from `TTN_GETDISPINFO` sent to the tool's window.

use super::{Global, get32, get64, header, put32, put64, resource_string};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, BORDER, TEXT, WHITE, begin_paint, client, draw, fill, frame, line_height,
};
use crate::user::{self, wm, ws};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

pub const TIP_CLASS: &str = "FoddiOS tip";

const TTM_ACTIVATE: u32 = 0x0401;
const TTM_SETDELAYTIME: u32 = 0x0403;
const TTM_ADDTOOLA: u32 = 0x0404;
const TTM_DELTOOLA: u32 = 0x0405;
const TTM_NEWTOOLRECTA: u32 = 0x0406;
const TTM_RELAYEVENT: u32 = 0x0407;
const TTM_GETTOOLINFOA: u32 = 0x0408;
const TTM_SETTOOLINFOA: u32 = 0x0409;
const TTM_HITTESTA: u32 = 0x040a;
const TTM_GETTEXTA: u32 = 0x040b;
const TTM_UPDATETIPTEXTA: u32 = 0x040c;
const TTM_GETTOOLCOUNT: u32 = 0x040d;
const TTM_ENUMTOOLSA: u32 = 0x040e;
const TTM_GETCURRENTTOOLA: u32 = 0x040f;
const TTM_TRACKACTIVATE: u32 = 0x0411;
const TTM_TRACKPOSITION: u32 = 0x0412;
const TTM_SETTIPBKCOLOR: u32 = 0x0413;
const TTM_SETTIPTEXTCOLOR: u32 = 0x0414;
const TTM_GETDELAYTIME: u32 = 0x0415;
const TTM_GETTIPBKCOLOR: u32 = 0x0416;
const TTM_GETTIPTEXTCOLOR: u32 = 0x0417;
const TTM_SETMAXTIPWIDTH: u32 = 0x0418;
const TTM_GETMAXTIPWIDTH: u32 = 0x0419;
const TTM_SETMARGIN: u32 = 0x041a;
const TTM_GETMARGIN: u32 = 0x041b;
const TTM_POP: u32 = 0x041c;
const TTM_UPDATE: u32 = 0x041d;
const TTM_GETBUBBLESIZE: u32 = 0x041e;
const TTM_ADJUSTRECT: u32 = 0x041f;
const TTM_SETTITLEA: u32 = 0x0420;
const TTM_SETTITLEW: u32 = 0x0421;
const TTM_POPUP: u32 = 0x0422;
const TTM_ADDTOOLW: u32 = 0x0432;
const TTM_DELTOOLW: u32 = 0x0433;
const TTM_NEWTOOLRECTW: u32 = 0x0434;
const TTM_GETTOOLINFOW: u32 = 0x0435;
const TTM_SETTOOLINFOW: u32 = 0x0436;
const TTM_HITTESTW: u32 = 0x0437;
const TTM_GETTEXTW: u32 = 0x0438;
const TTM_UPDATETIPTEXTW: u32 = 0x0439;
const TTM_ENUMTOOLSW: u32 = 0x043a;
const TTM_GETCURRENTTOOLW: u32 = 0x043b;

const TTF_IDISHWND: u32 = 0x1;
const TTF_CENTERTIP: u32 = 0x2;
pub const TTF_SUBCLASS: u32 = 0x10;
const TTF_DI_SETITEM: u32 = 0x8000;

pub const TTN_GETDISPINFOA: i32 = -520;
pub const TTN_GETDISPINFOW: i32 = -530;
const TTN_SHOW: i32 = -521;
const TTN_POP: i32 = -522;

const TTDT_AUTOMATIC: u64 = 0;
const TTDT_RESHOW: u64 = 1;
const TTDT_AUTOPOP: u64 = 2;
const TTDT_INITIAL: u64 = 3;

const LPSTR_TEXTCALLBACK: u64 = u64::MAX;

const TIMER_SHOW: u64 = 1;
const TIMER_POP: u64 = 2;

/// The tip box's colours (pixels).
const TIP_BACK: u32 = WHITE;

#[derive(Clone)]
enum Text {
    Callback,
    Plain(String),
    Resource(u64, u32),
}

#[derive(Clone)]
struct Tool {
    flags: u32,
    hwnd: u64,
    id: u64,
    rect: Rect,
    hinst: u64,
    text: Text,
    lparam: u64,
}

impl Tool {
    /// Whether the pointer at (x, y) in `hwnd`'s client area is on it.
    fn under(&self, hwnd: u64, x: i32, y: i32) -> bool {
        if self.flags & TTF_IDISHWND != 0 {
            self.id == hwnd
        } else {
            self.hwnd == hwnd && self.rect.contains(x, y)
        }
    }

    fn same(&self, hwnd: u64, id: u64) -> bool {
        self.hwnd == hwnd && self.id == id
    }
}

struct Tip {
    tools: Vec<Tool>,
    active: bool,
    current: Option<usize>,
    /// The pointer was pressed on the current tool: no tip until it
    /// leaves.
    suppressed: bool,
    /// The box on the display, 0 when hidden.
    shown: u64,
    initial: u32,
    autopop: u32,
    reshow: u32,
    max_width: i32,
    back: u32,
    text: u32,
    margin: [i32; 4],
    /// Where the pointer was last, in the client area of `last_hwnd`.
    last: (u64, i32, i32),
    track: Option<(i32, i32)>,
}

struct State {
    tips: BTreeMap<u64, Tip>,
}

static STATE: Global<State> = Global::new(State { tips: BTreeMap::new() });

fn tip(h: u64) -> Option<&'static mut Tip> {
    STATE.get().tips.get_mut(&h)
}

fn new_tip() -> Tip {
    Tip {
        tools: Vec::new(),
        active: true,
        current: None,
        suppressed: false,
        shown: 0,
        initial: 500,
        autopop: 5000,
        reshow: 100,
        max_width: -1,
        back: TIP_BACK,
        text: TEXT,
        margin: [0; 4],
        last: (0, 0, 0),
        track: None,
    }
}

/// Reads a `TOOLINFO` (A or W): 72 bytes on 64-bit Windows, 56 before
/// `lParam`.
///
/// # Safety
/// `p` points at a `TOOLINFO` whose `cbSize` is right.
unsafe fn read_info(p: u64, unicode: bool) -> Option<Tool> {
    if p == 0 {
        return None;
    }
    // SAFETY: the caller promises a TOOLINFO; cbSize says how much.
    let size = unsafe { *(p as *const u32) } as usize;
    let size = size.clamp(48, 72);
    // SAFETY: as above.
    let b = unsafe { core::slice::from_raw_parts(p as *const u8, size) };
    let rect = Rect::new(
        get32(b, 24) as i32,
        get32(b, 28) as i32,
        get32(b, 32) as i32 - get32(b, 24) as i32,
        get32(b, 36) as i32 - get32(b, 28) as i32,
    );
    let hinst = get64(b, 40);
    let tp = if size >= 56 { get64(b, 48) } else { 0 };
    let text = if tp == LPSTR_TEXTCALLBACK {
        Text::Callback
    } else if tp != 0 && tp < 0x10000 {
        Text::Resource(hinst, tp as u32)
    } else {
        Text::Plain(user::read_text(tp, unicode))
    };
    Some(Tool {
        flags: get32(b, 4),
        hwnd: get64(b, 8),
        id: get64(b, 16),
        rect,
        hinst,
        text,
        lparam: if size >= 64 { get64(b, 56) } else { 0 },
    })
}

/// Writes a tool back into a `TOOLINFO`; the text goes into the buffer
/// that `lpszText` points at, when there is one.
///
/// # Safety
/// As for `read_info`.
unsafe fn write_info(p: u64, t: &Tool, text: Option<&str>, unicode: bool) {
    if p == 0 {
        return;
    }
    // SAFETY: the caller promises a TOOLINFO.
    let size = (unsafe { *(p as *const u32) } as usize).clamp(48, 72);
    // SAFETY: as above.
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, size) };
    put32(b, 4, t.flags);
    put64(b, 8, t.hwnd);
    put64(b, 16, t.id);
    put32(b, 24, t.rect.x as u32);
    put32(b, 28, t.rect.y as u32);
    put32(b, 32, t.rect.right() as u32);
    put32(b, 36, t.rect.bottom() as u32);
    put64(b, 40, t.hinst);
    if size >= 64 {
        put64(b, 56, t.lparam);
    }
    if size >= 56 {
        let tp = get64(b, 48);
        match (text, &t.text) {
            (_, Text::Callback) if tp == 0 => put64(b, 48, LPSTR_TEXTCALLBACK),
            (Some(s), _) if tp != 0 && tp != LPSTR_TEXTCALLBACK => {
                user::write_text(s, tp, 80, unicode);
            }
            _ => {}
        }
    }
}

/// Asks `to` for a tool's text with `TTN_GETDISPINFO` (in the character
/// set of `to`), as tooltips and toolbars do.
pub fn query(to: u64, from: u64, id: u64, flags: u32, lparam: u64) -> (String, bool) {
    let uni = controls::unicode(to);
    let mut buf = [0u8; 216];
    header(&mut buf, from, id, if uni { TTN_GETDISPINFOW } else { TTN_GETDISPINFOA });
    let (hinst_at, flags_at, lparam_at) = if uni { (192, 200, 208) } else { (112, 120, 128) };
    put32(&mut buf, flags_at, flags);
    put64(&mut buf, lparam_at, lparam);
    super::notify_to(to, &mut buf);
    let p = get64(&buf, 24);
    let hinst = get64(&buf, hinst_at);
    let keep = get32(&buf, flags_at) & TTF_DI_SETITEM != 0;
    let text = if p != 0 && p < 0x10000 {
        resource_string(hinst, p as u32).unwrap_or_default()
    } else if p != 0 && p != LPSTR_TEXTCALLBACK {
        user::read_text(p, uni)
    } else {
        user::read_text(buf.as_ptr() as u64 + 32, uni)
    };
    (text, keep)
}

/// Fills the `NMTTDISPINFOW` a toolbar got from its tooltip with `text`.
///
/// # Safety
/// `p` points at an `NMTTDISPINFOW`.
pub unsafe fn answer_dispinfo(p: u64, text: &str) {
    // SAFETY: the caller promises an NMTTDISPINFOW (216 bytes).
    let b = unsafe { core::slice::from_raw_parts_mut(p as *mut u8, 216) };
    let units: Vec<u16> = text.encode_utf16().take(79).collect();
    for (i, u) in units.iter().enumerate() {
        b[32 + i * 2..34 + i * 2].copy_from_slice(&u.to_le_bytes());
    }
    b[32 + units.len() * 2..34 + units.len() * 2].fill(0);
    put64(b, 24, p + 32);
}

fn resolve(h: u64, i: usize) -> String {
    let Some(t) = tip(h).and_then(|t| t.tools.get(i)).cloned() else { return String::new() };
    match &t.text {
        Text::Plain(s) => s.clone(),
        Text::Resource(m, id) => resource_string(*m, *id).unwrap_or_default(),
        Text::Callback => {
            let (s, keep) = query(t.hwnd, h, t.id, t.flags, t.lparam);
            if keep && let Some(tool) = tip(h).and_then(|t| t.tools.get_mut(i)) {
                tool.text = Text::Plain(s.clone());
            }
            s
        }
    }
}

/// The tools a toolbar has: replaces the ones of `hwnd`.
pub fn set_tools(h: u64, hwnd: u64, tools: &[(u64, Rect)]) {
    let Some(t) = tip(h) else { return };
    t.tools.retain(|x| x.hwnd != hwnd || x.flags & TTF_IDISHWND != 0);
    for &(id, rect) in tools {
        t.tools.push(Tool {
            flags: TTF_SUBCLASS,
            hwnd,
            id,
            rect,
            hinst: 0,
            text: Text::Callback,
            lparam: 0,
        });
    }
    t.current = None;
}

// ---- Showing and hiding ----------------------------------------------------

fn wrap(text: &str, font: u64, max: i32) -> Vec<String> {
    let mut lines = Vec::new();
    for para in text.split('\n') {
        let para = para.trim_end_matches('\r');
        if max <= 0 {
            lines.push(para.into());
            continue;
        }
        let mut line = String::new();
        for word in para.split(' ') {
            let candidate =
                if line.is_empty() { word.into() } else { alloc::format!("{line} {word}") };
            if !line.is_empty() && super::font_text_width(font, &candidate) > max {
                lines.push(core::mem::take(&mut line));
                line = word.into();
            } else {
                line = candidate;
            }
        }
        lines.push(line);
    }
    lines
}

/// The size of the box for `text`.
fn bubble(h: u64, text: &str) -> (i32, i32) {
    let font = super::font_of(h);
    let max = tip(h).map_or(-1, |t| t.max_width);
    let lines = wrap(text, font, max);
    let lh = super::font_line_height(font);
    let w = lines.iter().map(|l| super::font_text_width(font, l)).max().unwrap_or(0);
    (w + 10, lh * lines.len() as i32 + 6)
}

fn show(h: u64, i: usize) {
    let text = resolve(h, i);
    hide(h);
    let Some(t) = tip(h) else { return };
    let Some(tool) = t.tools.get(i).cloned() else { return };
    if text.is_empty() || !t.active {
        return;
    }
    let mut buf = [0u8; 24];
    header(&mut buf, h, tool.id, TTN_SHOW);
    super::notify_to(tool.hwnd, &mut buf);
    let anchor = if tool.flags & TTF_IDISHWND != 0 { tool.id } else { tool.hwnd };
    let Some(top) = user::top_of(anchor) else { return };
    let Some((ax, ay)) = user::client_origin(anchor) else { return };
    let Some((tx, ty)) = user::client_origin(top) else { return };
    let (top_w, top_h) = user::window(top).map_or((0, 0), |w| w.client_size());
    let (w, hh) = bubble(h, &text);
    let Some(t) = tip(h) else { return };
    let (x, y) = if let Some((sx, sy)) = t.track {
        let (ox, oy) = user::client_to_screen(top);
        (sx - ox, sy - oy)
    } else if tool.flags & TTF_CENTERTIP != 0 {
        let r = if tool.flags & TTF_IDISHWND != 0 { controls::client(anchor) } else { tool.rect };
        (ax - tx + r.x + (r.w - w) / 2, ay - ty + r.bottom() + 2)
    } else {
        let (_, px, py) = t.last;
        (ax - tx + px, ay - ty + py + 20)
    };
    let x = x.min(top_w - w).max(0);
    let y = if y + hh > top_h { (y - hh - 24).max(0) } else { y };
    let font = super::font_of(h);
    let st = ws::CHILD | ws::VISIBLE | ws::BORDER;
    let r = Rect::new(x, y, w, hh);
    let child = super::create_child(TIP_CLASS, &text, st, r, top, 0, 0);
    if child == 0 {
        return;
    }
    if let Some(w) = user::window(child) {
        w.font = font;
        w.user_data = h;
    }
    let Some(t) = tip(h) else { return };
    t.shown = child;
    if t.track.is_none() {
        user::set_timer(h, TIMER_POP, t.autopop, 0);
    }
}

fn hide(h: u64) {
    let Some(t) = tip(h) else { return };
    let shown = core::mem::take(&mut t.shown);
    user::kill_timer(h, TIMER_POP);
    if shown == 0 {
        return;
    }
    let current = t.current.and_then(|i| t.tools.get(i)).map(|x| (x.hwnd, x.id));
    user::destroy(shown);
    if let Some((hwnd, id)) = current {
        let mut buf = [0u8; 24];
        header(&mut buf, h, id, TTN_POP);
        super::notify_to(hwnd, &mut buf);
    }
}

/// The pointer moved or was pressed in `hwnd` at (x, y) of its client
/// area.
fn relay(h: u64, hwnd: u64, msg: u32, x: i32, y: i32) {
    let Some(t) = tip(h) else { return };
    if !t.active || t.track.is_some() {
        return;
    }
    if msg != wm::MOUSEMOVE {
        // A click hides the tip until the pointer leaves the tool.
        user::kill_timer(h, TIMER_SHOW);
        t.suppressed = true;
        hide(h);
        return;
    }
    t.last = (hwnd, x, y);
    let found = t.tools.iter().rposition(|tool| tool.under(hwnd, x, y));
    if found == t.current {
        return;
    }
    let was_shown = t.shown != 0;
    let delay = if was_shown { t.reshow } else { t.initial };
    hide(h);
    user::kill_timer(h, TIMER_SHOW);
    let Some(t) = tip(h) else { return };
    t.current = found;
    t.suppressed = false;
    if found.is_some() {
        user::set_timer(h, TIMER_SHOW, delay, 0);
    }
}

/// A mouse message for `hwnd`, seen by every tooltip with a tool there
/// that has `TTF_SUBCLASS`, or that was showing a tip for another
/// window.
pub fn relay_all(hwnd: u64, msg: u32, lparam: u64) {
    let (x, y) = (controls::lo(lparam), controls::hi(lparam));
    let tips: Vec<u64> = STATE
        .get()
        .tips
        .iter()
        .filter(|(_, t)| {
            let watches = t.tools.iter().any(|tool| {
                tool.flags & TTF_SUBCLASS != 0
                    && (tool.hwnd == hwnd || (tool.flags & TTF_IDISHWND != 0 && tool.id == hwnd))
            });
            let elsewhere = t.current.is_some() && t.last.0 != hwnd && msg == wm::MOUSEMOVE;
            watches || elsewhere
        })
        .map(|(&h, _)| h)
        .collect();
    for h in tips {
        relay(h, hwnd, msg, x, y);
    }
}

pub fn repaint_over(painted: u64) {
    let open: Vec<u64> = STATE.get().tips.values().map(|t| t.shown).filter(|&s| s != 0).collect();
    for s in open {
        if s != painted && user::top_of(s) == user::top_of(painted) {
            user::invalidate(s, None, true);
        }
    }
}

// ---- The window procedures -------------------------------------------------

fn find(h: u64, p: u64, unicode: bool) -> Option<usize> {
    // SAFETY: the program passes a TOOLINFO.
    let info = unsafe { read_info(p, unicode) }?;
    tip(h)?.tools.iter().position(|t| t.same(info.hwnd, info.id))
}

fn delay_of(t: &Tip, which: u64) -> u32 {
    match which {
        TTDT_RESHOW => t.reshow,
        TTDT_AUTOPOP => t.autopop,
        _ => t.initial,
    }
}

pub extern "win64" fn tooltip_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    let unicode = matches!(
        msg,
        TTM_ADDTOOLW
            | TTM_DELTOOLW
            | TTM_NEWTOOLRECTW
            | TTM_GETTOOLINFOW
            | TTM_SETTOOLINFOW
            | TTM_HITTESTW
            | TTM_GETTEXTW
            | TTM_UPDATETIPTEXTW
            | TTM_ENUMTOOLSW
            | TTM_GETCURRENTTOOLW
            | TTM_SETTITLEW
    );
    match msg {
        wm::NCCREATE => {
            STATE.get().tips.insert(h, new_tip());
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::DESTROY => {
            hide(h);
            user::kill_timer(h, TIMER_SHOW);
            STATE.get().tips.remove(&h);
            0
        }
        wm::TIMER => {
            match wparam {
                TIMER_SHOW => {
                    user::kill_timer(h, TIMER_SHOW);
                    if let Some(t) = tip(h)
                        && let Some(i) = t.current
                        && !t.suppressed
                    {
                        show(h, i);
                    }
                }
                TIMER_POP => hide(h),
                _ => {}
            }
            0
        }
        TTM_ACTIVATE => {
            if let Some(t) = tip(h) {
                t.active = wparam != 0;
            }
            if wparam == 0 {
                hide(h);
            }
            0
        }
        TTM_SETDELAYTIME => {
            let Some(t) = tip(h) else { return 0 };
            let v = lparam as u16 as i16 as i32;
            let ms = |d: u32| if v < 0 { d } else { v as u32 };
            match wparam {
                TTDT_AUTOMATIC => {
                    t.initial = ms(500);
                    t.autopop = t.initial * 10;
                    t.reshow = t.initial / 5;
                }
                TTDT_RESHOW => t.reshow = ms(100),
                TTDT_AUTOPOP => t.autopop = ms(5000),
                TTDT_INITIAL => t.initial = ms(500),
                _ => {}
            }
            0
        }
        TTM_GETDELAYTIME => tip(h).map_or(0, |t| delay_of(t, wparam) as i64),
        TTM_ADDTOOLA | TTM_ADDTOOLW => {
            // SAFETY: the program passes a TOOLINFO.
            let Some(info) = (unsafe { read_info(lparam, unicode) }) else { return 0 };
            let Some(t) = tip(h) else { return 0 };
            t.tools.retain(|x| !x.same(info.hwnd, info.id));
            t.tools.push(info);
            1
        }
        TTM_DELTOOLA | TTM_DELTOOLW => {
            if let Some(i) = find(h, lparam, unicode) {
                if tip(h).is_some_and(|t| t.current == Some(i)) {
                    hide(h);
                }
                let Some(t) = tip(h) else { return 0 };
                t.tools.remove(i);
                t.current = None;
            }
            0
        }
        TTM_NEWTOOLRECTA | TTM_NEWTOOLRECTW => {
            // SAFETY: the program passes a TOOLINFO.
            if let (Some(i), Some(info)) =
                (find(h, lparam, unicode), unsafe { read_info(lparam, unicode) })
                && let Some(t) = tip(h)
            {
                t.tools[i].rect = info.rect;
            }
            0
        }
        TTM_SETTOOLINFOA | TTM_SETTOOLINFOW => {
            // SAFETY: the program passes a TOOLINFO.
            if let (Some(i), Some(info)) =
                (find(h, lparam, unicode), unsafe { read_info(lparam, unicode) })
                && let Some(t) = tip(h)
            {
                t.tools[i] = info;
            }
            0
        }
        TTM_UPDATETIPTEXTA | TTM_UPDATETIPTEXTW => {
            // SAFETY: the program passes a TOOLINFO.
            if let (Some(i), Some(info)) =
                (find(h, lparam, unicode), unsafe { read_info(lparam, unicode) })
                && let Some(t) = tip(h)
            {
                t.tools[i].text = info.text;
                t.tools[i].hinst = info.hinst;
                if t.current == Some(i) && t.shown != 0 {
                    show(h, i);
                }
            }
            0
        }
        TTM_GETTOOLCOUNT => tip(h).map_or(0, |t| t.tools.len() as i64),
        TTM_GETTOOLINFOA | TTM_GETTOOLINFOW | TTM_GETTEXTA | TTM_GETTEXTW => {
            let Some(i) = find(h, lparam, unicode) else { return 0 };
            let text = resolve(h, i);
            let Some(tool) = tip(h).and_then(|t| t.tools.get(i)).cloned() else { return 0 };
            if matches!(msg, TTM_GETTEXTA | TTM_GETTEXTW) {
                // SAFETY: the program passes a TOOLINFO with a buffer.
                let b = unsafe { core::slice::from_raw_parts(lparam as *const u8, 56) };
                let p = get64(b, 48);
                if p != 0 && p != LPSTR_TEXTCALLBACK {
                    let cap = if wparam == 0 { 80 } else { wparam as usize };
                    user::write_text(&text, p, cap, unicode);
                }
                return 0;
            }
            // SAFETY: the program passes a TOOLINFO.
            unsafe { write_info(lparam, &tool, Some(&text), unicode) };
            1
        }
        TTM_ENUMTOOLSA | TTM_ENUMTOOLSW | TTM_GETCURRENTTOOLA | TTM_GETCURRENTTOOLW => {
            let i = if matches!(msg, TTM_ENUMTOOLSA | TTM_ENUMTOOLSW) {
                Some(wparam as usize)
            } else {
                tip(h).and_then(|t| if t.shown != 0 { t.current } else { None })
            };
            let Some(i) = i.filter(|&i| tip(h).is_some_and(|t| i < t.tools.len())) else {
                return 0;
            };
            if lparam != 0 {
                let text = resolve(h, i);
                let Some(tool) = tip(h).and_then(|t| t.tools.get(i)).cloned() else { return 0 };
                // SAFETY: the program passes a TOOLINFO.
                unsafe { write_info(lparam, &tool, Some(&text), unicode) };
            }
            1
        }
        TTM_HITTESTA | TTM_HITTESTW => {
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes a TTHITTESTINFO: window, point,
            // then a TOOLINFO.
            let b = unsafe { core::slice::from_raw_parts(lparam as *const u8, 16) };
            let (hwnd, x, y) = (get64(b, 0), get32(b, 8) as i32, get32(b, 12) as i32);
            let Some(t) = tip(h) else { return 0 };
            let Some(tool) = t.tools.iter().rev().find(|tool| tool.under(hwnd, x, y)).cloned()
            else {
                return 0;
            };
            // SAFETY: as above; the TOOLINFO starts at offset 16.
            unsafe { write_info(lparam + 16, &tool, None, unicode) };
            1
        }
        TTM_RELAYEVENT => {
            if lparam != 0 {
                // SAFETY: the program passes a MSG.
                let b = unsafe { core::slice::from_raw_parts(lparam as *const u8, 32) };
                let (hwnd, m, lp) = (get64(b, 0), get32(b, 8), get64(b, 24));
                if (wm::MOUSEMOVE..=0x020e).contains(&m) {
                    relay(h, hwnd, m, controls::lo(lp), controls::hi(lp));
                }
            }
            0
        }
        TTM_TRACKACTIVATE => {
            let i = find(h, lparam, true).or_else(|| find(h, lparam, false));
            let Some(t) = tip(h) else { return 0 };
            if wparam != 0 {
                if let Some(i) = i {
                    t.current = Some(i);
                    t.track = Some(t.track.unwrap_or_else(user::cursor));
                    show(h, i);
                }
            } else {
                hide(h);
                if let Some(t) = tip(h) {
                    t.track = None;
                }
            }
            0
        }
        TTM_TRACKPOSITION => {
            let Some(t) = tip(h) else { return 0 };
            let tracking = t.track.is_some();
            t.track = Some((controls::lo(lparam), controls::hi(lparam)));
            if tracking && let Some(i) = t.current {
                show(h, i);
            } else if !tracking {
                t.track = None;
                // Remembered for the next TTM_TRACKACTIVATE.
                t.last = (0, controls::lo(lparam), controls::hi(lparam));
            }
            0
        }
        TTM_SETTIPBKCOLOR => {
            if let Some(t) = tip(h) {
                t.back = crate::gdi::pixel(wparam as u32);
            }
            0
        }
        TTM_SETTIPTEXTCOLOR => {
            if let Some(t) = tip(h) {
                t.text = crate::gdi::pixel(wparam as u32);
            }
            0
        }
        TTM_GETTIPBKCOLOR => tip(h).map_or(0, |t| crate::gdi::colorref(t.back) as i64),
        TTM_GETTIPTEXTCOLOR => tip(h).map_or(0, |t| crate::gdi::colorref(t.text) as i64),
        TTM_SETMAXTIPWIDTH => {
            let Some(t) = tip(h) else { return -1 };
            core::mem::replace(&mut t.max_width, lparam as i32) as i64
        }
        TTM_GETMAXTIPWIDTH => tip(h).map_or(-1, |t| t.max_width as i64),
        TTM_SETMARGIN | TTM_GETMARGIN => {
            if lparam != 0
                && let Some(t) = tip(h)
            {
                // SAFETY: the program passes a RECT.
                let r = unsafe { &mut *(lparam as *mut [i32; 4]) };
                if msg == TTM_SETMARGIN {
                    t.margin = *r;
                } else {
                    *r = t.margin;
                }
            }
            0
        }
        TTM_POP => {
            hide(h);
            0
        }
        TTM_POPUP => {
            let Some(t) = tip(h) else { return 0 };
            let i = t.current.or(if t.tools.is_empty() { None } else { Some(0) });
            if let Some(i) = i {
                t.current = Some(i);
                show(h, i);
            }
            0
        }
        TTM_UPDATE => {
            if let Some(s) = tip(h).map(|t| t.shown).filter(|&s| s != 0) {
                user::invalidate(s, None, true);
            }
            0
        }
        TTM_GETBUBBLESIZE => {
            let Some(i) = find(h, lparam, true) else { return 0 };
            let (w, hh) = bubble(h, &resolve(h, i));
            user::make_lparam(w, hh) as i64
        }
        TTM_ADJUSTRECT => 1,
        TTM_SETTITLEA | TTM_SETTITLEW => 1,
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

/// The box of a shown tip: its text is the window text, its tooltip the
/// window's user data.
pub extern "win64" fn tip_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    match msg {
        wm::PAINT => {
            let owner = user::window(h).map_or(0, |w| w.user_data);
            let (back, colour, max) =
                tip(owner).map_or((TIP_BACK, TEXT, -1), |t| (t.back, t.text, t.max_width));
            let dc = begin_paint(h);
            let r = client(h);
            fill(dc, r, back);
            frame(dc, Rect::new(r.x - 1, r.y - 1, r.w + 2, r.h + 2), BORDER);
            let lh = line_height(dc);
            let text = controls::text(h);
            for (i, line) in wrap(&text, super::font_of(h), max).iter().enumerate() {
                draw(dc, 4, 2 + i as i32 * lh, line, colour);
            }
            crate::gdi::delete(dc);
            0
        }
        wm::NCHITTEST => -1,
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
