//! The Direct3D 11 rasterizer (ADR-0121): vertex fetch through the input
//! layout, the vertex shader, clipping, the viewport, triangle setup with
//! the top-left fill rule, perspective-correct interpolation, the pixel
//! shader, the depth test and blending. Written from Microsoft's public
//! documentation of the Direct3D 11 rasterization rules.
//!
//! Vertices are snapped to 1/256 of a pixel and the edge functions are
//! evaluated in integers, so that two triangles sharing an edge cover each
//! pixel along it exactly once.

use super::d3d11ctx::Context;
use super::d3d11res::{self, Kind, Res, colour_clear, view_of};
use super::d3d11state::{
    self, Blend, DepthStencil, Layout, PixelShader, Rasterizer, Target, VertexShader, child,
};
use super::d3d11tex::Bindings;
use super::dxbc::{self, Bound, Program, Regs};
use alloc::collections::BTreeMap;
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::println;

const TRIANGLE_LIST: u32 = 4;
const TRIANGLE_STRIP: u32 = 5;
const SUBPIXEL: f32 = 256.0;

/// What an unsupported draw has already reported, so it says so once.
static REPORTED: AtomicU32 = AtomicU32::new(0);

fn report(bit: u32, what: &str) {
    if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        println!("winrun: Direct3D 11: {} is not supported yet", what);
    }
}

/// A shaded vertex: its clip-space position and its outputs.
#[derive(Clone)]
struct Vertex {
    pos: [f32; 4],
    out: [[u32; 4]; 32],
}

fn fl(v: u32) -> f32 {
    f32::from_bits(v)
}

/// One attribute of a vertex buffer element as four lanes.
fn fetch(format: u32, p: &[u8]) -> [u32; 4] {
    let w =
        |i: usize| p.get(4 * i..4 * i + 4).map_or(0, |b| u32::from_le_bytes(b.try_into().unwrap()));
    let one = 1.0f32.to_bits();
    let un8 = |i: usize| ((*p.get(i).unwrap_or(&0) as f32) / 255.0).to_bits();
    let hf = |i: usize| {
        let h = p.get(2 * i..2 * i + 2).map_or(0, |b| u16::from_le_bytes([b[0], b[1]]));
        half_to_f32(h).to_bits()
    };
    match format {
        2..=4 => [w(0), w(1), w(2), w(3)],
        6 => [w(0), w(1), w(2), one],
        7 | 8 => [w(0), w(1), w(2), 1],
        16 => [w(0), w(1), 0, one],
        17 | 18 => [w(0), w(1), 0, 1],
        41 => [w(0), 0, 0, one],
        42 | 43 => [w(0), 0, 0, 1],
        28 => [un8(0), un8(1), un8(2), un8(3)],
        87 => [un8(2), un8(1), un8(0), un8(3)],
        10 => [hf(0), hf(1), hf(2), hf(3)],
        34 => [hf(0), hf(1), 0, one],
        30 => core::array::from_fn(|i| *p.get(i).unwrap_or(&0) as u32),
        _ => {
            report(1, "this vertex format");
            [0, 0, 0, one]
        }
    }
}

fn half_to_f32(h: u16) -> f32 {
    let sign = ((h as u32) & 0x8000) << 16;
    let exp = ((h >> 10) & 0x1f) as u32;
    let man = (h & 0x3ff) as u32;
    let bits = if exp == 0 {
        if man == 0 {
            sign
        } else {
            let v = man as f32 / 16_777_216.0;
            return if sign != 0 { -v } else { v };
        }
    } else if exp == 31 {
        sign | 0x7f80_0000 | (man << 13)
    } else {
        sign | ((exp + 112) << 23) | (man << 13)
    };
    f32::from_bits(bits)
}

