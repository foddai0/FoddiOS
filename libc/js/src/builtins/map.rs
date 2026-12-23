//! `Map`, `Set`, `WeakMap`, `WeakSet` and `WeakRef` (the weak ones hold
//! their keys strongly: simpler, and only costs memory).

use super::arg;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let it = e.sym.iterator;
    let tag = e.sym.to_string_tag;
    for (name, is_map, weak) in [
        ("Map", true, false),
        ("Set", false, false),
        ("WeakMap", true, true),
        ("WeakSet", false, true),
    ] {
        let kind = if is_map {
            Kind::Map(OrderedMap::default())
        } else {
            Kind::Set(OrderedMap::default())
        };
        let proto = super::new_proto(e, Kind::Ordinary, "Object");
        let _ = kind;
        let ctor = if is_map { map_ctor as NativeFn } else { set_ctor };
        let c = super::class(e, name, 0, ctor, proto);
        if let Kind::Native { data, .. } = &mut e.obj_mut(c).kind {
            *data = Value::Bool(weak);
        }
        e.put(proto, PropKey::Sym(tag), Value::str(name), CONFIGURABLE);
        if is_map {
            e.method(proto, "get", 1, get);
            e.method(proto, "set", 2, set);
        } else {
            e.method(proto, "add", 1, add);
        }
        e.method(proto, "has", 1, has);
        e.method(proto, "delete", 1, delete);
        if !weak {
            e.method(proto, "clear", 0, clear);
            e.method(proto, "forEach", 1, for_each);
            e.getter(proto, "size", "size", size);
            e.method(proto, "keys", 0, keys);
            let values = e.method(proto, "values", 0, values);
            let entries = e.method(proto, "entries", 0, entries);
            e.put(proto, PropKey::Sym(it), Value::Obj(if is_map { entries } else { values }), WC);
            if is_map {
                e.intr.map_proto = Some(proto);
                e.method(c, "groupBy", 2, group_by);
            } else {
                e.intr.set_proto = Some(proto);
            }
        }
    }
    let wr = super::new_proto(e, Kind::Ordinary, "WeakRef");
    super::class(e, "WeakRef", 1, weak_ref_ctor, wr);
    e.method(wr, "deref", 0, deref);
    let fr = super::new_proto(e, Kind::Ordinary, "FinalizationRegistry");
    super::class(e, "FinalizationRegistry", 1, finalization_ctor, fr);
    e.method(fr, "register", 2, |_, _, _| Ok(Value::Undefined));
    e.method(fr, "unregister", 1, |_, _, _| Ok(Value::Bool(false)));
}

fn make(e: &mut Engine, is_map: bool, args: &[Value]) -> Res {
    if e.new_target.is_nullish() {
        return e.throw_type(if is_map {
            "Constructor Map requires 'new'"
        } else {
            "Constructor Set requires 'new'"
        });
    }
    let weak = matches!(e.data, Value::Bool(true));
    let _ = weak;
    let default = if is_map { e.intr.map_proto } else { e.intr.set_proto };
    let proto = e.proto_from_new_target(default)?;
    let kind =
        if is_map { Kind::Map(OrderedMap::default()) } else { Kind::Set(OrderedMap::default()) };
    let o = e.alloc(proto, kind, if is_map { "Map" } else { "Set" });
    e.roots.push(Value::Obj(o));
    let init = arg(args, 0);
    if !init.is_nullish() {
        let items = e.iterate_to_vec(&init)?;
        let adder = e.get_str(&Value::Obj(o), if is_map { "set" } else { "add" })?;
        for it in items {
            if is_map {
                if !matches!(it, Value::Obj(_)) {
                    return e.throw_type("Iterator value is not an entry object");
                }
                let k = e.get(&it, &super::index_key(0))?;
                let v = e.get(&it, &super::index_key(1))?;
                e.call(&adder, &Value::Obj(o), &[k, v])?;
            } else {
                e.call(&adder, &Value::Obj(o), &[it])?;
            }
        }
    }
    Ok(Value::Obj(o))
}

fn map_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    make(e, true, args)
}

fn set_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    make(e, false, args)
}

fn with_map<T>(
    e: &mut Engine,
    this: &Value,
    f: impl FnOnce(&mut OrderedMap) -> T,
) -> Result<T, Value> {
    if let Value::Obj(o) = this
        && let Kind::Map(m) | Kind::Set(m) = &mut e.obj_mut(*o).kind
    {
        return Ok(f(m));
    }
    e.throw_type("Method called on incompatible receiver")
}

