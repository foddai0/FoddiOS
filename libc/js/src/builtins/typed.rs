//! `ArrayBuffer` and the typed arrays (ECMA-262 23.2 and 25.1), without
//! BigInt element types and without resizable or shared buffers.

use alloc::vec;
use alloc::vec::Vec;

use super::arg;
use crate::value::*;
use crate::vm::{Engine, Res};
use foddi_math as m;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Elem {
    Int8,
    Uint8,
    Uint8Clamped,
    Int16,
    Uint16,
    Int32,
    Uint32,
    Float32,
    Float64,
}

const ALL: [(Elem, &str); 9] = [
    (Elem::Int8, "Int8Array"),
    (Elem::Uint8, "Uint8Array"),
    (Elem::Uint8Clamped, "Uint8ClampedArray"),
    (Elem::Int16, "Int16Array"),
    (Elem::Uint16, "Uint16Array"),
    (Elem::Int32, "Int32Array"),
    (Elem::Uint32, "Uint32Array"),
    (Elem::Float32, "Float32Array"),
    (Elem::Float64, "Float64Array"),
];

impl Elem {
    pub fn size(self) -> usize {
        match self {
            Elem::Int8 | Elem::Uint8 | Elem::Uint8Clamped => 1,
            Elem::Int16 | Elem::Uint16 => 2,
            Elem::Int32 | Elem::Uint32 | Elem::Float32 => 4,
            Elem::Float64 => 8,
        }
    }

    fn index(self) -> usize {
        ALL.iter().position(|(e, _)| *e == self).unwrap_or(0)
    }

    fn name(self) -> &'static str {
        ALL[self.index()].1
    }

    fn read(self, b: &[u8]) -> f64 {
        match self {
            Elem::Int8 => b[0] as i8 as f64,
            Elem::Uint8 | Elem::Uint8Clamped => b[0] as f64,
            Elem::Int16 => i16::from_le_bytes([b[0], b[1]]) as f64,
            Elem::Uint16 => u16::from_le_bytes([b[0], b[1]]) as f64,
            Elem::Int32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Elem::Uint32 => u32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Elem::Float32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f64,
            Elem::Float64 => f64::from_le_bytes([b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7]]),
        }
    }

    fn write(self, b: &mut [u8], x: f64) {
        let i = crate::number::to_int32(x);
        match self {
            Elem::Int8 | Elem::Uint8 => b[0] = i as u8,
            Elem::Uint8Clamped => b[0] = clamp_u8(x),
            Elem::Int16 | Elem::Uint16 => b[..2].copy_from_slice(&(i as u16).to_le_bytes()),
            Elem::Int32 | Elem::Uint32 => {
                b[..4].copy_from_slice(&(crate::number::to_uint32(x)).to_le_bytes())
            }
            Elem::Float32 => b[..4].copy_from_slice(&(x as f32).to_le_bytes()),
            Elem::Float64 => b[..8].copy_from_slice(&x.to_le_bytes()),
        }
    }
}

/// ToUint8Clamp: rounds half to even.
fn clamp_u8(x: f64) -> u8 {
    if x.is_nan() || x <= 0.0 {
        return 0;
    }
    if x >= 255.0 {
        return 255;
    }
    let f = m::floor(x);
    let r = if x - f < 0.5 {
        f
    } else if x - f > 0.5 {
        f + 1.0
    } else if m::fmod(f, 2.0) == 0.0 {
        f
    } else {
        f + 1.0
    };
    r as u8
}

