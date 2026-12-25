//! Scroll bars, from Microsoft's public documentation of scroll bars and
//! `SCROLLINFO`: the standard bars of a window with `WS_VSCROLL` or
//! `WS_HSCROLL` (in its non-client area, at the right and bottom of the
//! client area) and the SCROLLBAR control.
//!
//! A bar holds a range, a page and a position; the program moves the
//! position when it gets `WM_VSCROLL`/`WM_HSCROLL`. winrun draws the bars
//! and turns clicks on them into those messages: the arrows scroll a line,
//! the track a page, and dragging the thumb sends `SB_THUMBTRACK` then
//! `SB_THUMBPOSITION`.

use crate::gdi::{self, Target};
use crate::user::{self, wm};
use foddi_gfx::Rect;

pub const SB_HORZ: u32 = 0;
pub const SB_VERT: u32 = 1;
pub const SB_CTL: u32 = 2;
pub const SB_BOTH: u32 = 3;

pub const SB_LINEUP: u32 = 0;
pub const SB_LINEDOWN: u32 = 1;
pub const SB_PAGEUP: u32 = 2;
pub const SB_PAGEDOWN: u32 = 3;
pub const SB_THUMBPOSITION: u32 = 4;
pub const SB_THUMBTRACK: u32 = 5;
pub const SB_TOP: u32 = 6;
pub const SB_BOTTOM: u32 = 7;
pub const SB_ENDSCROLL: u32 = 8;

pub const SIF_RANGE: u32 = 0x1;
pub const SIF_PAGE: u32 = 0x2;
pub const SIF_POS: u32 = 0x4;
pub const SIF_DISABLENOSCROLL: u32 = 0x8;
pub const SIF_TRACKPOS: u32 = 0x10;

pub const WS_HSCROLL: u32 = 0x0010_0000;
pub const WS_VSCROLL: u32 = 0x0020_0000;
/// SCROLLBAR control style: a vertical bar.
const SBS_VERT: u32 = 0x1;

/// Width of a vertical bar, height of a horizontal one.
pub const SIZE: i32 = 17;
const MIN_THUMB: i32 = 12;

const TRACK: u32 = 0xf0f0f0;
const ARROW_BG: u32 = 0xf0f0f0;
const THUMB: u32 = 0xc2c2c2;
const THUMB_HOT: u32 = 0xa6a6a6;
const ARROW: u32 = 0x606060;
const ARROW_OFF: u32 = 0xbfbfbf;

/// One scroll bar's state.
#[derive(Clone, Copy)]
pub struct Bar {
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub pos: i32,
    /// The position while the thumb is dragged.
    pub track: i32,
}

impl Default for Bar {
    fn default() -> Self {
        Bar { min: 0, max: 100, page: 0, pos: 0, track: 0 }
    }
}

impl Bar {
    /// The highest position: with a page, the last page fits.
    pub fn top(&self) -> i32 {
        if self.page > 0 { (self.max - self.page as i32 + 1).max(self.min) } else { self.max }
    }

    /// Whether there is anything to scroll.
    pub fn active(&self) -> bool {
        self.max > self.min
            && (self.page == 0 || (self.page as i64) <= (self.max - self.min) as i64)
    }
}

/// Which part of a bar a point is on.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Part {
    LineUp,
    PageUp,
    Thumb,
    PageDown,
    LineDown,
}

/// A thumb being dragged: window, bar, the pointer's offset into the
/// thumb, and the bar's rectangle (window pixels) at the start.
struct Drag {
    hwnd: u64,
    bar: u32,
    offset: i32,
    rect: Rect,
}

struct State {
    drag: Option<Drag>,
}

struct Global(core::cell::UnsafeCell<State>);

// SAFETY: only touched while holding the winrun lock.
unsafe impl Sync for Global {}

static STATE: Global = Global(core::cell::UnsafeCell::new(State { drag: None }));

