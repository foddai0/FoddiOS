//! Calendar dates and the local time zone (Central European Time with
//! daylight saving, the only zone supported for now; a setting comes
//! later).

/// A local date and time.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct DateTime {
    pub year: i64,
    pub month: u32,
    pub day: u32,
    pub hour: u32,
    pub minute: u32,
    pub second: u32,
}

/// Days since 1970-01-01 to (year, month, day), proleptic Gregorian.
pub fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) to days since 1970-01-01.
pub fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// UTC split into fields.
pub fn utc(seconds: i64) -> DateTime {
    let (year, month, day) = civil_from_days(seconds.div_euclid(86_400));
    let s = seconds.rem_euclid(86_400) as u32;
    DateTime { year, month, day, hour: s / 3600, minute: s % 3600 / 60, second: s % 60 }
}

/// 01:00 UTC on the last Sunday of `month`, in Unix seconds.
fn last_sunday_1utc(year: i64, month: u32) -> i64 {
    let last = days_from_civil(year, month, 31);
    // 1970-01-01 was a Thursday; weekday 0 = Sunday.
    let weekday = (last + 4).rem_euclid(7);
    (last - weekday) * 86_400 + 3600
}

/// Local time in Central Europe: UTC+1, UTC+2 from the last Sunday of
/// March to the last Sunday of October (EU rules).
pub fn local(unix_ms: u64) -> DateTime {
    let t = (unix_ms / 1000) as i64;
    let year = utc(t).year;
    let summer = t >= last_sunday_1utc(year, 3) && t < last_sunday_1utc(year, 10);
    utc(t + if summer { 7200 } else { 3600 })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dates_round_trip() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(days_from_civil(2026, 12, 10), 20_797);
        assert_eq!(civil_from_days(20_797), (2026, 12, 10));
    }

    #[test]
    fn rome_offsets() {
        // 2026-12-10 20:00 UTC is 21:00 in Rome (winter).
        let t = days_from_civil(2026, 12, 10) as u64 * 86_400_000 + 20 * 3_600_000;
        assert_eq!(local(t).hour, 21);
        // 2026-07-01 12:00 UTC is 14:00 (summer).
        let t = days_from_civil(2026, 7, 1) as u64 * 86_400_000 + 12 * 3_600_000;
        assert_eq!(local(t).hour, 14);
    }
}
