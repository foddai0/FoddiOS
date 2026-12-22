//! DirectWrite, part 2: text layouts (line breaking, alignment, ranges of
//! formatting, metrics and hit testing) and drawing them through a
//! program's `IDWriteTextRenderer` or Direct2D, written from Microsoft's
//! public documentation of DirectWrite and the MinGW-w64 headers (day 37
//! of the Windows plan; ADR-0094 lists the sources).
//!
//! Text is laid out one cluster at a time: a UTF-16 unit, a surrogate
//! pair or CR LF. Each cluster takes the advance of its character in the
//! font that its range asks for (`dwrite.rs`: design advances scaled to
//! the font size). Lines break after spaces and hyphens. A word wider
//! than the line breaks between characters, as DirectWrite's emergency
//! breaking does. Trailing spaces hang past the line's end. Shaping
//! beyond one glyph per character, bidirectional text and vertical text
//! are not done yet (day 38 brings script analysis). ADR-0094 lists the
//! decisions.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{self, E_INVALIDARG, Guid, HRESULT, S_OK, VTable, guarded, wide_arg};
use super::d2d1::{float_args, float_results};
use super::dwrite::{
    self, FAMILY_NAMES, Face, TextFormat, best_match, em, font_info, method, put_u32, put_wide,
    system_collection, wide_len,
};
use super::dxgi::{self, Com, data, make, missing, put, query, release};
use crate::gdi;
use crate::threads::call_out;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

const E_NOT_SUFFICIENT_BUFFER: HRESULT = 0x8007_007a_u32 as i32;

const IID_TEXT_FORMAT: Guid =
    Guid::new(0x9c906818, 0x31d7, 0x4fd3, [0xa1, 0x51, 0x7c, 0x5e, 0x22, 0x5d, 0xb5, 0x5a]);
const IID_TEXT_LAYOUT: Guid =
    Guid::new(0x53737037, 0x6d14, 0x410b, [0x9b, 0xfe, 0x0b, 0x18, 0x2b, 0xb7, 0x09, 0x61]);

// ---- Calling the program with float arguments ---------------------------------

// `winrun_dw_call(f, args)`: calls `f` with eight arguments, each one in
// both its integer and its XMM register (the first four) or on the
// stack, so that the callee finds a FLOAT argument wherever the
// Microsoft x64 convention puts it.
core::arch::global_asm!(
    ".global winrun_dw_call",
    "winrun_dw_call:",
    "push rbp",
    "mov rbp, rsp",
    "push rbx",
    "sub rsp, 72",
    "mov rax, rcx",
    "mov rbx, rdx",
    "mov r10, [rbx + 32]",
    "mov [rsp + 32], r10",
    "mov r10, [rbx + 40]",
    "mov [rsp + 40], r10",
    "mov r10, [rbx + 48]",
    "mov [rsp + 48], r10",
    "mov r10, [rbx + 56]",
    "mov [rsp + 56], r10",
    "mov rcx, [rbx]",
    "mov rdx, [rbx + 8]",
    "mov r8, [rbx + 16]",
    "mov r9, [rbx + 24]",
    "movq xmm0, rcx",
    "movq xmm1, rdx",
    "movq xmm2, r8",
    "movq xmm3, r9",
    "call rax",
    "add rsp, 72",
    "pop rbx",
    "pop rbp",
    "ret",
);

unsafe extern "win64" {
    fn winrun_dw_call(f: u64, args: *const [u64; 8]) -> i32;
    fn winrun_dw_set_tab_stop();
    fn winrun_dw_set_line_spacing();
    fn winrun_dw_tab_stop();
    fn winrun_dw_font_size();
}

/// Calls method `index` of the program's object `obj` with `args` (FLOAT
/// arguments as their bits), without the winrun lock.
fn call(obj: u64, index: usize, args: [u64; 7]) -> HRESULT {
    let f = method(obj, index);
    let all = [obj, args[0], args[1], args[2], args[3], args[4], args[5], args[6]];
    // SAFETY: `f` is the program's method, called with the arguments its
    // documentation gives (the extra ones are ignored).
    call_out(|| unsafe { winrun_dw_call(f, &all) })
}

fn bits(v: f32) -> u64 {
    v.to_bits() as u64
}

float_args! {
    winrun_dw_set_max_width => tl_set_max_width, 2;
    winrun_dw_set_max_height => tl_set_max_height, 2;
    winrun_dw_set_font_size => tl_set_font_size, 2;
    winrun_dw_draw => tl_draw, 8;
    winrun_dw_hit_point => tl_hit_point, 6;
    winrun_dw_hit_range => tl_hit_range, 8;
}

float_results! {
    winrun_dw_max_width => tl_max_width;
    winrun_dw_max_height => tl_max_height;
}

// ---- Formatting ranges -------------------------------------------------------

/// What a range of text is drawn with.
#[derive(Clone, PartialEq)]
pub(super) struct Attr {
    pub(super) family: String,
    pub(super) collection: u64,
    pub(super) weight: u32,
    pub(super) style: u32,
    pub(super) stretch: u32,
    pub(super) size: f32,
    pub(super) underline: bool,
    pub(super) strike: bool,
    /// The drawing effect (a reference held by the layout), or 0.
    pub(super) effect: u64,
    pub(super) typography: u64,
    pub(super) locale: String,
}

impl Attr {
    /// The font of the system collection that draws the range.
    pub(super) fn font(&self) -> usize {
        let family =
            FAMILY_NAMES.iter().position(|f| f.eq_ignore_ascii_case(&self.family)).unwrap_or(0);
        best_match(family, self.weight)
    }
}

