//! Window placement: positions and sizes through `WM_WINDOWPOSCHANGING`
//! and `WM_WINDOWPOSCHANGED`, the z order of sibling windows, the
//! minimized, maximized and normal states of top-level windows with
//! their restore rectangles, `WM_GETMINMAXINFO`, and resizing by the
//! user through the display server (`WM_ENTERSIZEMOVE`, `WM_SIZING`).

use crate::comctl::Global;
use crate::user::{self, wm, ws};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use foddi_gfx::Rect;

pub const SWP_NOSIZE: u32 = 0x1;
pub const SWP_NOMOVE: u32 = 0x2;
pub const SWP_NOZORDER: u32 = 0x4;
pub const SWP_NOREDRAW: u32 = 0x8;
pub const SWP_NOACTIVATE: u32 = 0x10;
pub const SWP_FRAMECHANGED: u32 = 0x20;
pub const SWP_SHOWWINDOW: u32 = 0x40;
pub const SWP_HIDEWINDOW: u32 = 0x80;
pub const SWP_NOSENDCHANGING: u32 = 0x400;

pub const HWND_TOP: u64 = 0;
pub const HWND_BOTTOM: u64 = 1;
pub const HWND_TOPMOST: u64 = u64::MAX;
pub const HWND_NOTOPMOST: u64 = u64::MAX - 1;

pub const WS_MINIMIZE: u32 = 0x2000_0000;
pub const WS_MAXIMIZE: u32 = 0x0100_0000;
pub const WS_EX_TOPMOST: u32 = 0x8;

pub const SIZE_RESTORED: u64 = 0;
pub const SIZE_MINIMIZED: u64 = 1;
pub const SIZE_MAXIMIZED: u64 = 2;

const WM_WINDOWPOSCHANGING: u32 = 0x0046;
const WM_SIZING: u32 = 0x0214;
const WM_ENTERSIZEMOVE: u32 = 0x0231;
const WM_EXITSIZEMOVE: u32 = 0x0232;

/// `ShowWindow` commands.
pub const SW_HIDE: i32 = 0;
pub const SW_SHOWNORMAL: i32 = 1;
pub const SW_SHOWMINIMIZED: i32 = 2;
pub const SW_MAXIMIZE: i32 = 3;
pub const SW_SHOWNOACTIVATE: i32 = 4;
pub const SW_MINIMIZE: i32 = 6;
pub const SW_SHOWMINNOACTIVE: i32 = 7;
pub const SW_SHOWNA: i32 = 8;
pub const SW_RESTORE: i32 = 9;
pub const SW_SHOWDEFAULT: i32 = 10;
pub const SW_FORCEMINIMIZE: i32 = 11;

/// The smallest window the user can make (as `SM_CXMINTRACK`).
pub const MIN_TRACK: (i32, i32) = (136, libfoddi::display::TITLE_HEIGHT + 2);

#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum Shown {
    #[default]
    Normal,
    Minimized,
    Maximized,
}

#[derive(Clone, Copy, Default)]
struct Place {
    shown: Shown,
    /// The rectangle of the normal state, while minimized or maximized.
    normal: Option<Rect>,
    /// Minimized from maximized: restoring maximizes again.
    restore_max: bool,
    /// Where a minimized window's icon is said to be.
    min_pos: (i32, i32),
    /// Owned windows hidden because their owner was minimized.
    hidden_owned: bool,
}

static PLACES: Global<BTreeMap<u64, Place>> = Global::new(BTreeMap::new());

fn place(h: u64) -> Place {
    PLACES.get().get(&h).copied().unwrap_or_default()
}

fn place_mut(h: u64) -> &'static mut Place {
    PLACES.get().entry(h).or_default()
}

pub fn forget(h: u64) {
    PLACES.get().remove(&h);
}

pub fn shown(h: u64) -> Shown {
    place(h).shown
}

/// The `wParam` of `WM_SIZE` for `h`'s state.
pub fn size_kind(h: u64) -> u64 {
    match shown(h) {
        Shown::Normal => SIZE_RESTORED,
        Shown::Minimized => SIZE_MINIMIZED,
        Shown::Maximized => SIZE_MAXIMIZED,
    }
}

