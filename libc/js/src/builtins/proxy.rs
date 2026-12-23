//! `Proxy` (ECMA-262 10.5 and 28.2): the internal methods of a proxy call
//! the handler's traps, or fall through to the target.
//!
//! The invariant checks of 10.5 are partly implemented: results of the
//! traps are type-checked, but not compared against non-configurable
//! properties of the target.

use alloc::vec::Vec;

use super::{arg, list_from_array_like};
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let c = e.native_with("Proxy", 2, proxy_ctor, Value::Undefined, true);
    let g = e.global;
    e.put(g, "Proxy", Value::Obj(c), WC);
    e.method(c, "revocable", 2, revocable);
}

fn make(e: &mut Engine, args: &[Value]) -> Result<ObjId, Value> {
    let (Value::Obj(t), Value::Obj(h)) = (arg(args, 0), arg(args, 1)) else {
        return e.throw_type("Cannot create proxy with a non-object as target or handler");
    };
    Ok(e.alloc(None, Kind::Proxy(t, h), "Proxy"))
}

fn proxy_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if e.new_target.is_nullish() {
        return e.throw_type("Constructor Proxy requires 'new'");
    }
    Ok(Value::Obj(make(e, args)?))
}

fn revocable(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let p = make(e, args)?;
    e.roots.push(Value::Obj(p));
    let revoke = e.native_with("", 0, revoke, Value::Obj(p), false);
    let o = e.new_object();
    e.put(o, "proxy", Value::Obj(p), WEC);
    e.put(o, "revoke", Value::Obj(revoke), WEC);
    Ok(Value::Obj(o))
}

fn revoke(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    if let Value::Obj(p) = e.data.clone()
        && let Kind::Proxy(t, _) = e.obj(p).kind
    {
        let dead = e.alloc(None, Kind::Ordinary, "RevokedHandler");
        e.obj_mut(p).kind = Kind::Proxy(t, dead);
    }
    Ok(Value::Undefined)
}

fn key_value(k: &PropKey) -> Value {
    match k {
        PropKey::Str(s) => Value::Str(s.clone()),
        PropKey::Sym(s) => Value::Sym(*s),
    }
}

/// The handler's trap `name`, or None to use the target.
fn trap(e: &mut Engine, h: ObjId, name: &str) -> Result<Option<Value>, Value> {
    if e.obj(h).class_name == "RevokedHandler" {
        return e.throw_type(&alloc::format!(
            "Cannot perform '{name}' on a proxy that has been revoked"
        ));
    }
    let f = e.get_str(&Value::Obj(h), name)?;
    if f.is_nullish() {
        return Ok(None);
    }
    if !e.is_callable(&f) {
        return e.throw_type(&alloc::format!("proxy trap '{name}' is not a function"));
    }
    Ok(Some(f))
}

pub fn get(e: &mut Engine, t: ObjId, h: ObjId, key: &PropKey, receiver: &Value) -> Res {
    match trap(e, h, "get")? {
        Some(f) => e.call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(key), receiver.clone()]),
        None => e.get_from(t, key, receiver),
    }
}

pub fn set(
    e: &mut Engine,
    t: ObjId,
    h: ObjId,
    key: PropKey,
    v: Value,
    receiver: &Value,
) -> Result<bool, Value> {
    match trap(e, h, "set")? {
        Some(f) => Ok(e
            .call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(&key), v, receiver.clone()])?
            .truthy()),
        None => {
            // The receiver is still the proxy: assignments land on the target.
            let r = match receiver {
                Value::Obj(r) if matches!(e.obj(*r).kind, Kind::Proxy(..)) => Value::Obj(t),
                other => other.clone(),
            };
            e.set(&Value::Obj(t), key, v, &r)
        }
    }
}

pub fn has(e: &mut Engine, t: ObjId, h: ObjId, key: &PropKey) -> Result<bool, Value> {
    match trap(e, h, "has")? {
        Some(f) => Ok(e.call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(key)])?.truthy()),
        None => e.has_property(t, key),
    }
}

pub fn delete(e: &mut Engine, t: ObjId, h: ObjId, key: &PropKey) -> Result<bool, Value> {
    match trap(e, h, "deleteProperty")? {
        Some(f) => Ok(e.call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(key)])?.truthy()),
        None => e.delete(t, key),
    }
}

