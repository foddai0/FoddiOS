//! `Error` and the native error types.

use alloc::format;

use super::arg;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Ordinary, "Error");
    e.intr.error_proto = Some(proto);
    let base = super::class(e, "Error", 1, error_ctor, proto);
    e.put(proto, "name", Value::str("Error"), WC);
    e.put(proto, "message", Value::str(""), WC);
    e.method(proto, "toString", 0, to_string);
    e.method(base, "captureStackTrace", 1, capture_stack_trace);
    e.put(base, "stackTraceLimit", Value::Num(10.0), WEC);
    for name in [
        "TypeError",
        "RangeError",
        "ReferenceError",
        "SyntaxError",
        "EvalError",
        "URIError",
        "AggregateError",
    ] {
        let p = e.alloc(Some(proto), Kind::Ordinary, "Error");
        let ctor = if name == "AggregateError" { aggregate_ctor as NativeFn } else { error_ctor };
        let c = super::class(e, name, 1, ctor, p);
        e.obj_mut(c).proto = Some(base);
        if let Kind::Native { data, .. } = &mut e.obj_mut(c).kind {
            *data = Value::Obj(p);
        }
        e.put(p, "name", Value::str(name), WC);
        e.put(p, "message", Value::str(""), WC);
        match name {
            "TypeError" => e.intr.type_error_proto = Some(p),
            "RangeError" => e.intr.range_error_proto = Some(p),
            "ReferenceError" => e.intr.reference_error_proto = Some(p),
            "SyntaxError" => e.intr.syntax_error_proto = Some(p),
            "URIError" => e.intr.uri_error_proto = Some(p),
            _ => {}
        }
    }
}

fn make(e: &mut Engine, args: &[Value]) -> Result<ObjId, Value> {
    // The prototype comes from new.target, or from the callee when called
    // without `new` (each error constructor's own prototype).
    let nt = e.new_target.clone();
    let proto = if nt.is_nullish() {
        e.intr.error_proto
    } else {
        e.proto_from_new_target(e.intr.error_proto)?
    };
    let o = e.alloc(proto, Kind::Error, "Error");
    e.roots.push(Value::Obj(o));
    let msg = arg(args, 0);
    if !matches!(msg, Value::Undefined) {
        let m = e.to_string(&msg)?;
        e.put(o, "message", Value::Str(m), WC);
    }
    if let Value::Obj(opts) = arg(args, 1)
        && e.has_property(opts, &PropKey::from("cause"))?
    {
        let c = e.get_str(&Value::Obj(opts), "cause")?;
        e.put(o, "cause", c, WC);
    }
    let name = e.get_str(&Value::Obj(o), "name")?;
    let name = e.display(&name);
    let m = e.get_str(&Value::Obj(o), "message")?;
    let m = e.display(&m);
    let trace = e.stack_trace();
    let text = if m.is_empty() { format!("{name}{trace}") } else { format!("{name}: {m}{trace}") };
    e.put(o, "stack", Value::Str(JsStr::from(text.as_str())), WC);
    Ok(o)
}

fn error_ctor(e: &mut Engine, _this: &Value, args: &[Value]) -> Res {
    // Called as a function (`TypeError("x")`): behave like `new`.
    if e.new_target.is_nullish() {
        let callee_proto = current_callee_proto(e);
        let o = make(e, args)?;
        if let Some(p) = callee_proto {
            e.obj_mut(o).proto = Some(p);
        }
        return Ok(Value::Obj(o));
    }
    Ok(Value::Obj(make(e, args)?))
}

/// The prototype of the error type being called without `new`.
fn current_callee_proto(e: &Engine) -> Option<ObjId> {
    e.data.obj()
}

fn aggregate_ctor(e: &mut Engine, _this: &Value, args: &[Value]) -> Res {
    let errors = e.iterate_to_vec(&arg(args, 0))?;
    let rest: alloc::vec::Vec<Value> = args.iter().skip(1).cloned().collect();
    let o = make(e, &rest)?;
    let a = e.new_array(errors);
    e.put(o, "errors", Value::Obj(a), WC);
    Ok(Value::Obj(o))
}

fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if !matches!(this, Value::Obj(_)) {
        return e.throw_type("Error.prototype.toString called on non-object");
    }
    let n = e.get_str(this, "name")?;
    let n = if matches!(n, Value::Undefined) { JsStr::from("Error") } else { e.to_string(&n)? };
    let m = e.get_str(this, "message")?;
    let m = if matches!(m, Value::Undefined) { JsStr::from("") } else { e.to_string(&m)? };
    if n.is_empty() {
        return Ok(Value::Str(m));
    }
    if m.is_empty() {
        return Ok(Value::Str(n));
    }
    Ok(Value::Str(JsStr::from(format!("{n}: {m}").as_str())))
}

fn capture_stack_trace(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if let Value::Obj(o) = arg(args, 0) {
        let t = e.stack_trace();
        let s = JsStr::from(format!("Error{t}").as_str());
        e.put(o, "stack", Value::Str(s), WC);
    }
    Ok(Value::Undefined)
}
