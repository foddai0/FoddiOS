//! `Array` and `Array.prototype`.

use alloc::vec;
use alloc::vec::Vec;

use super::{arg, index_key};
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let op = e.intr.object_proto;
    let proto = e.alloc(op, Kind::Array(Vec::new()), "Array");
    e.intr.array_proto = Some(proto);
    let c = super::class(e, "Array", 1, array_ctor, proto);
    e.method(c, "isArray", 1, is_array);
    e.method(c, "of", 0, of);
    e.method(c, "from", 1, from);
    let sp = e.sym.species;
    e.getter(c, PropKey::Sym(sp), "[Symbol.species]", super::iter::return_this);
    let methods: &[(&str, u32, NativeFn)] = &[
        ("push", 1, push),
        ("pop", 0, pop),
        ("shift", 0, shift),
        ("unshift", 1, unshift),
        ("slice", 2, slice),
        ("splice", 2, splice),
        ("concat", 1, concat),
        ("join", 1, join),
        ("reverse", 0, reverse),
        ("indexOf", 1, index_of),
        ("lastIndexOf", 1, last_index_of),
        ("includes", 1, includes),
        ("find", 1, find),
        ("findIndex", 1, find_index),
        ("findLast", 1, find_last),
        ("findLastIndex", 1, find_last_index),
        ("filter", 1, filter),
        ("map", 1, map),
        ("forEach", 1, for_each),
        ("reduce", 1, reduce),
        ("reduceRight", 1, reduce_right),
        ("some", 1, some),
        ("every", 1, every),
        ("sort", 1, sort),
        ("fill", 1, fill),
        ("keys", 0, keys),
        ("entries", 0, entries),
        ("flat", 0, flat),
        ("flatMap", 1, flat_map),
        ("at", 1, at),
        ("copyWithin", 2, copy_within),
        ("toString", 0, to_string),
        ("toLocaleString", 0, to_string),
        ("toReversed", 0, to_reversed),
        ("toSorted", 1, to_sorted),
        ("toSpliced", 2, to_spliced),
        ("with", 2, with),
    ];
    for (n, l, f) in methods {
        e.method(proto, n, *l, *f);
    }
    let values = e.method(proto, "values", 0, values);
    e.intr.array_values = Some(values);
    let it = e.sym.iterator;
    e.put(proto, PropKey::Sym(it), Value::Obj(values), WC);
}

fn array_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let proto = e.proto_from_new_target(e.intr.array_proto)?;
    let items = if args.len() == 1 {
        match &args[0] {
            Value::Num(n) => {
                if *n < 0.0 || *n != foddi_math::trunc(*n) || *n >= 4294967296.0 {
                    return Err(e.range_error("Invalid array length"));
                }
                if *n > 100_000_000.0 {
                    return Err(e.range_error("Invalid array length"));
                }
                vec![Value::Undefined; *n as usize]
            }
            v => vec![v.clone()],
        }
    } else {
        args.to_vec()
    };
    let holes = if args.len() == 1 && matches!(args[0], Value::Num(_)) { items.len() } else { 0 };
    let a = e.alloc(proto, Kind::Array(items), "Array");
    mark_holes(&mut e.obj_mut(a).holes, 0, holes);
    Ok(Value::Obj(a))
}

fn is_array(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(e.is_array(&arg(args, 0))))
}

fn of(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Obj(e.new_array(args.to_vec())))
}

fn from(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let src = arg(args, 0);
    let f = arg(args, 1);
    let this_arg = arg(args, 2);
    if !f.is_nullish() && !e.is_callable(&f) {
        return e.throw_type("Array.from: when provided, the second argument must be a function");
    }
    let has_iter = !src.is_nullish() && !e.get(&src, &PropKey::Sym(e.sym.iterator))?.is_nullish();
    let items =
        if has_iter { e.iterate_to_vec(&src)? } else { super::list_from_array_like(e, &src)? };
    let out = e.new_array(Vec::new());
    e.roots.push(Value::Obj(out));
    for (i, v) in items.into_iter().enumerate() {
        let v = if f.is_nullish() { v } else { e.call(&f, &this_arg, &[v, Value::Num(i as f64)])? };
        if let Kind::Array(a) = &mut e.obj_mut(out).kind {
            a.push(v);
        }
    }
    Ok(Value::Obj(out))
}

