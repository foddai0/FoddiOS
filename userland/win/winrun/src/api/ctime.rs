//! Time in the C runtimes (msvcrt.dll and the UCRT): `time`, `gmtime`,
//! `localtime`, `mktime`, `strftime`, `asctime`, the time zone variables
//! and the Microsoft extras, from the C standard and Microsoft's public
//! documentation (day 9 of the Windows plan, ADR-0040).
//!
//! `time_t` is 64 bits (`time`, `_time64`), with 32-bit `_time32`
//! variants. Local time follows the system time zone (`timeapi::ZONE`, as
//! the Microsoft runtimes do when TZ is not set); names of days and months
//! follow the LC_TIME locale (`setlocale`).

#![allow(non_snake_case, non_upper_case_globals)]

use super::msvcrt::{Global, category_locale, set_errno};
use super::nls::{self, Locale};
use super::timeapi::{EPOCH_1601, ZONE};
use super::{cstr, exports, wstr};
use alloc::string::String;
use alloc::vec::Vec;
use foddi_locale::time::{civil_from_days, days_from_civil};
use libfoddi::syscall;

exports! {
    __daylight, __dstbias, __timezone, __tzname, _ctime32, _ctime32_s, _ctime64, _ctime64_s,
    _difftime32, _difftime64, _ftime, _ftime32, _ftime64, _ftime64_s, _ftime_s, _get_daylight,
    _get_dstbias, _get_timezone, _get_tzname, _gmtime32, _gmtime32_s, _gmtime64, _gmtime64_s,
    _localtime32, _localtime32_s, _localtime64, _localtime64_s, _mkgmtime, _mkgmtime32,
    _mkgmtime64, _mktime32, _mktime64, _strdate, _strtime, _time32, _time64, _timespec32_get,
    _timespec64_get, _tzset, _wasctime, _wctime, _wctime32, _wctime64, _wstrdate, _wstrtime,
    asctime, asctime_s, ctime, ctime_s, difftime, gmtime, gmtime_s, localtime, localtime_s,
    mktime, strftime, time, timespec_get, wcsftime;
    data: _daylight, _dstbias, _timezone, _tzname,
}

const EINVAL: i32 = 22;
const ERANGE: i32 = 34;

/// The latest time the 64-bit functions accept: 3000-12-31 23:59:59 UTC.
const MAX_TIME64: i64 = 32_535_215_999;
const MAX_TIME32: i64 = i32::MAX as i64;

// ---- The time zone variables ---------------------------------------------------

static STANDARD_NAME: &[u8] = b"W. Europe Standard Time\0";
static DAYLIGHT_NAME: &[u8] = b"W. Europe Daylight Time\0";

/// Seconds west of UTC, whether the zone has daylight time, and its
/// extra bias, as `_tzset` sets them for the system time zone.
pub(super) static _timezone: Global<i32> = Global::new(ZONE.bias * 60);
pub(super) static _daylight: Global<i32> = Global::new(1);
pub(super) static _dstbias: Global<i32> = Global::new(ZONE.daylight_bias * 60);
pub(super) static _tzname: Global<[*const u8; 2]> =
    Global::new([STANDARD_NAME.as_ptr(), DAYLIGHT_NAME.as_ptr()]);

/// The variables already hold the system time zone; TZ is not read.
extern "win64" fn _tzset() {}

extern "win64" fn __daylight() -> *mut i32 {
    _daylight.ptr()
}

extern "win64" fn __timezone() -> *mut i32 {
    _timezone.ptr()
}

extern "win64" fn __dstbias() -> *mut i32 {
    _dstbias.ptr()
}

extern "win64" fn __tzname() -> *mut [*const u8; 2] {
    _tzname.ptr()
}

/// Writes `v` through an out pointer: 0, or EINVAL for null.
fn give<T>(p: *mut T, v: T) -> i32 {
    if p.is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    // SAFETY: the program passed a pointer to the value.
    unsafe { p.write_unaligned(v) };
    0
}