/// What a draw reads from the context, gathered once.
struct Pipeline<'a> {
    vs: &'a Program,
    ps: Option<&'a Program>,
    layout: Option<&'a Layout>,
    vs_cb: Vec<&'static [u8]>,
    ps_cb: Vec<&'static [u8]>,
    vs_res: Bindings,
    ps_res: Bindings,
    blend: Blend,
    factor: [f32; 4],
    depth: DepthStencil,
    raster: Rasterizer,
    /// For each pixel shader input register, the vertex shader output
    /// register it reads (by semantic).
    link: [Option<u8>; 32],
}

fn buffer_bytes(p: u64) -> &'static [u8] {
    match d3d11res::resource_of(p) {
        Some(Res::Buffer(b)) => &d3d11res::buffer(b).data,
        _ => &[],
    }
}

/// `Draw` and `DrawIndexed`: `indices` is `None` for a non-indexed draw.
pub fn draw(c: &Context, count: u32, first: u32, indexed: Option<i32>, instances: (u32, u32)) {
    let Some(vs) = child::<VertexShader>(c.vs) else {
        report(2, "drawing without a vertex shader");
        return;
    };
    let ps = child::<PixelShader>(c.ps);
    let vsp = &vs.0.program;
    let psp = ps.map(|p| &p.0.program);
    let mut link = [None; 32];
    if let Some(p) = psp {
        for e in &p.inputs {
            let from = vsp
                .outputs
                .iter()
                .find(|o| o.name == e.name && o.index == e.index)
                .map(|o| o.register as u8);
            if let Some(slot) = link.get_mut(e.register as usize) {
                *slot = from.or(Some(e.register as u8));
            }
        }
    }
    let pipe = Pipeline {
        vs: vsp,
        ps: psp,
        layout: child::<Layout>(c.layout).map(|l| &*l),
        vs_cb: c.vs_cb.iter().map(|&b| buffer_bytes(b)).collect(),
        ps_cb: c.ps_cb.iter().map(|&b| buffer_bytes(b)).collect(),
        vs_res: Bindings::of(&c.vs_srv, &c.vs_samplers),
        ps_res: Bindings::of(&c.ps_srv, &c.ps_samplers),
        blend: child::<Blend>(c.blend).copied().unwrap_or_else(d3d11state::default_blend),
        factor: c.blend_factor.map(fl),
        depth: child::<DepthStencil>(c.depth_state)
            .copied()
            .unwrap_or_else(d3d11state::default_depth),
        raster: child::<Rasterizer>(c.raster)
            .copied()
            .unwrap_or_else(d3d11state::default_rasterizer),
        link,
    };
    if pipe.depth.stencil_enable() {
        report(4, "the stencil test");
    }
    if pipe.raster.fill_wireframe() {
        report(8, "wireframe fill");
    }
    // The vertex indices, in order.
    let list: Vec<u32> = match indexed {
        None => (first..first.saturating_add(count)).collect(),
        Some(base) => {
            let (buf, format, offset) = c.index;
            let data = buffer_bytes(buf);
            let size = if format == 57 { 2 } else { 4 };
            (0..count)
                .map(|i| {
                    let at = offset as usize + (first as usize + i as usize) * size;
                    let v = match data.get(at..at + size) {
                        Some(b) if size == 2 => u16::from_le_bytes([b[0], b[1]]) as u32,
                        Some(b) => u32::from_le_bytes(b.try_into().unwrap()),
                        None => 0,
                    };
                    (v as i64 + base as i64) as u32
                })
                .collect()
        }
    };
    let targets = Targets::of(c);
    let (instances, first_instance) = instances;
    for instance in 0..instances {
        let mut cache: BTreeMap<u32, Vertex> = BTreeMap::new();
        let mut shade = |index: u32| -> Vertex {
            if let Some(v) = cache.get(&index) {
                return v.clone();
            }
            let v = vertex(c, &pipe, index, instance, first_instance);
            cache.insert(index, v.clone());
            v
        };
        let mut tri = |k: usize, a: u32, b: u32, d: u32, flip: bool| {
            let (va, vb, vd) = (shade(a), shade(b), shade(d));
            let (vb, vd) = if flip { (vd, vb) } else { (vb, vd) };
            triangle(c, &pipe, &targets, [va, vb, vd], k as u32);
        };
        match c.topology {
            TRIANGLE_LIST => {
                for (k, t) in list.chunks_exact(3).enumerate() {
                    tri(k, t[0], t[1], t[2], false);
                }
            }
            TRIANGLE_STRIP => {
                for k in 0..list.len().saturating_sub(2) {
                    tri(k, list[k], list[k + 1], list[k + 2], k % 2 == 1);
                }
            }
            _ => report(16, "this primitive topology"),
        }
    }
}

