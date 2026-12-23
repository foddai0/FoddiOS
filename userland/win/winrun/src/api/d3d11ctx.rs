//! The Direct3D 11 immediate context (ADR-0120, ADR-0089): the input
//! assembler's and the rasterizer's state, render targets, clears, copies,
//! `UpdateSubresource` and `Map`. Drawing comes with the next day of the
//! plan; its methods are reported by name until then (ADR-0087).

#![allow(clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, Guid, HRESULT, S_OK, VTable, guarded};
use super::d3d11draw;
use super::d3d11res::{
    self, CPU_ACCESS_READ, CPU_ACCESS_WRITE, IID_ID3D11DEVICECHILD, Kind, Res, USAGE_DYNAMIC,
    USAGE_STAGING, colour_clear, resource_of, view_of,
};
use super::d3d11state::{
    Blend, DepthStencil, PixelShader, Rasterizer, Sampler, VertexShader, child,
};
use super::dxgi::{
    Com, add_ref, data, get_private, make, missing, put, query, rd32, rd64, release, set_private,
    set_private_unknown, wr32, wr64,
};
use alloc::vec::Vec;
use libfoddi::println;

const IID_ID3D11DEVICECONTEXT: Guid =
    Guid::new(0xc0bfa96c, 0xe089, 0x44fb, [0x8e, 0xaf, 0x26, 0xf8, 0x79, 0x61, 0x90, 0xda]);

const MAP_READ: u32 = 1;
const MAP_WRITE: u32 = 2;
const MAP_READ_WRITE: u32 = 3;
const MAP_WRITE_DISCARD: u32 = 4;
const MAP_WRITE_NO_OVERWRITE: u32 = 5;
const CLEAR_DEPTH: u32 = 1;
const CLEAR_STENCIL: u32 = 2;
const VERTEX_SLOTS: usize = 32;
const TARGET_SLOTS: usize = 8;
const VIEWPORTS: usize = 16;
const CONSTANT_SLOTS: usize = 14;
const RESOURCE_SLOTS: usize = 128;
const SAMPLER_SLOTS: usize = 16;
const ONE: u32 = 0x3f80_0000;

#[derive(Clone, Copy, Default)]
pub struct VertexSlot {
    pub buffer: u64,
    pub stride: u32,
    pub offset: u32,
}

pub struct Context {
    /// The device's `ID3D11Device` pointer (no reference: the device holds
    /// the context).
    device: u64,
    /// The bound render target views and the depth-stencil view (a
    /// reference each, 0 for none).
    pub targets: Vec<u64>,
    pub depth: u64,
    pub layout: u64,
    pub vertex: [VertexSlot; VERTEX_SLOTS],
    pub index: (u64, u32, u32),
    pub topology: u32,
    /// `D3D11_VIEWPORT`s as the program gave them (six floats' bits).
    pub viewports: Vec<[u32; 6]>,
    pub scissors: Vec<[u32; 4]>,
    /// The shaders, constant buffers and states (a reference each).
    pub vs: u64,
    pub ps: u64,
    pub vs_cb: [u64; CONSTANT_SLOTS],
    pub ps_cb: [u64; CONSTANT_SLOTS],
    pub blend: u64,
    pub blend_factor: [u32; 4],
    pub sample_mask: u32,
    pub depth_state: u64,
    pub stencil_ref: u32,
    pub raster: u64,
    /// Shader resource views and samplers of the two stages (a reference
    /// each).
    pub vs_srv: Vec<u64>,
    pub ps_srv: Vec<u64>,
    pub vs_samplers: [u64; SAMPLER_SLOTS],
    pub ps_samplers: [u64; SAMPLER_SLOTS],
}

impl Drop for Context {
    fn drop(&mut self) {
        clear_state(self);
    }
}

impl Com for Context {
    const VTABLES: [*const (); 4] = [
        &CONTEXT_VTABLE as *const VTable<115> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_ID3D11DEVICECONTEXT, IID_ID3D11DEVICECHILD].contains(iid).then_some(0)
    }
}

/// A new immediate context of `device` (an `ID3D11Device` pointer).
pub fn new_context(device: u64) -> u64 {
    make(Context {
        device,
        targets: Vec::new(),
        depth: 0,
        layout: 0,
        vertex: [VertexSlot::default(); VERTEX_SLOTS],
        index: (0, 0, 0),
        topology: 0,
        viewports: Vec::new(),
        scissors: Vec::new(),
        vs: 0,
        ps: 0,
        vs_cb: [0; CONSTANT_SLOTS],
        ps_cb: [0; CONSTANT_SLOTS],
        blend: 0,
        blend_factor: [ONE; 4],
        sample_mask: u32::MAX,
        depth_state: 0,
        stencil_ref: 0,
        raster: 0,
        vs_srv: alloc::vec![0; RESOURCE_SLOTS],
        ps_srv: alloc::vec![0; RESOURCE_SLOTS],
        vs_samplers: [0; SAMPLER_SLOTS],
        ps_samplers: [0; SAMPLER_SLOTS],
    })
}

