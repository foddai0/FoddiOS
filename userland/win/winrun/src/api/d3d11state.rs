//! Direct3D 11 pipeline objects (ADR-0121): vertex and pixel shaders,
//! input layouts, and the blend, depth-stencil and rasterizer states.
//! Written from Microsoft's public documentation of Direct3D 11.

#![allow(clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, Guid, HRESULT, S_FALSE, S_OK, VTable, guarded};
use super::d3d11res::IID_ID3D11DEVICECHILD;
use super::dxbc::{self, Program};
use super::dxgi::{
    Com, add_ref, data, get_private, make, put, query, rd32, rd64, release, set_private,
    set_private_unknown, wr32,
};
use alloc::string::String;
use alloc::vec::Vec;
use libfoddi::println;

const fn guid(d1: u32, d2: u16, d3: u16, d4: [u8; 8]) -> Guid {
    Guid::new(d1, d2, d3, d4)
}

const IID_ID3D11VERTEXSHADER: Guid =
    guid(0x3b301d64, 0xd678, 0x4289, [0x88, 0x97, 0x22, 0xf8, 0x92, 0x8b, 0x72, 0xf3]);
const IID_ID3D11PIXELSHADER: Guid =
    guid(0xea82e40d, 0x51dc, 0x4f33, [0x93, 0xd4, 0xdb, 0x7c, 0x91, 0x25, 0xae, 0x8c]);
const IID_ID3D11INPUTLAYOUT: Guid =
    guid(0xe4819ddc, 0x4cf0, 0x4025, [0xbd, 0x26, 0x5d, 0xe8, 0x2a, 0x3e, 0x07, 0xb7]);
const IID_ID3D11BLENDSTATE: Guid =
    guid(0x75b68faa, 0x347d, 0x4159, [0x8f, 0x45, 0xa0, 0x64, 0x0f, 0x01, 0xcd, 0x9a]);
const IID_ID3D11DEPTHSTENCILSTATE: Guid =
    guid(0x03823efb, 0x8d8f, 0x4e1c, [0x9a, 0xa2, 0xf6, 0x4b, 0xb2, 0xcb, 0xfd, 0xf1]);
const IID_ID3D11SAMPLERSTATE: Guid =
    guid(0xda6fea51, 0x564c, 0x4487, [0x98, 0x10, 0xf0, 0xd0, 0xf9, 0xb4, 0xe3, 0xa5]);
const IID_ID3D11RASTERIZERSTATE: Guid =
    guid(0x9bb4ab81, 0xab1a, 0x4d8f, [0xb5, 0x06, 0xfc, 0x04, 0x20, 0x0b, 0x6e, 0xe7]);

/// Every pipeline object: its device (a reference) and what it holds.
pub struct Child<T> {
    device: u64,
    pub value: T,
}

impl<T> Drop for Child<T> {
    fn drop(&mut self) {
        com::release(self.device);
    }
}

pub struct Shader {
    pub program: Program,
}

/// One element of an input layout, resolved to a vertex shader input
/// register.
#[derive(Clone, Copy)]
pub struct Element {
    pub register: u32,
    pub format: u32,
    pub slot: u32,
    pub offset: u32,
    pub per_instance: bool,
    pub step: u32,
}

pub struct Layout {
    pub elements: Vec<Element>,
}

#[derive(Clone, Copy, Default)]
pub struct Target {
    pub enable: bool,
    pub src: u32,
    pub dst: u32,
    pub op: u32,
    pub src_alpha: u32,
    pub dst_alpha: u32,
    pub op_alpha: u32,
    pub write: u8,
}

/// `D3D11_BLEND_DESC`, as given.
#[derive(Clone, Copy)]
pub struct Blend {
    pub raw: [u32; 66],
}

impl Blend {
    pub fn target(&self, i: usize) -> Target {
        let k = if self.raw[1] != 0 { i } else { 0 };
        let w = &self.raw[2 + 8 * k..10 + 8 * k];
        Target {
            enable: w[0] != 0,
            src: w[1],
            dst: w[2],
            op: w[3],
            src_alpha: w[4],
            dst_alpha: w[5],
            op_alpha: w[6],
            write: w[7] as u8,
        }
    }
}

/// The default blend state: no blending, all channels written.
pub fn default_blend() -> Blend {
    let mut raw = [0u32; 66];
    for k in 0..8 {
        raw[2 + 8 * k..10 + 8 * k].copy_from_slice(&[0, 2, 1, 1, 2, 1, 1, 0xf]);
    }
    Blend { raw }
}

