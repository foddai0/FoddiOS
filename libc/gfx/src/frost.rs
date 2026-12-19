//! Frosted glass: blurs what is already drawn on a canvas inside a rounded
//! rectangle, so a translucent panel drawn over it afterwards reads as
//! glass instead of as a see-through sheet.
//!
//! The blur works on a small copy: the area is averaged down by [`SCALE`],
//! box-blurred twice there (close to a triangle filter) and stretched back
//! with bilinear interpolation. Every screen pixel is read once and written
//! once, so the cost grows with the area and not with the blur radius.
//! Integer math only; the caller lends the working memory.

use crate::{Canvas, Rect, round_rect_coverage};

/// One blur cell covers `SCALE` x `SCALE` pixels.
pub const SCALE: i32 = 4;
/// Box radius in cells of each of the two blur passes.
const RADIUS: i32 = 2;

const RB: u32 = 0x00ff_00ff;
const G: u32 = 0x0000_ff00;

/// Words of working memory [`frost`] needs for an area of `w` x `h` pixels.
pub fn scratch_len(w: i32, h: i32) -> usize {
    let (cw, ch) = ((w.max(0) + SCALE - 1) / SCALE, (h.max(0) + SCALE - 1) / SCALE);
    2 * cw as usize * ch as usize
}

/// Blurs the pixels of `c` inside the rounded rectangle `r` (and the
/// clip). Only pixels inside both are read, so the result never depends
/// on what lies outside the area being redrawn. Returns false, and draws
/// nothing, when `scratch` is shorter than [`scratch_len`] asks for.
pub fn frost(c: &mut Canvas, r: Rect, radius: i32, scratch: &mut [u32]) -> bool {
    let g = r.intersect(&c.clip);
    if g.is_empty() {
        return true;
    }
    let (cw, ch) = ((g.w + SCALE - 1) / SCALE, (g.h + SCALE - 1) / SCALE);
    let n = cw as usize * ch as usize;
    if scratch.len() < 2 * n {
        return false;
    }
    let (a, b) = scratch.split_at_mut(n);
    let b = &mut b[..n];

    // Average each cell.
    for cy in 0..ch {
        let (y0, y1) = (g.y + cy * SCALE, (g.y + (cy + 1) * SCALE).min(g.bottom()));
        for cx in 0..cw {
            let (x0, x1) = (g.x + cx * SCALE, (g.x + (cx + 1) * SCALE).min(g.right()));
            let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
            for y in y0..y1 {
                let row = y as usize * c.stride;
                for &p in &c.pixels[row + x0 as usize..row + x1 as usize] {
                    sr += (p >> 16) & 0xff;
                    sg += (p >> 8) & 0xff;
                    sb += p & 0xff;
                }
            }
            let count = ((y1 - y0) * (x1 - x0)) as u32;
            a[(cy * cw + cx) as usize] = (sr / count) << 16 | (sg / count) << 8 | (sb / count);
        }
    }

    for _ in 0..2 {
        box_pass(a, b, cw, ch, true);
        box_pass(b, a, cw, ch, false);
    }

    // Stretch back. Cell centres sit at SCALE / 2 pixels; positions are
    // in 1/256 of a cell.
    let step = 256 / SCALE;
    let pos = |d: i32, cells: i32| {
        let f = (d * step + step / 2 - 128).clamp(0, (cells - 1) * 256);
        ((f >> 8) as usize, (f & 255) as u32)
    };
    let whole = radius <= 0;
    for y in g.y..g.bottom() {
        let (cy, ty) = pos(y - g.y, ch);
        let top = cy * cw as usize;
        let bottom = (cy + 1).min(ch as usize - 1) * cw as usize;
        let row = y as usize * c.stride;
        for x in g.x..g.right() {
            let cov = if whole { 255 } else { round_rect_coverage(&r, radius, x, y) };
            if cov == 0 {
                continue;
            }
            let (cx, tx) = pos(x - g.x, cw);
            let cx1 = (cx + 1).min(cw as usize - 1);
            let up = lerp(a[top + cx], a[top + cx1], tx);
            let down = lerp(a[bottom + cx], a[bottom + cx1], tx);
            let v = lerp(up, down, ty);
            let p = &mut c.pixels[row + x as usize];
            let keep = *p & 0xff00_0000;
            *p = keep | if cov >= 255 { v } else { lerp(*p & 0x00ff_ffff, v, cov * 256 / 255) };
        }
    }
    true
}

