//! OLEAUT32.dll basics: BSTR strings, VARIANTs and SAFEARRAYs, from
//! Microsoft's public documentation of Automation (day 10 of the Windows
//! plan, ADR-0040).
//!
//! A BSTR is UTF-16 text preceded by its length in bytes (a u32) and
//! followed by a NUL; the pointer the program holds is the text. A VARIANT
//! is 24 bytes: the type (u16), three reserved words, then the value. A
//! SAFEARRAY descriptor is followed by its bounds, stored last dimension
//! first, and preceded by 16 bytes where the element type is kept
//! (`FADF_HAVEVARTYPE`).

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::com::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK, add_ref, release};
use super::exports;
use super::nls::Locale;
use crate::memory::HEAP;
use alloc::string::String;
use alloc::vec::Vec;

exports! {
    SafeArrayAccessData, SafeArrayAllocData, SafeArrayAllocDescriptor, SafeArrayAllocDescriptorEx,
    SafeArrayCopy, SafeArrayCreate, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayDestroyData,
    SafeArrayDestroyDescriptor, SafeArrayGetDim, SafeArrayGetElement, SafeArrayGetElemsize,
    SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayGetVartype, SafeArrayLock, SafeArrayPtrOfIndex,
    SafeArrayPutElement, SafeArrayRedim, SafeArrayUnaccessData, SafeArrayUnlock, SysAllocString,
    SysAllocStringByteLen, SysAllocStringLen, SysFreeString, SysReAllocString, SysReAllocStringLen,
    SysStringByteLen, SysStringLen, VariantChangeType, VariantChangeTypeEx, VariantClear,
    VariantCopy, VariantInit,
}

const DISP_E_BADVARTYPE: HRESULT = 0x8002_0008_u32 as i32;
const DISP_E_OVERFLOW: HRESULT = 0x8002_000a_u32 as i32;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005_u32 as i32;
const DISP_E_BADINDEX: HRESULT = 0x8002_000b_u32 as i32;
const DISP_E_ARRAYISLOCKED: HRESULT = 0x8002_000d_u32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_ffff_u32 as i32;

// ---- BSTR ------------------------------------------------------------------------

/// Allocates a BSTR of `bytes` bytes, copied from `src` when not null.
fn alloc_bstr(src: *const u8, bytes: usize) -> *mut u16 {
    let block = HEAP.alloc(4 + bytes as u64 + 2);
    if block.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: the block has room for the length, the text and the NUL;
    // `src` (when not null) holds `bytes` bytes.
    unsafe {
        (block as *mut u32).write_unaligned(bytes as u32);
        let text = block.add(4);
        if src.is_null() {
            core::ptr::write_bytes(text, 0, bytes);
        } else {
            core::ptr::copy_nonoverlapping(src, text, bytes);
        }
        text.add(bytes).write(0);
        text.add(bytes + 1).write(0);
        text as *mut u16
    }
}

/// A BSTR holding `text`.
pub fn bstr(text: &str) -> *mut u16 {
    let units: Vec<u16> = text.encode_utf16().collect();
    alloc_bstr(units.as_ptr() as *const u8, units.len() * 2)
}

fn bstr_bytes(b: *const u16) -> usize {
    if b.is_null() {
        return 0;
    }
    // SAFETY: a BSTR: its length precedes the text.
    unsafe { (b as *const u8).sub(4).cast::<u32>().read_unaligned() as usize }
}

/// The text of a BSTR.
pub fn bstr_text(b: *const u16) -> String {
    if b.is_null() {
        return String::new();
    }
    // SAFETY: a BSTR holds `bytes / 2` units.
    let units = unsafe { core::slice::from_raw_parts(b, bstr_bytes(b) / 2) };
    super::utf16_to_string(units)
}

pub(super) fn free_bstr(b: *mut u16) {
    if !b.is_null() {
        // SAFETY: a BSTR's block starts 4 bytes before its text.
        HEAP.free(unsafe { (b as *mut u8).sub(4) });
    }
}

extern "win64" fn SysAllocString(text: *const u16) -> *mut u16 {
    if text.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: a NUL-terminated string.
    let n = unsafe { super::wstr(text) }.len();
    alloc_bstr(text as *const u8, n * 2)
}

extern "win64" fn SysAllocStringLen(text: *const u16, len: u32) -> *mut u16 {
    alloc_bstr(text as *const u8, len as usize * 2)
}

extern "win64" fn SysAllocStringByteLen(text: *const u8, len: u32) -> *mut u16 {
    alloc_bstr(text, len as usize)
}

extern "win64" fn SysFreeString(b: *mut u16) {
    free_bstr(b)
}

