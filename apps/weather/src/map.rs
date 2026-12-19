//! The weather map: our own base map (land, lakes, borders and places
//! from Natural Earth, public domain, packed by `tools/mapgen/gen_map.py`),
//! a colour field for the chosen layer interpolated from a grid of
//! forecast points, and wind particles that drift with the wind.
//!
//! Everything is integer arithmetic per pixel (user programs use soft
//! floats): coordinates are fixed point with 16 fractional bits, map data
//! is in hundredths of a degree. The projection is equirectangular around
//! the view's centre, with longitudes scaled by the cosine of its
//! latitude, which looks right at the regional scale the map is for.

use alloc::vec;
use alloc::vec::Vec;
use foddi_gfx::{Canvas, Color, Rect};
use foddi_math as m;

use crate::api::Grid;

static WORLD: &[u8] = include_bytes!("../../../assets/maps/world-50m.fmap");

const FP: i64 = 1 << 16;

/// A ring or line of the base map.
#[derive(Clone, Copy)]
struct Ring {
    /// Byte offset of the first point.
    at: usize,
    len: usize,
    /// min lon, min lat, max lon, max lat (hundredths of a degree).
    bbox: [i16; 4],
}

impl Ring {
    fn point(&self, i: usize) -> (i64, i64) {
        let p = self.at + i * 4;
        let lon = i16::from_le_bytes([WORLD[p], WORLD[p + 1]]) as i64;
        let lat = i16::from_le_bytes([WORLD[p + 2], WORLD[p + 3]]) as i64;
        (lon, lat)
    }
}

pub struct City {
    pub lon: i16,
    pub lat: i16,
    pub rank: u8,
    pub name: &'static str,
}

pub struct BaseMap {
    land: Vec<Ring>,
    lakes: Vec<Ring>,
    borders: Vec<Ring>,
    pub cities: Vec<City>,
}

fn u16_at(i: usize) -> usize {
    u16::from_le_bytes([WORLD[i], WORLD[i + 1]]) as usize
}

fn u32_at(i: usize) -> usize {
    u32::from_le_bytes([WORLD[i], WORLD[i + 1], WORLD[i + 2], WORLD[i + 3]]) as usize
}

fn i16_at(i: usize) -> i16 {
    i16::from_le_bytes([WORLD[i], WORLD[i + 1]])
}

impl BaseMap {
    /// Reads the bundled map (built into the program, so it is trusted).
    pub fn load() -> BaseMap {
        let mut map = BaseMap {
            land: Vec::new(),
            lakes: Vec::new(),
            borders: Vec::new(),
            cities: Vec::new(),
        };
        if WORLD.len() < 8 || &WORLD[..4] != b"FMAP" {
            return map;
        }
        let layers = u16_at(6);
        let mut i = 8;
        for _ in 0..layers {
            let kind = WORLD[i];
            let count = u32_at(i + 4);
            i += 8;
            for _ in 0..count {
                if kind == 3 {
                    let len = WORLD[i + 5] as usize;
                    let name = core::str::from_utf8(&WORLD[i + 6..i + 6 + len]).unwrap_or("");
                    map.cities.push(City {
                        lon: i16_at(i),
                        lat: i16_at(i + 2),
                        rank: WORLD[i + 4],
                        name,
                    });
                    i += 6 + len;
                } else {
                    let len = u16_at(i);
                    let bbox = [i16_at(i + 2), i16_at(i + 4), i16_at(i + 6), i16_at(i + 8)];
                    let ring = Ring { at: i + 10, len, bbox };
                    match kind {
                        0 => map.land.push(ring),
                        1 => map.lakes.push(ring),
                        _ => map.borders.push(ring),
                    }
                    i += 10 + len * 4;
                }
            }
        }
        map
    }
}

/// What the map shows and how.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct View {
    /// Centre, degrees.
    pub lon: f64,
    pub lat: f64,
    /// Pixels per degree of latitude.
    pub scale: f64,
    pub w: i32,
    pub h: i32,
}

pub const MIN_SCALE: f64 = 3.0;
pub const MAX_SCALE: f64 = 192.0;

/// Fixed-point projection of a view: pixel = origin + coordinate × factor.
#[derive(Clone, Copy)]
struct Proj {
    /// Pixel position of lon/lat 0 in 16.16, and the factor per hundredth
    /// of a degree.
    x0: i64,
    y0: i64,
    kx: i64,
    ky: i64,
}

