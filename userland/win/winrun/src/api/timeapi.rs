//! Time in KERNEL32.dll: system and local time, file times and time zones,
//! from Microsoft's public documentation (day 9 of the Windows plan,
//! ADR-0040).
//!
//! FoddiOS keeps the clock in UTC and has one time zone, Central European
//! Time with the EU daylight saving rules (`foddi_locale::time`). Windows
//! calls it "W. Europe Standard Time"; [`ZONE`] describes it in the form of
//! a `TIME_ZONE_INFORMATION`, and the conversions work from such a record,
//! so a program that passes its own zone gets that zone's rules.

#![allow(non_snake_case, clippy::upper_case_acronyms)]

use super::kernel32::fail;
use super::{error, exports};
use foddi_locale::time::{civil_from_days, days_from_civil};
use libfoddi::syscall;

type BOOL = i32;
const TRUE: BOOL = 1;
const FALSE: BOOL = 0;

exports! {
    CompareFileTime, DosDateTimeToFileTime, FileTimeToDosDateTime, FileTimeToLocalFileTime,
    FileTimeToSystemTime, GetDynamicTimeZoneInformation, GetLocalTime, GetSystemTime,
    GetSystemTimeAdjustment, GetSystemTimePreciseAsFileTime, GetTimeZoneInformation,
    GetTimeZoneInformationForYear, LocalFileTimeToFileTime, QueryUnbiasedInterruptTime,
    SetLocalTime, SetSystemTime, SystemTimeToFileTime, SystemTimeToTzSpecificLocalTime,
    SystemTimeToTzSpecificLocalTimeEx, TzSpecificLocalTimeToSystemTime,
    TzSpecificLocalTimeToSystemTimeEx,
}

/// 100-nanosecond intervals between 1601-01-01 and 1970-01-01.
pub const EPOCH_1601: u64 = 116_444_736_000_000_000;
const TICKS_PER_SECOND: i64 = 10_000_000;
const TICKS_PER_DAY: i64 = 86_400 * TICKS_PER_SECOND;

const TIME_ZONE_ID_UNKNOWN: u32 = 0;
const TIME_ZONE_ID_STANDARD: u32 = 1;
const TIME_ZONE_ID_DAYLIGHT: u32 = 2;
const TIME_ZONE_ID_INVALID: u32 = 0xffff_ffff;

/// The current time as a FILETIME: 100 ns units since 1601, UTC.
pub fn now() -> u64 {
    EPOCH_1601 + syscall::time_now_ms() * 10_000
}

// ---- SYSTEMTIME --------------------------------------------------------------

