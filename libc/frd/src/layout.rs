//! From the client's monitor list to the session's screens: which
//! monitors are used, where each screen is on the desktop, and from a
//! pointer position on a screen to desktop coordinates.

use crate::control::{Monitor, Screen};
use crate::{Error, MAX_SCREENS};

/// Sides a screen may have, in pixels. FoddiOS's own limits: the
/// smallest desktop its shell lays out, and the width of an 8K monitor.
pub const MIN_SIDE: u16 = 320;
pub const MAX_SIDE: u16 = 7680;

/// The screens of a session.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Layout {
    pub screens: [Screen; MAX_SCREENS],
    pub count: usize,
    /// Size of the desktop: the bounding box of the screens.
    pub width: i32,
    pub height: i32,
}

impl Layout {
    pub fn screens(&self) -> &[Screen] {
        &self.screens[..self.count]
    }

    /// A point of screen `n` in desktop coordinates, kept inside it.
    pub fn to_desktop(&self, n: u8, x: u16, y: u16) -> Option<(i32, i32)> {
        let s = self.screens().get(n as usize)?;
        Some((s.x + (x.min(s.w - 1)) as i32, s.y + (y.min(s.h - 1)) as i32))
    }
}

fn overlap(a: &Screen, b: &Screen) -> bool {
    a.x < b.x + b.w as i32
        && b.x < a.x + a.w as i32
        && a.y < b.y + b.h as i32
        && b.y < a.y + a.h as i32
}

/// True if `a` and `b` share part of an edge.
fn touch(a: &Screen, b: &Screen) -> bool {
    let (ar, ab) = (a.x + a.w as i32, a.y + a.h as i32);
    let (br, bb) = (b.x + b.w as i32, b.y + b.h as i32);
    let side = (ar == b.x || br == a.x) && a.y < bb && b.y < ab;
    let stacked = (ab == b.y || bb == a.y) && a.x < br && b.x < ar;
    side || stacked
}

/// True if every screen can be reached from the first through touching
/// edges.
fn connected(list: &[Screen]) -> bool {
    let mut reached = [false; MAX_SCREENS];
    reached[0] = true;
    loop {
        let mut grew = false;
        for i in 0..list.len() {
            if reached[i] {
                continue;
            }
            if (0..list.len()).any(|j| reached[j] && touch(&list[i], &list[j])) {
                reached[i] = true;
                grew = true;
            }
        }
        if !grew {
            return reached[..list.len()].iter().all(|&r| r);
        }
    }
}

/// Makes the session's screens from the client's monitors: at most `max`
/// of them (the primary one first, then the client's order), sizes
/// checked, positions moved so the bounding box starts at 0,0. Monitors
/// that overlap are refused. Monitors that do not all touch are put side
/// by side from left to right in the order of their left edges, since
/// FoddiOS screens must touch.
pub fn make(monitors: &[Monitor], max: usize) -> Result<Layout, Error> {
    let max = max.min(MAX_SCREENS);
    if monitors.is_empty() || max == 0 {
        return Err(Error::Invalid);
    }
    let primary = monitors.iter().position(|m| m.primary).unwrap_or(0);
    let mut list = [Screen::default(); MAX_SCREENS];
    let mut count = 0;
    let order = core::iter::once(primary).chain((0..monitors.len()).filter(|&i| i != primary));
    for i in order.take(max) {
        let m = &monitors[i];
        if !(MIN_SIDE..=MAX_SIDE).contains(&m.w) || !(MIN_SIDE..=MAX_SIDE).contains(&m.h) {
            return Err(Error::Invalid);
        }
        if !(-1_000_000..=1_000_000).contains(&m.x) || !(-1_000_000..=1_000_000).contains(&m.y) {
            return Err(Error::Invalid);
        }
        list[count] = Screen { monitor: i as u8, x: m.x, y: m.y, w: m.w, h: m.h };
        count += 1;
    }
    let used = &mut list[..count];
    for i in 0..used.len() {
        for j in i + 1..used.len() {
            if overlap(&used[i], &used[j]) {
                return Err(Error::Invalid);
            }
        }
    }
    if !connected(used) {
        // A row, tops aligned, in the order of the left edges (ties by
        // the top edge). The screens keep their numbers.
        let mut order = [0usize; MAX_SCREENS];
        for (i, o) in order.iter_mut().enumerate().take(used.len()) {
            *o = i;
        }
        order[..used.len()].sort_unstable_by_key(|&i| (used[i].x, used[i].y));
        let mut x = 0;
        for &i in &order[..used.len()] {
            used[i].x = x;
            used[i].y = 0;
            x += used[i].w as i32;
        }
    }
    let x0 = used.iter().map(|s| s.x).min().unwrap_or(0);
    let y0 = used.iter().map(|s| s.y).min().unwrap_or(0);
    for s in used.iter_mut() {
        s.x -= x0;
        s.y -= y0;
    }
    let width = used.iter().map(|s| s.x + s.w as i32).max().unwrap_or(0);
    let height = used.iter().map(|s| s.y + s.h as i32).max().unwrap_or(0);
    Ok(Layout { screens: list, count, width, height })
}

