//! `Date` (ECMA-262 21.4): time values are milliseconds since the epoch
//! in UTC; local time uses the host's time zone offset.

use alloc::format;
use alloc::string::String;
use alloc::vec::Vec;

use super::arg;
use crate::str::JsStr;
use crate::value::*;
use crate::vm::{Engine, Res};
use foddi_math as m;

const MS_PER_DAY: f64 = 86_400_000.0;
const DAYS: [&str; 7] = ["Sun", "Mon", "Tue", "Wed", "Thu", "Fri", "Sat"];
const MONTHS: [&str; 12] =
    ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

pub fn install(e: &mut Engine) {
    let proto = super::new_proto(e, Kind::Ordinary, "Object");
    e.intr.date_proto = Some(proto);
    let c = super::class(e, "Date", 7, date_ctor, proto);
    e.method(c, "now", 0, now);
    e.method(c, "parse", 1, parse);
    e.method(c, "UTC", 7, utc);
    let getters: [(&str, NativeFn); 19] = [
        ("getTime", get_time),
        ("valueOf", get_time),
        ("getFullYear", |e, t, _| field(e, t, true, Field::Year)),
        ("getMonth", |e, t, _| field(e, t, true, Field::Month)),
        ("getDate", |e, t, _| field(e, t, true, Field::Date)),
        ("getDay", |e, t, _| field(e, t, true, Field::Day)),
        ("getHours", |e, t, _| field(e, t, true, Field::Hours)),
        ("getMinutes", |e, t, _| field(e, t, true, Field::Minutes)),
        ("getSeconds", |e, t, _| field(e, t, true, Field::Seconds)),
        ("getMilliseconds", |e, t, _| field(e, t, true, Field::Ms)),
        ("getUTCFullYear", |e, t, _| field(e, t, false, Field::Year)),
        ("getUTCMonth", |e, t, _| field(e, t, false, Field::Month)),
        ("getUTCDate", |e, t, _| field(e, t, false, Field::Date)),
        ("getUTCDay", |e, t, _| field(e, t, false, Field::Day)),
        ("getUTCHours", |e, t, _| field(e, t, false, Field::Hours)),
        ("getUTCMinutes", |e, t, _| field(e, t, false, Field::Minutes)),
        ("getUTCSeconds", |e, t, _| field(e, t, false, Field::Seconds)),
        ("getUTCMilliseconds", |e, t, _| field(e, t, false, Field::Ms)),
        ("getTimezoneOffset", timezone_offset),
    ];
    for (name, f) in getters {
        e.method(proto, name, 0, f);
    }
    e.method(proto, "getYear", 0, |e, t, _| {
        let y = field(e, t, true, Field::Year)?;
        Ok(match y {
            Value::Num(n) => Value::Num(n - 1900.0),
            v => v,
        })
    });
    let setters: [(&str, u32, NativeFn); 15] = [
        ("setTime", 1, set_time),
        ("setMilliseconds", 1, |e, t, a| set(e, t, a, true, Field::Ms)),
        ("setSeconds", 2, |e, t, a| set(e, t, a, true, Field::Seconds)),
        ("setMinutes", 3, |e, t, a| set(e, t, a, true, Field::Minutes)),
        ("setHours", 4, |e, t, a| set(e, t, a, true, Field::Hours)),
        ("setDate", 1, |e, t, a| set(e, t, a, true, Field::Date)),
        ("setMonth", 2, |e, t, a| set(e, t, a, true, Field::Month)),
        ("setFullYear", 3, |e, t, a| set(e, t, a, true, Field::Year)),
        ("setUTCMilliseconds", 1, |e, t, a| set(e, t, a, false, Field::Ms)),
        ("setUTCSeconds", 2, |e, t, a| set(e, t, a, false, Field::Seconds)),
        ("setUTCMinutes", 3, |e, t, a| set(e, t, a, false, Field::Minutes)),
        ("setUTCHours", 4, |e, t, a| set(e, t, a, false, Field::Hours)),
        ("setUTCDate", 1, |e, t, a| set(e, t, a, false, Field::Date)),
        ("setUTCMonth", 2, |e, t, a| set(e, t, a, false, Field::Month)),
        ("setUTCFullYear", 3, |e, t, a| set(e, t, a, false, Field::Year)),
    ];
    for (name, len, f) in setters {
        e.method(proto, name, len, f);
    }
    let strings: [(&str, NativeFn); 10] = [
        ("toISOString", to_iso_string),
        ("toJSON", to_json),
        ("toString", |e, t, _| fmt(e, t, Fmt::Full)),
        ("toDateString", |e, t, _| fmt(e, t, Fmt::Date)),
        ("toTimeString", |e, t, _| fmt(e, t, Fmt::Time)),
        ("toUTCString", |e, t, _| fmt(e, t, Fmt::Utc)),
        ("toGMTString", |e, t, _| fmt(e, t, Fmt::Utc)),
        ("toLocaleString", |e, t, _| fmt(e, t, Fmt::Locale)),
        ("toLocaleDateString", |e, t, _| fmt(e, t, Fmt::LocaleDate)),
        ("toLocaleTimeString", |e, t, _| fmt(e, t, Fmt::LocaleTime)),
    ];
    for (name, f) in strings {
        e.method(proto, name, 0, f);
    }
    let tp = e.sym.to_primitive;
    let f = e.native("[Symbol.toPrimitive]", 1, to_primitive);
    e.put(proto, PropKey::Sym(tp), Value::Obj(f), CONFIGURABLE);
}

