//! The usage ledger: tokens, requests and estimated cost per day, feature,
//! provider and model.
//!
//! The ledger is what Settings > AI agents > Usage shows, and what the
//! budget (`crate::budget`) counts. It keeps [`KEEP_DAYS`] days, enough
//! for this month and the last one. On disk it is a text file, one row
//! per line:
//!
//! ```text
//! day feature provider model requests input cache_write cache_read output cost_nano unpriced
//! 20805 diagnosis anthropic claude-haiku-5-5 3 2140 0 0 512 470000 0
//! ```

use core::fmt::Write;

use crate::pricing::{self, Provider};
use crate::{Name, number};

/// Days kept in the ledger.
pub const KEEP_DAYS: u32 = 62;
/// Rows the ledger holds.
pub const ROWS: usize = 384;

/// The tokens of one request, as every provider counts them in the end:
/// `input` is what was not read from or written to the prompt cache.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Usage {
    pub input: u64,
    pub cache_write: u64,
    pub cache_read: u64,
    pub output: u64,
}

impl Usage {
    /// All the tokens of the prompt.
    pub fn prompt(&self) -> u64 {
        self.input + self.cache_write + self.cache_read
    }

    pub fn total(&self) -> u64 {
        self.prompt() + self.output
    }

    pub fn add(&mut self, o: &Usage) {
        self.input += o.input;
        self.cache_write += o.cache_write;
        self.cache_read += o.cache_read;
        self.output += o.output;
    }
}

/// What the tokens were spent on. Everything but [`Feature::Chat`] is
/// work the system does on its own, which the budget limits.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Feature {
    /// The user's own questions and the actions they asked for.
    Chat = 0,
    /// Explaining incidents (ADR-0034).
    Diagnosis = 1,
    /// The daily storage optimization (ADR-0031).
    Optimization = 2,
    /// Security scans and their explanation.
    Security = 3,
    /// Self-healing: working out a repair.
    Repair = 4,
    /// Other work of the system.
    Other = 5,
}

impl Feature {
    pub const ALL: [Feature; 6] = [
        Feature::Chat,
        Feature::Diagnosis,
        Feature::Optimization,
        Feature::Security,
        Feature::Repair,
        Feature::Other,
    ];

    pub const fn word(self) -> &'static str {
        match self {
            Feature::Chat => "chat",
            Feature::Diagnosis => "diagnosis",
            Feature::Optimization => "optimization",
            Feature::Security => "security",
            Feature::Repair => "repair",
            Feature::Other => "other",
        }
    }

    pub fn from_word(w: &str) -> Option<Feature> {
        Feature::ALL.into_iter().find(|f| f.word() == w)
    }

    /// Whether the system does this on its own (and the budget limits it).
    pub const fn is_system(self) -> bool {
        !matches!(self, Feature::Chat)
    }
}

/// A model id, as the provider spells it.
pub type Model = Name<40>;

#[derive(Clone, Copy, Debug)]
pub struct Row {
    /// Days since 1970-01-01, local time.
    pub day: u32,
    pub feature: Feature,
    pub provider: Provider,
    pub model: Model,
    pub requests: u32,
    pub usage: Usage,
    /// Estimated cost in nano-dollars.
    pub cost_nano: u64,
    /// Requests whose model had no known price (counted at
    /// `pricing::UNKNOWN`).
    pub unpriced: u32,
}

/// Sums over a part of the ledger.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Total {
    pub requests: u32,
    pub usage: Usage,
    pub cost_nano: u64,
    pub unpriced: u32,
}

/// Which rows to sum. `None` takes every value.
#[derive(Clone, Copy, Debug)]
pub struct Filter {
    pub from_day: u32,
    pub to_day: u32,
    pub feature: Option<Feature>,
    pub provider: Option<Provider>,
    /// `Some(true)`: only the system's own work; `Some(false)`: only the
    /// user's chats.
    pub system: Option<bool>,
}

impl Filter {
    pub const fn days(from_day: u32, to_day: u32) -> Filter {
        Filter { from_day, to_day, feature: None, provider: None, system: None }
    }

    pub const fn feature(mut self, f: Feature) -> Filter {
        self.feature = Some(f);
        self
    }

    pub const fn provider(mut self, p: Provider) -> Filter {
        self.provider = Some(p);
        self
    }

    pub const fn system(mut self, system: bool) -> Filter {
        self.system = Some(system);
        self
    }

    fn takes(&self, r: &Row) -> bool {
        r.day >= self.from_day
            && r.day <= self.to_day
            && self.feature.is_none_or(|f| f == r.feature)
            && self.provider.is_none_or(|p| p == r.provider)
            && self.system.is_none_or(|s| s == r.feature.is_system())
    }
}

pub struct Ledger {
    rows: [Option<Row>; ROWS],
}

impl Default for Ledger {
    fn default() -> Self {
        Self::new()
    }
}