/// `D3D11_DEPTH_STENCIL_DESC`, as given (13 words).
#[derive(Clone, Copy)]
pub struct DepthStencil {
    pub raw: [u32; 13],
}

impl DepthStencil {
    pub fn depth_enable(&self) -> bool {
        self.raw[0] != 0
    }
    pub fn depth_write(&self) -> bool {
        self.raw[1] != 0
    }
    pub fn depth_func(&self) -> u32 {
        self.raw[2]
    }
    pub fn stencil_enable(&self) -> bool {
        self.raw[3] != 0
    }
}

pub fn default_depth() -> DepthStencil {
    DepthStencil { raw: [1, 1, 2, 0, 0xffff, 1, 1, 1, 8, 1, 1, 1, 8] }
}

/// `D3D11_RASTERIZER_DESC`, as given (10 words).
#[derive(Clone, Copy)]
pub struct Rasterizer {
    pub raw: [u32; 10],
}

impl Rasterizer {
    pub fn fill_wireframe(&self) -> bool {
        self.raw[0] == 2
    }
    /// 1 none, 2 front, 3 back.
    pub fn cull(&self) -> u32 {
        self.raw[1]
    }
    pub fn front_ccw(&self) -> bool {
        self.raw[2] != 0
    }
    pub fn depth_clip(&self) -> bool {
        self.raw[6] != 0
    }
    pub fn scissor(&self) -> bool {
        self.raw[7] != 0
    }
}

/// `D3D11_SAMPLER_DESC`, as given (13 words).
#[derive(Clone, Copy)]
pub struct Sampler {
    pub raw: [u32; 13],
}

impl Sampler {
    pub fn filter(&self) -> u32 {
        self.raw[0]
    }
    pub fn address(&self) -> [u32; 3] {
        [self.raw[1], self.raw[2], self.raw[3]]
    }
    pub fn bias(&self) -> f32 {
        f32::from_bits(self.raw[4])
    }
    pub fn comparison(&self) -> u32 {
        self.raw[6]
    }
    pub fn border(&self) -> [f32; 4] {
        core::array::from_fn(|i| f32::from_bits(self.raw[7 + i]))
    }
    pub fn lod_range(&self) -> (f32, f32) {
        (f32::from_bits(self.raw[11]), f32::from_bits(self.raw[12]))
    }
}

/// The sampler of a slot with none bound: linear filtering, clamped
/// addresses, every level.
pub fn default_sampler() -> Sampler {
    let mut raw = [0u32; 13];
    raw[0] = 0x15;
    raw[1..4].copy_from_slice(&[3, 3, 3]);
    raw[5] = 1;
    raw[6] = 1;
    for v in &mut raw[7..11] {
        *v = 1.0f32.to_bits();
    }
    raw[11] = (-f32::MAX).to_bits();
    raw[12] = f32::MAX.to_bits();
    Sampler { raw }
}

pub fn default_rasterizer() -> Rasterizer {
    Rasterizer { raw: [3, 3, 0, 0, 0, 0, 1, 0, 0, 0] }
}

macro_rules! child_type {
    ($t:ty, $vt:ident, $n:literal, $iid:ident) => {
        impl Com for Child<$t> {
            const VTABLES: [*const (); 4] = [
                &$vt as *const VTable<$n> as *const (),
                core::ptr::null(),
                core::ptr::null(),
                core::ptr::null(),
            ];
            fn interface(iid: &Guid) -> Option<usize> {
                [$iid, IID_ID3D11DEVICECHILD].contains(iid).then_some(0)
            }
        }
    };
}

/// Vertex and pixel shaders are separate types so that one cannot be
/// bound as the other.
pub struct VertexShader(pub Shader);
pub struct PixelShader(pub Shader);

child_type!(VertexShader, VS_VTABLE, 7, IID_ID3D11VERTEXSHADER);
child_type!(PixelShader, PS_VTABLE, 7, IID_ID3D11PIXELSHADER);
child_type!(Layout, LAYOUT_VTABLE, 7, IID_ID3D11INPUTLAYOUT);
child_type!(Blend, BLEND_VTABLE, 8, IID_ID3D11BLENDSTATE);
child_type!(DepthStencil, DEPTH_VTABLE, 8, IID_ID3D11DEPTHSTENCILSTATE);
child_type!(Rasterizer, RASTER_VTABLE, 8, IID_ID3D11RASTERIZERSTATE);
child_type!(Sampler, SAMPLER_VTABLE, 8, IID_ID3D11SAMPLERSTATE);