pub fn install(e: &mut Engine) {
    // ArrayBuffer
    let bp = super::new_proto(e, Kind::Ordinary, "ArrayBuffer");
    e.intr.array_buffer_proto = Some(bp);
    let bc = super::class(e, "ArrayBuffer", 1, buffer_ctor, bp);
    e.method(bc, "isView", 1, is_view);
    e.getter(bp, "byteLength", "byteLength", buffer_byte_length);
    e.method(bp, "slice", 2, buffer_slice);
    let tag = e.sym.to_string_tag;
    e.put(bp, PropKey::Sym(tag), Value::str("ArrayBuffer"), CONFIGURABLE);

    // %TypedArray% and its prototype.
    let tp = super::new_proto(e, Kind::Ordinary, "TypedArray");
    let tc = e.native_with("TypedArray", 0, abstract_ctor, Value::Undefined, true);
    e.put(tc, "prototype", Value::Obj(tp), 0);
    e.put(tp, "constructor", Value::Obj(tc), WC);
    e.getter(tp, "length", "length", get_length);
    e.getter(tp, "byteLength", "byteLength", get_byte_length);
    e.getter(tp, "byteOffset", "byteOffset", get_byte_offset);
    e.getter(tp, "buffer", "buffer", get_buffer);
    e.getter(tp, PropKey::Sym(tag), "[Symbol.toStringTag]", get_tag);
    for (n, l, f) in [
        ("set", 1, set as NativeFn),
        ("subarray", 2, subarray),
        ("slice", 2, slice),
        ("map", 1, map),
        ("filter", 1, filter),
        ("sort", 1, sort),
    ] {
        e.method(tp, n, l, f);
    }
    // The generic Array.prototype methods work on typed arrays too.
    if let Some(ap) = e.intr.array_proto {
        for name in [
            "join",
            "indexOf",
            "lastIndexOf",
            "includes",
            "find",
            "findIndex",
            "findLast",
            "findLastIndex",
            "forEach",
            "reduce",
            "reduceRight",
            "some",
            "every",
            "reverse",
            "fill",
            "keys",
            "entries",
            "values",
            "at",
            "copyWithin",
            "toString",
            "toLocaleString",
        ] {
            if let Some(p) = e.obj(ap).props.get(&PropKey::from(name)).map(|p| p.value.clone()) {
                e.put(tp, name, p, WC);
            }
        }
        let it = e.sym.iterator;
        if let Some(v) = e.intr.array_values {
            e.put(tp, PropKey::Sym(it), Value::Obj(v), WC);
        }
    }
    let mut protos = Vec::new();
    for (k, (elem, name)) in ALL.iter().enumerate() {
        let p = e.alloc(Some(tp), Kind::Ordinary, "Object");
        let c = super::class(e, name, 3, typed_ctor, p);
        e.obj_mut(c).proto = Some(tc);
        if let Kind::Native { data, .. } = &mut e.obj_mut(c).kind {
            *data = Value::Num(k as f64);
        }
        let bpe = Value::Num(elem.size() as f64);
        e.put(c, "BYTES_PER_ELEMENT", bpe.clone(), 0);
        e.put(p, "BYTES_PER_ELEMENT", bpe, 0);
        e.method(c, "from", 1, typed_from);
        e.method(c, "of", 0, typed_of);
        protos.push(p);
    }
    e.intr.typed_protos = protos;
}

// ---- ArrayBuffer ----

const MAX_BYTES: usize = 1 << 30;

fn new_buffer(e: &mut Engine, n: usize) -> Result<ObjId, Value> {
    if n > MAX_BYTES {
        return Err(e.range_error("Array buffer allocation failed"));
    }
    let p = e.intr.array_buffer_proto;
    Ok(e.alloc(p, Kind::ArrayBuffer(vec![0; n]), "ArrayBuffer"))
}

fn buffer_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if e.new_target.is_nullish() {
        return e.throw_type("Constructor ArrayBuffer requires 'new'");
    }
    let n = e.to_integer(&arg(args, 0))?;
    if n < 0.0 {
        return Err(e.range_error("Invalid array buffer length"));
    }
    let proto = e.proto_from_new_target(e.intr.array_buffer_proto)?;
    let b = new_buffer(e, n as usize)?;
    e.obj_mut(b).proto = proto;
    Ok(Value::Obj(b))
}

fn this_buffer(e: &mut Engine, this: &Value) -> Result<ObjId, Value> {
    if let Value::Obj(o) = this
        && let Kind::ArrayBuffer(_) = e.obj(*o).kind
    {
        return Ok(*o);
    }
    e.throw_type("Receiver is not an ArrayBuffer")
}