/// The rectangle `h` has in its normal state.
pub fn normal_rect(h: u64) -> Rect {
    place(h).normal.unwrap_or_else(|| user::window(h).map_or(Rect::default(), |w| w.rect))
}

/// The work area of the screen (what a maximized window fills): the
/// screen without the space the taskbar keeps on its edge, which depends
/// on the edge and on whether the bar floats (ADR-0069).
pub fn work_area() -> Rect {
    let (w, h) = user::screen_size();
    let (top, bottom, left, right) = foddi_gfx::theme::get().taskbar.insets();
    Rect::new(left, top, w - left - right, h - top - bottom)
}

// ---- Z order -----------------------------------------------------------------
//
// Inside winrun a larger `z` paints later and is hit first, so a window made
// later is in front of the ones before it. For top-level windows the API
// order is the same: `GetWindow(GW_HWNDNEXT)` walks from the front to the
// back. Child windows follow Windows, where a new child goes to the bottom
// of the z order: the API order of siblings is the order they were made in
// (the tab order of a dialog), first child first, while painting keeps the
// newest child in front. `HWND_TOP` and `HWND_BOTTOM` still move a child to
// the visual front or back, and an explicit `hWndInsertAfter` places it
// right after that sibling in the API order.

/// The siblings of `h` (itself included), in painting order: back first.
fn siblings(h: u64) -> Vec<u64> {
    let parent = user::window(h).map_or(0, |w| w.parent);
    if parent != 0 {
        return user::children(parent);
    }
    siblings_of_desktop()
}

/// Top-level windows, front first (topmost windows above the others).
pub fn top_levels() -> Vec<u64> {
    let mut v = siblings_of_desktop();
    v.reverse();
    v
}

/// Top-level windows, back first.
fn siblings_of_desktop() -> Vec<u64> {
    let mut v: Vec<(bool, i64, u64)> = user::all()
        .into_iter()
        .filter_map(|x| {
            user::window(x)
                .filter(|w| w.parent == 0)
                .map(|w| (w.ex_style & WS_EX_TOPMOST != 0, w.z, x))
        })
        .collect();
    v.sort();
    v.into_iter().map(|(_, _, x)| x).collect()
}

/// The first child of `h` in the API order (`GW_CHILD`, `GetTopWindow`).
pub fn first_child(h: u64) -> u64 {
    user::children(h).first().copied().unwrap_or(0)
}

/// Siblings of `h` in the order `GetWindow` walks them with `GW_HWNDNEXT`.
pub fn z_order(h: u64) -> Vec<u64> {
    if user::window(h).is_some_and(|w| w.parent == 0) {
        return top_levels();
    }
    siblings(h)
}

/// Moves `h` in the z order: to the front (`HWND_TOP`), to the back
/// (`HWND_BOTTOM`), or next to `after` (see the comment above).
fn set_z(h: u64, after: u64) {
    if after == HWND_TOPMOST || after == HWND_NOTOPMOST {
        if let Some(w) = user::window(h) {
            if after == HWND_TOPMOST {
                w.ex_style |= WS_EX_TOPMOST;
            } else {
                w.ex_style &= !WS_EX_TOPMOST;
            }
        }
        set_z(h, HWND_TOP);
        return;
    }
    let child = user::window(h).is_some_and(|w| w.parent != 0);
    let all = siblings(h);
    let base = all.iter().filter_map(|&x| user::window(x).map(|w| w.z)).min().unwrap_or(0);
    // Painting order, back first, without `h`.
    let mut order: Vec<u64> = all.into_iter().filter(|&x| x != h).collect();
    let at = match after {
        HWND_TOP => order.len(),
        HWND_BOTTOM => 0,
        a => match order.iter().position(|&x| x == a) {
            Some(i) if child => i + 1,
            Some(i) => i,
            None => return,
        },
    };
    order.insert(at, h);
    // Renumber from the smallest value the siblings had: every new window
    // still gets a larger one.
    for (k, &x) in order.iter().enumerate() {
        if let Some(w) = user::window(x) {
            w.z = base + k as i64;
        }
    }
    let parent = user::window(h).map_or(0, |w| w.parent);
    if parent != 0 {
        user::invalidate(parent, None, true);
    }
}

