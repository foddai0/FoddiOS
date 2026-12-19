//! The world of the drive and how it is drawn: a coast road at dusk, with
//! low hills, the sea to the south, trees, the cars and the sky.

use alloc::vec::Vec;

use crate::fixed::{ONE, Rng, angle_diff, cos, fx, mul, sin};
use crate::fxf;
use crate::r3d::{Light, Renderer, Style, V3, mix, v3};
use crate::race::{Car, HALF_WIDTH, PLAYER, Race, Track};

/// The side of a ground square, in metres.
const CELL: i32 = 10;
const X0: i32 = -440;
const Z0: i32 = -420;
const NX: usize = 86;
const NZ: usize = 84;
const SEA_LEVEL: i32 = fxf!(-0.5);

fn hash(a: i32, b: i32) -> u32 {
    let mut h = (a as u32).wrapping_mul(0x9e37_79b1) ^ (b as u32).wrapping_mul(0x85eb_ca77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297a_2d39);
    h ^ (h >> 15)
}

/// Smooth noise over the plane, 0..ONE; x and z in 16.16, one lattice
/// step per unit.
fn noise(x: i32, z: i32) -> i32 {
    let (ix, iz) = (x >> 16, z >> 16);
    let ease = |t: i32| mul(mul(t, t), 3 * ONE - 2 * t);
    let (fx_, fz) = (ease(x & 0xffff), ease(z & 0xffff));
    let v = |a: i32, b: i32| (hash(a, b) & 0xffff) as i32;
    let top = v(ix, iz) + mul(v(ix + 1, iz) - v(ix, iz), fx_);
    let bottom = v(ix, iz + 1) + mul(v(ix + 1, iz + 1) - v(ix, iz + 1), fx_);
    top + mul(bottom - top, fz)
}

/// 0 below `from`, ONE above `to`, smooth between.
fn smooth(v: i32, from: i32, to: i32) -> i32 {
    let t = (((v - from) as i64) << 16) / ((to - from).max(1) as i64);
    let t = t.clamp(0, ONE as i64) as i32;
    mul(mul(t, t), 3 * ONE - 2 * t)
}

/// Where the land ends, as a z for each x.
fn coast(x: i32) -> i32 {
    fx(-172) + 16 * (noise(x / 80, fx(7)) - ONE / 2)
}

fn height(track: &Track, x: i32, z: i32) -> i32 {
    let d = track.distance(x, z);
    // Flat by the road, hills rising away from it.
    let rise = smooth(d, fx(22), fx(125));
    let hills = fx(3) + 34 * noise(x / 150, z / 150) + 9 * noise(x / 40, z / 40);
    // Low towards the sea, so the road looks out over it.
    let inland = smooth(z - coast(x), fx(10), fx(190));
    let land = mul(mul(rise, hills), ONE / 8 + mul(inland, ONE * 7 / 8));
    let sea = mul(smooth(coast(x) - z, fx(-6), fx(40)), smooth(d, fx(16), fx(34)));
    land + mul(fx(-7) - land, sea)
}

#[derive(Clone, Copy)]
struct Tree {
    at: V3,
    /// 0 an umbrella pine, 1 a cypress, 2 a bush.
    kind: u8,
    /// Its height in metres (16.16) and a number for small differences.
    size: i32,
    seed: u32,
}

pub struct World {
    heights: Vec<i32>,
    /// The two triangles of each ground square, already lit.
    colours: Vec<[u32; 2]>,
    /// Sea squares (20 m), by their corner.
    water: Vec<(i32, i32)>,
    trees: Vec<Tree>,
    pub light: Light,
    /// The heading where the sun sets.
    pub sun_heading: i32,
    road: [u32; 2],
    line: u32,
    kerb: [u32; 2],
}

const SUN_HEADING: i32 = 45_500; // west-south-west
const SUN_HEIGHT: i32 = 1_250; // about 7 degrees

