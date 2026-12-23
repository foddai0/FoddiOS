//! Recurrence rules (RFC 5545 section 3.3.10): `FREQ=WEEKLY;BYDAY=MO,WE`.
//!
//! Rules work on wall-clock seconds in the event's own time zone, so an
//! event at nine stays at nine when the clocks change. Rules that count
//! weeks or days of the year or repeat within a day are not understood:
//! [`Rule::parse`] returns `None` and the event is shown once.

use alloc::string::String;
use alloc::vec::Vec;
use foddi_locale::time::{civil_from_days, days_from_civil, month_days, weekday};

const DAY: i64 = 86_400;
/// Periods looked at before giving up on a rule that never matches (such
/// as 30 February).
const MAX_PERIODS: i64 = 40_000;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Freq {
    Daily,
    Weekly,
    Monthly,
    Yearly,
}

#[derive(Clone, PartialEq, Eq, Debug)]
pub struct Rule {
    pub freq: Freq,
    pub interval: i64,
    pub count: Option<u32>,
    /// The last moment: seconds, and whether they are UTC (else wall
    /// time). A date alone means the end of that day.
    pub until: Option<(i64, bool)>,
    /// (ordinal or 0, weekday with 0 = Sunday).
    pub by_day: Vec<(i32, u32)>,
    pub by_month_day: Vec<i32>,
    pub by_month: Vec<u32>,
    pub by_set_pos: Vec<i32>,
    /// The first day of the week (0 = Sunday).
    pub week_start: u32,
}

const DAYS: [&str; 7] = ["SU", "MO", "TU", "WE", "TH", "FR", "SA"];

fn list<T>(v: &str, f: impl Fn(&str) -> Option<T>) -> Option<Vec<T>> {
    v.split(',').map(|x| f(x.trim())).collect()
}

fn ranged(s: &str, max: i32) -> Option<i32> {
    let n: i32 = s.strip_prefix('+').unwrap_or(s).parse().ok()?;
    (n != 0 && n.abs() <= max).then_some(n)
}

impl Rule {
    pub fn new(freq: Freq) -> Rule {
        Rule {
            freq,
            interval: 1,
            count: None,
            until: None,
            by_day: Vec::new(),
            by_month_day: Vec::new(),
            by_month: Vec::new(),
            by_set_pos: Vec::new(),
            week_start: 1,
        }
    }

    pub fn parse(text: &str) -> Option<Rule> {
        let mut r = Rule::new(Freq::Daily);
        let mut freq = None;
        for part in text.split(';').filter(|p| !p.trim().is_empty()) {
            let (k, v) = part.split_once('=')?;
            let v = v.trim();
            match k.trim().to_ascii_uppercase().as_str() {
                "FREQ" => {
                    freq = Some(match v.to_ascii_uppercase().as_str() {
                        "DAILY" => Freq::Daily,
                        "WEEKLY" => Freq::Weekly,
                        "MONTHLY" => Freq::Monthly,
                        "YEARLY" => Freq::Yearly,
                        _ => return None,
                    })
                }
                "INTERVAL" => r.interval = v.parse().ok().filter(|n| (1..=10_000).contains(n))?,
                "COUNT" => r.count = Some(v.parse().ok()?),
                "UNTIL" => {
                    let (t, utc, date) = crate::ics::moment(v)?;
                    r.until = Some((if date { t + DAY - 1 } else { t }, utc));
                }
                "BYDAY" => {
                    r.by_day = list(v, |d| {
                        let split = d.len().checked_sub(2)?;
                        let name = d.get(split..)?.to_ascii_uppercase();
                        let wd = DAYS.iter().position(|x| *x == name)? as u32;
                        let n = if split == 0 { 0 } else { ranged(&d[..split], 53)? };
                        Some((n, wd))
                    })?
                }
                "BYMONTHDAY" => r.by_month_day = list(v, |d| ranged(d, 31))?,
                "BYMONTH" => {
                    r.by_month = list(v, |m| m.parse().ok().filter(|m| (1..=12).contains(m)))?
                }
                "BYSETPOS" => r.by_set_pos = list(v, |d| ranged(d, 366))?,
                "WKST" => {
                    let v = v.to_ascii_uppercase();
                    r.week_start = DAYS.iter().position(|x| *x == v)? as u32;
                }
                _ => return None,
            }
        }
        r.freq = freq?;
        Some(r)
    }