impl View {
    fn kx(&self) -> f64 {
        self.scale * m::cos(m::to_radians(self.lat.clamp(-80.0, 80.0)))
    }

    fn proj(&self) -> Proj {
        let kx = self.kx();
        let ky = self.scale;
        let fp = FP as f64;
        Proj {
            x0: ((self.w as f64 / 2.0 - self.lon * kx) * fp) as i64,
            y0: ((self.h as f64 / 2.0 + self.lat * ky) * fp) as i64,
            kx: (kx * fp / 100.0) as i64,
            ky: (ky * fp / 100.0) as i64,
        }
    }

    /// Pixel of a point in degrees.
    pub fn to_screen(self, lon: f64, lat: f64) -> (i32, i32) {
        let x = self.w as f64 / 2.0 + (lon - self.lon) * self.kx();
        let y = self.h as f64 / 2.0 - (lat - self.lat) * self.scale;
        (x as i32, y as i32)
    }

    /// Degrees of a pixel.
    pub fn to_world(self, x: i32, y: i32) -> (f64, f64) {
        let lon = self.lon + (x as f64 - self.w as f64 / 2.0) / self.kx();
        let lat = self.lat - (y as f64 - self.h as f64 / 2.0) / self.scale;
        (lon, lat)
    }

    /// North, west, south, east edges, degrees.
    pub fn bounds(&self) -> (f64, f64, f64, f64) {
        let (west, north) = self.to_world(0, 0);
        let (east, south) = self.to_world(self.w, self.h);
        (north.min(89.0), west, south.max(-89.0), east)
    }

    /// Moves the view by a drag of (dx, dy) pixels.
    pub fn pan(&mut self, dx: i32, dy: i32) {
        self.lon -= dx as f64 / self.kx();
        self.lat = (self.lat + dy as f64 / self.scale).clamp(-75.0, 75.0);
        if self.lon > 180.0 {
            self.lon -= 360.0;
        } else if self.lon < -180.0 {
            self.lon += 360.0;
        }
    }

    /// Zooms by `factor` keeping the point under (x, y) in place.
    pub fn zoom_at(&mut self, factor: f64, x: i32, y: i32) {
        let (lon, lat) = self.to_world(x, y);
        let scale = (self.scale * factor).clamp(MIN_SCALE, MAX_SCALE);
        if scale == self.scale {
            return;
        }
        self.scale = scale;
        let (lon2, lat2) = self.to_world(x, y);
        self.lon += lon - lon2;
        self.lat = (self.lat + lat - lat2).clamp(-75.0, 75.0);
    }
}

/// The map layers.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Layer {
    Wind,
    Temperature,
    Rain,
    Clouds,
    Pressure,
}

impl Layer {
    pub const ALL: [Layer; 5] =
        [Layer::Wind, Layer::Temperature, Layer::Rain, Layer::Clouds, Layer::Pressure];

    pub fn key(self) -> &'static str {
        match self {
            Layer::Wind => "weather.layer.wind",
            Layer::Temperature => "weather.layer.temperature",
            Layer::Rain => "weather.layer.rain",
            Layer::Clouds => "weather.layer.clouds",
            Layer::Pressure => "weather.layer.pressure",
        }
    }

    /// Colour stops: (value × 100 in metric units, colour, alpha).
    pub fn ramp(self) -> &'static [(i32, u32, u8)] {
        match self {
            Layer::Temperature => &[
                (-3000, 0x6b21a8, 210),
                (-1500, 0x3b4cc0, 210),
                (0, 0x60a5fa, 210),
                (1000, 0x34d399, 210),
                (2000, 0xfacc15, 210),
                (3000, 0xf97316, 210),
                (4000, 0xb91c1c, 210),
            ],
            Layer::Wind => &[
                (0, 0x1e3a8a, 200),
                (1000, 0x2563eb, 200),
                (2000, 0x0d9488, 200),
                (3500, 0x22c55e, 200),
                (5000, 0xeab308, 200),
                (7000, 0xea580c, 200),
                (9000, 0xdc2626, 200),
                (12000, 0x9333ea, 200),
            ],
            Layer::Rain => &[
                (0, 0x60a5fa, 0),
                (10, 0x93c5fd, 90),
                (50, 0x60a5fa, 170),
                (200, 0x2563eb, 200),
                (600, 0x7c3aed, 215),
                (1500, 0xdb2777, 225),
                (4000, 0xf59e0b, 230),
            ],
            Layer::Clouds => &[(0, 0xe2e8f0, 0), (3000, 0xe2e8f0, 60), (10000, 0xf8fafc, 200)],
            Layer::Pressure => &[
                (97000, 0x7c3aed, 190),
                (99000, 0x2563eb, 190),
                (101300, 0x22c55e, 190),
                (102500, 0xeab308, 190),
                (104000, 0xea580c, 190),
            ],
        }
    }

    fn value(self, p: &crate::api::GridPoint, hour: usize) -> f32 {
        let v = match self {
            Layer::Temperature => &p.temp,
            Layer::Wind => &p.wind,
            Layer::Rain => &p.precipitation,
            Layer::Clouds => &p.clouds,
            Layer::Pressure => &p.pressure,
        };
        v.get(hour).copied().unwrap_or(f32::NAN)
    }
}