impl World {
    pub fn new(track: &Track) -> World {
        let sun = v3(
            mul(sin(SUN_HEADING), cos(SUN_HEIGHT)),
            sin(SUN_HEIGHT),
            mul(cos(SUN_HEADING), cos(SUN_HEIGHT)),
        );
        let light = Light { sun, sun_colour: 0xffb880, ambient: 0x6a739c };
        let mut heights = Vec::with_capacity((NX + 1) * (NZ + 1));
        for j in 0..=NZ {
            for i in 0..=NX {
                heights.push(height(track, fx(X0 + i as i32 * CELL), fx(Z0 + j as i32 * CELL)));
            }
        }
        let h = |i: usize, j: usize| heights[j * (NX + 1) + i];
        let corner =
            |i: usize, j: usize| v3(fx(X0 + i as i32 * CELL), h(i, j), fx(Z0 + j as i32 * CELL));
        let mut colours = Vec::with_capacity(NX * NZ);
        for j in 0..NZ {
            for i in 0..NX {
                let quad = [corner(i, j), corner(i + 1, j), corner(i + 1, j + 1), corner(i, j + 1)];
                let mut pair = [0u32; 2];
                for (k, t) in [[0, 1, 2], [0, 2, 3]].iter().enumerate() {
                    let (a, b, c) = (quad[t[0]], quad[t[1]], quad[t[2]]);
                    let (cx, cy, cz) =
                        ((a.x + b.x + c.x) / 3, (a.y + b.y + c.y) / 3, (a.z + b.z + c.z) / 3);
                    let n = c.minus(a).cross(b.minus(a)).unit();
                    let n = if n.y < 0 { n.scale(-ONE) } else { n };
                    // Greens that change from patch to patch, drier on the
                    // heights, sand by the sea.
                    let patch = noise(cx / 28 + fx(3), cz / 28) as u32 >> 8;
                    let dry = noise(cx / 90, cz / 90 + fx(11)) as u32 >> 8;
                    let mut base = mix(0x62963c, 0x93b04c, patch);
                    base = mix(base, 0xa59a55, dry * 150 / 256);
                    let high = ((cy - fx(9)).clamp(0, fx(20)) / (fx(20) / 256)) as u32;
                    base = mix(base, 0x8f8468, high * 180 / 256);
                    let beach = smooth(cz - coast(cx), fx(34), fx(12));
                    let low = smooth(cy, fxf!(2.2), fxf!(0.4));
                    base = mix(base, 0xdcc391, (mul(beach, low) >> 8) as u32);
                    // A little difference between the two halves of a
                    // square gives the land its facets.
                    let facet = hash(i as i32 * 2 + k as i32, j as i32) & 31;
                    base = mix(base, 0x000000, facet);
                    pair[k] = light.shade(base, n);
                }
                colours.push(pair);
            }
        }
        let mut water = Vec::new();
        for j in (0..NZ).step_by(2) {
            for i in (0..NX).step_by(2) {
                let lowest = h(i, j).min(h(i + 2, j)).min(h(i, j + 2)).min(h(i + 2, j + 2));
                let lowest = lowest.min(h(i + 1, j + 1));
                if lowest < SEA_LEVEL {
                    water.push((X0 + i as i32 * CELL, Z0 + j as i32 * CELL));
                }
            }
        }
        // Trees: scattered near the road, never on it, on the sand or in
        // the sea.
        let mut rng = Rng::new(0x7ee5);
        let mut trees = Vec::new();
        let mut tries = 0;
        while trees.len() < 300 && tries < 6000 {
            tries += 1;
            let x = fx(X0 + 60)
                + (rng.below(((NX as i32 * CELL - 120) * 16) as u32) as i32) * (ONE / 16);
            let z = fx(Z0 + 200)
                + (rng.below(((NZ as i32 * CELL - 260) * 16) as u32) as i32) * (ONE / 16);
            let d = track.distance(x, z);
            if d < fx(11) || d > fx(120) || z < coast(x) + fx(22) {
                continue;
            }
            // Thinner far from the road, and in groves.
            let grove = noise(x / 60 + fx(40), z / 60);
            if d > fx(30) && grove < fxf!(0.45) && rng.below(4) != 0 {
                continue;
            }
            let y = height(track, x, z);
            let kind = match rng.below(100) {
                0..=44 => 0,
                45..=74 => 1,
                _ => 2,
            };
            let size = match kind {
                0 => fxf!(6.0) + rng.below(fxf!(3.5) as u32) as i32,
                1 => fxf!(7.0) + rng.below(fxf!(5.0) as u32) as i32,
                _ => fxf!(1.4) + rng.below(fxf!(1.2) as u32) as i32,
            };
            trees.push(Tree { at: v3(x, y, z), kind, size, seed: rng.bits() });
        }
        let up = v3(0, ONE, 0);
        World {
            heights,
            colours,
            water,
            trees,
            light,
            sun_heading: SUN_HEADING,
            road: [light.shade(0x5a5f6d, up), light.shade(0x545967, up)],
            line: light.shade(0xf2f0ea, up),
            kerb: [light.shade(0xd8433c, up), light.shade(0xf2f0ea, up)],
        }
    }

    fn corner(&self, i: usize, j: usize) -> V3 {
        v3(fx(X0 + i as i32 * CELL), self.heights[j * (NX + 1) + i], fx(Z0 + j as i32 * CELL))
    }

    pub fn tree_count(&self) -> usize {
        self.trees.len()
    }
}

/// Where the picture is taken from.
#[derive(Clone, Copy)]
pub struct View {
    pub eye: V3,
    pub heading: i32,
    pub pitch: i32,
}