/// `this` as an object and its length.
fn this_len(e: &mut Engine, this: &Value) -> Result<(ObjId, usize), Value> {
    let o = e.to_object(this)?;
    let n = match &e.obj(o).kind {
        Kind::Array(v) => v.len(),
        _ => {
            let l = e.get_str(&Value::Obj(o), "length")?;
            e.to_length(&l)?
        }
    };
    Ok((o, n))
}

fn get_i(e: &mut Engine, o: ObjId, i: usize) -> Res {
    if let Kind::Array(v) = &e.obj(o).kind
        && i < v.len()
    {
        return Ok(v[i].clone());
    }
    e.get(&Value::Obj(o), &index_key(i))
}

fn has_i(e: &mut Engine, o: ObjId, i: usize) -> Result<bool, Value> {
    if let Kind::Array(v) = &e.obj(o).kind {
        return Ok(i < v.len() && !e.obj(o).is_hole(i));
    }
    e.has_property(o, &index_key(i))
}

fn set_i(e: &mut Engine, o: ObjId, i: usize, v: Value) -> Result<(), Value> {
    e.put_value(&Value::Obj(o), index_key(i), v)
}

fn set_len(e: &mut Engine, o: ObjId, n: usize) -> Result<(), Value> {
    if let Kind::Array(_) = e.obj(o).kind {
        e.set_array_length(o, n)?;
        return Ok(());
    }
    e.put_value(&Value::Obj(o), PropKey::from("length"), Value::Num(n as f64))
}

/// Relative index argument (negative counts from the end), clamped.
fn rel(e: &mut Engine, v: &Value, len: usize, default: usize) -> Result<usize, Value> {
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    let n = e.to_integer(v)?;
    Ok(if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize })
}

fn push(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if let Value::Obj(o) = this {
        let ext = e.obj(*o).extensible;
        if let Kind::Array(v) = &mut e.obj_mut(*o).kind
            && ext
        {
            v.extend_from_slice(args);
            return Ok(Value::Num(v.len() as f64));
        }
    }
    let (o, mut n) = this_len(e, this)?;
    for a in args {
        set_i(e, o, n, a.clone())?;
        n += 1;
    }
    set_len(e, o, n)?;
    Ok(Value::Num(n as f64))
}

fn pop(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && let Kind::Array(v) = &mut e.obj_mut(*o).kind
    {
        return Ok(v.pop().unwrap_or(Value::Undefined));
    }
    let (o, n) = this_len(e, this)?;
    if n == 0 {
        set_len(e, o, 0)?;
        return Ok(Value::Undefined);
    }
    let v = get_i(e, o, n - 1)?;
    e.delete(o, &index_key(n - 1))?;
    set_len(e, o, n - 1)?;
    Ok(v)
}

fn shift(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && let Kind::Array(v) = &mut e.obj_mut(*o).kind
    {
        return Ok(if v.is_empty() { Value::Undefined } else { v.remove(0) });
    }
    let (o, n) = this_len(e, this)?;
    if n == 0 {
        set_len(e, o, 0)?;
        return Ok(Value::Undefined);
    }
    let first = get_i(e, o, 0)?;
    for i in 1..n {
        let v = get_i(e, o, i)?;
        set_i(e, o, i - 1, v)?;
    }
    e.delete(o, &index_key(n - 1))?;
    set_len(e, o, n - 1)?;
    Ok(first)
}

fn unshift(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && let Kind::Array(v) = &mut e.obj_mut(*o).kind
    {
        let mut nv = args.to_vec();
        nv.append(v);
        *v = nv;
        return Ok(Value::Num(v.len() as f64));
    }
    let (o, n) = this_len(e, this)?;
    let k = args.len();
    for i in (0..n).rev() {
        let v = get_i(e, o, i)?;
        set_i(e, o, i + k, v)?;
    }
    for (i, a) in args.iter().enumerate() {
        set_i(e, o, i, a.clone())?;
    }
    set_len(e, o, n + k)?;
    Ok(Value::Num((n + k) as f64))
}