extern "win64" fn SysStringLen(b: *const u16) -> u32 {
    (bstr_bytes(b) / 2) as u32
}

extern "win64" fn SysStringByteLen(b: *const u16) -> u32 {
    bstr_bytes(b) as u32
}

extern "win64" fn SysReAllocStringLen(old: *mut *mut u16, text: *const u16, len: u32) -> i32 {
    if old.is_null() {
        return 0;
    }
    let new = SysAllocStringLen(text, len);
    if new.is_null() {
        return 0;
    }
    // SAFETY: the program passed a pointer to its BSTR.
    unsafe {
        free_bstr(old.read_unaligned());
        old.write_unaligned(new);
    }
    1
}

extern "win64" fn SysReAllocString(old: *mut *mut u16, text: *const u16) -> i32 {
    if text.is_null() {
        return SysReAllocStringLen(old, text, 0);
    }
    // SAFETY: a NUL-terminated string.
    let n = unsafe { super::wstr(text) }.len();
    SysReAllocStringLen(old, text, n as u32)
}

// ---- VARIANT ------------------------------------------------------------------------

pub const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_ARRAY: u16 = 0x2000;
const VT_BYREF: u16 = 0x4000;

/// A VARIANT: type, reserved words, and the value's 16 bytes.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Variant {
    pub vt: u16,
    reserved: [u16; 3],
    pub data: [u64; 2],
}

