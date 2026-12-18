//! Live charts: a history of samples drawn as a filled area with a line on
//! top, sliding left smoothly while the next sample is awaited (the Task
//! Manager's Performance view, ADR-0061).
//!
//! A chart is drawn immediate-mode style like the widgets: the program
//! keeps a [`History`] per quantity, pushes a sample at every refresh and
//! redraws with `phase` going from 0 (sample just arrived) to [`ONE`]
//! (time for the next one). With animations off, it draws at `ONE` only.

use crate::ui::color;
use crate::{Canvas, Color, Rect};

/// Fixed-point one for `phase` (as the easing functions of the design system).
pub const ONE: u32 = 1024;

/// Colour of chart series `i` (0 is the accent). The design system's
/// `color::series` will replace this one with the same name.
pub fn series(i: usize) -> Color {
    match i % 6 {
        0 => color::primary(),
        1 => color::by_mode(0x22d3ee, 0x0e7490),
        2 => color::by_mode(0x4ade80, 0x15803d),
        3 => color::by_mode(0xfbbf24, 0xb45309),
        4 => color::by_mode(0xa78bfa, 0x6d28d9),
        _ => color::by_mode(0xfb7185, 0xbe123c),
    }
}

/// The last `N` samples of one quantity, oldest first.
#[derive(Clone, Copy)]
pub struct History<const N: usize> {
    values: [u32; N],
    /// Samples pushed so far (at most `N` are kept).
    count: usize,
    /// Index of the oldest sample.
    head: usize,
}

impl<const N: usize> Default for History<N> {
    fn default() -> Self {
        Self::new()
    }
}

impl<const N: usize> History<N> {
    pub const fn new() -> Self {
        History { values: [0; N], count: 0, head: 0 }
    }

    pub fn push(&mut self, v: u32) {
        if self.count < N {
            self.values[(self.head + self.count) % N] = v;
            self.count += 1;
        } else {
            self.values[self.head] = v;
            self.head = (self.head + 1) % N;
        }
    }

    pub fn len(&self) -> usize {
        self.count
    }

    pub fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// The sample `back` steps before the newest (0 = newest); 0 before
    /// the first sample.
    pub fn back(&self, back: usize) -> u32 {
        if back >= self.count {
            return 0;
        }
        self.values[(self.head + self.count - 1 - back) % N]
    }

    pub fn last(&self) -> u32 {
        self.back(0)
    }

    /// The largest sample kept.
    pub fn max(&self) -> u32 {
        (0..self.count).map(|k| self.back(k)).max().unwrap_or(0)
    }
}

/// A "nice" top for an axis that must hold `v`: 1, 2 or 5 times a power
/// of ten, at least `floor`.
pub fn nice_max(v: u64, floor: u64) -> u64 {
    let v = v.max(floor).max(1);
    let mut p = 1u64;
    while p.saturating_mul(10) <= v {
        p *= 10;
    }
    for m in [1, 2, 5, 10] {
        if p.saturating_mul(m) >= v {
            return p.saturating_mul(m);
        }
    }
    p.saturating_mul(10)
}

/// What a chart looks like.
#[derive(Clone, Copy)]
pub struct Style {
    pub line: Color,
    /// Alpha of the area under the line at its top and at the bottom.
    pub fill_top: u32,
    pub fill_bottom: u32,
    /// Horizontal grid lines (0: none) and a vertical one every `grid_x`
    /// samples (0: none); the vertical lines move with the samples.
    pub grid_y: u32,
    pub grid_x: usize,
    /// Line thickness in pixels (1 or 2).
    pub thickness: i32,
}

impl Style {
    /// A large chart: grid, soft area, two-pixel line.
    pub fn large(line: Color) -> Style {
        Style { line, fill_top: 110, fill_bottom: 14, grid_y: 4, grid_x: 10, thickness: 2 }
    }

    /// A small chart in a list: no grid, one-pixel line.
    pub fn small(line: Color) -> Style {
        Style { line, fill_top: 90, fill_bottom: 10, grid_y: 0, grid_x: 0, thickness: 1 }
    }
}

/// Height of value `v` on an axis from 0 to `max` drawn `h` pixels tall,
/// in 1/256 of a pixel.
fn height_q8(v: u32, max: u32, h: i32) -> i32 {
    let v = v.min(max) as i64;
    (v * h as i64 * 256 / max.max(1) as i64) as i32
}