pub fn own_keys(e: &mut Engine, t: ObjId, h: ObjId) -> Result<Vec<PropKey>, Value> {
    match trap(e, h, "ownKeys")? {
        Some(f) => {
            let r = e.call(&f, &Value::Obj(h), &[Value::Obj(t)])?;
            if !matches!(r, Value::Obj(_)) {
                return e.throw_type("CreateListFromArrayLike called on non-object");
            }
            let list = list_from_array_like(e, &r)?;
            let mut out = Vec::with_capacity(list.len());
            for v in list {
                match v {
                    Value::Str(s) => out.push(PropKey::Str(s)),
                    Value::Sym(s) => out.push(PropKey::Sym(s)),
                    _ => return e.throw_type("proxy [[OwnPropertyKeys]] must return an array with only string and symbol elements"),
                }
            }
            Ok(out)
        }
        None => e.own_keys(t),
    }
}

pub fn apply(e: &mut Engine, t: ObjId, h: ObjId, this: &Value, args: &[Value]) -> Res {
    match trap(e, h, "apply")? {
        Some(f) => {
            let a = e.new_array(args.to_vec());
            e.roots.push(Value::Obj(a));
            e.call(&f, &Value::Obj(h), &[Value::Obj(t), this.clone(), Value::Obj(a)])
        }
        None => e.call(&Value::Obj(t), this, args),
    }
}

pub fn construct(e: &mut Engine, t: ObjId, h: ObjId, args: &[Value], new_target: &Value) -> Res {
    match trap(e, h, "construct")? {
        Some(f) => {
            let a = e.new_array(args.to_vec());
            e.roots.push(Value::Obj(a));
            let r =
                e.call(&f, &Value::Obj(h), &[Value::Obj(t), Value::Obj(a), new_target.clone()])?;
            if !matches!(r, Value::Obj(_)) {
                return e.throw_type("proxy [[Construct]] must return an object");
            }
            Ok(r)
        }
        None => {
            // new.target that is the proxy itself becomes the target.
            let nt = match new_target {
                Value::Obj(n) if matches!(e.obj(*n).kind, Kind::Proxy(pt, _) if pt == t) => {
                    Value::Obj(t)
                }
                other => other.clone(),
            };
            e.construct(&Value::Obj(t), args, &nt)
        }
    }
}

pub fn get_prototype_of(e: &mut Engine, t: ObjId, h: ObjId) -> Result<Option<ObjId>, Value> {
    match trap(e, h, "getPrototypeOf")? {
        Some(f) => match e.call(&f, &Value::Obj(h), &[Value::Obj(t)])? {
            Value::Obj(p) => Ok(Some(p)),
            Value::Null => Ok(None),
            _ => e.throw_type("proxy [[GetPrototypeOf]] must return an object or null"),
        },
        None => e.get_prototype_of(t),
    }
}

pub fn set_prototype_of(
    e: &mut Engine,
    t: ObjId,
    h: ObjId,
    p: Option<ObjId>,
) -> Result<bool, Value> {
    match trap(e, h, "setPrototypeOf")? {
        Some(f) => {
            let pv = p.map(Value::Obj).unwrap_or(Value::Null);
            Ok(e.call(&f, &Value::Obj(h), &[Value::Obj(t), pv])?.truthy())
        }
        None => super::object::set_proto_checked(e, t, p),
    }
}

/// Returns whether the property was defined.
pub fn define_property(
    e: &mut Engine,
    t: ObjId,
    h: ObjId,
    key: &PropKey,
    desc: &Value,
) -> Result<bool, Value> {
    match trap(e, h, "defineProperty")? {
        Some(f) => {
            Ok(e.call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(key), desc.clone()])?.truthy())
        }
        None => {
            super::object::define_property_or_throw(e, t, key.clone(), desc)?;
            Ok(true)
        }
    }
}

pub fn get_own_property_descriptor(e: &mut Engine, t: ObjId, h: ObjId, key: &PropKey) -> Res {
    match trap(e, h, "getOwnPropertyDescriptor")? {
        Some(f) => {
            let r = e.call(&f, &Value::Obj(h), &[Value::Obj(t), key_value(key)])?;
            if !matches!(r, Value::Obj(_) | Value::Undefined) {
                return e.throw_type("proxy [[GetOwnProperty]] must return an object or undefined");
            }
            Ok(r)
        }
        None => super::object::own_descriptor(e, t, key),
    }
}
