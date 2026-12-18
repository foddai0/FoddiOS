//! Moving wallpapers (ADR-0063): the aurora, curtains of light
//! over a night sky, and the currents, soft lights drifting through each
//! other. Both take their colours from the current theme.
//!
//! An aurora curtain is a ribbon across the screen whose lower edge follows
//! slow waves. It is brightest at that edge, fades out upwards in rays of
//! uneven height and quickly downwards, and brighter stretches travel along
//! it. The colour shifts from one of the theme's lights at the edge to the
//! next one at the top.
//!
//! Cost: a picture is evaluated on a coarse grid (one sample every [`CELL`]
//! pixels each way) and upsampled bilinearly in 10-bit colour, dithered
//! down to 8 bits, so a 1920 x 1080 frame needs about 33,000 samples and
//! one interpolation per pixel. Only the rows of the canvas's clip are
//! drawn. Everything is integer arithmetic and the stack use stays under
//! 24 KiB. Time is in milliseconds; the waves take minutes to come round,
//! so a few frames per second look smooth.

use crate::ui::color;
use crate::{Canvas, Color, Rect};

/// Grid step in pixels on a full screen.
pub const CELL: i32 = 8;

/// The grid step for a picture `w` pixels wide: [`CELL`] on a screen,
/// finer on the small pictures in Settings so they stay smooth.
fn cell_for(w: i64) -> i64 {
    (w / 150).clamp(1, CELL as i64)
}
/// The widest screen drawn (wider ones repeat the last column).
const MAX_W: i32 = 4096;
const MAX_COLS: usize = (MAX_W / CELL) as usize + 2;
/// Full turn of a phase.
const TURN: i64 = 65536;
/// Fixed-point one.
const ONE: i64 = 1024;

/// Time between frames of a moving wallpaper, when the computer keeps up.
pub const FRAME_MS: u64 = 125;

/// sin(2π · p / TURN) in 1/1024 steps (Bhaskara I's approximation, within
/// 0.2% of the real sine, which is plenty for light).
pub fn sin(p: i64) -> i64 {
    let p = p.rem_euclid(TURN);
    let half = TURN / 2;
    let (q, sign) = if p < half { (p, 1) } else { (p - half, -1) };
    // u = q / half in [0, 1); v = u (1 - u); sin = 16 v / (5 - 4 v).
    let v = q * (half - q); // v * half²
    let h2 = half * half;
    sign * 16 * v * ONE / (5 * h2 - 4 * v)
}

/// A fixed pseudo-random value in 0..1024 for lattice point `i`.
fn lattice(i: i64, seed: u32) -> i64 {
    let mut h = (i as u32).wrapping_mul(0x9e37_79b1) ^ seed.wrapping_mul(0x85eb_ca77);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2c1b_3c6d);
    h ^= h >> 12;
    (h & 1023) as i64
}

/// Smooth noise in 0..1024 along a line; `p` is in 1/1024 of a lattice step.
fn noise(p: i64, seed: u32) -> i64 {
    let (i, f) = (p.div_euclid(ONE), p.rem_euclid(ONE));
    let s = f * f * (3 * ONE - 2 * f) / (ONE * ONE);
    let (a, b) = (lattice(i, seed), lattice(i + 1, seed));
    a + (b - a) * s / ONE
}

/// One curtain of light. Lengths are fractions of the screen height and
/// frequencies are waves across the screen width, both in 1/1024.
struct Curtain {
    /// Height of the lower edge at the middle of the screen.
    base: i64,
    /// How much lower the edge is at the right side than at the left.
    tilt: i64,
    /// How far the edge waves up and down.
    amp: i64,
    /// How far the light reaches above the edge.
    thick: i64,
    /// Two waves for the edge (frequency, speed in phase per second, phase).
    w1: (i64, i64, i64),
    w2: (i64, i64, i64),
    /// The wave of brighter stretches along the curtain.
    swell: (i64, i64, i64),
    /// Rays across the screen, and how fast they drift (1/1024 ray per second).
    rays: i64,
    drift: i64,
    /// Peak strength (0..1024) and the light it starts from.
    strength: i64,
    light: usize,
}