impl Ledger {
    pub const fn new() -> Ledger {
        Ledger { rows: [None; ROWS] }
    }

    pub fn rows(&self) -> impl Iterator<Item = &Row> {
        self.rows.iter().flatten()
    }

    /// Records one request made on `day` and returns its estimated cost in
    /// nano-dollars. A model id that cannot be kept is recorded as "?".
    pub fn record(
        &mut self,
        day: u32,
        feature: Feature,
        provider: Provider,
        model: &str,
        usage: &Usage,
    ) -> u64 {
        let (cost, known) = pricing::cost(provider, model, usage);
        self.add(day, feature, provider, model, usage, cost, known);
        cost
    }

    /// Records one request whose cost the caller worked out (a price the
    /// user gave, a batch at its lower price).
    #[allow(clippy::too_many_arguments)]
    pub fn add(
        &mut self,
        day: u32,
        feature: Feature,
        provider: Provider,
        model: &str,
        usage: &Usage,
        cost: u64,
        known: bool,
    ) {
        let model = Model::new(model).unwrap_or(Model::new("?").unwrap_or(Model::empty()));
        let add = Row {
            day,
            feature,
            provider,
            model,
            requests: 1,
            usage: *usage,
            cost_nano: cost,
            unpriced: u32::from(!known),
        };
        self.merge(add, day);
    }

    /// Adds a row to the one with the same key, or keeps it as a new one.
    /// When the ledger is full, the oldest day makes room.
    fn merge(&mut self, add: Row, today: u32) {
        self.prune(today);
        let same = |r: &Row| {
            r.day == add.day
                && r.feature == add.feature
                && r.provider == add.provider
                && r.model == add.model
        };
        if let Some(r) = self.rows.iter_mut().flatten().find(|r| same(r)) {
            r.requests = r.requests.saturating_add(add.requests);
            r.usage.add(&add.usage);
            r.cost_nano = r.cost_nano.saturating_add(add.cost_nano);
            r.unpriced = r.unpriced.saturating_add(add.unpriced);
            return;
        }
        if self.rows.iter().all(|r| r.is_some()) {
            let oldest = self.rows().map(|r| r.day).min().unwrap_or(0);
            if oldest >= add.day {
                return;
            }
            for r in self.rows.iter_mut() {
                if r.is_some_and(|r| r.day == oldest) {
                    *r = None;
                }
            }
        }
        if let Some(slot) = self.rows.iter_mut().find(|r| r.is_none()) {
            *slot = Some(add);
        }
    }

    /// Forgets the days older than [`KEEP_DAYS`], and days after `today`
    /// (left by a clock that was wrong: they would count against every
    /// later budget).
    pub fn prune(&mut self, today: u32) {
        for r in self.rows.iter_mut() {
            if r.is_some_and(|r| r.day + KEEP_DAYS <= today || r.day > today) {
                *r = None;
            }
        }
    }

    pub fn total(&self, f: &Filter) -> Total {
        let mut t = Total::default();
        for r in self.rows().filter(|r| f.takes(r)) {
            t.requests = t.requests.saturating_add(r.requests);
            t.usage.add(&r.usage);
            t.cost_nano = t.cost_nano.saturating_add(r.cost_nano);
            t.unpriced = t.unpriced.saturating_add(r.unpriced);
        }
        t
    }

    /// Writes the ledger as text, oldest day first. Returns the length, or
    /// `None` when `out` is too small.
    pub fn write(&self, out: &mut [u8]) -> Option<usize> {
        let mut w = crate::Out::new(out);
        let mut day = self.rows().map(|r| r.day).min();
        while let Some(d) = day {
            for r in self.rows().filter(|r| r.day == d) {
                let u = &r.usage;
                let _ = writeln!(
                    w,
                    "{} {} {} {} {} {} {} {} {} {} {}",
                    r.day,
                    r.feature.word(),
                    r.provider.word(),
                    r.model.as_str(),
                    r.requests,
                    u.input,
                    u.cache_write,
                    u.cache_read,
                    u.output,
                    r.cost_nano,
                    r.unpriced
                );
            }
            day = self.rows().map(|r| r.day).filter(|&x| x > d).min();
        }
        (!w.overflow).then_some(w.len)
    }

    /// Replaces the ledger with the text form in `text`; lines that do
    /// not parse are skipped (a file cut short by a power loss must not
    /// lose the rest). In place: a ledger is too large for a program's
    /// stack.
    pub fn load(&mut self, text: &str, today: u32) {
        for r in self.rows.iter_mut() {
            *r = None;
        }
        for line in text.lines() {
            if let Some(r) = parse_row(line) {
                self.merge(r, today);
            }
        }
    }
}

