//! Numbers to text and back (ECMA-262 Number::toString, StringToNumber).

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use crate::lexer::is_space;

pub fn parse_radix(digits: &str, radix: u32) -> f64 {
    let mut v = 0.0;
    for c in digits.chars() {
        if let Some(d) = c.to_digit(radix) {
            v = v * radix as f64 + d as f64;
        }
    }
    v
}

/// Shortest round-trip digits and the decimal point position `n`:
/// `x = 0.d1d2... * 10^n`.
fn shortest(x: f64) -> (Vec<u8>, i32) {
    let s = format!("{:e}", x);
    let (mant, exp) = s.split_once('e').unwrap_or((&s, "0"));
    let digits: Vec<u8> = mant.bytes().filter(u8::is_ascii_digit).collect();
    let exp: i32 = exp.parse().unwrap_or(0);
    (digits, exp + 1)
}

pub fn to_string(x: f64) -> String {
    if x.is_nan() {
        return "NaN".into();
    }
    if x == 0.0 {
        return "0".into();
    }
    if x.is_infinite() {
        return if x > 0.0 { "Infinity".into() } else { "-Infinity".into() };
    }
    if x < 0.0 {
        return format!("-{}", to_string(-x));
    }
    let (d, n) = shortest(x);
    let k = d.len() as i32;
    let ds = |a: usize, b: usize| String::from_utf8_lossy(&d[a..b]).into_owned();
    if k <= n && n <= 21 {
        let mut s = ds(0, d.len());
        for _ in 0..(n - k) {
            s.push('0');
        }
        s
    } else if 0 < n && n <= 21 {
        format!("{}.{}", ds(0, n as usize), ds(n as usize, d.len()))
    } else if -6 < n && n <= 0 {
        let mut s = String::from("0.");
        for _ in 0..(-n) {
            s.push('0');
        }
        s + &ds(0, d.len())
    } else {
        let e = n - 1;
        let sign = if e < 0 { '-' } else { '+' };
        if k == 1 {
            format!("{}e{}{}", ds(0, 1), sign, e.abs())
        } else {
            format!("{}.{}e{}{}", ds(0, 1), ds(1, d.len()), sign, e.abs())
        }
    }
}

pub fn to_string_radix(x: f64, radix: u32) -> String {
    if radix == 10 || !x.is_finite() {
        return to_string(x);
    }
    let neg = x < 0.0;
    let x = if neg { -x } else { x };
    let mut int = foddi_math::floor(x);
    let mut frac = x - int;
    let mut digits = Vec::new();
    if int == 0.0 {
        digits.push(b'0');
    }
    while int >= 1.0 {
        let d = foddi_math::fmod(int, radix as f64) as u32;
        digits.push(char::from_digit(d, radix).unwrap_or('0') as u8);
        int = foddi_math::floor(int / radix as f64);
    }
    digits.reverse();
    let mut s = String::from_utf8_lossy(&digits).into_owned();
    if frac > 0.0 {
        s.push('.');
        // Enough digits to tell neighbouring doubles apart, roughly.
        let mut n = 0;
        while frac > 0.0 && n < 52 {
            frac *= radix as f64;
            let d = foddi_math::floor(frac) as u32;
            s.push(char::from_digit(d, radix).unwrap_or('0'));
            frac -= d as f64;
            n += 1;
        }
    }
    if neg { format!("-{s}") } else { s }
}

/// StringToNumber: the conversion `Number("...")` and `+"..."` make.
pub fn from_string(s: &str) -> f64 {
    let t =
        s.trim_matches(|c: char| is_space(c) || matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}'));
    if t.is_empty() {
        return 0.0;
    }
    let lower = t.get(..2).map(|p| p.to_ascii_lowercase());
    for (p, r) in [("0x", 16), ("0o", 8), ("0b", 2)] {
        if lower.as_deref() == Some(p) {
            let rest = &t[2..];
            if rest.is_empty() || !rest.chars().all(|c| c.is_digit(r)) {
                return f64::NAN;
            }
            return parse_radix(rest, r);
        }
    }
    parse_decimal(t).unwrap_or(f64::NAN)
}

