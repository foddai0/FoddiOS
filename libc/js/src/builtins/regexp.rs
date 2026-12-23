//! `RegExp` objects (ECMA-262 22.2.4–22.2.9) and the regular expression
//! parts of the `String` methods.

use alloc::format;
use alloc::rc::Rc;
use alloc::vec::Vec;

use super::arg;
use crate::regexp::{Captures, Regex};
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

/// Matching steps one regular expression call may take.
const BUDGET: u64 = 20_000_000;

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Ordinary, "Object");
    e.intr.regexp_proto = Some(proto);
    let c = super::class(e, "RegExp", 2, regexp_ctor, proto);
    let sp = e.sym.species;
    e.getter(c, PropKey::Sym(sp), "[Symbol.species]", super::iter::return_this);
    e.method(proto, "exec", 1, exec);
    e.method(proto, "test", 1, test);
    e.method(proto, "toString", 0, to_string);
    e.method(proto, "compile", 2, compile);
    e.getter(proto, "source", "source", source);
    e.getter(proto, "flags", "flags", flags);
    for (name, f) in [
        ("global", get_global as NativeFn),
        ("ignoreCase", get_ignore_case),
        ("multiline", get_multiline),
        ("dotAll", get_dot_all),
        ("unicode", get_unicode),
        ("unicodeSets", get_unicode_sets),
        ("sticky", get_sticky),
        ("hasIndices", get_has_indices),
    ] {
        e.getter(proto, name, name, f);
    }
    let ma = e.sym.match_all;
    e.method_sym(proto, ma, "[Symbol.matchAll]", 1, proto_match_all);
}

/// Creates a RegExp object; `proto` defaults to `RegExp.prototype`.
pub fn create(e: &mut Engine, pattern: &JsStr, flags: &JsStr, proto: Option<ObjId>) -> Res {
    let re = match Regex::new(pattern.units(), &flags.to_rust()) {
        Ok(r) => r,
        Err(m) => return Err(e.syntax_error(&m)),
    };
    let proto = proto.or(e.intr.regexp_proto);
    let o = e.alloc(proto, Kind::RegExp(Rc::new(re)), "RegExp");
    e.put(o, "lastIndex", Value::Num(0.0), WRITABLE);
    Ok(Value::Obj(o))
}

fn regexp_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let pat = arg(args, 0);
    let fl = arg(args, 1);
    let nt = e.new_target.clone();
    if nt.is_nullish() {
        // RegExp(re) without new and flags returns re itself.
        if let Value::Obj(o) = &pat
            && matches!(e.obj(*o).kind, Kind::RegExp(_))
            && matches!(fl, Value::Undefined)
        {
            return Ok(pat);
        }
    }
    let (src, flags) = match &pat {
        Value::Obj(o) if matches!(e.obj(*o).kind, Kind::RegExp(_)) => {
            let Kind::RegExp(r) = &e.obj(*o).kind else { unreachable!() };
            let src = r.source.clone();
            let f = JsStr::from(r.flags.to_str().as_str());
            (src, if matches!(fl, Value::Undefined) { f } else { e.to_string(&fl)? })
        }
        _ => {
            let src =
                if matches!(pat, Value::Undefined) { JsStr::from("") } else { e.to_string(&pat)? };
            let f =
                if matches!(fl, Value::Undefined) { JsStr::from("") } else { e.to_string(&fl)? };
            (src, f)
        }
    };
    let proto = if nt.is_nullish() { None } else { e.proto_from_new_target(e.intr.regexp_proto)? };
    create(e, &src, &flags, proto)
}

fn this_re(e: &mut Engine, this: &Value, what: &str) -> Result<(ObjId, Rc<Regex>), Value> {
    if let Value::Obj(o) = this
        && let Kind::RegExp(r) = &e.obj(*o).kind
    {
        return Ok((*o, r.clone()));
    }
    e.throw_type(&format!("RegExp.prototype.{what} requires that 'this' be a RegExp object"))
}