pub struct TextLayout {
    /// The paragraph properties and the defaults of the text.
    pub(super) fmt: TextFormat,
    text: Vec<u16>,
    max_w: f32,
    max_h: f32,
    attrs: Vec<Attr>,
    /// The attribute of each UTF-16 unit.
    of: Vec<u16>,
}

impl Drop for TextLayout {
    fn drop(&mut self) {
        for a in &self.attrs {
            for p in [a.effect, a.typography, a.collection] {
                if p != 0 {
                    com::release(p);
                }
            }
        }
    }
}

impl Com for TextLayout {
    const VTABLES: [*const (); 4] = [
        &LAYOUT_VTABLE as *const VTable<67> as *const (),
        core::ptr::null(),
        core::ptr::null(),
        core::ptr::null(),
    ];
    fn interface(iid: &Guid) -> Option<usize> {
        [IID_TEXT_LAYOUT, IID_TEXT_FORMAT].contains(iid).then_some(0)
    }
}

fn hold(p: u64) -> u64 {
    if p != 0 {
        com::add_ref(p);
    }
    p
}

/// A new layout of `text` in `format` (a text format of ours).
pub(super) fn new_layout(
    text: &[u16],
    format: u64,
    max_w: f32,
    max_h: f32,
) -> Result<u64, HRESULT> {
    // SAFETY: an interface pointer: its first word is its vtable.
    let vt = unsafe { *(format as *const *const ()) };
    let f = if vt == TextFormat::VTABLES[0] {
        data::<TextFormat, 0>(format)
    } else if vt == TextLayout::VTABLES[0] {
        &data::<TextLayout, 0>(format).fmt
    } else {
        return Err(E_INVALIDARG);
    };
    let fmt = TextFormat {
        family: f.family.clone(),
        collection: hold(f.collection),
        locale: f.locale.clone(),
        trimming_sign: hold(f.trimming_sign),
        ..*f
    };
    let attr = Attr {
        family: f.family.clone(),
        collection: hold(f.collection),
        weight: f.weight,
        style: f.style,
        stretch: f.stretch,
        size: f.size,
        underline: false,
        strike: false,
        effect: 0,
        typography: 0,
        locale: f.locale.clone(),
    };
    Ok(make(TextLayout {
        fmt,
        text: text.to_vec(),
        max_w: max_w.max(0.0),
        max_h: max_h.max(0.0),
        attrs: vec![attr],
        of: vec![0; text.len()],
    }))
}

fn text_arg(p: *const u16, len: u32) -> &'static [u16] {
    if p.is_null() || len == 0 {
        return &[];
    }
    // SAFETY: the program passed `len` UTF-16 units.
    unsafe { core::slice::from_raw_parts(p, len as usize) }
}

/// `CreateTextLayout(string, length, format, maxWidth, maxHeight, out)`.
pub(super) extern "win64" fn f_text_layout(
    _this: u64,
    text: *const u16,
    len: u32,
    format: u64,
    max_w: u32,
    max_h: u32,
    out: *mut u64,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    put(out, 0);
    if format == 0 || (text.is_null() && len != 0) {
        return E_INVALIDARG;
    }
    let (w, h) = (f32::from_bits(max_w), f32::from_bits(max_h));
    guarded(|| match new_layout(text_arg(text, len), format, w, h) {
        Ok(l) => {
            put(out, l);
            S_OK
        }
        Err(e) => e,
    })
}

/// `CreateGdiCompatibleTextLayout(string, length, format, width, height,
/// pixelsPerDip, transform, natural, out)`: the same layout (advances in
/// FoddiOS's faces are already whole 1/64 pixels).
pub(super) extern "win64" fn f_gdi_text_layout(
    this: u64,
    text: *const u16,
    len: u32,
    format: u64,
    max_w: u32,
    max_h: u32,
    _ppd: u32,
    _m: u64,
    _natural: u32,
    out: *mut u64,
) -> HRESULT {
    f_text_layout(this, text, len, format, max_w, max_h, out)
}

fn layout(this: u64) -> &'static mut TextLayout {
    data::<TextLayout, 0>(this)
}

/// `DWRITE_TEXT_RANGE` passed by value.
fn range(r: u64, len: usize) -> Option<(usize, usize)> {
    let (start, n) = (r as u32 as usize, (r >> 32) as u32 as usize);
    if start >= len.max(1) && !(start == 0 && len == 0) {
        return Some((start, start));
    }
    Some((start, start.saturating_add(n).min(len)))
}

/// Changes the attribute of the units in `r` with `f`.
fn set_range(this: u64, r: u64, f: impl Fn(&mut Attr)) -> HRESULT {
    guarded(|| {
        let l = layout(this);
        let Some((a, b)) = range(r, l.text.len()) else { return E_INVALIDARG };
        for i in a..b {
            let mut attr = l.attrs[l.of[i] as usize].clone();
            f(&mut attr);
            let k = match l.attrs.iter().position(|x| *x == attr) {
                Some(k) => k,
                None => {
                    for p in [attr.effect, attr.typography, attr.collection] {
                        hold(p);
                    }
                    l.attrs.push(attr);
                    l.attrs.len() - 1
                }
            };
            l.of[i] = k as u16;
        }
        S_OK
    })
}