/// `p` moved `t`/256 of the way to `q`, per colour channel.
#[inline]
fn lerp(p: u32, q: u32, t: u32) -> u32 {
    let s = 256 - t;
    let rb = (((p & RB) * s + (q & RB) * t) >> 8) & RB;
    let g = (((p & G) * s + (q & G) * t) >> 8) & G;
    rb | g
}

/// One box blur pass of radius [`RADIUS`] along rows (`rows`) or columns,
/// repeating the edge cells outwards.
fn box_pass(src: &[u32], dst: &mut [u32], w: i32, h: i32, rows: bool) {
    let (lines, len, line_step, step) = if rows { (h, w, w, 1) } else { (w, h, 1, w) };
    let width = (2 * RADIUS + 1) as u32;
    for l in 0..lines {
        let at = |i: i32| src[(l * line_step + i.clamp(0, len - 1) * step) as usize];
        let (mut sr, mut sg, mut sb) = (0u32, 0u32, 0u32);
        for k in -RADIUS..=RADIUS {
            let p = at(k);
            sr += (p >> 16) & 0xff;
            sg += (p >> 8) & 0xff;
            sb += p & 0xff;
        }
        for i in 0..len {
            dst[(l * line_step + i * step) as usize] =
                (sr / width) << 16 | (sg / width) << 8 | (sb / width);
            let (add, sub) = (at(i + RADIUS + 1), at(i - RADIUS));
            sr = sr + ((add >> 16) & 0xff) - ((sub >> 16) & 0xff);
            sg = sg + ((add >> 8) & 0xff) - ((sub >> 8) & 0xff);
            sb = sb + (add & 0xff) - (sub & 0xff);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas(px: &mut [u32], w: i32, h: i32) -> Canvas<'_> {
        Canvas::new(px, w, h, w as usize)
    }

    #[test]
    fn flat_colour_stays_flat() {
        let mut px = [0x0033_6699u32; 64 * 40];
        let mut scratch = [0u32; 2 * 16 * 10];
        let mut c = canvas(&mut px, 64, 40);
        assert!(frost(&mut c, Rect::new(0, 0, 64, 40), 12, &mut scratch));
        assert!(px.iter().all(|&p| p == 0x0033_6699));
    }

    #[test]
    fn hard_edge_becomes_a_ramp() {
        let (w, h) = (80, 24);
        let mut px = [0u32; 80 * 24];
        for y in 0..h {
            for x in 40..w {
                px[(y * w + x) as usize] = 0x00ff_ffff;
            }
        }
        let mut scratch = [0u32; 2 * 20 * 6];
        let mut c = canvas(&mut px, w, h);
        assert!(frost(&mut c, Rect::new(0, 0, w, h), 0, &mut scratch));
        let row = |x: i32| px[(12 * w + x) as usize] & 0xff;
        assert!(row(0) < 8 && row(79) > 247);
        assert!((90..166).contains(&row(40)), "middle is {}", row(40));
        // Never darker to the right: a smooth ramp.
        assert!((1..w).all(|x| row(x) >= row(x - 1)));
    }

    #[test]
    fn stays_inside_the_shape_and_the_clip() {
        let (w, h) = (64, 64);
        let mut px = [0u32; 64 * 64];
        for (i, p) in px.iter_mut().enumerate() {
            *p = if (i / 64 + i % 64) % 2 == 0 { 0x00ff_ffff } else { 0 };
        }
        let before = px;
        let mut scratch = [0u32; 512];
        let mut c = canvas(&mut px, w, h);
        c.set_clip(Rect::new(0, 0, 64, 40));
        assert!(frost(&mut c, Rect::new(8, 8, 48, 48), 24, &mut scratch));
        let at = |x: usize, y: usize| px[y * 64 + x];
        // Outside the rectangle, in its cut corner, and below the clip.
        assert_eq!(at(4, 20), before[20 * 64 + 4]);
        assert_eq!(at(9, 9), before[9 * 64 + 9]);
        assert_eq!(at(30, 45), before[45 * 64 + 30]);
        // Inside: the checkerboard is now grey.
        let v = at(30, 24) & 0xff;
        assert!((100..156).contains(&v), "inside is {v}");
    }

    #[test]
    fn refuses_short_scratch() {
        let mut px = [0x00ff_0000u32; 32 * 32];
        let mut scratch = [0u32; 16];
        let mut c = canvas(&mut px, 32, 32);
        assert!(!frost(&mut c, Rect::new(0, 0, 32, 32), 4, &mut scratch));
        assert_eq!(scratch_len(32, 32), 128);
    }
}