extern "win64" fn _get_timezone(out: *mut i32) -> i32 {
    // SAFETY: a static the program may also change.
    give(out, unsafe { *_timezone.ptr() })
}

extern "win64" fn _get_daylight(out: *mut i32) -> i32 {
    // SAFETY: as above.
    give(out, unsafe { *_daylight.ptr() })
}

extern "win64" fn _get_dstbias(out: *mut i32) -> i32 {
    // SAFETY: as above.
    give(out, unsafe { *_dstbias.ptr() })
}

/// Copies time zone name `index` (0 standard, 1 daylight) with its NUL.
extern "win64" fn _get_tzname(len: *mut usize, buf: *mut u8, size: usize, index: i32) -> i32 {
    let name = match index {
        0 => STANDARD_NAME,
        1 => DAYLIGHT_NAME,
        _ => return give(core::ptr::null_mut::<u8>(), 0),
    };
    if len.is_null() || (buf.is_null() && size != 0) {
        set_errno(EINVAL);
        return EINVAL;
    }
    // SAFETY: checked above.
    unsafe { len.write_unaligned(name.len()) };
    if buf.is_null() {
        return 0;
    }
    if size < name.len() {
        return ERANGE;
    }
    // SAFETY: the program passed a buffer of `size` bytes.
    unsafe { core::ptr::copy_nonoverlapping(name.as_ptr(), buf, name.len()) };
    0
}

// ---- struct tm -------------------------------------------------------------------

/// `struct tm`: seconds, minutes, hours, day of the month, month (0-11),
/// years since 1900, day of the week (0 Sunday), day of the year (0-365),
/// daylight time flag.
#[derive(Clone, Copy, Default)]
#[repr(C)]
pub struct Tm {
    sec: i32,
    min: i32,
    hour: i32,
    mday: i32,
    mon: i32,
    year: i32,
    wday: i32,
    yday: i32,
    isdst: i32,
}

/// Seconds since 1970 (in some zone) split into fields.
fn split(t: i64, isdst: bool) -> Tm {
    let days = t.div_euclid(86_400);
    let secs = t.rem_euclid(86_400) as i32;
    let (y, m, d) = civil_from_days(days);
    Tm {
        sec: secs % 60,
        min: secs / 60 % 60,
        hour: secs / 3600,
        mday: d as i32,
        mon: m as i32 - 1,
        year: (y - 1900) as i32,
        wday: (days + 4).rem_euclid(7) as i32,
        yday: (days - days_from_civil(y, 1, 1)) as i32,
        isdst: isdst as i32,
    }
}

/// Fields (which may be out of their ranges) to seconds since 1970 in the
/// same zone.
fn join(tm: &Tm) -> i64 {
    let mon = i64::from(tm.mon);
    let year = i64::from(tm.year) + 1900 + mon.div_euclid(12);
    let month = mon.rem_euclid(12) as u32 + 1;
    let days = days_from_civil(year, month, 1) + i64::from(tm.mday) - 1;
    days * 86_400 + i64::from(tm.hour) * 3600 + i64::from(tm.min) * 60 + i64::from(tm.sec)
}

fn to_filetime(t: i64) -> u64 {
    (t * 10_000_000 + EPOCH_1601 as i64) as u64
}

fn from_filetime(ft: u64) -> i64 {
    (ft as i64 - EPOCH_1601 as i64).div_euclid(10_000_000)
}

/// UTC seconds to local fields.
fn local(t: i64) -> Tm {
    let ft = to_filetime(t);
    let dst = ZONE.daylight_at(ft as i64);
    split(from_filetime(ZONE.local_from_utc(ft)), dst)
}

/// The buffer `gmtime` and `localtime` share, as in the Microsoft runtimes.
static TM: Global<Tm> = Global::new(Tm {
    sec: 0,
    min: 0,
    hour: 0,
    mday: 0,
    mon: 0,
    year: 0,
    wday: 0,
    yday: 0,
    isdst: 0,
});