/// The attribute at `pos` and the range of units around it that share
/// it, written to `range` if given.
fn attr_at(this: u64, pos: u32, out: *mut u32) -> Attr {
    let l = layout(this);
    if l.text.is_empty() {
        put_u32(out, 0);
        // SAFETY: a DWRITE_TEXT_RANGE has two fields.
        put_u32(if out.is_null() { out } else { unsafe { out.add(1) } }, 0);
        return l.attrs[0].clone();
    }
    let p = (pos as usize).min(l.text.len() - 1);
    let k = l.of[p];
    let mut a = p;
    while a > 0 && l.of[a - 1] == k {
        a -= 1;
    }
    let mut b = p;
    while b < l.text.len() && l.of[b] == k {
        b += 1;
    }
    if !out.is_null() {
        put_u32(out, a as u32);
        // SAFETY: as above.
        put_u32(unsafe { out.add(1) }, (b - a) as u32);
    }
    l.attrs[k as usize].clone()
}

// ---- Laying out ----------------------------------------------------------------

#[derive(Clone, Copy)]
pub(super) struct Cluster {
    pub(super) pos: usize,
    pub(super) len: usize,
    pub(super) c: char,
    pub(super) adv: f32,
    pub(super) attr: u16,
    space: bool,
    newline: bool,
    can_break: bool,
}

#[derive(Clone)]
pub(super) struct Line {
    /// The clusters of the line (indices).
    pub(super) clusters: core::ops::Range<usize>,
    length: usize,
    trailing: usize,
    newline: usize,
    pub(super) width: f32,
    width_ws: f32,
    pub(super) height: f32,
    pub(super) baseline: f32,
    pub(super) x: f32,
    pub(super) top: f32,
}

pub(super) struct Laid {
    pub(super) clusters: Vec<Cluster>,
    pub(super) lines: Vec<Line>,
    top: f32,
    height: f32,
}

/// Size-scaled metrics of a font: (ascent, line height).
fn vertical(a: &Attr) -> (f32, f32) {
    let f = gdi::face(font_info(a.font()).face);
    let k = a.size / f.size as f32;
    (f.ascent as f32 * k, f.line_height as f32 * k)
}

fn advance(a: &Attr, c: char) -> f32 {
    let f = gdi::face(font_info(a.font()).face);
    let adv = f.glyph(c).map_or(em(f) as i32 / 2, |g| g.advance);
    adv as f32 / 64.0 * a.size / f.size as f32
}

fn clusters(l: &TextLayout) -> Vec<Cluster> {
    let t = &l.text;
    let mut out = Vec::new();
    let mut i = 0;
    while i < t.len() {
        let u = t[i];
        let (c, len) = if (0xd800..0xdc00).contains(&u)
            && i + 1 < t.len()
            && (0xdc00..0xe000).contains(&t[i + 1])
        {
            let cp = 0x10000 + (((u as u32) - 0xd800) << 10) + (t[i + 1] as u32 - 0xdc00);
            (char::from_u32(cp).unwrap_or('\u{fffd}'), 2)
        } else if u == 0x0d && t.get(i + 1) == Some(&0x0a) {
            ('\n', 2)
        } else {
            let c = char::from_u32(u as u32).unwrap_or('\u{fffd}');
            // A letter and a combining mark make one cluster, drawn with
            // the precomposed letter (ADR-0095).
            let mark = t.get(i + 1).and_then(|&m| char::from_u32(m as u32));
            match mark.and_then(|m| crate::text::compose(c, m)) {
                Some(p) => (p, 2),
                None => (c, 1),
            }
        };
        let attr = l.of[i];
        let a = &l.attrs[attr as usize];
        let newline =
            matches!(c, '\n' | '\r' | '\u{0b}' | '\u{0c}' | '\u{85}' | '\u{2028}' | '\u{2029}');
        let space = matches!(c, ' ' | '\t' | '\u{3000}' | '\u{2000}'..='\u{200a}') || newline;
        let adv = if newline || c == '\t' { 0.0 } else { advance(a, c) };
        let can_break = (space && c != '\u{a0}') || c == '-' || c == '\u{2010}' || c == '\u{2013}';
        out.push(Cluster { pos: i, len, c, adv, attr, space, newline, can_break });
        i += len;
    }
    out
}

pub(super) fn lay_out(l: &TextLayout) -> Laid {
    let mut cl = clusters(l);
    let wrap = l.fmt.wrapping != 1;
    let max_w = l.max_w;
    let mut lines: Vec<Line> = Vec::new();
    let mut i = 0;
    let n = cl.len();
    loop {
        let start = i;
        let mut width = 0.0f32;
        let mut last_break: Option<usize> = None;
        let mut j = i;
        let mut ended_by_newline = false;
        while j < n {
            if cl[j].c == '\t' {
                // Tabs advance to the next incremental tab stop.
                let tab = l.fmt.tab.max(1.0);
                let next = (floor_f(width / tab) + 1.0) * tab;
                cl[j].adv = next - width;
            }
            let c = cl[j];
            if c.newline {
                j += 1;
                ended_by_newline = true;
                break;
            }
            if wrap && !c.space && j > start && width + c.adv > max_w + 0.001 {
                if let Some(b) = last_break {
                    j = b + 1;
                }
                break;
            }
            width += c.adv;
            if c.can_break {
                last_break = Some(j);
            }
            j += 1;
        }
        lines.push(make_line(l, &cl, start..j));
        i = j;
        if i >= n {
            // Text that ends with a line break has an empty last line.
            if ended_by_newline || n == 0 {
                lines.push(make_line(l, &cl, n..n));
            }
            break;
        }
    }
    if n == 0 && lines.len() > 1 {
        lines.truncate(1);
    }
    // Vertical positions and alignment.
    let mut y = 0.0;
    for line in &mut lines {
        line.top = y;
        y += line.height;
        line.x = match l.fmt.alignment {
            1 => max_w - line.width,
            2 => (max_w - line.width) / 2.0,
            _ => 0.0,
        };
    }
    let top = match l.fmt.paragraph {
        1 => l.max_h - y,
        2 => (l.max_h - y) / 2.0,
        _ => 0.0,
    };
    for line in &mut lines {
        line.top += top;
    }
    Laid { clusters: cl, lines, top, height: y }
}