// ---- WM_GETMINMAXINFO --------------------------------------------------------

/// `MINMAXINFO` after the window procedure saw it: maximized size and
/// position, smallest and largest tracking sizes.
pub struct MinMax {
    pub max_size: (i32, i32),
    pub max_pos: (i32, i32),
    pub min_track: (i32, i32),
    pub max_track: (i32, i32),
}

pub fn min_max(h: u64) -> MinMax {
    let wa = work_area();
    let (sw, sh) = user::screen_size();
    let mut b = [0i32; 10];
    b[2] = wa.w;
    b[3] = wa.h;
    b[4] = 0;
    b[5] = 0;
    b[6] = MIN_TRACK.0;
    b[7] = MIN_TRACK.1;
    b[8] = sw + 2;
    b[9] = sh + 2;
    let unicode = user::window(h).is_some_and(|w| w.unicode);
    user::deliver(h, wm::GETMINMAXINFO, 0, b.as_mut_ptr() as u64, unicode);
    MinMax {
        max_size: (b[2], b[3]),
        max_pos: (b[4], b[5]),
        min_track: (b[6], b[7]),
        max_track: (b[8], b[9]),
    }
}

/// Whether `DefWindowProc` keeps the window's size within its tracking
/// sizes: top-level windows with a sizing border or a caption.
fn tracks(h: u64) -> bool {
    user::window(h).is_some_and(|w| w.parent == 0 && w.style & (ws::THICKFRAME | ws::CAPTION) != 0)
}

/// `DefWindowProc` for `WM_WINDOWPOSCHANGING`: the size kept within
/// the tracking sizes.
pub fn default_changing(h: u64, wp: u64) {
    if wp == 0 || !tracks(h) || shown(h) == Shown::Minimized {
        return;
    }
    // SAFETY: the sender passes a WINDOWPOS (40 bytes).
    let b = unsafe { core::slice::from_raw_parts_mut(wp as *mut u8, 40) };
    let flags = u32::from_le_bytes(b[32..36].try_into().unwrap_or([0; 4]));
    if flags & SWP_NOSIZE != 0 {
        return;
    }
    let m = min_max(h);
    let cx = i32::from_le_bytes(b[24..28].try_into().unwrap_or([0; 4]));
    let cy = i32::from_le_bytes(b[28..32].try_into().unwrap_or([0; 4]));
    let (min, max) = if shown(h) == Shown::Maximized {
        ((0, 0), (i32::MAX, i32::MAX))
    } else {
        (m.min_track, m.max_track)
    };
    let cx = cx.clamp(min.0, max.0.max(min.0));
    let cy = cy.clamp(min.1, max.1.max(min.1));
    b[24..28].copy_from_slice(&cx.to_le_bytes());
    b[28..32].copy_from_slice(&cy.to_le_bytes());
}

// ---- SetWindowPos ------------------------------------------------------------

/// A filled `WINDOWPOS`.
fn window_pos(h: u64, after: u64, r: Rect, flags: u32) -> [u8; 40] {
    let mut b = [0u8; 40];
    b[0..8].copy_from_slice(&h.to_le_bytes());
    b[8..16].copy_from_slice(&after.to_le_bytes());
    b[16..20].copy_from_slice(&r.x.to_le_bytes());
    b[20..24].copy_from_slice(&r.y.to_le_bytes());
    b[24..28].copy_from_slice(&r.w.to_le_bytes());
    b[28..32].copy_from_slice(&r.h.to_le_bytes());
    b[32..36].copy_from_slice(&flags.to_le_bytes());
    b
}

fn read_i32(b: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(b[at..at + 4].try_into().unwrap_or([0; 4]))
}