fn ctx(this: u64) -> &'static mut Context {
    data::<Context, 0>(this)
}

/// Replaces a held reference.
fn hold(slot: &mut u64, new: u64) {
    if new != 0 {
        com::add_ref(new);
    }
    let old = core::mem::replace(slot, new);
    if old != 0 {
        com::release(old);
    }
}

fn clear_state(c: &mut Context) {
    for t in c.targets.drain(..) {
        if t != 0 {
            com::release(t);
        }
    }
    hold(&mut c.depth, 0);
    hold(&mut c.layout, 0);
    for v in c.vertex.iter_mut() {
        hold(&mut v.buffer, 0);
        *v = VertexSlot::default();
    }
    hold(&mut c.index.0, 0);
    c.index = (0, 0, 0);
    c.topology = 0;
    c.viewports.clear();
    c.scissors.clear();
    hold(&mut c.vs, 0);
    hold(&mut c.ps, 0);
    for b in c.vs_cb.iter_mut().chain(c.ps_cb.iter_mut()) {
        hold(b, 0);
    }
    hold(&mut c.blend, 0);
    c.blend_factor = [ONE; 4];
    c.sample_mask = u32::MAX;
    hold(&mut c.depth_state, 0);
    c.stencil_ref = 0;
    hold(&mut c.raster, 0);
    for v in c.vs_srv.iter_mut().chain(c.ps_srv.iter_mut()) {
        hold(v, 0);
    }
    for v in c.vs_samplers.iter_mut().chain(c.ps_samplers.iter_mut()) {
        hold(v, 0);
    }
}

/// Binds `n` objects from the program's array into `slots` from `start`;
/// `ok` says which objects are of the right kind.
fn set_slots(slots: &mut [u64], start: u32, n: u32, items: u64, ok: fn(u64) -> bool) {
    for i in 0..n as usize {
        let at = start as usize + i;
        if at >= slots.len() {
            break;
        }
        let p = if items == 0 { 0 } else { rd64(items, 8 * i as u64) };
        hold(&mut slots[at], if p == 0 || ok(p) { p } else { 0 });
    }
}

fn get_slots(slots: &[u64], start: u32, n: u32, out: u64) {
    if out == 0 {
        return;
    }
    for i in 0..n as usize {
        let p = slots.get(start as usize + i).copied().unwrap_or(0);
        get_held(p, (out + 8 * i as u64) as *mut u64);
    }
}

fn is_srv(p: u64) -> bool {
    view_of(p, Kind::Shader).is_some()
}

fn is_sampler(p: u64) -> bool {
    child::<Sampler>(p).is_some()
}

extern "win64" fn c_ps_set_srv(this: u64, start: u32, n: u32, views: u64) {
    guarded(|| set_slots(&mut ctx(this).ps_srv, start, n, views, is_srv));
}

extern "win64" fn c_vs_set_srv(this: u64, start: u32, n: u32, views: u64) {
    guarded(|| set_slots(&mut ctx(this).vs_srv, start, n, views, is_srv));
}

extern "win64" fn c_ps_get_srv(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_slots(&ctx(this).ps_srv, start, n, out));
}

extern "win64" fn c_vs_get_srv(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_slots(&ctx(this).vs_srv, start, n, out));
}

extern "win64" fn c_ps_set_samplers(this: u64, start: u32, n: u32, items: u64) {
    guarded(|| set_slots(&mut ctx(this).ps_samplers, start, n, items, is_sampler));
}

extern "win64" fn c_vs_set_samplers(this: u64, start: u32, n: u32, items: u64) {
    guarded(|| set_slots(&mut ctx(this).vs_samplers, start, n, items, is_sampler));
}

extern "win64" fn c_ps_get_samplers(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_slots(&ctx(this).ps_samplers, start, n, out));
}

extern "win64" fn c_vs_get_samplers(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_slots(&ctx(this).vs_samplers, start, n, out));
}

extern "win64" fn c_draw_instanced(this: u64, count: u32, instances: u32, first: u32, base: u32) {
    guarded(|| d3d11draw::draw(ctx(this), count, first, None, (instances, base)));
}

extern "win64" fn c_draw_indexed_instanced(
    this: u64,
    count: u32,
    instances: u32,
    first: u32,
    base: i32,
    first_instance: u32,
) {
    guarded(|| d3d11draw::draw(ctx(this), count, first, Some(base), (instances, first_instance)));
}

// ---- Shaders, states and drawing ---------------------------------------------------------

