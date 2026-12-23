//! `JSON.parse` and `JSON.stringify` (ECMA-262 clause 25.5, RFC 8259).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::arg;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};

pub fn install(e: &mut Engine) {
    let o = e.new_object();
    let g = e.global;
    e.put(g, "JSON", Value::Obj(o), WC);
    e.method(o, "parse", 2, parse);
    e.method(o, "stringify", 3, stringify);
    let tag = e.sym.to_string_tag;
    e.put(o, PropKey::Sym(tag), Value::str("JSON"), CONFIGURABLE);
}

struct P<'a> {
    s: &'a [u16],
    i: usize,
}

impl P<'_> {
    fn ws(&mut self) {
        while self.i < self.s.len() && matches!(self.s[self.i], 0x20 | 0x09 | 0x0a | 0x0d) {
            self.i += 1;
        }
    }

    fn peek(&self) -> u16 {
        *self.s.get(self.i).unwrap_or(&0)
    }

    fn err(&self, e: &mut Engine) -> Value {
        let msg = if self.i >= self.s.len() {
            String::from("Unexpected end of JSON input")
        } else {
            format!("Unexpected token in JSON at position {}", self.i)
        };
        e.syntax_error(&msg)
    }

    fn value(&mut self, e: &mut Engine, depth: usize) -> Res {
        if depth > 512 {
            return Err(e.range_error("JSON nested too deeply"));
        }
        self.ws();
        match self.peek() {
            0x7b => {
                self.i += 1;
                let o = e.new_object();
                e.roots.push(Value::Obj(o));
                self.ws();
                if self.peek() == 0x7d {
                    self.i += 1;
                    return Ok(Value::Obj(o));
                }
                loop {
                    self.ws();
                    if self.peek() != 0x22 {
                        return Err(self.err(e));
                    }
                    let k = self.string(e)?;
                    self.ws();
                    if self.peek() != 0x3a {
                        return Err(self.err(e));
                    }
                    self.i += 1;
                    let v = self.value(e, depth + 1)?;
                    if let Some(i) = k.as_index() {
                        let _ = i;
                    }
                    e.obj_mut(o).props.insert(PropKey::Str(k), Prop::data(v, WEC));
                    self.ws();
                    match self.peek() {
                        0x2c => self.i += 1,
                        0x7d => {
                            self.i += 1;
                            return Ok(Value::Obj(o));
                        }
                        _ => return Err(self.err(e)),
                    }
                }
            }
            0x5b => {
                self.i += 1;
                let a = e.new_array(Vec::new());
                e.roots.push(Value::Obj(a));
                self.ws();
                if self.peek() == 0x5d {
                    self.i += 1;
                    return Ok(Value::Obj(a));
                }
                loop {
                    let v = self.value(e, depth + 1)?;
                    if let Kind::Array(items) = &mut e.obj_mut(a).kind {
                        items.push(v);
                    }
                    self.ws();
                    match self.peek() {
                        0x2c => self.i += 1,
                        0x5d => {
                            self.i += 1;
                            return Ok(Value::Obj(a));
                        }
                        _ => return Err(self.err(e)),
                    }
                }
            }
            0x22 => Ok(Value::Str(self.string(e)?)),
            0x74 => self.word(e, "true", Value::Bool(true)),
            0x66 => self.word(e, "false", Value::Bool(false)),
            0x6e => self.word(e, "null", Value::Null),
            c if c == b'-' as u16 || (b'0' as u16..=b'9' as u16).contains(&c) => self.number(e),
            _ => Err(self.err(e)),
        }
    }

    fn word(&mut self, e: &mut Engine, w: &str, v: Value) -> Res {
        for b in w.bytes() {
            if self.peek() != b as u16 {
                return Err(self.err(e));
            }
            self.i += 1;
        }
        Ok(v)
    }

    fn number(&mut self, e: &mut Engine) -> Res {
        let start = self.i;
        let digit = |c: u16| (b'0' as u16..=b'9' as u16).contains(&c);
        if self.peek() == b'-' as u16 {
            self.i += 1;
        }
        if self.peek() == b'0' as u16 {
            self.i += 1;
        } else if digit(self.peek()) {
            while digit(self.peek()) {
                self.i += 1;
            }
        } else {
            return Err(self.err(e));
        }
        if self.peek() == b'.' as u16 {
            self.i += 1;
            if !digit(self.peek()) {
                return Err(self.err(e));
            }
            while digit(self.peek()) {
                self.i += 1;
            }
        }
        if self.peek() == b'e' as u16 || self.peek() == b'E' as u16 {
            self.i += 1;
            if self.peek() == b'+' as u16 || self.peek() == b'-' as u16 {
                self.i += 1;
            }
            if !digit(self.peek()) {
                return Err(self.err(e));
            }
            while digit(self.peek()) {
                self.i += 1;
            }
        }
        let t: String = self.s[start..self.i].iter().map(|&u| u as u8 as char).collect();
        Ok(Value::Num(t.parse::<f64>().unwrap_or(f64::NAN)))
    }

    fn string(&mut self, e: &mut Engine) -> Result<JsStr, Value> {
        self.i += 1;
        let mut out = Vec::new();
        loop {
            let Some(&c) = self.s.get(self.i) else { return Err(self.err(e)) };
            self.i += 1;
            match c {
                0x22 => return Ok(JsStr::from_units(out)),
                0x5c => {
                    let Some(&d) = self.s.get(self.i) else { return Err(self.err(e)) };
                    self.i += 1;
                    out.push(match d {
                        0x22 => 0x22,
                        0x5c => 0x5c,
                        0x2f => 0x2f,
                        0x62 => 8,
                        0x66 => 12,
                        0x6e => 10,
                        0x72 => 13,
                        0x74 => 9,
                        0x75 => {
                            let mut v = 0u16;
                            for _ in 0..4 {
                                let Some(h) = self
                                    .s
                                    .get(self.i)
                                    .and_then(|&h| char::from_u32(h as u32))
                                    .and_then(|h| h.to_digit(16))
                                else {
                                    return Err(self.err(e));
                                };
                                v = v * 16 + h as u16;
                                self.i += 1;
                            }
                            v
                        }
                        _ => return Err(self.err(e)),
                    });
                }
                c if c < 0x20 => return Err(self.err(e)),
                c => out.push(c),
            }
        }
    }
}