fn compile(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, _) = this_re(e, this, "compile")?;
    let src = match arg(args, 0) {
        Value::Undefined => JsStr::from(""),
        v => e.to_string(&v)?,
    };
    let fl = match arg(args, 1) {
        Value::Undefined => JsStr::from(""),
        v => e.to_string(&v)?,
    };
    let re = match Regex::new(src.units(), &fl.to_rust()) {
        Ok(r) => r,
        Err(m) => return Err(e.syntax_error(&m)),
    };
    e.obj_mut(o).kind = Kind::RegExp(Rc::new(re));
    e.set_str(this, "lastIndex", Value::Num(0.0))?;
    Ok(this.clone())
}

/// Runs the regular expression at `from`; the captures on success.
pub fn run(e: &mut Engine, re: &Regex, s: &JsStr, from: usize) -> Result<Option<Captures>, Value> {
    let mut budget = BUDGET;
    match re.search(s.units(), from, &mut budget) {
        Ok(m) => {
            let used = BUDGET - budget;
            e.charge_steps(used / 16)?;
            Ok(m)
        }
        Err(_) => {
            Err(e.range_error("Regular expression is too complex (backtracking limit reached)"))
        }
    }
}

/// RegExpBuiltinExec: honours and updates `lastIndex` for `g` and `y`.
pub fn exec_raw(
    e: &mut Engine,
    o: ObjId,
    re: &Regex,
    s: &JsStr,
) -> Result<Option<Captures>, Value> {
    let ov = Value::Obj(o);
    let global = re.flags.global || re.flags.sticky;
    let mut last = 0usize;
    if global {
        let li = e.get_str(&ov, "lastIndex")?;
        let n = e.to_length(&li)?;
        if n > s.len() {
            e.set_str(&ov, "lastIndex", Value::Num(0.0))?;
            return Ok(None);
        }
        last = n;
    }
    let m = run(e, re, s, last)?;
    match &m {
        None => {
            if global {
                e.set_str(&ov, "lastIndex", Value::Num(0.0))?;
            }
        }
        Some(c) => {
            if global {
                let end = c[1].unwrap_or(0);
                e.set_str(&ov, "lastIndex", Value::Num(end as f64))?;
            }
        }
    }
    Ok(m)
}

fn cap_value(s: &JsStr, c: &Captures, g: usize) -> Value {
    match (c.get(g * 2).copied().flatten(), c.get(g * 2 + 1).copied().flatten()) {
        (Some(a), Some(b)) if b >= a => Value::Str(s.slice(a, b)),
        _ => Value::Undefined,
    }
}

fn groups_object(e: &mut Engine, re: &Regex, s: &JsStr, c: &Captures) -> Value {
    if re.names.is_empty() {
        return Value::Undefined;
    }
    let g = e.alloc(None, Kind::Ordinary, "Object");
    for (name, i) in &re.names {
        let v = cap_value(s, c, *i);
        e.put(g, PropKey::Str(name.clone()), v, WEC);
    }
    Value::Obj(g)
}

/// The array `exec` returns.
fn match_array(e: &mut Engine, re: &Regex, s: &JsStr, c: &Captures) -> Value {
    let items: Vec<Value> = (0..re.groups).map(|g| cap_value(s, c, g)).collect();
    let a = e.new_array(items);
    e.roots.push(Value::Obj(a));
    e.put(a, "index", Value::Num(c[0].unwrap_or(0) as f64), WEC);
    e.put(a, "input", Value::Str(s.clone()), WEC);
    let groups = groups_object(e, re, s, c);
    e.put(a, "groups", groups.clone(), WEC);
    if re.flags.has_indices {
        let pairs: Vec<Value> = (0..re.groups)
            .map(|g| match (c[g * 2], c[g * 2 + 1]) {
                (Some(x), Some(y)) => {
                    Value::Obj(e.new_array(alloc::vec![Value::Num(x as f64), Value::Num(y as f64)]))
                }
                _ => Value::Undefined,
            })
            .collect();
        e.roots.extend(pairs.iter().cloned());
        let ind = e.new_array(pairs.clone());
        if !re.names.is_empty() {
            let gi = e.alloc(None, Kind::Ordinary, "Object");
            for (name, i) in &re.names {
                e.put(gi, PropKey::Str(name.clone()), pairs[*i].clone(), WEC);
            }
            e.put(ind, "groups", Value::Obj(gi), WEC);
        } else {
            e.put(ind, "groups", Value::Undefined, WEC);
        }
        e.put(a, "indices", Value::Obj(ind), WEC);
    }
    Value::Obj(a)
}

