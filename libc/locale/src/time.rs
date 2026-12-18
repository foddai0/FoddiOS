//! Calendar dates and time zones.
//!
//! The kernel keeps the system's time zone as a number (`time_zone`
//! system call, ADR-0045); [`Zone::from_id`] turns it into one of the
//! zones of [`ZONES`], each a standard offset from UTC and a daylight
//! saving rule. Id 0 means "not set" and stands for Europe/Rome, the zone
//! FoddiOS used before zones could be chosen.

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

/// The weekday of a day number (days since 1970-01-01): 0 = Sunday.
pub fn weekday(days: i64) -> u32 {
    // 1970-01-01 was a Thursday.
    (days + 4).rem_euclid(7) as u32
}

/// The number of days in `month` of `year`.
pub fn month_days(year: i64, month: u32) -> u32 {
    match month {
        2 if (year % 4 == 0 && year % 100 != 0) || year % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// When daylight saving time applies.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Dst {
    /// Never.
    None,
    /// European Union: one hour ahead from 01:00 UTC on the last Sunday
    /// of March to 01:00 UTC on the last Sunday of October.
    Eu,
    /// United States and Canada: from 02:00 local time on the second
    /// Sunday of March to 02:00 local (daylight) time on the first Sunday
    /// of November.
    Us,
    /// South-eastern Australia: from 02:00 standard time on the first
    /// Sunday of October to 03:00 daylight time on the first Sunday of
    /// April.
    Au,
    /// New Zealand: from 02:00 standard time on the last Sunday of
    /// September to 03:00 daylight time on the first Sunday of April.
    Nz,
}

/// A time zone: its IANA name, standard offset from UTC in minutes, the
/// daylight saving rule and the catalog key of its city name.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Zone {
    pub name: &'static str,
    pub offset_min: i32,
    pub dst: Dst,
    pub city: &'static str,
}

const fn z(name: &'static str, offset_min: i32, dst: Dst, city: &'static str) -> Zone {
    Zone { name, offset_min, dst, city }
}

/// The zones FoddiOS knows, west to east. A zone's id is its index plus
/// one; ids are saved, so new zones go at the end of a group of the same
/// offset only in a new table version (see ADR-0045).
pub const ZONES: [Zone; 52] = [
    z("Pacific/Honolulu", -600, Dst::None, "zone.honolulu"),
    z("America/Anchorage", -540, Dst::Us, "zone.anchorage"),
    z("America/Los_Angeles", -480, Dst::Us, "zone.los_angeles"),
    z("America/Denver", -420, Dst::Us, "zone.denver"),
    z("America/Phoenix", -420, Dst::None, "zone.phoenix"),
    z("America/Chicago", -360, Dst::Us, "zone.chicago"),
    z("America/Mexico_City", -360, Dst::None, "zone.mexico_city"),
    z("America/New_York", -300, Dst::Us, "zone.new_york"),
    z("America/Toronto", -300, Dst::Us, "zone.toronto"),
    z("America/Bogota", -300, Dst::None, "zone.bogota"),
    z("America/Halifax", -240, Dst::Us, "zone.halifax"),
    z("America/Sao_Paulo", -180, Dst::None, "zone.sao_paulo"),
    z("America/Argentina/Buenos_Aires", -180, Dst::None, "zone.buenos_aires"),
    z("Atlantic/Azores", -60, Dst::Eu, "zone.azores"),
    z("UTC", 0, Dst::None, "zone.utc"),
    z("Europe/London", 0, Dst::Eu, "zone.london"),
    z("Europe/Dublin", 0, Dst::Eu, "zone.dublin"),
    z("Europe/Lisbon", 0, Dst::Eu, "zone.lisbon"),
    z("Europe/Rome", 60, Dst::Eu, "zone.rome"),
    z("Europe/Paris", 60, Dst::Eu, "zone.paris"),
    z("Europe/Berlin", 60, Dst::Eu, "zone.berlin"),
    z("Europe/Madrid", 60, Dst::Eu, "zone.madrid"),
    z("Europe/Amsterdam", 60, Dst::Eu, "zone.amsterdam"),
    z("Europe/Brussels", 60, Dst::Eu, "zone.brussels"),
    z("Europe/Zurich", 60, Dst::Eu, "zone.zurich"),
    z("Europe/Vienna", 60, Dst::Eu, "zone.vienna"),
    z("Europe/Stockholm", 60, Dst::Eu, "zone.stockholm"),
    z("Europe/Warsaw", 60, Dst::Eu, "zone.warsaw"),
    z("Africa/Lagos", 60, Dst::None, "zone.lagos"),
    z("Europe/Athens", 120, Dst::Eu, "zone.athens"),
    z("Europe/Helsinki", 120, Dst::Eu, "zone.helsinki"),
    z("Europe/Bucharest", 120, Dst::Eu, "zone.bucharest"),
    z("Europe/Kyiv", 120, Dst::Eu, "zone.kyiv"),
    z("Africa/Johannesburg", 120, Dst::None, "zone.johannesburg"),
    z("Europe/Istanbul", 180, Dst::None, "zone.istanbul"),
    z("Europe/Moscow", 180, Dst::None, "zone.moscow"),
    z("Africa/Nairobi", 180, Dst::None, "zone.nairobi"),
    z("Asia/Dubai", 240, Dst::None, "zone.dubai"),
    z("Asia/Karachi", 300, Dst::None, "zone.karachi"),
    z("Asia/Kolkata", 330, Dst::None, "zone.kolkata"),
    z("Asia/Dhaka", 360, Dst::None, "zone.dhaka"),
    z("Asia/Bangkok", 420, Dst::None, "zone.bangkok"),
    z("Asia/Shanghai", 480, Dst::None, "zone.shanghai"),
    z("Asia/Hong_Kong", 480, Dst::None, "zone.hong_kong"),
    z("Asia/Singapore", 480, Dst::None, "zone.singapore"),
    z("Australia/Perth", 480, Dst::None, "zone.perth"),
    z("Asia/Tokyo", 540, Dst::None, "zone.tokyo"),
    z("Asia/Seoul", 540, Dst::None, "zone.seoul"),
    z("Australia/Adelaide", 570, Dst::Au, "zone.adelaide"),
    z("Australia/Brisbane", 600, Dst::None, "zone.brisbane"),
    z("Australia/Sydney", 600, Dst::Au, "zone.sydney"),
    z("Pacific/Auckland", 720, Dst::Nz, "zone.auckland"),
];

