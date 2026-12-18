//! Three controls that show or pick a number in a range: the progress
//! bar (`msctls_progress32`), the trackbar (`msctls_trackbar32`) and the
//! up-down control (`msctls_updown32`).
//!
//! The trackbar reports to its parent with `WM_HSCROLL` (`WM_VSCROLL`
//! when vertical) and `TB_*` codes, as the documentation lists them for
//! keys, clicks on the channel and drags of the thumb. The up-down
//! control asks first with `UDN_DELTAPOS`, then reports with
//! `WM_VSCROLL`/`WM_HSCROLL` and `SB_THUMBPOSITION`; it can keep the
//! number in a buddy window's text and take the arrow keys there,
//! through a subclass of the buddy.

use super::{CLR_DEFAULT, Global, header, put32, subclass};
use crate::api::user32::def_window_proc;
use crate::controls::{
    self, ACCENT, BORDER, DLGC_WANTARROWS, FACE, GRAY_TEXT, PRESSED, TEXT, begin_paint, client,
    fill, frame, hi, lo,
};
use crate::gdi;
use crate::user::{self, vk, wm, ws};
use alloc::collections::BTreeMap;
use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

const WM_KEYUP: u32 = wm::KEYUP;
const WM_GETDLGCODE: u32 = 0x0087;
const WM_CTLCOLORSTATIC: u32 = 0x0138;

// ---- Progress bar ----------------------------------------------------------

const PBM_SETRANGE: u32 = 0x0401;
const PBM_SETPOS: u32 = 0x0402;
const PBM_DELTAPOS: u32 = 0x0403;
const PBM_SETSTEP: u32 = 0x0404;
const PBM_STEPIT: u32 = 0x0405;
const PBM_SETRANGE32: u32 = 0x0406;
const PBM_GETRANGE: u32 = 0x0407;
const PBM_GETPOS: u32 = 0x0408;
const PBM_SETBARCOLOR: u32 = 0x0409;
const PBM_SETMARQUEE: u32 = 0x040a;
const PBM_GETSTEP: u32 = 0x040d;
const PBM_GETBKCOLOR: u32 = 0x040e;
const PBM_GETBARCOLOR: u32 = 0x040f;
const PBM_SETSTATE: u32 = 0x0410;
const PBM_GETSTATE: u32 = 0x0411;

const PBS_VERTICAL: u32 = 0x4;
const PBS_MARQUEE: u32 = 0x8;
const PBST_NORMAL: u32 = 1;
const PBST_ERROR: u32 = 2;
const PBST_PAUSED: u32 = 3;

const BAR_GREEN: u32 = 0x06b025;
const BAR_BACK: u32 = 0xe6e6e6;
const MARQUEE_TIMER: u64 = 1;

struct Progress {
    min: i32,
    max: i32,
    pos: i32,
    step: i32,
    bar: u32,
    back: u32,
    state: u32,
    marquee: Option<i32>,
}

static PROGRESS: Global<BTreeMap<u64, Progress>> = Global::new(BTreeMap::new());

fn progress(h: u64) -> Option<&'static mut Progress> {
    PROGRESS.get().get_mut(&h)
}

fn paint_progress(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let Some(p) = progress(h) else {
        gdi::delete(dc);
        return;
    };
    let back = if p.back == CLR_DEFAULT { BAR_BACK } else { p.back };
    fill(dc, r, back);
    frame(dc, r, 0xbcbcbc);
    let inner = Rect::new(r.x + 1, r.y + 1, r.w - 2, r.h - 2);
    let colour = match p.state {
        PBST_ERROR => 0xda2626,
        PBST_PAUSED => 0xdab600,
        _ if p.bar != CLR_DEFAULT => p.bar,
        _ => BAR_GREEN,
    };
    let vertical = controls::style(h) & PBS_VERTICAL != 0;
    let length = if vertical { inner.h } else { inner.w };
    let (start, len) = match p.marquee {
        Some(at) => (at % (length + length / 4).max(1) - length / 4, length / 4),
        None => {
            let span = (p.max - p.min).max(1) as i64;
            (0, ((p.pos - p.min) as i64 * length as i64 / span) as i32)
        }
    };
    let (a, b) = (start.max(0), (start + len).min(length));
    if b > a {
        let bar = if vertical {
            Rect::new(inner.x, inner.bottom() - b, inner.w, b - a)
        } else {
            Rect::new(inner.x + a, inner.y, b - a, inner.h)
        };
        fill(dc, bar, colour);
    }
    gdi::delete(dc);
}

fn set_progress_pos(h: u64, pos: i32) -> i64 {
    let Some(p) = progress(h) else { return 0 };
    let old = p.pos;
    p.pos = pos.clamp(p.min.min(p.max), p.max.max(p.min));
    if p.pos != old {
        user::invalidate(h, None, false);
    }
    old as i64
}