fn exec(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, re) = this_re(e, this, "exec")?;
    let s = e.to_string(&arg(args, 0))?;
    match exec_raw(e, o, &re, &s)? {
        Some(c) => Ok(match_array(e, &re, &s, &c)),
        None => Ok(Value::Null),
    }
}

fn test(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, re) = this_re(e, this, "test")?;
    let s = e.to_string(&arg(args, 0))?;
    Ok(Value::Bool(exec_raw(e, o, &re, &s)?.is_some()))
}

/// The source as `toString` and `source` show it (`/` escaped, empty as `(?:)`).
fn escaped_source(re: &Regex) -> JsStr {
    let u = re.source.units();
    if u.is_empty() {
        return JsStr::from("(?:)");
    }
    let mut out = Vec::with_capacity(u.len());
    let mut in_class = false;
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        match c {
            0x5C => {
                out.push(c);
                if let Some(&n) = u.get(i + 1) {
                    out.push(n);
                    i += 1;
                }
            }
            0x5B => {
                in_class = true;
                out.push(c);
            }
            0x5D => {
                in_class = false;
                out.push(c);
            }
            0x2F if !in_class => out.extend([0x5C, 0x2F]),
            0x0A => out.extend([0x5C, b'n' as u16]),
            0x0D => out.extend([0x5C, b'r' as u16]),
            0x2028 => out.extend("\\u2028".encode_utf16()),
            0x2029 => out.extend("\\u2029".encode_utf16()),
            _ => out.push(c),
        }
        i += 1;
    }
    JsStr::from_units(out)
}

fn to_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if !matches!(this, Value::Obj(_)) {
        return e.throw_type("RegExp.prototype.toString requires that 'this' be an Object");
    }
    let src = e.get_str(this, "source")?;
    let src = e.to_string(&src)?;
    let fl = e.get_str(this, "flags")?;
    let fl = e.to_string(&fl)?;
    let mut out: Vec<u16> = Vec::new();
    out.push(0x2F);
    out.extend_from_slice(src.units());
    out.push(0x2F);
    out.extend_from_slice(fl.units());
    Ok(Value::Str(JsStr::from_units(out)))
}

fn source(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this
        && Some(*o) == e.intr.regexp_proto
    {
        return Ok(Value::str("(?:)"));
    }
    let (_, re) = this_re(e, this, "source")?;
    Ok(Value::Str(escaped_source(&re)))
}

fn flags(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    if let Value::Obj(o) = this {
        if let Kind::RegExp(r) = &e.obj(*o).kind {
            return Ok(Value::Str(JsStr::from(r.flags.to_str().as_str())));
        }
    } else {
        return e.throw_type("RegExp.prototype.flags getter called on non-object");
    }
    let mut s = alloc::string::String::new();
    for (name, c) in [
        ("hasIndices", 'd'),
        ("global", 'g'),
        ("ignoreCase", 'i'),
        ("multiline", 'm'),
        ("dotAll", 's'),
        ("unicode", 'u'),
        ("unicodeSets", 'v'),
        ("sticky", 'y'),
    ] {
        if e.get_str(this, name)?.truthy() {
            s.push(c);
        }
    }
    Ok(Value::Str(JsStr::from(s.as_str())))
}

fn flag_getter(
    e: &mut Engine,
    this: &Value,
    f: fn(&crate::regexp::Flags) -> bool,
    name: &str,
) -> Res {
    if let Value::Obj(o) = this {
        if let Kind::RegExp(r) = &e.obj(*o).kind {
            return Ok(Value::Bool(f(&r.flags)));
        }
        if Some(*o) == e.intr.regexp_proto {
            return Ok(Value::Undefined);
        }
    }
    e.throw_type(&format!("RegExp.prototype.{name} getter called on an incompatible receiver"))
}