/// The colour (and alpha) of `v` (×100) on a ramp.
pub fn ramp_color(ramp: &[(i32, u32, u8)], v: i32) -> (Color, u32) {
    let first = ramp[0];
    if v <= first.0 {
        return (Color(first.1), first.2 as u32);
    }
    for w in ramp.windows(2) {
        let (a, b) = (w[0], w[1]);
        if v <= b.0 {
            let t = ((v - a.0) as i64 * 256 / (b.0 - a.0).max(1) as i64) as u32;
            let mix = |ca: u32, cb: u32, sh: u32| {
                let x = (ca >> sh) & 0xff;
                let y = (cb >> sh) & 0xff;
                ((x * (256 - t) + y * t) >> 8) << sh
            };
            let c = mix(a.1, b.1, 16) | mix(a.1, b.1, 8) | mix(a.1, b.1, 0);
            let alpha = (a.2 as u32 * (256 - t) + b.2 as u32 * t) >> 8;
            return (Color(c), alpha);
        }
    }
    let last = ramp[ramp.len() - 1];
    (Color(last.1), last.2 as u32)
}

const SEA: Color = Color::hex(0x0c1a2b);
const LAND: Color = Color::hex(0x1f2a37);
const COAST: Color = Color::hex(0xe2e8f0);
const BORDER: Color = Color::hex(0xcbd5e1);

/// Fills the even-odd interior of `rings` (in the projection) with `col`.
fn fill_rings(c: &mut Canvas, p: &Proj, rings: &[Ring], visible: [i16; 4], col: Color) {
    let (w, h) = (c.width(), c.height());
    // Edges in 16.16 pixels: (x0, y0, x1, y1) with y0 < y1.
    let mut edges: Vec<(i64, i64, i64, i64)> = Vec::new();
    for r in rings.iter().filter(|r| overlaps(r.bbox, visible)) {
        let mut prev = r.point(r.len - 1);
        for i in 0..r.len {
            let cur = r.point(i);
            let (xa, ya) = (p.x0 + prev.0 * p.kx, p.y0 - prev.1 * p.ky);
            let (xb, yb) = (p.x0 + cur.0 * p.kx, p.y0 - cur.1 * p.ky);
            prev = cur;
            if ya == yb {
                continue;
            }
            let e = if ya < yb { (xa, ya, xb, yb) } else { (xb, yb, xa, ya) };
            if e.3 < 0 || e.1 > h as i64 * FP {
                continue;
            }
            edges.push(e);
        }
    }
    edges.sort_unstable_by_key(|e| e.1);
    let mut active: Vec<usize> = Vec::new();
    let mut next = 0;
    let mut xs: Vec<i64> = Vec::new();
    for row in 0..h {
        let yc = row as i64 * FP + FP / 2;
        while next < edges.len() && edges[next].1 <= yc {
            active.push(next);
            next += 1;
        }
        active.retain(|&i| edges[i].3 > yc);
        if active.is_empty() {
            continue;
        }
        xs.clear();
        for &i in &active {
            let (x0, y0, x1, y1) = edges[i];
            if y0 > yc {
                continue;
            }
            xs.push(x0 + (x1 - x0) * (yc - y0) / (y1 - y0));
        }
        xs.sort_unstable();
        for pair in xs.chunks_exact(2) {
            let a = ((pair[0] + FP / 2) >> 16).clamp(0, w as i64) as i32;
            let b = ((pair[1] + FP / 2) >> 16).clamp(0, w as i64) as i32;
            if b > a {
                c.fill_rect(Rect::new(a, row, b - a, 1), col);
            }
        }
    }
}