/// `SetWindowPos`: the window procedure may change the request in
/// `WM_WINDOWPOSCHANGING`; `WM_WINDOWPOSCHANGED` follows (and
/// `DefWindowProc` turns it into `WM_MOVE` and `WM_SIZE`).
pub fn set_pos(h: u64, after: u64, x: i32, y: i32, cx: i32, cy: i32, flags: u32) -> bool {
    let Some(w) = user::window(h) else { return false };
    let unicode = w.unicode;
    let old = w.rect;
    let mut want = old;
    if flags & SWP_NOMOVE == 0 {
        (want.x, want.y) = (x, y);
    }
    if flags & SWP_NOSIZE == 0 {
        (want.w, want.h) = (cx.max(0), cy.max(0));
    }
    let mut wp = window_pos(h, after, want, flags);
    if flags & SWP_NOSENDCHANGING == 0 {
        user::deliver(h, WM_WINDOWPOSCHANGING, 0, wp.as_mut_ptr() as u64, unicode);
    }
    if !user::is_window(h) {
        return false;
    }
    let flags = u32::from_le_bytes(wp[32..36].try_into().unwrap_or([0; 4]));
    let after = u64::from_le_bytes(wp[8..16].try_into().unwrap_or([0; 8]));
    let new = Rect::new(
        read_i32(&wp, 16),
        read_i32(&wp, 20),
        read_i32(&wp, 24).max(0),
        read_i32(&wp, 28).max(0),
    );
    if flags & SWP_NOZORDER == 0 {
        set_z(h, after);
    }
    let pos =
        (flags & SWP_NOMOVE == 0 && (new.x, new.y) != (old.x, old.y)).then_some((new.x, new.y));
    let size =
        (flags & SWP_NOSIZE == 0 && (new.w, new.h) != (old.w, old.h)).then_some((new.w, new.h));
    user::apply_rect(h, pos, size);
    let mut changed = flags;
    if pos.is_none() {
        changed |= SWP_NOMOVE;
    }
    if size.is_none() {
        changed |= SWP_NOSIZE;
    }
    if flags & SWP_SHOWWINDOW != 0 {
        user::show_ex(h, true, flags & SWP_NOACTIVATE == 0);
    }
    if flags & SWP_HIDEWINDOW != 0 {
        user::show_ex(h, false, false);
    }
    if flags & SWP_FRAMECHANGED != 0 {
        user::invalidate_frame(h);
        user::invalidate(h, None, true);
    }
    let moved_or_sized = changed & (SWP_NOMOVE | SWP_NOSIZE) != (SWP_NOMOVE | SWP_NOSIZE);
    if moved_or_sized
        || flags & (SWP_SHOWWINDOW | SWP_HIDEWINDOW | SWP_FRAMECHANGED) != 0
        || flags & SWP_NOZORDER == 0
    {
        let now = user::window(h).map_or(new, |w| w.rect);
        let mut done = window_pos(h, after, now, changed);
        user::deliver(h, wm::WINDOWPOSCHANGED, 0, done.as_mut_ptr() as u64, unicode);
    }
    if flags & SWP_NOACTIVATE == 0 && user::window(h).is_some_and(|w| w.parent == 0 && w.visible) {
        user::activate(h);
    }
    true
}

/// `DefWindowProc` for `WM_WINDOWPOSCHANGED`: `WM_MOVE` and `WM_SIZE`.
pub fn default_changed(h: u64, wp: u64) {
    if wp == 0 {
        return;
    }
    // SAFETY: the sender passes a WINDOWPOS (40 bytes).
    let b = unsafe { core::slice::from_raw_parts(wp as *const u8, 40) };
    let flags = u32::from_le_bytes(b[32..36].try_into().unwrap_or([0; 4]));
    let Some(w) = user::window(h) else { return };
    let unicode = w.unicode;
    let (cw, ch) = w.client_size();
    let (ox, oy) = client_origin_in_parent(h);
    if flags & SWP_NOMOVE == 0 {
        user::deliver(h, wm::MOVE, 0, user::make_lparam(ox, oy), unicode);
    }
    if flags & SWP_NOSIZE == 0 {
        let kind = size_kind(h);
        let lp = if kind == SIZE_MINIMIZED { 0 } else { user::make_lparam(cw, ch) };
        user::deliver(h, wm::SIZE, kind, lp, unicode);
    }
}