/// The zone used when none is set.
pub const DEFAULT_ZONE: &str = "Europe/Rome";

/// Day number of the `n`th (1-based) Sunday of `month`, or of the last
/// one when `n` is 0.
fn sunday(year: i64, month: u32, n: u32) -> i64 {
    if n == 0 {
        let last = days_from_civil(year, month, month_days(year, month));
        last - weekday(last) as i64
    } else {
        let first = days_from_civil(year, month, 1);
        let to_sunday = (7 - weekday(first) as i64) % 7;
        first + to_sunday + 7 * (n as i64 - 1)
    }
}

impl Zone {
    /// The zone with this id (index + 1); the default zone for 0 and for
    /// unknown ids.
    pub fn from_id(id: u64) -> Zone {
        match ZONES.get((id as usize).wrapping_sub(1)) {
            Some(z) => *z,
            None => Zone::by_name(DEFAULT_ZONE).unwrap(),
        }
    }

    /// The id to save for this zone.
    pub fn id(&self) -> u64 {
        ZONES.iter().position(|z| z.name == self.name).map_or(0, |i| i as u64 + 1)
    }

    /// The zone with this IANA name.
    pub fn by_name(name: &str) -> Option<Zone> {
        ZONES.iter().find(|z| z.name == name).copied()
    }

    /// True while daylight saving time applies at Unix time `t` (seconds).
    pub fn is_dst(&self, t: i64) -> bool {
        let std = self.offset_min as i64 * 60;
        let year = utc(t + std).year;
        let at = |day: i64, hour: i64| day * 86_400 + hour * 3600;
        match self.dst {
            Dst::None => false,
            Dst::Eu => t >= at(sunday(year, 3, 0), 1) && t < at(sunday(year, 10, 0), 1),
            Dst::Us => {
                // Local wall-clock 02:00 standard, then 02:00 daylight
                // (01:00 standard).
                let start = at(sunday(year, 3, 2), 2) - std;
                let end = at(sunday(year, 11, 1), 1) - std;
                t >= start && t < end
            }
            // Southern hemisphere: summer spans the turn of the year.
            Dst::Au => {
                let end = at(sunday(year, 4, 1), 2) - std;
                let start = at(sunday(year, 10, 1), 2) - std;
                t < end || t >= start
            }
            Dst::Nz => {
                let end = at(sunday(year, 4, 1), 2) - std;
                let start = at(sunday(year, 9, 0), 2) - std;
                t < end || t >= start
            }
        }
    }

    /// The offset from UTC at Unix time `t` (seconds), in seconds.
    pub fn offset_at(&self, t: i64) -> i64 {
        self.offset_min as i64 * 60 + if self.is_dst(t) { 3600 } else { 0 }
    }

    /// Local time in this zone at `unix_ms`.
    pub fn local(&self, unix_ms: u64) -> DateTime {
        let t = (unix_ms / 1000) as i64;
        utc(t + self.offset_at(t))
    }

    /// The standard offset as "UTC+01:00".
    pub fn offset_text(&self, out: &mut crate::Text<12>) {
        use core::fmt::Write;
        let m = self.offset_min;
        let sign = if m < 0 { '-' } else { '+' };
        let _ = write!(out, "UTC{}{:02}:{:02}", sign, m.abs() / 60, m.abs() % 60);
    }
}