fn slice(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let a = rel(e, &arg(args, 0), n, 0)?;
    let b = rel(e, &arg(args, 1), n, n)?;
    if let Kind::Array(v) = &e.obj(o).kind {
        let items = if a < b { v[a.min(v.len())..b.min(v.len())].to_vec() } else { Vec::new() };
        return Ok(Value::Obj(e.new_array(items)));
    }
    let mut out = Vec::new();
    for i in a..b.max(a) {
        let v = get_i(e, o, i)?;
        e.roots.push(v.clone());
        out.push(v);
    }
    Ok(Value::Obj(e.new_array(out)))
}

fn splice(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let start = rel(e, &arg(args, 0), n, 0)?;
    let del = if args.is_empty() {
        0
    } else if args.len() == 1 {
        n - start
    } else {
        let d = e.to_integer(&args[1])?;
        (d.max(0.0) as usize).min(n - start)
    };
    let items: Vec<Value> = args.iter().skip(2).cloned().collect();
    if let Kind::Array(v) = &mut e.obj_mut(o).kind {
        let removed: Vec<Value> = v.splice(start..start + del, items).collect();
        return Ok(Value::Obj(e.new_array(removed)));
    }
    let mut all = Vec::new();
    for i in 0..n {
        all.push(get_i(e, o, i)?);
    }
    let removed: Vec<Value> = all.splice(start..start + del, items).collect();
    for (i, v) in all.iter().enumerate() {
        set_i(e, o, i, v.clone())?;
    }
    for i in all.len()..n {
        e.delete(o, &index_key(i))?;
    }
    set_len(e, o, all.len())?;
    Ok(Value::Obj(e.new_array(removed)))
}

fn concat(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let first = Value::Obj(e.to_object(this)?);
    let mut out = Vec::new();
    let mut holes: Option<Vec<u64>> = None;
    for item in core::iter::once(&first).chain(args.iter()) {
        let spreadable = match item {
            Value::Obj(_) => {
                let s = e.get(item, &PropKey::Sym(e.sym.is_concat_spreadable))?;
                if matches!(s, Value::Undefined) { e.is_array(item) } else { s.truthy() }
            }
            _ => false,
        };
        if spreadable {
            let Value::Obj(o) = item else { continue };
            if let Kind::Array(v) = &e.obj(*o).kind {
                let base = out.len();
                out.extend_from_slice(v);
                for i in 0..v.len() {
                    if e.obj(*o).is_hole(i) {
                        mark_holes(&mut holes, base + i, base + i + 1);
                    }
                }
            } else {
                let (o, n) = this_len(e, item)?;
                for i in 0..n {
                    let v = get_i(e, o, i)?;
                    out.push(v);
                }
            }
        } else {
            out.push(item.clone());
        }
    }
    let a = e.new_array(out);
    e.obj_mut(a).holes = holes;
    Ok(Value::Obj(a))
}

pub fn join_with(e: &mut Engine, this: &Value, sep: &JsStr) -> Res {
    let (o, n) = this_len(e, this)?;
    // Cycles (an array containing itself) join as empty.
    if e.join_stack.contains(&o) {
        return Ok(Value::str(""));
    }
    e.join_stack.push(o);
    let r = join_items(e, o, n, sep);
    e.join_stack.pop();
    r
}