const CURTAINS: [Curtain; 3] = [
    Curtain {
        base: 520,
        tilt: -260,
        amp: 120,
        thick: 430,
        w1: (900, 170, 0),
        w2: (2300, -260, 21000),
        swell: (700, 230, 9000),
        rays: 34,
        drift: 90,
        strength: 960,
        light: 0,
    },
    Curtain {
        base: 700,
        tilt: 180,
        amp: 90,
        thick: 360,
        w1: (1300, -210, 40000),
        w2: (2900, 310, 7000),
        swell: (1100, -280, 30000),
        rays: 46,
        drift: -130,
        strength: 780,
        light: 1,
    },
    Curtain {
        base: 330,
        tilt: 220,
        amp: 80,
        thick: 300,
        w1: (800, 130, 15000),
        w2: (2100, -190, 52000),
        swell: (900, 170, 47000),
        rays: 26,
        drift: 60,
        strength: 600,
        light: 2,
    },
];

/// A wallpaper's colours: the sky's top and bottom and three lights.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    pub sky: [Color; 2],
    pub lights: [Color; 3],
    /// Draw stars (dark skies only).
    pub stars: bool,
}

impl Palette {
    /// The current theme's colours.
    pub fn current() -> Palette {
        Palette {
            sky: color::aurora_sky(),
            lights: color::aurora_lights(),
            stars: !color::is_light(),
        }
    }
}

/// 10-bit channels packed as r << 20 | g << 10 | b.
fn pack10(px: [i64; 3]) -> u32 {
    let c = |v: i64| v.clamp(0, 1023) as u32;
    c(px[0]) << 20 | c(px[1]) << 10 | c(px[2])
}

fn ch10(c: Color) -> [i64; 3] {
    [c.r() as i64 * 1023 / 255, c.g() as i64 * 1023 / 255, c.b() as i64 * 1023 / 255]
}

/// Moves `px` towards `light` by `a` (0..1024).
fn shine(px: &mut [i64; 3], light: [i64; 3], a: i64) {
    for k in 0..3 {
        px[k] += (light[k] - px[k]) * a / ONE;
    }
}

/// The sky's colour at height `ty` (0..1024 down the screen).
fn sky_at(sky: &[[i64; 3]; 2], ty: i64) -> [i64; 3] {
    [0, 1, 2].map(|k| sky[0][k] + (sky[1][k] - sky[0][k]) * ty / ONE)
}

/// Per column of the grid and curtain: edge height (pixels), thickness
/// (pixels) and brightness (0..1024).
#[derive(Clone, Copy, Default)]
struct Column {
    edge: i16,
    thick: i16,
    bright: i16,
}

/// Paints the aurora at time `t_ms` on the rectangle `r` of `c` (usually
/// the whole screen), within the canvas's clip.
pub fn paint(c: &mut Canvas, r: Rect, t_ms: u64, pal: &Palette) {
    let (w, h) = (r.w.clamp(1, MAX_W) as i64, r.h.max(1) as i64);
    let cell = cell_for(w);
    let cols = ((w + cell - 1) / cell + 2) as usize;
    let t = t_ms as i64;
    // Phase advanced by `speed` per second at time t.
    let phase = |speed: i64| t * speed * 2 / 1000;

    let mut column = [[Column::default(); 3]; MAX_COLS];
    for (i, col) in column.iter_mut().enumerate().take(cols) {
        let x = (i as i64 * cell).min(w);
        // x across the screen, 0..1024.
        let fx = x * ONE / w;
        for (k, cur) in CURTAINS.iter().enumerate() {
            let wave = |(f, s, p): (i64, i64, i64)| sin(fx * f / ONE * TURN / ONE + phase(s) + p);
            let edge = cur.base * ONE + cur.tilt * (fx - ONE / 2)
                - cur.amp * (wave(cur.w1) * 6 + wave(cur.w2) * 4) / 10;
            // Brighter stretches travel along the curtain.
            let swell = (ONE + wave(cur.swell)) / 2;
            let swell = ONE * 40 / 100 + swell * swell / ONE * 60 / 100;
            // Rays: uneven columns of light, wide ones broken up by fine ones.
            let at = fx * cur.rays + t * cur.drift / 1000;
            let seed = k as u32 * 7 + 1;
            let ray = (noise(at, seed) * 2 + noise(at * 3 + 400, seed + 1)) / 3;
            let bright = swell * (ONE * 55 / 100 + ray * 45 / 100) / ONE;
            let thick = cur.thick * (ONE * 45 / 100 + ray * 55 / 100) / ONE;
            col[k] = Column {
                edge: (edge * h / (ONE * ONE)) as i16,
                thick: (thick * h / ONE).max(8) as i16,
                bright: (bright * cur.strength / ONE) as i16,
            };
        }
    }

    let sky = [ch10(pal.sky[0]), ch10(pal.sky[1])];
    let lights = pal.lights.map(ch10);
    // One grid sample: sky, then each curtain blended over it.
    let sample = |i: usize, y: i64| -> u32 {
        let col = &column[i];
        let ty = (y * ONE / h).clamp(0, ONE);
        let mut px = sky_at(&sky, ty);
        // A wide, faint haze of the first light rising from the horizon.
        if ty > ONE / 2 {
            let f = (ty - ONE / 2) * 2;
            shine(&mut px, lights[0], f * f / ONE * 20 / 100);
        }
        for (k, cur) in CURTAINS.iter().enumerate() {
            let cc = col[k];
            let bright = cc.bright as i64;
            let d = y - cc.edge as i64;
            // A soft glow around the curtain, both ways.
            let glow = h * 35 / 100;
            if d.abs() < glow {
                let f = ONE - d.abs() * ONE / glow;
                shine(&mut px, lights[cur.light], f * f / ONE * bright / ONE * 22 / 100);
            }
            let thick = cc.thick as i64;
            // Up from the edge: a long fade; down: a short one.
            let (dist, reach) = if d <= 0 { (-d, thick) } else { (d, thick / 6 + 6) };
            if dist >= reach {
                continue;
            }
            let f = ONE - dist * ONE / reach;
            // A bright rim at the edge over a long, soft tail.
            let f2 = f * f / ONE;
            let a = (f2 * f2 / ONE * 50 + f2 * 28 + f * 22) / 100 * bright / ONE;
            // The light shifts to the next colour towards the top.
            let up = if d < 0 { dist * ONE / reach } else { 0 };
            let (lo, hi) = (lights[cur.light], lights[(cur.light + 1) % 3]);
            shine(&mut px, [0, 1, 2].map(|k| lo[k] + (hi[k] - lo[k]) * up / ONE), a);
        }
        pack10(px)
    };
    upsample(c, r, cell as i32, cols, pal.stars, sample);
}