fn vertex(c: &Context, pipe: &Pipeline, index: u32, instance: u32, first_instance: u32) -> Vertex {
    let mut regs = Regs::new(pipe.vs);
    if let Some(l) = pipe.layout {
        for e in &l.elements {
            let slot = c.vertex[e.slot as usize];
            let data = buffer_bytes(slot.buffer);
            // Per-instance data advances every `step` instances (never
            // for a step of 0), from the draw's first instance.
            let element = if e.per_instance {
                first_instance + instance.checked_div(e.step).unwrap_or(0)
            } else {
                index
            };
            let at =
                slot.offset as usize + element as usize * slot.stride as usize + e.offset as usize;
            let bytes = data.get(at..).unwrap_or(&[]);
            if let Some(r) = regs.v.get_mut(e.register as usize) {
                *r = fetch(e.format, bytes);
            }
        }
    }
    for (r, &s) in pipe.vs.input_system.iter().enumerate() {
        if s == dxbc::NAME_VERTEX_ID {
            regs.v[r] = [index; 4];
        } else if s == dxbc::NAME_INSTANCE_ID {
            regs.v[r] = [instance; 4];
        }
    }
    let k = pipe.vs_cb.to_vec();
    dxbc::run(pipe.vs, &mut regs, &Bound { constants: &k, resources: &pipe.vs_res });
    let p = pipe.vs.position.map_or([0; 4], |r| regs.o[r as usize % 32]);
    Vertex { pos: p.map(fl), out: regs.o }
}

/// The bound render targets and depth buffer as texel arrays.
struct Surface {
    base: *mut u8,
    offset: usize,
    pitch: usize,
    bytes: usize,
    width: u32,
    height: u32,
    format: u32,
}

impl Surface {
    fn of(view: u64, kind: Kind) -> Option<Surface> {
        let v = view_of(view, kind)?;
        let r = v.resource.region(*v.subs.first()?)?;
        Some(Surface {
            base: r.base,
            offset: r.sub.offset,
            pitch: r.sub.pitch as usize,
            bytes: r.fmt.bytes as usize,
            width: r.sub.width,
            height: r.sub.rows,
            format: v.format,
        })
    }

    fn at(&self, x: u32, y: u32) -> *mut u8 {
        // SAFETY: callers keep (x, y) inside the surface.
        unsafe { self.base.add(self.offset + y as usize * self.pitch + x as usize * self.bytes) }
    }
}

/// Packs a colour into one texel of a render target's format.
type Pack = fn([f32; 4]) -> Vec<u8>;

struct Targets {
    colour: Vec<Option<(Surface, Pack)>>,
    depth: Option<Surface>,
    width: u32,
    height: u32,
}

impl Targets {
    fn of(c: &Context) -> Targets {
        let mut width = u32::MAX;
        let mut height = u32::MAX;
        let colour: Vec<_> = c
            .targets
            .iter()
            .map(|&t| {
                let s = Surface::of(t, Kind::Target)?;
                let Some(pack) = colour_clear(s.format) else {
                    report(32, "drawing into this render target format");
                    return None;
                };
                width = width.min(s.width);
                height = height.min(s.height);
                Some((s, pack))
            })
            .collect();
        let depth = Surface::of(c.depth, Kind::Depth);
        if let Some(d) = &depth {
            width = width.min(d.width);
            height = height.min(d.height);
        }
        if width == u32::MAX {
            width = 0;
            height = 0;
        }
        Targets { colour, depth, width, height }
    }
}

