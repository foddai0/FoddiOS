//! Properties of the global object (ECMA-262 19), `console` and
//! `queueMicrotask`.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::arg;
use crate::number;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Job, Res};

pub fn install(e: &mut Engine) {
    let g = e.global;
    e.put(g, "globalThis", Value::Obj(g), WC);
    e.put(g, "NaN", Value::Num(f64::NAN), 0);
    e.put(g, "Infinity", Value::Num(f64::INFINITY), 0);
    e.put(g, "undefined", Value::Undefined, 0);
    // Number.parseFloat and Number.parseInt are the same function objects.
    for name in ["parseFloat", "parseInt"] {
        let n = e.get_str(&Value::Obj(g), "Number").ok();
        if let Some(n) = n
            && let Ok(f) = e.get_str(&n, name)
        {
            e.put(g, name, f, WC);
        }
    }
    e.method(g, "isNaN", 1, is_nan);
    e.method(g, "isFinite", 1, is_finite);
    e.method(g, "encodeURIComponent", 1, encode_uri_component);
    e.method(g, "encodeURI", 1, encode_uri);
    e.method(g, "decodeURIComponent", 1, decode_uri_component);
    e.method(g, "decodeURI", 1, decode_uri);
    e.method(g, "escape", 1, escape);
    e.method(g, "unescape", 1, unescape);
    e.method(g, "eval", 1, global_eval);
    e.method(g, "queueMicrotask", 1, queue_microtask);
    let c = e.new_object();
    e.put(g, "console", Value::Obj(c), WC);
    for (name, f) in [
        ("log", console_log as NativeFn),
        ("info", console_info),
        ("debug", console_debug),
        ("warn", console_warn),
        ("error", console_error),
        ("trace", console_debug),
        ("dir", console_log),
        ("table", console_log),
        ("assert", console_assert),
        ("group", console_log),
        ("groupCollapsed", console_log),
        ("groupEnd", noop),
        ("time", noop),
        ("timeEnd", noop),
        ("count", noop),
    ] {
        e.method(c, name, 0, f);
    }
    let tag = e.sym.to_string_tag;
    e.put(c, PropKey::Sym(tag), Value::str("console"), CONFIGURABLE);
}

pub fn parse_float(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    Ok(Value::Num(number::parse_float(&s.to_rust())))
}

pub fn parse_int(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    let r = e.to_number(&arg(args, 1))?;
    let r = number::to_int32(r);
    Ok(Value::Num(number::parse_int(&s.to_rust(), r)))
}

fn is_nan(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let n = e.to_number(&arg(args, 0))?;
    Ok(Value::Bool(n.is_nan()))
}

fn is_finite(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let n = e.to_number(&arg(args, 0))?;
    Ok(Value::Bool(n.is_finite()))
}

// ---- URI handling (19.2.6) ----

const URI_RESERVED: &str = ";/?:@&=+$,#";
const URI_MARK: &str = "-_.!~*'()";

fn unescaped_component(c: u16) -> bool {
    c < 128 && {
        let b = c as u8;
        b.is_ascii_alphanumeric() || URI_MARK.as_bytes().contains(&b)
    }
}

fn unescaped_uri(c: u16) -> bool {
    unescaped_component(c) || (c < 128 && URI_RESERVED.as_bytes().contains(&(c as u8)))
}

fn hex(b: u8) -> [u16; 3] {
    const H: &[u8; 16] = b"0123456789ABCDEF";
    [b'%' as u16, H[(b >> 4) as usize] as u16, H[(b & 15) as usize] as u16]
}