fn parse(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let text = e.to_string(&arg(args, 0))?;
    let mut p = P { s: text.units(), i: 0 };
    let v = p.value(e, 0)?;
    p.ws();
    if p.i < p.s.len() {
        return Err(p.err(e));
    }
    let reviver = arg(args, 1);
    if e.is_callable(&reviver) {
        let root = e.new_object();
        e.roots.push(Value::Obj(root));
        e.put(root, "", v, WEC);
        return revive(e, &reviver, root, PropKey::from(""), 0);
    }
    Ok(v)
}

fn revive(e: &mut Engine, reviver: &Value, holder: ObjId, key: PropKey, depth: usize) -> Res {
    if depth > 512 {
        return Err(e.range_error("JSON nested too deeply"));
    }
    let val = e.get(&Value::Obj(holder), &key)?;
    if let Value::Obj(o) = val {
        let keys: Vec<PropKey> = if e.is_array(&val) {
            let n = match &e.obj(o).kind {
                Kind::Array(v) => v.len(),
                _ => 0,
            };
            (0..n).map(super::index_key).collect()
        } else {
            e.own_enum_keys(o)?.into_iter().map(PropKey::Str).collect()
        };
        for k in keys {
            let nv = revive(e, reviver, o, k.clone(), depth + 1)?;
            if matches!(nv, Value::Undefined) {
                e.delete(o, &k)?;
            } else {
                e.define_prop(o, k, Prop::data(nv, WEC))?;
            }
        }
    }
    let ks = match &key {
        PropKey::Str(s) => Value::Str(s.clone()),
        PropKey::Sym(s) => Value::Sym(*s),
    };
    e.call(reviver, &Value::Obj(holder), &[ks, val])
}

pub fn quote(s: &JsStr, out: &mut Vec<u16>) {
    out.push(0x22);
    let u = s.units();
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        match c {
            0x22 => out.extend_from_slice(&[0x5c, 0x22]),
            0x5c => out.extend_from_slice(&[0x5c, 0x5c]),
            8 => out.extend_from_slice(&[0x5c, b'b' as u16]),
            12 => out.extend_from_slice(&[0x5c, b'f' as u16]),
            10 => out.extend_from_slice(&[0x5c, b'n' as u16]),
            13 => out.extend_from_slice(&[0x5c, b'r' as u16]),
            9 => out.extend_from_slice(&[0x5c, b't' as u16]),
            c if c < 0x20 || (0xd800..0xe000).contains(&c) => {
                // Lone surrogates are escaped; valid pairs are kept.
                if (0xd800..0xdc00).contains(&c)
                    && i + 1 < u.len()
                    && (0xdc00..0xe000).contains(&u[i + 1])
                {
                    out.push(c);
                    out.push(u[i + 1]);
                    i += 2;
                    continue;
                }
                let h = format!("\\u{:04x}", c);
                out.extend(h.encode_utf16());
            }
            c => out.push(c),
        }
        i += 1;
    }
    out.push(0x22);
}

struct S {
    replacer: Value,
    allow: Option<Vec<JsStr>>,
    gap: Vec<u16>,
    stack: Vec<ObjId>,
    out: Vec<u16>,
}