/// The camera that follows a car: behind and above it, turning a little
/// later than the car does. `camera` is its heading, kept between frames.
pub fn chase(car: &Car, camera: &mut i32) -> View {
    let lag = angle_diff(car.heading, *camera);
    *camera = (*camera + lag / 7) & 0xffff;
    let back = fxf!(9.2);
    View {
        eye: v3(car.x - mul(sin(*camera), back), fxf!(3.5), car.z - mul(cos(*camera), back)),
        heading: *camera,
        pitch: 1_750,
    }
}

/// How much of the sunset's warmth a heading has: ONE towards the sun, 0
/// from a quarter turn away.
fn warmth(heading: i32) -> i32 {
    let off = angle_diff(heading, SUN_HEADING).abs();
    smooth(0x4800 - off, 0, 0x4800)
}

const WARM: [(i32, u32); 5] =
    [(0, 0xffc27e), (22, 0xf2906f), (70, 0xa86c98), (140, 0x46508f), (256, 0x121d47)];
const COOL: [(i32, u32); 5] =
    [(0, 0xc7a2b4), (22, 0x9c88b0), (70, 0x5d67a2), (140, 0x2e3d7c), (256, 0x0e1840)];

fn gradient(stops: &[(i32, u32); 5], t: i32) -> u32 {
    for k in 1..stops.len() {
        if t <= stops[k].0 {
            let (a, b) = (stops[k - 1], stops[k]);
            return mix(a.1, b.1, ((t - a.0) * 256 / (b.0 - a.0)) as u32);
        }
    }
    stops[4].1
}

fn sky(r: &mut Renderer, view: &View) {
    let (w, h) = (r.w, r.h);
    let horizon = r.horizon().clamp(0, h);
    // Headings per pixel column near the centre.
    let per_px = 10430 * 256 / r.focal.max(1);
    let column = |x: i32| view.heading + (((x - w / 2) * per_px) >> 8);
    let mut warm = Vec::with_capacity(w as usize);
    for x in 0..w {
        warm.push((warmth(column(x)) >> 8) as u32);
    }
    let tall = h * 3 / 4;
    for y in 0..horizon {
        let t = ((horizon - y) * 256 / tall).min(256);
        let (a, b) = (gradient(&COOL, t), gradient(&WARM, t));
        let row = &mut r.pixels[(y * w) as usize..((y + 1) * w) as usize];
        for (x, p) in row.iter_mut().enumerate() {
            *p = mix(a, b, warm[x]);
        }
    }
    // Long thin clouds, lit from below by the sun.
    for i in 0..9 {
        let hsh = hash(i, 311);
        let heading = (hsh & 0xffff) as i32;
        let up = 700 + ((hsh >> 16) % 3600) as i32;
        let cx = w / 2 + (angle_diff(heading, view.heading) * 256 / per_px.max(1));
        let cy = horizon - (up * 256 / per_px.max(1));
        let wide = w / 9 + ((hsh >> 8) % (w as u32 / 6)) as i32;
        let thick = h / 90 + ((hsh >> 24) % (h as u32 / 60 + 1)) as i32;
        for y in (cy - thick).max(0)..(cy + thick).min(horizon) {
            for x in (cx - wide).max(0)..(cx + wide).min(w) {
                let (dx, dy) = ((x - cx) * 256 / wide, (y - cy) * 256 / thick);
                let d = dx * dx + dy * dy;
                if d < 65536 {
                    let k = ((65536 - d) >> 8) as u32;
                    // Brighter on the under side.
                    let lit = mix(
                        0x6f5a8e,
                        0xffb58c,
                        warm[x as usize] * (160 + dy.max(0) as u32 / 3) / 256,
                    );
                    let i = (y * w + x) as usize;
                    r.pixels[i] = mix(r.pixels[i], lit, k * 170 / 256);
                }
            }
        }
    }
    // Stars, high up where the sky is dark.
    for i in 0..90 {
        let hsh = hash(i, 77);
        let heading = (hsh & 0xffff) as i32;
        let up = 2200 + ((hsh >> 16) % 9000) as i32;
        let x = w / 2 + (angle_diff(heading, view.heading) * 256 / per_px.max(1));
        let y = horizon - (up * 256 / per_px.max(1));
        if (0..w).contains(&x) && (0..horizon).contains(&y) {
            let t = ((horizon - y) * 256 / tall).min(256);
            let bright = ((t - 90).max(0) as u32 * (100 + (hsh >> 28) * 10) / 166).min(230);
            let i = (y * w + x) as usize;
            r.pixels[i] = mix(r.pixels[i], 0xffffff, bright);
        }
    }
    // The sun: a glow and a disc, low over the sea.
    let far = r.eye().plus(v3(
        mul(sin(SUN_HEADING), fx(4000)),
        mul(sin(SUN_HEIGHT), fx(4000)),
        mul(cos(SUN_HEADING), fx(4000)),
    ));
    if let Some((sx, sy)) = r.project(far) {
        let glow = h * 3 / 5;
        let disc = h / 22;
        for y in (sy - glow).max(0)..(sy + glow).min(horizon) {
            for x in (sx - glow).max(0)..(sx + glow).min(w) {
                let d2 = (x - sx) * (x - sx) + (y - sy) * (y - sy);
                if d2 >= glow * glow {
                    continue;
                }
                let i = (y * w + x) as usize;
                if d2 <= disc * disc {
                    r.pixels[i] = 0xfff3d2;
                } else if d2 <= (disc + 1) * (disc + 1) {
                    r.pixels[i] = mix(r.pixels[i], 0xfff3d2, 150);
                } else {
                    let d = crate::fixed::isqrt(d2 as u64) as i32;
                    let k = (glow - d) * 256 / glow;
                    r.pixels[i] =
                        mix(r.pixels[i], 0xffd49a, ((k * k * k) >> 16) as u32 * 200 / 256);
                }
            }
        }
    }
    // Far mountains inland, as two outlines against the sky.
    for (layer, colour, tall_px, step) in [(0, 0x6a5c90u32, 54, 520), (1, 0x4b4878, 30, 260)] {
        for x in 0..w {
            let heading = column(x) & 0xffff;
            // None over the sea (to the south).
            let land = smooth(angle_diff(heading, 0x8000).abs(), 0x1c00, 0x3400);
            let n = noise(heading * (ONE / step), fx(layer * 9))
                + noise(heading * (ONE / step) * 3, fx(layer * 9 + 4)) / 3;
            let top = mul(n, land) * tall_px / (ONE * 4 / 3) + mul(land, 5);
            let c = mix(colour, mix(0x9c88b0, 0xf2a57c, warm[x as usize]), 90);
            for y in (horizon - top).max(0)..horizon {
                r.pixels[(y * w + x) as usize] = c;
            }
        }
    }
    // Below the horizon: the haze, so the far ground fades into it.
    let haze = r.haze_colour;
    for y in horizon..h {
        r.pixels[(y * w) as usize..((y + 1) * w) as usize].fill(haze);
    }
}