/// The object of type `T` behind `p`, if `p` is one of ours.
pub(super) fn child<T>(p: u64) -> Option<&'static mut T>
where
    Child<T>: Com,
{
    if p == 0 {
        return None;
    }
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { (p as *const *const ()).read() };
    (vt == <Child<T> as Com>::VTABLES[0]).then(|| &mut data::<Child<T>, 0>(p).value)
}

extern "win64" fn get_device<T>(this: u64, out: *mut u64)
where
    Child<T>: Com,
{
    if out.is_null() {
        return;
    }
    guarded(|| {
        let d = data::<Child<T>, 0>(this).device;
        com::add_ref(d);
        put(out, d);
    })
}

fn give<T>(device: u64, value: T, out: *mut u64) -> HRESULT
where
    Child<T>: Com,
{
    if out.is_null() {
        return S_FALSE;
    }
    com::add_ref(device);
    put(out, make(Child { device, value }));
    S_OK
}

fn bytes(p: u64, n: u64) -> &'static [u8] {
    if p == 0 || n == 0 {
        return &[];
    }
    // SAFETY: the program's bytecode of `n` bytes.
    unsafe { core::slice::from_raw_parts(p as *const u8, n as usize) }
}

fn shader_program(code: u64, len: u64, kind: u32, out: *mut u64) -> Result<Program, HRESULT> {
    if !out.is_null() {
        put(out, 0);
    }
    if code == 0 {
        return Err(E_INVALIDARG);
    }
    match dxbc::parse(bytes(code, len)) {
        Ok(p) if p.kind == kind => Ok(p),
        Ok(_) => {
            println!("winrun: a shader of the wrong kind was refused");
            Err(E_INVALIDARG)
        }
        Err(why) => {
            println!("winrun: a shader was refused: {}", why);
            Err(E_INVALIDARG)
        }
    }
}

/// `CreateVertexShader(bytecode, length, linkage, out)`.
pub extern "win64" fn create_vertex_shader(
    this: u64,
    code: u64,
    len: u64,
    _linkage: u64,
    out: *mut u64,
) -> HRESULT {
    guarded(|| match shader_program(code, len, dxbc::VERTEX, out) {
        Ok(program) => give(this, VertexShader(Shader { program }), out),
        Err(e) => e,
    })
}

/// `CreatePixelShader(bytecode, length, linkage, out)`.
pub extern "win64" fn create_pixel_shader(
    this: u64,
    code: u64,
    len: u64,
    _linkage: u64,
    out: *mut u64,
) -> HRESULT {
    guarded(|| match shader_program(code, len, dxbc::PIXEL, out) {
        Ok(program) => give(this, PixelShader(Shader { program }), out),
        Err(e) => e,
    })
}

fn c_string(p: u64) -> String {
    let mut s = String::new();
    if p == 0 {
        return s;
    }
    for i in 0..256 {
        // SAFETY: the program's NUL-terminated semantic name.
        let c = unsafe { ((p + i) as *const u8).read() };
        if c == 0 {
            break;
        }
        s.push((c as char).to_ascii_uppercase());
    }
    s
}

/// `D3D11_APPEND_ALIGNED_ELEMENT`.
const APPEND: u32 = u32::MAX;

/// `CreateInputLayout(elements, count, bytecode, length, out)`.
pub extern "win64" fn create_input_layout(
    this: u64,
    descs: u64,
    n: u32,
    code: u64,
    len: u64,
    out: *mut u64,
) -> HRESULT {
    if !out.is_null() {
        put(out, 0);
    }
    if (descs == 0 && n != 0) || code == 0 || n > 32 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let Some(sig) = dxbc::input_signature(bytes(code, len)) else {
            println!("winrun: CreateInputLayout got no vertex shader signature");
            return E_INVALIDARG;
        };
        let mut elements = Vec::new();
        let mut next = [0u32; 32];
        for i in 0..n as u64 {
            let d = descs + 32 * i;
            let name = c_string(rd64(d, 0));
            let index = rd32(d, 8);
            let format = rd32(d, 12);
            let slot = rd32(d, 16);
            let given = rd32(d, 20);
            let Some(size) = super::d3d11res::format(format).map(|f| f.bytes) else {
                return E_INVALIDARG;
            };
            if slot >= 32 {
                return E_INVALIDARG;
            }
            let offset = if given == APPEND { next[slot as usize] } else { given };
            next[slot as usize] = offset + size;
            let Some(e) = sig.iter().find(|e| e.name == name && e.index == index) else {
                // Elements the shader does not read are allowed.
                continue;
            };
            elements.push(Element {
                register: e.register,
                format,
                slot,
                offset,
                per_instance: rd32(d, 24) == 1,
                step: rd32(d, 28),
            });
        }
        for e in &sig {
            let system = e.system != 0 || e.name.starts_with("SV_");
            if !system && !elements.iter().any(|x| x.register == e.register) {
                println!(
                    "winrun: CreateInputLayout: the shader's input {}{} has no element",
                    e.name, e.index
                );
                return E_INVALIDARG;
            }
        }
        give(this, Layout { elements }, out)
    })
}