fn join_items(e: &mut Engine, o: ObjId, n: usize, sep: &JsStr) -> Res {
    let mut out: Vec<u16> = Vec::new();
    for i in 0..n {
        if i > 0 {
            out.extend_from_slice(sep.units());
        }
        let v = get_i(e, o, i)?;
        if !v.is_nullish() {
            let s = e.to_string(&v)?;
            out.extend_from_slice(s.units());
        }
        if out.len() > (1 << 29) {
            return Err(e.range_error("Invalid string length"));
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn join(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let sep = match arg(args, 0) {
        Value::Undefined => JsStr::from(","),
        v => e.to_string(&v)?,
    };
    join_with(e, this, &sep)
}

fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let j = e.get_str(this, "join")?;
    if e.is_callable(&j) {
        return e.call(&j, this, &[]);
    }
    super::object::to_string(e, this, &[])
}

fn reverse(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && let Kind::Array(v) = &mut e.obj_mut(*o).kind
    {
        v.reverse();
        return Ok(this.clone());
    }
    let (o, n) = this_len(e, this)?;
    for i in 0..n / 2 {
        let a = get_i(e, o, i)?;
        let b = get_i(e, o, n - 1 - i)?;
        set_i(e, o, i, b)?;
        set_i(e, o, n - 1 - i, a)?;
    }
    Ok(Value::Obj(o))
}

fn index_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let target = arg(args, 0);
    let start = rel(e, &arg(args, 1), n, 0)?;
    for i in start..n {
        if has_i(e, o, i)? {
            let v = get_i(e, o, i)?;
            if strict_equals(&v, &target) {
                return Ok(Value::Num(i as f64));
            }
        }
    }
    Ok(Value::Num(-1.0))
}

fn last_index_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    if n == 0 {
        return Ok(Value::Num(-1.0));
    }
    let target = arg(args, 0);
    let start = if args.len() > 1 {
        let k = e.to_integer(&args[1])?;
        if k < 0.0 { n as f64 + k } else { k.min(n as f64 - 1.0) }
    } else {
        n as f64 - 1.0
    };
    if start < 0.0 {
        return Ok(Value::Num(-1.0));
    }
    for i in (0..=start as usize).rev() {
        if has_i(e, o, i)? {
            let v = get_i(e, o, i)?;
            if strict_equals(&v, &target) {
                return Ok(Value::Num(i as f64));
            }
        }
    }
    Ok(Value::Num(-1.0))
}

fn includes(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let target = arg(args, 0);
    let start = rel(e, &arg(args, 1), n, 0)?;
    for i in start..n {
        let v = get_i(e, o, i)?;
        let same = match (&v, &target) {
            (Value::Num(a), Value::Num(b)) => a == b || (a.is_nan() && b.is_nan()),
            _ => strict_equals(&v, &target),
        };
        if same {
            return Ok(Value::Bool(true));
        }
    }
    Ok(Value::Bool(false))
}

fn callback(e: &mut Engine, args: &[Value]) -> Result<(Value, Value), Value> {
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type(&alloc::format!("{} is not a function", e.display(&f)));
    }
    Ok((f, arg(args, 1)))
}

/// Calls the callback for each index (in the given order) until it
/// returns Some.
fn each(
    e: &mut Engine,
    this: &Value,
    args: &[Value],
    rev: bool,
    skip_holes: bool,
    mut on: impl FnMut(&mut Engine, usize, Value, Value) -> Result<Option<Value>, Value>,
) -> Result<Option<Value>, Value> {
    let (o, n) = this_len(e, this)?;
    let (f, t) = callback(e, args)?;
    let ov = Value::Obj(o);
    for k in 0..n {
        let i = if rev { n - 1 - k } else { k };
        if skip_holes && !has_i(e, o, i)? {
            continue;
        }
        let v = get_i(e, o, i)?;
        let r = e.call(&f, &t, &[v.clone(), Value::Num(i as f64), ov.clone()])?;
        if let Some(x) = on(e, i, v, r)? {
            return Ok(Some(x));
        }
    }
    Ok(None)
}

fn find(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(each(e, this, args, false, false, |_, _, v, r| Ok(r.truthy().then_some(v)))?
        .unwrap_or(Value::Undefined))
}

fn find_index(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(each(e, this, args, false, false, |_, i, _, r| {
        Ok(r.truthy().then_some(Value::Num(i as f64)))
    })?
    .unwrap_or(Value::Num(-1.0)))
}

fn find_last(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(each(e, this, args, true, false, |_, _, v, r| Ok(r.truthy().then_some(v)))?
        .unwrap_or(Value::Undefined))
}

fn find_last_index(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(each(e, this, args, true, false, |_, i, _, r| {
        Ok(r.truthy().then_some(Value::Num(i as f64)))
    })?
    .unwrap_or(Value::Num(-1.0)))
}

fn some(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(
        each(e, this, args, false, true, |_, _, _, r| Ok(r.truthy().then_some(Value::Bool(true))))?
            .is_some(),
    ))
}

fn every(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(
        each(e, this, args, false, true, |_, _, _, r| {
            Ok((!r.truthy()).then_some(Value::Bool(false)))
        })?
        .is_none(),
    ))
}

fn for_each(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    each(e, this, args, false, true, |_, _, _, _| Ok(None))?;
    Ok(Value::Undefined)
}

