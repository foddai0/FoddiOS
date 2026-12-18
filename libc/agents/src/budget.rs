//! The budget: how much the system may spend on its own work.
//!
//! The user connects an account they pay for. What they ask for
//! themselves is theirs to decide; what FoddiOS does in the background
//! (diagnoses, optimization, security) is capped per day and per month,
//! in estimated dollars. When a cap is reached the background work stops
//! until the next day or month and Settings says so. A request already
//! under way is not cut off, so the last one can go slightly over.

use crate::usage::{Filter, Ledger};

/// Caps in nano-dollars; 0 means no cap.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Caps {
    pub daily: u64,
    pub monthly: u64,
}

/// One cent, in nano-dollars.
pub const CENT: u64 = 10_000_000;

impl Caps {
    /// 25 cents a day and 3 dollars a month.
    pub const DEFAULT: Caps = Caps { daily: 25 * CENT, monthly: 300 * CENT };
    /// The highest cap Settings offers.
    pub const MAX: u64 = 100_000 * CENT;
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Verdict {
    /// Background work may go on.
    Allowed,
    /// Stopped until tomorrow.
    DailyCap,
    /// Stopped until next month.
    MonthlyCap,
}

/// What the system's own work has cost so far: (today, this month).
pub fn spent(ledger: &Ledger, today: u32, month_start: u32) -> (u64, u64) {
    let day = ledger.total(&Filter::days(today, today).system(true)).cost_nano;
    let month = ledger.total(&Filter::days(month_start, today).system(true)).cost_nano;
    (day, month)
}

/// Whether the system may start another request of its own.
pub fn check(ledger: &Ledger, today: u32, month_start: u32, caps: &Caps) -> Verdict {
    let (day, month) = spent(ledger, today, month_start);
    if caps.monthly > 0 && month >= caps.monthly {
        Verdict::MonthlyCap
    } else if caps.daily > 0 && day >= caps.daily {
        Verdict::DailyCap
    } else {
        Verdict::Allowed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::pricing::Provider;
    use crate::usage::{Feature, Usage};

    const DAY: u32 = 20_805;
    const MONTH: u32 = DAY - 17;

    /// A request that costs one cent on Claude Sonnet 5.5.
    fn cent(l: &mut Ledger, day: u32, feature: Feature) {
        let u = Usage { input: 0, cache_write: 0, cache_read: 0, output: 1000 };
        assert_eq!(l.record(day, feature, Provider::Anthropic, "claude-sonnet-5-5", &u), CENT);
    }

    #[test]
    fn stops_at_the_daily_cap_and_starts_again_the_next_day() {
        let mut l = Box::new(Ledger::new());
        let caps = Caps { daily: 3 * CENT, monthly: 0 };
        for _ in 0..2 {
            cent(&mut l, DAY, Feature::Diagnosis);
            assert_eq!(check(&l, DAY, MONTH, &caps), Verdict::Allowed);
        }
        cent(&mut l, DAY, Feature::Security);
        assert_eq!(check(&l, DAY, MONTH, &caps), Verdict::DailyCap);
        assert_eq!(check(&l, DAY + 1, MONTH, &caps), Verdict::Allowed);
    }

    #[test]
    fn the_users_chats_do_not_count() {
        let mut l = Box::new(Ledger::new());
        for _ in 0..50 {
            cent(&mut l, DAY, Feature::Chat);
        }
        assert_eq!(check(&l, DAY, MONTH, &Caps::DEFAULT), Verdict::Allowed);
        assert_eq!(spent(&l, DAY, MONTH), (0, 0));
    }

    #[test]
    fn the_monthly_cap_counts_from_the_first_of_the_month() {
        let mut l = Box::new(Ledger::new());
        let caps = Caps { daily: 0, monthly: 4 * CENT };
        // Last month's spending is not this month's.
        for _ in 0..10 {
            cent(&mut l, MONTH - 1, Feature::Optimization);
        }
        for d in 0..3 {
            cent(&mut l, MONTH + d, Feature::Optimization);
        }
        assert_eq!(check(&l, DAY, MONTH, &caps), Verdict::Allowed);
        cent(&mut l, DAY, Feature::Repair);
        assert_eq!(check(&l, DAY, MONTH, &caps), Verdict::MonthlyCap);
        assert_eq!(spent(&l, DAY, MONTH), (CENT, 4 * CENT));
        // No caps: never stopped.
        assert_eq!(check(&l, DAY, MONTH, &Caps { daily: 0, monthly: 0 }), Verdict::Allowed);
    }
}
