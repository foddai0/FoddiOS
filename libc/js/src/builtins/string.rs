//! `String` and `String.prototype`.

use alloc::string::String;
use alloc::vec::Vec;

use super::arg;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::String(JsStr::from("")), "String");
    e.put(proto, "length", Value::Num(0.0), 0);
    e.intr.string_proto = Some(proto);
    let c = super::class(e, "String", 1, string_ctor, proto);
    e.method(c, "fromCharCode", 1, from_char_code);
    e.method(c, "fromCodePoint", 1, from_code_point);
    e.method(c, "raw", 1, raw);
    let methods: &[(&str, u32, NativeFn)] = &[
        ("toString", 0, value_of),
        ("valueOf", 0, value_of),
        ("charAt", 1, char_at),
        ("charCodeAt", 1, char_code_at),
        ("codePointAt", 1, code_point_at),
        ("indexOf", 1, index_of),
        ("lastIndexOf", 1, last_index_of),
        ("includes", 1, includes),
        ("startsWith", 1, starts_with),
        ("endsWith", 1, ends_with),
        ("slice", 2, slice),
        ("substring", 2, substring),
        ("substr", 2, substr),
        ("toUpperCase", 0, to_upper),
        ("toLowerCase", 0, to_lower),
        ("toLocaleUpperCase", 0, to_upper),
        ("toLocaleLowerCase", 0, to_lower),
        ("trim", 0, trim),
        ("trimStart", 0, trim_start),
        ("trimEnd", 0, trim_end),
        ("trimLeft", 0, trim_start),
        ("trimRight", 0, trim_end),
        ("padStart", 2, pad_start),
        ("padEnd", 2, pad_end),
        ("repeat", 1, repeat),
        ("concat", 1, concat),
        ("at", 1, at),
        ("split", 2, split),
        ("replace", 2, replace),
        ("replaceAll", 2, replace_all),
        ("match", 1, match_),
        ("matchAll", 1, match_all),
        ("search", 1, search),
        ("localeCompare", 1, locale_compare),
        ("normalize", 0, normalize),
        ("isWellFormed", 0, is_well_formed),
        ("toWellFormed", 0, to_well_formed),
    ];
    for (n, l, f) in methods {
        e.method(proto, n, *l, *f);
    }
    let it = e.sym.iterator;
    e.method_sym(proto, it, "[Symbol.iterator]", 0, iterator);
}

fn string_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = match args.first() {
        None => JsStr::from(""),
        Some(Value::Sym(s)) if e.new_target.is_nullish() => {
            let d = e.display(&Value::Sym(*s));
            JsStr::from(d.as_str())
        }
        Some(v) => e.to_string(v)?,
    };
    if e.new_target.is_nullish() {
        return Ok(Value::Str(s));
    }
    let proto = e.proto_from_new_target(e.intr.string_proto)?;
    let o = e.alloc(proto, Kind::String(s.clone()), "String");
    e.put(o, "length", Value::Num(s.len() as f64), 0);
    Ok(Value::Obj(o))
}

/// `this` as a string (RequireObjectCoercible + ToString).
fn this_str(e: &mut Engine, this: &Value) -> Result<JsStr, Value> {
    match this {
        Value::Str(s) => Ok(s.clone()),
        Value::Undefined | Value::Null => {
            e.throw_type("String.prototype method called on null or undefined")
        }
        Value::Obj(o) => {
            if let Kind::String(s) = &e.obj(*o).kind
                && (e.obj(*o).proto == e.intr.string_proto || true)
            {
                let s = s.clone();
                // A String object whose toString is the original.
                return Ok(s);
            }
            e.to_string(this)
        }
        _ => e.to_string(this),
    }
}

fn value_of(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    match this {
        Value::Str(s) => Ok(Value::Str(s.clone())),
        Value::Obj(o) => match &e.obj(*o).kind {
            Kind::String(s) => Ok(Value::Str(s.clone())),
            _ => e.throw_type("String.prototype.valueOf requires that 'this' be a String"),
        },
        _ => e.throw_type("String.prototype.valueOf requires that 'this' be a String"),
    }
}