fn read_time(p: *const i64, max: i64) -> Option<i64> {
    // SAFETY: null or a pointer to a time_t.
    let t = (!p.is_null()).then(|| unsafe { p.read_unaligned() })?;
    (0..=max).contains(&t).then_some(t)
}

fn read_time32(p: *const i32) -> Option<i64> {
    // SAFETY: null or a pointer to a __time32_t.
    let t = (!p.is_null()).then(|| unsafe { p.read_unaligned() })?;
    (t >= 0).then_some(t.into())
}

fn static_tm(tm: Option<Tm>) -> *mut Tm {
    match tm {
        Some(tm) => {
            // SAFETY: winrun's lock is held; TM is static.
            unsafe { *TM.ptr() = tm };
            TM.ptr()
        }
        None => {
            set_errno(EINVAL);
            core::ptr::null_mut()
        }
    }
}

fn tm_s(out: *mut Tm, tm: Option<Tm>) -> i32 {
    if out.is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    match tm {
        Some(tm) => {
            // SAFETY: the program passed a struct tm.
            unsafe { out.write_unaligned(tm) };
            0
        }
        None => {
            // As documented: every field -1, EINVAL.
            let bad = Tm {
                sec: -1,
                min: -1,
                hour: -1,
                mday: -1,
                mon: -1,
                year: -1,
                wday: -1,
                yday: -1,
                isdst: -1,
            };
            // SAFETY: as above.
            unsafe { out.write_unaligned(bad) };
            set_errno(EINVAL);
            EINVAL
        }
    }
}

// ---- time ------------------------------------------------------------------------

fn now() -> i64 {
    (syscall::time_now_ms() / 1000) as i64
}

extern "win64" fn time(out: *mut i64) -> i64 {
    _time64(out)
}

extern "win64" fn _time64(out: *mut i64) -> i64 {
    let t = now();
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a time_t.
        unsafe { out.write_unaligned(t) };
    }
    t
}

extern "win64" fn _time32(out: *mut i32) -> i32 {
    let t = now() as i32;
    if !out.is_null() {
        // SAFETY: the program passed a pointer to a __time32_t.
        unsafe { out.write_unaligned(t) };
    }
    t
}

/// `struct _timespec64`: seconds and nanoseconds; base 1 is TIME_UTC.
extern "win64" fn _timespec64_get(ts: *mut i64, base: i32) -> i32 {
    if ts.is_null() || base != 1 {
        return 0;
    }
    let ms = syscall::time_now_ms();
    // SAFETY: the program passed a struct _timespec64 (16 bytes).
    unsafe {
        ts.write_unaligned((ms / 1000) as i64);
        (ts.add(1) as *mut i32).write_unaligned((ms % 1000) as i32 * 1_000_000);
    }
    base
}

extern "win64" fn timespec_get(ts: *mut i64, base: i32) -> i32 {
    _timespec64_get(ts, base)
}

/// `struct _timespec32`: two 32-bit fields.
extern "win64" fn _timespec32_get(ts: *mut i32, base: i32) -> i32 {
    if ts.is_null() || base != 1 {
        return 0;
    }
    let ms = syscall::time_now_ms();
    // SAFETY: the program passed a struct _timespec32 (8 bytes).
    unsafe {
        ts.write_unaligned((ms / 1000) as i32);
        ts.add(1).write_unaligned((ms % 1000) as i32 * 1_000_000);
    }
    base
}

/// `struct __timeb64`: time, milliseconds, minutes west of UTC, whether
/// daylight time is in force.
fn ftime(out: *mut u8, wide_time: bool) -> i32 {
    if out.is_null() {
        set_errno(EINVAL);
        return EINVAL;
    }
    let ms = syscall::time_now_ms();
    let dst = ZONE.daylight_at(to_filetime((ms / 1000) as i64) as i64);
    let at = if wide_time { 8 } else { 4 };
    // SAFETY: the program passed a struct __timeb64 (16 bytes) or
    // __timeb32 (12 bytes).
    unsafe {
        if wide_time {
            (out as *mut i64).write_unaligned((ms / 1000) as i64);
        } else {
            (out as *mut i32).write_unaligned((ms / 1000) as i32);
        }
        (out.add(at) as *mut u16).write_unaligned((ms % 1000) as u16);
        (out.add(at + 2) as *mut i16).write_unaligned(ZONE.bias as i16);
        (out.add(at + 4) as *mut i16).write_unaligned(dst as i16);
    }
    0
}