#[cfg(test)]
mod tests {
    extern crate std;
    use super::*;
    use std::vec::Vec;

    fn mon(x: i32, y: i32, w: u16, h: u16, primary: bool) -> Monitor {
        Monitor { x, y, w, h, scale: 100, primary }
    }

    #[test]
    fn three_monitors_side_by_side() {
        // A PC with three screens, the middle one primary.
        let m = [
            mon(-1920, 0, 1920, 1080, false),
            mon(0, 0, 1920, 1080, true),
            mon(1920, 0, 1920, 1080, false),
        ];
        let l = make(&m, 5).unwrap();
        assert_eq!((l.count, l.width, l.height), (3, 5760, 1080));
        // The primary monitor is screen 0, at its place in the middle.
        assert_eq!(l.screens[0], Screen { monitor: 1, x: 1920, y: 0, w: 1920, h: 1080 });
        assert_eq!((l.screens[1].monitor, l.screens[1].x), (0, 0));
        assert_eq!((l.screens[2].monitor, l.screens[2].x), (2, 3840));
        assert_eq!(l.to_desktop(2, 400, 300), Some((4240, 300)));
        assert_eq!(l.to_desktop(2, 5000, 5000), Some((3840 + 1919, 1079)));
        assert_eq!(l.to_desktop(3, 0, 0), None);
    }

    #[test]
    fn one_above_the_other_and_no_primary() {
        let l = make(&[mon(0, 0, 1280, 720, false), mon(0, 720, 1280, 1024, false)], 5).unwrap();
        assert_eq!((l.width, l.height, l.screens[0].monitor), (1280, 1744, 0));
        assert_eq!(l.screens[1].y, 720);
    }

    #[test]
    fn gaps_are_closed() {
        // A gap of 100 pixels between two monitors, and one far below.
        let m = [
            mon(2020, 0, 800, 600, false),
            mon(0, 0, 1920, 1080, true),
            mon(500, 3000, 800, 600, false),
        ];
        let l = make(&m, 5).unwrap();
        assert_eq!(l.height, 1080);
        // Left to right by their left edges: primary, the low one, the right one.
        let xs: Vec<_> = l.screens().iter().map(|s| (s.monitor, s.x, s.y)).collect();
        assert_eq!(xs, [(1, 0, 0), (0, 2720, 0), (2, 1920, 0)]);
        assert_eq!(l.width, 3520);
    }

    #[test]
    fn limits() {
        // More monitors than screens: the primary one is kept.
        let six: Vec<_> = (0..6).map(|i| mon(i * 800, 0, 800, 600, i == 5)).collect();
        let l = make(&six, 5).unwrap();
        assert_eq!((l.count, l.screens[0].monitor), (5, 5));
        // The four others kept (0..=3) leave a gap before the primary: a row.
        assert_eq!(l.width, 4000);
        assert_eq!(
            make(&[mon(0, 0, 800, 600, true), mon(799, 0, 800, 600, false)], 5),
            Err(Error::Invalid)
        );
        assert_eq!(make(&[mon(0, 0, 100, 600, true)], 5), Err(Error::Invalid));
        assert_eq!(make(&[mon(0, 0, 9000, 600, true)], 5), Err(Error::Invalid));
        assert_eq!(make(&[mon(i32::MAX, 0, 800, 600, true)], 5), Err(Error::Invalid));
        assert_eq!(make(&[], 5), Err(Error::Invalid));
        assert_eq!(make(&six, 0), Err(Error::Invalid));
    }
}