/// `WM_MOVE`'s position: the client area's top-left corner, in the
/// parent's client coordinates (on the screen for a top-level window).
fn client_origin_in_parent(h: u64) -> (i32, i32) {
    let Some(w) = user::window(h) else { return (0, 0) };
    let (l, t, _, _) = w.insets();
    (w.rect.x + l, w.rect.y + t)
}

// ---- Minimizing, maximizing, restoring -----------------------------------

fn set_state_style(h: u64, shown: Shown) {
    if let Some(w) = user::window(h) {
        w.style &= !(WS_MINIMIZE | WS_MAXIMIZE);
        match shown {
            Shown::Minimized => w.style |= WS_MINIMIZE,
            Shown::Maximized => w.style |= WS_MAXIMIZE,
            Shown::Normal => {}
        }
    }
    place_mut(h).shown = shown;
}

/// Hides or shows again the owned windows of `h` with its state.
fn owned_follow(h: u64, visible: bool) {
    let owned: Vec<u64> = user::all()
        .into_iter()
        .filter(|&o| user::window(o).is_some_and(|w| w.owner == h))
        .collect();
    for o in owned {
        if user::window(o).is_some_and(|w| w.visible) {
            user::surface_show(o, visible);
            place_mut(o).hidden_owned = !visible;
        }
    }
}

fn minimize(h: u64, activate: bool) {
    let was = shown(h);
    if was == Shown::Minimized || user::window(h).is_none_or(|w| w.parent != 0) {
        return;
    }
    let p = place_mut(h);
    p.restore_max = was == Shown::Maximized;
    if was == Shown::Normal {
        p.normal = user::window(h).map(|w| w.rect);
    }
    set_state_style(h, Shown::Minimized);
    if let Some(w) = user::window(h) {
        w.visible = true;
    }
    user::surface_show(h, false);
    owned_follow(h, false);
    let unicode = user::window(h).is_some_and(|w| w.unicode);
    user::deliver(h, wm::SIZE, SIZE_MINIMIZED, 0, unicode);
    if user::active() == h {
        user::deactivate(h);
    }
    let _ = activate;
}

fn maximize(h: u64, activate: bool) {
    let was = shown(h);
    if user::window(h).is_none_or(|w| w.parent != 0) {
        return;
    }
    if was == Shown::Normal {
        place_mut(h).normal = user::window(h).map(|w| w.rect);
    }
    if was == Shown::Minimized {
        unminimize(h);
    }
    set_state_style(h, Shown::Maximized);
    let m = min_max(h);
    let wa = work_area();
    // The maximized size, no larger than the largest tracking size.
    let (w, h_) = (m.max_size.0.min(m.max_track.0), m.max_size.1.min(m.max_track.1));
    let r = Rect::new(wa.x + m.max_pos.0, wa.y + m.max_pos.1, w, h_);
    let flags = SWP_NOZORDER | if activate { 0 } else { SWP_NOACTIVATE } | SWP_FRAMECHANGED;
    set_pos(h, 0, r.x, r.y, r.w, r.h, flags);
    user::show_ex(h, true, activate);
}

/// Shows a minimized window's surface and owned windows again.
fn unminimize(h: u64) {
    user::surface_show(h, true);
    owned_follow(h, true);
}

fn restore(h: u64, activate: bool) {
    match shown(h) {
        Shown::Normal => {}
        Shown::Minimized => {
            let to_max = place(h).restore_max;
            unminimize(h);
            set_state_style(h, if to_max { Shown::Maximized } else { Shown::Normal });
            let unicode = user::window(h).is_some_and(|w| w.unicode);
            let (cw, ch) = user::window(h).map_or((0, 0), |w| w.client_size());
            user::deliver(h, wm::SIZE, size_kind(h), user::make_lparam(cw, ch), unicode);
            user::invalidate(h, None, true);
        }
        Shown::Maximized => {
            let r = normal_rect(h);
            set_state_style(h, Shown::Normal);
            let flags = SWP_NOZORDER | if activate { 0 } else { SWP_NOACTIVATE } | SWP_FRAMECHANGED;
            set_pos(h, 0, r.x, r.y, r.w, r.h, flags);
            place_mut(h).normal = None;
        }
    }
}