extern "win64" fn _ftime64(out: *mut u8) {
    ftime(out, true);
}

extern "win64" fn _ftime(out: *mut u8) {
    ftime(out, true);
}

extern "win64" fn _ftime32(out: *mut u8) {
    ftime(out, false);
}

extern "win64" fn _ftime64_s(out: *mut u8) -> i32 {
    ftime(out, true)
}

extern "win64" fn _ftime_s(out: *mut u8) -> i32 {
    ftime(out, true)
}

extern "win64" fn difftime(end: i64, start: i64) -> f64 {
    (end - start) as f64
}

extern "win64" fn _difftime64(end: i64, start: i64) -> f64 {
    (end - start) as f64
}

extern "win64" fn _difftime32(end: i32, start: i32) -> f64 {
    (i64::from(end) - i64::from(start)) as f64
}

// ---- gmtime, localtime, mktime ---------------------------------------------------------

extern "win64" fn gmtime(t: *const i64) -> *mut Tm {
    static_tm(read_time(t, MAX_TIME64).map(|t| split(t, false)))
}

extern "win64" fn _gmtime64(t: *const i64) -> *mut Tm {
    gmtime(t)
}

extern "win64" fn _gmtime32(t: *const i32) -> *mut Tm {
    static_tm(read_time32(t).map(|t| split(t, false)))
}

extern "win64" fn localtime(t: *const i64) -> *mut Tm {
    static_tm(read_time(t, MAX_TIME64).map(local))
}

extern "win64" fn _localtime64(t: *const i64) -> *mut Tm {
    localtime(t)
}

extern "win64" fn _localtime32(t: *const i32) -> *mut Tm {
    static_tm(read_time32(t).map(local))
}

extern "win64" fn gmtime_s(out: *mut Tm, t: *const i64) -> i32 {
    tm_s(out, read_time(t, MAX_TIME64).map(|t| split(t, false)))
}

extern "win64" fn _gmtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    gmtime_s(out, t)
}

extern "win64" fn _gmtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    tm_s(out, read_time32(t).map(|t| split(t, false)))
}

extern "win64" fn localtime_s(out: *mut Tm, t: *const i64) -> i32 {
    tm_s(out, read_time(t, MAX_TIME64).map(local))
}

extern "win64" fn _localtime64_s(out: *mut Tm, t: *const i64) -> i32 {
    localtime_s(out, t)
}

extern "win64" fn _localtime32_s(out: *mut Tm, t: *const i32) -> i32 {
    tm_s(out, read_time32(t).map(local))
}

/// Local fields to UTC seconds, normalizing the fields: `tm_isdst` > 0
/// takes the time as daylight time, 0 as standard time, < 0 lets the zone
/// decide.
fn make(tm: *mut Tm, max: i64, utc: bool) -> i64 {
    if tm.is_null() {
        set_errno(EINVAL);
        return -1;
    }
    // SAFETY: the program passed a struct tm.
    let fields = unsafe { tm.read_unaligned() };
    let naive = join(&fields);
    let t = if utc {
        naive
    } else {
        let minute = 60;
        match fields.isdst {
            d if d > 0 => naive + i64::from(ZONE.bias + ZONE.daylight_bias) * minute,
            0 => naive + i64::from(ZONE.bias + ZONE.standard_bias) * minute,
            _ => from_filetime(ZONE.utc_from_local(to_filetime(naive))),
        }
    };
    if !(0..=max).contains(&t) {
        set_errno(EINVAL);
        return -1;
    }
    let out = if utc { split(t, false) } else { local(t) };
    // SAFETY: as above.
    unsafe { tm.write_unaligned(out) };
    t
}