fn buffer_len(e: &Engine, b: ObjId) -> usize {
    match &e.obj(b).kind {
        Kind::ArrayBuffer(v) => v.len(),
        _ => 0,
    }
}

fn is_view(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(
        matches!(arg(args, 0), Value::Obj(o) if matches!(e.obj(o).kind, Kind::Typed(..))),
    ))
}

fn buffer_byte_length(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let b = this_buffer(e, this)?;
    Ok(Value::Num(buffer_len(e, b) as f64))
}

fn rel_index(e: &mut Engine, v: &Value, len: usize, default: usize) -> Result<usize, Value> {
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    let r = e.to_integer(v)?;
    Ok(if r < 0.0 { (len as f64 + r).max(0.0) as usize } else { r.min(len as f64) as usize })
}

fn buffer_slice(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let b = this_buffer(e, this)?;
    let len = buffer_len(e, b);
    let a = rel_index(e, &arg(args, 0), len, 0)?;
    let z = rel_index(e, &arg(args, 1), len, len)?;
    let bytes = match &e.obj(b).kind {
        Kind::ArrayBuffer(v) if a < z => v[a..z].to_vec(),
        _ => Vec::new(),
    };
    let p = e.intr.array_buffer_proto;
    Ok(Value::Obj(e.alloc(p, Kind::ArrayBuffer(bytes), "ArrayBuffer")))
}

// ---- typed arrays ----

fn abstract_ctor(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    e.throw_type("Abstract class TypedArray not directly constructable")
}

fn this_typed(e: &mut Engine, this: &Value) -> Result<(ObjId, Elem, ObjId, usize, usize), Value> {
    if let Value::Obj(o) = this
        && let Kind::Typed(el, b, off, len) = e.obj(*o).kind
    {
        return Ok((*o, el, b, off, len));
    }
    e.throw_type("this is not a typed array.")
}

/// Reads element `i`; None when out of range.
pub fn get_index(e: &Engine, o: ObjId, i: usize) -> Option<Value> {
    let Kind::Typed(el, b, off, len) = e.obj(o).kind else { return None };
    if i >= len {
        return None;
    }
    let Kind::ArrayBuffer(bytes) = &e.obj(b).kind else { return None };
    let at = off + i * el.size();
    bytes.get(at..at + el.size()).map(|s| Value::Num(el.read(s)))
}

/// Writes element `i`; out-of-range writes are ignored.
pub fn set_index(e: &mut Engine, o: ObjId, i: usize, x: f64) {
    let Kind::Typed(el, b, off, len) = e.obj(o).kind else { return };
    if i >= len {
        return;
    }
    if let Kind::ArrayBuffer(bytes) = &mut e.obj_mut(b).kind {
        let at = off + i * el.size();
        if let Some(s) = bytes.get_mut(at..at + el.size()) {
            el.write(s, x);
        }
    }
}

fn alloc_typed(e: &mut Engine, el: Elem, len: usize, proto: Option<ObjId>) -> Result<ObjId, Value> {
    let bytes = len
        .checked_mul(el.size())
        .filter(|n| *n <= MAX_BYTES)
        .ok_or_else(|| e.range_error("Invalid typed array length"))?;
    let b = new_buffer(e, bytes)?;
    e.roots.push(Value::Obj(b));
    let proto = proto.or_else(|| e.intr.typed_protos.get(el.index()).copied());
    Ok(e.alloc(proto, Kind::Typed(el, b, 0, len), el.name()))
}

fn elem_of_ctor(e: &Engine) -> Elem {
    match e.data {
        Value::Num(n) => ALL.get(n as usize).map(|x| x.0).unwrap_or(Elem::Uint8),
        _ => Elem::Uint8,
    }
}