fn ground(r: &mut Renderer, w: &World, view: &View) {
    let reach = (r.haze_to >> 16) + CELL;
    let (ex, ez) = (view.eye.x >> 16, view.eye.z >> 16);
    let lo = |e: i32, o: i32, n: usize| (((e - reach - o) / CELL).max(0) as usize).min(n);
    let hi = |e: i32, o: i32, n: usize| (((e + reach - o) / CELL + 1).max(0) as usize).min(n);
    for j in lo(ez, Z0, NZ)..hi(ez, Z0, NZ) {
        for i in lo(ex, X0, NX)..hi(ex, X0, NX) {
            let a = w.corner(i, j);
            let c = w.corner(i + 1, j + 1);
            let mid = r.to_view(v3((a.x + c.x) / 2, (a.y + c.y) / 2, (a.z + c.z) / 2));
            if mid.z < -fx(12) || mid.x.abs() > mid.z + fx(16) {
                continue;
            }
            let (b, d) = (w.corner(i + 1, j), w.corner(i, j + 1));
            let pair = w.colours[j * NX + i];
            r.polygon(&[a, b, c], Style::solid(pair[0]));
            r.polygon(&[a, c, d], Style::solid(pair[1]));
        }
    }
}

fn sea(r: &mut Renderer, w: &World, view: &View, ticks: u32) {
    let size = fx(2 * CELL);
    for &(x, z) in &w.water {
        let (x, z) = (fx(x), fx(z));
        let mid = r.to_view(v3(x + size / 2, SEA_LEVEL, z + size / 2));
        if mid.z < -fx(20) || mid.x.abs() > mid.z + fx(28) || mid.z > r.haze_to {
            continue;
        }
        // The water shimmers, and glitters under the sun.
        let beat = (ticks / 24) as i32;
        let shimmer = hash(x >> 16, (z >> 16) + beat * 7919) & 31;
        let mut colour = mix(0x2f6f9f, 0x3f86b4, shimmer * 6);
        let towards = crate::fixed::atan2(x + size / 2 - view.eye.x, z + size / 2 - view.eye.z);
        let off = angle_diff(towards, SUN_HEADING).abs();
        if off < 2600 {
            let k = ((2600 - off) as u32 * 256 / 2600) * (96 + shimmer * 5) / 256;
            colour = mix(colour, 0xffc890, k.min(230));
        }
        r.polygon(
            &[
                v3(x, SEA_LEVEL, z),
                v3(x + size, SEA_LEVEL, z),
                v3(x + size, SEA_LEVEL, z + size),
                v3(x, SEA_LEVEL, z + size),
            ],
            Style::solid(colour),
        );
    }
}