extern "win64" fn c_vs_set_shader(this: u64, shader: u64, _classes: u64, _n: u32) {
    guarded(|| {
        let ok = shader == 0 || child::<VertexShader>(shader).is_some();
        hold(&mut ctx(this).vs, if ok { shader } else { 0 });
    })
}

extern "win64" fn c_ps_set_shader(this: u64, shader: u64, _classes: u64, _n: u32) {
    guarded(|| {
        let ok = shader == 0 || child::<PixelShader>(shader).is_some();
        hold(&mut ctx(this).ps, if ok { shader } else { 0 });
    })
}

fn get_held(p: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    if p != 0 {
        com::add_ref(p);
    }
    put(out, p);
}

extern "win64" fn c_vs_get_shader(this: u64, out: *mut u64, _classes: u64, n: *mut u32) {
    guarded(|| get_held(ctx(this).vs, out));
    if !n.is_null() {
        // SAFETY: the program's UINT.
        unsafe { n.write_unaligned(0) };
    }
}

extern "win64" fn c_ps_get_shader(this: u64, out: *mut u64, _classes: u64, n: *mut u32) {
    guarded(|| get_held(ctx(this).ps, out));
    if !n.is_null() {
        // SAFETY: the program's UINT.
        unsafe { n.write_unaligned(0) };
    }
}

fn set_constants(slots: &mut [u64; CONSTANT_SLOTS], start: u32, n: u32, buffers: u64) {
    for i in 0..n as usize {
        let at = start as usize + i;
        if at >= CONSTANT_SLOTS {
            break;
        }
        let b = if buffers == 0 { 0 } else { rd64(buffers, 8 * i as u64) };
        hold(&mut slots[at], b);
    }
}

fn get_constants(slots: &[u64; CONSTANT_SLOTS], start: u32, n: u32, out: u64) {
    if out == 0 {
        return;
    }
    for i in 0..n as usize {
        let b = slots.get(start as usize + i).copied().unwrap_or(0);
        get_held(b, (out + 8 * i as u64) as *mut u64);
    }
}

extern "win64" fn c_vs_set_constants(this: u64, start: u32, n: u32, buffers: u64) {
    guarded(|| set_constants(&mut ctx(this).vs_cb, start, n, buffers));
}

extern "win64" fn c_ps_set_constants(this: u64, start: u32, n: u32, buffers: u64) {
    guarded(|| set_constants(&mut ctx(this).ps_cb, start, n, buffers));
}

extern "win64" fn c_vs_get_constants(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_constants(&ctx(this).vs_cb, start, n, out));
}

extern "win64" fn c_ps_get_constants(this: u64, start: u32, n: u32, out: u64) {
    guarded(|| get_constants(&ctx(this).ps_cb, start, n, out));
}

extern "win64" fn c_set_blend(this: u64, state: u64, factor: u64, mask: u32) {
    guarded(|| {
        let c = ctx(this);
        hold(&mut c.blend, if child::<Blend>(state).is_some() { state } else { 0 });
        c.blend_factor = if factor == 0 {
            [ONE; 4]
        } else {
            core::array::from_fn(|i| rd32(factor, 4 * i as u64))
        };
        c.sample_mask = mask;
    })
}

extern "win64" fn c_get_blend(this: u64, out: *mut u64, factor: u64, mask: *mut u32) {
    guarded(|| {
        let c = ctx(this);
        get_held(c.blend, out);
        if factor != 0 {
            for (i, v) in c.blend_factor.iter().enumerate() {
                wr32(factor, 4 * i as u64, *v);
            }
        }
        if !mask.is_null() {
            // SAFETY: the program's UINT.
            unsafe { mask.write_unaligned(c.sample_mask) };
        }
    })
}

extern "win64" fn c_set_depth_state(this: u64, state: u64, stencil_ref: u32) {
    guarded(|| {
        let c = ctx(this);
        let ok = child::<DepthStencil>(state).is_some();
        hold(&mut c.depth_state, if ok { state } else { 0 });
        c.stencil_ref = stencil_ref;
    })
}

extern "win64" fn c_get_depth_state(this: u64, out: *mut u64, stencil_ref: *mut u32) {
    guarded(|| {
        let c = ctx(this);
        get_held(c.depth_state, out);
        if !stencil_ref.is_null() {
            // SAFETY: the program's UINT.
            unsafe { stencil_ref.write_unaligned(c.stencil_ref) };
        }
    })
}

extern "win64" fn c_set_raster(this: u64, state: u64) {
    guarded(|| {
        let ok = child::<Rasterizer>(state).is_some();
        hold(&mut ctx(this).raster, if ok { state } else { 0 });
    })
}

extern "win64" fn c_get_raster(this: u64, out: *mut u64) {
    guarded(|| get_held(ctx(this).raster, out));
}