/// A light of the currents: where its centre moves (centre and reach of
/// both axes, in 1/1024 of the screen), how fast (phase per second and
/// starting phase for each axis), its radius in 1/1024 of the screen's
/// height, its strength and its colour.
struct Drift {
    x: (i64, i64),
    y: (i64, i64),
    sx: (i64, i64),
    sy: (i64, i64),
    radius: i64,
    strength: i64,
    light: usize,
}

const DRIFTS: [Drift; 5] = [
    Drift {
        x: (300, 260),
        y: (760, 200),
        sx: (210, 0),
        sy: (170, 9000),
        radius: 900,
        strength: 492,
        light: 0,
    },
    Drift {
        x: (760, 240),
        y: (300, 220),
        sx: (-160, 20000),
        sy: (230, 40000),
        radius: 760,
        strength: 420,
        light: 1,
    },
    Drift {
        x: (560, 380),
        y: (560, 260),
        sx: (130, 33000),
        sy: (-190, 5000),
        radius: 640,
        strength: 384,
        light: 2,
    },
    Drift {
        x: (160, 200),
        y: (220, 180),
        sx: (-240, 50000),
        sy: (150, 28000),
        radius: 560,
        strength: 312,
        light: 2,
    },
    Drift {
        x: (880, 200),
        y: (860, 160),
        sx: (180, 12000),
        sy: (-140, 61000),
        radius: 620,
        strength: 360,
        light: 1,
    },
];

/// Paints the currents at time `t_ms` on the rectangle `r` of `c`: large
/// soft lights of the theme drifting slowly through each other.
pub fn paint_currents(c: &mut Canvas, r: Rect, t_ms: u64, pal: &Palette) {
    let (w, h) = (r.w.clamp(1, MAX_W) as i64, r.h.max(1) as i64);
    let cell = cell_for(w);
    let cols = ((w + cell - 1) / cell + 2) as usize;
    let t = t_ms as i64;
    let at = |(mid, reach): (i64, i64), (speed, start): (i64, i64), size: i64| {
        (mid * ONE + reach * sin(t * speed * 2 / 1000 + start)) * size / (ONE * ONE)
    };
    // Centre (pixels) and squared radius of each light now.
    let lights_now = DRIFTS.map(|d| {
        let rad = d.radius * h / ONE;
        (at(d.x, d.sx, w), at(d.y, d.sy, h), (rad * rad).max(1))
    });
    let sky = [ch10(pal.sky[0]), ch10(pal.sky[1])];
    let lights = pal.lights.map(ch10);
    let sample = |i: usize, y: i64| -> u32 {
        let x = (i as i64 * cell).min(w);
        let mut px = sky_at(&sky, (y * ONE / h).clamp(0, ONE));
        for (d, &(cx, cy, r2)) in DRIFTS.iter().zip(&lights_now) {
            let d2 = (x - cx) * (x - cx) + (y - cy) * (y - cy);
            if d2 >= r2 {
                continue;
            }
            // Falloff (1 - d²/r²)².
            let f = ONE - d2 * ONE / r2;
            shine(&mut px, lights[d.light], f * f / ONE * d.strength / ONE);
        }
        pack10(px)
    };
    upsample(c, r, cell as i32, cols, false, sample);
}

