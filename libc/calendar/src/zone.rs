//! The time zone of an event's times: UTC, none ("floating": the same
//! wall-clock time everywhere), one of the zones FoddiOS knows, or one the
//! file itself describes (`VTIMEZONE`).

use alloc::sync::Arc;
use alloc::string::String;
use alloc::vec::Vec;
use foddi_locale::time::{Dst, Zone};

use crate::rule::Rule;

#[derive(Clone, Debug)]
pub enum Tz {
    Floating,
    Utc,
    Zone(Zone),
    Custom(Arc<Custom>),
}

impl PartialEq for Tz {
    fn eq(&self, o: &Tz) -> bool {
        match (self, o) {
            (Tz::Floating, Tz::Floating) | (Tz::Utc, Tz::Utc) => true,
            (Tz::Zone(a), Tz::Zone(b)) => a == b,
            (Tz::Custom(a), Tz::Custom(b)) => a.id == b.id,
            _ => false,
        }
    }
}

/// A `VTIMEZONE` of a calendar file.
#[derive(Debug, PartialEq, Eq)]
pub struct Custom {
    pub id: String,
    pub parts: Vec<Observance>,
    /// The component as it came, to write it back.
    pub raw: String,
}

/// One `STANDARD` or `DAYLIGHT` part.
#[derive(Debug, PartialEq, Eq)]
pub struct Observance {
    /// First onset, in wall-clock seconds before the change.
    pub onset: i64,
    pub rule: Option<Rule>,
    pub from: i64,
    pub to: i64,
}

impl Custom {
    /// The offset in force at wall-clock time `wall`.
    fn offset(&self, wall: i64) -> i64 {
        let mut best: Option<(i64, i64)> = None;
        for p in &self.parts {
            let mut at = (p.onset <= wall).then_some(p.onset);
            if let Some(r) = &p.rule {
                let year = 400 * 86_400;
                r.expand(
                    p.onset,
                    wall - year,
                    wall + 1,
                    |t| t - p.from,
                    |t| {
                        at = Some(t);
                        true
                    },
                );
            }
            if let Some(t) = at
                && best.is_none_or(|b| t > b.0)
            {
                best = Some((t, p.to));
            }
        }
        let first = || self.parts.iter().min_by_key(|p| p.onset).map_or(0, |p| p.from);
        best.map_or_else(first, |b| b.1)
    }
}

/// Wall-clock seconds in `z` to UTC. A time the clocks skip counts from
/// before the change, one that comes twice means the first.
pub fn zone_to_utc(z: &Zone, wall: i64) -> i64 {
    let std = z.offset_min as i64 * 60;
    [std + 3600, std]
        .into_iter()
        .map(|off| (off, wall - off))
        .find(|(off, t)| z.offset_at(*t) == *off)
        .map_or(wall - std, |(_, t)| t)
}

/// UTC to wall-clock seconds in `z`.
pub fn zone_from_utc(z: &Zone, utc: i64) -> i64 {
    utc + z.offset_at(utc)
}

impl Tz {
    /// Wall-clock seconds in this zone to UTC; `here` stands in for
    /// floating times.
    pub fn to_utc(&self, wall: i64, here: &Zone) -> i64 {
        match self {
            Tz::Floating => zone_to_utc(here, wall),
            Tz::Utc => wall,
            Tz::Zone(z) => zone_to_utc(z, wall),
            Tz::Custom(c) => wall - c.offset(wall),
        }
    }

    /// The `TZID`, for zones that have one.
    pub fn id(&self) -> Option<&str> {
        match self {
            Tz::Zone(z) => Some(z.name),
            Tz::Custom(c) => Some(&c.id),
            _ => None,
        }
    }

    /// The `VTIMEZONE` component that explains [`Tz::id`].
    pub fn component(&self) -> Option<String> {
        let z = match self {
            Tz::Custom(c) => return Some(c.raw.clone()),
            Tz::Zone(z) => z,
            _ => return None,
        };
        let mut o = alloc::format!("BEGIN:VTIMEZONE\r\nTZID:{}\r\n", z.name);
        let std = z.offset_min;
        let mut part = |kind: &str, from: i32, to: i32, start: &str, rule: &str| {
            o.push_str(&alloc::format!(
                "BEGIN:{kind}\r\nDTSTART:{start}\r\nTZOFFSETFROM:{}\r\nTZOFFSETTO:{}\r\n",
                offset_text(from),
                offset_text(to)
            ));
            if !rule.is_empty() {
                o.push_str(&alloc::format!("RRULE:FREQ=YEARLY;{rule}\r\n"));
            }
            o.push_str(&alloc::format!("END:{kind}\r\n"));
        };
        // The onsets are in the wall time before each change; the first
        // ones are days that fit the rules.
        let (on, off) = match z.dst {
            Dst::None => {
                part("STANDARD", std, std, "19700101T000000", "");
                o.push_str("END:VTIMEZONE\r\n");
                return Some(o);
            }
            Dst::Eu => {
                // 01:00 UTC on the last Sundays of March and October.
                let h = 1 + std / 60;
                part_eu(&mut part, std, h);
                o.push_str("END:VTIMEZONE\r\n");
                return Some(o);
            }
            Dst::Us => (
                ("20070311T020000", "BYMONTH=3;BYDAY=2SU"),
                ("20071104T020000", "BYMONTH=11;BYDAY=1SU"),
            ),
            Dst::Au => (
                ("20081005T020000", "BYMONTH=10;BYDAY=1SU"),
                ("20080406T030000", "BYMONTH=4;BYDAY=1SU"),
            ),
            Dst::Nz => (
                ("20070930T020000", "BYMONTH=9;BYDAY=-1SU"),
                ("20080406T030000", "BYMONTH=4;BYDAY=1SU"),
            ),
        };
        part("DAYLIGHT", std, std + 60, on.0, on.1);
        part("STANDARD", std + 60, std, off.0, off.1);
        o.push_str("END:VTIMEZONE\r\n");
        Some(o)
    }
}

/// European Union rules: `h` is the standard wall-clock hour of 01:00 UTC.
fn part_eu(part: &mut impl FnMut(&str, i32, i32, &str, &str), std: i32, h: i32) {
    // West of Greenwich the change falls at midnight (the Azores).
    let on = alloc::format!("19960331T{h:02}0000");
    let off = alloc::format!("19961027T{:02}0000", h + 1);
    part("DAYLIGHT", std, std + 60, &on, "BYMONTH=3;BYDAY=-1SU");
    part("STANDARD", std + 60, std, &off, "BYMONTH=10;BYDAY=-1SU");
}

fn offset_text(min: i32) -> String {
    let sign = if min < 0 { '-' } else { '+' };
    alloc::format!("{sign}{:02}{:02}", min.abs() / 60, min.abs() % 60)
}

/// `+0100` or `-013045` as seconds.
pub fn parse_offset(s: &str) -> Option<i64> {
    let s = s.trim();
    let (sign, d) = match s.as_bytes().first()? {
        b'+' => (1, &s[1..]),
        b'-' => (-1, &s[1..]),
        _ => return None,
    };
    if !d.bytes().all(|c| c.is_ascii_digit()) || (d.len() != 4 && d.len() != 6) {
        return None;
    }
    let n = |r: core::ops::Range<usize>| d.get(r).and_then(|x| x.parse::<i64>().ok());
    Some(sign * (n(0..2)? * 3600 + n(2..4)? * 60 + n(4..6).unwrap_or(0)))
}