fn overlaps(a: [i16; 4], b: [i16; 4]) -> bool {
    a[0] <= b[2] && a[2] >= b[0] && a[1] <= b[3] && a[3] >= b[1]
}

/// A one-pixel line with `alpha`, from 16.16 coordinates.
pub fn line(c: &mut Canvas, x0: i64, y0: i64, x1: i64, y1: i64, col: Color, alpha: u32) {
    let (mut x, mut y) = ((x0 >> 16) as i32, (y0 >> 16) as i32);
    let (xe, ye) = ((x1 >> 16) as i32, (y1 >> 16) as i32);
    let (w, h) = (c.width(), c.height());
    if (x < 0 && xe < 0) || (y < 0 && ye < 0) || (x >= w && xe >= w) || (y >= h && ye >= h) {
        return;
    }
    let dx = (xe - x).abs();
    let dy = -(ye - y).abs();
    let sx = if x < xe { 1 } else { -1 };
    let sy = if y < ye { 1 } else { -1 };
    let mut err = dx + dy;
    for _ in 0..4096 {
        c.blend(x, y, col, alpha);
        if x == xe && y == ye {
            break;
        }
        let e2 = 2 * err;
        if e2 >= dy {
            err += dy;
            x += sx;
        }
        if e2 <= dx {
            err += dx;
            y += sy;
        }
    }
}

fn stroke_rings(
    c: &mut Canvas,
    p: &Proj,
    rings: &[Ring],
    visible: [i16; 4],
    closed: bool,
    col: Color,
    alpha: u32,
) {
    for r in rings.iter().filter(|r| overlaps(r.bbox, visible)) {
        let start = if closed { 0 } else { 1 };
        let mut prev = if closed { r.point(r.len - 1) } else { r.point(0) };
        for i in start..r.len {
            let cur = r.point(i);
            line(
                c,
                p.x0 + prev.0 * p.kx,
                p.y0 - prev.1 * p.ky,
                p.x0 + cur.0 * p.kx,
                p.y0 - cur.1 * p.ky,
                col,
                alpha,
            );
            prev = cur;
        }
    }
}

/// The visible box in hundredths of a degree, with a margin.
fn visible_box(v: &View) -> [i16; 4] {
    let (n, w, s, e) = v.bounds();
    let q = |d: f64| (d * 100.0).clamp(-18000.0, 18000.0) as i16;
    [q(w - 1.0), q(s - 1.0), q(e + 1.0), q(n + 1.0)]
}

/// Draws the base map: sea, land, lakes.
pub fn draw_base(c: &mut Canvas, map: &BaseMap, v: &View) {
    let p = v.proj();
    let vis = visible_box(v);
    c.fill_rect(c.bounds(), SEA);
    fill_rings(c, &p, &map.land, vis, LAND);
    fill_rings(c, &p, &map.lakes, vis, SEA);
}

/// Draws coastlines and borders over the colour field.
pub fn draw_lines(c: &mut Canvas, map: &BaseMap, v: &View) {
    let p = v.proj();
    let vis = visible_box(v);
    stroke_rings(c, &p, &map.land, vis, true, COAST, 190);
    stroke_rings(c, &p, &map.lakes, vis, true, COAST, 120);
    stroke_rings(c, &p, &map.borders, vis, false, BORDER, 110);
}

/// The grid position (in 16.16 grid cells) of each pixel column and row.
struct GridMap {
    gx0: i64,
    gx_step: i64,
    gy0: i64,
    gy_step: i64,
    cols: usize,
    rows: usize,
}

impl GridMap {
    fn new(g: &Grid, v: &View) -> GridMap {
        let (lon0, lat0) = v.to_world(0, 0);
        let (lon1, lat1) = v.to_world(1, 1);
        let fx = (g.cols - 1) as f64 / (g.east - g.west);
        let fy = (g.rows - 1) as f64 / (g.north - g.south);
        let fp = FP as f64;
        GridMap {
            gx0: ((lon0 - g.west) * fx * fp) as i64,
            gx_step: ((lon1 - lon0) * fx * fp) as i64,
            gy0: ((g.north - lat0) * fy * fp) as i64,
            gy_step: ((lat0 - lat1) * fy * fp) as i64,
            cols: g.cols,
            rows: g.rows,
        }
    }