fn read_variant(p: *const Variant) -> Option<Variant> {
    // SAFETY: null or a VARIANT.
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

extern "win64" fn VariantInit(v: *mut Variant) {
    if !v.is_null() {
        // SAFETY: the program passed a VARIANT.
        unsafe { v.write_unaligned(Variant::default()) };
    }
}

/// Frees what a VARIANT owns.
fn clear(v: &Variant) -> HRESULT {
    if v.vt & VT_BYREF != 0 {
        return S_OK;
    }
    if v.vt & VT_ARRAY != 0 {
        return SafeArrayDestroy(v.data[0] as *mut SafeArray);
    }
    match v.vt {
        VT_BSTR => free_bstr(v.data[0] as *mut u16),
        VT_UNKNOWN | VT_DISPATCH if v.data[0] != 0 => {
            release(v.data[0]);
        }
        VT_EMPTY | VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR
        | VT_BOOL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT | VT_UINT
        | VT_DECIMAL | VT_UNKNOWN | VT_DISPATCH => {}
        _ => return DISP_E_BADVARTYPE,
    }
    S_OK
}

extern "win64" fn VariantClear(v: *mut Variant) -> HRESULT {
    let Some(old) = read_variant(v) else { return E_INVALIDARG };
    let hr = clear(&old);
    if hr == S_OK {
        // SAFETY: the program passed a VARIANT.
        unsafe { v.write_unaligned(Variant::default()) };
    }
    hr
}

/// A deep copy: strings duplicated, interfaces AddRef'd, arrays copied.
fn copy(src: &Variant) -> Result<Variant, HRESULT> {
    let mut out = *src;
    if src.vt & VT_BYREF != 0 {
        return Ok(out);
    }
    if src.vt & VT_ARRAY != 0 {
        let mut dup: *mut SafeArray = core::ptr::null_mut();
        let hr = SafeArrayCopy(src.data[0] as *mut SafeArray, &mut dup);
        if hr < 0 {
            return Err(hr);
        }
        out.data[0] = dup as u64;
        return Ok(out);
    }
    match src.vt {
        VT_BSTR if src.data[0] != 0 => {
            let b = src.data[0] as *const u16;
            let dup = alloc_bstr(b as *const u8, bstr_bytes(b));
            if dup.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            out.data[0] = dup as u64;
        }
        VT_UNKNOWN | VT_DISPATCH if src.data[0] != 0 => {
            add_ref(src.data[0]);
        }
        _ => {}
    }
    Ok(out)
}

extern "win64" fn VariantCopy(dst: *mut Variant, src: *const Variant) -> HRESULT {
    let (Some(old), Some(s)) = (read_variant(dst), read_variant(src)) else { return E_INVALIDARG };
    if core::ptr::eq(dst, src) {
        return S_OK;
    }
    let hr = clear(&old);
    if hr < 0 {
        return hr;
    }
    match copy(&s) {
        Ok(v) => {
            // SAFETY: the program passed a VARIANT.
            unsafe { dst.write_unaligned(v) };
            S_OK
        }
        Err(hr) => hr,
    }
}

/// A value on the way between types.
enum Value {
    Int(i128),
    Real(f64),
    Text(String),
    Bool(bool),
    Empty,
}

fn value_of(v: &Variant) -> Result<Value, HRESULT> {
    let d = v.data[0];
    Ok(match v.vt {
        VT_EMPTY => Value::Empty,
        VT_I1 => Value::Int((d as i8).into()),
        VT_I2 => Value::Int((d as i16).into()),
        VT_I4 | VT_INT | VT_ERROR => Value::Int((d as i32).into()),
        VT_I8 => Value::Int((d as i64).into()),
        VT_UI1 => Value::Int((d as u8).into()),
        VT_UI2 => Value::Int((d as u16).into()),
        VT_UI4 | VT_UINT => Value::Int((d as u32).into()),
        VT_UI8 => Value::Int(d.into()),
        VT_R4 => Value::Real(f32::from_bits(d as u32).into()),
        VT_R8 | VT_DATE => Value::Real(f64::from_bits(d)),
        // Currency: a 64-bit integer of ten-thousandths.
        VT_CY => Value::Real(d as i64 as f64 / 10_000.0),
        VT_BOOL => Value::Bool(d as u16 != 0),
        VT_BSTR => Value::Text(bstr_text(d as *const u16)),
        _ => return Err(DISP_E_TYPEMISMATCH),
    })
}

/// Rounds half to even, as Automation does when it converts reals.
fn round_even(x: f64) -> f64 {
    let r = libm_round(x);
    if (x - libm_trunc(x)).abs() == 0.5 && r % 2.0 != 0.0 { r - x.signum() } else { r }
}

fn libm_trunc(x: f64) -> f64 {
    if x.abs() >= 4_503_599_627_370_496.0 { x } else { (x as i64) as f64 }
}

fn libm_round(x: f64) -> f64 {
    libm_trunc(x + 0.5 * x.signum())
}

/// Parses a number written in `l`'s style (its decimal separator,
/// thousands separators allowed).
fn parse_number(text: &str, l: Locale) -> Option<Value> {
    let (point, sep) = if l == Locale::ItIt { (',', '.') } else { ('.', ',') };
    let t: String = text
        .trim()
        .chars()
        .filter(|&c| c != sep)
        .map(|c| if c == point { '.' } else { c })
        .collect();
    if t.is_empty() {
        return None;
    }
    if let Ok(i) = t.parse::<i128>() {
        return Some(Value::Int(i));
    }
    t.parse::<f64>().ok().map(Value::Real)
}

/// A real number as Automation writes it: up to 15 significant digits,
/// no trailing zeros, the locale's decimal separator.
fn real_text(x: f64, l: Locale) -> String {
    let int_digits = alloc::format!("{:.0}", libm_trunc(x.abs())).trim_start_matches('0').len();
    let keep = 15usize.saturating_sub(int_digits.max(1));
    let mut t = alloc::format!("{x:.keep$}");
    if t.contains('.') {
        while t.ends_with('0') {
            t.pop();
        }
        if t.ends_with('.') {
            t.pop();
        }
    }
    if l == Locale::ItIt { t.replace('.', ",") } else { t }
}

fn convert(src: &Variant, vt: u16, l: Locale) -> Result<Variant, HRESULT> {
    if vt == src.vt {
        return copy(src);
    }
    let value = value_of(src)?;
    let mut out = Variant { vt, ..Variant::default() };
    // Integers in range, from anything numeric or textual.
    let as_int = |value: &Value| -> Result<i128, HRESULT> {
        match value {
            Value::Int(i) => Ok(*i),
            Value::Real(x) => {
                let r = round_even(*x);
                if r.is_finite() && r.abs() < 1.7e38 { Ok(r as i128) } else { Err(DISP_E_OVERFLOW) }
            }
            Value::Bool(b) => Ok(if *b { -1 } else { 0 }),
            Value::Empty => Ok(0),
            Value::Text(t) => match parse_number(t, l) {
                Some(Value::Int(i)) => Ok(i),
                Some(Value::Real(x)) => Ok(round_even(x) as i128),
                _ => Err(DISP_E_TYPEMISMATCH),
            },
        }
    };
    let ranged = |i: i128, lo: i128, hi: i128| {
        if (lo..=hi).contains(&i) { Ok(i) } else { Err(DISP_E_OVERFLOW) }
    };
    match vt {
        VT_EMPTY => {}
        VT_I1 => out.data[0] = ranged(as_int(&value)?, -128, 127)? as i8 as u8 as u64,
        VT_I2 => out.data[0] = ranged(as_int(&value)?, -32768, 32767)? as i16 as u16 as u64,
        VT_I4 | VT_INT => {
            out.data[0] =
                ranged(as_int(&value)?, i32::MIN.into(), i32::MAX.into())? as i32 as u32 as u64
        }
        VT_I8 => {
            out.data[0] = ranged(as_int(&value)?, i64::MIN.into(), i64::MAX.into())? as i64 as u64
        }
        VT_UI1 => out.data[0] = ranged(as_int(&value)?, 0, 255)? as u64,
        VT_UI2 => out.data[0] = ranged(as_int(&value)?, 0, 65535)? as u64,
        VT_UI4 | VT_UINT => out.data[0] = ranged(as_int(&value)?, 0, u32::MAX.into())? as u64,
        VT_UI8 => out.data[0] = ranged(as_int(&value)?, 0, u64::MAX.into())? as u64,
        VT_R4 | VT_R8 => {
            let x = match &value {
                Value::Int(i) => *i as f64,
                Value::Real(x) => *x,
                Value::Bool(b) => {
                    if *b {
                        -1.0
                    } else {
                        0.0
                    }
                }
                Value::Empty => 0.0,
                Value::Text(t) => match parse_number(t, l) {
                    Some(Value::Int(i)) => i as f64,
                    Some(Value::Real(x)) => x,
                    _ => return Err(DISP_E_TYPEMISMATCH),
                },
            };
            out.data[0] = if vt == VT_R4 { u64::from((x as f32).to_bits()) } else { x.to_bits() };
        }
        VT_BOOL => {
            let b = match &value {
                Value::Text(t) if t.eq_ignore_ascii_case("true") || t == "#TRUE#" => true,
                Value::Text(t) if t.eq_ignore_ascii_case("false") || t == "#FALSE#" => false,
                Value::Real(x) => *x != 0.0,
                Value::Bool(b) => *b,
                other => as_int(other)? != 0,
            };
            out.data[0] = if b { 0xffff } else { 0 };
        }
        VT_BSTR => {
            let text = match &value {
                Value::Int(i) => alloc::format!("{i}"),
                Value::Real(x) => real_text(*x, l),
                Value::Bool(b) => (if *b { "True" } else { "False" }).into(),
                Value::Empty => String::new(),
                Value::Text(t) => t.clone(),
            };
            let b = bstr(&text);
            if b.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            out.data[0] = b as u64;
        }
        _ => return Err(DISP_E_TYPEMISMATCH),
    }
    Ok(out)
}

fn change_type(dst: *mut Variant, src: *const Variant, vt: u16, l: Locale) -> HRESULT {
    let (Some(old), Some(s)) = (read_variant(dst), read_variant(src)) else { return E_INVALIDARG };
    match convert(&s, vt, l) {
        Ok(v) => {
            // In place (dst == src) the source is replaced.
            let hr = clear(&old);
            if hr < 0 {
                let _ = clear(&v);
                return hr;
            }
            // SAFETY: the program passed a VARIANT.
            unsafe { dst.write_unaligned(v) };
            S_OK
        }
        Err(hr) => hr,
    }
}

/// Converts in the user's locale.
extern "win64" fn VariantChangeType(
    dst: *mut Variant,
    src: *const Variant,
    _flags: u16,
    vt: u16,
) -> HRESULT {
    change_type(dst, src, vt, Locale::from_lcid(0).unwrap_or(Locale::EnUs))
}

extern "win64" fn VariantChangeTypeEx(
    dst: *mut Variant,
    src: *const Variant,
    lcid: u32,
    _flags: u16,
    vt: u16,
) -> HRESULT {
    change_type(dst, src, vt, Locale::from_lcid(lcid).unwrap_or(Locale::EnUs))
}

// ---- SAFEARRAY ------------------------------------------------------------------------

const FADF_HAVEVARTYPE: u16 = 0x80;
const FADF_BSTR: u16 = 0x100;
const FADF_UNKNOWN: u16 = 0x200;
const FADF_DISPATCH: u16 = 0x400;
const FADF_VARIANT: u16 = 0x800;

/// The SAFEARRAY header; `cDims` SAFEARRAYBOUNDs (count, lower bound)
/// follow it.
#[repr(C)]
pub struct SafeArray {
    dims: u16,
    features: u16,
    element_size: u32,
    locks: u32,
    data: *mut u8,
}

/// Bytes before the descriptor (the element type lives in the last 4).
const PREFIX: usize = 16;
const HEADER: usize = core::mem::size_of::<SafeArray>();

fn element_size(vt: u16) -> Option<u32> {
    Some(match vt {
        VT_I1 | VT_UI1 => 1,
        VT_I2 | VT_UI2 | VT_BOOL => 2,
        VT_I4 | VT_UI4 | VT_R4 | VT_INT | VT_UINT | VT_ERROR => 4,
        VT_I8 | VT_UI8 | VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_UNKNOWN | VT_DISPATCH => 8,
        VT_DECIMAL => 16,
        VT_VARIANT => 24,
        _ => return None,
    })
}

fn features_of(vt: u16) -> u16 {
    FADF_HAVEVARTYPE
        | match vt {
            VT_BSTR => FADF_BSTR,
            VT_UNKNOWN => FADF_UNKNOWN,
            VT_DISPATCH => FADF_DISPATCH,
            VT_VARIANT => FADF_VARIANT,
            _ => 0,
        }
}

/// The bounds of `sa` as stored: (count, lower bound), last dimension first.
///
/// # Safety
/// `sa` is a SAFEARRAY descriptor.
unsafe fn bounds<'a>(sa: *mut SafeArray) -> &'a mut [(u32, i32)] {
    // SAFETY: the bounds follow the header.
    unsafe {
        core::slice::from_raw_parts_mut(
            (sa as *mut u8).add(HEADER) as *mut (u32, i32),
            (*sa).dims as usize,
        )
    }
}

fn total_elements(sa: *mut SafeArray) -> usize {
    // SAFETY: a descriptor.
    unsafe { bounds(sa) }.iter().map(|b| b.0 as usize).product()
}

fn alloc_descriptor(dims: u32, vt: Option<u16>) -> *mut SafeArray {
    if dims == 0 || dims > 64 {
        return core::ptr::null_mut();
    }
    let size = PREFIX + HEADER + dims as usize * 8;
    let block = HEAP.alloc(size as u64);
    if block.is_null() {
        return core::ptr::null_mut();
    }
    // SAFETY: the block has the prefix, header and bounds.
    unsafe {
        core::ptr::write_bytes(block, 0, size);
        let sa = block.add(PREFIX) as *mut SafeArray;
        (*sa).dims = dims as u16;
        if let Some(vt) = vt {
            (block.add(PREFIX - 4) as *mut u32).write_unaligned(vt.into());
            (*sa).features = features_of(vt);
            (*sa).element_size = element_size(vt).unwrap_or(0);
        }
        sa
    }
}

extern "win64" fn SafeArrayAllocDescriptor(dims: u32, out: *mut *mut SafeArray) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let sa = alloc_descriptor(dims, None);
    // SAFETY: the program passed a pointer to a SAFEARRAY pointer.
    unsafe { out.write_unaligned(sa) };
    if sa.is_null() { E_INVALIDARG } else { S_OK }
}

