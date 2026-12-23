//! The standard built-in objects (ECMA-262 clauses 19–28).

use alloc::vec::Vec;

use crate::value::*;
use crate::vm::Engine;

pub mod array;
pub mod date;
pub mod error;
pub mod function;
pub mod generator;
pub mod global;
pub mod iter;
pub mod json;
pub mod map;
pub mod math;
pub mod number;
pub mod object;
pub mod promise;
pub mod proxy;
pub mod reflect;
pub mod regexp;
pub mod string;
pub mod symbol;
pub mod typed;

/// Argument `i`, or undefined.
pub fn arg(args: &[Value], i: usize) -> Value {
    args.get(i).cloned().unwrap_or(Value::Undefined)
}

/// Makes a constructor with a prototype object and installs it globally.
pub fn class(e: &mut Engine, name: &str, length: u32, ctor: NativeFn, proto: ObjId) -> ObjId {
    let c = e.native_with(name, length, ctor, Value::Undefined, true);
    e.put(c, "prototype", Value::Obj(proto), 0);
    e.put(proto, "constructor", Value::Obj(c), WC);
    let g = e.global;
    e.put(g, name, Value::Obj(c), WC);
    c
}

pub fn new_proto(e: &mut Engine, kind: Kind, class_name: &'static str) -> ObjId {
    let p = e.intr.object_proto;
    e.alloc(p, kind, class_name)
}

pub fn install(e: &mut Engine) {
    // The two roots everything else hangs from.
    let object_proto = e.alloc(None, Kind::Ordinary, "Object");
    e.intr.object_proto = Some(object_proto);
    let function_proto = e.alloc(
        Some(object_proto),
        Kind::Native { f: function::empty, ctor: false, data: Value::Undefined },
        "Function",
    );
    e.intr.function_proto = Some(function_proto);
    e.obj_mut(e.global).proto = Some(object_proto);
    object::install(e);
    function::install(e);
    symbol::install(e);
    error::install(e);
    iter::install(e);
    array::install(e);
    string::install(e);
    number::install(e);
    math::install(e);
    json::install(e);
    map::install(e);
    promise::install(e);
    generator::install(e);
    regexp::install(e);
    date::install(e);
    reflect::install(e);
    proxy::install(e);
    typed::install(e);
    global::install(e);
}

/// The elements of an array-like object (`apply`, `Array.from`).
pub fn list_from_array_like(e: &mut Engine, v: &Value) -> Result<Vec<Value>, Value> {
    match v {
        Value::Undefined | Value::Null => return Ok(Vec::new()),
        Value::Obj(o) => {
            if let Kind::Array(items) = &e.obj(*o).kind {
                return Ok(items.clone());
            }
        }
        _ => return e.throw_type("CreateListFromArrayLike called on non-object"),
    }
    let len = e.get_str(v, "length")?;
    let n = e.to_length(&len)?;
    if n > 10_000_000 {
        return Err(e.range_error("Too many arguments"));
    }
    let mut out = Vec::with_capacity(n);
    for i in 0..n {
        out.push(e.get(v, &index_key(i))?);
    }
    Ok(out)
}

pub fn index_key(i: usize) -> PropKey {
    PropKey::Str(crate::str::JsStr::from(alloc::format!("{i}").as_str()))
}
