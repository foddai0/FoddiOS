//! Vector geometry and an anti-aliased rasterizer for GDI+ (`api/gdiplus.rs`).
//!
//! Shapes are lists of polygons in device pixels (`f32`; winrun is built
//! with soft floats, so this is plain arithmetic). Curves are flattened
//! into short lines; strokes become polygons (one per segment, plus round
//! joins and caps) filled with the non-zero rule. The filler samples each
//! pixel row at `SAMPLES` heights and covers the spans between crossings
//! exactly in the horizontal direction, which gives smooth edges at a low
//! cost; without anti-aliasing it samples pixel centres only.
//!
//! Written from the descriptions of scan conversion in the computer
//! graphics literature and Microsoft's documentation of GDI+ (fill modes,
//! pen alignment, line caps, dash styles).

use alloc::vec;
use alloc::vec::Vec;

pub type Pt = (f32, f32);

/// Sub-rows sampled per pixel row when anti-aliasing.
const SAMPLES: usize = 4;

pub fn sqrt(x: f32) -> f32 {
    foddi_math::sqrt(x as f64) as f32
}

pub fn floor(x: f32) -> i32 {
    let i = x as i32;
    if (i as f32) > x { i - 1 } else { i }
}

pub fn ceil(x: f32) -> i32 {
    -floor(-x)
}

fn sin_cos(deg: f32) -> (f32, f32) {
    let r = deg as f64 * core::f64::consts::PI / 180.0;
    (foddi_math::sin(r) as f32, foddi_math::cos(r) as f32)
}

// ---- Matrices --------------------------------------------------------------

/// An affine transform as GDI+ writes it: `[m11, m12, m21, m22, dx, dy]`,
/// so that `x' = m11 x + m21 y + dx` and `y' = m12 x + m22 y + dy`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Matrix(pub [f32; 6]);

impl Matrix {
    pub const IDENTITY: Matrix = Matrix([1.0, 0.0, 0.0, 1.0, 0.0, 0.0]);

    pub fn apply(&self, (x, y): Pt) -> Pt {
        let m = &self.0;
        (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
    }

    /// `self` then `next`.
    pub fn then(&self, next: &Matrix) -> Matrix {
        let (a, b) = (&self.0, &next.0);
        Matrix([
            a[0] * b[0] + a[1] * b[2],
            a[0] * b[1] + a[1] * b[3],
            a[2] * b[0] + a[3] * b[2],
            a[2] * b[1] + a[3] * b[3],
            a[4] * b[0] + a[5] * b[2] + b[4],
            a[4] * b[1] + a[5] * b[3] + b[5],
        ])
    }

    /// Combines `m` with `self`: GDI+'s `MatrixOrderPrepend` (0) applies
    /// `m` first, `MatrixOrderAppend` (1) after.
    pub fn combine(&mut self, m: &Matrix, append: bool) {
        *self = if append { self.then(m) } else { m.then(self) };
    }

    pub fn translation(dx: f32, dy: f32) -> Matrix {
        Matrix([1.0, 0.0, 0.0, 1.0, dx, dy])
    }

    pub fn scaling(sx: f32, sy: f32) -> Matrix {
        Matrix([sx, 0.0, 0.0, sy, 0.0, 0.0])
    }

    /// A rotation by `deg` degrees, clockwise on the screen (y down).
    pub fn rotation(deg: f32) -> Matrix {
        let (s, c) = sin_cos(deg);
        Matrix([c, s, -s, c, 0.0, 0.0])
    }

    pub fn det(&self) -> f32 {
        self.0[0] * self.0[3] - self.0[1] * self.0[2]
    }

    pub fn invert(&self) -> Option<Matrix> {
        let d = self.det();
        if d == 0.0 || d.is_nan() {
            return None;
        }
        let m = &self.0;
        let (a, b, c, e) = (m[3] / d, -m[1] / d, -m[2] / d, m[0] / d);
        Some(Matrix([a, b, c, e, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * e)]))
    }

    /// How much the transform scales lengths (for pen widths).
    pub fn scale(&self) -> f32 {
        sqrt(self.det().abs())
    }