extern "win64" fn c_draw(this: u64, count: u32, first: u32) {
    guarded(|| d3d11draw::draw(ctx(this), count, first, None, (1, 0)));
}

extern "win64" fn c_draw_indexed(this: u64, count: u32, first: u32, base: i32) {
    guarded(|| d3d11draw::draw(ctx(this), count, first, Some(base), (1, 0)));
}

extern "win64" fn c_device(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = ctx(this).device;
        com::add_ref(d);
        put(out, d);
    })
}

// ---- Clears -----------------------------------------------------------------------

/// Fills every texel of `subs` of a texture with `texel`'s bytes.
fn fill(res: Res, subs: &[u32], texel: &[u8]) {
    for &s in subs {
        let Some(r) = res.region(s) else { continue };
        let row: Vec<u8> =
            texel.iter().copied().cycle().take(r.sub.width as usize * texel.len()).collect();
        for y in 0..r.sub.rows as usize {
            // SAFETY: inside the subresource (its rows are `pitch` apart and
            // hold `width` texels of `texel.len()` bytes).
            unsafe {
                let p = r.base.add(r.sub.offset + y * r.sub.pitch as usize);
                core::ptr::copy_nonoverlapping(row.as_ptr(), p, row.len());
            }
        }
    }
}

/// `ClearRenderTargetView`: every texel of the view gets the colour.
extern "win64" fn c_clear_rtv(_this: u64, view: u64, colour: u64) {
    if colour == 0 {
        return;
    }
    let rgba: [f32; 4] = core::array::from_fn(|i| f32::from_bits(rd32(colour, 4 * i as u64)));
    guarded(|| {
        let Some(v) = view_of(view, Kind::Target) else { return };
        match colour_clear(v.format) {
            Some(pack) => fill(v.resource, &v.subs, &pack(rgba)),
            None => println!(
                "winrun: ClearRenderTargetView of format {} is not supported yet",
                v.format
            ),
        }
    })
}

// The depth value arrives in xmm3, which winrun's soft-float code cannot
// read: this entry moves it into r9 first.
core::arch::global_asm!(
    ".global winrun_d3d11_clear_dsv",
    "winrun_d3d11_clear_dsv:",
    "movd r9d, xmm3",
    "jmp {target}",
    target = sym clear_dsv,
);

unsafe extern "win64" {
    fn winrun_d3d11_clear_dsv();
}

/// `ClearDepthStencilView(view, flags, depth, stencil)`, with the depth's
/// bits in the fourth argument.
extern "win64" fn clear_dsv(_this: u64, view: u64, flags: u32, depth: u32, stencil: u32) {
    let depth = f32::from_bits(depth);
    let stencil = stencil & 0xff;
    guarded(|| {
        let Some(v) = view_of(view, Kind::Depth) else { return };
        let d = if depth.is_nan() { 0.0 } else { depth.clamp(0.0, 1.0) };
        for &s in &v.subs {
            let Some(r) = v.resource.region(s) else { continue };
            let n = (r.sub.width * r.sub.rows) as usize;
            for i in 0..n {
                let y = i / r.sub.width as usize;
                let x = i % r.sub.width as usize;
                let at = r.sub.offset + y * r.sub.pitch as usize + x * r.fmt.bytes as usize;
                // SAFETY: (x, y) is a texel of the subresource.
                let p = unsafe { r.base.add(at) };
                // SAFETY: as above, with the format's texel size.
                unsafe {
                    match v.format {
                        40 if flags & CLEAR_DEPTH != 0 => {
                            (p as *mut u32).write_unaligned(d.to_bits())
                        }
                        55 if flags & CLEAR_DEPTH != 0 => {
                            (p as *mut u16).write_unaligned(d3d11res::unorm16(d))
                        }
                        45 => {
                            let old = (p as *const u32).read_unaligned();
                            let mut t = old;
                            if flags & CLEAR_DEPTH != 0 {
                                t = (t & 0xff00_0000) | d3d11res::unorm24(d);
                            }
                            if flags & CLEAR_STENCIL != 0 {
                                t = (t & 0x00ff_ffff) | (stencil << 24);
                            }
                            (p as *mut u32).write_unaligned(t);
                        }
                        20 => {
                            if flags & CLEAR_DEPTH != 0 {
                                (p as *mut u32).write_unaligned(d.to_bits());
                            }
                            if flags & CLEAR_STENCIL != 0 {
                                p.add(4).write(stencil as u8);
                            }
                        }
                        _ => {}
                    }
                }
            }
        }
    })
}

// ---- Output merger ------------------------------------------------------------------

