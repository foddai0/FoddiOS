//! `Symbol`.

use alloc::format;

use super::arg;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Ordinary, "Symbol");
    e.intr.symbol_proto = Some(proto);
    let c = super::class(e, "Symbol", 0, symbol_ctor, proto);
    let wk = e.sym;
    for (name, s) in [
        ("iterator", wk.iterator),
        ("asyncIterator", wk.async_iterator),
        ("hasInstance", wk.has_instance),
        ("toPrimitive", wk.to_primitive),
        ("toStringTag", wk.to_string_tag),
        ("species", wk.species),
        ("isConcatSpreadable", wk.is_concat_spreadable),
        ("unscopables", wk.unscopables),
        ("matchAll", wk.match_all),
    ] {
        e.put(c, name, Value::Sym(s), 0);
    }
    for name in ["match", "replace", "search", "split"] {
        let s = e.new_symbol(Some(JsStr::from(format!("Symbol.{name}").as_str())), false);
        e.put(c, name, Value::Sym(s), 0);
    }
    e.method(c, "for", 1, symbol_for);
    e.method(c, "keyFor", 1, key_for);
    e.method(proto, "toString", 0, to_string);
    e.method(proto, "valueOf", 0, value_of);
    e.getter(proto, "description", "description", description);
    let tp = e.sym.to_primitive;
    e.method_sym(proto, tp, "[Symbol.toPrimitive]", 1, value_of);
    let tag = e.sym.to_string_tag;
    e.put(proto, PropKey::Sym(tag), Value::str("Symbol"), CONFIGURABLE);
}

fn symbol_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if !e.new_target.is_nullish() {
        return e.throw_type("Symbol is not a constructor");
    }
    let d = match arg(args, 0) {
        Value::Undefined => None,
        v => Some(e.to_string(&v)?),
    };
    Ok(Value::Sym(e.new_symbol(d, false)))
}

fn this_symbol(e: &mut Engine, this: &Value) -> Result<SymId, Value> {
    match this {
        Value::Sym(s) => Ok(*s),
        Value::Obj(o) => match e.obj(*o).kind {
            Kind::Symbol(s) => Ok(s),
            _ => e.throw_type("not a symbol"),
        },
        _ => e.throw_type("not a symbol"),
    }
}

fn symbol_for(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let k = e.to_string(&arg(args, 0))?;
    if let Some(i) = e.symbols.iter().position(|s| s.registered.as_ref() == Some(&k)) {
        return Ok(Value::Sym(SymId(i as u32)));
    }
    let s = e.new_symbol(Some(k.clone()), false);
    e.symbols[s.0 as usize].registered = Some(k);
    Ok(Value::Sym(s))
}

fn key_for(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let Value::Sym(s) = arg(args, 0) else { return e.throw_type("not a symbol") };
    Ok(e.symbols[s.0 as usize].registered.clone().map(Value::Str).unwrap_or(Value::Undefined))
}

fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let s = this_symbol(e, this)?;
    let d = e.symbols[s.0 as usize].desc.as_ref().map(|d| d.to_rust()).unwrap_or_default();
    Ok(Value::Str(JsStr::from(format!("Symbol({d})").as_str())))
}

fn value_of(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Sym(this_symbol(e, this)?))
}

fn description(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let s = this_symbol(e, this)?;
    Ok(e.symbols[s.0 as usize].desc.clone().map(Value::Str).unwrap_or(Value::Undefined))
}