fn state() -> &'static mut State {
    // SAFETY: see `Global`; no caller keeps the reference across a call
    // into the program.
    unsafe { &mut *STATE.0.get() }
}

fn index(bar: u32) -> usize {
    match bar {
        SB_HORZ => 0,
        SB_VERT => 1,
        _ => 2,
    }
}

pub fn get(h: u64, bar: u32) -> Option<Bar> {
    user::window(h).map(|w| w.scroll[index(bar)])
}

/// Whether window `h` shows standard bar `bar`.
pub fn shown(h: u64, bar: u32) -> bool {
    let bit = if bar == SB_VERT { WS_VSCROLL } else { WS_HSCROLL };
    user::window(h).is_some_and(|w| w.style & bit != 0)
}

/// `ShowScrollBar` for one standard bar: the client area changes size.
pub fn show(h: u64, bar: u32, on: bool) {
    let Some(w) = user::window(h) else { return };
    let bit = if bar == SB_VERT { WS_VSCROLL } else { WS_HSCROLL };
    if (w.style & bit != 0) == on {
        return;
    }
    let old = w.client_size();
    w.style ^= bit;
    let (new, unicode) = (w.client_size(), w.unicode);
    if new != old {
        user::send(h, wm::SIZE, 0, user::make_lparam(new.0, new.1), unicode);
    }
    user::invalidate_frame(h);
}

/// The values `set` applies, as in `SCROLLINFO`.
#[derive(Clone, Copy, Default)]
pub struct Values {
    pub min: i32,
    pub max: i32,
    pub page: u32,
    pub pos: i32,
}

/// `SetScrollInfo`: applies the parts `mask` names, keeps the position in
/// range, shows or hides a standard bar as needed. Returns the position.
pub fn set(h: u64, bar: u32, mask: u32, v: Values, redraw: bool) -> i32 {
    let Values { min, max, page, pos } = v;
    let Some(w) = user::window(h) else { return 0 };
    let b = &mut w.scroll[index(bar)];
    if mask & SIF_RANGE != 0 {
        b.min = min;
        b.max = max;
    }
    if mask & SIF_PAGE != 0 {
        b.page = page.min((b.max - b.min).max(0) as u32 + 1);
    }
    if mask & SIF_POS != 0 {
        b.pos = pos;
    }
    b.pos = b.pos.clamp(b.min, b.top().max(b.min));
    let (now, active) = (b.pos, b.active());
    if bar == SB_CTL {
        if redraw {
            user::invalidate(h, None, true);
        }
        return now;
    }
    if mask & (SIF_RANGE | SIF_PAGE) != 0 && mask & SIF_DISABLENOSCROLL == 0 {
        show(h, bar, active);
    } else if mask & SIF_DISABLENOSCROLL != 0 && !shown(h, bar) {
        show(h, bar, true);
    }
    if redraw && shown(h, bar) {
        user::invalidate_frame(h);
    }
    now
}

// ---- Geometry ------------------------------------------------------------------

/// The standard bars' rectangles in window pixels (for a top-level
/// window, its pixels below the title bar): vertical, horizontal.
pub fn rects(h: u64) -> (Option<Rect>, Option<Rect>) {
    let Some(w) = user::window(h) else { return (None, None) };
    // A window that drew its own frame (`WM_NCCALCSIZE`) has no bars.
    if w.frame.is_some() {
        return (None, None);
    }
    let (bl, bt, br, bb) = if w.parent == 0 { (0, w.menu_height(), 0, 0) } else { w.border() };
    let (ww, wh) = if w.parent == 0 { w.buffer_size() } else { (w.rect.w, w.rect.h) };
    let v = w.style & WS_VSCROLL != 0;
    let hz = w.style & WS_HSCROLL != 0;
    let inner = Rect::new(bl, bt, ww - bl - br, wh - bt - bb);
    let vr = v.then(|| {
        Rect::new(inner.right() - SIZE, inner.y, SIZE, inner.h - if hz { SIZE } else { 0 })
    });
    let hr = hz.then(|| {
        Rect::new(inner.x, inner.bottom() - SIZE, inner.w - if v { SIZE } else { 0 }, SIZE)
    });
    (vr, hr)
}