/// Clips a polygon against `dot(plane, pos) >= 0`.
fn clip(poly: Vec<Vertex>, plane: [f32; 4]) -> Vec<Vertex> {
    let d = |v: &Vertex| (0..4).map(|i| plane[i] * v.pos[i]).sum::<f32>();
    let mut out = Vec::new();
    for i in 0..poly.len() {
        let a = &poly[i];
        let b = &poly[(i + 1) % poly.len()];
        let (da, db) = (d(a), d(b));
        if da >= 0.0 {
            out.push(a.clone());
        }
        if (da >= 0.0) != (db >= 0.0) {
            let t = da / (da - db);
            let lerp = |x: f32, y: f32| x + (y - x) * t;
            let mut v = a.clone();
            for k in 0..4 {
                v.pos[k] = lerp(a.pos[k], b.pos[k]);
            }
            for r in 0..32 {
                for k in 0..4 {
                    v.out[r][k] = lerp(fl(a.out[r][k]), fl(b.out[r][k])).to_bits();
                }
            }
            out.push(v);
        }
    }
    out
}

/// A vertex after the viewport transform.
struct Screen {
    x: i64,
    y: i64,
    z: f32,
    /// 1 / w, for perspective-correct interpolation.
    q: f32,
}

fn triangle(c: &Context, pipe: &Pipeline, t: &Targets, v: [Vertex; 3], primitive: u32) {
    let Some(vp) = c.viewports.first() else {
        report(64, "drawing without a viewport");
        return;
    };
    let [vx, vy, vw, vh, zmin, zmax] = vp.map(fl);
    // Clipping: x and y against the guard band, z when depth clipping is
    // on, and w > 0 always.
    let mut poly: Vec<Vertex> = v.to_vec();
    let mut planes: Vec<[f32; 4]> = alloc::vec![
        [0.0, 0.0, 0.0, 1.0],
        [1.0, 0.0, 0.0, 1.0],
        [-1.0, 0.0, 0.0, 1.0],
        [0.0, 1.0, 0.0, 1.0],
        [0.0, -1.0, 0.0, 1.0],
    ];
    if pipe.raster.depth_clip() {
        planes.push([0.0, 0.0, 1.0, 0.0]);
        planes.push([0.0, 0.0, -1.0, 1.0]);
    }
    let inside = |v: &Vertex, p: &[f32; 4]| (0..4).map(|i| p[i] * v.pos[i]).sum::<f32>() >= 0.0;
    for p in &planes {
        if poly.iter().all(|v| inside(v, p)) {
            continue;
        }
        poly = clip(poly, *p);
        if poly.len() < 3 {
            return;
        }
    }
    // The flat attributes come from the first vertex of the primitive.
    let flat = v[0].out;
    let screen: Vec<Screen> = poly
        .iter()
        .map(|v| {
            let q = 1.0 / v.pos[3];
            let (x, y, z) = (v.pos[0] * q, v.pos[1] * q, v.pos[2] * q);
            let sx = (x + 1.0) * 0.5 * vw + vx;
            let sy = (1.0 - y) * 0.5 * vh + vy;
            let z = zmin + z * (zmax - zmin);
            Screen { x: round(sx * SUBPIXEL), y: round(sy * SUBPIXEL), z, q }
        })
        .collect();
    // The facing of the whole polygon decides culling.
    let area =
        |a: &Screen, b: &Screen, d: &Screen| (b.x - a.x) * (d.y - a.y) - (d.x - a.x) * (b.y - a.y);
    let first_area = (1..screen.len() - 1)
        .map(|i| area(&screen[0], &screen[i], &screen[i + 1]))
        .find(|&a| a != 0)
        .unwrap_or(0);
    if first_area == 0 {
        return;
    }
    // Clockwise on screen when the area is positive.
    let front = (first_area > 0) != pipe.raster.front_ccw();
    match pipe.raster.cull() {
        2 if front => return,
        3 if !front => return,
        _ => {}
    }
    // The pixel rectangle: viewport, targets and scissor.
    let mut x0 = clamp_px(vx, t.width);
    let mut y0 = clamp_px(vy, t.height);
    let mut x1 = clamp_px(vx + vw, t.width);
    let mut y1 = clamp_px(vy + vh, t.height);
    if pipe.raster.scissor() {
        let Some(s) = c.scissors.first() else { return };
        x0 = x0.max((s[0] as i32).max(0) as u32);
        y0 = y0.max((s[1] as i32).max(0) as u32);
        x1 = x1.min((s[2] as i32).max(0) as u32);
        y1 = y1.min((s[3] as i32).max(0) as u32);
    }
    let rect = (x0, y0, x1, y1);
    for i in 1..screen.len() - 1 {
        let verts = [&poly[0], &poly[i], &poly[i + 1]];
        let s = [&screen[0], &screen[i], &screen[i + 1]];
        fill(pipe, t, rect, s, verts, &flat, front, primitive);
    }
}