const ROAD_LIFT: i32 = 0x60;
const PAINT_LIFT: i32 = 0x120;
const SHADOW_LIFT: i32 = 0x1c0;

fn road(r: &mut Renderer, w: &World, track: &Track) {
    let n = track.len() as i32;
    let at = |i: i32, lateral: i32, y: i32| {
        let (x, z) = track.place(i, lateral);
        v3(x, y, z)
    };
    for i in 0..n {
        let p = track.pt(i);
        let mid = r.to_view(v3(p.x, 0, p.z));
        if mid.z < -fx(14) || mid.z > r.haze_to || mid.x.abs() > mid.z + fx(22) {
            continue;
        }
        let strip = |r: &mut Renderer, from: i32, to: i32, colour: u32, lift: i32| {
            r.polygon(
                &[at(i, from, 0), at(i, to, 0), at(i + 1, to, 0), at(i + 1, from, 0)],
                Style::lifted(colour, lift),
            );
        };
        strip(r, -HALF_WIDTH, HALF_WIDTH, w.road[(i as usize / 2) % 2], ROAD_LIFT);
        strip(r, -HALF_WIDTH + fxf!(0.3), -HALF_WIDTH + fxf!(0.55), w.line, PAINT_LIFT);
        strip(r, HALF_WIDTH - fxf!(0.55), HALF_WIDTH - fxf!(0.3), w.line, PAINT_LIFT);
        if i % 4 < 2 {
            strip(r, -fxf!(0.11), fxf!(0.11), w.line, PAINT_LIFT);
        }
        // Red and white kerbs through the bends.
        if p.curve.abs() > fxf!(0.007) {
            let c = w.kerb[(i % 2) as usize];
            strip(r, -HALF_WIDTH - fxf!(1.0), -HALF_WIDTH, c, PAINT_LIFT);
            strip(r, HALF_WIDTH, HALF_WIDTH + fxf!(1.0), c, PAINT_LIFT);
        }
    }
    // Street lamps along the road, already lit for the evening.
    for i in (3..n).step_by(7) {
        let p = track.pt(i);
        let mid = r.to_view(v3(p.x, 0, p.z));
        if mid.z < -fx(14) || mid.z > r.haze_to || mid.x.abs() > mid.z + fx(22) {
            continue;
        }
        let side = if (i / 7) % 2 == 0 { -1 } else { 1 };
        let c = |lateral: i32, dk: i32, y: i32| {
            let (x, z) = track.place(i, side * lateral);
            v3(x + mul(p.tx, dk), y, z + mul(p.tz, dk))
        };
        let (out, s) = (HALF_WIDTH + fxf!(2.4), fxf!(0.09));
        let tall = fxf!(6.0);
        r.prism(
            [c(out - s, -s, 0), c(out + s, -s, 0), c(out + s, s, 0), c(out - s, s, 0)],
            [c(out - s, -s, tall), c(out + s, -s, tall), c(out + s, s, tall), c(out - s, s, tall)],
            0x30364a,
            &w.light,
        );
        let reach = out - fxf!(2.6);
        r.prism(
            [
                c(reach, -s, tall - s),
                c(out, -s, tall - s),
                c(out, s, tall - s),
                c(reach, s, tall - s),
            ],
            [
                c(reach, -s, tall + s),
                c(out, -s, tall + s),
                c(out, s, tall + s),
                c(reach, s, tall + s),
            ],
            0x30364a,
            &w.light,
        );
        let l = fxf!(0.32);
        r.polygon(
            &[
                c(reach - l, -l, tall - 2 * s),
                c(reach + 2 * l, -l, tall - 2 * s),
                c(reach + 2 * l, l, tall - 2 * s),
                c(reach - l, l, tall - 2 * s),
            ],
            Style { colour: 0xffe7b0, alpha: 256, lift: 0, haze: false },
        );
        // Its light on the road.
        let mut pool = [V3::default(); 8];
        for (k, q) in pool.iter_mut().enumerate() {
            let a = k as i32 * 8192;
            *q = c(reach + mul(sin(a), fxf!(4.2)), mul(cos(a), fxf!(4.2)), 0);
        }
        r.polygon(
            &pool,
            Style { colour: 0xffc27a, alpha: 34, lift: PAINT_LIFT + 0x20, haze: true },
        );
    }
    // The start line: two rows of squares across the road.
    let p0 = *track.pt(0);
    let square = HALF_WIDTH / 4;
    for row in 0..2 {
        for col in 0..8 {
            let colour = if (row + col) % 2 == 0 { w.line } else { (w.road[0] / 2) & 0x7f7f7f };
            let corner = |c: i32, k: i32| {
                let (x, z) = track.place(0, -HALF_WIDTH + c * square);
                v3(x + mul(p0.tx, k * fxf!(0.9)), 0, z + mul(p0.tz, k * fxf!(0.9)))
            };
            r.polygon(
                &[
                    corner(col, row),
                    corner(col + 1, row),
                    corner(col + 1, row + 1),
                    corner(col, row + 1),
                ],
                Style::lifted(colour, PAINT_LIFT + 0x40),
            );
        }
    }
    // The arch over it.
    let post = |r: &mut Renderer, lateral: i32| {
        let c = |dl: i32, dk: i32, y: i32| {
            let (x, z) = track.place(0, lateral + dl);
            v3(x + mul(p0.tx, dk), y, z + mul(p0.tz, dk))
        };
        let s = fxf!(0.28);
        r.prism(
            [c(-s, -s, 0), c(s, -s, 0), c(s, s, 0), c(-s, s, 0)],
            [c(-s, -s, fxf!(6.4)), c(s, -s, fxf!(6.4)), c(s, s, fxf!(6.4)), c(-s, s, fxf!(6.4))],
            0x3a4152,
            &w.light,
        );
    };
    let side = HALF_WIDTH + fxf!(1.6);
    post(r, -side);
    post(r, side);
    let c = |lateral: i32, dk: i32, y: i32| {
        let (x, z) = track.place(0, lateral);
        v3(x + mul(p0.tx, dk), y, z + mul(p0.tz, dk))
    };
    let s = fxf!(0.22);
    r.prism(
        [
            c(-side, -s, fxf!(5.3)),
            c(side, -s, fxf!(5.3)),
            c(side, s, fxf!(5.3)),
            c(-side, s, fxf!(5.3)),
        ],
        [
            c(-side, -s, fxf!(6.4)),
            c(side, -s, fxf!(6.4)),
            c(side, s, fxf!(6.4)),
            c(-side, s, fxf!(6.4)),
        ],
        0x2f6fe6,
        &w.light,
    );
    // Squares along the arch, on both faces.
    let panel = side * 2 / 14;
    for k in 0..14 {
        if k % 2 == 1 {
            continue;
        }
        for face in [-s - 0x300, s + 0x300] {
            let l = -side + k * panel;
            r.polygon(
                &[
                    c(l, face, fxf!(5.55)),
                    c(l + panel, face, fxf!(5.55)),
                    c(l + panel, face, fxf!(6.15)),
                    c(l, face, fxf!(6.15)),
                ],
                Style::solid(0xf4f6fa),
            );
        }
    }
}