extern "win64" fn mktime(tm: *mut Tm) -> i64 {
    make(tm, MAX_TIME64, false)
}

extern "win64" fn _mktime64(tm: *mut Tm) -> i64 {
    make(tm, MAX_TIME64, false)
}

extern "win64" fn _mktime32(tm: *mut Tm) -> i32 {
    make(tm, MAX_TIME32, false) as i32
}

extern "win64" fn _mkgmtime(tm: *mut Tm) -> i64 {
    make(tm, MAX_TIME64, true)
}

extern "win64" fn _mkgmtime64(tm: *mut Tm) -> i64 {
    make(tm, MAX_TIME64, true)
}

extern "win64" fn _mkgmtime32(tm: *mut Tm) -> i32 {
    make(tm, MAX_TIME32, true) as i32
}

// ---- asctime, ctime ----------------------------------------------------------------------

/// "Thu Dec 17 14:05:09 2026\n", always in English.
fn asc(tm: &Tm) -> Option<String> {
    let ok = (0..=6).contains(&tm.wday)
        && (0..=11).contains(&tm.mon)
        && (1..=31).contains(&tm.mday)
        && (0..=23).contains(&tm.hour)
        && (0..=59).contains(&tm.min)
        && (0..=60).contains(&tm.sec)
        && tm.year >= 0;
    ok.then(|| {
        alloc::format!(
            "{} {} {:2} {:02}:{:02}:{:02} {}\n",
            nls::day_name(Locale::EnUs, tm.wday as usize, true),
            nls::month_name(Locale::EnUs, tm.mon as usize, true),
            tm.mday,
            tm.hour,
            tm.min,
            tm.sec,
            tm.year + 1900
        )
    })
}

static ASC: Global<[u8; 32]> = Global::new([0; 32]);
static WASC: Global<[u16; 32]> = Global::new([0; 32]);

fn asc_static(text: Option<String>) -> *const u8 {
    let Some(text) = text else {
        set_errno(EINVAL);
        return core::ptr::null();
    };
    // SAFETY: winrun's lock is held; ASC is static.
    unsafe {
        let buf = &mut *ASC.ptr();
        let n = text.len().min(31);
        buf[..n].copy_from_slice(&text.as_bytes()[..n]);
        buf[n] = 0;
        buf.as_ptr()
    }
}

fn wasc_static(text: Option<String>) -> *const u16 {
    let Some(text) = text else {
        set_errno(EINVAL);
        return core::ptr::null();
    };
    // SAFETY: winrun's lock is held; WASC is static.
    unsafe {
        let buf = &mut *WASC.ptr();
        let mut n = 0;
        for u in text.encode_utf16().take(31) {
            buf[n] = u;
            n += 1;
        }
        buf[n] = 0;
        buf.as_ptr()
    }
}

fn read_tm(tm: *const Tm) -> Option<Tm> {
    // SAFETY: null or a struct tm.
    (!tm.is_null()).then(|| unsafe { tm.read_unaligned() })
}

extern "win64" fn asctime(tm: *const Tm) -> *const u8 {
    asc_static(read_tm(tm).as_ref().and_then(asc))
}

extern "win64" fn _wasctime(tm: *const Tm) -> *const u16 {
    wasc_static(read_tm(tm).as_ref().and_then(asc))
}

extern "win64" fn ctime(t: *const i64) -> *const u8 {
    asc_static(read_time(t, MAX_TIME64).map(local).as_ref().and_then(asc))
}

extern "win64" fn _ctime64(t: *const i64) -> *const u8 {
    ctime(t)
}

extern "win64" fn _ctime32(t: *const i32) -> *const u8 {
    asc_static(read_time32(t).map(local).as_ref().and_then(asc))
}

extern "win64" fn _wctime(t: *const i64) -> *const u16 {
    wasc_static(read_time(t, MAX_TIME64).map(local).as_ref().and_then(asc))
}

extern "win64" fn _wctime64(t: *const i64) -> *const u16 {
    _wctime(t)
}