    /// Bilinear interpolation of `vals` (row by row) at grid position
    /// (gx, gy) in 16.16; `None` outside the grid.
    fn sample(&self, vals: &[i32], gx: i64, gy: i64) -> Option<i32> {
        let max_x = ((self.cols - 1) as i64) << 16;
        let max_y = ((self.rows - 1) as i64) << 16;
        if gx < 0 || gy < 0 || gx > max_x || gy > max_y {
            return None;
        }
        let (cx, cy) = ((gx >> 16) as usize, (gy >> 16) as usize);
        let (cx, cy) = (cx.min(self.cols - 2), cy.min(self.rows - 2));
        let (tx, ty) = (gx - ((cx as i64) << 16), gy - ((cy as i64) << 16));
        let at = |x: usize, y: usize| vals[y * self.cols + x] as i64;
        let (a, b) = (at(cx, cy), at(cx + 1, cy));
        let (c, d) = (at(cx, cy + 1), at(cx + 1, cy + 1));
        if [a, b, c, d].contains(&(i32::MIN as i64)) {
            return None;
        }
        let top = a * (FP - tx) + b * tx;
        let bottom = c * (FP - tx) + d * tx;
        Some(((top * (FP - ty) + bottom * ty) >> 32) as i32)
    }
}

/// The layer's values at `hour` as integers ×100 (missing ones as
/// `i32::MIN`).
fn layer_values(g: &Grid, layer: Layer, hour: usize) -> Vec<i32> {
    g.points
        .iter()
        .map(|p| {
            let v = layer.value(p, hour);
            if v.is_nan() {
                i32::MIN
            } else {
                // Pressure in hPa ×100 is still well within range.
                (v * 100.0) as i32
            }
        })
        .collect()
}

/// Blends the layer's colour field over the base map, in 2x2 blocks.
pub fn draw_field(c: &mut Canvas, g: &Grid, v: &View, layer: Layer, hour: usize) {
    let vals = layer_values(g, layer, hour);
    let gm = GridMap::new(g, v);
    let ramp = layer.ramp();
    let (w, h) = (c.width(), c.height());
    let mut y = 0;
    while y < h {
        let gy = gm.gy0 + gm.gy_step * y as i64 + gm.gy_step;
        let mut x = 0;
        while x < w {
            let gx = gm.gx0 + gm.gx_step * x as i64 + gm.gx_step;
            if let Some(val) = gm.sample(&vals, gx, gy) {
                let (col, alpha) = ramp_color(ramp, val);
                if alpha > 0 {
                    c.fill_rect_alpha(Rect::new(x, y, 2, 2), col, alpha);
                }
            }
            x += 2;
        }
        y += 2;
    }
}

/// The values of every layer at a pixel, in metric units.
pub fn values_at(g: &Grid, v: &View, hour: usize, x: i32, y: i32) -> Option<[f64; 6]> {
    let gm = GridMap::new(g, v);
    let gx = gm.gx0 + gm.gx_step * x as i64;
    let gy = gm.gy0 + gm.gy_step * y as i64;
    let mut out = [0.0; 6];
    for (i, layer) in Layer::ALL.iter().enumerate() {
        out[i] = gm.sample(&layer_values(g, *layer, hour), gx, gy)? as f64 / 100.0;
    }
    // The direction: from the interpolated wind vector.
    let (u, w) = wind_vectors(g, hour);
    let su = gm.sample(&u, gx, gy)? as f64;
    let sv = gm.sample(&w, gx, gy)? as f64;
    let dir = m::to_degrees(m::atan2(-su, -sv));
    out[5] = if dir < 0.0 { dir + 360.0 } else { dir };
    Some(out)
}

/// The wind as vectors (east and north components, km/h × 100) at each
/// grid point: the direction is where the wind comes from.
fn wind_vectors(g: &Grid, hour: usize) -> (Vec<i32>, Vec<i32>) {
    let mut u = Vec::with_capacity(g.points.len());
    let mut v = Vec::with_capacity(g.points.len());
    for p in &g.points {
        let speed = p.wind.get(hour).copied().unwrap_or(f32::NAN) as f64;
        let dir = p.wind_dir.get(hour).copied().unwrap_or(f32::NAN) as f64;
        if speed.is_nan() || dir.is_nan() {
            u.push(i32::MIN);
            v.push(i32::MIN);
            continue;
        }
        let r = m::to_radians(dir);
        u.push((-speed * m::sin(r) * 100.0) as i32);
        v.push((-speed * m::cos(r) * 100.0) as i32);
    }
    (u, v)
}

const TRAIL: usize = 8;