fn typed_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let el = elem_of_ctor(e);
    if e.new_target.is_nullish() {
        return e.throw_type(&alloc::format!("Constructor {} requires 'new'", el.name()));
    }
    let default = e.intr.typed_protos.get(el.index()).copied();
    let proto = e.proto_from_new_target(default)?;
    let a0 = arg(args, 0);
    match &a0 {
        Value::Obj(o) => {
            let o = *o;
            if let Kind::ArrayBuffer(_) = e.obj(o).kind {
                let blen = buffer_len(e, o);
                let off = e.to_integer(&arg(args, 1))?;
                if off < 0.0 || !(off as usize).is_multiple_of(el.size()) {
                    return Err(e.range_error(&alloc::format!(
                        "start offset of {} should be a multiple of {}",
                        el.name(),
                        el.size()
                    )));
                }
                let off = off as usize;
                let len = match arg(args, 2) {
                    Value::Undefined => {
                        if !blen.is_multiple_of(el.size()) || off > blen {
                            return Err(e.range_error("Invalid typed array length"));
                        }
                        (blen - off) / el.size()
                    }
                    v => {
                        let n = e.to_integer(&v)?;
                        if n < 0.0 || off + n as usize * el.size() > blen {
                            return Err(e.range_error("Invalid typed array length"));
                        }
                        n as usize
                    }
                };
                return Ok(Value::Obj(e.alloc(proto, Kind::Typed(el, o, off, len), el.name())));
            }
            // Another typed array, an iterable or an array-like.
            let items = values_of(e, &a0)?;
            let t = alloc_typed(e, el, items.len(), proto)?;
            for (i, v) in items.iter().enumerate() {
                let x = e.to_number(v)?;
                set_index(e, t, i, x);
            }
            Ok(Value::Obj(t))
        }
        Value::Undefined => Ok(Value::Obj(alloc_typed(e, el, 0, proto)?)),
        v => {
            let n = e.to_integer(v)?;
            if n < 0.0 {
                return Err(e.range_error("Invalid typed array length"));
            }
            Ok(Value::Obj(alloc_typed(e, el, n as usize, proto)?))
        }
    }
}

/// The values of a typed array, iterable or array-like.
fn values_of(e: &mut Engine, v: &Value) -> Result<Vec<Value>, Value> {
    if let Value::Obj(o) = v
        && let Kind::Typed(_, _, _, len) = e.obj(*o).kind
    {
        return Ok((0..len).map(|i| get_index(e, *o, i).unwrap_or(Value::Undefined)).collect());
    }
    let it = e.get(v, &PropKey::Sym(e.sym.iterator))?;
    if !it.is_nullish() {
        let iter = e.get_iterator(v)?;
        return e.iterate_to_vec(&iter);
    }
    super::list_from_array_like(e, v)
}

fn typed_from(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let mut items = values_of(e, &arg(args, 0))?;
    let f = arg(args, 1);
    if !f.is_nullish() {
        for (i, v) in items.iter_mut().enumerate() {
            *v = e.call(&f, &arg(args, 2), &[v.clone(), Value::Num(i as f64)])?;
        }
    }
    let n = Value::Num(items.len() as f64);
    let t = e.construct(this, &[n], this)?;
    for (i, v) in items.into_iter().enumerate() {
        e.set(&t, super::index_key(i), v, &t)?;
    }
    Ok(t)
}

fn typed_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let n = Value::Num(args.len() as f64);
    let t = e.construct(this, &[n], this)?;
    for (i, v) in args.iter().enumerate() {
        e.set(&t, super::index_key(i), v.clone(), &t)?;
    }
    Ok(t)
}

fn get_length(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, _, _, _, len) = this_typed(e, this)?;
    Ok(Value::Num(len as f64))
}

fn get_byte_length(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, el, _, _, len) = this_typed(e, this)?;
    Ok(Value::Num((len * el.size()) as f64))
}

fn get_byte_offset(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, _, _, off, _) = this_typed(e, this)?;
    Ok(Value::Num(off as f64))
}

fn get_buffer(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, _, b, _, _) = this_typed(e, this)?;
    Ok(Value::Obj(b))
}

fn get_tag(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && let Kind::Typed(el, ..) = e.obj(*o).kind
    {
        return Ok(Value::str(el.name()));
    }
    Ok(Value::Undefined)
}