/// Local time at `unix_ms` in the zone with id `zone` (the number the
/// `time_zone` system call returns).
pub fn local(zone: u64, unix_ms: u64) -> DateTime {
    Zone::from_id(zone).local(unix_ms)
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
        assert_eq!(local(0, t).hour, 21);
        // 2026-07-01 12:00 UTC is 14:00 (summer).
        let t = days_from_civil(2026, 7, 1) as u64 * 86_400_000 + 12 * 3_600_000;
        assert_eq!(local(0, t).hour, 14);
    }

    fn at(y: i64, m: u32, d: u32, h: i64, min: i64) -> i64 {
        days_from_civil(y, m, d) * 86_400 + h * 3600 + min * 60
    }

    fn zone(name: &str) -> Zone {
        Zone::by_name(name).unwrap()
    }

    #[test]
    fn ids_round_trip() {
        for z in ZONES {
            assert_eq!(Zone::from_id(z.id()), z);
        }
        assert_eq!(Zone::from_id(0).name, "Europe/Rome");
        assert_eq!(Zone::from_id(999).name, "Europe/Rome");
        // West to east.
        assert!(ZONES.windows(2).all(|w| w[0].offset_min <= w[1].offset_min));
    }

    #[test]
    fn eu_switch_moments() {
        let rome = zone("Europe/Rome");
        // 2027: summer time from 2027-03-28 01:00 UTC to 2027-10-31 01:00 UTC.
        assert!(!rome.is_dst(at(2027, 3, 28, 0, 59)));
        assert!(rome.is_dst(at(2027, 3, 28, 1, 0)));
        assert!(rome.is_dst(at(2027, 10, 31, 0, 59)));
        assert!(!rome.is_dst(at(2027, 10, 31, 1, 0)));
        let london = zone("Europe/London");
        assert_eq!(london.offset_at(at(2027, 7, 1, 12, 0)), 3600);
        assert_eq!(london.offset_at(at(2027, 1, 1, 12, 0)), 0);
    }

    #[test]
    fn us_switch_moments() {
        let ny = zone("America/New_York");
        // 2027-03-14 02:00 EST = 07:00 UTC; 2027-11-07 02:00 EDT = 06:00 UTC.
        assert!(!ny.is_dst(at(2027, 3, 14, 6, 59)));
        assert!(ny.is_dst(at(2027, 3, 14, 7, 0)));
        assert!(ny.is_dst(at(2027, 11, 7, 5, 59)));
        assert!(!ny.is_dst(at(2027, 11, 7, 6, 0)));
        let la = zone("America/Los_Angeles");
        let t = at(2027, 7, 4, 19, 0) as u64 * 1000;
        assert_eq!(la.local(t).hour, 12);
        assert!(!zone("America/Phoenix").is_dst(at(2027, 7, 4, 19, 0)));
    }

    #[test]
    fn southern_switch_moments() {
        let syd = zone("Australia/Sydney");
        // 2027-04-04 03:00 AEDT = 2027-04-03 16:00 UTC;
        // 2027-10-03 02:00 AEST = 2027-10-02 16:00 UTC.
        assert!(syd.is_dst(at(2027, 4, 3, 15, 59)));
        assert!(!syd.is_dst(at(2027, 4, 3, 16, 0)));
        assert!(!syd.is_dst(at(2027, 10, 2, 15, 59)));
        assert!(syd.is_dst(at(2027, 10, 2, 16, 0)));
        assert_eq!(syd.local(at(2027, 1, 1, 0, 0) as u64 * 1000).hour, 11);
        let akl = zone("Pacific/Auckland");
        // 2027-09-26 02:00 NZST = 2027-09-25 14:00 UTC.
        assert!(!akl.is_dst(at(2027, 9, 25, 13, 59)));
        assert!(akl.is_dst(at(2027, 9, 25, 14, 0)));
        assert_eq!(zone("Australia/Adelaide").local(at(2027, 7, 1, 0, 0) as u64 * 1000).minute, 30);
    }

    #[test]
    fn every_zone_has_a_name() {
        for z in ZONES {
            for lang in crate::Lang::ALL {
                assert_ne!(crate::tr(lang, z.city), z.city, "{}", z.name);
            }
        }
    }

    #[test]
    fn calendar_helpers() {
        assert_eq!(weekday(days_from_civil(2026, 12, 17)), 4);
        assert_eq!(month_days(2028, 2), 29);
        assert_eq!(month_days(2100, 2), 28);
        assert_eq!(month_days(2000, 2), 29);
        assert_eq!(month_days(2026, 4), 30);
        let mut t = crate::Text::<12>::new();
        zone("Asia/Kolkata").offset_text(&mut t);
        assert_eq!(t.as_str(), "UTC+05:30");
        let mut t = crate::Text::<12>::new();
        zone("America/New_York").offset_text(&mut t);
        assert_eq!(t.as_str(), "UTC-05:00");
    }
}