    pub fn write(&self) -> String {
        use core::fmt::Write;
        let mut o = String::from(match self.freq {
            Freq::Daily => "FREQ=DAILY",
            Freq::Weekly => "FREQ=WEEKLY",
            Freq::Monthly => "FREQ=MONTHLY",
            Freq::Yearly => "FREQ=YEARLY",
        });
        if self.interval != 1 {
            let _ = write!(o, ";INTERVAL={}", self.interval);
        }
        if let Some(n) = self.count {
            let _ = write!(o, ";COUNT={n}");
        }
        if let Some((t, utc)) = self.until {
            o.push_str(";UNTIL=");
            crate::ics::push_moment(&mut o, t, utc);
        }
        let mut put = |name: &str, items: Vec<String>| {
            if !items.is_empty() {
                let _ = write!(o, ";{name}={}", items.join(","));
            }
        };
        let num = |v: &Vec<i32>| v.iter().map(|n| alloc::format!("{n}")).collect::<Vec<_>>();
        put("BYMONTH", self.by_month.iter().map(|m| alloc::format!("{m}")).collect());
        put("BYMONTHDAY", num(&self.by_month_day));
        put(
            "BYDAY",
            self.by_day
                .iter()
                .map(|(n, d)| match n {
                    0 => String::from(DAYS[*d as usize]),
                    n => alloc::format!("{n}{}", DAYS[*d as usize]),
                })
                .collect(),
        );
        put("BYSETPOS", num(&self.by_set_pos));
        if self.week_start != 1 {
            let _ = write!(o, ";WKST={}", DAYS[self.week_start as usize]);
        }
        o
    }

    /// Calls `f` with the start of each occurrence of a series that begins
    /// at `start`, in order, from the first at or after `from` on, until
    /// `f` returns false or an occurrence is at or after `to`. All are
    /// wall-clock seconds; `utc` turns one into UTC (for `UNTIL`).
    pub fn expand(
        &self,
        start: i64,
        from: i64,
        to: i64,
        utc: impl Fn(i64) -> i64,
        mut f: impl FnMut(i64) -> bool,
    ) {
        let (day0, tod) = (start.div_euclid(DAY), start.rem_euclid(DAY));
        let (y0, m0, _) = civil_from_days(day0);
        let week0 = day0 - (weekday(day0) as i64 - self.week_start as i64).rem_euclid(7);
        // Without a count the periods before `from` need no look.
        let mut k = 0;
        if self.count.is_none() && from > start {
            let days = from.div_euclid(DAY) - day0;
            let len = match self.freq {
                Freq::Daily => 1,
                Freq::Weekly => 7,
                Freq::Monthly => 31,
                Freq::Yearly => 366,
            };
            k = (days / (len * self.interval) - 1).max(0);
        }
        let last = k + MAX_PERIODS;
        let mut left = self.count.unwrap_or(u32::MAX);
        let mut days: Vec<i64> = Vec::new();
        while k < last {
            days.clear();
            let step = k * self.interval;
            let first = match self.freq {
                Freq::Daily => {
                    let d = day0 + step;
                    if self.allows(d) {
                        days.push(d);
                    }
                    d
                }
                Freq::Weekly => {
                    let w = week0 + 7 * step;
                    for i in 0..7 {
                        let wd = weekday(w + i);
                        let on = if self.by_day.is_empty() {
                            wd == weekday(day0)
                        } else {
                            self.by_day.iter().any(|d| d.1 == wd)
                        };
                        if on && self.month_ok(w + i) {
                            days.push(w + i);
                        }
                    }
                    w
                }
                Freq::Monthly => {
                    let m = y0 * 12 + m0 as i64 - 1 + step;
                    let (y, m) = (m.div_euclid(12), m.rem_euclid(12) as u32 + 1);
                    if self.by_month.is_empty() || self.by_month.contains(&m) {
                        self.month(y, m, day0, &mut days);
                    }
                    days_from_civil(y, m, 1)
                }
                Freq::Yearly => {
                    let y = y0 + step;
                    self.year(y, m0, day0, &mut days);
                    days_from_civil(y, 1, 1)
                }
            };
            if first * DAY >= to {
                return;
            }
            days.sort_unstable();
            days.dedup();
            if !self.by_set_pos.is_empty() {
                let n = days.len() as i32;
                let keep: Vec<i64> = (0..n)
                    .filter(|i| self.by_set_pos.iter().any(|p| *p == i + 1 || *p == i - n))
                    .map(|i| days[i as usize])
                    .collect();
                days = keep;
            }
            for &d in &days {
                let t = d * DAY + tod;
                if t < start {
                    continue;
                }
                if t >= to || left == 0 {
                    return;
                }
                if let Some((u, is_utc)) = self.until
                    && (if is_utc { utc(t) } else { t }) > u
                {
                    return;
                }
                left -= 1;
                if t >= from && !f(t) {
                    return;
                }
            }
            k += 1;
        }
    }