extern "win64" fn c_set_targets(this: u64, n: u32, views: u64, depth: u64) {
    guarded(|| {
        let c = ctx(this);
        let mut list = Vec::new();
        for i in 0..(n as usize).min(TARGET_SLOTS) {
            let v = if views == 0 { 0 } else { rd64(views, 8 * i as u64) };
            if v != 0 {
                com::add_ref(v);
            }
            list.push(v);
        }
        for t in core::mem::replace(&mut c.targets, list) {
            if t != 0 {
                com::release(t);
            }
        }
        hold(&mut c.depth, depth);
    })
}

extern "win64" fn c_get_targets(this: u64, n: u32, views: u64, depth: *mut u64) {
    guarded(|| {
        let c = ctx(this);
        if views != 0 {
            for i in 0..n as usize {
                let v = c.targets.get(i).copied().unwrap_or(0);
                if v != 0 {
                    com::add_ref(v);
                }
                wr64(views, 8 * i as u64, v);
            }
        }
        if !depth.is_null() {
            if c.depth != 0 {
                com::add_ref(c.depth);
            }
            put(depth, c.depth);
        }
    })
}

// ---- Input assembler ---------------------------------------------------------------

extern "win64" fn c_set_layout(this: u64, layout: u64) {
    guarded(|| hold(&mut ctx(this).layout, layout));
}

extern "win64" fn c_get_layout(this: u64, out: *mut u64) {
    if out.is_null() {
        return;
    }
    guarded(|| {
        let l = ctx(this).layout;
        if l != 0 {
            com::add_ref(l);
        }
        put(out, l);
    })
}

extern "win64" fn c_set_vertex_buffers(
    this: u64,
    start: u32,
    n: u32,
    buffers: u64,
    strides: u64,
    offsets: u64,
) {
    guarded(|| {
        let c = ctx(this);
        for i in 0..n as usize {
            let Some(slot) = c.vertex.get_mut(start as usize + i) else { break };
            let b = if buffers == 0 { 0 } else { rd64(buffers, 8 * i as u64) };
            hold(&mut slot.buffer, b);
            slot.stride = if strides == 0 { 0 } else { rd32(strides, 4 * i as u64) };
            slot.offset = if offsets == 0 { 0 } else { rd32(offsets, 4 * i as u64) };
        }
    })
}

extern "win64" fn c_get_vertex_buffers(
    this: u64,
    start: u32,
    n: u32,
    buffers: u64,
    strides: u64,
    offsets: u64,
) {
    guarded(|| {
        let c = ctx(this);
        for i in 0..n as usize {
            let s = c.vertex.get(start as usize + i).copied().unwrap_or_default();
            if buffers != 0 {
                if s.buffer != 0 {
                    com::add_ref(s.buffer);
                }
                wr64(buffers, 8 * i as u64, s.buffer);
            }
            if strides != 0 {
                wr32(strides, 4 * i as u64, s.stride);
            }
            if offsets != 0 {
                wr32(offsets, 4 * i as u64, s.offset);
            }
        }
    })
}

extern "win64" fn c_set_index_buffer(this: u64, buffer: u64, format: u32, offset: u32) {
    guarded(|| {
        let c = ctx(this);
        hold(&mut c.index.0, buffer);
        c.index.1 = format;
        c.index.2 = offset;
    })
}

extern "win64" fn c_get_index_buffer(
    this: u64,
    buffer: *mut u64,
    format: *mut u32,
    offset: *mut u32,
) {
    guarded(|| {
        let (b, f, o) = ctx(this).index;
        if !buffer.is_null() {
            if b != 0 {
                com::add_ref(b);
            }
            put(buffer, b);
        }
        // SAFETY: the program's out-parameters, when not null.
        unsafe {
            if !format.is_null() {
                format.write_unaligned(f);
            }
            if !offset.is_null() {
                offset.write_unaligned(o);
            }
        }
    })
}

extern "win64" fn c_set_topology(this: u64, t: u32) {
    guarded(|| ctx(this).topology = t);
}

extern "win64" fn c_get_topology(this: u64, out: *mut u32) {
    if !out.is_null() {
        // SAFETY: the program's D3D11_PRIMITIVE_TOPOLOGY.
        unsafe { out.write_unaligned(guarded(|| ctx(this).topology)) };
    }
}

// ---- Rasterizer state --------------------------------------------------------------

extern "win64" fn c_set_viewports(this: u64, n: u32, vp: u64) {
    guarded(|| {
        let c = ctx(this);
        c.viewports.clear();
        for i in 0..(n as usize).min(VIEWPORTS) {
            c.viewports.push(core::array::from_fn(|k| rd32(vp, 24 * i as u64 + 4 * k as u64)));
        }
    })
}