    pub fn is_identity(&self) -> bool {
        *self == Matrix::IDENTITY
    }
}

// ---- Shapes ----------------------------------------------------------------

/// One figure of a path: its points (curves already flattened) and
/// whether it is closed.
#[derive(Clone, Debug, Default)]
pub struct Figure {
    pub pts: Vec<Pt>,
    pub closed: bool,
}

/// Points along the elliptical arc in the box (x, y, w, h), from angle
/// `start` through `sweep` degrees (clockwise, as GDI+ measures them).
pub fn arc(x: f32, y: f32, w: f32, h: f32, start: f32, sweep: f32, out: &mut Vec<Pt>) {
    let (rx, ry) = (w / 2.0, h / 2.0);
    let (cx, cy) = (x + rx, y + ry);
    let sweep = sweep.clamp(-360.0, 360.0);
    // About one segment per 2 pixels of arc, 4 to 256 segments.
    let len = (rx.abs() + ry.abs()) * sweep.abs() * 0.0175;
    let n = ((len / 2.0) as i32).clamp(4, 256);
    for i in 0..=n {
        let a = start + sweep * i as f32 / n as f32;
        // GDI+ angles are measured on the ellipse as if it were a circle
        // scaled to the box: the point is where the angle's ray meets it.
        let (s, c) = sin_cos(a);
        let (px, py) = if rx == ry || rx == 0.0 || ry == 0.0 {
            (c, s)
        } else {
            let t = sqrt(1.0 / ((c / rx) * (c / rx) + (s / ry) * (s / ry)));
            (c * t / rx, s * t / ry)
        };
        out.push((cx + rx * px, cy + ry * py));
    }
}

pub fn ellipse(x: f32, y: f32, w: f32, h: f32) -> Figure {
    let mut pts = Vec::new();
    arc(x, y, w, h, 0.0, 360.0, &mut pts);
    pts.pop();
    Figure { pts, closed: true }
}

/// Points of the cubic Bézier curve p0..p3, without p0.
pub fn bezier(p: [Pt; 4], out: &mut Vec<Pt>) {
    let d = |a: Pt, b: Pt| (a.0 - b.0).abs() + (a.1 - b.1).abs();
    let len = d(p[0], p[1]) + d(p[1], p[2]) + d(p[2], p[3]);
    let n = ((len / 3.0) as i32).clamp(4, 256);
    for i in 1..=n {
        let t = i as f32 / n as f32;
        let u = 1.0 - t;
        let (a, b, c, e) = (u * u * u, 3.0 * u * u * t, 3.0 * u * t * t, t * t * t);
        out.push((
            a * p[0].0 + b * p[1].0 + c * p[2].0 + e * p[3].0,
            a * p[0].1 + b * p[1].1 + c * p[2].1 + e * p[3].1,
        ));
    }
}

pub fn rectangle(x: f32, y: f32, w: f32, h: f32) -> Figure {
    Figure { pts: vec![(x, y), (x + w, y), (x + w, y + h), (x, y + h)], closed: true }
}

// ---- Strokes ---------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Cap {
    Flat,
    Square,
    Round,
}

#[derive(Clone, Debug)]
pub struct Stroke {
    pub width: f32,
    pub start: Cap,
    pub end: Cap,
    /// Dash and gap lengths in multiples of the width; empty for solid.
    pub dashes: Vec<f32>,
}

fn signed_area(p: &[Pt]) -> f32 {
    let mut a = 0.0;
    for i in 0..p.len() {
        let (x0, y0) = p[i];
        let (x1, y1) = p[(i + 1) % p.len()];
        a += x0 * y1 - x1 * y0;
    }
    a
}

/// Adds `p` to `out`, turned so that every polygon of a stroke winds the
/// same way (the non-zero rule then unites them).
fn push_oriented(out: &mut Vec<Vec<Pt>>, mut p: Vec<Pt>) {
    if signed_area(&p) < 0.0 {
        p.reverse();
    }
    out.push(p);
}

fn disc(out: &mut Vec<Vec<Pt>>, (x, y): Pt, r: f32) {
    let f = ellipse(x - r, y - r, 2.0 * r, 2.0 * r);
    push_oriented(out, f.pts);
}