fn get(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let k = arg(args, 0);
    with_map(e, this, |m| m.get(&k).cloned().unwrap_or(Value::Undefined))
}

fn set(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (k, v) = (arg(args, 0), arg(args, 1));
    with_map(e, this, |m| m.set(k, v))?;
    Ok(this.clone())
}

fn add(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let k = arg(args, 0);
    with_map(e, this, |m| m.set(k, Value::Undefined))?;
    Ok(this.clone())
}

fn has(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let k = arg(args, 0);
    Ok(Value::Bool(with_map(e, this, |m| m.has(&k))?))
}

fn delete(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let k = arg(args, 0);
    Ok(Value::Bool(with_map(e, this, |m| m.delete(&k))?))
}

fn clear(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    with_map(e, this, |m| m.clear())?;
    Ok(Value::Undefined)
}

fn size(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Num(with_map(e, this, |m| m.live)? as f64))
}

fn for_each(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type("forEach callback is not a function");
    }
    let t = arg(args, 1);
    let is_map = matches!(this, Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Map(_)));
    let mut i = 0;
    loop {
        let entry = with_map(e, this, |m| {
            while i < m.entries.len() {
                i += 1;
                if let Some(en) = &m.entries[i - 1] {
                    return Some(en.clone());
                }
            }
            None
        })?;
        let Some((k, v)) = entry else { break };
        let v = if is_map { v } else { k.clone() };
        e.call(&f, &t, &[v, k, this.clone()])?;
    }
    Ok(Value::Undefined)
}

fn iter(e: &mut Engine, this: &Value, kind: IterKind) -> Res {
    let Value::Obj(o) = this else { return e.throw_type("Method called on incompatible receiver") };
    let st = match e.obj(*o).kind {
        Kind::Map(_) => IterState::Map(*o, 0, kind),
        Kind::Set(_) => IterState::Set(*o, 0, kind),
        _ => return e.throw_type("Method called on incompatible receiver"),
    };
    Ok(super::iter::make_iter(e, st))
}

fn keys(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter(e, this, IterKind::Keys)
}

fn values(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter(e, this, IterKind::Values)
}

fn entries(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    iter(e, this, IterKind::Entries)
}

fn group_by(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let items = e.iterate_to_vec(&arg(args, 0))?;
    let f = arg(args, 1);
    let p = e.intr.map_proto;
    let m = e.alloc(p, Kind::Map(OrderedMap::default()), "Map");
    e.roots.push(Value::Obj(m));
    for (i, it) in items.into_iter().enumerate() {
        let k = e.call(&f, &Value::Undefined, &[it.clone(), Value::Num(i as f64)])?;
        let existing = with_map(e, &Value::Obj(m), |mm| mm.get(&k).cloned())?;
        let arr = match existing {
            Some(a) => a,
            None => {
                let a = Value::Obj(e.new_array(alloc::vec::Vec::new()));
                let kk = k.clone();
                let aa = a.clone();
                with_map(e, &Value::Obj(m), |mm| mm.set(kk, aa))?;
                a
            }
        };
        if let Value::Obj(a) = arr
            && let Kind::Array(v) = &mut e.obj_mut(a).kind
        {
            v.push(it);
        }
    }
    Ok(Value::Obj(m))
}

fn weak_ref_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let t = arg(args, 0);
    if !matches!(t, Value::Obj(_)) {
        return e.throw_type("WeakRef: target must be an object");
    }
    let proto = e.proto_from_new_target(e.intr.object_proto)?;
    let o = e.alloc(proto, Kind::Ordinary, "WeakRef");
    let s = e.new_symbol(None, true);
    e.put(o, PropKey::Sym(s), t, 0);
    Ok(Value::Obj(o))
}

fn deref(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let Value::Obj(o) = this else { return Ok(Value::Undefined) };
    Ok(e.obj(*o)
        .props
        .iter()
        .find(|(k, _)| matches!(k, PropKey::Sym(_)))
        .map(|(_, p)| p.value.clone())
        .unwrap_or(Value::Undefined))
}

fn finalization_ctor(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    let proto = e.proto_from_new_target(e.intr.object_proto)?;
    Ok(Value::Obj(e.alloc(proto, Kind::Ordinary, "FinalizationRegistry")))
}
