//! `Function` and `Function.prototype`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::{arg, list_from_array_like};
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn empty(_: &mut Engine, _: &Value, _: &[Value]) -> Res {
    Ok(Value::Undefined)
}

pub fn install(e: &mut Engine) {
    let proto = e.intr.function_proto.expect("function proto");
    e.put(proto, "length", Value::Num(0.0), CONFIGURABLE);
    e.put(proto, "name", Value::str(""), CONFIGURABLE);
    super::class(e, "Function", 1, function_ctor, proto);
    e.method(proto, "call", 1, call);
    e.method(proto, "apply", 2, apply);
    e.method(proto, "bind", 1, bind);
    e.method(proto, "toString", 0, to_string);
    let hi = e.sym.has_instance;
    let f = e.native("[Symbol.hasInstance]", 1, has_instance);
    e.put(proto, PropKey::Sym(hi), Value::Obj(f), 0);
    let te = e.native("", 0, throw_type_error);
    e.intr.throw_type_error = Some(te);
}

fn throw_type_error(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    e.throw_type("'caller', 'callee', and 'arguments' properties may not be accessed")
}

/// Compiles `new Function(p1, ..., body)` as a function expression.
pub fn create_dynamic(e: &mut Engine, args: &[Value], prefix: &str) -> Res {
    let mut params = Vec::new();
    let (body, ps) = match args.split_last() {
        Some((b, ps)) => (e.to_string(b)?.to_rust(), ps),
        None => (String::new(), &[][..]),
    };
    for p in ps {
        params.push(e.to_string(p)?.to_rust());
    }
    let src = format!("({prefix} anonymous({}\n) {{\n{}\n}})", params.join(","), body);
    let script = match crate::parser::parse(&src, false) {
        Ok(s) => s,
        Err(err) => return Err(e.syntax_error(&err.message)),
    };
    let code = match crate::compiler::compile_script(&script, &src) {
        Ok(c) => c,
        Err(m) => return Err(e.syntax_error(&m)),
    };
    e.run_code(code)
}

fn function_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    create_dynamic(e, args, "function")
}

fn call(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if !e.is_callable(this) {
        return e.throw_type("Function.prototype.call called on a non-function");
    }
    let t = arg(args, 0);
    let rest = if args.is_empty() { &[][..] } else { &args[1..] };
    e.call(this, &t, rest)
}

fn apply(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if !e.is_callable(this) {
        return e.throw_type("Function.prototype.apply was called on a non-function");
    }
    let list = list_from_array_like(e, &arg(args, 1))?;
    e.call(this, &arg(args, 0), &list)
}

fn bind(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let Value::Obj(target) = this else { return e.throw_type("Bind must be called on a function") };
    if !e.is_callable(this) {
        return e.throw_type("Bind must be called on a function");
    }
    let bound_this = arg(args, 0);
    let bound_args: Vec<Value> = args.iter().skip(1).cloned().collect();
    let n = bound_args.len();
    let proto = e.obj(*target).proto;
    let b = e.alloc(
        proto,
        Kind::Bound { target: *target, this: bound_this, args: bound_args },
        "Function",
    );
    e.roots.push(Value::Obj(b));
    let len = match e.own_prop(*target, &PropKey::from("length")) {
        Some(_) => match e.get_str(this, "length")? {
            Value::Num(l) => (l - n as f64).max(0.0),
            _ => 0.0,
        },
        None => 0.0,
    };
    let name = match e.get_str(this, "name")? {
        Value::Str(s) => s.to_rust(),
        _ => String::new(),
    };
    e.put(b, "length", Value::Num(len), CONFIGURABLE);
    e.put(b, "name", Value::Str(JsStr::from(format!("bound {name}").as_str())), CONFIGURABLE);
    Ok(Value::Obj(b))
}

fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let Value::Obj(o) = this else {
        return e.throw_type("Function.prototype.toString requires that 'this' be a Function");
    };
    let text = match &e.obj(*o).kind {
        Kind::Function(c) => match &c.code.source {
            Some((src, a, b)) => src.chars().skip(*a).take(b - a).collect(),
            None => format!("function {}() {{ [native code] }}", c.code.name),
        },
        Kind::Native { .. } | Kind::Bound { .. } => {
            let name = match e.obj(*o).props.get(&PropKey::from("name")) {
                Some(p) => e.display(&p.value),
                None => String::new(),
            };
            format!("function {name}() {{ [native code] }}")
        }
        _ => return e.throw_type("Function.prototype.toString requires that 'this' be a Function"),
    };
    Ok(Value::Str(JsStr::from(text.as_str())))
}

pub fn has_instance(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if !e.is_callable(this) {
        return Ok(Value::Bool(false));
    }
    Ok(Value::Bool(e.ordinary_has_instance(this, &arg(args, 0))?))
}
