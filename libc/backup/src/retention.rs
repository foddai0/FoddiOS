//! Which snapshots to keep: the last N, and the newest of each of the last
//! N days, weeks (from Monday), months and years, counted in UTC.

use alloc::vec;
use alloc::vec::Vec;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Policy {
    pub last: u32,
    pub daily: u32,
    pub weekly: u32,
    pub monthly: u32,
    pub yearly: u32,
}

impl Policy {
    /// The default of a new plan: 7 last, 14 days, 8 weeks, 12 months, 3 years.
    pub const DEFAULT: Policy = Policy { last: 7, daily: 14, weekly: 8, monthly: 12, yearly: 3 };

    /// A policy that keeps nothing is taken as "keep everything".
    pub fn keeps_all(&self) -> bool {
        *self == Policy::default()
    }
}

/// Year and month of a day counted from 1970-01-01 (proleptic Gregorian).
pub fn year_month(days: i64) -> (i64, u32) {
    // Shift to a calendar that starts on 1 March of year 0, so the leap
    // day is the last day of a year; eras are 400 years (146,097 days).
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = yoe + era * 400 + if month <= 2 { 1 } else { 0 };
    (year, month)
}

/// For snapshot times (seconds since 1970, in any order), whether each is
/// kept. The newest snapshot is always kept.
pub fn select(times: &[u64], policy: &Policy) -> Vec<bool> {
    let mut keep = vec![false; times.len()];
    if policy.keeps_all() {
        keep.iter_mut().for_each(|k| *k = true);
        return keep;
    }
    let mut order: Vec<usize> = (0..times.len()).collect();
    order.sort_by(|&a, &b| times[b].cmp(&times[a]).then(b.cmp(&a)));
    if let Some(&newest) = order.first() {
        keep[newest] = true;
    }
    for &i in order.iter().take(policy.last as usize) {
        keep[i] = true;
    }
    let day = |t: u64| (t / 86_400) as i64;
    // 1970-01-01 was a Thursday: day + 3 counts from a Monday.
    let buckets: [(u32, &dyn Fn(u64) -> i64); 4] = [
        (policy.daily, &|t| day(t)),
        (policy.weekly, &|t| (day(t) + 3).div_euclid(7)),
        (policy.monthly, &|t| {
            let (y, m) = year_month(day(t));
            y * 12 + m as i64
        }),
        (policy.yearly, &|t| year_month(day(t)).0),
    ];
    for (limit, key) in buckets {
        let mut last = None;
        let mut count = 0;
        for &i in &order {
            if count >= limit {
                break;
            }
            let k = key(times[i]);
            if last != Some(k) {
                last = Some(k);
                keep[i] = true;
                count += 1;
            }
        }
    }
    keep
}