extern "win64" fn c_get_viewports(this: u64, n: *mut u32, vp: u64) {
    if n.is_null() {
        return;
    }
    guarded(|| {
        let c = ctx(this);
        // SAFETY: the program's count.
        let cap = unsafe { n.read_unaligned() } as usize;
        if vp == 0 {
            // SAFETY: as above.
            unsafe { n.write_unaligned(c.viewports.len() as u32) };
            return;
        }
        for i in 0..cap {
            let v = c.viewports.get(i).copied().unwrap_or_default();
            for (k, x) in v.iter().enumerate() {
                wr32(vp, 24 * i as u64 + 4 * k as u64, *x);
            }
        }
    })
}

extern "win64" fn c_set_scissors(this: u64, n: u32, rects: u64) {
    guarded(|| {
        let c = ctx(this);
        c.scissors.clear();
        for i in 0..(n as usize).min(VIEWPORTS) {
            c.scissors.push(core::array::from_fn(|k| rd32(rects, 16 * i as u64 + 4 * k as u64)));
        }
    })
}

extern "win64" fn c_get_scissors(this: u64, n: *mut u32, rects: u64) {
    if n.is_null() {
        return;
    }
    guarded(|| {
        let c = ctx(this);
        // SAFETY: the program's count.
        let cap = unsafe { n.read_unaligned() } as usize;
        if rects == 0 {
            // SAFETY: as above.
            unsafe { n.write_unaligned(c.scissors.len() as u32) };
            return;
        }
        for i in 0..cap {
            let r = c.scissors.get(i).copied().unwrap_or_default();
            for (k, x) in r.iter().enumerate() {
                wr32(rects, 16 * i as u64 + 4 * k as u64, *x);
            }
        }
    })
}

// ---- Copies -----------------------------------------------------------------------

/// A box of texels: left, top, right, bottom (front and back are 0 and 1
/// for 2D resources).
type Area = (u32, u32, u32, u32);

/// Copies `area` of the source subresource to (`x`, `y`) of the
/// destination's, row by row (in blocks for block formats).
fn copy_rows(dst: &d3d11res::Region, x: u32, y: u32, src: &d3d11res::Region, area: Area) -> bool {
    let (l, t, r, b) = area;
    if r <= l || b <= t || r > src.sub.width || b > src.sub.height {
        return false;
    }
    let (w, h) = (r - l, b - t);
    if x + w > dst.sub.width || y + h > dst.sub.height || dst.fmt != src.fmt {
        return false;
    }
    let blk = src.fmt.block;
    let bytes = src.fmt.bytes as usize;
    let row_bytes = w.div_ceil(blk) as usize * bytes;
    for row in 0..h.div_ceil(blk) as usize {
        let s = src.sub.offset
            + (t / blk) as usize * src.sub.pitch as usize
            + row * src.sub.pitch as usize
            + (l / blk) as usize * bytes;
        let d = dst.sub.offset
            + (y / blk) as usize * dst.sub.pitch as usize
            + row * dst.sub.pitch as usize
            + (x / blk) as usize * bytes;
        // SAFETY: both rows lie inside their subresources (checked above);
        // `copy` allows the same resource as source and destination.
        unsafe { core::ptr::copy(src.base.add(s), dst.base.add(d), row_bytes) };
    }
    true
}

#[allow(clippy::too_many_arguments)]
extern "win64" fn c_copy_region(
    _this: u64,
    dst: u64,
    dst_sub: u32,
    x: u32,
    y: u32,
    z: u32,
    src: u64,
    src_sub: u32,
    area: u64,
) {
    guarded(|| {
        let (Some(d), Some(s)) = (resource_of(dst), resource_of(src)) else { return };
        let (Some(dr), Some(sr)) = (d.region(dst_sub), s.region(src_sub)) else { return };
        let a = if area == 0 {
            (0, 0, sr.sub.width, sr.sub.height)
        } else {
            (rd32(area, 0), rd32(area, 4), rd32(area, 12), rd32(area, 16))
        };
        if z != 0 || !copy_rows(&dr, x, y, &sr, a) {
            println!("winrun: CopySubresourceRegion with a box outside the resources was ignored");
        }
    })
}

extern "win64" fn c_copy_resource(_this: u64, dst: u64, src: u64) {
    guarded(|| {
        let (Some(d), Some(s)) = (resource_of(dst), resource_of(src)) else { return };
        if d == s || d.shape() != s.shape() || d.bytes().len() != s.bytes().len() {
            println!("winrun: CopyResource between resources of different shapes was ignored");
            return;
        }
        let from = s.bytes().clone();
        d.bytes().copy_from_slice(&from);
    })
}

