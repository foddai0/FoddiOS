//! The status bar (`msctls_statusbar32`): a bar along the bottom of its
//! parent, split into parts that each show a text, or one "simple"
//! text across the whole bar. Text with tabs is laid out left, centred
//! and right. The parent passes its `WM_SIZE` on so the bar follows
//! its width.

use super::{CLR_DEFAULT, Global, draw_tabbed};
use crate::api::user32::def_window_proc;
use crate::controls::{self, BORDER, FACE, GRAY_TEXT, TEXT, begin_paint, client, fill};
use crate::gdi;
use crate::user::{self, wm};
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_gfx::Rect;

const SB_SETTEXTA: u32 = 0x0401;
const SB_GETTEXTA: u32 = 0x0402;
const SB_GETTEXTLENGTHA: u32 = 0x0403;
const SB_SETPARTS: u32 = 0x0404;
const SB_GETPARTS: u32 = 0x0406;
const SB_GETBORDERS: u32 = 0x0407;
const SB_SETMINHEIGHT: u32 = 0x0408;
const SB_SIMPLE: u32 = 0x0409;
const SB_GETRECT: u32 = 0x040a;
const SB_SETTEXTW: u32 = 0x040b;
const SB_GETTEXTLENGTHW: u32 = 0x040c;
const SB_GETTEXTW: u32 = 0x040d;
const SB_ISSIMPLE: u32 = 0x040e;
const SB_SETICON: u32 = 0x040f;
const SB_SETTIPTEXTA: u32 = 0x0410;
const SB_SETTIPTEXTW: u32 = 0x0411;
const SB_GETTIPTEXTA: u32 = 0x0412;
const SB_GETTIPTEXTW: u32 = 0x0413;
const SB_GETICON: u32 = 0x0414;

const SBT_NOBORDERS: u32 = 0x0100;
const SBT_OWNERDRAW: u32 = 0x1000;
const SB_SIMPLEID: usize = 0xff;

const SBARS_SIZEGRIP: u32 = 0x0100;
const GRIP: i32 = 14;

#[derive(Clone, Default)]
struct Part {
    text: String,
    /// The `SBT_*` drawing flags.
    kind: u32,
    /// The value of an owner-drawn part.
    data: u64,
    icon: u64,
}

struct Status {
    /// Right edges, -1 for "to the end".
    edges: Vec<i32>,
    parts: Vec<Part>,
    simple: bool,
    simple_part: Part,
    min_height: i32,
    back: u32,
    aligning: bool,
}

static STATE: Global<BTreeMap<u64, Status>> = Global::new(BTreeMap::new());

fn status(h: u64) -> Option<&'static mut Status> {
    STATE.get().get_mut(&h)
}

/// The bar's height for its font.
fn height(h: u64) -> i32 {
    let lh = super::font_line_height(super::font_of(h));
    let min = status(h).map_or(0, |s| s.min_height);
    (lh + 8).max(min)
}

fn realign(h: u64) {
    let Some(s) = status(h) else { return };
    if s.aligning {
        return;
    }
    s.aligning = true;
    super::align(h, height(h), true);
    if let Some(s) = status(h) {
        s.aligning = false;
    }
    user::invalidate(h, None, true);
}

/// Rectangle of part `i` in the bar's client area.
fn part_rect(h: u64, i: usize) -> Option<Rect> {
    let s = status(h)?;
    let r = client(h);
    let grip = if controls::style(h) & SBARS_SIZEGRIP != 0 { GRIP } else { 0 };
    if s.simple {
        return (i == 0 || i == SB_SIMPLEID).then_some(Rect::new(0, 2, r.w - grip, r.h - 2));
    }
    let right = |k: usize| match s.edges.get(k) {
        Some(&-1) | None => r.w - grip,
        Some(&e) => e.min(r.w - grip),
    };
    if i >= s.edges.len() {
        return None;
    }
    let left = if i == 0 { 0 } else { right(i - 1) };
    Some(Rect::new(left, 2, (right(i) - left).max(0), r.h - 2))
}

fn part(h: u64, i: usize) -> Option<&'static mut Part> {
    let s = status(h)?;
    if i == SB_SIMPLEID {
        return Some(&mut s.simple_part);
    }
    s.parts.get_mut(i)
}