#[derive(Clone, Copy)]
struct Particle {
    /// Positions in 16.16 pixels, newest at `head`.
    trail: [(i32, i32); TRAIL],
    head: usize,
    len: usize,
    age: u32,
    life: u32,
}

/// Wind particles over the map.
pub struct Particles {
    parts: Vec<Particle>,
    u: Vec<i32>,
    v: Vec<i32>,
    gm: Option<GridMap>,
    seed: u64,
    w: i32,
    h: i32,
}

impl Particles {
    pub fn new(seed: u64) -> Particles {
        Particles {
            parts: Vec::new(),
            u: Vec::new(),
            v: Vec::new(),
            gm: None,
            seed: seed | 1,
            w: 0,
            h: 0,
        }
    }

    fn rand(&mut self) -> u32 {
        // xorshift64*
        self.seed ^= self.seed >> 12;
        self.seed ^= self.seed << 25;
        self.seed ^= self.seed >> 27;
        (self.seed.wrapping_mul(0x2545_f491_4f6c_dd1d) >> 32) as u32
    }

    /// Starts over for a new view, grid or hour.
    pub fn reset(&mut self, g: Option<&Grid>, view: &View, hour: usize) {
        self.w = view.w;
        self.h = view.h;
        match g {
            Some(g) => {
                (self.u, self.v) = wind_vectors(g, hour);
                self.gm = Some(GridMap::new(g, view));
            }
            None => self.gm = None,
        }
        let count = (view.w * view.h / 700).max(0) as usize;
        self.parts =
            vec![Particle { trail: [(0, 0); TRAIL], head: 0, len: 0, age: 0, life: 0 }; count];
        for i in 0..count {
            self.spawn(i);
            // Spread the ages so they do not all restart together.
            let life = self.parts[i].life;
            self.parts[i].age = self.rand() % life.max(1);
        }
    }

    fn spawn(&mut self, i: usize) {
        let x = (self.rand() % self.w.max(1) as u32) as i32;
        let y = (self.rand() % self.h.max(1) as u32) as i32;
        let life = 40 + self.rand() % 60;
        let p = &mut self.parts[i];
        p.trail[0] = (x << 16, y << 16);
        p.head = 0;
        p.len = 1;
        p.age = 0;
        p.life = life;
    }

    /// Moves every particle one frame along the wind.
    pub fn step(&mut self) {
        let Some(gm) = self.gm.take() else { return };
        for i in 0..self.parts.len() {
            let p = self.parts[i];
            let (x, y) = p.trail[p.head];
            let gx = gm.gx0 + gm.gx_step * (x >> 16) as i64;
            let gy = gm.gy0 + gm.gy_step * (y >> 16) as i64;
            let wind = gm.sample(&self.u, gx, gy).zip(gm.sample(&self.v, gx, gy));
            let outside = x < 0 || y < 0 || (x >> 16) >= self.w || (y >> 16) >= self.h;
            match wind {
                Some((u, v)) if !outside && p.age < p.life => {
                    // 0.06 pixel per frame per km/h: a 30 km/h wind moves
                    // about 1.8 pixels a frame, at any zoom.
                    let dx = (u as i64 * FP * 6 / 10_000) as i32;
                    let dy = -(v as i64 * FP * 6 / 10_000) as i32;
                    let q = &mut self.parts[i];
                    q.head = (q.head + 1) % TRAIL;
                    q.trail[q.head] = (x + dx, y + dy);
                    q.len = (q.len + 1).min(TRAIL);
                    q.age += 1;
                }
                _ => self.spawn(i),
            }
        }
        self.gm = Some(gm);
    }

    /// Draws the trails, brighter towards their heads; the map's top is
    /// at `top` in the canvas.
    pub fn draw(&self, c: &mut Canvas, top: i32) {
        if self.gm.is_none() {
            return;
        }
        let white = Color::hex(0xffffff);
        for p in &self.parts {
            // Fade in at birth and out at the end of life.
            let fade = p.age.min(p.life - p.age.min(p.life)).min(10) * 25;
            for k in 1..p.len {
                let a = p.trail[(p.head + TRAIL - k) % TRAIL];
                let b = p.trail[(p.head + TRAIL - k + 1) % TRAIL];
                let alpha = (TRAIL - k) as u32 * 200 / TRAIL as u32 * fade / 250;
                let dy = (top as i64) << 16;
                line(c, a.0 as i64, a.1 as i64 + dy, b.0 as i64, b.1 as i64 + dy, white, alpha);
            }
        }
    }
}