fn filter(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let out = e.new_array(Vec::new());
    e.roots.push(Value::Obj(out));
    each(e, this, args, false, true, |e, _, v, r| {
        if r.truthy()
            && let Kind::Array(a) = &mut e.obj_mut(out).kind
        {
            a.push(v);
        }
        Ok(None)
    })?;
    Ok(Value::Obj(out))
}

fn map(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (_, n) = this_len(e, this)?;
    let out = e.new_array(vec![Value::Undefined; n]);
    // Holes of the source stay holes.
    mark_holes(&mut e.obj_mut(out).holes, 0, n);
    e.roots.push(Value::Obj(out));
    each(e, this, args, false, true, |e, i, _, r| {
        if let Kind::Array(a) = &mut e.obj_mut(out).kind
            && i < a.len()
        {
            a[i] = r;
        }
        Ok(None)
    })?;
    Ok(Value::Obj(out))
}

fn reduce_impl(e: &mut Engine, this: &Value, args: &[Value], rev: bool) -> Res {
    let (o, n) = this_len(e, this)?;
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type(&alloc::format!("{} is not a function", e.display(&f)));
    }
    let order: Vec<usize> = if rev { (0..n).rev().collect() } else { (0..n).collect() };
    let mut it = order.into_iter();
    let mut acc = if args.len() > 1 {
        args[1].clone()
    } else {
        loop {
            match it.next() {
                Some(i) if has_i(e, o, i)? => break get_i(e, o, i)?,
                Some(_) => continue,
                None => return e.throw_type("Reduce of empty array with no initial value"),
            }
        }
    };
    let mark = e.roots.len();
    for i in it {
        if !has_i(e, o, i)? {
            continue;
        }
        let v = get_i(e, o, i)?;
        e.roots.truncate(mark);
        e.roots.push(acc.clone());
        acc = e.call(&f, &Value::Undefined, &[acc, v, Value::Num(i as f64), Value::Obj(o)])?;
    }
    Ok(acc)
}

fn reduce(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    reduce_impl(e, this, args, false)
}

fn reduce_right(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    reduce_impl(e, this, args, true)
}

/// A stable merge sort that may call back into JavaScript.
pub fn sort_values(e: &mut Engine, v: Vec<Value>, cmp: &Value) -> Result<Vec<Value>, Value> {
    let mark = e.roots.len();
    e.roots.extend(v.iter().cloned());
    let (mut defined, undef): (Vec<Value>, Vec<Value>) =
        v.into_iter().partition(|x| !matches!(x, Value::Undefined));
    let n = defined.len();
    let mut buf = defined.clone();
    let mut width = 1;
    // Without a comparator, compare string forms (computed once).
    let keys: Option<Vec<JsStr>> = if cmp.is_nullish() {
        let mut k = Vec::with_capacity(n);
        for x in &defined {
            k.push(e.to_string(x)?);
        }
        Some(k)
    } else {
        None
    };
    let mut idx: Vec<usize> = (0..n).collect();
    let mut ibuf = idx.clone();
    while width < n {
        let mut i = 0;
        while i < n {
            let mid = (i + width).min(n);
            let end = (i + 2 * width).min(n);
            let (mut a, mut b, mut k) = (i, mid, i);
            while a < mid && b < end {
                let le = match &keys {
                    Some(ks) => ks[idx[a]].units() <= ks[idx[b]].units(),
                    None => {
                        let r = e.call(
                            cmp,
                            &Value::Undefined,
                            &[defined[idx[a]].clone(), defined[idx[b]].clone()],
                        )?;
                        let r = e.to_number(&r)?;
                        r <= 0.0 || r.is_nan()
                    }
                };
                if le {
                    ibuf[k] = idx[a];
                    a += 1;
                } else {
                    ibuf[k] = idx[b];
                    b += 1;
                }
                k += 1;
            }
            while a < mid {
                ibuf[k] = idx[a];
                a += 1;
                k += 1;
            }
            while b < end {
                ibuf[k] = idx[b];
                b += 1;
                k += 1;
            }
            i += 2 * width;
        }
        core::mem::swap(&mut idx, &mut ibuf);
        width *= 2;
    }
    for (k, &i) in idx.iter().enumerate() {
        buf[k] = defined[i].clone();
    }
    defined = buf;
    defined.extend(undef);
    e.roots.truncate(mark);
    Ok(defined)
}