/// Where the client area starts in the pixels `rects` uses.
fn origin(h: u64) -> Option<(i32, i32)> {
    let w = user::window(h)?;
    if w.parent == 0 {
        return Some((0, w.menu_height()));
    }
    let (l, t, _, _) = w.border();
    Some((l, t))
}

/// Thumb start (from the bar's start, past the first arrow) and length.
fn thumb(b: &Bar, len: i32) -> Option<(i32, i32)> {
    let track = len - 2 * SIZE;
    if !b.active() || track < MIN_THUMB {
        return None;
    }
    let range = (b.max - b.min + 1) as i64;
    let size = if b.page == 0 {
        SIZE.min(track)
    } else {
        ((track as i64 * b.page as i64 / range) as i32).clamp(MIN_THUMB, track)
    };
    let span = (b.top() - b.min) as i64;
    let at =
        if span <= 0 { 0 } else { ((track - size) as i64 * (b.pos - b.min) as i64 / span) as i32 };
    Some((SIZE + at, size))
}

/// The part of a bar of rectangle `r` at point (x, y) (same pixels).
fn part_at(b: &Bar, r: Rect, vertical: bool, x: i32, y: i32) -> Part {
    let (along, len) = if vertical { (y - r.y, r.h) } else { (x - r.x, r.w) };
    if along < SIZE {
        return Part::LineUp;
    }
    if along >= len - SIZE {
        return Part::LineDown;
    }
    match thumb(b, len) {
        Some((s, _)) if along < s => Part::PageUp,
        Some((s, n)) if along < s + n => Part::Thumb,
        _ => Part::PageDown,
    }
}

// ---- Drawing -------------------------------------------------------------------

fn draw_bar(dc: u64, r: Rect, b: &Bar, vertical: bool) {
    let Some(d) = gdi::dc(dc) else { return };
    d.fill_rect(r.x, r.y, r.right(), r.bottom(), TRACK);
    let active = b.active();
    let ink = if active { ARROW } else { ARROW_OFF };
    let len = if vertical { r.h } else { r.w };
    // The arrow buttons: small triangles.
    let (a1, a2) = if vertical {
        (Rect::new(r.x, r.y, r.w, SIZE), Rect::new(r.x, r.bottom() - SIZE, r.w, SIZE))
    } else {
        (Rect::new(r.x, r.y, SIZE, r.h), Rect::new(r.right() - SIZE, r.y, SIZE, r.h))
    };
    for (i, a) in [a1, a2].into_iter().enumerate() {
        d.fill_rect(a.x, a.y, a.right(), a.bottom(), ARROW_BG);
        let (cx, cy) = (a.x + a.w / 2, a.y + a.h / 2);
        for k in 0..4 {
            let k2 = if i == 0 { k } else { 3 - k };
            if vertical {
                let y = cy - 2 + k;
                d.fill_rect(cx - k2, y, cx + k2 + 1, y + 1, ink);
            } else {
                let x = cx - 2 + k;
                d.fill_rect(x, cy - k2, x + 1, cy + k2 + 1, ink);
            }
        }
    }
    if let Some((s, n)) = thumb(b, len) {
        let dragging = state().drag.is_some();
        let colour = if dragging { THUMB_HOT } else { THUMB };
        if vertical {
            d.fill_rect(r.x + 4, r.y + s + 1, r.right() - 4, r.y + s + n - 1, colour);
        } else {
            d.fill_rect(r.x + s + 1, r.y + 4, r.x + s + n - 1, r.bottom() - 4, colour);
        }
    }
}

