//! A small software 3D renderer: flat-shaded convex polygons with a depth
//! buffer, distance haze and perspective, all in fixed point.
//!
//! World space: x to the east, y up, z to the north, in metres (16.16).
//! A heading of 0 looks north (+z) and grows clockwise seen from above.

use alloc::vec;
use alloc::vec::Vec;

use crate::fixed::{cos, isqrt, mul, sin};

#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct V3 {
    pub x: i32,
    pub y: i32,
    pub z: i32,
}

pub const fn v3(x: i32, y: i32, z: i32) -> V3 {
    V3 { x, y, z }
}

impl V3 {
    pub fn plus(self, o: V3) -> V3 {
        v3(self.x + o.x, self.y + o.y, self.z + o.z)
    }
    pub fn minus(self, o: V3) -> V3 {
        v3(self.x - o.x, self.y - o.y, self.z - o.z)
    }
    pub fn scale(self, k: i32) -> V3 {
        v3(mul(self.x, k), mul(self.y, k), mul(self.z, k))
    }
    pub fn dot(self, o: V3) -> i32 {
        ((self.x as i64 * o.x as i64 + self.y as i64 * o.y as i64 + self.z as i64 * o.z as i64)
            >> 16) as i32
    }
    pub fn cross(self, o: V3) -> V3 {
        let c = |a: i32, b: i32, c: i32, d: i32| {
            ((a as i64 * b as i64 - c as i64 * d as i64) >> 16) as i32
        };
        v3(c(self.y, o.z, self.z, o.y), c(self.z, o.x, self.x, o.z), c(self.x, o.y, self.y, o.x))
    }
    pub fn length(self) -> i32 {
        let s = self.x as i64 * self.x as i64
            + self.y as i64 * self.y as i64
            + self.z as i64 * self.z as i64;
        isqrt(s as u64) as i32
    }
    pub fn unit(self) -> V3 {
        let l = self.length().max(1) as i64;
        let n = |v: i32| (((v as i64) << 16) / l) as i32;
        v3(n(self.x), n(self.y), n(self.z))
    }
    /// Turned around the vertical axis by a heading.
    pub fn turned(self, heading: i32) -> V3 {
        let (s, c) = (sin(heading), cos(heading));
        v3(mul(self.x, c) + mul(self.z, s), self.y, mul(self.z, c) - mul(self.x, s))
    }
}

/// `0xRRGGBB` colours.
pub fn mix(a: u32, b: u32, t: u32) -> u32 {
    let t = t.min(256);
    let ch = |s: u32| ((((a >> s) & 0xff) * (256 - t) + ((b >> s) & 0xff) * t) >> 8) << s;
    ch(16) | ch(8) | ch(0)
}

/// A colour times a light colour (each channel 0..=255 means 0..=1) plus
/// nothing else: `scale(c, 0xffffff)` is `c`.
pub fn tint(c: u32, light: u32) -> u32 {
    let ch = |s: u32| ((((c >> s) & 0xff) * (((light >> s) & 0xff) + 1)) >> 8).min(255) << s;
    ch(16) | ch(8) | ch(0)
}

fn add_colour(a: u32, b: u32) -> u32 {
    let ch = |s: u32| (((a >> s) & 0xff) + ((b >> s) & 0xff)).min(255) << s;
    ch(16) | ch(8) | ch(0)
}

/// The light of the scene: a sun from one direction over an ambient sky.
#[derive(Clone, Copy)]
pub struct Light {
    /// Unit vector towards the sun.
    pub sun: V3,
    pub sun_colour: u32,
    pub ambient: u32,
}

impl Light {
    /// The colour of a surface with the given unit normal. Surfaces are
    /// lit on both faces.
    pub fn shade(&self, colour: u32, normal: V3) -> u32 {
        let d = normal.dot(self.sun);
        // A little light wraps around to the far side, as from the sky.
        let k = ((d + 0x4000).max(0) as i64 * 256 / 0x14000) as u32;
        let lit = add_colour(self.ambient, mix(0, self.sun_colour, k));
        tint(colour, lit)
    }
}