fn sort(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let cmp = arg(args, 0);
    if !cmp.is_nullish() && !e.is_callable(&cmp) {
        return e.throw_type("The comparison function must be either a function or undefined");
    }
    let (o, n) = this_len(e, this)?;
    let mut items = Vec::with_capacity(n);
    for i in 0..n {
        items.push(get_i(e, o, i)?);
    }
    let sorted = sort_values(e, items, &cmp)?;
    if let Kind::Array(v) = &mut e.obj_mut(o).kind {
        *v = sorted;
        return Ok(Value::Obj(o));
    }
    for (i, v) in sorted.into_iter().enumerate() {
        set_i(e, o, i, v)?;
    }
    Ok(Value::Obj(o))
}

fn to_sorted(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let copy = slice(e, this, &[])?;
    e.roots.push(copy.clone());
    sort(e, &copy, args)
}

fn to_reversed(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let copy = slice(e, this, &[])?;
    reverse(e, &copy, &[])
}

fn to_spliced(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let copy = slice(e, this, &[])?;
    e.roots.push(copy.clone());
    splice(e, &copy, args)?;
    Ok(copy)
}

fn with(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (_, n) = this_len(e, this)?;
    let k = e.to_integer(&arg(args, 0))?;
    let i = if k < 0.0 { n as f64 + k } else { k };
    if i < 0.0 || i >= n as f64 {
        return Err(e.range_error("Invalid index"));
    }
    let copy = slice(e, this, &[])?;
    if let Value::Obj(o) = &copy
        && let Kind::Array(v) = &mut e.obj_mut(*o).kind
    {
        v[i as usize] = arg(args, 1);
    }
    Ok(copy)
}

fn fill(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let v = arg(args, 0);
    let a = rel(e, &arg(args, 1), n, 0)?;
    let b = rel(e, &arg(args, 2), n, n)?;
    for i in a..b.max(a) {
        set_i(e, o, i, v.clone())?;
    }
    Ok(Value::Obj(o))
}

fn copy_within(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let t = rel(e, &arg(args, 0), n, 0)?;
    let a = rel(e, &arg(args, 1), n, 0)?;
    let b = rel(e, &arg(args, 2), n, n)?;
    let mut items = Vec::new();
    for i in a..b.max(a) {
        items.push(get_i(e, o, i)?);
    }
    for (k, v) in items.into_iter().enumerate() {
        if t + k >= n {
            break;
        }
        set_i(e, o, t + k, v)?;
    }
    Ok(Value::Obj(o))
}

fn iter_of(e: &mut Engine, this: &Value, kind: IterKind) -> Res {
    let o = e.to_object(this)?;
    Ok(super::iter::make_iter(e, IterState::Array(o, 0, kind)))
}

fn values(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter_of(e, this, IterKind::Values)
}

fn keys(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter_of(e, this, IterKind::Keys)
}

fn entries(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter_of(e, this, IterKind::Entries)
}

fn flatten_into(
    e: &mut Engine,
    out: &mut Vec<Value>,
    src: &Value,
    depth: f64,
) -> Result<(), Value> {
    let (o, n) = this_len(e, src)?;
    for i in 0..n {
        if !has_i(e, o, i)? {
            continue;
        }
        let v = get_i(e, o, i)?;
        if depth >= 1.0 && e.is_array(&v) {
            flatten_into(e, out, &v, depth - 1.0)?;
        } else {
            e.roots.push(v.clone());
            out.push(v);
        }
    }
    Ok(())
}

fn flat(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let depth = match arg(args, 0) {
        Value::Undefined => 1.0,
        v => e.to_integer(&v)?,
    };
    let mut out = Vec::new();
    flatten_into(e, &mut out, this, depth)?;
    Ok(Value::Obj(e.new_array(out)))
}

fn flat_map(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let mapped = map(e, this, args)?;
    e.roots.push(mapped.clone());
    let mut out = Vec::new();
    flatten_into(e, &mut out, &mapped, 1.0)?;
    Ok(Value::Obj(e.new_array(out)))
}

fn at(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, n) = this_len(e, this)?;
    let k = e.to_integer(&arg(args, 0))?;
    let i = if k < 0.0 { n as f64 + k } else { k };
    if i < 0.0 || i >= n as f64 {
        return Ok(Value::Undefined);
    }
    get_i(e, o, i as usize)
}