fn paint(h: u64) {
    let dc = begin_paint(h);
    let r = client(h);
    let back = status(h).map_or(FACE, |s| s.back);
    fill(dc, r, back);
    fill(dc, Rect::new(0, 0, r.w, 1), BORDER);
    let enabled = controls::style(h) & crate::user::ws::DISABLED == 0;
    let colour = if enabled { TEXT } else { GRAY_TEXT };
    let (simple, n) = status(h).map_or((false, 0), |s| (s.simple, s.edges.len()));
    let parts: Vec<(Rect, Part)> = if simple {
        let p = status(h).map(|s| s.simple_part.clone()).unwrap_or_default();
        part_rect(h, SB_SIMPLEID).map(|r| (r, p)).into_iter().collect()
    } else {
        (0..n).filter_map(|i| Some((part_rect(h, i)?, status(h)?.parts.get(i)?.clone()))).collect()
    };
    let last = parts.len().saturating_sub(1);
    for (k, (pr, p)) in parts.iter().enumerate() {
        if p.kind & SBT_NOBORDERS == 0 && k != last && !simple {
            fill(dc, Rect::new(pr.right() - 1, pr.y + 2, 1, pr.h - 4), BORDER);
        }
        if p.kind & SBT_OWNERDRAW == 0 {
            let inner = Rect::new(pr.x + 4, pr.y, pr.w - 8, pr.h);
            draw_tabbed(dc, inner, &p.text, colour);
        }
    }
    if controls::style(h) & SBARS_SIZEGRIP != 0 {
        // The size grip: dots in a triangle in the corner.
        for row in 0..3 {
            for col in 0..=row {
                let x = r.w - 4 - col * 4;
                let y = r.h - 4 - (2 - row) * 4;
                fill(dc, Rect::new(x - 2, y - 2, 2, 2), 0x999999);
            }
        }
    }
    gdi::delete(dc);
}

fn set_text(h: u64, wparam: u64, lparam: u64, unicode: bool) -> i64 {
    let i = (wparam & 0xff) as usize;
    let kind = (wparam & 0xff00) as u32;
    let Some(p) = part(h, i) else { return 0 };
    p.kind = kind;
    if kind & SBT_OWNERDRAW != 0 {
        p.data = lparam;
        p.text.clear();
    } else {
        p.text = user::read_text(lparam, unicode);
    }
    if i == 0
        && let Some(w) = user::window(h)
    {
        w.text = status(h).and_then(|s| s.parts.first()).map_or(String::new(), |p| p.text.clone());
    }
    user::invalidate(h, None, true);
    1
}

fn get_text(h: u64, wparam: u64, buf: u64, unicode: bool, length_only: bool) -> i64 {
    let Some(p) = part(h, (wparam & 0xff) as usize) else { return 0 };
    if p.kind & SBT_OWNERDRAW != 0 {
        return p.data as i64;
    }
    let (text, kind) = (p.text.clone(), p.kind);
    let len = user::text_len(&text, unicode);
    if !length_only && buf != 0 {
        user::write_text(&text, buf, len + 1, unicode);
    }
    ((len as u64 & 0xffff) | (kind as u64) << 16) as i64
}

