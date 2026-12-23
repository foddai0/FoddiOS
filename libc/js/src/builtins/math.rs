//! `Math`, on the elementary functions of `foddi-math`.

use super::arg;
use crate::value::*;
use crate::vm::{Engine, Res, js_pow};
use foddi_math as m;

pub fn install(e: &mut Engine) {
    let o = e.new_object();
    let g = e.global;
    e.put(g, "Math", Value::Obj(o), WC);
    let tag = e.sym.to_string_tag;
    e.put(o, PropKey::Sym(tag), Value::str("Math"), CONFIGURABLE);
    for (n, v) in [
        ("PI", core::f64::consts::PI),
        ("E", core::f64::consts::E),
        ("LN2", core::f64::consts::LN_2),
        ("LN10", core::f64::consts::LN_10),
        ("LOG2E", core::f64::consts::LOG2_E),
        ("LOG10E", core::f64::consts::LOG10_E),
        ("SQRT2", core::f64::consts::SQRT_2),
        ("SQRT1_2", core::f64::consts::FRAC_1_SQRT_2),
    ] {
        e.put(o, n, Value::Num(v), 0);
    }
    type Unary = fn(f64) -> f64;
    let one: &[(&str, Unary)] = &[
        ("abs", m::abs),
        ("floor", m::floor),
        ("ceil", m::ceil),
        ("trunc", m::trunc),
        ("sqrt", m::sqrt),
        ("cbrt", m::cbrt),
        ("exp", m::exp),
        ("expm1", m::exp_m1),
        ("log", m::ln),
        ("log10", m::log10),
        ("log2", m::log2),
        ("log1p", log1p),
        ("sin", m::sin),
        ("cos", m::cos),
        ("tan", m::tan),
        ("asin", m::asin),
        ("acos", m::acos),
        ("atan", m::atan),
        ("sinh", m::sinh),
        ("cosh", m::cosh),
        ("tanh", m::tanh),
        ("asinh", asinh),
        ("acosh", acosh),
        ("atanh", atanh),
        ("sign", sign),
        ("round", round),
        ("fround", fround),
        ("clz32", clz32),
    ];
    for (i, (n, _)) in one.iter().enumerate() {
        let f = e.native_with(n, 1, unary, Value::Num(i as f64), false);
        e.put(o, *n, Value::Obj(f), WC);
    }
    e.method(o, "max", 2, max);
    e.method(o, "min", 2, min);
    e.method(o, "pow", 2, pow);
    e.method(o, "atan2", 2, atan2);
    e.method(o, "hypot", 2, hypot);
    e.method(o, "random", 0, random);
    e.method(o, "imul", 2, imul);
}

const ONE: &[fn(f64) -> f64] = &[
    m::abs,
    m::floor,
    m::ceil,
    m::trunc,
    m::sqrt,
    m::cbrt,
    m::exp,
    m::exp_m1,
    m::ln,
    m::log10,
    m::log2,
    log1p,
    m::sin,
    m::cos,
    m::tan,
    m::asin,
    m::acos,
    m::atan,
    m::sinh,
    m::cosh,
    m::tanh,
    asinh,
    acosh,
    atanh,
    sign,
    round,
    fround,
    clz32,
];

fn unary(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let Value::Num(i) = e.data else { return Ok(Value::Num(f64::NAN)) };
    let x = e.to_number(&arg(args, 0))?;
    Ok(Value::Num(ONE[i as usize](x)))
}

fn log1p(x: f64) -> f64 {
    if x.abs() < 1e-5 { x - x * x / 2.0 + x * x * x / 3.0 } else { m::ln(1.0 + x) }
}

fn asinh(x: f64) -> f64 {
    if x == 0.0 || !x.is_finite() {
        return x;
    }
    let a = x.abs();
    let r = m::ln(a + m::sqrt(a * a + 1.0));
    if x < 0.0 { -r } else { r }
}

fn acosh(x: f64) -> f64 {
    if x < 1.0 { f64::NAN } else { m::ln(x + m::sqrt(x * x - 1.0)) }
}

fn atanh(x: f64) -> f64 {
    if x == 0.0 {
        return x;
    }
    0.5 * m::ln((1.0 + x) / (1.0 - x))
}

fn sign(x: f64) -> f64 {
    if x.is_nan() || x == 0.0 {
        x
    } else if x > 0.0 {
        1.0
    } else {
        -1.0
    }
}

/// Math.round rounds halves up (towards +Infinity).
fn round(x: f64) -> f64 {
    if !x.is_finite() || x == 0.0 {
        return x;
    }
    if x > 0.0 && x < 0.5 {
        return 0.0;
    }
    if (-0.5..0.0).contains(&x) {
        return -0.0;
    }
    let f = m::floor(x);
    if x - f >= 0.5 { f + 1.0 } else { f }
}

fn fround(x: f64) -> f64 {
    x as f32 as f64
}

fn clz32(x: f64) -> f64 {
    crate::number::to_uint32(x).leading_zeros() as f64
}

fn nums(e: &mut Engine, args: &[Value]) -> Result<alloc::vec::Vec<f64>, Value> {
    let mut v = alloc::vec::Vec::with_capacity(args.len());
    for a in args {
        v.push(e.to_number(a)?);
    }
    Ok(v)
}

fn max(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let mut r = f64::NEG_INFINITY;
    for x in nums(e, args)? {
        if x.is_nan() {
            return Ok(Value::Num(f64::NAN));
        }
        if x > r || (x == 0.0 && r == 0.0 && !x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::Num(r))
}

fn min(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let mut r = f64::INFINITY;
    for x in nums(e, args)? {
        if x.is_nan() {
            return Ok(Value::Num(f64::NAN));
        }
        if x < r || (x == 0.0 && r == 0.0 && x.is_sign_negative()) {
            r = x;
        }
    }
    Ok(Value::Num(r))
}

fn pow(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let x = e.to_number(&arg(args, 0))?;
    let y = e.to_number(&arg(args, 1))?;
    Ok(Value::Num(js_pow(x, y)))
}

fn atan2(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let y = e.to_number(&arg(args, 0))?;
    let x = e.to_number(&arg(args, 1))?;
    Ok(Value::Num(m::atan2(y, x)))
}

fn hypot(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let v = nums(e, args)?;
    if v.iter().any(|x| x.is_infinite()) {
        return Ok(Value::Num(f64::INFINITY));
    }
    let s: f64 = v.iter().map(|x| x * x).sum();
    Ok(Value::Num(m::sqrt(s)))
}

fn random(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    Ok(Value::Num(e.host.random()))
}

fn imul(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let a = crate::number::to_int32(e.to_number(&arg(args, 0))?);
    let b = crate::number::to_int32(e.to_number(&arg(args, 1))?);
    Ok(Value::Num(a.wrapping_mul(b) as f64))
}