fn read_words<const N: usize>(p: u64) -> [u32; N] {
    core::array::from_fn(|i| rd32(p, 4 * i as u64))
}

/// `CreateBlendState(desc, out)`.
pub extern "win64" fn create_blend_state(this: u64, desc: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let mut raw = read_words::<66>(desc);
        for k in 0..8 {
            raw[9 + 8 * k] &= 0xff;
        }
        give(this, Blend { raw }, out)
    })
}

/// `CreateDepthStencilState(desc, out)`.
pub extern "win64" fn create_depth_state(this: u64, desc: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    guarded(|| give(this, DepthStencil { raw: read_words::<13>(desc) }, out))
}

/// `CreateRasterizerState(desc, out)`.
pub extern "win64" fn create_rasterizer_state(this: u64, desc: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    guarded(|| give(this, Rasterizer { raw: read_words::<10>(desc) }, out))
}

/// `CreateSamplerState(desc, out)`.
pub extern "win64" fn create_sampler_state(this: u64, desc: u64, out: *mut u64) -> HRESULT {
    if desc == 0 {
        return E_INVALIDARG;
    }
    guarded(|| give(this, Sampler { raw: read_words::<13>(desc) }, out))
}

extern "win64" fn sampler_desc(this: u64, out: u64) {
    if out != 0 {
        guarded(|| {
            for (i, v) in data::<Child<Sampler>, 0>(this).value.raw.iter().enumerate() {
                wr32(out, 4 * i as u64, *v);
            }
        })
    }
}

extern "win64" fn blend_desc(this: u64, out: u64) {
    if out != 0 {
        guarded(|| {
            for (i, v) in data::<Child<Blend>, 0>(this).value.raw.iter().enumerate() {
                wr32(out, 4 * i as u64, *v);
            }
        })
    }
}

extern "win64" fn depth_desc(this: u64, out: u64) {
    if out != 0 {
        guarded(|| {
            for (i, v) in data::<Child<DepthStencil>, 0>(this).value.raw.iter().enumerate() {
                wr32(out, 4 * i as u64, *v);
            }
        })
    }
}

extern "win64" fn raster_desc(this: u64, out: u64) {
    if out != 0 {
        guarded(|| {
            for (i, v) in data::<Child<Rasterizer>, 0>(this).value.raw.iter().enumerate() {
                wr32(out, 4 * i as u64, *v);
            }
        })
    }
}

macro_rules! child_vtable {
    ($name:ident, $t:ty, $n:literal $(, $extra:expr)*) => {
        static $name: VTable<$n> = VTable([
            query::<Child<$t>, 0> as *const (),
            add_ref::<Child<$t>, 0> as *const (),
            release::<Child<$t>, 0> as *const (),
            get_device::<$t> as *const (),
            get_private::<Child<$t>, 0> as *const (),
            set_private::<Child<$t>, 0> as *const (),
            set_private_unknown::<Child<$t>, 0> as *const (),
            $($extra,)*
        ]);
    };
}

child_vtable!(VS_VTABLE, VertexShader, 7);
child_vtable!(PS_VTABLE, PixelShader, 7);
child_vtable!(LAYOUT_VTABLE, Layout, 7);
child_vtable!(BLEND_VTABLE, Blend, 8, blend_desc as *const ());
child_vtable!(DEPTH_VTABLE, DepthStencil, 8, depth_desc as *const ());
child_vtable!(RASTER_VTABLE, Rasterizer, 8, raster_desc as *const ());
child_vtable!(SAMPLER_VTABLE, Sampler, 8, sampler_desc as *const ());