pub extern "win64" fn status_proc(h: u64, msg: u32, wparam: u64, lparam: u64) -> i64 {
    if let Some(r) = super::common_message(msg, wparam) {
        return r;
    }
    match msg {
        wm::NCCREATE => {
            STATE.get().insert(
                h,
                Status {
                    edges: alloc::vec![-1],
                    parts: alloc::vec![Part::default()],
                    simple: false,
                    simple_part: Part::default(),
                    min_height: 0,
                    back: FACE,
                    aligning: false,
                },
            );
            let r = def_window_proc(h, msg, wparam, lparam, true);
            let text = controls::text(h);
            if let Some(p) = part(h, 0) {
                p.text = text;
            }
            r
        }
        wm::NCDESTROY => {
            STATE.get().remove(&h);
            def_window_proc(h, msg, wparam, lparam, true)
        }
        wm::SIZE => {
            realign(h);
            0
        }
        wm::SETFONT => {
            let r = def_window_proc(h, msg, wparam, lparam, true);
            realign(h);
            r
        }
        wm::PAINT => {
            paint(h);
            0
        }
        wm::ERASEBKGND => 1,
        wm::SETTEXT => {
            def_window_proc(h, msg, wparam, lparam, true);
            set_text(h, 0, lparam, true)
        }
        SB_SETTEXTA | SB_SETTEXTW => set_text(h, wparam, lparam, msg == SB_SETTEXTW),
        SB_GETTEXTA | SB_GETTEXTW => get_text(h, wparam, lparam, msg == SB_GETTEXTW, false),
        SB_GETTEXTLENGTHA | SB_GETTEXTLENGTHW => {
            get_text(h, wparam, 0, msg == SB_GETTEXTLENGTHW, true)
        }
        SB_SETPARTS => {
            let n = (wparam as usize).min(256);
            if n == 0 || lparam == 0 {
                return 0;
            }
            // SAFETY: the program passes `n` ints.
            let edges = unsafe { core::slice::from_raw_parts(lparam as *const i32, n) };
            let Some(s) = status(h) else { return 0 };
            s.edges = edges.to_vec();
            s.parts.resize(n, Part::default());
            user::invalidate(h, None, true);
            1
        }
        SB_GETPARTS => {
            let Some(s) = status(h) else { return 0 };
            let n = s.edges.len();
            if lparam != 0 {
                let k = (wparam as usize).min(n);
                // SAFETY: the program passes room for `wparam` ints.
                let out = unsafe { core::slice::from_raw_parts_mut(lparam as *mut i32, k) };
                out.copy_from_slice(&s.edges[..k]);
            }
            n as i64
        }
        SB_GETBORDERS => {
            if lparam != 0 {
                // SAFETY: the program passes three ints.
                unsafe { *(lparam as *mut [i32; 3]) = [0, 2, 2] };
            }
            1
        }
        SB_SETMINHEIGHT => {
            if let Some(s) = status(h) {
                s.min_height = wparam as i32;
            }
            0
        }
        SB_SIMPLE => {
            if let Some(s) = status(h) {
                s.simple = wparam != 0;
            }
            user::invalidate(h, None, true);
            0
        }
        SB_ISSIMPLE => status(h).is_some_and(|s| s.simple) as i64,
        SB_GETRECT => {
            let Some(r) = part_rect(h, wparam as usize) else { return 0 };
            if lparam != 0 {
                // SAFETY: the program passes a RECT.
                unsafe { *(lparam as *mut [i32; 4]) = [r.x, r.y, r.right(), r.bottom()] };
            }
            1
        }
        SB_SETICON => {
            let Some(p) = part(h, wparam as usize) else { return 0 };
            p.icon = lparam;
            1
        }
        SB_GETICON => part(h, wparam as usize).map_or(0, |p| p.icon as i64),
        SB_SETTIPTEXTA | SB_SETTIPTEXTW => 1,
        SB_GETTIPTEXTA | SB_GETTIPTEXTW => {
            if lparam != 0 && (wparam >> 16) > 0 {
                user::write_text("", lparam, 1, msg == SB_GETTIPTEXTW);
            }
            0
        }
        super::CCM_SETBKCOLOR => {
            let Some(s) = status(h) else { return 0 };
            let old = s.back;
            s.back = if lparam as u32 == CLR_DEFAULT { FACE } else { gdi::pixel(lparam as u32) };
            user::invalidate(h, None, true);
            if old == FACE { CLR_DEFAULT as i64 } else { gdi::colorref(old) as i64 }
        }
        _ => def_window_proc(h, msg, wparam, lparam, true),
    }
}

/// `DrawStatusText`: a status bar part drawn into any DC.
pub fn draw_status_text(dc: u64, r: Rect, text: &str, flags: u32) {
    fill(dc, r, FACE);
    if flags & SBT_NOBORDERS == 0 {
        controls::frame(dc, r, BORDER);
    }
    draw_tabbed(dc, Rect::new(r.x + 4, r.y, r.w - 8, r.h), text, TEXT);
}
