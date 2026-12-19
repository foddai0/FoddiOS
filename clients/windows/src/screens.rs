//! From this computer's monitors to the monitor list the FoddiOS machine
//! gets: which ones are used in full screen, where each is, and which one
//! a point of the Windows desktop is on.

use foddi_frd::control::Monitor;
use foddi_frd::layout::{MAX_SIDE, MIN_SIDE};

/// A monitor of this computer, in the pixels of the Windows desktop.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Display {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
    /// Dots per inch: 96 is a scale of 100%.
    pub dpi: u32,
    pub primary: bool,
}

/// A side of a screen to ask for, for this many pixels.
pub fn side(v: i32) -> u16 {
    v.clamp(MIN_SIDE as i32, MAX_SIDE as i32) as u16
}

/// The scale in percent that goes with `dpi`.
pub fn scale(dpi: u32) -> u16 {
    (dpi.saturating_mul(100) / 96).clamp(100, 500) as u16
}

/// Left to right, then top to bottom: the order of the numbers the user
/// sees on the toolbar.
pub fn order(list: &mut [Display]) {
    list.sort_by_key(|d| (d.x, d.y));
}

/// The monitors to use: those of `all` not turned off; if none is left,
/// the primary one (or the first).
pub fn chosen(all: &[Display], off: &[bool]) -> Vec<Display> {
    let mut list: Vec<Display> = all
        .iter()
        .enumerate()
        .filter(|(i, _)| !off.get(*i).copied().unwrap_or(false))
        .map(|(_, d)| *d)
        .collect();
    if list.is_empty() {
        list.extend(all.iter().find(|d| d.primary).or(all.first()));
    }
    list
}

/// The list for the FoddiOS machine: one entry per monitor, in the same
/// order, positions counted from the corner of the box around them. The
/// primary monitor of Windows stays the primary one when it is used;
/// otherwise the first is.
pub fn monitors(list: &[Display]) -> Vec<Monitor> {
    let x0 = list.iter().map(|d| d.x).min().unwrap_or(0);
    let y0 = list.iter().map(|d| d.y).min().unwrap_or(0);
    let primary = list.iter().position(|d| d.primary).unwrap_or(0);
    list.iter()
        .enumerate()
        .map(|(i, d)| Monitor {
            x: d.x - x0,
            y: d.y - y0,
            w: side(d.w),
            h: side(d.h),
            scale: scale(d.dpi),
            primary: i == primary,
        })
        .collect()
}

/// Which monitor of `list` the point is on, and where on it.
pub fn at(list: &[Display], x: i32, y: i32) -> Option<(usize, u16, u16)> {
    list.iter().enumerate().find_map(|(i, d)| {
        let inside = (d.x..d.x + d.w).contains(&x) && (d.y..d.y + d.h).contains(&y);
        inside.then(|| (i, (x - d.x) as u16, (y - d.y) as u16))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn display(x: i32, y: i32, w: i32, h: i32, primary: bool) -> Display {
        Display { x, y, w, h, dpi: 96, primary }
    }

    /// A primary monitor in the middle, one on each side: the left one
    /// has negative coordinates on the Windows desktop.
    fn three() -> Vec<Display> {
        let mut all = vec![
            display(0, 0, 2560, 1440, true),
            display(2560, 180, 1920, 1080, false),
            display(-1920, 180, 1920, 1080, false),
        ];
        order(&mut all);
        all
    }

    #[test]
    fn three_monitors_become_three_screens_side_by_side() {
        let all = three();
        let list = monitors(&chosen(&all, &[]));
        assert_eq!(list.len(), 3);
        assert_eq!((list[0].x, list[0].y, list[0].w, list[0].h), (0, 180, 1920, 1080));
        assert_eq!((list[1].x, list[1].y, list[1].w, list[1].h), (1920, 0, 2560, 1440));
        assert_eq!((list[2].x, list[2].y), (4480, 180));
        assert_eq!(list.iter().filter(|m| m.primary).count(), 1);
        assert!(list[1].primary);
        // The server accepts the list as it is: the screens touch.
        let layout = foddi_frd::layout::make(&list, 16).unwrap();
        assert_eq!((layout.count, layout.width, layout.height), (3, 6400, 1440));
    }

    #[test]
    fn monitors_turned_off_are_left_out_but_never_all() {
        let all = three();
        let two = chosen(&all, &[false, true, false]);
        assert_eq!(two.len(), 2);
        let list = monitors(&two);
        assert!(list[0].primary && !list[1].primary);
        assert_eq!(list[1].x, 4480);
        let one = chosen(&all, &[true, true, true]);
        assert_eq!(one, vec![all[1]]);
    }

    #[test]
    fn a_point_is_found_on_its_monitor() {
        let all = three();
        assert_eq!(at(&all, -1, 180), Some((0, 1919, 0)));
        assert_eq!(at(&all, 0, 0), Some((1, 0, 0)));
        assert_eq!(at(&all, 2560, 1259), Some((2, 0, 1079)));
        assert_eq!(at(&all, 2560, 0), None);
    }

    #[test]
    fn scale_follows_the_dots_per_inch() {
        assert_eq!((scale(96), scale(144), scale(192), scale(0)), (100, 150, 200, 100));
        assert_eq!((side(100), side(1920), side(10_000)), (MIN_SIDE, 1920, MAX_SIDE));
    }
}