fn trees(r: &mut Renderer, w: &World) {
    let light = w.light;
    for t in &w.trees {
        let v = r.to_view(t.at);
        if v.z < -fx(6) || v.z > r.haze_to || v.x.abs() > v.z + fx(10) {
            continue;
        }
        let near = v.z < fx(170);
        let ring = |sides: i32, radius: i32, y: i32, turn: i32| {
            let mut pts = [V3::default(); 7];
            for (k, p) in pts.iter_mut().enumerate().take(sides as usize) {
                let a = turn + k as i32 * 65536 / sides;
                *p = v3(t.at.x + mul(sin(a), radius), t.at.y + y, t.at.z + mul(cos(a), radius));
            }
            pts
        };
        let turn = (t.seed & 0xffff) as i32;
        let shade = (t.seed >> 20) & 31;
        let trunk = |r: &mut Renderer, radius: i32, tall: i32| {
            let (b, tp) = (ring(4, radius, -fxf!(0.3), turn), ring(4, radius * 3 / 4, tall, turn));
            for k in 0..4 {
                let j = (k + 1) % 4;
                r.shaded(&[b[k], b[j], tp[j], tp[k]], 0x6b4a33, &light);
            }
        };
        // A cone (or a cup, upside down) of triangles from a ring to a tip.
        let cone = |r: &mut Renderer, sides: i32, radius: i32, y: i32, tip: i32, colour: u32| {
            let ring = ring(sides, radius, y, turn);
            let apex = v3(t.at.x, t.at.y + tip, t.at.z);
            for k in 0..sides as usize {
                let j = (k + 1) % sides as usize;
                r.shaded(&[ring[k], ring[j], apex], colour, &light);
            }
        };
        match t.kind {
            0 => {
                // Umbrella pine: a bare trunk under a wide flat crown.
                let tall = t.size;
                let wide = t.size * 11 / 20;
                if near {
                    trunk(r, fxf!(0.26), tall - fxf!(0.6));
                    cone(r, 6, wide, tall, tall - fxf!(1.3), mix(0x2c5a2e, 0x000000, shade));
                }
                cone(r, 6, wide, tall, tall + wide / 2, mix(0x3f7d3a, 0x55913f, shade * 6));
            }
            1 => {
                // Cypress: a dark narrow spire.
                if near {
                    trunk(r, fxf!(0.2), fxf!(1.2));
                }
                let wide = t.size / 8 + fxf!(0.35);
                cone(r, 5, wide, fxf!(1.0), t.size, mix(0x2a5a3c, 0x356b40, shade * 6));
                if near {
                    cone(r, 5, wide, fxf!(1.0), fxf!(0.4), 0x224a32);
                }
            }
            _ => {
                // Bush: low and round.
                cone(r, 5, t.size, t.size / 3, t.size * 5 / 4, mix(0x567f3a, 0x7a9440, shade * 6));
                cone(r, 5, t.size, t.size / 3, -fxf!(0.2), mix(0x44682f, 0x000000, shade));
            }
        }
    }
}