fn get_global(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.global, "global")
}
fn get_ignore_case(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.ignore_case, "ignoreCase")
}
fn get_multiline(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.multiline, "multiline")
}
fn get_dot_all(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.dot_all, "dotAll")
}
fn get_unicode(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.unicode, "unicode")
}
fn get_unicode_sets(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.unicode_sets, "unicodeSets")
}
fn get_sticky(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.sticky, "sticky")
}
fn get_has_indices(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    flag_getter(e, this, |f| f.has_indices, "hasIndices")
}

/// The index after `i`, stepping over a surrogate pair in u-mode.
fn advance(s: &JsStr, i: usize, unicode: bool) -> usize {
    let u = s.units();
    if unicode
        && i + 1 < u.len()
        && (0xD800..0xDC00).contains(&u[i])
        && (0xDC00..0xE000).contains(&u[i + 1])
    {
        i + 2
    } else {
        i + 1
    }
}

fn unicode_of(re: &Regex) -> bool {
    re.flags.unicode || re.flags.unicode_sets
}

/// All matches of a global expression from 0 (lastIndex ends at 0).
fn all_matches(e: &mut Engine, o: ObjId, re: &Regex, s: &JsStr) -> Result<Vec<Captures>, Value> {
    let mut out = Vec::new();
    let mut from = 0;
    while from <= s.len() {
        let m = if re.flags.sticky {
            let mut budget = BUDGET;
            re.match_at(s.units(), from, &mut budget).map_err(|_| {
                e.range_error("Regular expression is too complex (backtracking limit reached)")
            })?
        } else {
            run(e, re, s, from)?
        };
        let Some(c) = m else { break };
        let (a, b) = (c[0].unwrap_or(0), c[1].unwrap_or(0));
        from = if b == a { advance(s, b, unicode_of(re)) } else { b };
        out.push(c);
        if out.len() > 10_000_000 {
            return Err(e.range_error("Too many matches"));
        }
    }
    e.set_str(&Value::Obj(o), "lastIndex", Value::Num(0.0))?;
    Ok(out)
}

pub fn match_(e: &mut Engine, rv: &Value, s: &JsStr) -> Res {
    let (o, re) = this_re(e, rv, "[Symbol.match]")?;
    if !re.flags.global {
        return match exec_raw(e, o, &re, s)? {
            Some(c) => Ok(match_array(e, &re, s, &c)),
            None => Ok(Value::Null),
        };
    }
    let all = all_matches(e, o, &re, s)?;
    if all.is_empty() {
        return Ok(Value::Null);
    }
    let items: Vec<Value> = all.iter().map(|c| cap_value(s, c, 0)).collect();
    Ok(Value::Obj(e.new_array(items)))
}

fn proto_match_all(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    match_all(e, this, &s)
}

pub fn match_all(e: &mut Engine, rv: &Value, s: &JsStr) -> Res {
    let (o, re) = this_re(e, rv, "[Symbol.matchAll]")?;
    let caps = if re.flags.global {
        all_matches(e, o, &re, s)?
    } else {
        run(e, &re, s, 0)?.into_iter().collect()
    };
    let mut items = Vec::with_capacity(caps.len());
    for c in &caps {
        let m = match_array(e, &re, s, c);
        e.roots.push(m.clone());
        items.push(m);
    }
    let a = e.new_array(items);
    let values = e.intr.array_values.map(Value::Obj).unwrap_or(Value::Undefined);
    e.call(&values, &Value::Obj(a), &[])
}

pub fn search(e: &mut Engine, rv: &Value, s: &JsStr) -> Res {
    let (_, re) = this_re(e, rv, "[Symbol.search]")?;
    let m = if re.flags.sticky {
        let mut budget = BUDGET;
        re.match_at(s.units(), 0, &mut budget).map_err(|_| {
            e.range_error("Regular expression is too complex (backtracking limit reached)")
        })?
    } else {
        run(e, &re, s, 0)?
    };
    Ok(Value::Num(m.and_then(|c| c[0]).map(|i| i as f64).unwrap_or(-1.0)))
}