/// `ShowWindow`: returns whether the window was visible before.
pub fn show_window(h: u64, cmd: i32) -> bool {
    let Some(w) = user::window(h) else { return false };
    let was = w.visible;
    let top = w.parent == 0;
    match cmd {
        SW_HIDE => {
            user::show_ex(h, false, false);
        }
        SW_SHOWMINIMIZED | SW_MINIMIZE | SW_SHOWMINNOACTIVE | SW_FORCEMINIMIZE if top => {
            minimize(h, cmd == SW_SHOWMINIMIZED);
        }
        SW_MAXIMIZE if top => maximize(h, true),
        SW_SHOWNORMAL | SW_RESTORE | SW_SHOWDEFAULT | SW_SHOWNOACTIVATE => {
            let activate = cmd != SW_SHOWNOACTIVATE;
            user::show_ex(h, true, activate && top);
            restore(h, activate);
        }
        SW_SHOWNA => {
            user::show_ex(h, true, false);
        }
        _ => {
            user::show_ex(h, true, top);
        }
    }
    was
}

/// `SC_MINIMIZE`, `SC_MAXIMIZE` and `SC_RESTORE` in `DefWindowProc`.
pub fn system_command(h: u64, cmd: u64) -> bool {
    match cmd & 0xfff0 {
        0xf020 => show_window(h, SW_MINIMIZE),
        0xf030 => show_window(h, SW_MAXIMIZE),
        0xf120 => show_window(h, SW_RESTORE),
        _ => return false,
    };
    true
}

// ---- Placement -----------------------------------------------------------------

/// `GetWindowPlacement`: (show command, minimized position, maximized
/// position, normal rectangle, flags).
pub fn placement(h: u64) -> (u32, (i32, i32), (i32, i32), Rect, u32) {
    let p = place(h);
    let cmd = match p.shown {
        Shown::Normal => SW_SHOWNORMAL,
        Shown::Minimized => SW_SHOWMINIMIZED,
        Shown::Maximized => SW_MAXIMIZE,
    } as u32;
    let flags = if p.shown == Shown::Minimized && p.restore_max { 2 } else { 0 }; // WPF_RESTORETOMAXIMIZED
    let max_pos = if p.shown == Shown::Maximized {
        user::window(h).map_or((0, 0), |w| (w.rect.x, w.rect.y))
    } else {
        (-1, -1)
    };
    let min_pos = if p.shown == Shown::Minimized { p.min_pos } else { (-1, -1) };
    (cmd, min_pos, max_pos, normal_rect(h), flags)
}

/// `SetWindowPlacement`.
pub fn set_placement(h: u64, cmd: i32, normal: Rect, flags: u32) {
    match shown(h) {
        Shown::Normal => {
            set_pos(h, 0, normal.x, normal.y, normal.w, normal.h, SWP_NOZORDER | SWP_NOACTIVATE);
        }
        _ => place_mut(h).normal = Some(normal),
    }
    if flags & 2 != 0 {
        place_mut(h).restore_max = true;
    }
    show_window(h, cmd);
}

// ---- Resizing by the user --------------------------------------------------------

/// `WMSZ_*` for the display's edge bits (left 1, right 2, top 4, bottom 8).
fn sizing_edge(edges: u32) -> u64 {
    let (l, r, t, b) = (edges & 1 != 0, edges & 2 != 0, edges & 4 != 0, edges & 8 != 0);
    match (l, t, r, b) {
        (true, true, _, _) => 4,
        (_, true, true, _) => 5,
        (true, _, _, true) => 7,
        (_, _, true, true) => 8,
        (true, _, _, _) => 1,
        (_, _, true, _) => 2,
        (_, true, _, _) => 3,
        (_, _, _, true) => 6,
        _ => 8,
    }
}