fn car(r: &mut Renderer, w: &World, car: &Car, stripes: bool) {
    let v = r.to_view(v3(car.x, 0, car.z));
    if v.z < -fx(5) || v.z > r.haze_to || v.x.abs() > v.z + fx(8) {
        return;
    }
    let (s, c) = (sin(car.heading), cos(car.heading));
    // A point of the car: x to its right, y up, z towards its nose.
    let p = |x: i32, y: i32, z: i32| {
        v3(car.x + mul(x, c) + mul(z, s), y, car.z - mul(x, s) + mul(z, c))
    };
    let light = &w.light;
    let body = car.colour;
    // Its shadow on the road.
    r.polygon(
        &[
            p(-fxf!(1.15), 0, -fxf!(2.45)),
            p(fxf!(1.15), 0, -fxf!(2.45)),
            p(fxf!(1.15), 0, fxf!(2.4)),
            p(-fxf!(1.15), 0, fxf!(2.4)),
        ],
        Style { colour: 0x0a0c18, alpha: 120, lift: SHADOW_LIFT, haze: true },
    );
    let rect =
        |x: i32, y: i32, z0: i32, z1: i32| [p(-x, y, z0), p(x, y, z0), p(x, y, z1), p(-x, y, z1)];
    // Wheels.
    for (x, z) in [(-1, -1), (1, -1), (-1, 1), (1, 1)] {
        let (xi, xo) = (x * fxf!(0.66), x * fxf!(0.99));
        let zc = z * fxf!(1.32);
        let (z0, z1) = (zc - fxf!(0.36), zc + fxf!(0.36));
        r.prism(
            [p(xi, 0, z0), p(xo, 0, z0), p(xo, 0, z1), p(xi, 0, z1)],
            [
                p(xi, fxf!(0.68), z0 + fxf!(0.08)),
                p(xo, fxf!(0.68), z0 + fxf!(0.08)),
                p(xo, fxf!(0.68), z1 - fxf!(0.08)),
                p(xi, fxf!(0.68), z1 - fxf!(0.08)),
            ],
            0x1a1c24,
            light,
        );
    }
    // The body: a long low block, the bonnet sloping to the nose.
    let low = fxf!(0.3);
    let belt = fxf!(0.82);
    r.prism(
        rect(fxf!(0.93), low, -fxf!(2.15), fxf!(0.85)),
        rect(fxf!(0.9), belt, -fxf!(2.1), fxf!(0.85)),
        body,
        light,
    );
    let nose_top = [
        p(-fxf!(0.9), belt, fxf!(0.85)),
        p(fxf!(0.9), belt, fxf!(0.85)),
        p(fxf!(0.84), fxf!(0.6), fxf!(2.12)),
        p(-fxf!(0.84), fxf!(0.6), fxf!(2.12)),
    ];
    r.prism(rect(fxf!(0.93), low, fxf!(0.85), fxf!(2.18)), nose_top, body, light);
    // The cabin: glass all round under a roof of the body's colour.
    let base = rect(fxf!(0.82), belt, -fxf!(1.45), fxf!(0.7));
    let top = rect(fxf!(0.66), fxf!(1.3), -fxf!(1.0), fxf!(0.12));
    for k in 0..4 {
        let j = (k + 1) % 4;
        r.shaded(
            &[base[k], base[j], top[j], top[k]],
            if k % 2 == 0 { 0x34496e } else { 0x263755 },
            light,
        );
    }
    r.shaded(&top, mix(body, 0xffffff, 26), light);
    // A wing on the boot.
    let wing = mix(body, 0x000000, 60);
    r.prism(
        rect(fxf!(0.88), fxf!(1.0), -fxf!(2.14), -fxf!(1.84)),
        rect(fxf!(0.88), fxf!(1.07), -fxf!(2.14), -fxf!(1.84)),
        wing,
        light,
    );
    for x in [-fxf!(0.6), fxf!(0.6)] {
        let post = |y: i32| {
            [
                p(x - fxf!(0.05), y, -fxf!(2.05)),
                p(x + fxf!(0.05), y, -fxf!(2.05)),
                p(x + fxf!(0.05), y, -fxf!(1.9)),
                p(x - fxf!(0.05), y, -fxf!(1.9)),
            ]
        };
        r.prism(post(belt), post(fxf!(1.0)), wing, light);
    }
    if stripes {
        // Two stripes from nose to tail.
        let paint = Style::lifted(light.shade(0xf4f6fa, v3(0, ONE, 0)), 0x380);
        for x in [-fxf!(0.36), fxf!(0.1)] {
            let (a, b) = (x, x + fxf!(0.26));
            r.polygon(
                &[
                    p(a, belt, fxf!(0.85)),
                    p(b, belt, fxf!(0.85)),
                    p(b, fxf!(0.6), fxf!(2.12)),
                    p(a, fxf!(0.6), fxf!(2.12)),
                ],
                paint,
            );
            r.polygon(
                &[
                    p(a, fxf!(1.3), -fxf!(1.0)),
                    p(b, fxf!(1.3), -fxf!(1.0)),
                    p(b, fxf!(1.3), fxf!(0.12)),
                    p(a, fxf!(1.3), fxf!(0.12)),
                ],
                paint,
            );
            r.polygon(
                &[
                    p(a, belt, -fxf!(2.1)),
                    p(b, belt, -fxf!(2.1)),
                    p(b, belt, -fxf!(1.45)),
                    p(a, belt, -fxf!(1.45)),
                ],
                paint,
            );
        }
    }
    // Lamps: red at the back (brighter when braking), pale at the front.
    let lamp = |r: &mut Renderer, x0: i32, x1: i32, z: i32, colour: u32, glow: bool| {
        r.polygon(
            &[
                p(x0, fxf!(0.52), z),
                p(x1, fxf!(0.52), z),
                p(x1, fxf!(0.72), z),
                p(x0, fxf!(0.72), z),
            ],
            Style { colour, alpha: 256, lift: 0x300, haze: !glow },
        );
    };
    let (rear, glow) = if car.braking { (0xff4034, true) } else { (0xa81c1c, false) };
    lamp(r, -fxf!(0.84), -fxf!(0.4), -fxf!(2.16), rear, glow);
    lamp(r, fxf!(0.4), fxf!(0.84), -fxf!(2.16), rear, glow);
    lamp(r, -fxf!(0.8), -fxf!(0.42), fxf!(2.19), 0xfff0c4, true);
    lamp(r, fxf!(0.42), fxf!(0.8), fxf!(2.19), 0xfff0c4, true);
}