fn round(v: f32) -> i64 {
    if v >= 0.0 { (v + 0.5) as i64 } else { -((-v + 0.5) as i64) }
}

fn clamp_px(v: f32, limit: u32) -> u32 {
    if v <= 0.0 {
        0
    } else {
        let p = (v + 0.5) as u32;
        p.min(limit)
    }
}

/// Rasterizes one triangle of the clipped polygon.
#[allow(clippy::too_many_arguments, clippy::needless_range_loop)]
fn fill(
    pipe: &Pipeline,
    t: &Targets,
    rect: (u32, u32, u32, u32),
    s: [&Screen; 3],
    v: [&Vertex; 3],
    flat: &[[u32; 4]; 32],
    front: bool,
    primitive: u32,
) {
    // Order the vertices clockwise on screen.
    let (s, v) = {
        let a = (s[1].x - s[0].x) * (s[2].y - s[0].y) - (s[2].x - s[0].x) * (s[1].y - s[0].y);
        match a.cmp(&0) {
            core::cmp::Ordering::Equal => return,
            core::cmp::Ordering::Less => ([s[0], s[2], s[1]], [v[0], v[2], v[1]]),
            core::cmp::Ordering::Greater => (s, v),
        }
    };
    let area = (s[1].x - s[0].x) * (s[2].y - s[0].y) - (s[2].x - s[0].x) * (s[1].y - s[0].y);
    // Edge k runs from vertex k+1 to vertex k+2 (opposite vertex k).
    let edges: [(i64, i64, i64, i64, i64); 3] = core::array::from_fn(|k| {
        let a = s[(k + 1) % 3];
        let b = s[(k + 2) % 3];
        let (dx, dy) = (b.x - a.x, b.y - a.y);
        let top_left = dy < 0 || (dy == 0 && dx > 0);
        (a.x, a.y, dx, dy, if top_left { 0 } else { 1 })
    });
    let edge = |k: usize, px: i64, py: i64| {
        let (ax, ay, dx, dy, _) = edges[k];
        dx * (py - ay) - dy * (px - ax)
    };
    let sub = SUBPIXEL as i64;
    let min = |f: &dyn Fn(&Screen) -> i64| s.iter().map(|v| f(v)).min().unwrap();
    let max = |f: &dyn Fn(&Screen) -> i64| s.iter().map(|v| f(v)).max().unwrap();
    let bx0 = ((min(&|v| v.x) / sub).max(rect.0 as i64)) as u32;
    let by0 = ((min(&|v| v.y) / sub).max(rect.1 as i64)) as u32;
    let bx1 = ((max(&|v| v.x) / sub + 1).min(rect.2 as i64)).max(0) as u32;
    let by1 = ((max(&|v| v.y) / sub + 1).min(rect.3 as i64)).max(0) as u32;
    let areaf = area as f32;
    let ps = pipe.ps;
    let k = pipe.ps_cb.to_vec();
    let bound = Bound { constants: &k, resources: &pipe.ps_res };
    let early = ps.is_none_or(|p| !p.writes_depth && !p.may_discard);
    let quads = ps.is_some_and(|p| p.derivatives);
    let mut lanes: Option<[Regs; 4]> = ps.map(|p| core::array::from_fn(|_| Regs::new(p)));
    // The pixel shader's inputs at a pixel (helpers outside the triangle
    // included), and the pixel's depth.
    let setup = |r: &mut Regs, p: &Program, px: u32, py: u32, l: [f32; 3]| {
        let z = l[0] * s[0].z + l[1] * s[1].z + l[2] * s[2].z;
        let ql = [l[0] * s[0].q, l[1] * s[1].q, l[2] * s[2].q];
        let qs = ql[0] + ql[1] + ql[2];
        let pl = ql.map(|x| x / qs);
        for reg in 0..32 {
            let mode = p.interpolation[reg];
            match p.input_system[reg] {
                dxbc::NAME_POSITION => {
                    r.v[reg] = [
                        (px as f32 + 0.5).to_bits(),
                        (py as f32 + 0.5).to_bits(),
                        z.to_bits(),
                        qs.to_bits(),
                    ];
                    continue;
                }
                dxbc::NAME_IS_FRONT_FACE => {
                    r.v[reg] = [if front { u32::MAX } else { 0 }; 4];
                    continue;
                }
                dxbc::NAME_PRIMITIVE_ID => {
                    r.v[reg] = [primitive; 4];
                    continue;
                }
                _ => {}
            }
            let Some(from) = pipe.link[reg] else { continue };
            let from = from as usize % 32;
            if mode == dxbc::CONSTANT {
                r.v[reg] = flat[from];
                continue;
            }
            let wts = if matches!(mode, dxbc::LINEAR_NOPERSPECTIVE | 5 | 7) { l } else { pl };
            r.v[reg] = core::array::from_fn(|c| {
                (wts[0] * fl(v[0].out[from][c])
                    + wts[1] * fl(v[1].out[from][c])
                    + wts[2] * fl(v[2].out[from][c]))
                .to_bits()
            });
        }
        r.discarded = false;
        r.depth = z.to_bits();
        for o in r.o.iter_mut() {
            *o = [0; 4];
        }
        z
    };
    let mut py = by0 & !1;
    while py < by1 {
        let mut px = bx0 & !1;
        while px < bx1 {
            // The quad's pixels: covered, and where.
            let mut live = 0u8;
            let mut bary = [[0f32; 3]; 4];
            let mut depth = [0f32; 4];
            for q in 0..4 {
                let (x, y) = (px + (q as u32 & 1), py + (q as u32 >> 1));
                let (cx, cy) = (x as i64 * sub + sub / 2, y as i64 * sub + sub / 2);
                let w: [i64; 3] = core::array::from_fn(|e| edge(e, cx, cy));
                bary[q] = w.map(|e| e as f32 / areaf);
                let inside = (0..3).all(|e| w[e] - edges[e].4 >= 0)
                    && x >= bx0
                    && x < bx1
                    && y >= by0
                    && y < by1;
                if inside {
                    live |= 1 << q;
                }
            }
            if live == 0 {
                px += 2;
                continue;
            }
            for q in 0..4 {
                let l = bary[q];
                depth[q] = l[0] * s[0].z + l[1] * s[1].z + l[2] * s[2].z;
                if live & (1 << q) != 0 && early {
                    let (x, y) = (px + (q as u32 & 1), py + (q as u32 >> 1));
                    if !depth_test(pipe, t, x, y, depth[q], true) {
                        live &= !(1 << q);
                    }
                }
            }
            if live == 0 {
                px += 2;
                continue;
            }
            let mut out = [[[0u32; 4]; 8]; 4];
            if let (Some(p), Some(r)) = (ps, lanes.as_mut()) {
                for q in 0..4 {
                    if quads || live & (1 << q) != 0 {
                        let (x, y) = (px + (q as u32 & 1), py + (q as u32 >> 1));
                        setup(&mut r[q], p, x, y, bary[q]);
                    }
                }
                if quads {
                    dxbc::run_quad(p, r, &bound);
                } else {
                    for q in 0..4 {
                        if live & (1 << q) != 0 {
                            dxbc::run(p, &mut r[q], &bound);
                        }
                    }
                }
                for q in 0..4 {
                    if r[q].discarded {
                        live &= !(1 << q);
                    }
                    if p.writes_depth {
                        depth[q] = fl(r[q].depth).clamp(0.0, 1.0);
                    }
                    out[q].copy_from_slice(&r[q].o[..8]);
                }
            }
            for q in 0..4 {
                if live & (1 << q) == 0 {
                    continue;
                }
                let (x, y) = (px + (q as u32 & 1), py + (q as u32 >> 1));
                if !early && !depth_test(pipe, t, x, y, depth[q], true) {
                    continue;
                }
                for (i, tgt) in t.colour.iter().enumerate() {
                    if let Some((surf, pack)) = tgt {
                        let c = out[q][i].map(fl);
                        write_colour(pipe, surf, *pack, pipe.blend.target(i), x, y, c);
                    }
                }
            }
            px += 2;
        }
        py += 2;
    }
}