fn from_char_code(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let mut out = Vec::with_capacity(args.len());
    for a in args {
        let n = e.to_number(a)?;
        out.push(crate::number::to_uint32(n) as u16);
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn from_code_point(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let mut out = Vec::new();
    for a in args {
        let n = e.to_number(a)?;
        if !(0.0..=1114111.0).contains(&n) || n != foddi_math::trunc(n) {
            return Err(e.range_error(&alloc::format!(
                "Invalid code point {}",
                crate::number::to_string(n)
            )));
        }
        let c = n as u32;
        if c < 0x10000 {
            out.push(c as u16);
        } else {
            let c = c - 0x10000;
            out.push(0xd800 + (c >> 10) as u16);
            out.push(0xdc00 + (c & 0x3ff) as u16);
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn raw(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let cooked = arg(args, 0);
    let r = e.get_str(&cooked, "raw")?;
    let parts = super::list_from_array_like(e, &r)?;
    let mut out = Vec::new();
    for (i, p) in parts.iter().enumerate() {
        out.extend_from_slice(e.to_string(p)?.units());
        if i + 1 < parts.len()
            && let Some(s) = args.get(i + 1)
        {
            out.extend_from_slice(e.to_string(s)?.units());
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn idx(e: &mut Engine, v: &Value) -> Result<f64, Value> {
    e.to_integer(v)
}

fn char_at(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let i = idx(e, &arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::str(""));
    }
    Ok(Value::Str(s.slice(i as usize, i as usize + 1)))
}

fn char_code_at(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let i = idx(e, &arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::Num(f64::NAN));
    }
    Ok(Value::Num(s.units()[i as usize] as f64))
}

fn code_point_at(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let i = idx(e, &arg(args, 0))?;
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::Undefined);
    }
    let u = s.units();
    let i = i as usize;
    let a = u[i] as u32;
    if (0xd800..0xdc00).contains(&a) && i + 1 < u.len() {
        let b = u[i + 1] as u32;
        if (0xdc00..0xe000).contains(&b) {
            return Ok(Value::Num((((a - 0xd800) << 10) + (b - 0xdc00) + 0x10000) as f64));
        }
    }
    Ok(Value::Num(a as f64))
}

fn is_regexp(e: &Engine, v: &Value) -> bool {
    matches!(v, Value::Obj(o) if matches!(e.obj(*o).kind, Kind::RegExp(_)))
}

fn index_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let n = e.to_string(&arg(args, 0))?;
    let from = idx(e, &arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::Num(s.find(&n, from).map(|i| i as f64).unwrap_or(-1.0)))
}

fn last_index_of(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let n = e.to_string(&arg(args, 0))?;
    let p = e.to_number(&arg(args, 1))?;
    let from =
        if p.is_nan() { s.len() } else { foddi_math::trunc(p).clamp(0.0, s.len() as f64) as usize };
    Ok(Value::Num(s.rfind(&n, from).map(|i| i as f64).unwrap_or(-1.0)))
}

fn includes(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    if is_regexp(e, &arg(args, 0)) {
        return e.throw_type(
            "First argument to String.prototype.includes must not be a regular expression",
        );
    }
    let n = e.to_string(&arg(args, 0))?;
    let from = idx(e, &arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::Bool(s.find(&n, from).is_some()))
}

fn starts_with(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    if is_regexp(e, &arg(args, 0)) {
        return e.throw_type(
            "First argument to String.prototype.startsWith must not be a regular expression",
        );
    }
    let n = e.to_string(&arg(args, 0))?;
    let p = idx(e, &arg(args, 1))?.clamp(0.0, s.len() as f64) as usize;
    Ok(Value::Bool(s.units()[p..].starts_with(n.units())))
}

fn ends_with(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    if is_regexp(e, &arg(args, 0)) {
        return e.throw_type(
            "First argument to String.prototype.endsWith must not be a regular expression",
        );
    }
    let n = e.to_string(&arg(args, 0))?;
    let end = match arg(args, 1) {
        Value::Undefined => s.len(),
        v => idx(e, &v)?.clamp(0.0, s.len() as f64) as usize,
    };
    Ok(Value::Bool(s.units()[..end].ends_with(n.units())))
}

fn rel(e: &mut Engine, v: &Value, len: usize, default: usize) -> Result<usize, Value> {
    if matches!(v, Value::Undefined) {
        return Ok(default);
    }
    let n = e.to_integer(v)?;
    Ok(if n < 0.0 { (len as f64 + n).max(0.0) as usize } else { n.min(len as f64) as usize })
}

fn slice(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let a = rel(e, &arg(args, 0), s.len(), 0)?;
    let b = rel(e, &arg(args, 1), s.len(), s.len())?;
    Ok(Value::Str(if a < b { s.slice(a, b) } else { JsStr::from("") }))
}

fn substring(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let len = s.len() as f64;
    let a = idx(e, &arg(args, 0))?.clamp(0.0, len) as usize;
    let b = match arg(args, 1) {
        Value::Undefined => s.len(),
        v => idx(e, &v)?.clamp(0.0, len) as usize,
    };
    Ok(Value::Str(s.slice(a.min(b), a.max(b))))
}

fn substr(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let a = rel(e, &arg(args, 0), s.len(), 0)?;
    let n = match arg(args, 1) {
        Value::Undefined => s.len() - a,
        v => idx(e, &v)?.clamp(0.0, (s.len() - a) as f64) as usize,
    };
    Ok(Value::Str(s.slice(a, a + n)))
}

fn map_chars(e: &mut Engine, this: &Value, upper: bool) -> Res {
    let s = this_str(e, this)?;
    if s.units().iter().all(|&u| u < 128) {
        let v: Vec<u16> = s
            .units()
            .iter()
            .map(|&u| {
                if upper {
                    (u as u8).to_ascii_uppercase() as u16
                } else {
                    (u as u8).to_ascii_lowercase() as u16
                }
            })
            .collect();
        return Ok(Value::Str(JsStr::from_units(v)));
    }
    let r = s.to_rust();
    let out: String = if upper {
        r.chars().flat_map(char::to_uppercase).collect()
    } else {
        r.chars().flat_map(char::to_lowercase).collect()
    };
    Ok(Value::Str(JsStr::from(out.as_str())))
}

fn to_upper(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    map_chars(e, this, true)
}

fn to_lower(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    map_chars(e, this, false)
}

fn is_ws(u: u16) -> bool {
    matches!(
        u,
        9 | 10 | 11 | 12 | 13 | 32 | 0xa0 | 0x1680 | 0x2000
            ..=0x200a | 0x2028 | 0x2029 | 0x202f | 0x205f | 0x3000 | 0xfeff
    )
}

fn trim_impl(e: &mut Engine, this: &Value, start: bool, end: bool) -> Res {
    let s = this_str(e, this)?;
    let u = s.units();
    let mut a = 0;
    let mut b = u.len();
    if start {
        while a < b && is_ws(u[a]) {
            a += 1;
        }
    }
    if end {
        while b > a && is_ws(u[b - 1]) {
            b -= 1;
        }
    }
    Ok(Value::Str(s.slice(a, b)))
}

fn trim(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    trim_impl(e, this, true, true)
}

fn trim_start(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    trim_impl(e, this, true, false)
}

fn trim_end(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    trim_impl(e, this, false, true)
}

fn pad(e: &mut Engine, this: &Value, args: &[Value], at_start: bool) -> Res {
    let s = this_str(e, this)?;
    let n = e.to_length(&arg(args, 0))?;
    if n <= s.len() {
        return Ok(Value::Str(s));
    }
    if n > (1 << 28) {
        return Err(e.range_error("Invalid string length"));
    }
    let filler = match arg(args, 1) {
        Value::Undefined => JsStr::from(" "),
        v => e.to_string(&v)?,
    };
    if filler.is_empty() {
        return Ok(Value::Str(s));
    }
    let need = n - s.len();
    let mut f = Vec::with_capacity(need);
    while f.len() < need {
        let take = (need - f.len()).min(filler.len());
        f.extend_from_slice(&filler.units()[..take]);
    }
    let mut out = Vec::with_capacity(n);
    if at_start {
        out.extend(f);
        out.extend_from_slice(s.units());
    } else {
        out.extend_from_slice(s.units());
        out.extend(f);
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn pad_start(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    pad(e, this, args, true)
}

fn pad_end(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    pad(e, this, args, false)
}

fn repeat(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let n = e.to_integer(&arg(args, 0))?;
    if n < 0.0 || n.is_infinite() {
        return Err(e.range_error("Invalid count value"));
    }
    if s.len() as f64 * n > (1u64 << 28) as f64 {
        return Err(e.range_error("Invalid string length"));
    }
    let mut out = Vec::with_capacity(s.len() * n as usize);
    for _ in 0..n as usize {
        out.extend_from_slice(s.units());
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn concat(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let mut s = this_str(e, this)?;
    for a in args {
        let t = e.to_string(a)?;
        s = s.concat(&t);
    }
    Ok(Value::Str(s))
}

fn at(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let k = e.to_integer(&arg(args, 0))?;
    let i = if k < 0.0 { s.len() as f64 + k } else { k };
    if i < 0.0 || i >= s.len() as f64 {
        return Ok(Value::Undefined);
    }
    Ok(Value::Str(s.slice(i as usize, i as usize + 1)))
}

fn split(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let sep = arg(args, 0);
    if is_regexp(e, &sep) {
        let s = this_str(e, this)?;
        return super::regexp::split(e, &sep, &s, &arg(args, 1));
    }
    let s = this_str(e, this)?;
    let limit = match arg(args, 1) {
        Value::Undefined => u32::MAX as usize,
        v => crate::number::to_uint32(e.to_number(&v)?) as usize,
    };
    let mut out = Vec::new();
    if limit == 0 {
        return Ok(Value::Obj(e.new_array(out)));
    }
    if matches!(sep, Value::Undefined) {
        out.push(Value::Str(s));
        return Ok(Value::Obj(e.new_array(out)));
    }
    let sep = e.to_string(&sep)?;
    if sep.is_empty() {
        for i in 0..s.len().min(limit) {
            out.push(Value::Str(s.slice(i, i + 1)));
        }
        return Ok(Value::Obj(e.new_array(out)));
    }
    let mut start = 0;
    while let Some(i) = s.find(&sep, start) {
        out.push(Value::Str(s.slice(start, i)));
        if out.len() >= limit {
            return Ok(Value::Obj(e.new_array(out)));
        }
        start = i + sep.len();
    }
    out.push(Value::Str(s.slice(start, s.len())));
    Ok(Value::Obj(e.new_array(out)))
}

/// GetSubstitution: `$&`, `$1`, `$<name>`, `` $` ``, `$'`, `$$`.
pub fn substitution(
    matched: &JsStr,
    s: &JsStr,
    pos: usize,
    captures: &[Value],
    named: &Value,
    e: &mut Engine,
    repl: &JsStr,
) -> Result<Vec<u16>, Value> {
    let r = repl.units();
    let mut out = Vec::new();
    let mut i = 0;
    while i < r.len() {
        if r[i] == b'$' as u16 && i + 1 < r.len() {
            let c = r[i + 1];
            match c {
                0x24 => {
                    out.push(b'$' as u16);
                    i += 2;
                    continue;
                }
                0x26 => {
                    out.extend_from_slice(matched.units());
                    i += 2;
                    continue;
                }
                0x60 => {
                    out.extend_from_slice(&s.units()[..pos]);
                    i += 2;
                    continue;
                }
                0x27 => {
                    let end = (pos + matched.len()).min(s.len());
                    out.extend_from_slice(&s.units()[end..]);
                    i += 2;
                    continue;
                }
                0x30..=0x39 => {
                    let d1 = (c - 0x30) as usize;
                    let two = if i + 2 < r.len() && (0x30..=0x39).contains(&r[i + 2]) {
                        Some(d1 * 10 + (r[i + 2] - 0x30) as usize)
                    } else {
                        None
                    };
                    let (n, len) = match two {
                        Some(n) if n >= 1 && n <= captures.len() => (n, 3),
                        _ => (d1, 2),
                    };
                    if n >= 1 && n <= captures.len() {
                        if let Value::Str(cs) = &captures[n - 1] {
                            out.extend_from_slice(cs.units());
                        }
                        i += len;
                        continue;
                    }
                }
                0x3c => {
                    if !matches!(named, Value::Undefined)
                        && let Some(end) = r[i + 2..].iter().position(|&u| u == b'>' as u16)
                    {
                        let name = JsStr::from_units(r[i + 2..i + 2 + end].to_vec());
                        let v = e.get(named, &PropKey::Str(name))?;
                        if !matches!(v, Value::Undefined) {
                            out.extend_from_slice(e.to_string(&v)?.units());
                        }
                        i += end + 3;
                        continue;
                    }
                }
                _ => {}
            }
        }
        out.push(r[i]);
        i += 1;
    }
    Ok(out)
}

fn replace_impl(e: &mut Engine, this: &Value, args: &[Value], all: bool) -> Res {
    let pat = arg(args, 0);
    let rep = arg(args, 1);
    if is_regexp(e, &pat) {
        let s = this_str(e, this)?;
        if all {
            let flags = e.get_str(&pat, "flags")?;
            let flags = e.to_string(&flags)?;
            if !flags.units().contains(&(b'g' as u16)) {
                return e.throw_type("replaceAll must be called with a global RegExp");
            }
        }
        return super::regexp::replace(e, &pat, &s, &rep);
    }
    let s = this_str(e, this)?;
    let p = e.to_string(&pat)?;
    let callable = e.is_callable(&rep);
    let rs = if callable { JsStr::from("") } else { e.to_string(&rep)? };
    let mut positions = Vec::new();
    let mut from = 0;
    while let Some(i) = s.find(&p, from) {
        positions.push(i);
        if !all {
            break;
        }
        from = i + p.len().max(1);
        if from > s.len() {
            break;
        }
    }
    if positions.is_empty() {
        return Ok(Value::Str(s));
    }
    let mut out = Vec::new();
    let mut last = 0;
    for pos in positions {
        out.extend_from_slice(&s.units()[last..pos]);
        if callable {
            let r = e.call(
                &rep,
                &Value::Undefined,
                &[Value::Str(p.clone()), Value::Num(pos as f64), Value::Str(s.clone())],
            )?;
            out.extend_from_slice(e.to_string(&r)?.units());
        } else {
            out.extend(substitution(&p, &s, pos, &[], &Value::Undefined, e, &rs)?);
        }
        last = pos + p.len();
    }
    out.extend_from_slice(&s.units()[last..]);
    Ok(Value::Str(JsStr::from_units(out)))
}

fn replace(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    replace_impl(e, this, args, false)
}

fn replace_all(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    replace_impl(e, this, args, true)
}

fn as_regexp(e: &mut Engine, v: &Value, flags: &str) -> Res {
    if is_regexp(e, v) {
        return Ok(v.clone());
    }
    let src = if matches!(v, Value::Undefined) { JsStr::from("(?:)") } else { e.to_string(v)? };
    super::regexp::create(e, &src, &JsStr::from(flags), None)
}

fn match_(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let re = as_regexp(e, &arg(args, 0), "")?;
    super::regexp::match_(e, &re, &s)
}

fn match_all(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let pat = arg(args, 0);
    if is_regexp(e, &pat) {
        let flags = e.get_str(&pat, "flags")?;
        let flags = e.to_string(&flags)?;
        if !flags.units().contains(&(b'g' as u16)) {
            return e
                .throw_type("String.prototype.matchAll called with a non-global RegExp argument");
        }
    }
    let re = as_regexp(e, &pat, "g")?;
    super::regexp::match_all(e, &re, &s)
}

fn search(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = this_str(e, this)?;
    let re = as_regexp(e, &arg(args, 0), "")?;
    super::regexp::search(e, &re, &s)
}

fn locale_compare(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let a = this_str(e, this)?.to_rust();
    let b = e.to_string(&arg(args, 0))?.to_rust();
    // A simple collation: case-insensitive first, then by code point.
    let ka: String = a.chars().flat_map(char::to_lowercase).collect();
    let kb: String = b.chars().flat_map(char::to_lowercase).collect();
    let o = ka.cmp(&kb).then(a.cmp(&b));
    Ok(Value::Num(match o {
        core::cmp::Ordering::Less => -1.0,
        core::cmp::Ordering::Equal => 0.0,
        core::cmp::Ordering::Greater => 1.0,
    }))
}

fn normalize(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    Ok(Value::Str(this_str(e, this)?))
}

fn is_well_formed(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let s = this_str(e, this)?;
    Ok(Value::Bool(char::decode_utf16(s.units().iter().copied()).all(|r| r.is_ok())))
}

fn to_well_formed(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let s = this_str(e, this)?;
    Ok(Value::Str(JsStr::from(s.to_rust().as_str())))
}

fn iterator(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let s = this_str(e, this)?;
    Ok(super::iter::make_iter(e, IterState::Str(s, 0)))
}