/// A StrDecimalLiteral: optional sign, digits, `.`, exponent, or Infinity.
fn parse_decimal(t: &str) -> Option<f64> {
    let (sign, body) = match t.as_bytes()[0] {
        b'+' => (1.0, &t[1..]),
        b'-' => (-1.0, &t[1..]),
        _ => (1.0, t),
    };
    if body == "Infinity" {
        return Some(sign * f64::INFINITY);
    }
    if body.is_empty()
        || !body
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'.' | b'e' | b'E' | b'+' | b'-'))
    {
        return None;
    }
    if !body.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    let mut b = String::from(body);
    if b.starts_with('.') {
        b.insert(0, '0');
    }
    b.parse::<f64>().ok().map(|v| sign * v)
}

/// The longest prefix that parseFloat accepts.
pub fn parse_float(s: &str) -> f64 {
    let t = s.trim_start_matches(|c: char| {
        is_space(c) || matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
    });
    let bytes = t.as_bytes();
    let mut i = 0;
    if i < bytes.len() && (bytes[i] == b'+' || bytes[i] == b'-') {
        i += 1;
    }
    if t[i..].starts_with("Infinity") {
        return if bytes.first() == Some(&b'-') { f64::NEG_INFINITY } else { f64::INFINITY };
    }
    let ds = i;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            i += 1;
        }
    }
    if !t[ds..i].bytes().any(|b| b.is_ascii_digit()) {
        return f64::NAN;
    }
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let es = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > es {
            i = j;
        }
    }
    parse_decimal(&t[..i]).unwrap_or(f64::NAN)
}

pub fn parse_int(s: &str, radix: i32) -> f64 {
    let t = s.trim_start_matches(|c: char| {
        is_space(c) || matches!(c, '\n' | '\r' | '\u{2028}' | '\u{2029}')
    });
    let (neg, mut t) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    let mut radix = radix;
    if radix == 0 {
        radix = 10;
        if t.starts_with("0x") || t.starts_with("0X") {
            radix = 16;
            t = &t[2..];
        }
    } else if radix == 16 && (t.starts_with("0x") || t.starts_with("0X")) {
        t = &t[2..];
    }
    if !(2..=36).contains(&radix) {
        return f64::NAN;
    }
    let end = t.find(|c: char| !c.is_digit(radix as u32)).unwrap_or(t.len());
    if end == 0 {
        return f64::NAN;
    }
    let v = if radix == 10 {
        t[..end].parse::<f64>().unwrap_or(f64::NAN)
    } else {
        parse_radix(&t[..end], radix as u32)
    };
    if neg { -v } else { v }
}

/// Number.prototype.toFixed for `0 <= f <= 100`.
pub fn to_fixed(x: f64, f: usize) -> String {
    if !x.is_finite() || x.abs() >= 1e21 {
        return to_string(x);
    }
    let s = format!("{:.*}", f, x);
    if s.starts_with('-') && s[1..].bytes().all(|b| b == b'0' || b == b'.') {
        s[1..].into()
    } else {
        s
    }
}

pub fn to_exponential(x: f64, f: Option<usize>) -> String {
    if !x.is_finite() {
        return to_string(x);
    }
    let s = match f {
        Some(f) => format!("{:.*e}", f, x),
        None => format!("{:e}", x),
    };
    // Rust writes `1.5e3` / `1.5e-3`; JavaScript writes `1.5e+3`.
    match s.split_once('e') {
        Some((m, e)) if !e.starts_with('-') => format!("{m}e+{e}"),
        _ => s,
    }
}

pub fn to_precision(x: f64, p: usize) -> String {
    if !x.is_finite() {
        return to_string(x);
    }
    if x == 0.0 {
        return if p > 1 { format!("0.{}", "0".repeat(p - 1)) } else { "0".into() };
    }
    let s = format!("{:.*e}", p - 1, x);
    let (m, e) = s.split_once('e').unwrap_or((&s, "0"));
    let e: i32 = e.parse().unwrap_or(0);
    if e < -6 || e >= p as i32 {
        return to_exponential(x, Some(p - 1));
    }
    let f = (p as i32 - 1 - e).max(0) as usize;
    let _ = m;
    format!("{:.*}", f, x)
}

/// ToInt32.
pub fn to_int32(x: f64) -> i32 {
    to_uint32(x) as i32
}

/// ToUint32.
pub fn to_uint32(x: f64) -> u32 {
    if !x.is_finite() || x == 0.0 {
        return 0;
    }
    if x.abs() < 2147483648.0 * 2.0 && x == foddi_math::trunc(x) {
        return if x < 0.0 { (x as i64) as u32 } else { x as u32 };
    }
    let t = foddi_math::trunc(x);
    let m = foddi_math::fmod(t, 4294967296.0);
    let m = if m < 0.0 { m + 4294967296.0 } else { m };
    m as u32
}