// ---- the spec's day arithmetic (21.4.1) ----

fn day(t: f64) -> f64 {
    m::floor(t / MS_PER_DAY)
}

fn time_within_day(t: f64) -> f64 {
    let r = m::fmod(t, MS_PER_DAY);
    if r < 0.0 { r + MS_PER_DAY } else { r }
}

fn days_in_year(y: f64) -> f64 {
    if m::fmod(y, 4.0) != 0.0 {
        365.0
    } else if m::fmod(y, 100.0) != 0.0 {
        366.0
    } else if m::fmod(y, 400.0) != 0.0 {
        365.0
    } else {
        366.0
    }
}

fn day_from_year(y: f64) -> f64 {
    365.0 * (y - 1970.0) + m::floor((y - 1969.0) / 4.0) - m::floor((y - 1901.0) / 100.0)
        + m::floor((y - 1601.0) / 400.0)
}

fn year_from_time(t: f64) -> f64 {
    let d = day(t);
    let mut y = m::floor(d / 365.2425) + 1970.0;
    while day_from_year(y) > d {
        y -= 1.0;
    }
    while day_from_year(y + 1.0) <= d {
        y += 1.0;
    }
    y
}

fn in_leap(t: f64) -> bool {
    days_in_year(year_from_time(t)) == 366.0
}

fn day_within_year(t: f64) -> f64 {
    day(t) - day_from_year(year_from_time(t))
}

/// Cumulative days before each month (non-leap).
const CUM: [f64; 13] =
    [0.0, 31.0, 59.0, 90.0, 120.0, 151.0, 181.0, 212.0, 243.0, 273.0, 304.0, 334.0, 365.0];

fn month_start(mo: usize, leap: bool) -> f64 {
    CUM[mo] + if leap && mo >= 2 { 1.0 } else { 0.0 }
}

fn month_from_time(t: f64) -> f64 {
    let d = day_within_year(t);
    let leap = in_leap(t);
    for mo in 0..12 {
        if d < month_start(mo + 1, leap) {
            return mo as f64;
        }
    }
    11.0
}

fn date_from_time(t: f64) -> f64 {
    let d = day_within_year(t);
    let mo = month_from_time(t) as usize;
    d - month_start(mo, in_leap(t)) + 1.0
}

fn week_day(t: f64) -> f64 {
    let r = m::fmod(day(t) + 4.0, 7.0);
    if r < 0.0 { r + 7.0 } else { r }
}

fn hour_from_time(t: f64) -> f64 {
    m::floor(time_within_day(t) / 3_600_000.0)
}

fn min_from_time(t: f64) -> f64 {
    m::fmod(m::floor(time_within_day(t) / 60_000.0), 60.0)
}

fn sec_from_time(t: f64) -> f64 {
    m::fmod(m::floor(time_within_day(t) / 1000.0), 60.0)
}