fn parse_row(line: &str) -> Option<Row> {
    let mut it = line.split_ascii_whitespace();
    let mut n = || number(it.next()?);
    let day = u32::try_from(n()?).ok()?;
    let mut word = || it.next();
    let feature = Feature::from_word(word()?)?;
    let provider = Provider::from_word(word()?)?;
    let model = Model::new(word()?)?;
    let mut n = || number(it.next()?);
    let requests = u32::try_from(n()?).ok()?;
    let usage = Usage { input: n()?, cache_write: n()?, cache_read: n()?, output: n()? };
    let cost_nano = n()?;
    let unpriced = u32::try_from(n()?).ok()?;
    Some(Row { day, feature, provider, model, requests, usage, cost_nano, unpriced })
}

#[cfg(test)]
mod tests {
    use super::*;

    const DAY: u32 = 20_805;

    fn u(input: u64, output: u64) -> Usage {
        Usage { input, cache_write: 0, cache_read: 0, output }
    }

    fn sample() -> Box<Ledger> {
        let mut l = Box::new(Ledger::new());
        let a = Provider::Anthropic;
        l.record(DAY - 40, Feature::Chat, a, "claude-opus-5-5", &u(1000, 1000));
        l.record(DAY - 1, Feature::Diagnosis, a, "claude-haiku-5-5", &u(2000, 500));
        l.record(DAY, Feature::Diagnosis, a, "claude-haiku-5-5", &u(2000, 500));
        l.record(DAY, Feature::Diagnosis, a, "claude-haiku-5-5", &u(1000, 100));
        l.record(DAY, Feature::Optimization, a, "claude-sonnet-5-5", &u(10_000, 2000));
        l.record(DAY, Feature::Chat, a, "claude-opus-5-5", &u(50_000, 15_000));
        l.record(DAY, Feature::Security, Provider::Moonshot, "kimi-k3", &u(1000, 100));
        l
    }

    #[test]
    fn sums_by_feature_provider_and_owner() {
        let l = sample();
        let today = Filter::days(DAY, DAY);
        let d = l.total(&today.feature(Feature::Diagnosis));
        assert_eq!(d.requests, 2);
        assert_eq!(d.usage, u(3000, 600));
        assert_eq!(d.cost_nano, 300_000 + 300_000);
        // The user's chat is kept apart from the system's work.
        assert_eq!(l.total(&today.system(false)).cost_nano, 500_000_000);
        let system = l.total(&today.system(true));
        assert_eq!(system.requests, 4);
        assert_eq!(system.unpriced, 1);
        assert_eq!(system.cost_nano, 600_000 + 40_000_000 + 15_000_000);
        assert_eq!(l.total(&today.provider(Provider::Moonshot)).requests, 1);
        assert_eq!(l.total(&Filter::days(DAY - 30, DAY).feature(Feature::Diagnosis)).requests, 3);
        assert_eq!(l.total(&Filter::days(0, DAY)).requests, 7);
    }

    #[test]
    fn text_round_trip() {
        let l = sample();
        let mut buf = vec![0u8; 4096];
        let n = l.write(&mut buf).unwrap();
        let text = core::str::from_utf8(&buf[..n]).unwrap();
        assert!(
            text.starts_with("20765 chat anthropic claude-opus-5-5 1 1000 0 0 1000 24000000 0\n")
        );
        assert!(
            text.contains("20805 diagnosis anthropic claude-haiku-5-5 2 3000 0 0 600 600000 0\n")
        );
        let mut back = Box::new(Ledger::new());
        back.load(text, DAY);
        let all = Filter::days(0, u32::MAX);
        assert_eq!(back.total(&all), l.total(&all));
        assert_eq!(back.rows().count(), l.rows().count());
        // A damaged line loses only itself.
        let damaged = text.replacen("20804 diagnosis", "20804 diagn\u{0}osis", 1);
        back.load(&damaged, DAY);
        assert_eq!(back.rows().count(), l.rows().count() - 1);
        assert!(l.write(&mut buf[..40]).is_none());
    }

    #[test]
    fn old_and_future_days_are_forgotten() {
        let mut l = sample();
        l.prune(DAY + 30);
        assert_eq!(l.total(&Filter::days(0, u32::MAX)).requests, 6);
        // Rows dated after today (the clock was wrong) do not survive.
        l.prune(DAY - 1);
        assert_eq!(l.total(&Filter::days(0, u32::MAX)).requests, 1);
    }

    #[test]
    fn a_full_ledger_drops_its_oldest_day() {
        let mut l = Box::new(Ledger::new());
        let mut name = String::new();
        for i in 0..ROWS + 10 {
            use core::fmt::Write;
            name.clear();
            write!(name, "model-{i}").unwrap();
            let day = DAY - 1 + (i >= 200) as u32;
            l.record(day, Feature::Other, Provider::Custom, &name, &u(1, 1));
        }
        // The 200 rows of the older day went when the ledger filled up.
        assert_eq!(l.total(&Filter::days(DAY - 1, DAY - 1)).requests, 0);
        assert_eq!(l.total(&Filter::days(DAY, DAY)).requests as usize, ROWS + 10 - 200);
    }
}