/// Draws the last samples of `hist` in `r`, from 0 at the bottom to `max`
/// at the top. `slots` samples fit across (the newest at the right edge);
/// `phase` (0 to [`ONE`]) slides them left by up to one step, so the chart
/// moves continuously between two samples.
pub fn draw<const N: usize>(
    c: &mut Canvas,
    r: Rect,
    hist: &History<N>,
    slots: usize,
    max: u32,
    phase: u32,
    style: Style,
) {
    if r.w < 4 || r.h < 4 || slots < 2 {
        return;
    }
    let old = c.set_clip(r.intersect(&c.clip()));
    // Step between two samples in 1/256 of a pixel.
    let step = ((r.w - 1) as i64 * 256 / (slots - 1) as i64).max(1);
    // How far the newest sample still sits right of the edge.
    let shift = step * (ONE - phase.min(ONE)) as i64 / ONE as i64;

    let grid = color::separator();
    for k in 1..style.grid_y {
        let y = r.y + (r.h * k as i32) / style.grid_y as i32;
        c.fill_rect_alpha(Rect::new(r.x, y, r.w, 1), grid, 160);
    }
    if style.grid_x > 0 {
        // Lines fixed to samples whose number is a multiple of grid_x, so
        // they travel with the data.
        let newest = hist.len();
        let mut back = newest % style.grid_x;
        while (back as i64) * step <= (r.w as i64) * 256 + shift {
            let x = r.right() - 1 - ((back as i64 * step - shift) >> 8) as i32;
            if x >= r.x && x < r.right() {
                c.fill_rect_alpha(Rect::new(x, r.y, 1, r.h), grid, 110);
            }
            back += style.grid_x;
        }
    }
    if hist.is_empty() {
        c.set_clip(old);
        return;
    }

    let bottom = r.bottom();
    let h = r.h - style.thickness;
    let mut prev: Option<i32> = None;
    for x in r.x..r.right() {
        // Distance back from the newest sample, in 1/256 of a step.
        let from_right = (r.right() - 1 - x) as i64 * 256 + shift;
        let pos = from_right * 256 / step;
        let (k, frac) = ((pos >> 8) as usize, (pos & 255) as i32);
        if k >= hist.len() {
            prev = None;
            continue;
        }
        let a = height_q8(hist.back(k), max, h);
        let b = if k + 1 < hist.len() { height_q8(hist.back(k + 1), max, h) } else { a };
        let top_q8 = a + (b - a) * frac / 256;
        // The area: alpha fading from the line down to the bottom.
        let top = bottom - (top_q8 >> 8);
        let span = (bottom - top).max(1);
        for y in top..bottom {
            let t = (bottom - y) as u32 * 256 / span as u32;
            let alpha = style.fill_bottom + (style.fill_top - style.fill_bottom) * t / 256;
            c.blend(x, y, style.line, alpha);
        }
        // The line: join this column to the previous one, with a soft
        // pixel at each end for the fraction.
        let y_q8 = (bottom << 8) - top_q8;
        let (lo, hi) = match prev {
            Some(p) => (p.min(y_q8), p.max(y_q8)),
            None => (y_q8, y_q8),
        };
        let first = lo >> 8;
        let last = (hi >> 8) + style.thickness - 1;
        for y in first..=last {
            let alpha = if y == first && hi - lo < 256 {
                255 - (lo & 255) as u32 / 2
            } else {
                255
            };
            c.blend(x, y, style.line, alpha);
        }
        c.blend(x, last + 1, style.line, ((hi & 255) as u32) / 2 + 40);
        prev = Some(y_q8);
    }
    c.set_clip(old);
}

/// A thin horizontal bar filled to `permille` (meters under a chart).
pub fn bar(c: &mut Canvas, r: Rect, permille: u32, fill: Color) {
    c.fill_round_rect(r, r.h / 2, color::nav_fill());
    let w = (r.w as i64 * permille.min(1000) as i64 / 1000) as i32;
    if w > 0 {
        c.fill_round_rect(Rect::new(r.x, r.y, w.max(r.h), r.h), r.h / 2, fill);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_newest() {
        let mut h = History::<4>::new();
        assert_eq!(h.last(), 0);
        for v in 1..=6 {
            h.push(v);
        }
        assert_eq!(h.len(), 4);
        assert_eq!([h.back(0), h.back(1), h.back(2), h.back(3), h.back(4)], [6, 5, 4, 3, 0]);
        assert_eq!(h.max(), 6);
    }

    #[test]
    fn nice_tops() {
        assert_eq!(nice_max(0, 1), 1);
        assert_eq!(nice_max(7, 1), 10);
        assert_eq!(nice_max(130, 1), 200);
        assert_eq!(nice_max(4_100, 1), 5_000);
        assert_eq!(nice_max(10, 1), 10);
        assert_eq!(nice_max(3, 1000), 1000);
    }
}