    fn month_ok(&self, day: i64) -> bool {
        self.by_month.is_empty() || self.by_month.contains(&civil_from_days(day).1)
    }

    /// The filters of a daily rule.
    fn allows(&self, day: i64) -> bool {
        let (y, m, d) = civil_from_days(day);
        self.month_ok(day)
            && (self.by_month_day.is_empty() || self.month_day(y, m, d))
            && (self.by_day.is_empty() || self.by_day.iter().any(|x| x.1 == weekday(day)))
    }

    fn month_day(&self, y: i64, m: u32, d: u32) -> bool {
        let n = month_days(y, m) as i32;
        self.by_month_day.iter().any(|&x| if x > 0 { x } else { n + 1 + x } == d as i32)
    }

    /// The days of month `m` of `y`.
    fn month(&self, y: i64, m: u32, day0: i64, out: &mut Vec<i64>) {
        let n = month_days(y, m);
        let first = days_from_civil(y, m, 1);
        if self.by_day.is_empty() && self.by_month_day.is_empty() {
            let d = civil_from_days(day0).2;
            if d <= n {
                out.push(first + d as i64 - 1);
            }
            return;
        }
        for d in 1..=n {
            let day = first + d as i64 - 1;
            let on = (self.by_month_day.is_empty() || self.month_day(y, m, d))
                && (self.by_day.is_empty() || self.nth(day, d as i32, n as i32));
            if on {
                out.push(day);
            }
        }
    }

    /// Whether the `d`th day of a period of `n` days is one of `by_day`.
    fn nth(&self, day: i64, d: i32, n: i32) -> bool {
        let (up, down) = ((d - 1) / 7 + 1, (n - d) / 7 + 1);
        self.by_day.iter().any(|&(k, wd)| wd == weekday(day) && (k == 0 || k == up || k == -down))
    }

    fn year(&self, y: i64, m0: u32, day0: i64, out: &mut Vec<i64>) {
        if self.by_month.is_empty() && self.by_month_day.is_empty() && !self.by_day.is_empty() {
            let first = days_from_civil(y, 1, 1);
            let n = (days_from_civil(y + 1, 1, 1) - first) as i32;
            out.extend(
                (1..=n)
                    .map(|d| (d, first + d as i64 - 1))
                    .filter_map(|(d, day)| self.nth(day, d, n).then_some(day)),
            );
            return;
        }
        if self.by_month.is_empty() && self.by_month_day.is_empty() {
            return self.month(y, m0, day0, out);
        }
        for m in 1..=12 {
            if self.by_month.is_empty() || self.by_month.contains(&m) {
                self.month(y, m, day0, out);
            }
        }
    }
}