fn ms_from_time(t: f64) -> f64 {
    m::fmod(time_within_day(t), 1000.0)
}

fn to_int(x: f64) -> f64 {
    if x.is_nan() { 0.0 } else { m::trunc(x) }
}

pub fn make_time(h: f64, mi: f64, s: f64, ms: f64) -> f64 {
    if !(h.is_finite() && mi.is_finite() && s.is_finite() && ms.is_finite()) {
        return f64::NAN;
    }
    to_int(h) * 3_600_000.0 + to_int(mi) * 60_000.0 + to_int(s) * 1000.0 + to_int(ms)
}

pub fn make_day(y: f64, mo: f64, d: f64) -> f64 {
    if !(y.is_finite() && mo.is_finite() && d.is_finite()) {
        return f64::NAN;
    }
    let (y, mo, d) = (to_int(y), to_int(mo), to_int(d));
    let ym = y + m::floor(mo / 12.0);
    if ym.abs() > 400_000.0 {
        return f64::NAN;
    }
    let mn = m::fmod(m::fmod(mo, 12.0) + 12.0, 12.0);
    let leap = days_in_year(ym) == 366.0;
    day_from_year(ym) + month_start(mn as usize, leap) + d - 1.0
}

pub fn make_date(day: f64, time: f64) -> f64 {
    if !(day.is_finite() && time.is_finite()) {
        return f64::NAN;
    }
    let tv = day * MS_PER_DAY + time;
    if !tv.is_finite() { f64::NAN } else { tv }
}

pub fn time_clip(t: f64) -> f64 {
    if !t.is_finite() || t.abs() > 8.64e15 {
        return f64::NAN;
    }
    to_int(t) + 0.0
}

fn offset_ms(e: &mut Engine, utc: f64) -> f64 {
    if !utc.is_finite() {
        return 0.0;
    }
    e.host.tz_offset_minutes(utc) as f64 * 60_000.0
}

fn local(e: &mut Engine, t: f64) -> f64 {
    t + offset_ms(e, t)
}

fn utc_of_local(e: &mut Engine, t: f64) -> f64 {
    // The offset at the guessed instant (good enough around DST changes).
    let guess = t - offset_ms(e, t);
    t - offset_ms(e, guess)
}

// ---- the object ----

fn this_time(e: &mut Engine, this: &Value) -> Result<(ObjId, f64), Value> {
    if let Value::Obj(o) = this
        && let Kind::Date(t) = e.obj(*o).kind
    {
        return Ok((*o, t));
    }
    e.throw_type("this is not a Date object.")
}

fn set_value(e: &mut Engine, o: ObjId, t: f64) {
    e.obj_mut(o).kind = Kind::Date(t);
}

fn date_ctor(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let nt = e.new_target.clone();
    if nt.is_nullish() {
        let t = e.host.now();
        return fmt_time(e, t, Fmt::Full);
    }
    let tv = match args.len() {
        0 => time_clip(e.host.now()),
        1 => {
            let v = &args[0];
            let t = match v {
                Value::Obj(o) if matches!(e.obj(*o).kind, Kind::Date(_)) => {
                    let Kind::Date(t) = e.obj(*o).kind else { unreachable!() };
                    t
                }
                _ => {
                    let p = e.to_primitive(v, "default")?;
                    match p {
                        Value::Str(s) => parse_date(e, &s.to_rust()),
                        other => e.to_number(&other)?,
                    }
                }
            };
            time_clip(t)
        }
        _ => {
            let t = from_components(e, args)?;
            time_clip(utc_of_local(e, t))
        }
    };
    let proto = e.proto_from_new_target(e.intr.date_proto)?;
    Ok(Value::Obj(e.alloc(proto, Kind::Date(tv), "Date")))
}