extern "win64" fn SafeArrayAllocDescriptorEx(
    vt: u16,
    dims: u32,
    out: *mut *mut SafeArray,
) -> HRESULT {
    if element_size(vt).is_none() {
        return DISP_E_BADVARTYPE;
    }
    if out.is_null() {
        return E_POINTER;
    }
    let sa = alloc_descriptor(dims, Some(vt));
    // SAFETY: as above.
    unsafe { out.write_unaligned(sa) };
    if sa.is_null() { E_INVALIDARG } else { S_OK }
}

extern "win64" fn SafeArrayAllocData(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor.
    let size = total_elements(sa) * unsafe { (*sa).element_size } as usize;
    let data = HEAP.alloc(size.max(1) as u64);
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    // SAFETY: the new block has `size` bytes; the descriptor is the program's.
    unsafe {
        core::ptr::write_bytes(data, 0, size);
        (*sa).data = data;
    }
    S_OK
}

fn create(vt: u16, bounds_in: &[(u32, i32)]) -> *mut SafeArray {
    if element_size(vt).is_none() {
        return core::ptr::null_mut();
    }
    let sa = alloc_descriptor(bounds_in.len() as u32, Some(vt));
    if sa.is_null() {
        return sa;
    }
    // SAFETY: the descriptor has room for the bounds, stored reversed.
    unsafe {
        let b = bounds(sa);
        for (i, x) in bounds_in.iter().enumerate() {
            b[b.len() - 1 - i] = *x;
        }
    }
    if SafeArrayAllocData(sa) < 0 {
        SafeArrayDestroyDescriptor(sa);
        return core::ptr::null_mut();
    }
    sa
}