/// The display asks top-level window `h` for pixels (menu bar and
/// client area) of `cw` x `ch` (the user dragged an edge, or maximized or restored the window);
/// `edges` names the edges that moved (0: maximize or restore).
pub fn user_resize(h: u64, cw: i32, ch: i32, edges: u32) {
    let Some(w) = user::window(h) else { return };
    let (l, t, r, b) = w.deco();
    let unicode = w.unicode;
    let old = w.rect;
    let mut want = Rect::new(old.x, old.y, cw + l + r, ch + t + b);
    if edges & 1 != 0 {
        want.x = old.right() - want.w;
    }
    if edges & 4 != 0 {
        want.y = old.bottom() - want.h;
    }
    let wa = work_area();
    if edges == 0 {
        // The display's maximize button, or its restore.
        let fills = want.w >= wa.w - 2 && want.h >= wa.h - 2;
        match (fills, shown(h)) {
            (true, Shown::Normal) => {
                place_mut(h).normal = Some(old);
                set_state_style(h, Shown::Maximized);
            }
            (false, Shown::Maximized) => {
                set_state_style(h, Shown::Normal);
                place_mut(h).normal = None;
            }
            _ => {}
        }
    } else {
        if shown(h) == Shown::Maximized {
            set_state_style(h, Shown::Normal);
            place_mut(h).normal = None;
        }
        user::deliver(h, WM_ENTERSIZEMOVE, 0, 0, unicode);
        let mut rect = [want.x, want.y, want.right(), want.bottom()];
        user::deliver(h, WM_SIZING, sizing_edge(edges), rect.as_mut_ptr() as u64, unicode);
        want = Rect::new(rect[0], rect[1], (rect[2] - rect[0]).max(0), (rect[3] - rect[1]).max(0));
    }
    set_pos(h, 0, want.x, want.y, want.w, want.h, SWP_NOZORDER | SWP_NOACTIVATE);
    if edges != 0 {
        user::deliver(h, WM_EXITSIZEMOVE, 0, 0, unicode);
    }
}

/// The display showed `h` again (from the taskbar): a minimized window
/// is restored.
pub fn shown_again(h: u64) {
    if shown(h) == Shown::Minimized {
        restore(h, true);
    }
}

/// The display hid `h` (its minimize button).
pub fn hidden_by_user(h: u64) {
    if shown(h) != Shown::Minimized {
        minimize(h, false);
    }
}

// ---- Deferred positions ----------------------------------------------------------

struct Deferred {
    hwnd: u64,
    after: u64,
    rect: (i32, i32, i32, i32),
    flags: u32,
}

static DEFERRED: Global<BTreeMap<u64, Vec<Deferred>>> = Global::new(BTreeMap::new());
static NEXT_DEFER: Global<u64> = Global::new(0);

/// `BeginDeferWindowPos`.
pub fn begin_defer() -> u64 {
    let n = NEXT_DEFER.get();
    *n += 1;
    let handle = 0x4457_0000 + *n * 8;
    DEFERRED.get().insert(handle, Vec::new());
    handle
}

/// `DeferWindowPos`: returns the handle to go on with, or 0.
pub fn defer(handle: u64, h: u64, after: u64, r: (i32, i32, i32, i32), flags: u32) -> u64 {
    let Some(list) = DEFERRED.get().get_mut(&handle) else { return 0 };
    if !user::is_window(h) {
        DEFERRED.get().remove(&handle);
        return 0;
    }
    match list.iter_mut().find(|d| d.hwnd == h) {
        // A second request for the same window replaces the parts it sets.
        Some(d) => {
            if flags & SWP_NOMOVE == 0 {
                (d.rect.0, d.rect.1) = (r.0, r.1);
                d.flags &= !SWP_NOMOVE;
            }
            if flags & SWP_NOSIZE == 0 {
                (d.rect.2, d.rect.3) = (r.2, r.3);
                d.flags &= !SWP_NOSIZE;
            }
            if flags & SWP_NOZORDER == 0 {
                d.after = after;
                d.flags &= !SWP_NOZORDER;
            }
            d.flags |= flags & !(SWP_NOMOVE | SWP_NOSIZE | SWP_NOZORDER);
        }
        None => list.push(Deferred { hwnd: h, after, rect: r, flags }),
    }
    handle
}

/// `EndDeferWindowPos`.
pub fn end_defer(handle: u64) -> bool {
    let Some(list) = DEFERRED.get().remove(&handle) else { return false };
    for d in list {
        set_pos(d.hwnd, d.after, d.rect.0, d.rect.1, d.rect.2, d.rect.3, d.flags);
    }
    true
}