/// Draws the standard bars of `h` (part of its non-client area).
pub fn paint(h: u64) {
    let (v, hz) = rects(h);
    if v.is_none() && hz.is_none() {
        return;
    }
    let dc = gdi::new_dc(Target::Window { hwnd: h, whole: true });
    if let Some(w) = user::window(h) {
        let (vb, hb) = (w.scroll[1], w.scroll[0]);
        if let Some(r) = v {
            draw_bar(dc, r, &vb, true);
        }
        if let Some(r) = hz {
            draw_bar(dc, r, &hb, false);
        }
        if let (Some(a), Some(b)) = (v, hz) {
            // The corner between the two bars.
            fill_corner(dc, Rect::new(a.x, b.y, SIZE, SIZE));
        }
    }
    gdi::delete(dc);
}

fn fill_corner(dc: u64, r: Rect) {
    if let Some(d) = gdi::dc(dc) {
        d.fill_rect(r.x, r.y, r.right(), r.bottom(), TRACK);
    }
}

// ---- Input ---------------------------------------------------------------------

/// The message a part sends, with the new position for the thumb.
fn code(p: Part) -> u32 {
    match p {
        Part::LineUp => SB_LINEUP,
        Part::LineDown => SB_LINEDOWN,
        Part::PageUp => SB_PAGEUP,
        Part::PageDown => SB_PAGEDOWN,
        Part::Thumb => SB_THUMBTRACK,
    }
}

/// A standard bar of `h` under client point (x, y), if any: the bar, its
/// rectangle and the point, both in window pixels.
fn standard_hit(h: u64, x: i32, y: i32) -> Option<(u32, Rect, i32, i32)> {
    let (l, t) = origin(h)?;
    let (wx, wy) = (x + l, y + t);
    let (v, hz) = rects(h);
    if let Some(r) = v
        && r.contains(wx, wy)
    {
        return Some((SB_VERT, r, wx, wy));
    }
    if let Some(r) = hz
        && r.contains(wx, wy)
    {
        return Some((SB_HORZ, r, wx, wy));
    }
    None
}

/// A button press at client point (x, y) of `h`: on a standard bar, the
/// message to send (`WM_VSCROLL`/`WM_HSCROLL`, wparam). Starts a thumb
/// drag.
pub fn press(h: u64, x: i32, y: i32) -> Option<(u32, u64)> {
    let (bar, r, wx, wy) = standard_hit(h, x, y)?;
    let b = get(h, bar)?;
    let vertical = bar == SB_VERT;
    let msg = if vertical { wm::VSCROLL } else { wm::HSCROLL };
    let p = part_at(&b, r, vertical, wx, wy);
    if !b.active() {
        // A disabled bar takes the click and does nothing.
        return Some((0, 0));
    }
    if p == Part::Thumb {
        let len = if vertical { r.h } else { r.w };
        let (s, _) = thumb(&b, len)?;
        let along = if vertical { wy - r.y } else { wx - r.x };
        state().drag = Some(Drag { hwnd: h, bar, offset: along - s, rect: r });
        if let Some(w) = user::window(h) {
            w.scroll[index(bar)].track = b.pos;
        }
        user::invalidate_frame(h);
        return Some((msg, SB_THUMBTRACK as u64 | (b.pos as u16 as u64) << 16));
    }
    Some((msg, code(p) as u64))
}

/// The window whose standard bar's thumb is being dragged.
pub fn dragging() -> Option<u64> {
    state().drag.as_ref().filter(|d| d.bar != SB_CTL).map(|d| d.hwnd)
}

/// The position for the pointer at window-pixel `along` the bar.
fn position_at(b: &Bar, len: i32, along: i32) -> i32 {
    let Some((_, size)) = thumb(b, len) else { return b.pos };
    let track = len - 2 * SIZE - size;
    let at = (along - SIZE).clamp(0, track.max(0));
    let span = (b.top() - b.min) as i64;
    if track <= 0 {
        return b.min;
    }
    b.min + (span * at as i64 / track as i64) as i32
}