/// SAFEARRAYBOUND in the order the program writes them (first dimension
/// first).
extern "win64" fn SafeArrayCreate(vt: u16, dims: u32, input: *const (u32, i32)) -> *mut SafeArray {
    if input.is_null() || dims == 0 {
        return core::ptr::null_mut();
    }
    // SAFETY: the program passed `dims` bounds.
    let b = unsafe { core::slice::from_raw_parts(input, dims as usize) };
    create(vt, b)
}

extern "win64" fn SafeArrayCreateVector(vt: u16, lower: i32, count: u32) -> *mut SafeArray {
    create(vt, &[(count, lower)])
}

/// Frees what the elements own (strings, interfaces, variants).
fn clear_elements(sa: *mut SafeArray) {
    // SAFETY: a descriptor with its data.
    let (features, data) = unsafe { ((*sa).features, (*sa).data) };
    if data.is_null() {
        return;
    }
    let n = total_elements(sa);
    for i in 0..n {
        // SAFETY: element `i` is inside the data block.
        unsafe {
            if features & FADF_BSTR != 0 {
                let p = (data as *mut *mut u16).add(i);
                free_bstr(p.read());
                p.write(core::ptr::null_mut());
            } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
                let p = (data as *mut u64).add(i);
                if p.read() != 0 {
                    release(p.read());
                }
                p.write(0);
            } else if features & FADF_VARIANT != 0 {
                let p = (data as *mut Variant).add(i);
                let _ = clear(&p.read());
                p.write(Variant::default());
            }
        }
    }
}