/// Paints the sky alone on the rectangle `r` of `c`: a smooth gradient
/// with a faint haze of the first light towards the bottom.
pub fn paint_sky(c: &mut Canvas, r: Rect, pal: &Palette) {
    let (w, h) = (r.w.clamp(1, MAX_W) as i64, r.h.max(1) as i64);
    let cell = cell_for(w);
    let cols = ((w + cell - 1) / cell + 2) as usize;
    let sky = [ch10(pal.sky[0]), ch10(pal.sky[1])];
    let light = ch10(pal.lights[0]);
    let sample = |_: usize, y: i64| -> u32 {
        let ty = (y * ONE / h).clamp(0, ONE);
        let mut px = sky_at(&sky, ty);
        shine(&mut px, light, ty * ty / ONE * 18 / 100);
        pack10(px)
    };
    upsample(c, r, cell as i32, cols, false, sample);
}

/// Fills `r` (within the clip) from a picture sampled every `cell`
/// pixels: `sample(column, y)` gives the 10-bit colour of grid column
/// `column` at pixel row `y` of `r`. `cols` is the number of grid columns.
fn upsample(
    c: &mut Canvas,
    r: Rect,
    cell: i32,
    cols: usize,
    stars: bool,
    sample: impl Fn(usize, i64) -> u32,
) {
    let area = c.clip().intersect(&r);
    if area.is_empty() {
        return;
    }
    let h = r.h.max(1) as i64;
    let step = cell as i64;
    let mut rows = [[0u32; MAX_COLS]; 2];
    let mut row_y = [i64::MIN; 2];
    let mut line = [[0i32; 3]; MAX_COLS];
    let mut out = [0u32; 256];
    for cy in area.y..area.bottom() {
        let y = (cy - r.y) as i64;
        let gy = y / step;
        for (slot, gyy) in [gy, gy + 1].into_iter().enumerate() {
            if row_y[slot] != gyy {
                // Reuse the other row when the grid moved down by one.
                if slot == 0 && row_y[1] == gyy {
                    rows[0] = rows[1];
                } else {
                    for (i, v) in rows[slot].iter_mut().enumerate().take(cols) {
                        *v = sample(i, gyy * step);
                    }
                }
                row_y[slot] = gyy;
            }
        }
        // This pixel row of the grid: the two grid rows mixed, per column.
        let fy = ((y - gy * step) * ONE / step) as i32;
        for (i, v) in line.iter_mut().enumerate().take(cols) {
            let (a, b) = (rows[0][i], rows[1][i]);
            let u = |v: u32, s: u32| (v >> s & 1023) as i32;
            *v = [20, 10, 0].map(|s| u(a, s) + (u(b, s) - u(a, s)) * fy / ONE as i32);
        }
        let starry = stars && y * 10 < h * 6;
        let mut x = area.x;
        while x < area.right() {
            let n = (area.right() - x).min(out.len() as i32);
            for (j, slot) in out.iter_mut().enumerate().take(n as usize) {
                let px = x + j as i32 - r.x;
                let gx = ((px / cell) as usize).min(cols - 2);
                let fx = px - gx as i32 * cell;
                let (a, b) = (line[gx], line[gx + 1]);
                // Ordered dither from 10 to 8 bits.
                let dither = [0, 2, 3, 1][((px & 1) * 2 + (y as i32 & 1)) as usize];
                let mut rgb = [0u32; 3];
                for k in 0..3 {
                    let v = a[k] + (b[k] - a[k]) * fx / cell;
                    rgb[k] = ((v + dither) / 4).clamp(0, 255) as u32;
                }
                if starry {
                    // A sparse, fixed field of faint stars in the upper sky.
                    let hsh = (px as u32).wrapping_mul(0x9e37_79b1)
                        ^ (y as u32).wrapping_mul(0x85eb_ca77);
                    let hsh = hsh ^ hsh >> 15;
                    if hsh & 0x7ff == 0 {
                        let s = 40 + (hsh >> 11 & 0x3f);
                        for v in rgb.iter_mut() {
                            *v = (*v + s).min(255);
                        }
                    }
                }
                *slot = rgb[0] << 16 | rgb[1] << 8 | rgb[2];
            }
            c.put_row(x, cy, &out[..n as usize]);
            x += n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sine_is_close() {
        for i in 0..64 {
            let p = i * TURN / 64;
            let real = (2.0 * core::f64::consts::PI * p as f64 / TURN as f64).sin() * 1024.0;
            let got = sin(p) as f64;
            assert!((got - real).abs() < 3.5, "sin({p}) = {got}, want {real}");
        }
        assert_eq!(sin(-TURN / 4), -1024);
    }

    fn frame(t: u64) -> std::vec::Vec<u32> {
        let (w, h) = (320, 200);
        let mut px = std::vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h, w as usize);
        let pal = Palette {
            sky: [Color::hex(0x070b16), Color::hex(0x0c1426)],
            lights: [Color::hex(0x2f6bff), Color::hex(0x35c4e8), Color::hex(0x5b3fd0)],
            stars: true,
        };
        paint(&mut c, Rect::new(0, 0, w, h), t, &pal);
        px
    }

    #[test]
    fn draws_lights_over_the_sky_and_moves() {
        let a = frame(0);
        let lum = |p: u32| (p >> 16 & 255) + (p >> 8 & 255) + (p & 255);
        let max = a.iter().map(|&p| lum(p)).max().unwrap();
        let min = a.iter().map(|&p| lum(p)).min().unwrap();
        assert!(max > 250 && min < 80, "max {max} min {min}");
        let b = frame(10_000);
        let changed = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        assert!(changed > a.len() / 4, "only {changed} pixels moved");
        // The same time gives the same picture.
        assert_eq!(frame(10_000), b);
    }

    #[test]
    fn clip_limits_the_drawing() {
        let (w, h) = (64, 64);
        let mut px = std::vec![7u32; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h, w as usize);
        c.set_clip(Rect::new(10, 10, 20, 20));
        paint(&mut c, Rect::new(0, 0, w, h), 0, &Palette::current());
        assert_eq!(px[0], 7);
        assert_ne!(px[15 * 64 + 15], 7);
    }

    #[test]
    #[ignore]
    fn speed() {
        let (w, h) = (1920, 1080);
        let mut px = std::vec![0u32; (w * h) as usize];
        let mut c = Canvas::new(&mut px, w, h, w as usize);
        for f in [paint, paint_currents] {
            let t0 = std::time::Instant::now();
            for i in 0..20 {
                f(&mut c, Rect::new(0, 0, w, h), i * 100, &Palette::current());
            }
            std::eprintln!("{:?} a frame", t0.elapsed() / 20);
        }
    }

    #[test]
    fn currents_move_and_the_sky_stands_still() {
        let (w, h) = (160, 100);
        let pal = Palette {
            sky: [Color::hex(0x070b16), Color::hex(0x0c1426)],
            lights: [Color::hex(0x2f6bff), Color::hex(0x35c4e8), Color::hex(0x5b3fd0)],
            stars: false,
        };
        let draw = |t: u64, sky: bool| {
            let mut px = std::vec![0u32; (w * h) as usize];
            let mut c = Canvas::new(&mut px, w, h, w as usize);
            if sky {
                paint_sky(&mut c, Rect::new(0, 0, w, h), &pal);
            } else {
                paint_currents(&mut c, Rect::new(0, 0, w, h), t, &pal);
            }
            px
        };
        let (a, b) = (draw(0, false), draw(30_000, false));
        let changed = a.iter().zip(&b).filter(|(x, y)| x != y).count();
        assert!(changed > a.len() / 4, "only {changed} pixels moved");
        // The sky is darker at the top than at the bottom, with no light
        // brighter than the lights themselves.
        let s = draw(0, true);
        let lum = |p: u32| (p >> 16 & 255) + (p >> 8 & 255) + (p & 255);
        assert!(lum(s[0]) < lum(s[s.len() - 1]));
        assert!(s.iter().all(|&p| lum(p) < 200));
    }

    /// A frame of the widest screen fits the stack budget of the shell
    /// (64 KiB): the big arrays are fixed, so this is a compile-time fact.
    #[test]
    fn working_memory_is_small() {
        let column = core::mem::size_of::<[[Column; 3]; MAX_COLS]>();
        let rows = core::mem::size_of::<[[u32; MAX_COLS]; 2]>();
        let line = core::mem::size_of::<[[i32; 3]; MAX_COLS]>();
        assert!(column + rows + line + 256 * 4 < 24 * 1024, "{}", column + rows + line);
    }
}