/// Splits a polyline into its dashes.
fn dash(pts: &[Pt], pattern: &[f32], width: f32) -> Vec<Vec<Pt>> {
    let mut out = Vec::new();
    let lens: Vec<f32> = pattern.iter().map(|d| (d * width).max(0.5)).collect();
    let (mut k, mut left, mut on) = (0, lens[0], true);
    let mut cur = vec![pts[0]];
    for w in pts.windows(2) {
        let (a, b) = (w[0], w[1]);
        let seg = sqrt((b.0 - a.0) * (b.0 - a.0) + (b.1 - a.1) * (b.1 - a.1));
        let mut t0 = 0.0;
        while seg - t0 > left {
            t0 += left;
            let p = (a.0 + (b.0 - a.0) * t0 / seg, a.1 + (b.1 - a.1) * t0 / seg);
            if on {
                cur.push(p);
                out.push(core::mem::take(&mut cur));
            } else {
                cur = vec![p];
            }
            on = !on;
            k = (k + 1) % lens.len();
            left = lens[k];
        }
        left -= seg - t0;
        if on {
            cur.push(b);
        }
    }
    if on && cur.len() > 1 {
        out.push(cur);
    }
    out
}

/// The polygons that cover the stroke of `fig` (device coordinates).
pub fn stroke(fig: &Figure, s: &Stroke, out: &mut Vec<Vec<Pt>>) {
    let mut pts = fig.pts.clone();
    pts.dedup();
    if pts.len() < 2 {
        return;
    }
    let closed = fig.closed && pts.len() > 2;
    if closed {
        pts.push(pts[0]);
    }
    if !s.dashes.is_empty() {
        for part in dash(&pts, &s.dashes, s.width) {
            stroke(
                &Figure { pts: part, closed: false },
                &Stroke { dashes: Vec::new(), ..s.clone() },
                out,
            );
        }
        return;
    }
    // Thin lines are drawn one pixel wide, as GDI+ does.
    let hw = s.width.max(1.0) / 2.0;
    let n = pts.len();
    for i in 0..n - 1 {
        let (mut a, mut b) = (pts[i], pts[i + 1]);
        let (dx, dy) = (b.0 - a.0, b.1 - a.1);
        let len = sqrt(dx * dx + dy * dy);
        if len == 0.0 {
            continue;
        }
        let (ux, uy) = (dx / len * hw, dy / len * hw);
        if !closed && i == 0 && s.start == Cap::Square {
            a = (a.0 - ux, a.1 - uy);
        }
        if !closed && i == n - 2 && s.end == Cap::Square {
            b = (b.0 + ux, b.1 + uy);
        }
        let quad = vec![
            (a.0 - uy, a.1 + ux),
            (b.0 - uy, b.1 + ux),
            (b.0 + uy, b.1 - ux),
            (a.0 + uy, a.1 - ux),
        ];
        push_oriented(out, quad);
    }
    if hw > 0.75 {
        let joins = if closed { 0..n - 1 } else { 1..n - 1 };
        for i in joins {
            disc(out, pts[i], hw);
        }
    }
    if !closed {
        if s.start == Cap::Round {
            disc(out, pts[0], hw);
        }
        if s.end == Cap::Round {
            disc(out, pts[n - 1], hw);
        }
    }
}

// ---- Filling ---------------------------------------------------------------

struct Edge {
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    dir: i32,
}