extern "win64" fn SafeArrayDestroyData(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor.
    if unsafe { (*sa).locks } != 0 {
        return DISP_E_ARRAYISLOCKED;
    }
    clear_elements(sa);
    // SAFETY: as above; the data block came from the heap.
    unsafe {
        if !(*sa).data.is_null() {
            HEAP.free((*sa).data);
            (*sa).data = core::ptr::null_mut();
        }
    }
    S_OK
}

extern "win64" fn SafeArrayDestroyDescriptor(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor from alloc_descriptor: its block starts PREFIX
    // bytes before it.
    unsafe {
        if (*sa).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        HEAP.free((sa as *mut u8).sub(PREFIX));
    }
    S_OK
}

pub extern "win64" fn SafeArrayDestroy(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return S_OK;
    }
    let hr = SafeArrayDestroyData(sa);
    if hr < 0 {
        return hr;
    }
    SafeArrayDestroyDescriptor(sa)
}

extern "win64" fn SafeArrayGetDim(sa: *mut SafeArray) -> u32 {
    // SAFETY: null or a descriptor.
    if sa.is_null() { 0 } else { unsafe { (*sa).dims }.into() }
}

extern "win64" fn SafeArrayGetElemsize(sa: *mut SafeArray) -> u32 {
    // SAFETY: as above.
    if sa.is_null() { 0 } else { unsafe { (*sa).element_size } }
}

/// Dimension `dim` (1 is the first, leftmost one).
fn bound(sa: *mut SafeArray, dim: u32) -> Option<(u32, i32)> {
    if sa.is_null() {
        return None;
    }
    // SAFETY: a descriptor.
    let b = unsafe { bounds(sa) };
    let dims = b.len() as u32;
    (1..=dims).contains(&dim).then(|| b[(dims - dim) as usize])
}

extern "win64" fn SafeArrayGetLBound(sa: *mut SafeArray, dim: u32, out: *mut i32) -> HRESULT {
    match bound(sa, dim) {
        Some((_, lower)) if !out.is_null() => {
            // SAFETY: the program passed a pointer to a LONG.
            unsafe { out.write_unaligned(lower) };
            S_OK
        }
        Some(_) => E_INVALIDARG,
        None => DISP_E_BADINDEX,
    }
}

extern "win64" fn SafeArrayGetUBound(sa: *mut SafeArray, dim: u32, out: *mut i32) -> HRESULT {
    match bound(sa, dim) {
        Some((count, lower)) if !out.is_null() => {
            // SAFETY: as above.
            unsafe { out.write_unaligned(lower + count as i32 - 1) };
            S_OK
        }
        Some(_) => E_INVALIDARG,
        None => DISP_E_BADINDEX,
    }
}

extern "win64" fn SafeArrayGetVartype(sa: *mut SafeArray, out: *mut u16) -> HRESULT {
    if sa.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor; with FADF_HAVEVARTYPE the type precedes it.
    let vt = unsafe {
        let f = (*sa).features;
        if f & FADF_HAVEVARTYPE != 0 {
            ((sa as *const u8).sub(4) as *const u32).read_unaligned() as u16
        } else if f & FADF_BSTR != 0 {
            VT_BSTR
        } else if f & FADF_UNKNOWN != 0 {
            VT_UNKNOWN
        } else if f & FADF_DISPATCH != 0 {
            VT_DISPATCH
        } else if f & FADF_VARIANT != 0 {
            VT_VARIANT
        } else {
            return 0x8002_0008_u32 as i32; // DISP_E_BADVARTYPE
        }
    };
    // SAFETY: the program passed a pointer to a VARTYPE.
    unsafe { out.write_unaligned(vt) };
    S_OK
}

extern "win64" fn SafeArrayLock(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor.
    unsafe { (*sa).locks += 1 };
    S_OK
}

extern "win64" fn SafeArrayUnlock(sa: *mut SafeArray) -> HRESULT {
    if sa.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor.
    unsafe {
        if (*sa).locks == 0 {
            return E_UNEXPECTED;
        }
        (*sa).locks -= 1;
    }
    S_OK
}