/// How a polygon is drawn.
#[derive(Clone, Copy)]
pub struct Style {
    pub colour: u32,
    /// 256 is opaque; less blends over what is there and leaves the depth
    /// as it was.
    pub alpha: u32,
    /// Pulls the polygon towards the eye in the depth test, in metres
    /// (16.16) at one metre of distance: for markings lying on a surface.
    pub lift: i32,
    /// False for things that glow (lamps): no haze is added.
    pub haze: bool,
}

impl Style {
    pub const fn solid(colour: u32) -> Style {
        Style { colour, alpha: 256, lift: 0, haze: true }
    }
    pub const fn lifted(colour: u32, lift: i32) -> Style {
        Style { colour, alpha: 256, lift, haze: true }
    }
}

const NEAR: i32 = 0x4000; // 0.25 m
/// Depth values are 2^44 / distance (distance in 16.16), so nearer is
/// larger and the nearest (0.25 m) is 2^30.
const DEPTH_ONE: i64 = 1 << 44;
/// Sub-pixel steps.
const SUB: i64 = 16;

pub struct Renderer {
    pub w: i32,
    pub h: i32,
    pub pixels: Vec<u32>,
    depth: Vec<u32>,
    eye: V3,
    yaw_sin: i32,
    yaw_cos: i32,
    pitch_sin: i32,
    pitch_cos: i32,
    /// Pixels per unit of x/z at distance one.
    pub focal: i32,
    pub haze_colour: u32,
    /// Where the haze starts and where nothing shows through any more.
    pub haze_from: i32,
    pub haze_to: i32,
    /// Polygons drawn in this frame.
    pub drawn: u32,
}

impl Renderer {
    pub fn new(w: i32, h: i32) -> Renderer {
        let n = (w * h) as usize;
        Renderer {
            w,
            h,
            pixels: vec![0; n],
            depth: vec![0; n],
            eye: V3::default(),
            yaw_sin: 0,
            yaw_cos: 0x10000,
            pitch_sin: 0,
            pitch_cos: 0x10000,
            focal: w * 7 / 10,
            haze_colour: 0,
            haze_from: 0,
            haze_to: i32::MAX,
            drawn: 0,
        }
    }

    /// Starts a frame seen from `eye`, looking along `heading`, tilted
    /// down by `pitch`.
    pub fn begin(&mut self, eye: V3, heading: i32, pitch: i32) {
        self.eye = eye;
        self.yaw_sin = sin(heading);
        self.yaw_cos = cos(heading);
        self.pitch_sin = sin(pitch);
        self.pitch_cos = cos(pitch);
        self.depth.fill(0);
        self.drawn = 0;
    }

    /// The screen row of the horizon (it may be off the screen).
    pub fn horizon(&self) -> i32 {
        // A far point at eye height is `tan(pitch)` above the centre.
        let t = (self.pitch_sin as i64 * self.focal as i64) / self.pitch_cos.max(1) as i64;
        self.h / 2 - t as i32
    }

    pub fn eye(&self) -> V3 {
        self.eye
    }

    /// A point in view space: x right, y up, z ahead.
    pub fn to_view(&self, p: V3) -> V3 {
        let d = p.minus(self.eye);
        let x = mul(d.x, self.yaw_cos) - mul(d.z, self.yaw_sin);
        let z = mul(d.x, self.yaw_sin) + mul(d.z, self.yaw_cos);
        let y = mul(d.y, self.pitch_cos) + mul(z, self.pitch_sin);
        let z = mul(z, self.pitch_cos) - mul(d.y, self.pitch_sin);
        v3(x, y, z)
    }

    /// Where a world point is on the screen, if it is in front of the eye.
    pub fn project(&self, p: V3) -> Option<(i32, i32)> {
        let v = self.to_view(p);
        if v.z < NEAR {
            return None;
        }
        let x = self.w / 2 + ((v.x as i64 * self.focal as i64) / v.z as i64) as i32;
        let y = self.h / 2 - ((v.y as i64 * self.focal as i64) / v.z as i64) as i32;
        Some((x, y))
    }