/// Year, month[, date, hours, minutes, seconds, ms] as a time value (no zone).
fn from_components(e: &mut Engine, args: &[Value]) -> Result<f64, Value> {
    let mut n = [f64::NAN, 0.0, 1.0, 0.0, 0.0, 0.0, 0.0];
    for (i, a) in args.iter().take(7).enumerate() {
        n[i] = e.to_number(a)?;
    }
    let mut y = n[0];
    if y.is_finite() {
        let yi = to_int(y);
        if (0.0..=99.0).contains(&yi) {
            y = 1900.0 + yi;
        }
    }
    Ok(make_date(make_day(y, n[1], n[2]), make_time(n[3], n[4], n[5], n[6])))
}

fn now(e: &mut Engine, _: &Value, _: &[Value]) -> Res {
    let t = e.host.now();
    Ok(Value::Num(m::floor(t)))
}

fn parse(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    let s = e.to_string(&arg(args, 0))?;
    let t = parse_date(e, &s.to_rust());
    Ok(Value::Num(time_clip(t)))
}

fn utc(e: &mut Engine, _: &Value, args: &[Value]) -> Res {
    if args.is_empty() {
        return Ok(Value::Num(f64::NAN));
    }
    let t = from_components(e, args)?;
    Ok(Value::Num(time_clip(t)))
}

fn get_time(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, t) = this_time(e, this)?;
    Ok(Value::Num(t))
}

#[derive(Clone, Copy, PartialEq)]
enum Field {
    Year,
    Month,
    Date,
    Day,
    Hours,
    Minutes,
    Seconds,
    Ms,
}

fn field(e: &mut Engine, this: &Value, is_local: bool, f: Field) -> Res {
    let (_, t) = this_time(e, this)?;
    if t.is_nan() {
        return Ok(Value::Num(f64::NAN));
    }
    let t = if is_local { local(e, t) } else { t };
    Ok(Value::Num(match f {
        Field::Year => year_from_time(t),
        Field::Month => month_from_time(t),
        Field::Date => date_from_time(t),
        Field::Day => week_day(t),
        Field::Hours => hour_from_time(t),
        Field::Minutes => min_from_time(t),
        Field::Seconds => sec_from_time(t),
        Field::Ms => ms_from_time(t),
    }))
}

fn timezone_offset(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, t) = this_time(e, this)?;
    if t.is_nan() {
        return Ok(Value::Num(f64::NAN));
    }
    Ok(Value::Num(-offset_ms(e, t) / 60_000.0))
}

fn set_time(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    let (o, _) = this_time(e, this)?;
    let t = e.to_number(&arg(args, 0))?;
    let t = time_clip(t);
    set_value(e, o, t);
    Ok(Value::Num(t))
}

fn set(e: &mut Engine, this: &Value, args: &[Value], is_local: bool, f: Field) -> Res {
    let (o, t0) = this_time(e, this)?;
    let mut nums = Vec::with_capacity(args.len().max(1));
    for a in args.iter().take(4) {
        nums.push(e.to_number(a)?);
    }
    if nums.is_empty() {
        nums.push(f64::NAN);
    }
    let base = if t0.is_nan() {
        if f != Field::Year {
            return Ok(Value::Num(f64::NAN));
        }
        0.0
    } else if is_local {
        local(e, t0)
    } else {
        t0
    };
    let (mut y, mut mo, mut d) =
        (year_from_time(base), month_from_time(base), date_from_time(base));
    let (mut h, mut mi, mut s, mut ms) =
        (hour_from_time(base), min_from_time(base), sec_from_time(base), ms_from_time(base));
    let a = |i: usize, cur: f64| nums.get(i).copied().unwrap_or(cur);
    match f {
        Field::Year => {
            y = a(0, y);
            mo = a(1, mo);
            d = a(2, d);
        }
        Field::Month => {
            mo = a(0, mo);
            d = a(1, d);
        }
        Field::Date => d = a(0, d),
        Field::Hours => {
            h = a(0, h);
            mi = a(1, mi);
            s = a(2, s);
            ms = a(3, ms);
        }
        Field::Minutes => {
            mi = a(0, mi);
            s = a(1, s);
            ms = a(2, ms);
        }
        Field::Seconds => {
            s = a(0, s);
            ms = a(1, ms);
        }
        Field::Ms => ms = a(0, ms),
        Field::Day => {}
    }
    let t = make_date(make_day(y, mo, d), make_time(h, mi, s, ms));
    let t = if is_local { utc_of_local(e, t) } else { t };
    let t = time_clip(t);
    set_value(e, o, t);
    Ok(Value::Num(t))
}

