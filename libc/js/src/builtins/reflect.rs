//! `Reflect` (ECMA-262 28.1).

use super::{arg, list_from_array_like};
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let r = e.new_object();
    let g = e.global;
    e.put(g, "Reflect", Value::Obj(r), WC);
    let tag = e.sym.to_string_tag;
    e.put(r, PropKey::Sym(tag), Value::str("Reflect"), CONFIGURABLE);
    let fns: [(&str, u32, NativeFn); 13] = [
        ("apply", 3, apply),
        ("construct", 2, construct),
        ("defineProperty", 3, define_property),
        ("deleteProperty", 2, delete_property),
        ("get", 2, get),
        ("getOwnPropertyDescriptor", 2, get_own_property_descriptor),
        ("getPrototypeOf", 1, get_prototype_of),
        ("has", 2, has),
        ("isExtensible", 1, is_extensible),
        ("ownKeys", 1, own_keys),
        ("preventExtensions", 1, prevent_extensions),
        ("set", 3, set),
        ("setPrototypeOf", 2, set_prototype_of),
    ];
    for (name, len, f) in fns {
        e.method(r, name, len, f);
    }
}

fn target(e: &mut Engine, args: &[Value], what: &str) -> Result<ObjId, Value> {
    match arg(args, 0) {
        Value::Obj(o) => Ok(o),
        _ => e.throw_type(&alloc::format!("Reflect.{what} called on non-object")),
    }
}

fn apply(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type("Reflect.apply target is not a function");
    }
    let list = list_from_array_like(e, &arg(args, 2))?;
    e.call(&f, &arg(args, 1), &list)
}

fn construct(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    if !e.is_constructor(&f) {
        return e.throw_type("Reflect.construct target is not a constructor");
    }
    let nt = if args.len() > 2 { arg(args, 2) } else { f.clone() };
    if !e.is_constructor(&nt) {
        return e.throw_type("Reflect.construct newTarget is not a constructor");
    }
    let list = list_from_array_like(e, &arg(args, 1))?;
    e.construct(&f, &list, &nt)
}

fn define_property(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "defineProperty")?;
    let key = e.to_key(&arg(args, 1))?;
    let desc = arg(args, 2);
    if !matches!(desc, Value::Obj(_)) {
        return e.throw_type("Property description must be an object");
    }
    if let Kind::Proxy(t, h) = e.obj(o).kind {
        return Ok(Value::Bool(super::proxy::define_property(e, t, h, &key, &desc)?));
    }
    let existing = e.own_prop(o, &key);
    let p = super::object::to_descriptor(e, &desc, existing)?;
    Ok(Value::Bool(e.define_prop(o, key, p)?))
}

fn delete_property(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "deleteProperty")?;
    let key = e.to_key(&arg(args, 1))?;
    Ok(Value::Bool(e.delete(o, &key)?))
}

fn get(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "get")?;
    let key = e.to_key(&arg(args, 1))?;
    let receiver = if args.len() > 2 { arg(args, 2) } else { Value::Obj(o) };
    e.get_from(o, &key, &receiver)
}

fn get_own_property_descriptor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "getOwnPropertyDescriptor")?;
    let key = e.to_key(&arg(args, 1))?;
    super::object::own_descriptor(e, o, &key)
}

fn get_prototype_of(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "getPrototypeOf")?;
    Ok(e.get_prototype_of(o)?.map(Value::Obj).unwrap_or(Value::Null))
}

fn has(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "has")?;
    let key = e.to_key(&arg(args, 1))?;
    Ok(Value::Bool(e.has_property(o, &key)?))
}

fn is_extensible(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "isExtensible")?;
    let o = match e.obj(o).kind {
        Kind::Proxy(t, _) => t,
        _ => o,
    };
    Ok(Value::Bool(e.obj(o).extensible))
}

fn own_keys(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "ownKeys")?;
    let keys = e.own_keys(o)?;
    let items = keys
        .into_iter()
        .map(|k| match k {
            PropKey::Str(s) => Value::Str(s),
            PropKey::Sym(s) => Value::Sym(s),
        })
        .collect();
    Ok(Value::Obj(e.new_array(items)))
}

fn prevent_extensions(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "preventExtensions")?;
    let o = match e.obj(o).kind {
        Kind::Proxy(t, _) => t,
        _ => o,
    };
    e.obj_mut(o).extensible = false;
    Ok(Value::Bool(true))
}

fn set(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "set")?;
    let key = e.to_key(&arg(args, 1))?;
    let receiver = if args.len() > 3 { arg(args, 3) } else { Value::Obj(o) };
    Ok(Value::Bool(e.set(&Value::Obj(o), key, arg(args, 2), &receiver)?))
}

fn set_prototype_of(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let o = target(e, args, "setPrototypeOf")?;
    let p = match arg(args, 1) {
        Value::Obj(p) => Some(p),
        Value::Null => None,
        _ => return e.throw_type("Object prototype may only be an Object or null"),
    };
    Ok(Value::Bool(super::object::set_proto_checked(e, o, p)?))
}