fn floor_f(v: f32) -> f32 {
    crate::raster::floor(v) as f32
}

fn make_line(l: &TextLayout, cl: &[Cluster], r: core::ops::Range<usize>) -> Line {
    let list = &cl[r.clone()];
    let newline = list.last().filter(|c| c.newline).map_or(0, |c| c.len);
    let body = &list[..list.len() - (newline > 0) as usize];
    let trailing_clusters = body.iter().rev().take_while(|c| c.space).count();
    let trailing: usize = body[body.len() - trailing_clusters..].iter().map(|c| c.len).sum();
    let width_ws: f32 = body.iter().map(|c| c.adv).sum();
    let width: f32 = body[..body.len() - trailing_clusters].iter().map(|c| c.adv).sum();
    let length: usize = list.iter().map(|c| c.len).sum();
    // The tallest font of the line sets its height and baseline.
    let attrs: Vec<&Attr> = if list.is_empty() {
        let at = cl.last().map_or(0, |c| c.attr);
        vec![&l.attrs[at as usize]]
    } else {
        list.iter().map(|c| &l.attrs[c.attr as usize]).collect()
    };
    let (mut base, mut height) = (0.0f32, 0.0f32);
    for a in attrs {
        let (asc, h) = vertical(a);
        base = base.max(asc);
        height = height.max(h);
    }
    let (method, spacing, baseline) = l.fmt.spacing;
    match method {
        1 => {
            height = spacing;
            base = baseline;
        }
        2 => {
            height *= spacing;
            base *= baseline;
        }
        _ => {}
    }
    Line {
        clusters: r,
        length,
        trailing,
        newline,
        width,
        width_ws,
        height,
        baseline: base,
        x: 0.0,
        top: 0.0,
    }
}

/// The left edge of cluster `k` of `line`.
fn cluster_x(laid: &Laid, line: &Line, k: usize) -> f32 {
    line.x + laid.clusters[line.clusters.start..k].iter().map(|c| c.adv).sum::<f32>()
}

fn line_of(laid: &Laid, pos: usize) -> usize {
    laid.lines
        .iter()
        .position(|l| {
            let a = laid.clusters.get(l.clusters.start).map_or(usize::MAX, |c| c.pos);
            l.clusters.end > l.clusters.start && pos >= a && pos < a + l.length
        })
        .unwrap_or(laid.lines.len() - 1)
}

// ---- The vtable ----------------------------------------------------------------

static LAYOUT_VTABLE: VTable<67> = VTable([
    query::<TextLayout, 0> as *const (),
    dxgi::add_ref::<TextLayout, 0> as *const (),
    release::<TextLayout, 0> as *const (),
    dwrite::tf_set_alignment as *const (),
    dwrite::tf_set_paragraph as *const (),
    dwrite::tf_set_wrapping as *const (),
    dwrite::tf_set_reading as *const (),
    dwrite::tf_set_flow as *const (),
    winrun_dw_set_tab_stop as *const (),
    dwrite::tf_set_trimming as *const (),
    winrun_dw_set_line_spacing as *const (),
    dwrite::tf_alignment as *const (),
    dwrite::tf_paragraph as *const (),
    dwrite::tf_wrapping as *const (),
    dwrite::tf_reading as *const (),
    dwrite::tf_flow as *const (),
    winrun_dw_tab_stop as *const (),
    dwrite::tf_trimming as *const (),
    dwrite::tf_line_spacing as *const (),
    dwrite::tf_collection as *const (),
    dwrite::tf_family_len as *const (),
    dwrite::tf_family as *const (),
    dwrite::tf_weight as *const (),
    dwrite::tf_style as *const (),
    dwrite::tf_stretch as *const (),
    winrun_dw_font_size as *const (),
    dwrite::tf_locale_len as *const (),
    dwrite::tf_locale as *const (),
    winrun_dw_set_max_width as *const (),
    winrun_dw_set_max_height as *const (),
    tl_set_collection as *const (),
    tl_set_family as *const (),
    tl_set_weight as *const (),
    tl_set_style as *const (),
    tl_set_stretch as *const (),
    winrun_dw_set_font_size as *const (),
    tl_set_underline as *const (),
    tl_set_strike as *const (),
    tl_set_effect as *const (),
    missing!("IDWriteTextLayout::SetInlineObject"),
    tl_set_typography as *const (),
    tl_set_locale as *const (),
    winrun_dw_max_width as *const (),
    winrun_dw_max_height as *const (),
    tl_get_collection as *const (),
    tl_get_family_len as *const (),
    tl_get_family as *const (),
    tl_get_weight as *const (),
    tl_get_style as *const (),
    tl_get_stretch as *const (),
    tl_get_size as *const (),
    tl_get_underline as *const (),
    tl_get_strike as *const (),
    tl_get_effect as *const (),
    tl_get_inline as *const (),
    tl_get_typography as *const (),
    tl_get_locale_len as *const (),
    tl_get_locale as *const (),
    winrun_dw_draw as *const (),
    tl_line_metrics as *const (),
    tl_metrics as *const (),
    tl_overhang as *const (),
    tl_cluster_metrics as *const (),
    tl_min_width as *const (),
    winrun_dw_hit_point as *const (),
    tl_hit_position as *const (),
    winrun_dw_hit_range as *const (),
]);