// ---- formatting ----

#[derive(Clone, Copy, PartialEq)]
enum Fmt {
    Full,
    Date,
    Time,
    Utc,
    Locale,
    LocaleDate,
    LocaleTime,
}

fn year_str(y: f64) -> String {
    if y < 0.0 { format!("-{:06}", -y as i64) } else { format!("{:04}", y as i64) }
}

fn fmt(e: &mut Engine, this: &Value, f: Fmt) -> Res {
    let (_, t) = this_time(e, this)?;
    fmt_time(e, t, f)
}

fn fmt_time(e: &mut Engine, t: f64, f: Fmt) -> Res {
    if t.is_nan() {
        return Ok(Value::str("Invalid Date"));
    }
    let off = if f == Fmt::Utc { 0.0 } else { offset_ms(e, t) };
    let lt = t + off;
    let (y, mo, d, wd) = (
        year_from_time(lt),
        month_from_time(lt) as usize,
        date_from_time(lt),
        week_day(lt) as usize,
    );
    let (h, mi, s) = (hour_from_time(lt), min_from_time(lt), sec_from_time(lt));
    let off_min = (off / 60_000.0) as i64;
    let zone = format!(
        "GMT{}{:02}{:02}",
        if off_min < 0 { '-' } else { '+' },
        off_min.abs() / 60,
        off_min.abs() % 60
    );
    let date = format!("{} {} {:02} {}", DAYS[wd], MONTHS[mo], d as i64, year_str(y));
    let time = format!("{:02}:{:02}:{:02} {}", h as i64, mi as i64, s as i64, zone);
    let out = match f {
        Fmt::Full => format!("{date} {time}"),
        Fmt::Date => date,
        Fmt::Time => time,
        Fmt::Utc => format!(
            "{}, {:02} {} {} {:02}:{:02}:{:02} GMT",
            DAYS[wd],
            d as i64,
            MONTHS[mo],
            year_str(y),
            h as i64,
            mi as i64,
            s as i64
        ),
        Fmt::Locale => format!(
            "{}/{}/{}, {:02}:{:02}:{:02}",
            d as i64,
            mo + 1,
            y as i64,
            h as i64,
            mi as i64,
            s as i64
        ),
        Fmt::LocaleDate => format!("{}/{}/{}", d as i64, mo + 1, y as i64),
        Fmt::LocaleTime => format!("{:02}:{:02}:{:02}", h as i64, mi as i64, s as i64),
    };
    Ok(Value::Str(JsStr::from(out.as_str())))
}

fn iso(t: f64) -> String {
    let y = year_from_time(t);
    let ys = if (0.0..=9999.0).contains(&y) {
        format!("{:04}", y as i64)
    } else if y < 0.0 {
        format!("-{:06}", -y as i64)
    } else {
        format!("+{:06}", y as i64)
    };
    format!(
        "{ys}-{:02}-{:02}T{:02}:{:02}:{:02}.{:03}Z",
        month_from_time(t) as i64 + 1,
        date_from_time(t) as i64,
        hour_from_time(t) as i64,
        min_from_time(t) as i64,
        sec_from_time(t) as i64,
        ms_from_time(t) as i64
    )
}

fn to_iso_string(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let (_, t) = this_time(e, this)?;
    if t.is_nan() {
        return Err(e.range_error("Invalid time value"));
    }
    Ok(Value::Str(JsStr::from(iso(t).as_str())))
}

fn to_json(e: &mut Engine, this: &Value, _: &[Value]) -> Res {
    let o = e.to_object(this)?;
    let ov = Value::Obj(o);
    let tv = e.to_primitive(&ov, "number")?;
    if let Value::Num(n) = tv
        && !n.is_finite()
    {
        return Ok(Value::Null);
    }
    let f = e.get_str(&ov, "toISOString")?;
    e.call(&f, &ov, &[])
}