extern "win64" fn _wctime32(t: *const i32) -> *const u16 {
    wasc_static(read_time32(t).map(local).as_ref().and_then(asc))
}

/// Copies `text` with its NUL into a buffer of `size` bytes: 0, EINVAL or
/// ERANGE.
fn copy_s(buf: *mut u8, size: usize, text: Option<String>) -> i32 {
    if buf.is_null() || size == 0 {
        set_errno(EINVAL);
        return EINVAL;
    }
    let Some(text) = text else {
        // SAFETY: the buffer has at least one byte.
        unsafe { *buf = 0 };
        set_errno(EINVAL);
        return EINVAL;
    };
    if text.len() + 1 > size {
        // SAFETY: as above.
        unsafe { *buf = 0 };
        set_errno(ERANGE);
        return ERANGE;
    }
    // SAFETY: the program passed `size` bytes; the text and NUL fit.
    unsafe {
        core::ptr::copy_nonoverlapping(text.as_ptr(), buf, text.len());
        *buf.add(text.len()) = 0;
    }
    0
}

extern "win64" fn asctime_s(buf: *mut u8, size: usize, tm: *const Tm) -> i32 {
    copy_s(buf, size, read_tm(tm).as_ref().and_then(asc))
}

extern "win64" fn ctime_s(buf: *mut u8, size: usize, t: *const i64) -> i32 {
    copy_s(buf, size, read_time(t, MAX_TIME64).map(local).as_ref().and_then(asc))
}

extern "win64" fn _ctime64_s(buf: *mut u8, size: usize, t: *const i64) -> i32 {
    ctime_s(buf, size, t)
}

extern "win64" fn _ctime32_s(buf: *mut u8, size: usize, t: *const i32) -> i32 {
    copy_s(buf, size, read_time32(t).map(local).as_ref().and_then(asc))
}

fn local_now() -> Tm {
    local(now())
}

/// "MM/DD/YY" and "HH:MM:SS" into a buffer of at least 9 characters.
fn strdate() -> String {
    let t = local_now();
    alloc::format!("{:02}/{:02}/{:02}", t.mon + 1, t.mday, t.year % 100)
}

fn strtime() -> String {
    let t = local_now();
    alloc::format!("{:02}:{:02}:{:02}", t.hour, t.min, t.sec)
}

fn put_text(buf: *mut u8, text: &str) -> *mut u8 {
    if !buf.is_null() {
        // SAFETY: the program passed at least 9 bytes.
        unsafe {
            core::ptr::copy_nonoverlapping(text.as_ptr(), buf, text.len());
            *buf.add(text.len()) = 0;
        }
    }
    buf
}

fn put_wide(buf: *mut u16, text: &str) -> *mut u16 {
    if !buf.is_null() {
        // SAFETY: the program passed at least 9 characters.
        unsafe {
            for (i, u) in text.encode_utf16().enumerate() {
                *buf.add(i) = u;
            }
            *buf.add(text.encode_utf16().count()) = 0;
        }
    }
    buf
}

extern "win64" fn _strdate(buf: *mut u8) -> *mut u8 {
    put_text(buf, &strdate())
}

extern "win64" fn _strtime(buf: *mut u8) -> *mut u8 {
    put_text(buf, &strtime())
}

extern "win64" fn _wstrdate(buf: *mut u16) -> *mut u16 {
    put_wide(buf, &strdate())
}

extern "win64" fn _wstrtime(buf: *mut u16) -> *mut u16 {
    put_wide(buf, &strtime())
}

// ---- strftime ----------------------------------------------------------------------------