fn set(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, _, _, _, len) = this_typed(e, this)?;
    let off = e.to_integer(&arg(args, 1))?;
    if off < 0.0 {
        return Err(e.range_error("offset is out of bounds"));
    }
    let off = off as usize;
    let items = values_of(e, &arg(args, 0))?;
    if off + items.len() > len {
        return Err(e.range_error("offset is out of bounds"));
    }
    for (i, v) in items.iter().enumerate() {
        let x = e.to_number(v)?;
        set_index(e, o, off + i, x);
    }
    Ok(Value::Undefined)
}

fn subarray(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, el, b, off, len) = this_typed(e, this)?;
    let a = rel_index(e, &arg(args, 0), len, 0)?;
    let z = rel_index(e, &arg(args, 1), len, len)?.max(a);
    let proto = e.obj(o).proto;
    Ok(Value::Obj(e.alloc(proto, Kind::Typed(el, b, off + a * el.size(), z - a), el.name())))
}

fn slice(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, el, _, _, len) = this_typed(e, this)?;
    let a = rel_index(e, &arg(args, 0), len, 0)?;
    let z = rel_index(e, &arg(args, 1), len, len)?.max(a);
    let proto = e.obj(o).proto;
    let t = alloc_typed(e, el, z - a, proto)?;
    for i in a..z {
        if let Some(Value::Num(x)) = get_index(e, o, i) {
            set_index(e, t, i - a, x);
        }
    }
    Ok(Value::Obj(t))
}

fn map(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, el, _, _, len) = this_typed(e, this)?;
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type("callback is not a function");
    }
    let proto = e.obj(o).proto;
    let t = alloc_typed(e, el, len, proto)?;
    e.roots.push(Value::Obj(t));
    for i in 0..len {
        let v = get_index(e, o, i).unwrap_or(Value::Undefined);
        let r = e.call(&f, &arg(args, 1), &[v, Value::Num(i as f64), this.clone()])?;
        let x = e.to_number(&r)?;
        set_index(e, t, i, x);
    }
    Ok(Value::Obj(t))
}

fn filter(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, el, _, _, len) = this_typed(e, this)?;
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type("callback is not a function");
    }
    let mut kept = Vec::new();
    for i in 0..len {
        let v = get_index(e, o, i).unwrap_or(Value::Undefined);
        if e.call(&f, &arg(args, 1), &[v.clone(), Value::Num(i as f64), this.clone()])?.truthy() {
            kept.push(v);
        }
    }
    let proto = e.obj(o).proto;
    let t = alloc_typed(e, el, kept.len(), proto)?;
    for (i, v) in kept.iter().enumerate() {
        if let Value::Num(x) = v {
            set_index(e, t, i, *x);
        }
    }
    Ok(Value::Obj(t))
}

fn sort(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, _, _, _, len) = this_typed(e, this)?;
    let cmp = arg(args, 0);
    let mut nums: Vec<f64> = (0..len)
        .map(|i| match get_index(e, o, i) {
            Some(Value::Num(x)) => x,
            _ => 0.0,
        })
        .collect();
    if cmp.is_nullish() {
        // Numeric order, NaN last, -0 before +0.
        nums.sort_by(|a, b| match (a.is_nan(), b.is_nan()) {
            (true, true) => core::cmp::Ordering::Equal,
            (true, false) => core::cmp::Ordering::Greater,
            (false, true) => core::cmp::Ordering::Less,
            _ => a
                .partial_cmp(b)
                .unwrap_or(core::cmp::Ordering::Equal)
                .then((b.is_sign_negative()).cmp(&a.is_sign_negative())),
        });
    } else {
        let vals: Vec<Value> = nums.iter().map(|x| Value::Num(*x)).collect();
        let sorted = super::array::sort_values(e, vals, &cmp)?;
        nums = sorted.iter().map(|v| if let Value::Num(x) = v { *x } else { 0.0 }).collect();
    }
    for (i, x) in nums.into_iter().enumerate() {
        set_index(e, o, i, x);
    }
    Ok(this.clone())
}