/// A SYSTEMTIME: year, month (1-12), day of the week (0 Sunday), day,
/// hour, minute, second, milliseconds.
#[derive(Clone, Copy, Default, PartialEq, Debug)]
#[repr(C)]
pub struct SystemTime {
    pub year: u16,
    pub month: u16,
    pub weekday: u16,
    pub day: u16,
    pub hour: u16,
    pub minute: u16,
    pub second: u16,
    pub ms: u16,
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days from 1601-01-01 to 1970-01-01.
const DAYS_1601: i64 = 134_774;

/// A FILETIME split into fields; `None` past what SYSTEMTIME can hold.
pub fn split(ft: u64) -> Option<SystemTime> {
    if ft >= 0x8000_0000_0000_0000 {
        return None;
    }
    let ticks = ft as i64;
    let days = ticks / TICKS_PER_DAY;
    let rest = ticks % TICKS_PER_DAY;
    let (y, m, d) = civil_from_days(days - DAYS_1601);
    let secs = rest / TICKS_PER_SECOND;
    Some(SystemTime {
        year: y as u16,
        month: m as u16,
        // 1601-01-01 was a Monday.
        weekday: ((days + 1) % 7) as u16,
        day: d as u16,
        hour: (secs / 3600) as u16,
        minute: (secs / 60 % 60) as u16,
        second: (secs % 60) as u16,
        ms: (rest % TICKS_PER_SECOND / 10_000) as u16,
    })
}

/// Fields to a FILETIME, checking them as `SystemTimeToFileTime` does (the
/// day of the week is ignored).
pub fn join(st: &SystemTime) -> Option<u64> {
    let ok = (1601..=30827).contains(&st.year)
        && (1..=12).contains(&st.month)
        && st.day >= 1
        && u32::from(st.day) <= days_in_month(st.year.into(), st.month.into())
        && st.hour < 24
        && st.minute < 60
        && st.second < 60
        && st.ms < 1000;
    if !ok {
        return None;
    }
    let days = days_from_civil(st.year.into(), st.month.into(), st.day.into()) + DAYS_1601;
    let secs = days * 86_400
        + i64::from(st.hour) * 3600
        + i64::from(st.minute) * 60
        + i64::from(st.second);
    Some((secs * TICKS_PER_SECOND + i64::from(st.ms) * 10_000) as u64)
}

/// Reads a SYSTEMTIME the program passed.
fn read_st(p: *const SystemTime) -> Option<SystemTime> {
    // SAFETY: null or a SYSTEMTIME (16 bytes, any alignment).
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

fn write_st(p: *mut SystemTime, st: SystemTime) -> BOOL {
    if p.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a SYSTEMTIME.
    unsafe { p.write_unaligned(st) };
    TRUE
}

fn read_ft(p: *const u64) -> Option<u64> {
    // SAFETY: null or a FILETIME (8 bytes, 4-aligned).
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

fn write_ft(p: *mut u64, ft: u64) -> BOOL {
    if p.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed a FILETIME.
    unsafe { p.write_unaligned(ft) };
    TRUE
}

// ---- Time zones --------------------------------------------------------------

/// A TIME_ZONE_INFORMATION (172 bytes): biases in minutes (UTC = local +
/// bias), names, and the changes to standard and daylight time, each the
/// `day`-th (5 = last) `weekday` of `month` at `hour` local time when the
/// year is 0, or a fixed date otherwise.
#[derive(Clone, Copy)]
#[repr(C)]
pub struct Zone {
    pub bias: i32,
    pub standard_name: [u16; 32],
    pub standard_date: SystemTime,
    pub standard_bias: i32,
    pub daylight_name: [u16; 32],
    pub daylight_date: SystemTime,
    pub daylight_bias: i32,
}

const fn utf16_name(s: &str) -> [u16; 32] {
    let b = s.as_bytes();
    let mut out = [0u16; 32];
    let mut i = 0;
    while i < b.len() && i < 31 {
        out[i] = b[i] as u16;
        i += 1;
    }
    out
}

const fn rule(month: u16, day: u16, hour: u16) -> SystemTime {
    SystemTime { year: 0, month, weekday: 0, day, hour, minute: 0, second: 0, ms: 0 }
}

pub const ZONE_KEY: &str = "W. Europe Standard Time";

/// Central European Time: UTC+1, and UTC+2 from 02:00 on the last Sunday of
/// March to 03:00 on the last Sunday of October.
pub const ZONE: Zone = Zone {
    bias: -60,
    standard_name: utf16_name("W. Europe Standard Time"),
    standard_date: rule(10, 5, 3),
    standard_bias: 0,
    daylight_name: utf16_name("W. Europe Daylight Time"),
    daylight_date: rule(3, 5, 2),
    daylight_bias: -60,
};

impl Zone {
    fn has_daylight(&self) -> bool {
        self.standard_date.month != 0 && self.daylight_date.month != 0
    }

    /// When a change happens in `year`, as a FILETIME in the zone's local
    /// time before the change.
    fn change(date: &SystemTime, year: i64) -> i64 {
        let month = u32::from(date.month);
        let day = if date.year != 0 {
            u32::from(date.day)
        } else {
            // The `day`-th `weekday` of the month (5 or more: the last one).
            let first = days_from_civil(year, month, 1);
            let first_weekday = (first + 4).rem_euclid(7) as u32; // 0 Sunday
            let mut d = 1 + (u32::from(date.weekday) + 7 - first_weekday) % 7;
            d += 7 * (u32::from(date.day).clamp(1, 5) - 1);
            while d > days_in_month(year, month) {
                d -= 7;
            }
            d
        };
        let days = days_from_civil(year, month, day) + DAYS_1601;
        days * TICKS_PER_DAY
            + (i64::from(date.hour) * 3600 + i64::from(date.minute) * 60 + i64::from(date.second))
                * TICKS_PER_SECOND
            + i64::from(date.ms) * 10_000
    }

    /// Whether daylight time is in force at UTC FILETIME `utc`.
    pub fn daylight_at(&self, utc: i64) -> bool {
        if !self.has_daylight() {
            return false;
        }
        let year = split(utc.max(0) as u64).map_or(1601, |s| i64::from(s.year));
        let minute = 60 * TICKS_PER_SECOND;
        // Daylight time starts at a standard-time instant and ends at a
        // daylight-time one.
        let start = Self::change(&self.daylight_date, year)
            + i64::from(self.bias + self.standard_bias) * minute;
        let end = Self::change(&self.standard_date, year)
            + i64::from(self.bias + self.daylight_bias) * minute;
        if start < end {
            utc >= start && utc < end
        } else {
            // Southern hemisphere: daylight time spans the new year.
            utc >= start || utc < end
        }
    }

    /// Minutes to add to UTC to get local time at UTC FILETIME `utc`.
    pub fn offset_at(&self, utc: i64) -> i64 {
        let extra = if self.daylight_at(utc) { self.daylight_bias } else { self.standard_bias };
        -i64::from(self.bias + extra)
    }

    pub fn local_from_utc(&self, utc: u64) -> u64 {
        (utc as i64 + self.offset_at(utc as i64) * 60 * TICKS_PER_SECOND) as u64
    }

    /// Local time to UTC. A local time that happens twice (the hour after
    /// the change back) is taken as standard time; one that never happens
    /// (the hour skipped in spring) moves forward with the clock.
    pub fn utc_from_local(&self, local: u64) -> u64 {
        let minute = 60 * TICKS_PER_SECOND;
        let standard = local as i64 + i64::from(self.bias + self.standard_bias) * minute;
        if !self.daylight_at(standard) {
            return standard as u64;
        }
        let daylight = local as i64 + i64::from(self.bias + self.daylight_bias) * minute;
        if self.daylight_at(daylight) { daylight as u64 } else { standard as u64 }
    }

    /// Which time is in force now.
    fn current_id(&self) -> u32 {
        if !self.has_daylight() {
            TIME_ZONE_ID_UNKNOWN
        } else if self.daylight_at(now() as i64) {
            TIME_ZONE_ID_DAYLIGHT
        } else {
            TIME_ZONE_ID_STANDARD
        }
    }
}

/// FoddiOS's local time now, as a FILETIME.
pub fn local_now() -> u64 {
    ZONE.local_from_utc(now())
}

fn read_zone(p: *const Zone) -> Option<Zone> {
    // SAFETY: null or a TIME_ZONE_INFORMATION (172 bytes).
    (!p.is_null()).then(|| unsafe { p.read_unaligned() })
}

// ---- Exported functions ------------------------------------------------------

extern "win64" fn GetSystemTime(out: *mut SystemTime) {
    if let Some(st) = split(now()) {
        write_st(out, st);
    }
}

extern "win64" fn GetLocalTime(out: *mut SystemTime) {
    if let Some(st) = split(local_now()) {
        write_st(out, st);
    }
}

/// Only the administrator may set the clock; Windows programs run without
/// that privilege (`ERROR_PRIVILEGE_NOT_HELD`).
extern "win64" fn SetSystemTime(_st: *const SystemTime) -> BOOL {
    fail(1314, FALSE)
}

extern "win64" fn SetLocalTime(_st: *const SystemTime) -> BOOL {
    fail(1314, FALSE)
}

extern "win64" fn GetSystemTimePreciseAsFileTime(out: *mut u64) {
    write_ft(out, now());
}

/// The clock is not adjusted: 15.625 ms ticks, adjustment disabled.
extern "win64" fn GetSystemTimeAdjustment(
    adjust: *mut u32,
    increment: *mut u32,
    disabled: *mut BOOL,
) -> BOOL {
    // SAFETY: the program passed three pointers to DWORDs.
    unsafe {
        if adjust.is_null() || increment.is_null() || disabled.is_null() {
            return fail(error::INVALID_PARAMETER, FALSE);
        }
        adjust.write_unaligned(156_250);
        increment.write_unaligned(156_250);
        disabled.write_unaligned(TRUE);
    }
    TRUE
}

/// Time since boot in 100 ns units; FoddiOS does not count sleep.
extern "win64" fn QueryUnbiasedInterruptTime(out: *mut u64) -> BOOL {
    write_ft(out, syscall::uptime_ms() * 10_000)
}

extern "win64" fn FileTimeToSystemTime(ft: *const u64, out: *mut SystemTime) -> BOOL {
    match read_ft(ft).and_then(split) {
        Some(st) => write_st(out, st),
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

extern "win64" fn SystemTimeToFileTime(st: *const SystemTime, out: *mut u64) -> BOOL {
    match read_st(st).as_ref().and_then(join) {
        Some(ft) => write_ft(out, ft),
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

/// As documented, with the bias in force now, not the one of that date.
extern "win64" fn FileTimeToLocalFileTime(ft: *const u64, out: *mut u64) -> BOOL {
    let Some(ft) = read_ft(ft) else { return fail(error::INVALID_PARAMETER, FALSE) };
    let offset = ZONE.offset_at(now() as i64) * 60 * TICKS_PER_SECOND;
    write_ft(out, (ft as i64 + offset) as u64)
}

extern "win64" fn LocalFileTimeToFileTime(ft: *const u64, out: *mut u64) -> BOOL {
    let Some(ft) = read_ft(ft) else { return fail(error::INVALID_PARAMETER, FALSE) };
    let offset = ZONE.offset_at(now() as i64) * 60 * TICKS_PER_SECOND;
    write_ft(out, (ft as i64 - offset) as u64)
}

extern "win64" fn CompareFileTime(a: *const u64, b: *const u64) -> i32 {
    let (a, b) = (read_ft(a).unwrap_or(0), read_ft(b).unwrap_or(0));
    a.cmp(&b) as i32
}

/// MS-DOS date and time (as FAT keeps them) to a FILETIME.
extern "win64" fn DosDateTimeToFileTime(date: u16, time: u16, out: *mut u64) -> BOOL {
    let st = SystemTime {
        year: 1980 + (date >> 9),
        month: (date >> 5) & 15,
        weekday: 0,
        day: date & 31,
        hour: time >> 11,
        minute: (time >> 5) & 63,
        second: (time & 31) * 2,
        ms: 0,
    };
    match join(&st) {
        Some(ft) => write_ft(out, ft),
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

extern "win64" fn FileTimeToDosDateTime(ft: *const u64, date: *mut u16, time: *mut u16) -> BOOL {
    let Some(st) = read_ft(ft).and_then(split).filter(|s| (1980..2108).contains(&s.year)) else {
        return fail(error::INVALID_PARAMETER, FALSE);
    };
    if date.is_null() || time.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    // SAFETY: the program passed two pointers to WORDs.
    unsafe {
        date.write_unaligned(((st.year - 1980) << 9) | (st.month << 5) | st.day);
        time.write_unaligned((st.hour << 11) | (st.minute << 5) | (st.second / 2));
    }
    TRUE
}

extern "win64" fn GetTimeZoneInformation(out: *mut Zone) -> u32 {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, TIME_ZONE_ID_INVALID);
    }
    // SAFETY: the program passed a TIME_ZONE_INFORMATION.
    unsafe { out.write_unaligned(ZONE) };
    ZONE.current_id()
}

/// DYNAMIC_TIME_ZONE_INFORMATION: the zone, its registry key name
/// (WCHAR[128]) and whether dynamic daylight time is disabled.
extern "win64" fn GetDynamicTimeZoneInformation(out: *mut u8) -> u32 {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, TIME_ZONE_ID_INVALID);
    }
    let mut key = [0u16; 128];
    for (k, u) in key.iter_mut().zip(ZONE_KEY.encode_utf16()) {
        *k = u;
    }
    // SAFETY: the program passed a DYNAMIC_TIME_ZONE_INFORMATION (432
    // bytes): the 172 of TIME_ZONE_INFORMATION, the key name, a BOOLEAN.
    unsafe {
        (out as *mut Zone).write_unaligned(ZONE);
        core::ptr::copy_nonoverlapping(key.as_ptr() as *const u8, out.add(172), 256);
        *out.add(428) = 0;
    }
    ZONE.current_id()
}

/// The zone's rules do not change from year to year; a dynamic zone the
/// program names must be FoddiOS's own (or null).
extern "win64" fn GetTimeZoneInformationForYear(
    _year: u16,
    dynamic: *const u8,
    out: *mut Zone,
) -> BOOL {
    if out.is_null() {
        return fail(error::INVALID_PARAMETER, FALSE);
    }
    if !dynamic.is_null() {
        // SAFETY: a DYNAMIC_TIME_ZONE_INFORMATION; its key name is at 172.
        let key = unsafe { core::slice::from_raw_parts(dynamic.add(172) as *const u16, 128) };
        let n = key.iter().position(|&u| u == 0).unwrap_or(128);
        let empty = n == 0;
        if !empty && !key[..n].iter().copied().eq(ZONE_KEY.encode_utf16()) {
            return fail(2, FALSE); // ERROR_FILE_NOT_FOUND
        }
    }
    // SAFETY: the program passed a TIME_ZONE_INFORMATION.
    unsafe { out.write_unaligned(ZONE) };
    TRUE
}

fn to_local(zone: *const Zone, utc: *const SystemTime, out: *mut SystemTime) -> BOOL {
    let zone = read_zone(zone).unwrap_or(ZONE);
    match read_st(utc).as_ref().and_then(join).and_then(|ft| split(zone.local_from_utc(ft))) {
        Some(st) => write_st(out, st),
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

fn to_utc(zone: *const Zone, local: *const SystemTime, out: *mut SystemTime) -> BOOL {
    let zone = read_zone(zone).unwrap_or(ZONE);
    match read_st(local).as_ref().and_then(join).and_then(|ft| split(zone.utc_from_local(ft))) {
        Some(st) => write_st(out, st),
        None => fail(error::INVALID_PARAMETER, FALSE),
    }
}

extern "win64" fn SystemTimeToTzSpecificLocalTime(
    zone: *const Zone,
    utc: *const SystemTime,
    out: *mut SystemTime,
) -> BOOL {
    to_local(zone, utc, out)
}

/// The dynamic record starts with the TIME_ZONE_INFORMATION.
extern "win64" fn SystemTimeToTzSpecificLocalTimeEx(
    zone: *const Zone,
    utc: *const SystemTime,
    out: *mut SystemTime,
) -> BOOL {
    to_local(zone, utc, out)
}

extern "win64" fn TzSpecificLocalTimeToSystemTime(
    zone: *const Zone,
    local: *const SystemTime,
    out: *mut SystemTime,
) -> BOOL {
    to_utc(zone, local, out)
}

extern "win64" fn TzSpecificLocalTimeToSystemTimeEx(
    zone: *const Zone,
    local: *const SystemTime,
    out: *mut SystemTime,
) -> BOOL {
    to_utc(zone, local, out)
}