/// The depth test, and the depth write when it passes.
fn depth_test(pipe: &Pipeline, t: &Targets, x: u32, y: u32, z: f32, write: bool) -> bool {
    let Some(d) = &t.depth else { return true };
    if !pipe.depth.depth_enable() {
        return true;
    }
    let p = d.at(x, y);
    // SAFETY: (x, y) is inside the depth surface (the pixel rectangle is
    // clamped to it) and the format says the texel's size.
    let old = unsafe {
        match d.format {
            40 | 20 => (p as *const f32).read_unaligned(),
            45 => ((p as *const u32).read_unaligned() & 0xff_ffff) as f32 / 16_777_215.0,
            55 => (p as *const u16).read_unaligned() as f32 / 65535.0,
            _ => return true,
        }
    };
    let z = z.clamp(0.0, 1.0);
    // Compare at the depth buffer's precision.
    let zq = match d.format {
        45 => d3d11res::unorm24(z) as f32 / 16_777_215.0,
        55 => d3d11res::unorm16(z) as f32 / 65535.0,
        _ => z,
    };
    let pass = match pipe.depth.depth_func() {
        1 => false,
        2 => zq < old,
        3 => zq == old,
        4 => zq <= old,
        5 => zq > old,
        6 => zq != old,
        7 => zq >= old,
        _ => true,
    };
    if pass && write && pipe.depth.depth_write() {
        // SAFETY: as above.
        unsafe {
            match d.format {
                40 | 20 => (p as *mut f32).write_unaligned(z),
                45 => {
                    let raw = (p as *const u32).read_unaligned();
                    let n = d3d11res::unorm24(z);
                    (p as *mut u32).write_unaligned((raw & 0xff00_0000) | n)
                }
                _ => (p as *mut u16).write_unaligned(d3d11res::unorm16(z)),
            }
        }
    }
    pass
}