fn to_primitive(e: &mut Engine, this: &Value, args: &[Value]) -> Res {
    if !matches!(this, Value::Obj(_)) {
        return e.throw_type("Date.prototype[Symbol.toPrimitive] called on non-object");
    }
    let hint = match arg(args, 0) {
        Value::Str(s) => s.to_rust(),
        _ => return e.throw_type("Invalid hint"),
    };
    let order = match hint.as_str() {
        "string" | "default" => ["toString", "valueOf"],
        "number" => ["valueOf", "toString"],
        _ => return e.throw_type("Invalid hint"),
    };
    for name in order {
        let f = e.get_str(this, name)?;
        if e.is_callable(&f) {
            let r = e.call(&f, this, &[])?;
            if !matches!(r, Value::Obj(_)) {
                return Ok(r);
            }
        }
    }
    e.throw_type("Cannot convert object to primitive value")
}

// ---- parsing ----

/// Date.parse: the ISO format of 21.4.1.32, then the formats `toString`
/// and `toUTCString` produce, then common loose forms.
pub fn parse_date(e: &mut Engine, s: &str) -> f64 {
    let s = s.trim();
    if let Some(t) = parse_iso(e, s) {
        return t;
    }
    parse_loose(e, s).unwrap_or(f64::NAN)
}

fn digits(b: &[u8], i: &mut usize, n: usize) -> Option<f64> {
    if *i + n > b.len() || !b[*i..*i + n].iter().all(|c| c.is_ascii_digit()) {
        return None;
    }
    let mut v = 0.0;
    for k in 0..n {
        v = v * 10.0 + (b[*i + k] - b'0') as f64;
    }
    *i += n;
    Some(v)
}

fn parse_iso(e: &mut Engine, s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let mut i = 0;
    let y = match b.first()? {
        b'+' | b'-' => {
            let neg = b[0] == b'-';
            i = 1;
            let v = digits(b, &mut i, 6)?;
            if neg && v == 0.0 {
                return None;
            }
            if neg { -v } else { v }
        }
        _ => digits(b, &mut i, 4)?,
    };
    let (mut mo, mut d) = (1.0, 1.0);
    if b.get(i) == Some(&b'-') {
        i += 1;
        mo = digits(b, &mut i, 2)?;
        if b.get(i) == Some(&b'-') {
            i += 1;
            d = digits(b, &mut i, 2)?;
        }
    }
    if !(1.0..=12.0).contains(&mo) || !(1.0..=31.0).contains(&d) {
        return None;
    }
    let (mut h, mut mi, mut sec, mut ms) = (0.0, 0.0, 0.0, 0.0);
    let mut has_time = false;
    if matches!(b.get(i), Some(b'T') | Some(b't') | Some(b' ')) && i + 1 < b.len() {
        has_time = true;
        i += 1;
        h = digits(b, &mut i, 2)?;
        if b.get(i) != Some(&b':') {
            return None;
        }
        i += 1;
        mi = digits(b, &mut i, 2)?;
        if b.get(i) == Some(&b':') {
            i += 1;
            sec = digits(b, &mut i, 2)?;
            if matches!(b.get(i), Some(b'.') | Some(b',')) {
                i += 1;
                let st = i;
                while i < b.len() && b[i].is_ascii_digit() {
                    i += 1;
                }
                if i == st {
                    return None;
                }
                let frac = &s[st..i.min(st + 3)];
                let mut v = frac.parse::<f64>().ok()?;
                for _ in frac.len()..3 {
                    v *= 10.0;
                }
                ms = v;
            }
        }
        if h > 24.0 || mi > 59.0 || sec > 59.0 || (h == 24.0 && (mi > 0.0 || sec > 0.0 || ms > 0.0))
        {
            return None;
        }
    }
    let mut offset: Option<f64> = None;
    match b.get(i) {
        Some(b'Z') | Some(b'z') => {
            offset = Some(0.0);
            i += 1;
        }
        Some(b'+') | Some(b'-') if has_time => {
            let sign = if b[i] == b'-' { -1.0 } else { 1.0 };
            i += 1;
            let oh = digits(b, &mut i, 2)?;
            if b.get(i) == Some(&b':') {
                i += 1;
            }
            let om = digits(b, &mut i, 2)?;
            offset = Some(sign * (oh * 60.0 + om));
        }
        _ => {}
    }
    if i != b.len() {
        return None;
    }
    let t = make_date(make_day(y, mo - 1.0, d), make_time(h, mi, sec, ms));
    Some(match offset {
        Some(o) => t - o * 60_000.0,
        // Date-only forms are UTC; date-time forms without offset are local.
        None if !has_time => t,
        None => utc_of_local(e, t),
    })
}