    /// The haze over a colour at a distance.
    pub fn hazed(&self, colour: u32, distance: i32) -> u32 {
        if distance <= self.haze_from {
            return colour;
        }
        let span = (self.haze_to - self.haze_from).max(1) as i64;
        let t = ((distance - self.haze_from) as i64 * 256 / span).min(256) as u32;
        // Ease in, so the haze does not start with an edge.
        mix(colour, self.haze_colour, t * (512 - t) / 256)
    }

    /// Draws a flat convex polygon given in world space.
    pub fn polygon(&mut self, points: &[V3], style: Style) {
        const MAX: usize = 12;
        let mut a = [V3::default(); MAX];
        let mut b = [V3::default(); MAX];
        let mut n = points.len().min(MAX - 5);
        let mut far = i32::MAX;
        for (i, &p) in points.iter().take(n).enumerate() {
            a[i] = self.to_view(p);
            far = far.min(a[i].z);
        }
        if far > self.haze_to && style.haze {
            return;
        }
        // Clip against the five sides of the view: the near plane, then
        // left, right, bottom and top (x * focal = +-z * w/2 and so on).
        let (hw, hh, f) = (self.w as i64 / 2 + 1, self.h as i64 / 2 + 1, self.focal as i64);
        let planes: [&dyn Fn(&V3) -> i64; 5] = [
            &|v| (v.z - NEAR) as i64,
            &|v| v.z as i64 * hw + v.x as i64 * f,
            &|v| v.z as i64 * hw - v.x as i64 * f,
            &|v| v.z as i64 * hh + v.y as i64 * f,
            &|v| v.z as i64 * hh - v.y as i64 * f,
        ];
        for plane in planes {
            let mut m = 0;
            for i in 0..n {
                let (p, q) = (a[i], a[(i + 1) % n]);
                let (dp, dq) = (plane(&p), plane(&q));
                if dp >= 0 {
                    b[m] = p;
                    m += 1;
                }
                if (dp < 0) != (dq < 0) {
                    // The point where the edge crosses the plane.
                    let t = |u: i32, v: i32| (u as i64 + ((v - u) as i64 * dp) / (dp - dq)) as i32;
                    b[m] = v3(t(p.x, q.x), t(p.y, q.y), t(p.z, q.z));
                    m += 1;
                }
            }
            if m < 3 {
                return;
            }
            n = m;
            a[..n].copy_from_slice(&b[..n]);
        }
        // To the screen: x and y in sixteenths of a pixel, and the depth.
        let mut sx = [0i64; MAX];
        let mut sy = [0i64; MAX];
        let mut sz = [0i64; MAX];
        let mut centre = 0i64;
        for i in 0..n {
            let z = a[i].z.max(NEAR) as i64;
            sx[i] = self.w as i64 * SUB / 2 + a[i].x as i64 * f * SUB / z;
            sy[i] = self.h as i64 * SUB / 2 - a[i].y as i64 * f * SUB / z;
            sz[i] = DEPTH_ONE / z;
            centre += z;
        }
        let distance = (centre / n as i64) as i32;
        let colour = if style.haze { self.hazed(style.colour, distance) } else { style.colour };
        self.drawn += 1;
        for i in 1..n - 1 {
            self.triangle(
                [(sx[0], sy[0], sz[0]), (sx[i], sy[i], sz[i]), (sx[i + 1], sy[i + 1], sz[i + 1])],
                colour,
                style,
            );
        }
    }