/// Fills `polys` inside `clip` (x0, y0, x1, y1 in whole pixels): calls
/// `span(y, x, coverage)` for each row with the coverage (0..=255) of the
/// pixels from `x` on.
pub fn fill(
    polys: &[Vec<Pt>],
    even_odd: bool,
    aa: bool,
    clip: (i32, i32, i32, i32),
    mut span: impl FnMut(i32, i32, &[u8]),
) {
    let mut edges = Vec::new();
    let (mut minx, mut miny, mut maxx, mut maxy) = (f32::MAX, f32::MAX, f32::MIN, f32::MIN);
    for p in polys {
        for i in 0..p.len() {
            let (a, b) = (p[i], p[(i + 1) % p.len()]);
            minx = minx.min(a.0);
            maxx = maxx.max(a.0);
            miny = miny.min(a.1);
            maxy = maxy.max(a.1);
            if a.1 == b.1 || a.1.is_nan() || b.1.is_nan() {
                continue;
            }
            let e = if a.1 < b.1 {
                Edge { x0: a.0, y0: a.1, x1: b.0, y1: b.1, dir: 1 }
            } else {
                Edge { x0: b.0, y0: b.1, x1: a.0, y1: a.1, dir: -1 }
            };
            edges.push(e);
        }
    }
    if edges.is_empty() {
        return;
    }
    let x0 = (floor(minx) - 1).max(clip.0);
    let x1 = (floor(maxx) + 2).min(clip.2);
    let y0 = floor(miny).max(clip.1);
    let y1 = (floor(maxy) + 1).min(clip.3);
    if x0 >= x1 || y0 >= y1 {
        return;
    }
    let w = (x1 - x0) as usize;
    let mut acc = vec![0.0f32; w + 1];
    let mut cov = vec![0u8; w];
    let mut xs: Vec<(f32, i32)> = Vec::new();
    let samples = if aa { SAMPLES } else { 1 };
    let weight = 1.0 / samples as f32;
    for y in y0..y1 {
        acc.iter_mut().for_each(|a| *a = 0.0);
        let mut any = false;
        for s in 0..samples {
            let sy = y as f32 + (s as f32 + 0.5) * weight;
            xs.clear();
            for e in &edges {
                if e.y0 <= sy && sy < e.y1 {
                    let x = e.x0 + (e.x1 - e.x0) * (sy - e.y0) / (e.y1 - e.y0);
                    xs.push((x, e.dir));
                }
            }
            if xs.is_empty() {
                continue;
            }
            xs.sort_unstable_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(core::cmp::Ordering::Equal));
            let mut wind = 0;
            for i in 0..xs.len() {
                let before = if even_odd { wind & 1 != 0 } else { wind != 0 };
                wind += xs[i].1;
                let inside = if even_odd { wind & 1 != 0 } else { wind != 0 };
                if inside && !before {
                    // The span starts here; find where it ends.
                    let mut wj = wind;
                    let mut j = i + 1;
                    while j < xs.len() {
                        wj += xs[j].1;
                        let inside = if even_odd { wj & 1 != 0 } else { wj != 0 };
                        if !inside {
                            break;
                        }
                        j += 1;
                    }
                    let end = if j < xs.len() { xs[j].0 } else { xs[xs.len() - 1].0 };
                    cover(&mut acc, xs[i].0 - x0 as f32, end - x0 as f32, w, weight, aa);
                    any = true;
                }
            }
        }
        if !any {
            continue;
        }
        let (mut first, mut last) = (w, 0);
        for i in 0..w {
            let c = (acc[i] * 255.0 + 0.5) as i32;
            cov[i] = c.clamp(0, 255) as u8;
            if cov[i] != 0 {
                first = first.min(i);
                last = i + 1;
            }
        }
        if first < last {
            span(y, x0 + first as i32, &cov[first..last]);
        }
    }
}

/// Adds the span [a, b) of one sub-row to the row's coverage.
fn cover(acc: &mut [f32], a: f32, b: f32, w: usize, weight: f32, aa: bool) {
    let a = a.max(0.0);
    let b = b.min(w as f32);
    if b <= a {
        return;
    }
    if !aa {
        // Pixels whose centres are inside.
        let from = ceil(a - 0.5).max(0) as usize;
        let to = (ceil(b - 0.5).max(0) as usize).min(w);
        for c in acc.iter_mut().take(to).skip(from) {
            *c += 1.0;
        }
        return;
    }
    let (ia, ib) = (floor(a) as usize, floor(b) as usize);
    if ia == ib {
        acc[ia] += (b - a) * weight;
        return;
    }
    acc[ia] += (ia as f32 + 1.0 - a) * weight;
    for c in acc.iter_mut().take(ib).skip(ia + 1) {
        *c += weight;
    }
    if ib < acc.len() {
        acc[ib] += (b - ib as f32) * weight;
    }
}