fn parse_loose(e: &mut Engine, s: &str) -> Option<f64> {
    let mut nums: Vec<f64> = Vec::new();
    let mut month: Option<f64> = None;
    let mut time: Option<(f64, f64, f64)> = None;
    let mut offset: Option<f64> = None;
    let mut pm: Option<bool> = None;
    let b = s.as_bytes();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_alphabetic() {
            let st = i;
            while i < b.len() && b[i].is_ascii_alphabetic() {
                i += 1;
            }
            let w = s[st..i].to_ascii_lowercase();
            if w.len() >= 3
                && let Some(k) = MONTHS.iter().position(|m| w.starts_with(&m.to_ascii_lowercase()))
            {
                month = Some(k as f64);
                continue;
            }
            match w.as_str() {
                "gmt" | "utc" | "ut" | "z" => offset = offset.or(Some(0.0)),
                "am" => pm = Some(false),
                "pm" => pm = Some(true),
                "t" => {}
                _ if DAYS.iter().any(|d| w.starts_with(&d.to_ascii_lowercase())) => {}
                _ => return None,
            }
            continue;
        }
        if (c == b'+' || c == b'-')
            && offset.is_some()
            && i + 1 < b.len()
            && b[i + 1].is_ascii_digit()
        {
            let sign = if c == b'-' { -1.0 } else { 1.0 };
            i += 1;
            let st = i;
            while i < b.len() && (b[i].is_ascii_digit() || b[i] == b':') {
                i += 1;
            }
            let t: String = s[st..i].chars().filter(|c| *c != ':').collect();
            let v = t.parse::<f64>().ok()?;
            let (oh, om) =
                if t.len() <= 2 { (v, 0.0) } else { (m::floor(v / 100.0), m::fmod(v, 100.0)) };
            offset = Some(sign * (oh * 60.0 + om));
            continue;
        }
        if c.is_ascii_digit() {
            let st = i;
            while i < b.len() && b[i].is_ascii_digit() {
                i += 1;
            }
            let v = s[st..i].parse::<f64>().ok()?;
            if b.get(i) == Some(&b':') {
                i += 1;
                let mut j = i;
                let mi = digits(b, &mut j, 2)?;
                i = j;
                let mut sec = 0.0;
                if b.get(i) == Some(&b':') {
                    i += 1;
                    let mut j = i;
                    sec = digits(b, &mut j, 2)?;
                    i = j;
                    if b.get(i) == Some(&b'.') {
                        i += 1;
                        while i < b.len() && b[i].is_ascii_digit() {
                            i += 1;
                        }
                    }
                }
                time = Some((v, mi, sec));
            } else {
                nums.push(v);
            }
            continue;
        }
        i += 1;
    }
    let (y, mo, d) = match (month, nums.as_slice()) {
        (Some(mo), [d, y]) => (
            if *y < 100.0 && *y >= 50.0 {
                1900.0 + y
            } else if *y < 50.0 {
                2000.0 + y
            } else {
                *y
            },
            mo,
            *d,
        ),
        (Some(mo), [y]) if *y > 31.0 => (*y, mo, 1.0),
        (None, [a, b, c]) => {
            if *a > 31.0 {
                (*a, b - 1.0, *c)
            } else {
                // month/day/year
                (*c, a - 1.0, *b)
            }
        }
        _ => return None,
    };
    let (mut h, mi, sec) = time.unwrap_or((0.0, 0.0, 0.0));
    match pm {
        Some(true) if h < 12.0 => h += 12.0,
        Some(false) if h == 12.0 => h = 0.0,
        _ => {}
    }
    let t = make_date(make_day(y, mo, d), make_time(h, mi, sec, 0.0));
    Some(match offset {
        Some(o) => t - o * 60_000.0,
        None => utc_of_local(e, t),
    })
}