extern "win64" fn SafeArrayAccessData(sa: *mut SafeArray, out: *mut *mut u8) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let hr = SafeArrayLock(sa);
    if hr == S_OK {
        // SAFETY: a descriptor; the program passed a pointer to a pointer.
        unsafe { out.write_unaligned((*sa).data) };
    }
    hr
}

extern "win64" fn SafeArrayUnaccessData(sa: *mut SafeArray) -> HRESULT {
    SafeArrayUnlock(sa)
}

/// The address of the element at `indices` (rightmost dimension first),
/// or `None` outside the bounds.
fn element(sa: *mut SafeArray, indices: *const i32) -> Option<*mut u8> {
    if sa.is_null() || indices.is_null() {
        return None;
    }
    // SAFETY: a descriptor, and one index per dimension.
    let (b, data, size) = unsafe { (bounds(sa), (*sa).data, (*sa).element_size as usize) };
    let idx = unsafe { core::slice::from_raw_parts(indices, b.len()) };
    let mut offset = 0usize;
    let mut stride = 1usize;
    for (k, &(count, lower)) in b.iter().enumerate() {
        let i = idx[k].checked_sub(lower)?;
        if i < 0 || i as u32 >= count {
            return None;
        }
        offset += i as usize * stride;
        stride *= count as usize;
    }
    // SAFETY: the offset is inside the data block.
    (!data.is_null()).then(|| unsafe { data.add(offset * size) })
}

extern "win64" fn SafeArrayPtrOfIndex(
    sa: *mut SafeArray,
    indices: *const i32,
    out: *mut *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match element(sa, indices) {
        Some(p) => {
            // SAFETY: the program passed a pointer to a pointer.
            unsafe { out.write_unaligned(p) };
            S_OK
        }
        None => DISP_E_BADINDEX,
    }
}

/// Copies one element in or out, owning copies of strings, interfaces and
/// variants.
///
/// # Safety
/// `from` and `to` hold one element of `sa`'s type.
unsafe fn copy_element(sa: *mut SafeArray, from: *const u8, to: *mut u8) -> HRESULT {
    // SAFETY: as the caller promises.
    unsafe {
        let (features, size) = ((*sa).features, (*sa).element_size as usize);
        if features & FADF_BSTR != 0 {
            let b = (from as *const *const u16).read_unaligned();
            let dup = if b.is_null() {
                core::ptr::null_mut()
            } else {
                alloc_bstr(b as *const u8, bstr_bytes(b))
            };
            (to as *mut *mut u16).write_unaligned(dup);
        } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
            let p = (from as *const u64).read_unaligned();
            if p != 0 {
                add_ref(p);
            }
            (to as *mut u64).write_unaligned(p);
        } else if features & FADF_VARIANT != 0 {
            match copy(&(from as *const Variant).read_unaligned()) {
                Ok(v) => (to as *mut Variant).write_unaligned(v),
                Err(hr) => return hr,
            }
        } else {
            core::ptr::copy_nonoverlapping(from, to, size);
        }
    }
    S_OK
}

extern "win64" fn SafeArrayGetElement(
    sa: *mut SafeArray,
    indices: *const i32,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    match element(sa, indices) {
        // SAFETY: an element of the array, and the program's buffer for one.
        Some(p) => unsafe { copy_element(sa, p, out) },
        None => DISP_E_BADINDEX,
    }
}

/// The element is replaced by a copy of `value` (for strings and
/// interfaces the pointer itself, as the documentation says).
extern "win64" fn SafeArrayPutElement(
    sa: *mut SafeArray,
    indices: *const i32,
    value: *const u8,
) -> HRESULT {
    let Some(p) = element(sa, indices) else { return DISP_E_BADINDEX };
    // SAFETY: a descriptor and one of its elements.
    unsafe {
        let features = (*sa).features;
        if features & FADF_BSTR != 0 {
            free_bstr((p as *mut *mut u16).read_unaligned());
            // A BSTR element gets a copy; `value` is the BSTR itself.
            let b = value as *const u16;
            let dup = if b.is_null() {
                core::ptr::null_mut()
            } else {
                alloc_bstr(b as *const u8, bstr_bytes(b))
            };
            (p as *mut *mut u16).write_unaligned(dup);
            return S_OK;
        }
        if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
            let old = (p as *mut u64).read_unaligned();
            if value as u64 != 0 {
                add_ref(value as u64);
            }
            if old != 0 {
                release(old);
            }
            (p as *mut u64).write_unaligned(value as u64);
            return S_OK;
        }
        if value.is_null() {
            return E_INVALIDARG;
        }
        if features & FADF_VARIANT != 0 {
            let _ = clear(&(p as *const Variant).read_unaligned());
        }
        copy_element(sa, value, p)
    }
}