fn encode(e: &mut Engine, s: &JsStr, keep: fn(u16) -> bool) -> Res {
    let u = s.units();
    let mut out = Vec::with_capacity(u.len());
    let mut i = 0;
    while i < u.len() {
        let c = u[i];
        if keep(c) {
            out.push(c);
            i += 1;
            continue;
        }
        let cp = if (0xD800..0xDC00).contains(&c) {
            match u.get(i + 1) {
                Some(&d) if (0xDC00..0xE000).contains(&d) => {
                    i += 1;
                    0x10000 + (((c as u32) - 0xD800) << 10) + ((d as u32) - 0xDC00)
                }
                _ => return Err(e.make_uri_error("URI malformed")),
            }
        } else if (0xDC00..0xE000).contains(&c) {
            return Err(e.make_uri_error("URI malformed"));
        } else {
            c as u32
        };
        i += 1;
        let ch = char::from_u32(cp).unwrap_or('\u{FFFD}');
        let mut buf = [0u8; 4];
        for b in ch.encode_utf8(&mut buf).bytes() {
            out.extend_from_slice(&hex(b));
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn hex_val(c: u16) -> Option<u8> {
    match c {
        0x30..=0x39 => Some((c - 0x30) as u8),
        0x41..=0x46 => Some((c - 0x41 + 10) as u8),
        0x61..=0x66 => Some((c - 0x61 + 10) as u8),
        _ => None,
    }
}

fn decode(e: &mut Engine, s: &JsStr, reserved: &str) -> Res {
    let u = s.units();
    let mut out = Vec::with_capacity(u.len());
    let mut i = 0;
    let byte_at = |i: usize| -> Option<u8> {
        if u.get(i) != Some(&(b'%' as u16)) {
            return None;
        }
        Some(hex_val(*u.get(i + 1)?)? << 4 | hex_val(*u.get(i + 2)?)?)
    };
    while i < u.len() {
        if u[i] != b'%' as u16 {
            out.push(u[i]);
            i += 1;
            continue;
        }
        let start = i;
        let Some(b) = byte_at(i) else { return Err(e.make_uri_error("URI malformed")) };
        i += 3;
        if b < 0x80 {
            if reserved.as_bytes().contains(&b) {
                out.extend_from_slice(&u[start..i]);
            } else {
                out.push(b as u16);
            }
            continue;
        }
        let n = match b {
            0xC0..=0xDF => 2,
            0xE0..=0xEF => 3,
            0xF0..=0xF7 => 4,
            _ => return Err(e.make_uri_error("URI malformed")),
        };
        let mut bytes = Vec::with_capacity(n);
        bytes.push(b);
        for _ in 1..n {
            match byte_at(i) {
                Some(c) if c & 0xC0 == 0x80 => bytes.push(c),
                _ => return Err(e.make_uri_error("URI malformed")),
            }
            i += 3;
        }
        let Ok(text) = core::str::from_utf8(&bytes) else {
            return Err(e.make_uri_error("URI malformed"));
        };
        for ch in text.chars() {
            let mut buf = [0u16; 2];
            out.extend_from_slice(ch.encode_utf16(&mut buf));
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn encode_uri_component(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    encode(e, &s, unescaped_component)
}

fn encode_uri(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    encode(e, &s, unescaped_uri)
}

fn decode_uri_component(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    decode(e, &s, "")
}

fn decode_uri(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    decode(e, &s, ";/?:@&=+$,#")
}

fn escape(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    const H: &[u8; 16] = b"0123456789ABCDEF";
    let mut out = Vec::new();
    for &c in s.units() {
        let keep =
            c < 128 && ((c as u8).is_ascii_alphanumeric() || b"@*_+-./".contains(&(c as u8)));
        if keep {
            out.push(c);
        } else if c < 256 {
            out.extend([b'%' as u16, H[(c >> 4) as usize] as u16, H[(c & 15) as usize] as u16]);
        } else {
            out.extend([b'%' as u16, b'u' as u16]);
            for sh in [12, 8, 4, 0] {
                out.push(H[((c >> sh) & 15) as usize] as u16);
            }
        }
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

fn unescape(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    let u = s.units();
    let mut out = Vec::new();
    let mut i = 0;
    let hexn = |from: usize, n: usize| -> Option<u16> {
        let mut v = 0u16;
        for k in 0..n {
            v = v << 4 | hex_val(*u.get(from + k)?)? as u16;
        }
        Some(v)
    };
    while i < u.len() {
        if u[i] == b'%' as u16 {
            if u.get(i + 1) == Some(&(b'u' as u16)) {
                if let Some(v) = hexn(i + 2, 4) {
                    out.push(v);
                    i += 6;
                    continue;
                }
            } else if let Some(v) = hexn(i + 1, 2) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(u[i]);
        i += 1;
    }
    Ok(Value::Str(JsStr::from_units(out)))
}

/// Indirect eval: runs the source as a global script.
fn global_eval(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let Value::Str(s) = arg(args, 0) else { return Ok(arg(args, 0)) };
    e.eval_script(&s.to_rust())
}

fn queue_microtask(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let f = arg(args, 0);
    if !e.is_callable(&f) {
        return e.throw_type("queueMicrotask: argument is not a function");
    }
    e.jobs.push_back(Job::Call(f));
    Ok(Value::Undefined)
}

// ---- console ----

/// A short readable form of a value, like a browser console shows.
pub fn inspect(e: &mut Engine, v: &Value, depth: u32, top: bool) -> String {
    match v {
        Value::Str(s) if top => s.to_rust(),
        Value::Str(s) => format!("'{}'", s.to_rust()),
        Value::Obj(o) => {
            let o = *o;
            match &e.obj(o).kind {
                Kind::Function(_) | Kind::Native { .. } | Kind::Bound { .. } => {
                    let n = e.get_str(v, "name").ok().map(|n| e.display(&n)).unwrap_or_default();
                    if n.is_empty() {
                        "[Function (anonymous)]".into()
                    } else {
                        format!("[Function: {n}]")
                    }
                }
                Kind::Error => {
                    let stack = e.get_str(v, "stack").ok();
                    match stack {
                        Some(Value::Str(s)) => s.to_rust(),
                        _ => e.display(v),
                    }
                }
                Kind::Array(items) => {
                    if depth > 2 {
                        return "[Array]".into();
                    }
                    let items: Vec<Value> = items.iter().take(100).cloned().collect();
                    let parts: Vec<String> =
                        items.iter().map(|x| inspect(e, x, depth + 1, false)).collect();
                    format!("[ {} ]", parts.join(", ")).replace("[  ]", "[]")
                }
                Kind::Date(_)
                | Kind::RegExp(_)
                | Kind::Promise(_)
                | Kind::Map(_)
                | Kind::Set(_)
                | Kind::Host(..) => match e.to_string(v) {
                    Ok(s) => s.to_rust(),
                    Err(_) => e.display(v),
                },
                _ => {
                    if depth > 2 {
                        return "[Object]".into();
                    }
                    let keys = e.own_enum_keys(o).unwrap_or_default();
                    let mut parts = Vec::new();
                    for k in keys.into_iter().take(100) {
                        let k = PropKey::Str(k);
                        let name = e.key_display(&k);
                        let val = e.get(v, &k).unwrap_or(Value::Undefined);
                        parts.push(format!("{name}: {}", inspect(e, &val, depth + 1, false)));
                    }
                    if parts.is_empty() {
                        "{}".into()
                    } else {
                        format!("{{ {} }}", parts.join(", "))
                    }
                }
            }
        }
        other => e.display(other),
    }
}

fn console_text(e: &mut Engine, args: &[Value]) -> String {
    let parts: Vec<String> = args.iter().map(|a| inspect(e, a, 0, true)).collect();
    parts.join(" ")
}

fn console_level(e: &mut Engine, level: &str, args: &[Value]) -> Res {
    let t = console_text(e, args);
    e.host.console(level, &t);
    Ok(Value::Undefined)
}

fn console_log(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    console_level(e, "log", args)
}

fn console_info(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    console_level(e, "info", args)
}

fn console_debug(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    console_level(e, "debug", args)
}

fn console_warn(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    console_level(e, "warn", args)
}

fn console_error(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    console_level(e, "error", args)
}

fn console_assert(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if arg(args, 0).truthy() {
        return Ok(Value::Undefined);
    }
    let mut t = String::from("Assertion failed");
    if args.len() > 1 {
        t.push_str(": ");
        t.push_str(&console_text(e, &args[1..]));
    }
    e.host.console("error", &t);
    Ok(Value::Undefined)
}

fn noop(_: &mut Engine, _: &Value, _: &[Value]) -> Res {
    Ok(Value::Undefined)
}