/// The pointer moved to client point (x, y) of the dragging window: the
/// message to send, if the position changed.
pub fn drag_to(x: i32, y: i32) -> Option<(u64, u32, u64)> {
    let d = state().drag.as_ref()?;
    let (h, bar, offset, r) = (d.hwnd, d.bar, d.offset, d.rect);
    let (l, t) = origin(h)?;
    let w = user::window(h)?;
    let b = w.scroll[index(bar)];
    let vertical = bar == SB_VERT;
    let len = if vertical { r.h } else { r.w };
    let along = if vertical { y + t - r.y } else { x + l - r.x } - offset;
    let pos = position_at(&b, len, along);
    if pos == b.track {
        return None;
    }
    w.scroll[index(bar)].track = pos;
    let msg = if vertical { wm::VSCROLL } else { wm::HSCROLL };
    Some((h, msg, SB_THUMBTRACK as u64 | (pos as u16 as u64) << 16))
}

/// The button was released: the messages that end a drag.
pub fn release() -> Option<(u64, u32, u64)> {
    let d = state().drag.take()?;
    let b = get(d.hwnd, d.bar)?;
    let msg = if d.bar == SB_VERT { wm::VSCROLL } else { wm::HSCROLL };
    user::invalidate_frame(d.hwnd);
    Some((d.hwnd, msg, SB_THUMBPOSITION as u64 | (b.track as u16 as u64) << 16))
}

// ---- The SCROLLBAR control -------------------------------------------------------

const SBM_SETPOS: u32 = 0x00e0;
const SBM_GETPOS: u32 = 0x00e1;
const SBM_SETRANGE: u32 = 0x00e2;
const SBM_GETRANGE: u32 = 0x00e3;
const SBM_SETRANGEREDRAW: u32 = 0x00e6;
const SBM_SETSCROLLINFO: u32 = 0x00e9;
const SBM_GETSCROLLINFO: u32 = 0x00ea;

/// `SCROLLINFO` of the program into a bar (`SetScrollInfo`).
pub fn set_info(h: u64, bar: u32, si: u64, redraw: bool) -> i32 {
    // SAFETY: the program's SCROLLINFO (7 DWORDs).
    let rd = |off: u64| unsafe { ((si + off) as *const u32).read_unaligned() };
    set(
        h,
        bar,
        rd(4),
        Values { min: rd(8) as i32, max: rd(12) as i32, page: rd(16), pos: rd(20) as i32 },
        redraw,
    )
}

/// A bar into the program's `SCROLLINFO` (`GetScrollInfo`).
pub fn get_info(h: u64, bar: u32, si: u64) -> bool {
    let Some(b) = get(h, bar) else { return false };
    // SAFETY: the program's SCROLLINFO (7 DWORDs).
    let rd = |off: u64| unsafe { ((si + off) as *const u32).read_unaligned() };
    // SAFETY: as above.
    let wr = |off: u64, v: u32| unsafe { ((si + off) as *mut u32).write_unaligned(v) };
    let mask = rd(4);
    if mask & SIF_RANGE != 0 {
        wr(8, b.min as u32);
        wr(12, b.max as u32);
    }
    if mask & SIF_PAGE != 0 {
        wr(16, b.page);
    }
    if mask & SIF_POS != 0 {
        wr(20, b.pos as u32);
    }
    if mask & SIF_TRACKPOS != 0 {
        let dragging = state().drag.as_ref().is_some_and(|d| d.hwnd == h && d.bar == bar);
        wr(24, if dragging { b.track } else { b.pos } as u32);
    }
    true
}

/// Sends a scroll message from control `h` to its parent.
fn notify(h: u64, msg: u32, wparam: u64) {
    let Some(w) = user::window(h) else { return };
    let parent = w.parent;
    if parent != 0 {
        let u = user::window(parent).is_some_and(|p| p.unicode);
        user::send(parent, msg, wparam, h, u);
    }
}