/// `UpdateSubresource`: the program's memory into a subresource.
#[allow(clippy::too_many_arguments)]
extern "win64" fn c_update(
    _this: u64,
    dst: u64,
    sub: u32,
    area: u64,
    src: u64,
    pitch: u32,
    _depth_pitch: u32,
) {
    if src == 0 {
        return;
    }
    guarded(|| {
        let Some(d) = resource_of(dst) else { return };
        let Some(dr) = d.region(sub) else { return };
        let (l, t, r, b) = if area == 0 {
            (0, 0, dr.sub.width, dr.sub.height)
        } else {
            (rd32(area, 0), rd32(area, 4), rd32(area, 12), rd32(area, 16))
        };
        if r <= l || b <= t || r > dr.sub.width || b > dr.sub.height {
            return;
        }
        let blk = dr.fmt.block;
        let bytes = dr.fmt.bytes as usize;
        let row_bytes = (r - l).div_ceil(blk) as usize * bytes;
        let pitch = if matches!(d, Res::Buffer(_)) { row_bytes } else { pitch as usize };
        for row in 0..(b - t).div_ceil(blk) as usize {
            let at = dr.sub.offset
                + ((t / blk) as usize + row) * dr.sub.pitch as usize
                + (l / blk) as usize * bytes;
            // SAFETY: the program's rows, `pitch` apart; the destination row
            // is inside the subresource (checked above).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (src as *const u8).add(row * pitch),
                    dr.base.add(at),
                    row_bytes,
                )
            };
        }
    })
}

// ---- Map ----------------------------------------------------------------------------

/// `Map`: dynamic resources for writing, staging resources as their CPU
/// access flags allow. The pointer is to the resource's own memory.
extern "win64" fn c_map(
    _this: u64,
    resource: u64,
    sub: u32,
    kind: u32,
    _flags: u32,
    out: u64,
) -> HRESULT {
    guarded(|| {
        let Some(r) = resource_of(resource) else { return E_INVALIDARG };
        let (usage, cpu) = (r.usage(), r.cpu());
        let ok = match kind {
            MAP_WRITE_DISCARD | MAP_WRITE_NO_OVERWRITE => usage == USAGE_DYNAMIC,
            MAP_READ => usage == USAGE_STAGING && cpu & CPU_ACCESS_READ != 0,
            MAP_WRITE => usage == USAGE_STAGING && cpu & CPU_ACCESS_WRITE != 0,
            MAP_READ_WRITE => {
                usage == USAGE_STAGING
                    && cpu & (CPU_ACCESS_READ | CPU_ACCESS_WRITE)
                        == CPU_ACCESS_READ | CPU_ACCESS_WRITE
            }
            _ => false,
        };
        let Some(region) = r.region(sub) else { return E_INVALIDARG };
        if !ok {
            if out != 0 {
                wr64(out, 0, 0);
            }
            return E_INVALIDARG;
        }
        if out == 0 {
            return S_OK;
        }
        // SAFETY: inside the resource's memory.
        let p = unsafe { region.base.add(region.sub.offset) };
        wr64(out, 0, p as u64);
        wr32(out, 8, region.sub.pitch);
        wr32(out, 12, region.sub.pitch * region.sub.rows);
        S_OK
    })
}

extern "win64" fn c_unmap(_this: u64, _resource: u64, _sub: u32) {}

extern "win64" fn c_clear_state(this: u64) {
    guarded(|| clear_state(ctx(this)));
}

extern "win64" fn c_flush(_this: u64) {}

/// `GetType`: `D3D11_DEVICE_CONTEXT_IMMEDIATE`; `GetContextFlags`: none.
extern "win64" fn c_zero(_this: u64) -> u32 {
    0
}

