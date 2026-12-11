//! Line icons. Each icon is a set of polylines on a 24x24 grid, drawn as
//! strokes 2 units wide with round caps and joins (the Lucide style, see
//! `icons`). A pixel's coverage comes from its distance to the nearest
//! polyline, so the strokes are anti-aliased at any size.

use crate::{Canvas, Color};

/// Polylines: a point count, then that many x, y pairs in 1/64 units.
#[derive(Clone, Copy)]
pub struct Icon(pub &'static [i16]);

/// The largest size `draw` supports, in pixels.
pub const MAX_SIZE: i32 = 64;

/// Sub-pixel units per pixel.
const SUB: i64 = 256;

impl Icon {
    /// Calls `f` with each segment's end points, in data units.
    fn segments(&self, mut f: impl FnMut(i64, i64, i64, i64)) {
        let d = self.0;
        let mut i = 0;
        while i < d.len() {
            let n = d[i] as usize;
            let pts = &d[i + 1..i + 1 + 2 * n];
            for k in 1..n {
                let (a, b) = (&pts[2 * (k - 1)..], &pts[2 * k..]);
                f(a[0] as i64, a[1] as i64, b[0] as i64, b[1] as i64);
            }
            if n == 1 {
                f(pts[0] as i64, pts[1] as i64, pts[0] as i64, pts[1] as i64);
            }
            i += 1 + 2 * n;
        }
    }
}

/// Squared distance from (px, py) to the segment a-b.
fn dist2(px: i64, py: i64, ax: i64, ay: i64, bx: i64, by: i64) -> i64 {
    let (dx, dy) = (bx - ax, by - ay);
    let (qx, qy) = (px - ax, py - ay);
    let len2 = dx * dx + dy * dy;
    let (cx, cy) = if len2 == 0 {
        (0, 0)
    } else {
        let t = (qx * dx + qy * dy).clamp(0, len2);
        (dx * t / len2, dy * t / len2)
    };
    let (ex, ey) = (qx - cx, qy - cy);
    ex * ex + ey * ey
}

/// Draws `icon` `size` pixels square with its top-left corner at (x, y).
pub fn draw(c: &mut Canvas, icon: Icon, x: i32, y: i32, size: i32, color: Color) {
    draw_weight(c, icon, x, y, size, color, 2);
}

/// Like `draw`, with the stroke `weight` in grid units (Lucide uses 2;
/// 1.5 looks lighter at large sizes: pass weights in halves, so 3 = 1.5).
pub fn draw_weight(
    c: &mut Canvas,
    icon: Icon,
    x: i32,
    y: i32,
    size: i32,
    color: Color,
    weight: i64,
) {
    let size = size.clamp(1, MAX_SIZE);
    let n = size as usize;
    // Nearest squared distance of each pixel centre, in sub-pixels².
    let mut best = [u32::MAX; (MAX_SIZE * MAX_SIZE) as usize];
    // Data units (1/64 of a grid unit, 24 grid units per icon) to sub-pixels.
    let scale = |v: i64| v * size as i64 * SUB / (24 * 64);
    // Half the stroke width in sub-pixels (weight 2 = 1 grid unit).
    let half = if weight == 2 { size as i64 * SUB / 24 } else { weight * size as i64 * SUB / 96 };
    let reach = half + SUB;
    icon.segments(|ax, ay, bx, by| {
        let (ax, ay, bx, by) = (scale(ax), scale(ay), scale(bx), scale(by));
        let x0 = ((ax.min(bx) - reach) / SUB).max(0);
        let x1 = ((ax.max(bx) + reach) / SUB + 1).min(size as i64);
        let y0 = ((ay.min(by) - reach) / SUB).max(0);
        let y1 = ((ay.max(by) + reach) / SUB + 1).min(size as i64);
        for py in y0..y1 {
            for px in x0..x1 {
                let d = dist2(px * SUB + SUB / 2, py * SUB + SUB / 2, ax, ay, bx, by)
                    .min(u32::MAX as i64) as u32;
                let slot = &mut best[py as usize * n + px as usize];
                if d < *slot {
                    *slot = d;
                }
            }
        }
    });
    for py in 0..n {
        for px in 0..n {
            let d2 = best[py * n + px];
            if d2 == u32::MAX {
                continue;
            }
            let d = (d2 as u64).isqrt() as i64;
            // Coverage falls from 1 to 0 over one pixel around the edge.
            let cover = (half + SUB / 2 - d).clamp(0, SUB);
            if cover > 0 {
                let a = (cover * 255 / SUB) as u32;
                c.blend(x + px as i32, y + py as i32, color, a);
            }
        }
    }
}