extern "win64" fn tl_set_max_width(this: u64, v: u32) -> HRESULT {
    let v = f32::from_bits(v);
    if v.is_nan() || v < 0.0 {
        return E_INVALIDARG;
    }
    guarded(|| layout(this).max_w = v);
    S_OK
}

extern "win64" fn tl_set_max_height(this: u64, v: u32) -> HRESULT {
    let v = f32::from_bits(v);
    if v.is_nan() || v < 0.0 {
        return E_INVALIDARG;
    }
    guarded(|| layout(this).max_h = v);
    S_OK
}

extern "win64" fn tl_max_width(this: u64) -> u32 {
    guarded(|| layout(this).max_w.to_bits())
}

extern "win64" fn tl_max_height(this: u64) -> u32 {
    guarded(|| layout(this).max_h.to_bits())
}

extern "win64" fn tl_set_collection(this: u64, c: u64, r: u64) -> HRESULT {
    let c = if c == 0 { guarded(system_collection) } else { c };
    set_range(this, r, |a| a.collection = c)
}

extern "win64" fn tl_set_family(this: u64, name: *const u16, r: u64) -> HRESULT {
    let Some(n) = wide_arg(name) else { return E_INVALIDARG };
    set_range(this, r, |a| a.family = n.clone())
}

extern "win64" fn tl_set_weight(this: u64, w: u32, r: u64) -> HRESULT {
    if !(1..=999).contains(&w) {
        return E_INVALIDARG;
    }
    set_range(this, r, |a| a.weight = w)
}

extern "win64" fn tl_set_style(this: u64, s: u32, r: u64) -> HRESULT {
    if s > 2 {
        return E_INVALIDARG;
    }
    set_range(this, r, |a| a.style = s)
}

extern "win64" fn tl_set_stretch(this: u64, s: u32, r: u64) -> HRESULT {
    if !(1..=9).contains(&s) {
        return E_INVALIDARG;
    }
    set_range(this, r, |a| a.stretch = s)
}

extern "win64" fn tl_set_font_size(this: u64, size: u32, r: u64) -> HRESULT {
    let size = f32::from_bits(size);
    if size.is_nan() || size <= 0.0 {
        return E_INVALIDARG;
    }
    set_range(this, r, |a| a.size = size)
}

extern "win64" fn tl_set_underline(this: u64, on: u32, r: u64) -> HRESULT {
    set_range(this, r, |a| a.underline = on != 0)
}

extern "win64" fn tl_set_strike(this: u64, on: u32, r: u64) -> HRESULT {
    set_range(this, r, |a| a.strike = on != 0)
}

extern "win64" fn tl_set_effect(this: u64, effect: u64, r: u64) -> HRESULT {
    set_range(this, r, |a| a.effect = effect)
}

extern "win64" fn tl_set_typography(this: u64, t: u64, r: u64) -> HRESULT {
    set_range(this, r, |a| a.typography = t)
}

extern "win64" fn tl_set_locale(this: u64, name: *const u16, r: u64) -> HRESULT {
    let Some(n) = wide_arg(name) else { return E_INVALIDARG };
    set_range(this, r, |a| a.locale = n.clone())
}

fn give_ref(p: u64, out: *mut u64) {
    if !out.is_null() {
        put(out, hold(p));
    }
}

extern "win64" fn tl_get_collection(this: u64, pos: u32, out: *mut u64, r: *mut u32) -> HRESULT {
    guarded(|| give_ref(attr_at(this, pos, r).collection, out));
    S_OK
}

extern "win64" fn tl_get_family_len(this: u64, pos: u32, len: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(len, wide_len(&attr_at(this, pos, r).family)));
    S_OK
}

extern "win64" fn tl_get_family(
    this: u64,
    pos: u32,
    out: *mut u16,
    size: u32,
    r: *mut u32,
) -> HRESULT {
    guarded(|| put_wide(&attr_at(this, pos, r).family, out, size))
}

extern "win64" fn tl_get_weight(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).weight));
    S_OK
}

extern "win64" fn tl_get_style(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).style));
    S_OK
}

extern "win64" fn tl_get_stretch(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).stretch));
    S_OK
}

extern "win64" fn tl_get_size(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).size.to_bits()));
    S_OK
}

extern "win64" fn tl_get_underline(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).underline as u32));
    S_OK
}

extern "win64" fn tl_get_strike(this: u64, pos: u32, out: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(out, attr_at(this, pos, r).strike as u32));
    S_OK
}

extern "win64" fn tl_get_effect(this: u64, pos: u32, out: *mut u64, r: *mut u32) -> HRESULT {
    guarded(|| give_ref(attr_at(this, pos, r).effect, out));
    S_OK
}

/// Inline objects are not provided: no range has one.
extern "win64" fn tl_get_inline(this: u64, pos: u32, out: *mut u64, r: *mut u32) -> HRESULT {
    guarded(|| attr_at(this, pos, r));
    give_ref(0, out);
    S_OK
}

extern "win64" fn tl_get_typography(this: u64, pos: u32, out: *mut u64, r: *mut u32) -> HRESULT {
    guarded(|| give_ref(attr_at(this, pos, r).typography, out));
    S_OK
}