/// ISO 8601 week-based year and week number of `tm`.
fn iso_week(tm: &Tm) -> (i32, i32) {
    let year = tm.year + 1900;
    let wday = (tm.wday + 6) % 7; // 0 Monday
    let week = (tm.yday - wday + 10) / 7;
    let leap = |y: i32| (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let weeks_in = |y: i32| {
        // A year has 53 weeks when it starts on a Thursday, or on a
        // Wednesday in a leap year.
        let jan1 = (days_from_civil(y.into(), 1, 1) + 3).rem_euclid(7); // 0 Monday
        if jan1 == 3 || (jan1 == 2 && leap(y)) { 53 } else { 52 }
    };
    if week < 1 {
        (year - 1, weeks_in(year - 1))
    } else if week > weeks_in(year) {
        (year + 1, 1)
    } else {
        (year, week)
    }
}

/// Expands a strftime format; `None` for an unknown conversion.
fn format_tm(fmt: &[char], tm: &Tm) -> Option<String> {
    let l = category_locale(5);
    let names = l.unwrap_or(Locale::EnUs);
    let year = tm.year + 1900;
    let hour12 = if tm.hour % 12 == 0 { 12 } else { tm.hour % 12 };
    let date = |pic: &str| {
        nls::format_picture(
            names,
            year.into(),
            (tm.mon + 1).clamp(1, 12) as u32,
            tm.mday.clamp(1, 31) as u32,
            tm.hour.clamp(0, 23) as u32,
            tm.min.clamp(0, 59) as u32,
            tm.sec.clamp(0, 59) as u32,
            pic,
            true,
        )
    };
    let time = |pic: &str| {
        nls::format_picture(
            names,
            year.into(),
            (tm.mon + 1).clamp(1, 12) as u32,
            tm.mday.clamp(1, 31) as u32,
            tm.hour.clamp(0, 23) as u32,
            tm.min.clamp(0, 59) as u32,
            tm.sec.clamp(0, 59) as u32,
            pic,
            false,
        )
    };
    let mut out = String::new();
    let mut i = 0;
    while i < fmt.len() {
        let c = fmt[i];
        i += 1;
        if c != '%' {
            out.push(c);
            continue;
        }
        // '#' drops leading zeros, or picks the long date for %c and %x.
        let alt = fmt.get(i) == Some(&'#');
        if alt {
            i += 1;
        }
        let conv = *fmt.get(i)?;
        i += 1;
        let num = |v: i32, width: usize| {
            if alt { alloc::format!("{v}") } else { alloc::format!("{v:0width$}") }
        };
        let text = match conv {
            'a' => nls::day_name(names, tm.wday.rem_euclid(7) as usize, true).into(),
            'A' => nls::day_name(names, tm.wday.rem_euclid(7) as usize, false).into(),
            'b' | 'h' => nls::month_name(names, tm.mon.rem_euclid(12) as usize, true).into(),
            'B' => nls::month_name(names, tm.mon.rem_euclid(12) as usize, false).into(),
            'c' => match l {
                None => alloc::format!(
                    "{:02}/{:02}/{:02} {:02}:{:02}:{:02}",
                    tm.mon + 1,
                    tm.mday,
                    year % 100,
                    tm.hour,
                    tm.min,
                    tm.sec
                ),
                Some(l) => {
                    let d =
                        if alt { nls::locale_text(l, 0x0020) } else { nls::locale_text(l, 0x001f) };
                    alloc::format!("{} {}", date(&d), time(&nls::locale_text(l, 0x1003)))
                }
            },
            'C' => num(year / 100, 2),
            'd' => num(tm.mday, 2),
            'D' => alloc::format!("{:02}/{:02}/{:02}", tm.mon + 1, tm.mday, year % 100),
            'e' => alloc::format!("{:2}", tm.mday),
            'F' => alloc::format!("{year:04}-{:02}-{:02}", tm.mon + 1, tm.mday),
            'g' => num(iso_week(tm).0 % 100, 2),
            'G' => alloc::format!("{}", iso_week(tm).0),
            'H' => num(tm.hour, 2),
            'I' => num(hour12, 2),
            'j' => num(tm.yday + 1, 3),
            'm' => num(tm.mon + 1, 2),
            'M' => num(tm.min, 2),
            'n' => "\n".into(),
            'p' => (if tm.hour < 12 { "AM" } else { "PM" }).into(),
            'r' => alloc::format!(
                "{:02}:{:02}:{:02} {}",
                hour12,
                tm.min,
                tm.sec,
                if tm.hour < 12 { "AM" } else { "PM" }
            ),
            'R' => alloc::format!("{:02}:{:02}", tm.hour, tm.min),
            'S' => num(tm.sec, 2),
            't' => "\t".into(),
            'T' => alloc::format!("{:02}:{:02}:{:02}", tm.hour, tm.min, tm.sec),
            'u' => alloc::format!("{}", if tm.wday == 0 { 7 } else { tm.wday }),
            'U' => num((tm.yday + 7 - tm.wday) / 7, 2),
            'V' => num(iso_week(tm).1, 2),
            'w' => alloc::format!("{}", tm.wday),
            'W' => num((tm.yday + 7 - (tm.wday + 6) % 7) / 7, 2),
            'x' => match l {
                None => alloc::format!("{:02}/{:02}/{:02}", tm.mon + 1, tm.mday, year % 100),
                Some(l) => date(&nls::locale_text(l, if alt { 0x0020 } else { 0x001f })),
            },
            'X' => match l {
                None => alloc::format!("{:02}:{:02}:{:02}", tm.hour, tm.min, tm.sec),
                Some(l) => time(&nls::locale_text(l, 0x1003)),
            },
            'y' => num(year % 100, 2),
            'Y' => alloc::format!("{year}"),
            'z' => {
                let west = ZONE.bias + if tm.isdst > 0 { ZONE.daylight_bias } else { 0 };
                let east = -west;
                alloc::format!(
                    "{}{:02}{:02}",
                    if east < 0 { '-' } else { '+' },
                    east.abs() / 60,
                    east.abs() % 60
                )
            }
            'Z' => {
                let name = if tm.isdst > 0 { DAYLIGHT_NAME } else { STANDARD_NAME };
                String::from_utf8_lossy(&name[..name.len() - 1]).into_owned()
            }
            '%' => "%".into(),
            _ => return None,
        };
        out.push_str(&text);
    }
    Some(out)
}

/// Copies the expansion with a NUL if it fits in `max` units: the units
/// written without the NUL, or 0.
fn strftime_into<T: Copy + Default>(buf: *mut T, max: usize, units: Option<Vec<T>>) -> usize {
    let Some(units) = units else {
        set_errno(EINVAL);
        if !buf.is_null() && max > 0 {
            // SAFETY: the buffer has at least one unit.
            unsafe { *buf = T::default() };
        }
        return 0;
    };
    if buf.is_null() || units.len() + 1 > max {
        if !buf.is_null() && max > 0 {
            // SAFETY: as above.
            unsafe { *buf = T::default() };
        }
        set_errno(ERANGE);
        return 0;
    }
    // SAFETY: the program passed `max` units; the text and NUL fit.
    unsafe {
        core::ptr::copy_nonoverlapping(units.as_ptr(), buf, units.len());
        *buf.add(units.len()) = T::default();
    }
    units.len()
}

extern "win64" fn strftime(buf: *mut u8, max: usize, fmt: *const u8, tm: *const Tm) -> usize {
    let tm = read_tm(tm);
    // SAFETY: null or a NUL-terminated string.
    let fmt: Vec<char> = String::from_utf8_lossy(unsafe { cstr(fmt) }).chars().collect();
    let text = tm.and_then(|tm| format_tm(&fmt, &tm));
    strftime_into(buf, max, text.map(|t| t.into_bytes()))
}

extern "win64" fn wcsftime(buf: *mut u16, max: usize, fmt: *const u16, tm: *const Tm) -> usize {
    let tm = read_tm(tm);
    // SAFETY: null or a NUL-terminated string.
    let fmt: Vec<char> = String::from_utf16_lossy(unsafe { wstr(fmt) }).chars().collect();
    let text = tm.and_then(|tm| format_tm(&fmt, &tm));
    strftime_into(buf, max, text.map(|t| t.encode_utf16().collect()))
}