pub extern "win64" fn scrollbar_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    let vertical = user::window(h).is_some_and(|w| w.style & SBS_VERT != 0);
    let smsg = if vertical { wm::VSCROLL } else { wm::HSCROLL };
    let lo = |v: u64| v as u16 as i16 as i32;
    let hi = |v: u64| (v >> 16) as u16 as i16 as i32;
    match msg {
        wm::PAINT => {
            let r = user::window(h).map_or(Rect::default(), |w| w.client());
            if let Some(w) = user::window(h) {
                (w.update, w.erase) = (None, false);
            }
            let b = get(h, SB_CTL).unwrap_or_default();
            let dc = gdi::new_dc(Target::Window { hwnd: h, whole: false });
            draw_bar(dc, r, &b, vertical);
            gdi::delete(dc);
            0
        }
        wm::LBUTTONDOWN => {
            let r = user::window(h).map_or(Rect::default(), |w| w.client());
            let b = get(h, SB_CTL).unwrap_or_default();
            if !b.active() {
                return 0;
            }
            let (x, y) = (lo(lparam), hi(lparam));
            let p = part_at(&b, r, vertical, x, y);
            if p == Part::Thumb {
                let len = if vertical { r.h } else { r.w };
                let Some((s, _)) = thumb(&b, len) else { return 0 };
                let along = if vertical { y } else { x };
                state().drag = Some(Drag { hwnd: h, bar: SB_CTL, offset: along - s, rect: r });
                if let Some(w) = user::window(h) {
                    w.scroll[2].track = b.pos;
                }
                user::set_capture(h);
                notify(h, smsg, SB_THUMBTRACK as u64 | (b.pos as u16 as u64) << 16);
            } else {
                notify(h, smsg, code(p) as u64);
                notify(h, smsg, SB_ENDSCROLL as u64);
            }
            0
        }
        wm::MOUSEMOVE => {
            let Some(d) = state().drag.as_ref().filter(|d| d.hwnd == h) else { return 0 };
            let (offset, r) = (d.offset, d.rect);
            let b = get(h, SB_CTL).unwrap_or_default();
            let len = if vertical { r.h } else { r.w };
            let along = if vertical { hi(lparam) } else { lo(lparam) } - offset;
            let pos = position_at(&b, len, along);
            if pos != b.track {
                if let Some(w) = user::window(h) {
                    w.scroll[2].track = pos;
                }
                notify(h, smsg, SB_THUMBTRACK as u64 | (pos as u16 as u64) << 16);
            }
            0
        }
        wm::LBUTTONUP => {
            if state().drag.as_ref().is_some_and(|d| d.hwnd == h) {
                state().drag = None;
                user::set_capture(0);
                let b = get(h, SB_CTL).unwrap_or_default();
                notify(h, smsg, SB_THUMBPOSITION as u64 | (b.track as u16 as u64) << 16);
                notify(h, smsg, SB_ENDSCROLL as u64);
                user::invalidate(h, None, true);
            }
            0
        }
        SBM_SETPOS => {
            set(h, SB_CTL, SIF_POS, Values { pos: wparam as i32, ..Values::default() }, lparam != 0)
                as i64
        }
        SBM_GETPOS => get(h, SB_CTL).map_or(0, |b| b.pos) as i64,
        SBM_SETRANGE | SBM_SETRANGEREDRAW => set(
            h,
            SB_CTL,
            SIF_RANGE,
            Values { min: wparam as i32, max: lparam as i32, ..Values::default() },
            msg == SBM_SETRANGEREDRAW,
        ) as i64,
        SBM_GETRANGE => {
            let b = get(h, SB_CTL).unwrap_or_default();
            // SAFETY: the program's two INTs.
            unsafe {
                if wparam != 0 {
                    (wparam as *mut i32).write_unaligned(b.min);
                }
                if lparam != 0 {
                    (lparam as *mut i32).write_unaligned(b.max);
                }
            }
            0
        }
        SBM_SETSCROLLINFO => set_info(h, SB_CTL, lparam, wparam != 0) as i64,
        SBM_GETSCROLLINFO => get_info(h, SB_CTL, lparam) as i64,
        _ => crate::api::user32::def_window_proc(h, msg, wparam, lparam, true),
    }
}