extern "win64" fn tl_get_locale_len(this: u64, pos: u32, len: *mut u32, r: *mut u32) -> HRESULT {
    guarded(|| put_u32(len, wide_len(&attr_at(this, pos, r).locale)));
    S_OK
}

extern "win64" fn tl_get_locale(
    this: u64,
    pos: u32,
    out: *mut u16,
    size: u32,
    r: *mut u32,
) -> HRESULT {
    guarded(|| put_wide(&attr_at(this, pos, r).locale, out, size))
}

// ---- Metrics and hit testing ---------------------------------------------------

/// `GetLineMetrics(metrics, maxCount, actualCount)`.
extern "win64" fn tl_line_metrics(this: u64, out: u64, max: u32, actual: *mut u32) -> HRESULT {
    guarded(|| {
        let laid = lay_out(layout(this));
        put_u32(actual, laid.lines.len() as u32);
        if (max as usize) < laid.lines.len() || out == 0 {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        for (i, l) in laid.lines.iter().enumerate() {
            let at = out + 24 * i as u64;
            dxgi::wr32(at, 0, l.length as u32);
            dxgi::wr32(at, 4, l.trailing as u32);
            dxgi::wr32(at, 8, l.newline as u32);
            dxgi::wr32(at, 12, l.height.to_bits());
            dxgi::wr32(at, 16, l.baseline.to_bits());
            dxgi::wr32(at, 20, 0);
        }
        S_OK
    })
}

fn write_f32s(out: u64, v: &[f32]) {
    for (i, x) in v.iter().enumerate() {
        dxgi::wr32(out, 4 * i as u64, x.to_bits());
    }
}

/// `GetMetrics(DWRITE_TEXT_METRICS*)`.
extern "win64" fn tl_metrics(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let l = layout(this);
        let laid = lay_out(l);
        let left = laid.lines.iter().map(|x| x.x).fold(f32::MAX, f32::min);
        let width = laid.lines.iter().map(|x| x.width).fold(0.0, f32::max);
        let ws = laid.lines.iter().map(|x| x.width_ws).fold(0.0, f32::max);
        write_f32s(out, &[left, laid.top, width, ws, laid.height, l.max_w, l.max_h]);
        dxgi::wr32(out, 28, 1);
        dxgi::wr32(out, 32, laid.lines.len() as u32);
        S_OK
    })
}

/// `GetOverhangMetrics`: how far the text reaches past the layout box.
extern "win64" fn tl_overhang(this: u64, out: u64) -> HRESULT {
    if out == 0 {
        return E_INVALIDARG;
    }
    guarded(|| {
        let l = layout(this);
        let laid = lay_out(l);
        let left = laid.lines.iter().map(|x| x.x).fold(f32::MAX, f32::min);
        let right = laid.lines.iter().map(|x| x.x + x.width).fold(f32::MIN, f32::max);
        write_f32s(out, &[-left, -laid.top, right - l.max_w, laid.top + laid.height - l.max_h]);
        S_OK
    })
}

/// `GetClusterMetrics(metrics, maxCount, actualCount)`.
extern "win64" fn tl_cluster_metrics(this: u64, out: u64, max: u32, actual: *mut u32) -> HRESULT {
    guarded(|| {
        let laid = lay_out(layout(this));
        put_u32(actual, laid.clusters.len() as u32);
        if (max as usize) < laid.clusters.len() || (out == 0 && !laid.clusters.is_empty()) {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        for (i, c) in laid.clusters.iter().enumerate() {
            let at = out + 8 * i as u64;
            dxgi::wr32(at, 0, c.adv.to_bits());
            let flags = c.can_break as u32 | (c.space as u32) << 1 | (c.newline as u32) << 2;
            dxgi::wr32(at, 4, c.len as u32 | flags << 16);
        }
        S_OK
    })
}

/// `DetermineMinWidth(out)`: the widest word.
extern "win64" fn tl_min_width(this: u64, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let laid = lay_out(layout(this));
        let (mut best, mut word) = (0.0f32, 0.0f32);
        for c in &laid.clusters {
            if c.space {
                word = 0.0;
            } else {
                word += c.adv;
                best = best.max(word);
            }
            if c.can_break && !c.space {
                word = 0.0;
            }
        }
        put_u32(out, best.to_bits());
        S_OK
    })
}

/// Writes a `DWRITE_HIT_TEST_METRICS`.
fn hit_metrics(out: u64, pos: usize, len: usize, rect: [f32; 4], text: bool) {
    if out == 0 {
        return;
    }
    dxgi::wr32(out, 0, pos as u32);
    dxgi::wr32(out, 4, len as u32);
    write_f32s(out + 8, &rect);
    dxgi::wr32(out, 24, 0);
    dxgi::wr32(out, 28, text as u32);
    dxgi::wr32(out, 32, 0);
}