pub extern "win64" fn progress_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            PROGRESS.get().insert(
                h,
                Progress {
                    min: 0,
                    max: 100,
                    pos: 0,
                    step: 10,
                    bar: CLR_DEFAULT,
                    back: CLR_DEFAULT,
                    state: PBST_NORMAL,
                    marquee: None,
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::NCDESTROY => {
            PROGRESS.get().remove(&h);
            user::kill_timer(h, MARQUEE_TIMER);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::PAINT => {
            paint_progress(h);
            0
        }
        wm::ERASEBKGND => 1,
        wm::TIMER if wparam == MARQUEE_TIMER => {
            if let Some(p) = progress(h)
                && let Some(at) = p.marquee.as_mut()
            {
                *at += 4;
                user::invalidate(h, None, false);
            }
            0
        }
        PBM_SETRANGE | PBM_SETRANGE32 => {
            let Some(p) = progress(h) else { return 0 };
            let old = user::make_lparam(p.min, p.max) as i64;
            (p.min, p.max) = if msg == PBM_SETRANGE {
                (lparam as u16 as i32, (lparam >> 16) as u16 as i32)
            } else {
                (wparam as i32, lparam as i32)
            };
            let pos = p.pos;
            set_progress_pos(h, pos);
            user::invalidate(h, None, false);
            old
        }
        PBM_GETRANGE => {
            let Some(p) = progress(h) else { return 0 };
            if lparam != 0 {
                // SAFETY: the program passes a PBRANGE (two ints).
                unsafe { *(lparam as *mut [i32; 2]) = [p.min, p.max] };
            }
            if wparam != 0 { p.min as i64 } else { p.max as i64 }
        }
        PBM_SETPOS => set_progress_pos(h, wparam as i32),
        PBM_DELTAPOS => {
            let pos = progress(h).map_or(0, |p| p.pos);
            set_progress_pos(h, pos + wparam as i32)
        }
        PBM_GETPOS => progress(h).map_or(0, |p| p.pos as i64),
        PBM_SETSTEP => {
            let Some(p) = progress(h) else { return 0 };
            core::mem::replace(&mut p.step, wparam as i32) as i64
        }
        PBM_GETSTEP => progress(h).map_or(0, |p| p.step as i64),
        PBM_STEPIT => {
            let Some(p) = progress(h) else { return 0 };
            let old = p.pos;
            let mut pos = p.pos + p.step;
            // Past the end the bar starts over from the beginning.
            if pos > p.max && p.max > p.min {
                pos = (pos - p.min) % (p.max - p.min) + p.min;
            } else if pos < p.min && p.max > p.min {
                pos = p.max - (p.min - pos) % (p.max - p.min);
            }
            p.pos = pos;
            user::invalidate(h, None, false);
            old as i64
        }
        PBM_SETBARCOLOR | super::CCM_SETBKCOLOR => {
            let Some(p) = progress(h) else { return 0 };
            let new =
                if lparam as u32 == CLR_DEFAULT { CLR_DEFAULT } else { gdi::pixel(lparam as u32) };
            let slot = if msg == PBM_SETBARCOLOR { &mut p.bar } else { &mut p.back };
            let old = core::mem::replace(slot, new);
            user::invalidate(h, None, false);
            if old == CLR_DEFAULT { CLR_DEFAULT as i64 } else { gdi::colorref(old) as i64 }
        }
        PBM_GETBARCOLOR | PBM_GETBKCOLOR => {
            let Some(p) = progress(h) else { return 0 };
            let c = if msg == PBM_GETBARCOLOR { p.bar } else { p.back };
            if c == CLR_DEFAULT { CLR_DEFAULT as i64 } else { gdi::colorref(c) as i64 }
        }
        PBM_SETSTATE => {
            let Some(p) = progress(h) else { return 0 };
            if !(PBST_NORMAL..=PBST_PAUSED).contains(&(wparam as u32)) {
                return 0;
            }
            user::invalidate(h, None, false);
            core::mem::replace(&mut p.state, wparam as u32) as i64
        }
        PBM_GETSTATE => progress(h).map_or(0, |p| p.state as i64),
        PBM_SETMARQUEE => {
            let on = wparam != 0 && controls::style(h) & PBS_MARQUEE != 0;
            if let Some(p) = progress(h) {
                p.marquee = if on { Some(p.marquee.unwrap_or(0)) } else { None };
            }
            if on {
                let ms = if lparam == 0 { 30 } else { lparam as u32 };
                user::set_timer(h, MARQUEE_TIMER, ms, 0);
            } else {
                user::kill_timer(h, MARQUEE_TIMER);
            }
            user::invalidate(h, None, false);
            1
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

// ---- Trackbar --------------------------------------------------------------

const TBM_GETPOS: u32 = 0x0400;
const TBM_GETRANGEMIN: u32 = 0x0401;
const TBM_GETRANGEMAX: u32 = 0x0402;
const TBM_GETTIC: u32 = 0x0403;
const TBM_SETTIC: u32 = 0x0404;
const TBM_SETPOS: u32 = 0x0405;
const TBM_SETRANGE: u32 = 0x0406;
const TBM_SETRANGEMIN: u32 = 0x0407;
const TBM_SETRANGEMAX: u32 = 0x0408;
const TBM_CLEARTICS: u32 = 0x0409;
const TBM_SETSEL: u32 = 0x040a;
const TBM_SETSELSTART: u32 = 0x040b;
const TBM_SETSELEND: u32 = 0x040c;
const TBM_GETPTICS: u32 = 0x040e;
const TBM_GETTICPOS: u32 = 0x040f;
const TBM_GETNUMTICS: u32 = 0x0410;
const TBM_GETSELSTART: u32 = 0x0411;
const TBM_GETSELEND: u32 = 0x0412;
const TBM_CLEARSEL: u32 = 0x0413;
const TBM_SETTICFREQ: u32 = 0x0414;
const TBM_SETPAGESIZE: u32 = 0x0415;
const TBM_GETPAGESIZE: u32 = 0x0416;
const TBM_SETLINESIZE: u32 = 0x0417;
const TBM_GETLINESIZE: u32 = 0x0418;
const TBM_GETTHUMBRECT: u32 = 0x0419;
const TBM_GETCHANNELRECT: u32 = 0x041a;
const TBM_SETTHUMBLENGTH: u32 = 0x041b;
const TBM_GETTHUMBLENGTH: u32 = 0x041c;
const TBM_SETTOOLTIPS: u32 = 0x041d;
const TBM_GETTOOLTIPS: u32 = 0x041e;
const TBM_SETBUDDY: u32 = 0x0420;
const TBM_GETBUDDY: u32 = 0x0421;
const TBM_SETPOSNOTIFY: u32 = 0x0422;

const TBS_AUTOTICKS: u32 = 0x1;
const TBS_VERT: u32 = 0x2;
const TBS_TOP: u32 = 0x4;
const TBS_BOTH: u32 = 0x8;
const TBS_NOTICKS: u32 = 0x10;
const TBS_ENABLESELRANGE: u32 = 0x20;
const TBS_FIXEDLENGTH: u32 = 0x40;
const TBS_NOTHUMB: u32 = 0x80;

pub const TB_LINEUP: u32 = 0;
pub const TB_LINEDOWN: u32 = 1;
pub const TB_PAGEUP: u32 = 2;
pub const TB_PAGEDOWN: u32 = 3;
pub const TB_THUMBPOSITION: u32 = 4;
pub const TB_THUMBTRACK: u32 = 5;
pub const TB_TOP: u32 = 6;
pub const TB_BOTTOM: u32 = 7;
pub const TB_ENDTRACK: u32 = 8;

const THUMB_WIDTH: i32 = 11;
const PAGE_TIMER: u64 = 1;

struct Track {
    min: i32,
    max: i32,
    pos: i32,
    line: i32,
    page: i32,
    freq: i32,
    tics: Vec<i32>,
    sel: (i32, i32),
    thumb_len: i32,
    /// Dragging the thumb: where it was grabbed, along the channel.
    drag: Option<i32>,
    /// Paging toward the pointer while the button is held.
    paging: Option<(u32, i32, i32)>,
    buddies: (u64, u64),
    tooltips: u64,
}

static TRACKS: Global<BTreeMap<u64, Track>> = Global::new(BTreeMap::new());

fn track(h: u64) -> Option<&'static mut Track> {
    TRACKS.get().get_mut(&h)
}

fn vertical(h: u64) -> bool {
    controls::style(h) & TBS_VERT != 0
}

/// The thumb's length across the channel.
fn thumb_len(h: u64) -> i32 {
    let r = client(h);
    let across = if vertical(h) { r.w } else { r.h };
    let t = track(h).map_or(21, |t| t.thumb_len);
    if controls::style(h) & TBS_FIXEDLENGTH != 0 { t } else { t.min(across - 6).max(8) }
}

/// Where the thumb's top (or left) edge sits across the channel.
fn thumb_across(h: u64) -> i32 {
    let st = controls::style(h);
    if st & TBS_BOTH != 0 || st & TBS_TOP != 0 { 6 } else { 3 }
}

/// The channel, in client coordinates.
fn channel(h: u64) -> Rect {
    let r = client(h);
    let len = thumb_len(h);
    let mid = thumb_across(h) + len / 2;
    let margin = THUMB_WIDTH / 2 + 4;
    if vertical(h) {
        Rect::new(mid - 2, margin, 4, (r.h - 2 * margin).max(1))
    } else {
        Rect::new(margin, mid - 2, (r.w - 2 * margin).max(1), 4)
    }
}

/// The position of value `v` along the channel.
fn offset_of(h: u64, v: i32) -> i32 {
    let c = channel(h);
    let (start, len) = if vertical(h) { (c.y, c.h) } else { (c.x, c.w) };
    let Some(t) = track(h) else { return start };
    let span = (t.max - t.min) as i64;
    if span <= 0 {
        return start;
    }
    start + ((v - t.min) as i64 * len as i64 / span) as i32
}

/// The value at a point along the channel.
fn value_at(h: u64, at: i32) -> i32 {
    let c = channel(h);
    let (start, len) = if vertical(h) { (c.y, c.h) } else { (c.x, c.w) };
    let Some(t) = track(h) else { return 0 };
    let span = (t.max - t.min) as i64;
    if len <= 0 {
        return t.min;
    }
    let v = t.min as i64 + ((at - start) as i64 * span * 2 + len as i64) / (2 * len as i64);
    (v as i32).clamp(t.min, t.max)
}

fn thumb(h: u64) -> Rect {
    let pos = track(h).map_or(0, |t| t.pos);
    let at = offset_of(h, pos);
    let (across, len) = (thumb_across(h), thumb_len(h));
    if vertical(h) {
        Rect::new(across, at - THUMB_WIDTH / 2, len, THUMB_WIDTH)
    } else {
        Rect::new(at - THUMB_WIDTH / 2, across, THUMB_WIDTH, len)
    }
}

/// The values that get a tick mark.
fn tick_values(t: &Track, st: u32) -> Vec<i32> {
    if st & TBS_NOTICKS != 0 {
        return Vec::new();
    }
    let mut v = alloc::vec![t.min];
    if st & TBS_AUTOTICKS != 0 && t.freq > 0 {
        let mut x = t.min + t.freq;
        while x < t.max && v.len() < 1000 {
            v.push(x);
            x += t.freq;
        }
    } else {
        v.extend(t.tics.iter().copied().filter(|&x| x > t.min && x < t.max));
    }
    if t.max != t.min {
        v.push(t.max);
    }
    v
}

fn paint_track(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let back = controls::ctl_colour(h, dc, WM_CTLCOLORSTATIC, FACE);
    fill(dc, r, back);
    let st = controls::style(h);
    let c = channel(h);
    fill(dc, c, 0xe7eaea);
    frame(dc, c, BORDER);
    let Some(t) = track(h) else {
        gdi::delete(dc);
        return;
    };
    if st & TBS_ENABLESELRANGE != 0 && t.sel.1 > t.sel.0 {
        let (a, b) = (t.sel.0, t.sel.1);
        let (oa, ob) = (offset_of(h, a), offset_of(h, b));
        let s = if vertical(h) {
            Rect::new(c.x + 1, oa, c.w - 2, ob - oa)
        } else {
            Rect::new(oa, c.y + 1, ob - oa, c.h - 2)
        };
        fill(dc, s, ACCENT);
    }
    let Some(t) = track(h) else {
        gdi::delete(dc);
        return;
    };
    let (dragging, ticks) = (t.drag.is_some(), tick_values(t, st));
    let (across, len) = (thumb_across(h), thumb_len(h));
    for v in ticks {
        let at = offset_of(h, v);
        let mark =
            |a: i32| if vertical(h) { Rect::new(a, at, 3, 1) } else { Rect::new(at, a, 1, 3) };
        if st & TBS_TOP == 0 || st & TBS_BOTH != 0 {
            fill(dc, mark(across + len + 1), GRAY_TEXT);
        }
        if st & (TBS_TOP | TBS_BOTH) != 0 {
            fill(dc, mark(across - 4), GRAY_TEXT);
        }
    }
    if st & TBS_NOTHUMB == 0 {
        let enabled = st & ws::DISABLED == 0;
        let colour = if !enabled {
            0xcccccc
        } else if dragging {
            0x005a9e
        } else {
            ACCENT
        };
        fill(dc, thumb(h), colour);
    }
    gdi::delete(dc);
}

fn scroll_message(h: u64) -> u32 {
    if vertical(h) { wm::VSCROLL } else { wm::HSCROLL }
}

/// Tells the parent with `WM_HSCROLL`/`WM_VSCROLL`.
fn track_notify(h: u64, code: u32, pos: i32) {
    let parent = super::parent_of(h);
    if parent == 0 {
        return;
    }
    let wparam = code as u64
        | if matches!(code, TB_THUMBPOSITION | TB_THUMBTRACK) {
            (pos as u16 as u64) << 16
        } else {
            0
        };
    user::send(parent, scroll_message(h), wparam, h, controls::unicode(parent));
}

/// Moves the thumb to `pos` and tells the parent with `code`.
fn track_move(h: u64, pos: i32, code: u32) {
    let Some(t) = track(h) else { return };
    let pos = pos.clamp(t.min, t.max);
    if pos != t.pos {
        t.pos = pos;
        user::invalidate(h, None, false);
    }
    track_notify(h, code, pos);
}

fn track_key(h: u64, key: u32) -> bool {
    let Some(t) = track(h) else { return false };
    let (pos, line, page, min, max) = (t.pos, t.line, t.page, t.min, t.max);
    let (to, code) = match key {
        vk::LEFT | vk::UP => (pos - line, TB_LINEUP),
        vk::RIGHT | vk::DOWN => (pos + line, TB_LINEDOWN),
        vk::PRIOR => (pos - page, TB_PAGEUP),
        vk::NEXT => (pos + page, TB_PAGEDOWN),
        vk::HOME => (min, TB_TOP),
        vk::END => (max, TB_BOTTOM),
        _ => return false,
    };
    track_move(h, to, code);
    true
}

/// One page toward the pointer, while it is beyond the thumb.
fn page_step(h: u64) {
    let Some((code, x, y)) = track(h).and_then(|t| t.paging) else { return };
    let th = thumb(h);
    let along = if vertical(h) { y } else { x };
    let (lo, hi) = if vertical(h) { (th.y, th.bottom()) } else { (th.x, th.right()) };
    let Some(t) = track(h) else { return };
    let (pos, page) = (t.pos, t.page);
    match code {
        TB_PAGEUP if along < lo => track_move(h, pos - page, TB_PAGEUP),
        TB_PAGEDOWN if along >= hi => track_move(h, pos + page, TB_PAGEDOWN),
        _ => {}
    }
}

fn track_down(h: u64, x: i32, y: i32) {
    user::set_focus(h);
    let th = thumb(h);
    let along = if vertical(h) { y } else { x };
    if th.contains(x, y) {
        let grab = along - offset_of(h, track(h).map_or(0, |t| t.pos));
        if let Some(t) = track(h) {
            t.drag = Some(grab);
        }
        user::invalidate(h, None, false);
    } else {
        let before = if vertical(h) { y < th.y } else { x < th.x };
        let code = if before { TB_PAGEUP } else { TB_PAGEDOWN };
        if let Some(t) = track(h) {
            t.paging = Some((code, x, y));
        }
        page_step(h);
        user::set_timer(h, PAGE_TIMER, 400, 0);
    }
    user::set_capture(h);
}

fn track_drag(h: u64, x: i32, y: i32) {
    let Some(t) = track(h) else { return };
    if let Some((code, _, _)) = t.paging {
        t.paging = Some((code, x, y));
        return;
    }
    let Some(grab) = t.drag else { return };
    let along = if vertical(h) { y } else { x };
    let v = value_at(h, along - grab);
    if track(h).is_some_and(|t| t.pos != v) {
        track_move(h, v, TB_THUMBTRACK);
    }
}

fn track_up(h: u64) {
    let Some(t) = track(h) else { return };
    let dragged = t.drag.take().is_some();
    let paged = t.paging.take().is_some();
    let pos = t.pos;
    user::kill_timer(h, PAGE_TIMER);
    if user::capture() == h {
        user::set_capture(0);
    }
    if dragged {
        track_notify(h, TB_THUMBPOSITION, pos);
    }
    if dragged || paged {
        track_notify(h, TB_ENDTRACK, pos);
        user::invalidate(h, None, false);
    }
}

/// Puts the buddy windows beside the trackbar.
fn place_buddies(h: u64) {
    let Some(t) = track(h) else { return };
    let (left, right) = t.buddies;
    let r = super::rect_of(h);
    for (b, first) in [(left, true), (right, false)] {
        if b == 0 {
            continue;
        }
        let br = super::rect_of(b);
        let (x, y) = if vertical(h) {
            (r.x + (r.w - br.w) / 2, if first { r.y - br.h } else { r.bottom() })
        } else {
            (if first { r.x - br.w } else { r.right() }, r.y + (r.h - br.h) / 2)
        };
        user::set_rect(b, Some((x, y)), None);
    }
}

pub extern "win64" fn trackbar_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    let redraw = |h: u64| user::invalidate(h, None, false);
    match msg {
        wm::NCCREATE => {
            TRACKS.get().insert(
                h,
                Track {
                    min: 0,
                    max: 100,
                    pos: 0,
                    line: 1,
                    page: 20,
                    freq: 1,
                    tics: Vec::new(),
                    sel: (0, 0),
                    thumb_len: 21,
                    drag: None,
                    paging: None,
                    buddies: (0, 0),
                    tooltips: 0,
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::NCDESTROY => {
            TRACKS.get().remove(&h);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::PAINT => {
            paint_track(h);
            0
        }
        wm::ERASEBKGND => 1,
        WM_GETDLGCODE => DLGC_WANTARROWS,
        wm::SETFOCUS | wm::KILLFOCUS => {
            redraw(h);
            0
        }
        wm::KEYDOWN => {
            if track_key(h, wparam as u32) {
                0
            } else {
                def_window_proc(h, msg, wparam, lparam, true)
            }
        }
        WM_KEYUP => {
            if matches!(
                wparam as u32,
                vk::LEFT
                    | vk::UP
                    | vk::RIGHT
                    | vk::DOWN
                    | vk::PRIOR
                    | vk::NEXT
                    | vk::HOME
                    | vk::END
            ) {
                let pos = track(h).map_or(0, |t| t.pos);
                track_notify(h, TB_ENDTRACK, pos);
            }
            0
        }
        wm::LBUTTONDOWN => {
            track_down(h, lo(lparam), hi(lparam));
            0
        }
        wm::MOUSEMOVE => {
            track_drag(h, lo(lparam), hi(lparam));
            0
        }
        wm::LBUTTONUP | wm::CAPTURECHANGED => {
            track_up(h);
            0
        }
        wm::TIMER if wparam == PAGE_TIMER => {
            user::set_timer(h, PAGE_TIMER, 100, 0);
            page_step(h);
            0
        }
        TBM_GETPOS => track(h).map_or(0, |t| t.pos as i64),
        TBM_GETRANGEMIN => track(h).map_or(0, |t| t.min as i64),
        TBM_GETRANGEMAX => track(h).map_or(0, |t| t.max as i64),
        TBM_SETPOS | TBM_SETPOSNOTIFY => {
            let Some(t) = track(h) else { return 0 };
            t.pos = (lparam as i32).clamp(t.min, t.max);
            let pos = t.pos;
            redraw(h);
            if msg == TBM_SETPOSNOTIFY {
                track_notify(h, TB_THUMBPOSITION, pos);
            }
            0
        }
        TBM_SETRANGE | TBM_SETRANGEMIN | TBM_SETRANGEMAX => {
            let Some(t) = track(h) else { return 0 };
            match msg {
                TBM_SETRANGE => {
                    (t.min, t.max) =
                        (lparam as u16 as i16 as i32, (lparam >> 16) as u16 as i16 as i32)
                }
                TBM_SETRANGEMIN => t.min = lparam as i32,
                _ => t.max = lparam as i32,
            }
            if t.max < t.min {
                t.max = t.min;
            }
            t.pos = t.pos.clamp(t.min, t.max);
            t.page = ((t.max - t.min) / 5).max(1);
            redraw(h);
            0
        }
        TBM_SETTIC => {
            let Some(t) = track(h) else { return 0 };
            let v = lparam as i32;
            if v < t.min || v > t.max {
                return 0;
            }
            if !t.tics.contains(&v) {
                t.tics.push(v);
                t.tics.sort_unstable();
            }
            redraw(h);
            1
        }
        TBM_GETTIC => track(h).and_then(|t| t.tics.get(wparam as usize)).map_or(-1, |&v| v as i64),
        TBM_GETTICPOS => {
            let Some(v) = track(h).and_then(|t| t.tics.get(wparam as usize)).copied() else {
                return -1;
            };
            offset_of(h, v) as i64
        }
        TBM_GETPTICS => {
            track(h).map_or(0, |t| if t.tics.is_empty() { 0 } else { t.tics.as_ptr() as i64 })
        }
        TBM_GETNUMTICS => {
            let st = controls::style(h);
            track(h).map_or(0, |t| tick_values(t, st).len() as i64)
        }
        TBM_CLEARTICS => {
            if let Some(t) = track(h) {
                t.tics.clear();
            }
            redraw(h);
            0
        }
        TBM_SETTICFREQ => {
            if let Some(t) = track(h) {
                t.freq = (wparam as i32).max(1);
            }
            redraw(h);
            0
        }
        TBM_SETSEL | TBM_SETSELSTART | TBM_SETSELEND => {
            let Some(t) = track(h) else { return 0 };
            match msg {
                TBM_SETSEL => {
                    t.sel = (lparam as u16 as i16 as i32, (lparam >> 16) as u16 as i16 as i32)
                }
                TBM_SETSELSTART => t.sel.0 = lparam as i32,
                _ => t.sel.1 = lparam as i32,
            }
            redraw(h);
            0
        }
        TBM_GETSELSTART => track(h).map_or(0, |t| t.sel.0 as i64),
        TBM_GETSELEND => track(h).map_or(0, |t| t.sel.1 as i64),
        TBM_CLEARSEL => {
            if let Some(t) = track(h) {
                t.sel = (0, 0);
            }
            redraw(h);
            0
        }
        TBM_SETPAGESIZE | TBM_SETLINESIZE => {
            let Some(t) = track(h) else { return 0 };
            let slot = if msg == TBM_SETPAGESIZE { &mut t.page } else { &mut t.line };
            core::mem::replace(slot, lparam as i32) as i64
        }
        TBM_GETPAGESIZE => track(h).map_or(0, |t| t.page as i64),
        TBM_GETLINESIZE => track(h).map_or(0, |t| t.line as i64),
        TBM_GETTHUMBRECT | TBM_GETCHANNELRECT => {
            let r = if msg == TBM_GETTHUMBRECT { thumb(h) } else { channel(h) };
            if lparam != 0 {
                // SAFETY: the program passes a RECT.
                unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            }
            0
        }
        TBM_SETTHUMBLENGTH => {
            if let Some(t) = track(h) {
                t.thumb_len = (wparam as i32).max(4);
            }
            redraw(h);
            0
        }
        TBM_GETTHUMBLENGTH => thumb_len(h) as i64,
        TBM_SETTOOLTIPS => {
            if let Some(t) = track(h) {
                t.tooltips = wparam;
            }
            0
        }
        TBM_GETTOOLTIPS => track(h).map_or(0, |t| t.tooltips as i64),
        TBM_SETBUDDY => {
            let Some(t) = track(h) else { return 0 };
            let slot = if wparam != 0 { &mut t.buddies.0 } else { &mut t.buddies.1 };
            let old = core::mem::replace(slot, lparam);
            place_buddies(h);
            old as i64
        }
        TBM_GETBUDDY => {
            track(h).map_or(0, |t| if wparam != 0 { t.buddies.0 } else { t.buddies.1 } as i64)
        }
        wm::MOVE | wm::SIZE => {
            place_buddies(h);
            redraw(h);
            0
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

// ---- Up-down control -------------------------------------------------------

const UDM_SETRANGE: u32 = 0x0465;
const UDM_GETRANGE: u32 = 0x0466;
const UDM_SETPOS: u32 = 0x0467;
const UDM_GETPOS: u32 = 0x0468;
const UDM_SETBUDDY: u32 = 0x0469;
const UDM_GETBUDDY: u32 = 0x046a;
const UDM_SETACCEL: u32 = 0x046b;
const UDM_GETACCEL: u32 = 0x046c;
const UDM_SETBASE: u32 = 0x046d;
const UDM_GETBASE: u32 = 0x046e;
const UDM_SETRANGE32: u32 = 0x046f;
const UDM_GETRANGE32: u32 = 0x0470;
const UDM_SETPOS32: u32 = 0x0471;
const UDM_GETPOS32: u32 = 0x0472;

const UDS_WRAP: u32 = 0x1;
const UDS_SETBUDDYINT: u32 = 0x2;
const UDS_ALIGNRIGHT: u32 = 0x4;
const UDS_ALIGNLEFT: u32 = 0x8;
const UDS_AUTOBUDDY: u32 = 0x10;
const UDS_ARROWKEYS: u32 = 0x20;
const UDS_HORZ: u32 = 0x40;
const UDS_NOTHOUSANDS: u32 = 0x80;

const UDN_DELTAPOS: i32 = -722;
const SB_THUMBPOSITION: u64 = 4;
const SB_ENDSCROLL: u64 = 8;

const REPEAT_TIMER: u64 = 1;
const BUDDY_SUBCLASS: u64 = 0x5544;

struct UpDown {
    lower: i32,
    upper: i32,
    pos: i32,
    buddy: u64,
    base: u32,
    accel: Vec<(u32, u32)>,
    /// The arrow held down (+1 up, -1 down) and since when.
    held: Option<(i32, u64)>,
}

static UPDOWNS: Global<BTreeMap<u64, UpDown>> = Global::new(BTreeMap::new());

fn updown(h: u64) -> Option<&'static mut UpDown> {
    UPDOWNS.get().get_mut(&h)
}

/// The number as the buddy shows it: hexadecimal, or decimal with the
/// user's thousands separator.
fn format_pos(h: u64, v: i32) -> String {
    let st = controls::style(h);
    if updown(h).is_some_and(|u| u.base == 16) {
        return format!("0x{:04X}", v as u32);
    }
    let digits = format!("{}", v.unsigned_abs());
    let sep = if st & UDS_NOTHOUSANDS != 0 {
        String::new()
    } else {
        let l = crate::api::nls::Locale::from_lcid(0x0400).unwrap_or(crate::api::nls::Locale::EnUs);
        crate::api::nls::locale_text(l, 0x000f)
    };
    let mut out = String::new();
    if v < 0 {
        out.push('-');
    }
    for (i, c) in digits.chars().enumerate() {
        if i > 0 && (digits.len() - i) % 3 == 0 {
            out.push_str(&sep);
        }
        out.push(c);
    }
    out
}

/// The number in the buddy's text, if it reads as one.
fn parse_buddy(h: u64) -> Option<i32> {
    let buddy = updown(h)?.buddy;
    let text: String = controls::text(buddy)
        .chars()
        .filter(|c| !matches!(c, ',' | '.' | ' ' | '\u{a0}'))
        .collect();
    let text = text.trim();
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        return u32::from_str_radix(hex, 16).ok().map(|v| v as i32);
    }
    text.parse().ok()
}

fn set_buddy_text(h: u64) {
    let Some(u) = updown(h) else { return };
    let (buddy, pos) = (u.buddy, u.pos);
    if buddy == 0 || controls::style(h) & UDS_SETBUDDYINT == 0 {
        return;
    }
    let text = format_pos(h, pos);
    let units: Vec<u16> = text.encode_utf16().chain(Some(0)).collect();
    user::send(buddy, wm::SETTEXT, 0, units.as_ptr() as u64, true);
}

/// The current position, from the buddy's text when it keeps it.
fn current(h: u64) -> (i32, bool) {
    let Some(u) = updown(h) else { return (0, false) };
    let pos = u.pos;
    if u.buddy != 0 && controls::style(h) & UDS_SETBUDDYINT != 0 {
        return match parse_buddy(h) {
            Some(v) => {
                if let Some(u) = updown(h) {
                    u.pos = v;
                }
                (v, true)
            }
            None => (pos, false),
        };
    }
    (pos, true)
}

fn clamp_pos(u: &UpDown, v: i32) -> i32 {
    let (a, b) = (u.lower.min(u.upper), u.lower.max(u.upper));
    v.clamp(a, b)
}

/// One step of the arrow `dir` (+1 up, -1 down).
fn step(h: u64, dir: i32) {
    let (pos, _) = current(h);
    let Some(u) = updown(h) else { return };
    let elapsed = u.held.map_or(0, |(_, since)| user::now().saturating_sub(since) / 1000);
    let inc = u.accel.iter().rev().find(|a| elapsed >= a.0 as u64).map_or(1, |a| a.1 as i32);
    let toward = if u.upper >= u.lower { 1 } else { -1 };
    let delta = dir * toward * inc;
    let mut buf = [0u8; 32];
    header(&mut buf, h, super::id_of(h), UDN_DELTAPOS);
    put32(&mut buf, 24, pos as u32);
    put32(&mut buf, 28, delta as u32);
    if super::notify_parent(h, UDN_DELTAPOS, &mut buf) != 0 {
        return;
    }
    let delta = super::get32(&buf, 28) as i32;
    let Some(u) = updown(h) else { return };
    let (a, b) = (u.lower.min(u.upper), u.lower.max(u.upper));
    let mut new = pos.saturating_add(delta);
    if new < a || new > b {
        new = if controls::style(h) & UDS_WRAP != 0 {
            if new > b { a } else { b }
        } else {
            new.clamp(a, b)
        };
    }
    u.pos = new;
    set_buddy_text(h);
    report(h, SB_THUMBPOSITION | (new as u16 as u64) << 16);
}

fn report(h: u64, wparam: u64) {
    let parent = super::parent_of(h);
    let msg = if controls::style(h) & UDS_HORZ != 0 { wm::HSCROLL } else { wm::VSCROLL };
    user::send(parent, msg, wparam, h, controls::unicode(parent));
}

/// Sets the buddy and, with `UDS_ALIGNLEFT`/`RIGHT`, moves beside it
/// and narrows it.
fn set_buddy(h: u64, buddy: u64) -> u64 {
    let Some(u) = updown(h) else { return 0 };
    let old = core::mem::replace(&mut u.buddy, buddy);
    if old != 0 && old != buddy {
        subclass::remove(old, buddy_proc_thunk(), BUDDY_SUBCLASS);
    }
    if buddy == 0 || !user::is_window(buddy) {
        return old;
    }
    let st = controls::style(h);
    if st & (UDS_ALIGNLEFT | UDS_ALIGNRIGHT) != 0 {
        let b = super::rect_of(buddy);
        let mine = super::rect_of(h);
        let w = if mine.w > 0 { mine.w } else { crate::scroll::SIZE };
        if st & UDS_ALIGNRIGHT != 0 {
            user::set_rect(buddy, None, Some((b.w - w, b.h)));
            user::set_rect(h, Some((b.x + b.w - w, b.y)), Some((w, b.h)));
        } else {
            user::set_rect(buddy, Some((b.x + w, b.y)), Some((b.w - w, b.h)));
            user::set_rect(h, Some((b.x, b.y)), Some((w, b.h)));
        }
    }
    if st & UDS_ARROWKEYS != 0 {
        subclass::set(buddy, buddy_proc_thunk(), BUDDY_SUBCLASS, h);
    }
    old
}

fn buddy_proc_thunk() -> u64 {
    crate::threads::thunk(buddy_proc as *const () as u64).unwrap_or(0)
}

/// The buddy's subclass: the up and down arrow keys step the control.
extern "win64" fn buddy_proc(h: u64, msg: u32, wparam: u64, lparam: u64, _id: u64, ud: u64) -> i64 {
    if msg == wm::KEYDOWN && matches!(wparam as u32, vk::UP | vk::DOWN) && user::is_window(ud) {
        step(ud, if wparam as u32 == vk::UP { 1 } else { -1 });
        return 0;
    }
    if msg == wm::KEYUP && matches!(wparam as u32, vk::UP | vk::DOWN) && user::is_window(ud) {
        report(ud, SB_ENDSCROLL);
        return 0;
    }
    subclass::def(h, msg, wparam, lparam)
}

fn arrow_at(h: u64, x: i32, y: i32) -> i32 {
    let r = client(h);
    if controls::style(h) & UDS_HORZ != 0 {
        if x >= r.w / 2 { 1 } else { -1 }
    } else if y < r.h / 2 {
        1
    } else {
        -1
    }
}

fn paint_updown(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let horz = controls::style(h) & UDS_HORZ != 0;
    let held = updown(h).and_then(|u| u.held).map(|x| x.0);
    let enabled = controls::style(h) & ws::DISABLED == 0;
    let halves = if horz {
        [
            (Rect::new(r.x, r.y, r.w / 2, r.h), -1),
            (Rect::new(r.x + r.w / 2, r.y, r.w - r.w / 2, r.h), 1),
        ]
    } else {
        [
            (Rect::new(r.x, r.y, r.w, r.h / 2), 1),
            (Rect::new(r.x, r.y + r.h / 2, r.w, r.h - r.h / 2), -1),
        ]
    };
    for (part, dir) in halves {
        fill(dc, part, if held == Some(dir) { PRESSED } else { FACE });
        frame(dc, part, BORDER);
        let (cx, cy) = (part.x + part.w / 2, part.y + part.h / 2);
        let colour = if enabled { TEXT } else { GRAY_TEXT };
        for k in 0..3 {
            let span = 1 + 2 * k;
            let rect = match (horz, dir) {
                (false, 1) => Rect::new(cx - k, cy - 1 + k, span, 1),
                (false, _) => Rect::new(cx - k, cy + 1 - k, span, 1),
                (true, 1) => Rect::new(cx + 1 - k, cy - k, 1, span),
                (true, _) => Rect::new(cx - 1 + k, cy - k, 1, span),
            };
            fill(dc, rect, colour);
        }
    }
    gdi::delete(dc);
}

pub extern "win64" fn updown_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            UPDOWNS.get().insert(
                h,
                UpDown {
                    lower: 100,
                    upper: 0,
                    pos: 0,
                    buddy: 0,
                    base: 10,
                    accel: Vec::new(),
                    held: None,
                },
            );
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::CREATE => {
            if controls::style(h) & UDS_AUTOBUDDY != 0 {
                let parent = super::parent_of(h);
                let siblings = user::children(parent);
                let before = siblings.iter().position(|&s| s == h).and_then(|i| i.checked_sub(1));
                if let Some(b) = before.map(|i| siblings[i]) {
                    set_buddy(h, b);
                }
            }
            0
        }
        wm::NCDESTROY => {
            let buddy = updown(h).map_or(0, |u| u.buddy);
            if buddy != 0 {
                subclass::remove(buddy, buddy_proc_thunk(), BUDDY_SUBCLASS);
            }
            UPDOWNS.get().remove(&h);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::PAINT => {
            paint_updown(h);
            0
        }
        wm::ERASEBKGND => 1,
        wm::LBUTTONDOWN | wm::LBUTTONDBLCLK => {
            let dir = arrow_at(h, lo(lparam), hi(lparam));
            if let Some(u) = updown(h) {
                u.held = Some((dir, user::now()));
            }
            user::set_capture(h);
            step(h, dir);
            user::set_timer(h, REPEAT_TIMER, 500, 0);
            user::invalidate(h, None, false);
            0
        }
        wm::TIMER if wparam == REPEAT_TIMER => {
            if let Some((dir, _)) = updown(h).and_then(|u| u.held) {
                user::set_timer(h, REPEAT_TIMER, 100, 0);
                step(h, dir);
            } else {
                user::kill_timer(h, REPEAT_TIMER);
            }
            0
        }
        wm::LBUTTONUP | wm::CAPTURECHANGED => {
            user::kill_timer(h, REPEAT_TIMER);
            let held = updown(h).and_then(|u| u.held.take()).is_some();
            if user::capture() == h {
                user::set_capture(0);
            }
            if held {
                user::invalidate(h, None, false);
                report(h, SB_ENDSCROLL);
            }
            0
        }
        UDM_SETRANGE => {
            if let Some(u) = updown(h) {
                (u.upper, u.lower) =
                    (lparam as u16 as i16 as i32, (lparam >> 16) as u16 as i16 as i32);
            }
            0
        }
        UDM_SETRANGE32 => {
            if let Some(u) = updown(h) {
                (u.lower, u.upper) = (wparam as i32, lparam as i32);
            }
            0
        }
        UDM_GETRANGE => updown(h).map_or(0, |u| user::make_lparam(u.upper, u.lower) as i64),
        UDM_GETRANGE32 => {
            let Some(u) = updown(h) else { return 0 };
            if wparam != 0 {
                // SAFETY: the program passes an int.
                unsafe { *(wparam as *mut i32) = u.lower };
            }
            if lparam != 0 {
                // SAFETY: the program passes an int.
                unsafe { *(lparam as *mut i32) = u.upper };
            }
            0
        }
        UDM_SETPOS | UDM_SETPOS32 => {
            let v = if msg == UDM_SETPOS { lparam as u16 as i16 as i32 } else { lparam as i32 };
            let (old, _) = current(h);
            let Some(u) = updown(h) else { return 0 };
            u.pos = clamp_pos(u, v);
            set_buddy_text(h);
            if msg == UDM_SETPOS { old as u16 as i64 } else { old as i64 }
        }
        UDM_GETPOS => {
            let (v, ok) = current(h);
            (v as u16 as i64) | if ok { 0 } else { 1 << 16 }
        }
        UDM_GETPOS32 => {
            let (v, ok) = current(h);
            if lparam != 0 {
                // SAFETY: the program passes a BOOL.
                unsafe { *(lparam as *mut i32) = !ok as i32 };
            }
            v as i64
        }
        UDM_SETBUDDY => set_buddy(h, wparam) as i64,
        UDM_GETBUDDY => updown(h).map_or(0, |u| u.buddy as i64),
        UDM_SETACCEL => {
            let Some(u) = updown(h) else { return 0 };
            let n = (wparam as usize).min(64);
            if lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes `n` UDACCELs (two UINTs each).
            let a = unsafe { core::slice::from_raw_parts(lparam as *const [u32; 2], n) };
            u.accel = a.iter().map(|x| (x[0], x[1])).collect();
            1
        }
        UDM_GETACCEL => {
            let Some(u) = updown(h) else { return 0 };
            let n = (wparam as usize).min(u.accel.len());
            if lparam != 0 {
                // SAFETY: the program passes room for `wparam` UDACCELs.
                let out = unsafe { core::slice::from_raw_parts_mut(lparam as *mut [u32; 2], n) };
                for (o, a) in out.iter_mut().zip(&u.accel) {
                    *o = [a.0, a.1];
                }
            }
            u.accel.len() as i64
        }
        UDM_SETBASE => {
            let Some(u) = updown(h) else { return 0 };
            if wparam != 10 && wparam != 16 {
                return 0;
            }
            let old = core::mem::replace(&mut u.base, wparam as u32);
            set_buddy_text(h);
            old as i64
        }
        UDM_GETBASE => updown(h).map_or(10, |u| u.base as i64),
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}