    fn triangle(&mut self, mut v: [(i64, i64, i64); 3], colour: u32, style: Style) {
        // The depth is linear over the screen: its change per sixteenth
        // of a pixel in x and y, with 12 more bits.
        let (x0, y0, z0) = v[0];
        let (ax, ay, az) = (v[1].0 - x0, v[1].1 - y0, v[1].2 - z0);
        let (bx, by, bz) = (v[2].0 - x0, v[2].1 - y0, v[2].2 - z0);
        let area = ax * by - ay * bx;
        if area == 0 {
            return;
        }
        let dzdx = ((az * by - bz * ay) << 12) / area;
        let dzdy = ((bz * ax - az * bx) << 12) / area;
        v.sort_unstable_by_key(|p| p.1);
        let [(xa, ya, _), (xb, yb, _), (xc, yc, _)] = v;
        // Rows whose centre (y + 0.5) is inside.
        let first = ((ya + SUB / 2 - 1).div_euclid(SUB)).max(0);
        let last = ((yc - SUB / 2 - 1).div_euclid(SUB)).min(self.h as i64 - 1);
        let lift = if style.lift != 0 {
            // A lift of `l` metres at one metre moves the depth of a point
            // at distance z as if it were z * (1 - l) away.
            style.lift as i64
        } else {
            0
        };
        for y in first..=last {
            let yc16 = y * SUB + SUB / 2;
            // The long edge a-c and the short edge of this half.
            let long = xa + (xc - xa) * (yc16 - ya) / (yc - ya).max(1);
            let short = if yc16 < yb {
                xa + (xb - xa) * (yc16 - ya) / (yb - ya).max(1)
            } else {
                xb + (xc - xb) * (yc16 - yb) / (yc - yb).max(1)
            };
            let (l, r) = if long < short { (long, short) } else { (short, long) };
            let from = ((l + SUB / 2 - 1).div_euclid(SUB)).max(0);
            let to = ((r - SUB / 2 - 1).div_euclid(SUB)).min(self.w as i64 - 1);
            if from > to {
                continue;
            }
            let mut z = (z0 << 12) + (from * SUB + SUB / 2 - x0) * dzdx + (yc16 - y0) * dzdy;
            let step = dzdx * SUB;
            let row = (y * self.w as i64) as usize;
            let px = &mut self.pixels[row + from as usize..=row + to as usize];
            let dp = &mut self.depth[row + from as usize..=row + to as usize];
            if style.alpha >= 256 {
                for (p, d) in px.iter_mut().zip(dp.iter_mut()) {
                    let zi = (z >> 12).clamp(1, u32::MAX as i64 / 2);
                    let test = zi + ((zi * lift) >> 16);
                    if test as u32 > *d {
                        *d = zi as u32;
                        *p = colour;
                    }
                    z += step;
                }
            } else {
                for (p, d) in px.iter_mut().zip(dp.iter()) {
                    let zi = (z >> 12).clamp(1, u32::MAX as i64 / 2);
                    let test = zi + ((zi * lift) >> 16);
                    if test as u32 > *d {
                        *p = mix(*p, colour, style.alpha);
                    }
                    z += step;
                }
            }
        }
    }

    /// A box-like solid from two rectangles of four points each (bottom
    /// and top, in the same order): the four sides and the top, shaded.
    pub fn prism(&mut self, bottom: [V3; 4], top: [V3; 4], colour: u32, light: &Light) {
        for i in 0..4 {
            let j = (i + 1) % 4;
            let quad = [bottom[i], bottom[j], top[j], top[i]];
            self.shaded(&quad, colour, light);
        }
        self.shaded(&top, colour, light);
    }

    /// A polygon shaded by its own normal.
    pub fn shaded(&mut self, points: &[V3], colour: u32, light: &Light) {
        let n = points[1].minus(points[0]).cross(points[2].minus(points[0])).unit();
        // Both faces are lit: turn the normal towards the eye.
        let n = if n.dot(self.eye.minus(points[0])) < 0 { n.scale(-0x10000) } else { n };
        self.polygon(points, Style::solid(light.shade(colour, n)));
    }