extern "win64" fn SafeArrayCopy(sa: *mut SafeArray, out: *mut *mut SafeArray) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: the program passed a pointer to a SAFEARRAY pointer.
    unsafe { out.write_unaligned(core::ptr::null_mut()) };
    if sa.is_null() {
        return S_OK;
    }
    let mut vt = 0u16;
    if SafeArrayGetVartype(sa, &mut vt) < 0 {
        return DISP_E_BADVARTYPE;
    }
    // SAFETY: a descriptor.
    let b: Vec<(u32, i32)> = unsafe { bounds(sa) }.iter().rev().copied().collect();
    let dup = create(vt, &b);
    if dup.is_null() {
        return E_OUTOFMEMORY;
    }
    let n = total_elements(sa);
    // SAFETY: both arrays have `n` elements of the same size.
    unsafe {
        let size = (*sa).element_size as usize;
        for i in 0..n {
            let hr = copy_element(sa, (*sa).data.add(i * size), (*dup).data.add(i * size));
            if hr < 0 {
                SafeArrayDestroy(dup);
                return hr;
            }
        }
        out.write_unaligned(dup);
    }
    S_OK
}

/// Changes the count of the first (leftmost) dimension; elements beyond a
/// smaller count are freed, new ones are zero.
extern "win64" fn SafeArrayRedim(sa: *mut SafeArray, new: *const (u32, i32)) -> HRESULT {
    if sa.is_null() || new.is_null() {
        return E_INVALIDARG;
    }
    // SAFETY: a descriptor and the program's SAFEARRAYBOUND.
    unsafe {
        if (*sa).locks != 0 {
            return DISP_E_ARRAYISLOCKED;
        }
        let new = new.read_unaligned();
        let b = bounds(sa);
        let last = b.len() - 1;
        let inner: usize = b[..last].iter().map(|x| x.0 as usize).product();
        let size = (*sa).element_size as usize;
        let old_count = b[last].0 as usize;
        let new_count = new.0 as usize;
        if new_count < old_count {
            // Free the elements that go: clear them through a temporary
            // descriptor view of the tail.
            let keep = inner * new_count;
            let all = inner * old_count;
            let features = (*sa).features;
            for i in keep..all {
                let p = (*sa).data.add(i * size);
                if features & FADF_BSTR != 0 {
                    free_bstr((p as *mut *mut u16).read_unaligned());
                } else if features & (FADF_UNKNOWN | FADF_DISPATCH) != 0 {
                    let o = (p as *mut u64).read_unaligned();
                    if o != 0 {
                        release(o);
                    }
                } else if features & FADF_VARIANT != 0 {
                    let _ = clear(&(p as *const Variant).read_unaligned());
                }
            }
        }
        let bytes = inner * new_count * size;
        let data = HEAP.alloc(bytes.max(1) as u64);
        if data.is_null() {
            return E_OUTOFMEMORY;
        }
        core::ptr::write_bytes(data, 0, bytes);
        let kept = inner * new_count.min(old_count) * size;
        if !(*sa).data.is_null() {
            core::ptr::copy_nonoverlapping((*sa).data, data, kept);
            HEAP.free((*sa).data);
        }
        (*sa).data = data;
        b[last] = new;
    }
    S_OK
}

/// The ordinals OLEAUT32 exports these functions by (fixed since its
/// first versions; programs built with Microsoft's tools import OLEAUT32
/// by ordinal).
pub fn by_ordinal(n: u16) -> Option<&'static [u8]> {
    Some(match n {
        2 => b"SysAllocString",
        3 => b"SysReAllocString",
        4 => b"SysAllocStringLen",
        5 => b"SysReAllocStringLen",
        6 => b"SysFreeString",
        7 => b"SysStringLen",
        8 => b"VariantInit",
        9 => b"VariantClear",
        10 => b"VariantCopy",
        16 => b"SafeArrayDestroy",
        17 => b"SafeArrayGetDim",
        19 => b"SafeArrayGetUBound",
        20 => b"SafeArrayGetLBound",
        23 => b"SafeArrayAccessData",
        24 => b"SafeArrayUnaccessData",
        25 => b"SafeArrayGetElement",
        26 => b"SafeArrayPutElement",
        77 => b"SafeArrayGetVartype",
        149 => b"SysStringByteLen",
        150 => b"SysAllocStringByteLen",
        162 => b"LoadRegTypeLib",
        314 => b"VarBstrCmp",
        411 => b"SafeArrayCreateVector",
        _ => return None,
    })
}