/// A texel of the formats colour writes read back for blending.
fn unpack(format: u32, p: *const u8) -> [f32; 4] {
    // SAFETY: `p` is a texel of `format` inside its surface.
    unsafe {
        let b = |i: usize| p.add(i).read() as f32 / 255.0;
        let w = |i: usize| (p.add(4 * i) as *const f32).read_unaligned();
        let h = |i: usize| half_to_f32((p.add(2 * i) as *const u16).read_unaligned());
        match format {
            28 => [b(0), b(1), b(2), b(3)],
            29 => [srgb_to_linear(b(0)), srgb_to_linear(b(1)), srgb_to_linear(b(2)), b(3)],
            87 => [b(2), b(1), b(0), b(3)],
            88 | 93 => [b(2), b(1), b(0), 1.0],
            91 => [srgb_to_linear(b(2)), srgb_to_linear(b(1)), srgb_to_linear(b(0)), b(3)],
            2 => [w(0), w(1), w(2), w(3)],
            10 => [h(0), h(1), h(2), h(3)],
            34 => [h(0), h(1), 0.0, 1.0],
            41 => [w(0), 0.0, 0.0, 1.0],
            54 => [h(0), 0.0, 0.0, 1.0],
            49 => [b(0), b(1), 0.0, 1.0],
            61 => [b(0), 0.0, 0.0, 1.0],
            65 => [0.0, 0.0, 0.0, b(0)],
            _ => [0.0; 4],
        }
    }
}

fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        foddi_math::pow(((v + 0.055) / 1.055) as f64, 2.4) as f32
    }
}

fn factor(f: u32, src: [f32; 4], dst: [f32; 4], k: [f32; 4], alpha: bool) -> [f32; 4] {
    let one = |v: [f32; 4]| v.map(|x| 1.0 - x);
    let x = match f {
        1 => [0.0; 4],
        3 | 16 => src,
        4 | 17 => one(src),
        5 | 18 => [src[3]; 4],
        6 | 19 => [1.0 - src[3]; 4],
        7 => [dst[3]; 4],
        8 => [1.0 - dst[3]; 4],
        9 => dst,
        10 => one(dst),
        11 => {
            let a = src[3].min(1.0 - dst[3]);
            [a, a, a, 1.0]
        }
        14 => k,
        15 => one(k),
        _ => [1.0; 4],
    };
    if alpha { [x[3]; 4] } else { x }
}

fn combine(op: u32, s: f32, d: f32, fs: f32, fd: f32) -> f32 {
    match op {
        2 => s * fs - d * fd,
        3 => d * fd - s * fs,
        4 => s.min(d),
        5 => s.max(d),
        _ => s * fs + d * fd,
    }
}

fn write_colour(
    pipe: &Pipeline,
    surf: &Surface,
    pack: Pack,
    b: Target,
    x: u32,
    y: u32,
    src: [f32; 4],
) {
    if b.write == 0 {
        return;
    }
    let p = surf.at(x, y);
    let mut colour = src;
    if b.enable || b.write != 0xf {
        let dst = unpack(surf.format, p);
        if b.enable {
            let fs = factor(b.src, src, dst, pipe.factor, false);
            let fd = factor(b.dst, src, dst, pipe.factor, false);
            let fsa = factor(b.src_alpha, src, dst, pipe.factor, true);
            let fda = factor(b.dst_alpha, src, dst, pipe.factor, true);
            for c in 0..3 {
                colour[c] = combine(b.op, src[c], dst[c], fs[c], fd[c]);
            }
            colour[3] = combine(b.op_alpha, src[3], dst[3], fsa[3], fda[3]);
        }
        for c in 0..4 {
            if b.write & (1 << c) == 0 {
                colour[c] = dst[c];
            }
        }
    }
    let texel = pack(colour);
    // SAFETY: one texel of the surface's format at (x, y).
    unsafe { core::ptr::copy_nonoverlapping(texel.as_ptr(), p, texel.len().min(surf.bytes)) };
}