/// Draws the whole picture into the renderer's pixels.
pub fn draw(r: &mut Renderer, w: &World, race: &Race, view: &View, scratch: &mut Vec<u32>) {
    r.begin(view.eye, view.heading, view.pitch);
    let k = (warmth(view.heading) >> 8) as u32;
    r.haze_colour = mix(0xa590b2, 0xeaa583, k);
    r.haze_from = fx(60);
    r.haze_to = fx(430);
    sky(r, view);
    ground(r, w, view);
    sea(r, w, view, race.ticks + (crate::race::COUNTDOWN_TICKS - race.countdown) as u32);
    road(r, w, &race.track);
    trees(r, w);
    // The player's car last, so its shadow lies over the others'.
    for (i, c) in race.cars.iter().enumerate() {
        if i != PLAYER {
            car(r, w, c, false);
        }
    }
    car(r, w, &race.cars[PLAYER], true);
    r.smooth_edges(scratch);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::race::Pace;

    #[test]
    fn the_world_is_built_and_drawn() {
        let race = Race::new(Pace::Calm, 3, 1);
        let w = World::new(&race.track);
        assert!(w.tree_count() > 150, "{} trees", w.tree_count());
        assert!(w.water.len() > 100, "{} sea squares", w.water.len());
        // The ground is flat under the road and its verges.
        for i in 0..race.track.len() as i32 {
            for lateral in [-fx(15), 0, fx(15)] {
                let (x, z) = race.track.place(i, lateral);
                assert_eq!(height(&race.track, x, z), 0, "point {i}");
            }
        }
        let mut r = Renderer::new(320, 180);
        let mut camera = race.player().heading;
        let view = chase(race.player(), &mut camera);
        draw(&mut r, &w, &race, &view, &mut Vec::new());
        assert!(r.drawn > 300, "{} polygons", r.drawn);
        // Sky at the top, road at the bottom, the player's car between.
        let px = |x: i32, y: i32| r.pixels[(y * 320 + x) as usize];
        let red = |c: u32| (c >> 16) & 0xff;
        let blue = |c: u32| c & 0xff;
        assert!(blue(px(10, 2)) > red(px(10, 2)), "dark blue sky: {:06x}", px(10, 2));
        let road = px(160, 176);
        assert!(red(road).abs_diff(blue(road)) < 40, "grey road: {road:06x}");
        assert!((100..170).any(|y| blue(px(160, y)) > red(px(160, y)) + 90), "the blue car");
    }
}