/// `HitTestPoint(x, y, trailing, inside, metrics)`.
extern "win64" fn tl_hit_point(
    this: u64,
    x: u32,
    y: u32,
    trailing: *mut u32,
    inside: *mut u32,
    out: u64,
) -> HRESULT {
    if trailing.is_null() || inside.is_null() {
        return E_INVALIDARG;
    }
    let (x, y) = (f32::from_bits(x), f32::from_bits(y));
    guarded(|| {
        let laid = lay_out(layout(this));
        let mut is_in = true;
        let li = match laid.lines.iter().position(|l| y < l.top + l.height) {
            Some(i) if y >= laid.lines[0].top => i,
            Some(_) => {
                is_in = false;
                0
            }
            None => {
                is_in = false;
                laid.lines.len() - 1
            }
        };
        let line = &laid.lines[li];
        let body: Vec<usize> =
            line.clusters.clone().filter(|&k| !laid.clusters[k].newline).collect();
        let Some(&first) = body.first() else {
            // An empty line: its start.
            let pos =
                laid.clusters.get(line.clusters.start).map_or(layout(this).text.len(), |c| c.pos);
            put_u32(trailing, 0);
            put_u32(inside, 0);
            hit_metrics(out, pos, 0, [line.x, line.top, 0.0, line.height], false);
            return S_OK;
        };
        let mut hit = (first, false);
        let mut found = false;
        for &k in &body {
            let cx = cluster_x(&laid, line, k);
            let c = laid.clusters[k];
            if x < cx + c.adv {
                hit = (k, x >= cx + c.adv / 2.0);
                if x < cx && k == first {
                    is_in = false;
                    hit.1 = false;
                }
                found = true;
                break;
            }
        }
        if !found {
            hit = (*body.last().unwrap_or(&first), true);
            is_in = false;
        }
        let c = laid.clusters[hit.0];
        put_u32(trailing, hit.1 as u32);
        put_u32(inside, is_in as u32);
        hit_metrics(
            out,
            c.pos,
            c.len,
            [cluster_x(&laid, line, hit.0), line.top, c.adv, line.height],
            true,
        );
        S_OK
    })
}

/// `HitTestTextPosition(pos, trailing, x, y, metrics)`.
extern "win64" fn tl_hit_position(
    this: u64,
    pos: u32,
    trailing: u32,
    px: *mut u32,
    py: *mut u32,
    out: u64,
) -> HRESULT {
    if px.is_null() || py.is_null() {
        return E_INVALIDARG;
    }
    guarded(|| {
        let l = layout(this);
        if pos as usize > l.text.len() {
            return E_INVALIDARG;
        }
        let laid = lay_out(l);
        let li = line_of(&laid, pos as usize);
        let line = &laid.lines[li];
        let k = laid
            .clusters
            .iter()
            .position(|c| pos as usize >= c.pos && (pos as usize) < c.pos + c.len);
        match k {
            Some(k) => {
                let c = laid.clusters[k];
                let x = cluster_x(&laid, line, k);
                put_u32(px, (x + if trailing != 0 { c.adv } else { 0.0 }).to_bits());
                put_u32(py, line.top.to_bits());
                hit_metrics(out, c.pos, c.len, [x, line.top, c.adv, line.height], true);
            }
            None => {
                // The end of the text.
                let x = line.x + line.width_ws;
                put_u32(px, x.to_bits());
                put_u32(py, line.top.to_bits());
                hit_metrics(out, l.text.len(), 0, [x, line.top, 0.0, line.height], false);
            }
        }
        S_OK
    })
}

/// `HitTestTextRange(pos, length, originX, originY, metrics, maxCount,
/// actualCount)`: one rectangle for each line the range touches.
extern "win64" fn tl_hit_range(
    this: u64,
    pos: u32,
    len: u32,
    ox: u32,
    oy: u32,
    out: u64,
    max: u32,
    actual: *mut u32,
) -> HRESULT {
    let (ox, oy) = (f32::from_bits(ox), f32::from_bits(oy));
    guarded(|| {
        let laid = lay_out(layout(this));
        let (a, b) = (pos as usize, pos as usize + len as usize);
        let mut rects = Vec::new();
        for line in &laid.lines {
            let ks: Vec<usize> = line
                .clusters
                .clone()
                .filter(|&k| {
                    let c = laid.clusters[k];
                    c.pos < b && c.pos + c.len > a
                })
                .collect();
            let (Some(&k0), Some(&k1)) = (ks.first(), ks.last()) else { continue };
            let x0 = cluster_x(&laid, line, k0);
            let x1 = cluster_x(&laid, line, k1) + laid.clusters[k1].adv;
            let p = laid.clusters[k0].pos;
            let n = laid.clusters[k1].pos + laid.clusters[k1].len - p;
            rects.push((p, n, [ox + x0, oy + line.top, x1 - x0, line.height]));
        }
        put_u32(actual, rects.len() as u32);
        if (max as usize) < rects.len() || (out == 0 && !rects.is_empty()) {
            return E_NOT_SUFFICIENT_BUFFER;
        }
        for (i, (p, n, r)) in rects.iter().enumerate() {
            hit_metrics(out + 36 * i as u64, *p, *n, *r, true);
        }
        S_OK
    })
}

// ---- Drawing -------------------------------------------------------------------

/// A run of glyphs of one font and size on one line, ready to draw.
pub(super) struct Run {
    pub(super) font: usize,
    pub(super) sims: u32,
    pub(super) size: f32,
    /// The pen at the start of the run, on the baseline.
    pub(super) x: f32,
    pub(super) y: f32,
    pub(super) chars: Vec<char>,
    pub(super) advances: Vec<f32>,
    pub(super) pos: usize,
    pub(super) units: Vec<u16>,
    /// The glyph of each unit (the cluster map).
    pub(super) map: Vec<u16>,
    pub(super) effect: u64,
    pub(super) underline: bool,
    pub(super) strike: bool,
    pub(super) line_height: f32,
}

impl Run {
    pub(super) fn width(&self) -> f32 {
        self.advances.iter().sum()
    }

    /// The run's decoration lines: (offset below the baseline, thickness).
    pub(super) fn decorations(&self) -> (f32, f32, f32) {
        let f = gdi::face(font_info(self.font).face);
        let k = self.size / f.size as f32;
        let thick = (self.size / 16.0).max(0.5);
        let x_height = f.glyph('x').map_or(f.ascent / 2, |g| g.top) as f32 * k;
        (f.descent as f32 * k / 2.0, -x_height / 2.0, thick)
    }
}