    /// Softens the staircase edges between colours: every pixel that
    /// differs clearly from a neighbour is blended a little with its four
    /// neighbours. Cheap, and enough for flat-shaded shapes.
    pub fn smooth_edges(&mut self, scratch: &mut Vec<u32>) {
        let (w, h) = (self.w as usize, self.h as usize);
        scratch.clear();
        scratch.extend_from_slice(&self.pixels);
        let luma = |c: u32| ((c >> 16) & 0xff) * 2 + ((c >> 8) & 0xff) * 5 + (c & 0xff);
        for y in 1..h - 1 {
            let row = y * w;
            for x in 1..w - 1 {
                let i = row + x;
                let c = scratch[i];
                let (l, r, u, d) = (scratch[i - 1], scratch[i + 1], scratch[i - w], scratch[i + w]);
                if c == l && c == r && c == u && c == d {
                    continue;
                }
                let lc = luma(c);
                let diff = |o: u32| luma(o).abs_diff(lc);
                if diff(l).max(diff(r)).max(diff(u)).max(diff(d)) < 96 {
                    continue;
                }
                let ch = |s: u32| {
                    let f = |v: u32| (v >> s) & 0xff;
                    ((f(c) * 4 + f(l) + f(r) + f(u) + f(d)) / 8) << s
                };
                self.pixels[i] = ch(16) | ch(8) | ch(0);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fixed::fx;

    #[test]
    fn nearer_polygons_hide_farther_ones() {
        let mut r = Renderer::new(64, 48);
        r.begin(v3(0, 0, 0), 0, 0);
        let wall = |z: i32| {
            [
                v3(fx(-30), fx(-30), fx(z)),
                v3(fx(30), fx(-30), fx(z)),
                v3(fx(30), fx(30), fx(z)),
                v3(fx(-30), fx(30), fx(z)),
            ]
        };
        r.polygon(&wall(10), Style::solid(0x00ff00));
        r.polygon(&wall(20), Style::solid(0xff0000));
        r.polygon(&wall(-10), Style::solid(0x0000ff));
        assert!(r.pixels.iter().all(|&p| p == 0x00ff00), "the near wall covers the view");
        assert_eq!(r.drawn, 2, "the wall behind the eye is not drawn");
        // A marking lying on the wall shows only when lifted.
        r.polygon(&wall(10), Style::solid(0xffffff));
        assert!(r.pixels.iter().all(|&p| p == 0x00ff00));
        r.polygon(&wall(10), Style::lifted(0xffffff, 0x100));
        assert!(r.pixels.iter().all(|&p| p == 0xffffff));
    }

    #[test]
    fn projection_and_haze() {
        let mut r = Renderer::new(200, 100);
        r.focal = 150;
        r.begin(v3(0, 0, 0), 0x4000, 0); // looking east
        assert_eq!(r.project(v3(fx(10), 0, 0)), Some((100, 50)));
        assert_eq!(r.project(v3(fx(-10), 0, 0)), None);
        // North is to the left when looking east.
        assert!(r.project(v3(fx(10), 0, fx(2))).unwrap().0 < 100);
        assert!(r.project(v3(fx(10), fx(2), 0)).unwrap().1 < 50);
        assert_eq!(r.horizon(), 50);
        r.haze_colour = 0x808080;
        r.haze_from = fx(100);
        r.haze_to = fx(200);
        assert_eq!(r.hazed(0xff0000, fx(50)), 0xff0000);
        assert_eq!(r.hazed(0xff0000, fx(250)), 0x808080);
        // Two triangles sharing an edge leave no gap and no overlap.
        r.begin(v3(0, 0, 0), 0, 0);
        r.pixels.fill(0);
        let (a, b, c, d) = (
            v3(fx(-1), fx(-1), fx(4)),
            v3(fx(1), fx(-1), fx(4)),
            v3(fx(1), fx(1), fx(4)),
            v3(fx(-1), fx(1), fx(4)),
        );
        let half = Style { colour: 0x404040, alpha: 128, lift: 0, haze: false };
        r.polygon(&[a, b, c], half);
        r.polygon(&[a, c, d], half);
        let covered = r.pixels.iter().filter(|&&p| p != 0).count();
        assert!(r.pixels.iter().all(|&p| p == 0 || p == 0x202020), "no pixel drawn twice");
        assert_eq!(covered, 75 * 75, "the square is 2 m at 4 m with focal 150: 75 px");
    }
}
