//! `Number` and `Boolean`.

use super::arg;
use crate::number as num;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Number(0.0), "Number");
    e.intr.number_proto = Some(proto);
    let c = super::class(e, "Number", 1, number_ctor, proto);
    for (n, v) in [
        ("MAX_SAFE_INTEGER", 9007199254740991.0),
        ("MIN_SAFE_INTEGER", -9007199254740991.0),
        ("MAX_VALUE", f64::MAX),
        ("MIN_VALUE", 5e-324),
        ("EPSILON", f64::EPSILON),
        ("POSITIVE_INFINITY", f64::INFINITY),
        ("NEGATIVE_INFINITY", f64::NEG_INFINITY),
        ("NaN", f64::NAN),
    ] {
        e.put(c, n, Value::Num(v), 0);
    }
    e.method(c, "isInteger", 1, is_integer);
    e.method(c, "isSafeInteger", 1, is_safe_integer);
    e.method(c, "isFinite", 1, is_finite);
    e.method(c, "isNaN", 1, is_nan);
    let pf = e.method(c, "parseFloat", 1, super::global::parse_float);
    let pi = e.method(c, "parseInt", 2, super::global::parse_int);
    let g = e.global;
    e.put(g, "parseFloat", Value::Obj(pf), WC);
    e.put(g, "parseInt", Value::Obj(pi), WC);
    e.method(proto, "toString", 1, to_string);
    e.method(proto, "toLocaleString", 0, to_locale_string);
    e.method(proto, "valueOf", 0, value_of);
    e.method(proto, "toFixed", 1, to_fixed);
    e.method(proto, "toPrecision", 1, to_precision);
    e.method(proto, "toExponential", 1, to_exponential);

    let bproto = super::new_proto(e, Kind::Boolean(false), "Boolean");
    e.intr.boolean_proto = Some(bproto);
    super::class(e, "Boolean", 1, boolean_ctor, bproto);
    e.method(bproto, "toString", 0, bool_to_string);
    e.method(bproto, "valueOf", 0, bool_value_of);
}

fn number_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let n = if args.is_empty() { 0.0 } else { e.to_number(&args[0])? };
    if e.new_target.is_nullish() {
        return Ok(Value::Num(n));
    }
    let proto = e.proto_from_new_target(e.intr.number_proto)?;
    Ok(Value::Obj(e.alloc(proto, Kind::Number(n), "Number")))
}

fn this_num(e: &mut Engine, this: &Value) -> Result<f64, Value> {
    match this {
        Value::Num(n) => Ok(*n),
        Value::Obj(o) => match e.obj(*o).kind {
            Kind::Number(n) => Ok(n),
            _ => e.throw_type("Number.prototype method called on incompatible receiver"),
        },
        _ => e.throw_type("Number.prototype method called on incompatible receiver"),
    }
}

fn is_int(v: &Value) -> Option<f64> {
    match v {
        Value::Num(n) if n.is_finite() && foddi_math::trunc(*n) == *n => Some(*n),
        _ => None,
    }
}

fn is_integer(_: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(is_int(&arg(args, 0)).is_some()))
}

fn is_safe_integer(_: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(is_int(&arg(args, 0)).is_some_and(|n| n.abs() <= 9007199254740991.0)))
}

fn is_finite(_: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(matches!(arg(args, 0), Value::Num(n) if n.is_finite())))
}

fn is_nan(_: &mut Engine, _: &Value, args: &[Value]) -> Res {
    Ok(Value::Bool(matches!(arg(args, 0), Value::Num(n) if n.is_nan())))
}

fn to_string(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let n = this_num(e, this)?;
    let radix = match arg(args, 0) {
        Value::Undefined => 10,
        v => e.to_integer(&v)? as i64,
    };
    if !(2..=36).contains(&radix) {
        return Err(e.range_error("toString() radix must be between 2 and 36"));
    }
    Ok(Value::Str(JsStr::from(num::to_string_radix(n, radix as u32))))
}

fn to_locale_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let n = this_num(e, this)?;
    // en-US grouping, up to 3 fraction digits.
    if !n.is_finite() {
        return Ok(Value::Str(JsStr::from(num::to_string(n))));
    }
    let s = num::to_fixed(n, 3);
    let s = s.trim_end_matches('0').trim_end_matches('.');
    let (neg, s) = if let Some(r) = s.strip_prefix('-') { (true, r) } else { (false, s) };
    let (int, frac) = s.split_once('.').unwrap_or((s, ""));
    let mut out = alloc::string::String::new();
    for (i, c) in int.chars().enumerate() {
        if i > 0 && (int.len() - i) % 3 == 0 {
            out.push(',');
        }
        out.push(c);
    }
    if !frac.is_empty() {
        out.push('.');
        out.push_str(frac);
    }
    if neg && out != "0" {
        out.insert(0, '-');
    }
    Ok(Value::Str(JsStr::from(out.as_str())))
}

fn value_of(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Num(this_num(e, this)?))
}

fn digits_arg(e: &mut Engine, v: &Value, lo: f64, hi: f64) -> Result<f64, Value> {
    let d = e.to_integer(v)?;
    if d < lo || d > hi {
        return Err(e.range_error("digits argument must be between 0 and 100"));
    }
    Ok(d)
}

fn to_fixed(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let n = this_num(e, this)?;
    let d = digits_arg(e, &arg(args, 0), 0.0, 100.0)?;
    Ok(Value::Str(JsStr::from(num::to_fixed(n, d as usize))))
}

fn to_precision(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let n = this_num(e, this)?;
    if matches!(arg(args, 0), Value::Undefined) {
        return Ok(Value::Str(JsStr::from(num::to_string(n))));
    }
    let p = digits_arg(e, &arg(args, 0), 1.0, 100.0)?;
    Ok(Value::Str(JsStr::from(num::to_precision(n, p as usize))))
}

fn to_exponential(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let n = this_num(e, this)?;
    let f = match arg(args, 0) {
        Value::Undefined => None,
        v => Some(digits_arg(e, &v, 0.0, 100.0)? as usize),
    };
    Ok(Value::Str(JsStr::from(num::to_exponential(n, f))))
}

fn boolean_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let b = arg(args, 0).truthy();
    if e.new_target.is_nullish() {
        return Ok(Value::Bool(b));
    }
    let proto = e.proto_from_new_target(e.intr.boolean_proto)?;
    Ok(Value::Obj(e.alloc(proto, Kind::Boolean(b), "Boolean")))
}

fn this_bool(e: &mut Engine, this: &Value) -> Result<bool, Value> {
    match this {
        Value::Bool(b) => Ok(*b),
        Value::Obj(o) => match e.obj(*o).kind {
            Kind::Boolean(b) => Ok(b),
            _ => e.throw_type("Boolean.prototype method called on incompatible receiver"),
        },
        _ => e.throw_type("Boolean.prototype method called on incompatible receiver"),
    }
}

fn bool_to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::str(if this_bool(e, this)? { "true" } else { "false" }))
}

fn bool_value_of(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Bool(this_bool(e, this)?))
}