/// The runs of a layout drawn at (x, y).
pub(super) fn runs(this: u64, x: f32, y: f32) -> Vec<Run> {
    let l = layout(this);
    let laid = lay_out(l);
    let mut out: Vec<Run> = Vec::new();
    for line in &laid.lines {
        let mut pen = line.x;
        let base = y + line.top + line.baseline;
        let mut cur: Option<Run> = None;
        for k in line.clusters.clone() {
            let c = laid.clusters[k];
            if c.newline {
                continue;
            }
            let a = &l.attrs[c.attr as usize];
            let same = cur
                .as_ref()
                .is_some_and(|r| r.pos + r.units.len() == c.pos && l.of[r.pos] == c.attr);
            if !same {
                if let Some(r) = cur.take() {
                    out.push(r);
                }
                cur = Some(Run {
                    font: a.font(),
                    sims: dwrite::oblique(a.style),
                    size: a.size,
                    x: x + pen,
                    y: base,
                    chars: Vec::new(),
                    advances: Vec::new(),
                    pos: c.pos,
                    units: Vec::new(),
                    map: Vec::new(),
                    effect: a.effect,
                    underline: a.underline,
                    strike: a.strike,
                    line_height: line.height,
                });
            }
            let r = cur.as_mut().expect("a run");
            let glyph = r.chars.len() as u16;
            r.map.extend(core::iter::repeat_n(glyph, c.len));
            r.chars.push(c.c);
            r.advances.push(c.adv);
            r.units.extend_from_slice(&l.text[c.pos..c.pos + c.len]);
            pen += c.adv;
        }
        if let Some(r) = cur.take() {
            out.push(r);
        }
    }
    out
}

/// The layout box of a layout.
pub(super) fn max_size(this: u64) -> (f32, f32) {
    let l = layout(this);
    (l.max_w, l.max_h)
}

/// Whether `p` is one of our text layouts.
pub(super) fn is_layout(p: u64) -> bool {
    // SAFETY: an interface pointer: its first word is its vtable.
    p != 0 && unsafe { *(p as *const *const ()) } == TextLayout::VTABLES[0]
}

/// `Draw(context, renderer, originX, originY)`: each run goes to the
/// renderer's `DrawGlyphRun`, then its underline and strikethrough.
extern "win64" fn tl_draw(this: u64, context: u64, renderer: u64, ox: u32, oy: u32) -> HRESULT {
    if renderer == 0 {
        return E_INVALIDARG;
    }
    let (ox, oy) = (f32::from_bits(ox), f32::from_bits(oy));
    guarded(|| {
        let locale: Vec<u16> = layout(this).fmt.locale.encode_utf16().chain(Some(0)).collect();
        for r in runs(this, ox, oy) {
            let f = gdi::face(font_info(r.font).face);
            let glyphs: Vec<u16> =
                r.chars.iter().map(|c| f.glyph_index(*c).map_or(0, |g| g as u16 + 1)).collect();
            let offsets = vec![0u64; glyphs.len()];
            let face = make(Face { font: r.font, sims: r.sims });
            // DWRITE_GLYPH_RUN and DWRITE_GLYPH_RUN_DESCRIPTION.
            let mut run = [0u8; 48];
            let mut desc = [0u8; 40];
            let put64 =
                |b: &mut [u8], at: usize, v: u64| b[at..at + 8].copy_from_slice(&v.to_le_bytes());
            let put32 =
                |b: &mut [u8], at: usize, v: u32| b[at..at + 4].copy_from_slice(&v.to_le_bytes());
            put64(&mut run, 0, face);
            put32(&mut run, 8, r.size.to_bits());
            put32(&mut run, 12, glyphs.len() as u32);
            put64(&mut run, 16, glyphs.as_ptr() as u64);
            put64(&mut run, 24, r.advances.as_ptr() as u64);
            put64(&mut run, 32, offsets.as_ptr() as u64);
            put64(&mut desc, 0, locale.as_ptr() as u64);
            put64(&mut desc, 8, r.units.as_ptr() as u64);
            put32(&mut desc, 16, r.units.len() as u32);
            put64(&mut desc, 24, r.map.as_ptr() as u64);
            put32(&mut desc, 32, r.pos as u32);
            let hr = call(
                renderer,
                6,
                [
                    context,
                    bits(r.x),
                    bits(r.y),
                    0,
                    run.as_ptr() as u64,
                    desc.as_ptr() as u64,
                    r.effect,
                ],
            );
            release::<Face, 0>(face);
            if hr < 0 {
                return hr;
            }
            let (under, strike, thick) = r.decorations();
            for (on, index, offset) in [(r.underline, 7, under), (r.strike, 8, strike)] {
                if !on {
                    continue;
                }
                let mut d = [0u8; 40];
                put32(&mut d, 0, r.width().to_bits());
                put32(&mut d, 4, thick.to_bits());
                put32(&mut d, 8, offset.to_bits());
                if index == 7 {
                    put32(&mut d, 12, r.line_height.to_bits());
                }
                put64(&mut d, 24, locale.as_ptr() as u64);
                let hr = call(
                    renderer,
                    index,
                    [context, bits(r.x), bits(r.y), d.as_ptr() as u64, r.effect, 0, 0],
                );
                if hr < 0 {
                    return hr;
                }
            }
        }
        S_OK
    })
}