pub fn replace(e: &mut Engine, rv: &Value, s: &JsStr, rep: &Value) -> Res {
    let (o, re) = this_re(e, rv, "[Symbol.replace]")?;
    let callable = e.is_callable(rep);
    let rs = if callable { JsStr::from("") } else { e.to_string(rep)? };
    let found: Vec<Captures> = if re.flags.global {
        all_matches(e, o, &re, s)?
    } else {
        exec_raw(e, o, &re, s)?.into_iter().collect()
    };
    if found.is_empty() {
        return Ok(Value::Str(s.clone()));
    }
    let mut out: Vec<u16> = Vec::new();
    let mut last = 0;
    for c in found {
        let (a, b) = (c[0].unwrap_or(0), c[1].unwrap_or(0));
        let matched = s.slice(a, b);
        let caps: Vec<Value> = (1..re.groups).map(|g| cap_value(s, &c, g)).collect();
        let groups = groups_object(e, &re, s, &c);
        if a >= last {
            out.extend_from_slice(&s.units()[last..a]);
        }
        if callable {
            let mut args = Vec::with_capacity(caps.len() + 4);
            args.push(Value::Str(matched.clone()));
            args.extend(caps.iter().cloned());
            args.push(Value::Num(a as f64));
            args.push(Value::Str(s.clone()));
            if !matches!(groups, Value::Undefined) {
                args.push(groups.clone());
            }
            let r = e.call(rep, &Value::Undefined, &args)?;
            let r = e.to_string(&r)?;
            out.extend_from_slice(r.units());
        } else {
            let r = super::string::substitution(&matched, s, a, &caps, &groups, e, &rs)?;
            out.extend(r);
        }
        last = last.max(b);
        if out.len() > (1 << 29) {
            return Err(e.range_error("Invalid string length"));
        }
    }
    if last < s.len() {
        out.extend_from_slice(&s.units()[last..]);
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

pub fn split(e: &mut Engine, rv: &Value, s: &JsStr, limit: &Value) -> Res {
    let (_, re) = this_re(e, rv, "[Symbol.split]")?;
    let lim = if matches!(limit, Value::Undefined) {
        u32::MAX
    } else {
        crate::number::to_uint32(e.to_number(limit)?)
    };
    let mut out = Vec::new();
    if lim == 0 {
        return Ok(Value::Obj(e.new_array(out)));
    }
    let size = s.len();
    let mut budget = BUDGET;
    if size == 0 {
        let m = re.match_at(s.units(), 0, &mut budget).map_err(|_| {
            e.range_error("Regular expression is too complex (backtracking limit reached)")
        })?;
        if m.is_none() {
            out.push(Value::Str(s.clone()));
        }
        return Ok(Value::Obj(e.new_array(out)));
    }
    let uni = unicode_of(&re);
    let mut p = 0;
    let mut q = 0;
    while q < size {
        // Split ignores `y` and `g`: search from q.
        let m = re.search_any(s.units(), q, &mut budget).map_err(|_| {
            e.range_error("Regular expression is too complex (backtracking limit reached)")
        })?;
        let Some(c) = m else { break };
        let (a, b) = (c[0].unwrap_or(0), c[1].unwrap_or(0));
        if a >= size {
            break;
        }
        if b == p {
            q = advance(s, a.max(q), uni);
            continue;
        }
        out.push(Value::Str(s.slice(p, a)));
        if out.len() as u32 == lim {
            return Ok(Value::Obj(e.new_array(out)));
        }
        for g in 1..re.groups {
            out.push(cap_value(s, &c, g));
            if out.len() as u32 == lim {
                return Ok(Value::Obj(e.new_array(out)));
            }
        }
        p = b;
        q = if b == a { advance(s, b, uni) } else { b };
    }
    out.push(Value::Str(s.slice(p, size)));
    Ok(Value::Obj(e.new_array(out)))
}