fn serialize(
    e: &mut Engine,
    st: &mut S,
    holder: &Value,
    key: &JsStr,
    indent: &[u16],
) -> Result<bool, Value> {
    let mut v = e.get(holder, &PropKey::Str(key.clone()))?;
    if matches!(v, Value::Obj(_)) {
        let tj = e.get_str(&v, "toJSON")?;
        if e.is_callable(&tj) {
            v = e.call(&tj, &v, &[Value::Str(key.clone())])?;
        }
    }
    if e.is_callable(&st.replacer) {
        let r = st.replacer.clone();
        v = e.call(&r, holder, &[Value::Str(key.clone()), v])?;
    }
    e.roots.push(v.clone());
    if let Value::Obj(o) = &v {
        match &e.obj(*o).kind {
            Kind::Number(_) => v = Value::Num(e.to_number(&v)?),
            Kind::String(_) => v = Value::Str(e.to_string(&v)?),
            Kind::Boolean(b) => v = Value::Bool(*b),
            _ => {}
        }
    }
    match &v {
        Value::Null => st.out.extend("null".encode_utf16()),
        Value::Bool(b) => st.out.extend(if *b { "true" } else { "false" }.encode_utf16()),
        Value::Str(s) => quote(s, &mut st.out),
        Value::Num(n) => {
            if n.is_finite() {
                st.out.extend(crate::number::to_string(*n).encode_utf16());
            } else {
                st.out.extend("null".encode_utf16());
            }
        }
        Value::Undefined | Value::Sym(_) => return Ok(false),
        Value::Obj(o) => {
            if e.is_callable(&v) {
                return Ok(false);
            }
            if st.stack.contains(o) {
                return e.throw_type("Converting circular structure to JSON");
            }
            if st.stack.len() > 512 {
                return Err(e.range_error("JSON nested too deeply"));
            }
            st.stack.push(*o);
            let mut inner = indent.to_vec();
            inner.extend_from_slice(&st.gap.clone());
            if e.is_array(&v) {
                let len = e.get_str(&v, "length")?;
                let n = e.to_length(&len)?;
                st.out.push(b'[' as u16);
                for i in 0..n {
                    if i > 0 {
                        st.out.push(b',' as u16);
                    }
                    if !st.gap.is_empty() {
                        st.out.push(10);
                        st.out.extend_from_slice(&inner);
                    }
                    let k = JsStr::from(format!("{i}").as_str());
                    if !serialize(e, st, &v, &k, &inner)? {
                        st.out.extend("null".encode_utf16());
                    }
                }
                if n > 0 && !st.gap.is_empty() {
                    st.out.push(10);
                    st.out.extend_from_slice(indent);
                }
                st.out.push(b']' as u16);
            } else {
                let keys = match &st.allow {
                    Some(a) => a.clone(),
                    None => e.own_enum_keys(*o)?,
                };
                st.out.push(b'{' as u16);
                let mut first = true;
                for k in keys {
                    let mark = st.out.len();
                    if !first {
                        st.out.push(b',' as u16);
                    }
                    if !st.gap.is_empty() {
                        st.out.push(10);
                        st.out.extend_from_slice(&inner);
                    }
                    quote(&k, &mut st.out);
                    st.out.push(b':' as u16);
                    if !st.gap.is_empty() {
                        st.out.push(b' ' as u16);
                    }
                    if serialize(e, st, &v, &k, &inner)? {
                        first = false;
                    } else {
                        st.out.truncate(mark);
                    }
                }
                if !first && !st.gap.is_empty() {
                    st.out.push(10);
                    st.out.extend_from_slice(indent);
                }
                st.out.push(b'}' as u16);
            }
            st.stack.pop();
        }
    }
    if st.out.len() > (1 << 29) {
        return Err(e.range_error("Invalid string length"));
    }
    Ok(true)
}

pub fn stringify_value(e: &mut Engine, v: &Value, replacer: &Value, space: &Value) -> Res {
    let mut allow = None;
    if e.is_array(replacer) {
        let items = super::list_from_array_like(e, replacer)?;
        let mut a: Vec<JsStr> = Vec::new();
        for it in items {
            let s = match &it {
                Value::Str(s) => Some(s.clone()),
                Value::Num(_) => Some(e.to_string(&it)?),
                Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Number(_) | Kind::String(_)) => {
                    Some(e.to_string(&it)?)
                }
                _ => None,
            };
            if let Some(s) = s
                && !a.contains(&s)
            {
                a.push(s);
            }
        }
        allow = Some(a);
    }
    let space = match space {
        Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Number(_)) => {
            Value::Num(e.to_number(space)?)
        }
        Value::Obj(o) if matches!(e.obj(*o).kind, Kind::String(_)) => {
            Value::Str(e.to_string(space)?)
        }
        v => v.clone(),
    };
    let gap: Vec<u16> = match &space {
        Value::Num(n) => alloc::vec![b' ' as u16; n.clamp(0.0, 10.0) as usize],
        Value::Str(s) => s.units()[..s.len().min(10)].to_vec(),
        _ => Vec::new(),
    };
    let mut st = S { replacer: replacer.clone(), allow, gap, stack: Vec::new(), out: Vec::new() };
    let holder = e.new_object();
    e.roots.push(Value::Obj(holder));
    e.put(holder, "", v.clone(), WEC);
    if serialize(e, &mut st, &Value::Obj(holder), &JsStr::from(""), &[])? {
        Ok(Value::Str(JsStr::from_units(st.out)))
    } else {
        Ok(Value::Undefined)
    }
}

fn stringify(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    stringify_value(e, &arg(args, 0), &arg(args, 1), &arg(args, 2))
}
