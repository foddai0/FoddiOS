//! Iterator prototypes and the iterators of arrays, strings, maps, sets
//! and `for ... in`.

use alloc::vec::Vec;

use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let ip = super::new_proto(e, Kind::Ordinary, "Iterator");
    e.intr.iterator_proto = Some(ip);
    let it = e.sym.iterator;
    e.method_sym(ip, it, "[Symbol.iterator]", 0, return_this);
    let aip = e.alloc(Some(ip), Kind::Ordinary, "Array Iterator");
    e.intr.array_iter_proto = Some(aip);
    e.method(aip, "next", 0, array_iter_next);
    let tag = e.sym.to_string_tag;
    e.put(aip, PropKey::Sym(tag), Value::str("Array Iterator"), CONFIGURABLE);
    // The async iterator prototype: [Symbol.asyncIterator]() { return this }.
    let aitp = super::new_proto(e, Kind::Ordinary, "AsyncIterator");
    let ai = e.sym.async_iterator;
    e.method_sym(aitp, ai, "[Symbol.asyncIterator]", 0, return_this);
    e.intr.async_iter_proto = Some(aitp);
}

pub fn return_this(_: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(this.clone())
}

pub fn make_iter(e: &mut Engine, state: IterState) -> Value {
    let p = e.intr.array_iter_proto;
    Value::Obj(e.alloc(p, Kind::Iter(state), "Array Iterator"))
}

pub fn result(e: &mut Engine, value: Value, done: bool) -> Value {
    let o = e.new_object();
    e.put(o, "value", value, WEC);
    e.put(o, "done", Value::Bool(done), WEC);
    Value::Obj(o)
}

/// The next value of a built-in iterator, without the result object.
fn next_value(e: &mut Engine, o: ObjId) -> Result<Option<Value>, Value> {
    let state = match &mut e.obj_mut(o).kind {
        Kind::Iter(s) => core::mem::replace(s, IterState::Done),
        _ => return e.throw_type("next method called on incompatible receiver"),
    };
    let (out, next) = match state {
        IterState::Done => (None, IterState::Done),
        IterState::Array(a, i, kind) => {
            let len = array_like_len(e, a)?;
            if i >= len {
                (None, IterState::Done)
            } else {
                let v = match kind {
                    IterKind::Keys => Value::Num(i as f64),
                    IterKind::Values => element(e, a, i)?,
                    IterKind::Entries => {
                        let v = element(e, a, i)?;
                        Value::Obj(e.new_array(alloc::vec![Value::Num(i as f64), v]))
                    }
                };
                (Some(v), IterState::Array(a, i + 1, kind))
            }
        }
        IterState::Str(s, i) => {
            if i >= s.len() {
                (None, IterState::Done)
            } else {
                let u = s.units();
                let n = if (0xd800..0xdc00).contains(&u[i])
                    && i + 1 < u.len()
                    && (0xdc00..0xe000).contains(&u[i + 1])
                {
                    2
                } else {
                    1
                };
                (Some(Value::Str(s.slice(i, i + n))), IterState::Str(s.clone(), i + n))
            }
        }
        IterState::Map(m, mut i, kind) | IterState::Set(m, mut i, kind) => {
            let is_map = matches!(e.obj(m).kind, Kind::Map(_));
            let entry = loop {
                let map = match &e.obj(m).kind {
                    Kind::Map(x) | Kind::Set(x) => x,
                    _ => break None,
                };
                if i >= map.entries.len() {
                    break None;
                }
                i += 1;
                if let Some(en) = &map.entries[i - 1] {
                    break Some(en.clone());
                }
            };
            match entry {
                None => (None, IterState::Done),
                Some((k, v)) => {
                    let out = match (kind, is_map) {
                        (IterKind::Keys, _) | (IterKind::Values, false) => k,
                        (IterKind::Values, true) => v,
                        (IterKind::Entries, true) => Value::Obj(e.new_array(alloc::vec![k, v])),
                        (IterKind::Entries, false) => {
                            Value::Obj(e.new_array(alloc::vec![k.clone(), k]))
                        }
                    };
                    let st = if is_map {
                        IterState::Map(m, i, kind)
                    } else {
                        IterState::Set(m, i, kind)
                    };
                    (Some(out), st)
                }
            }
        }
        IterState::ForIn(keys, mut i, obj) => {
            let mut found = None;
            while i < keys.len() {
                let k = keys[i].clone();
                i += 1;
                // Skip keys deleted during the loop.
                if e.has_property(obj, &PropKey::Str(k.clone()))? {
                    found = Some(Value::Str(k));
                    break;
                }
            }
            match found {
                Some(v) => (Some(v), IterState::ForIn(keys, i, obj)),
                None => (None, IterState::Done),
            }
        }
    };
    if let Kind::Iter(s) = &mut e.obj_mut(o).kind {
        *s = next;
    }
    Ok(out)
}

fn array_like_len(e: &mut Engine, a: ObjId) -> Result<usize, Value> {
    match &e.obj(a).kind {
        Kind::Array(v) => Ok(v.len()),
        Kind::Typed(_, _, _, n) => Ok(*n),
        _ => {
            let l = e.get_str(&Value::Obj(a), "length")?;
            e.to_length(&l)
        }
    }
}

fn element(e: &mut Engine, a: ObjId, i: usize) -> Res {
    if let Kind::Array(v) = &e.obj(a).kind
        && i < v.len()
    {
        return Ok(v[i].clone());
    }
    e.get(&Value::Obj(a), &super::index_key(i))
}

pub fn array_iter_next(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let Value::Obj(o) = this else {
        return e.throw_type("next method called on incompatible receiver");
    };
    let v = next_value(e, *o)?;
    Ok(match v {
        Some(v) => result(e, v, false),
        None => result(e, Value::Undefined, true),
    })
}

/// Steps a built-in iterator directly when its `next` is the original.
pub fn fast_step(e: &mut Engine, o: ObjId) -> Option<Result<Option<Value>, Value>> {
    let obj = e.obj(o);
    if !matches!(obj.kind, Kind::Iter(_))
        || obj.proto != e.intr.array_iter_proto
        || obj.props.get(&PropKey::from("next")).is_some()
    {
        return None;
    }
    let ip = e.intr.array_iter_proto?;
    let original = matches!(e.obj(ip).props.get(&PropKey::from("next")), Some(p) if matches!(&p.value, Value::Obj(f) if matches!(&e.obj(*f).kind, Kind::Native { f, .. } if core::ptr::eq(*f as *const (), array_iter_next as *const ()))));
    if !original {
        return None;
    }
    Some(next_value(e, o))
}

pub fn for_in_iterator(e: &mut Engine, v: &Value) -> Res {
    let mut keys: Vec<JsStr> = Vec::new();
    let obj = match v {
        Value::Undefined | Value::Null => {
            return Ok(make_iter(e, IterState::Done));
        }
        _ => e.to_object(v)?,
    };
    let mut o = Some(obj);
    let mut seen: Vec<JsStr> = Vec::new();
    let mut guard = 0;
    while let Some(cur) = o {
        guard += 1;
        if guard > 1000 {
            break;
        }
        for k in e.own_keys(cur)? {
            if let PropKey::Str(s) = &k {
                if seen.contains(s) {
                    continue;
                }
                seen.push(s.clone());
                let enumerable = match e.own_prop(cur, &k) {
                    Some(p) => p.enumerable(),
                    None => true,
                };
                if enumerable {
                    keys.push(s.clone());
                }
            }
        }
        o = e.get_prototype_of(cur)?;
    }
    Ok(make_iter(e, IterState::ForIn(keys, 0, obj)))
}