static CONTEXT_VTABLE: VTable<115> = VTable([
    query::<Context, 0> as *const (),
    add_ref::<Context, 0> as *const (),
    release::<Context, 0> as *const (),
    c_device as *const (),
    get_private::<Context, 0> as *const (),
    set_private::<Context, 0> as *const (),
    set_private_unknown::<Context, 0> as *const (),
    c_vs_set_constants as *const (),
    c_ps_set_srv as *const (),
    c_ps_set_shader as *const (),
    c_ps_set_samplers as *const (),
    c_vs_set_shader as *const (),
    c_draw_indexed as *const (),
    c_draw as *const (),
    c_map as *const (),
    c_unmap as *const (),
    c_ps_set_constants as *const (),
    c_set_layout as *const (),
    c_set_vertex_buffers as *const (),
    c_set_index_buffer as *const (),
    c_draw_indexed_instanced as *const (),
    c_draw_instanced as *const (),
    missing!("ID3D11DeviceContext::GSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::GSSetShader"),
    c_set_topology as *const (),
    c_vs_set_srv as *const (),
    c_vs_set_samplers as *const (),
    missing!("ID3D11DeviceContext::Begin"),
    missing!("ID3D11DeviceContext::End"),
    missing!("ID3D11DeviceContext::GetData"),
    missing!("ID3D11DeviceContext::SetPredication"),
    missing!("ID3D11DeviceContext::GSSetShaderResources"),
    missing!("ID3D11DeviceContext::GSSetSamplers"),
    c_set_targets as *const (),
    missing!("ID3D11DeviceContext::OMSetRenderTargetsAndUnorderedAccessViews"),
    c_set_blend as *const (),
    c_set_depth_state as *const (),
    missing!("ID3D11DeviceContext::SOSetTargets"),
    missing!("ID3D11DeviceContext::DrawAuto"),
    missing!("ID3D11DeviceContext::DrawIndexedInstancedIndirect"),
    missing!("ID3D11DeviceContext::DrawInstancedIndirect"),
    missing!("ID3D11DeviceContext::Dispatch"),
    missing!("ID3D11DeviceContext::DispatchIndirect"),
    c_set_raster as *const (),
    c_set_viewports as *const (),
    c_set_scissors as *const (),
    c_copy_region as *const (),
    c_copy_resource as *const (),
    c_update as *const (),
    missing!("ID3D11DeviceContext::CopyStructureCount"),
    c_clear_rtv as *const (),
    missing!("ID3D11DeviceContext::ClearUnorderedAccessViewUint"),
    missing!("ID3D11DeviceContext::ClearUnorderedAccessViewFloat"),
    winrun_d3d11_clear_dsv as *const (),
    missing!("ID3D11DeviceContext::GenerateMips"),
    missing!("ID3D11DeviceContext::SetResourceMinLOD"),
    missing!("ID3D11DeviceContext::GetResourceMinLOD"),
    missing!("ID3D11DeviceContext::ResolveSubresource"),
    missing!("ID3D11DeviceContext::ExecuteCommandList"),
    missing!("ID3D11DeviceContext::HSSetShaderResources"),
    missing!("ID3D11DeviceContext::HSSetShader"),
    missing!("ID3D11DeviceContext::HSSetSamplers"),
    missing!("ID3D11DeviceContext::HSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::DSSetShaderResources"),
    missing!("ID3D11DeviceContext::DSSetShader"),
    missing!("ID3D11DeviceContext::DSSetSamplers"),
    missing!("ID3D11DeviceContext::DSSetConstantBuffers"),
    missing!("ID3D11DeviceContext::CSSetShaderResources"),
    missing!("ID3D11DeviceContext::CSSetUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::CSSetShader"),
    missing!("ID3D11DeviceContext::CSSetSamplers"),
    missing!("ID3D11DeviceContext::CSSetConstantBuffers"),
    c_vs_get_constants as *const (),
    c_ps_get_srv as *const (),
    c_ps_get_shader as *const (),
    c_ps_get_samplers as *const (),
    c_vs_get_shader as *const (),
    c_ps_get_constants as *const (),
    c_get_layout as *const (),
    c_get_vertex_buffers as *const (),
    c_get_index_buffer as *const (),
    missing!("ID3D11DeviceContext::GSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::GSGetShader"),
    c_get_topology as *const (),
    c_vs_get_srv as *const (),
    c_vs_get_samplers as *const (),
    missing!("ID3D11DeviceContext::GetPredication"),
    missing!("ID3D11DeviceContext::GSGetShaderResources"),
    missing!("ID3D11DeviceContext::GSGetSamplers"),
    c_get_targets as *const (),
    missing!("ID3D11DeviceContext::OMGetRenderTargetsAndUnorderedAccessViews"),
    c_get_blend as *const (),
    c_get_depth_state as *const (),
    missing!("ID3D11DeviceContext::SOGetTargets"),
    c_get_raster as *const (),
    c_get_viewports as *const (),
    c_get_scissors as *const (),
    missing!("ID3D11DeviceContext::HSGetShaderResources"),
    missing!("ID3D11DeviceContext::HSGetShader"),
    missing!("ID3D11DeviceContext::HSGetSamplers"),
    missing!("ID3D11DeviceContext::HSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::DSGetShaderResources"),
    missing!("ID3D11DeviceContext::DSGetShader"),
    missing!("ID3D11DeviceContext::DSGetSamplers"),
    missing!("ID3D11DeviceContext::DSGetConstantBuffers"),
    missing!("ID3D11DeviceContext::CSGetShaderResources"),
    missing!("ID3D11DeviceContext::CSGetUnorderedAccessViews"),
    missing!("ID3D11DeviceContext::CSGetShader"),
    missing!("ID3D11DeviceContext::CSGetSamplers"),
    missing!("ID3D11DeviceContext::CSGetConstantBuffers"),
    c_clear_state as *const (),
    c_flush as *const (),
    c_zero as *const (),
    c_zero as *const (),
    missing!("ID3D11DeviceContext::FinishCommandList"),
]);
