//! Texture sampling for the Direct3D 11 shaders (ADR-0091): shader
//! resource views and samplers bound to a stage, texel formats read back
//! as shader values, address modes, point and linear filtering within and
//! between mip levels, comparison sampling, `ld` and `resinfo`. Written
//! from Microsoft's public documentation of Direct3D 11's sampling rules.

use super::d3d11res::{Kind, Res, View, texture, view_of};
use super::d3d11state::{self, Sampler, child};
use super::dxbc::{Lod, Resources};
use alloc::vec::Vec;
use core::sync::atomic::{AtomicU32, Ordering};
use libfoddi::println;

const WRAP: u32 = 1;
const MIRROR: u32 = 2;
const BORDER: u32 = 4;
const MIRROR_ONCE: u32 = 5;

static REPORTED: AtomicU32 = AtomicU32::new(0);

fn report(bit: u32, what: &str) {
    if REPORTED.fetch_or(bit, Ordering::Relaxed) & bit == 0 {
        println!("winrun: Direct3D 11: {} is not supported yet", what);
    }
}

fn b(v: f32) -> u32 {
    v.to_bits()
}

pub fn half_to_f32(h: u16) -> f32 {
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

pub fn srgb_to_linear(v: f32) -> f32 {
    if v <= 0.040_45 {
        v / 12.92
    } else {
        foddi_math::pow(((v + 0.055) / 1.055) as f64, 2.4) as f32
    }
}

/// Whether shaders read `format` as integers rather than floats.
pub fn is_integer(format: u32) -> bool {
    matches!(format, 3 | 4 | 7 | 8 | 12 | 14 | 17 | 18 | 30 | 32 | 42 | 43 | 57 | 59 | 62 | 64)
}

/// One texel of `format` at `p` as four shader lanes: floats for the
/// normalized and float formats, integers for the integer ones. Missing
/// channels read as 0, and alpha as 1. `None` for formats not read yet.
pub fn read_texel(format: u32, p: *const u8) -> Option<[u32; 4]> {
    let one = b(1.0);
    // SAFETY: `p` is a texel of `format` inside its resource, and every
    // read stays within the format's size.
    unsafe {
        let u8_ = |i: usize| p.add(i).read() as u32;
        let un8 = |i: usize| b(u8_(i) as f32 / 255.0);
        let sn8 = |i: usize| b((p.add(i).read() as i8 as f32 / 127.0).max(-1.0));
        let u16_ = |i: usize| (p.add(2 * i) as *const u16).read_unaligned() as u32;
        let un16 = |i: usize| b(u16_(i) as f32 / 65535.0);
        let h = |i: usize| b(half_to_f32(u16_(i) as u16));
        let w = |i: usize| (p.add(4 * i) as *const u32).read_unaligned();
        let srgb = |i: usize| b(srgb_to_linear(u8_(i) as f32 / 255.0));
        Some(match format {
            2..=4 => [w(0), w(1), w(2), w(3)],
            6 => [w(0), w(1), w(2), one],
            7 | 8 => [w(0), w(1), w(2), 1],
            10 => [h(0), h(1), h(2), h(3)],
            11 => [un16(0), un16(1), un16(2), un16(3)],
            12 | 14 => [u16_(0), u16_(1), u16_(2), u16_(3)],
            16 => [w(0), w(1), 0, one],
            17 | 18 => [w(0), w(1), 0, 1],
            24 => {
                let v = w(0);
                let c = |s: u32, m: u32| b(((v >> s) & m) as f32 / m as f32);
                [c(0, 1023), c(10, 1023), c(20, 1023), c(30, 3)]
            }
            28 => [un8(0), un8(1), un8(2), un8(3)],
            29 => [srgb(0), srgb(1), srgb(2), un8(3)],
            30 | 32 => [u8_(0), u8_(1), u8_(2), u8_(3)],
            31 => [sn8(0), sn8(1), sn8(2), sn8(3)],
            34 => [h(0), h(1), 0, one],
            35 => [un16(0), un16(1), 0, one],
            40 | 41 => [w(0), 0, 0, one],
            42 | 43 => [w(0), 0, 0, 1],
            20 => [w(0), 0, 0, one],
            45 | 46 => [b((w(0) & 0xff_ffff) as f32 / 16_777_215.0), 0, 0, one],
            49 => [un8(0), un8(1), 0, one],
            54 => [h(0), 0, 0, one],
            55 | 56 => [un16(0), 0, 0, one],
            57 | 59 => [u16_(0), 0, 0, 1],
            61 => [un8(0), 0, 0, one],
            62 | 64 => [u8_(0), 0, 0, 1],
            65 => [0, 0, 0, un8(0)],
            85 => {
                let v = u16_(0);
                let c = |s: u32, m: u32| b(((v >> s) & m) as f32 / m as f32);
                [c(11, 31), c(5, 63), c(0, 31), one]
            }
            87 => [un8(2), un8(1), un8(0), un8(3)],
            88 => [un8(2), un8(1), un8(0), one],
            91 => [srgb(2), srgb(1), srgb(0), un8(3)],
            93 => [srgb(2), srgb(1), srgb(0), one],
            _ => return None,
        })
    }
}

/// A shader resource view as the sampler reads it.
struct Image {
    /// The texture's first interface pointer.
    texture: u64,
    format: u32,
    mip: u32,
    levels: u32,
    first: u32,
    count: u32,
    array: bool,
}

/// The views and samplers bound to one shader stage for a draw.
pub struct Bindings {
    images: Vec<Option<Image>>,
    samplers: Vec<Option<Sampler>>,
}

impl Bindings {
    pub fn of(views: &[u64], samplers: &[u64]) -> Bindings {
        let images = views
            .iter()
            .map(|&p| {
                let v: &View = view_of(p, Kind::Shader)?;
                let Res::Texture(t) = v.resource else {
                    report(1, "a buffer as a shader resource");
                    return None;
                };
                let (mip, levels, first, count) = v.shader_range();
                Some(Image {
                    texture: t,
                    format: v.format,
                    mip,
                    levels: levels.max(1),
                    first,
                    count: count.max(1),
                    array: v.is_array(),
                })
            })
            .collect();
        let samplers = samplers.iter().map(|&p| child::<Sampler>(p).copied()).collect();
        Bindings { images, samplers }
    }

    fn image(&self, t: u32) -> Option<&Image> {
        self.images.get(t as usize)?.as_ref()
    }
}

/// An address on one axis after the address mode, or `None` for the
/// border.
fn address(mode: u32, i: i32, n: i32) -> Option<i32> {
    if (0..n).contains(&i) {
        return Some(i);
    }
    Some(match mode {
        WRAP => i.rem_euclid(n),
        MIRROR => {
            let m = i.rem_euclid(2 * n);
            if m < n { m } else { 2 * n - 1 - m }
        }
        MIRROR_ONCE => {
            let a = if i < 0 { -1 - i } else { i };
            a.min(n - 1)
        }
        BORDER => return None,
        _ => i.clamp(0, n - 1),
    })
}

fn floor(v: f32) -> f32 {
    foddi_math::floor(v as f64) as f32
}

impl Image {
    fn size(&self, level: u32) -> (i32, i32) {
        let t = texture(self.texture);
        let m = (self.mip + level).min(t.mips - 1);
        ((t.width >> m).max(1) as i32, (t.height >> m).max(1) as i32)
    }

    /// The raw texel at (x, y) of a level and slice, if inside.
    fn texel(&self, level: u32, slice: u32, x: i32, y: i32) -> Option<[u32; 4]> {
        let t = texture(self.texture);
        let (w, h) = self.size(level);
        if x < 0 || y < 0 || x >= w || y >= h || level >= self.levels {
            return None;
        }
        let sub = (self.mip + level) + (self.first + slice) * t.mips;
        let s = t.subs.get(sub as usize)?;
        let bytes = super::d3d11res::format(t.format)?.bytes as usize;
        let at = s.offset + y as usize * s.pitch as usize + x as usize * bytes;
        if at + bytes > t.data.len() {
            return None;
        }
        // SAFETY: the texel lies inside the texture's data (checked above).
        match read_texel(self.format, unsafe { t.data.as_ptr().add(at) }) {
            Some(v) => Some(v),
            None => {
                report(2, "sampling this texture format");
                Some([0; 4])
            }
        }
    }

    /// One filtered sample of a single level.
    #[allow(clippy::too_many_arguments)]
    fn level_sample(
        &self,
        s: &Sampler,
        level: u32,
        slice: u32,
        uv: [f32; 2],
        off: [i32; 3],
        linear: bool,
        cmp: Option<f32>,
    ) -> [f32; 4] {
        let (w, h) = self.size(level);
        let modes = s.address();
        let border = s.border();
        let fetch = |x: i32, y: i32| -> [f32; 4] {
            let (Some(x), Some(y)) = (address(modes[0], x, w), address(modes[1], y, h)) else {
                return border;
            };
            let v = self.texel(level, slice, x, y).unwrap_or([0; 4]).map(f32::from_bits);
            match cmp {
                Some(r) => {
                    let pass = compare(s.comparison(), r, v[0]);
                    [if pass { 1.0 } else { 0.0 }; 4]
                }
                None => v,
            }
        };
        let (fx, fy) = (uv[0] * w as f32, uv[1] * h as f32);
        if !linear {
            return fetch(floor(fx) as i32 + off[0], floor(fy) as i32 + off[1]);
        }
        let (gx, gy) = (fx - 0.5, fy - 0.5);
        let (x0, y0) = (floor(gx), floor(gy));
        let (ax, ay) = (gx - x0, gy - y0);
        let (x0, y0) = (x0 as i32 + off[0], y0 as i32 + off[1]);
        let t00 = fetch(x0, y0);
        let t10 = fetch(x0 + 1, y0);
        let t01 = fetch(x0, y0 + 1);
        let t11 = fetch(x0 + 1, y0 + 1);
        core::array::from_fn(|c| {
            let top = t00[c] + (t10[c] - t00[c]) * ax;
            let bottom = t01[c] + (t11[c] - t01[c]) * ax;
            top + (bottom - top) * ay
        })
    }
}

fn compare(func: u32, reference: f32, value: f32) -> bool {
    let r = reference.clamp(0.0, 1.0);
    match func {
        1 => false,
        2 => r < value,
        3 => r == value,
        4 => r <= value,
        5 => r > value,
        6 => r != value,
        7 => r >= value,
        _ => true,
    }
}

fn length(x: f32, y: f32) -> f32 {
    foddi_math::sqrt((x * x + y * y) as f64) as f32
}

impl Resources for Bindings {
    fn sample(
        &self,
        t: u32,
        s: u32,
        a: [f32; 4],
        lod: Lod,
        offset: [i32; 3],
        compare: Option<f32>,
    ) -> [u32; 4] {
        let Some(img) = self.image(t) else { return [0; 4] };
        if is_integer(img.format) {
            return [0; 4];
        }
        let sampler = self
            .samplers
            .get(s as usize)
            .copied()
            .flatten()
            .unwrap_or_else(d3d11state::default_sampler);
        let filter = sampler.filter();
        if filter & 0x40 != 0 {
            report(4, "anisotropic filtering (linear is used)");
        }
        let anisotropic = filter & 0x40 != 0;
        let mip_linear = anisotropic || filter & 0x01 != 0;
        let mag_linear = anisotropic || filter & 0x04 != 0;
        let min_linear = anisotropic || filter & 0x10 != 0;
        let (w, h) = img.size(0);
        let level = match lod {
            Lod::Level(l) => l,
            Lod::Gradient { dx, dy, bias } => {
                let px = length(dx[0] * w as f32, dx[1] * h as f32)
                    .max(length(dy[0] * w as f32, dy[1] * h as f32));
                let l = if px > 0.0 { foddi_math::log2(px as f64) as f32 } else { -100.0 };
                l + bias + sampler.bias()
            }
        };
        let (lo, hi) = sampler.lod_range();
        let level = level.max(lo).min(hi).min((img.levels - 1) as f32);
        let level = level.max(0.0);
        let linear = if level > 0.0 { min_linear } else { mag_linear };
        let slice =
            if img.array { (floor(a[2] + 0.5).max(0.0) as u32).min(img.count - 1) } else { 0 };
        let uv = [a[0], a[1]];
        let cmp = compare.or((filter & 0x80 != 0).then_some(a[3]));
        let v = if mip_linear && level.fract_part() > 0.0 {
            let l0 = floor(level);
            let f = level - l0;
            let s0 = img.level_sample(&sampler, l0 as u32, slice, uv, offset, linear, cmp);
            let s1 = img.level_sample(&sampler, l0 as u32 + 1, slice, uv, offset, linear, cmp);
            core::array::from_fn(|c| s0[c] + (s1[c] - s0[c]) * f)
        } else {
            let l = if mip_linear { level } else { floor(level + 0.5) };
            img.level_sample(&sampler, l as u32, slice, uv, offset, linear, cmp)
        };
        v.map(b)
    }

    fn load(&self, t: u32, a: [i32; 4], off: [i32; 3]) -> [u32; 4] {
        let Some(img) = self.image(t) else { return [0; 4] };
        let (slice, level) = if img.array { (a[2], a[3]) } else { (0, a[3]) };
        if slice < 0 || slice as u32 >= img.count || level < 0 {
            return [0; 4];
        }
        img.texel(level as u32, slice as u32, a[0] + off[0], a[1] + off[1]).unwrap_or([0; 4])
    }

    fn info(&self, t: u32, level: u32) -> [u32; 4] {
        let Some(img) = self.image(t) else { return [0; 4] };
        if level >= img.levels {
            return [0, 0, 0, img.levels];
        }
        let (w, h) = img.size(level);
        [w as u32, h as u32, if img.array { img.count } else { 0 }, img.levels]
    }
}

trait Fract {
    fn fract_part(self) -> f32;
}

impl Fract for f32 {
    fn fract_part(self) -> f32 {
        self - floor(self)
    }
}
