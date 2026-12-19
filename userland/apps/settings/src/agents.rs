//! AI agents > Usage (ADR-0064): how many tokens each feature used and
//! what that costs by the providers' public price lists, the system's own
//! work kept apart from the user's chats, and the budget that stops the
//! background work when it is reached.
//!
//! The figures come from `claude-d`'s ledger (`foddi_agents::usage`).
//! They are estimates: the provider's invoice is what counts.

use crate::{CONTENT_W, CONTENT_X, Settings, Target};
use core::fmt::Write;
use foddi_agents::budget::CENT;
use foddi_agents::usage::{Feature, Filter, Ledger, Total};
use foddi_agents::{Provider, pricing, write_money, write_tokens};
use foddi_gfx::ui::{self, ButtonKind, State, color};
use foddi_gfx::{Canvas, Rect, icons};
use foddi_locale::{Text, tr};
use libfoddi::claude::Budget;
use libfoddi::println;

/// The caps Settings offers, in cents; 0 is "no limit".
const DAILY: [u64; 8] = [0, 5, 10, 25, 50, 100, 200, 500];
const MONTHLY: [u64; 8] = [0, 100, 200, 300, 500, 1000, 2000, 5000];

const SUMMARY: Rect = Rect::new(CONTENT_X, 80, CONTENT_W, 96);
const BUDGET: Rect = Rect::new(CONTENT_X, 188, CONTENT_W, 100);
const TABLE: Rect = Rect::new(CONTENT_X, 300, CONTENT_W, 40 + ROW_H * 7 + 8);
const PROVIDERS_Y: i32 = TABLE.y + TABLE.h + 12;
const ROW_H: i32 = 24;
/// Right edges of the table's number columns.
const COL_REQUESTS: i32 = CONTENT_X + CONTENT_W - 250;
const COL_TOKENS: i32 = CONTENT_X + CONTENT_W - 130;
const COL_COST: i32 = CONTENT_X + CONTENT_W - 20;

/// The features in the order shown, with their names.
const FEATURES: [(Feature, &str); 6] = [
    (Feature::Diagnosis, "settings.usage.diagnosis"),
    (Feature::Optimization, "settings.usage.optimization"),
    (Feature::Security, "settings.usage.security"),
    (Feature::Repair, "settings.usage.repair"),
    (Feature::Other, "settings.usage.other"),
    (Feature::Chat, "settings.usage.chat"),
];

const PROVIDERS: [(Provider, &str); 5] = [
    (Provider::Anthropic, "settings.usage.provider.anthropic"),
    (Provider::OpenAi, "settings.usage.provider.openai"),
    (Provider::Moonshot, "settings.usage.provider.moonshot"),
    (Provider::Local, "settings.usage.provider.local"),
    (Provider::Custom, "settings.usage.provider.custom"),
];

static mut LEDGER: Ledger = Ledger::new();

fn ledger() -> &'static mut Ledger {
    // SAFETY: Settings has one thread; each caller uses the reference for
    // one call.
    unsafe { &mut *core::ptr::addr_of_mut!(LEDGER) }
}

pub struct Page {
    /// `None` until claude-d answered.
    pub budget: Option<Budget>,
}

impl Page {
    pub const fn new() -> Page {
        Page { budget: None }
    }
}

/// The − and + buttons of the daily (0) and monthly (1) cap.
pub fn step_rect(cap: usize, plus: bool) -> Rect {
    let x = BUDGET.x + 20 + cap as i32 * (CONTENT_W - 40) / 2;
    Rect::new(x + if plus { 150 } else { 0 }, BUDGET.y + 56, 34, 32)
}

/// The next choice below or above `cents`.
fn step(choices: &[u64; 8], cents: u64, plus: bool) -> u64 {
    if plus {
        // After the last choice comes "no limit" again only by going down.
        choices.iter().copied().find(|&c| c > cents).unwrap_or(cents)
    } else if cents == 0 {
        0
    } else {
        choices.iter().copied().rev().find(|&c| c < cents).unwrap_or(0)
    }
}

fn money(nano: u64) -> Text<16> {
    let mut t = Text::<16>::new();
    let _ = write_money(&mut t, nano);
    t
}

fn tokens(n: u64) -> Text<16> {
    let mut t = Text::<16>::new();
    let _ = write_tokens(&mut t, n);
    t
}

impl Settings<'_> {
    /// Reads the ledger and the budget from claude-d.
    pub fn load_usage(&mut self) {
        if self.claude.is_none() {
            self.claude = libfoddi::claude::Claude::connect(1, crate::CLAUDE_BUF).ok();
        }
        self.usage.budget = None;
        let Some(cl) = self.claude.as_mut() else { return };
        match cl.usage() {
            Ok((text, budget)) => {
                ledger().load(text, budget.today);
                self.usage.budget = Some(budget);
                let month = Filter::days(budget.month_start, budget.today);
                let system = ledger().total(&month.system(true));
                let chats = ledger().total(&month.system(false));
                println!(
                    "settings: usage this month: system {} request(s) {} token(s) {}, chats {} request(s) {} token(s) {}, budget {}",
                    system.requests,
                    system.usage.total(),
                    money(system.cost_nano).as_str(),
                    chats.requests,
                    chats.usage.total(),
                    money(chats.cost_nano).as_str(),
                    match budget.stopped {
                        0 => "open",
                        1 => "stopped for today",
                        _ => "stopped for this month",
                    }
                );
            }
            Err(e) => println!("settings: the usage is not available (error {e})"),
        }
    }

    pub fn usage_target(&self, x: i32, y: i32) -> Option<Target> {
        self.usage.budget?;
        (0..4).find(|&i| step_rect(i / 2, i % 2 == 1).contains(x, y)).map(Target::BudgetStep)
    }

    /// A press on − or + of a cap: sends the new caps to claude-d.
    pub fn step_budget(&mut self, i: usize) {
        let Some(b) = self.usage.budget else { return };
        let (mut daily, mut monthly) = (b.daily / CENT, b.monthly / CENT);
        if i / 2 == 0 {
            daily = step(&DAILY, daily, i % 2 == 1);
        } else {
            monthly = step(&MONTHLY, monthly, i % 2 == 1);
        }
        let Some(cl) = self.claude.as_mut() else { return };
        match cl.set_budget(daily * CENT, monthly * CENT) {
            Ok(()) => println!("settings: AI budget {daily} cent(s) a day, {monthly} a month"),
            Err(e) => println!("settings: the AI budget was not saved (error {e})"),
        }
        self.load_usage();
    }

    fn right(&self, c: &mut Canvas, right: i32, y: i32, text: &str, col: foddi_gfx::Color) {
        let f = &self.f.regular14;
        f.draw(c, right - f.width(text), y, text, col);
    }

    fn usage_row(&self, c: &mut Canvas, y: i32, name: &str, t: &Total, strong: bool) {
        let f = self.f;
        let col = if t.requests == 0 { color::muted() } else { color::foreground() };
        let font = if strong { &f.medium14 } else { &f.regular14 };
        font.draw(c, TABLE.x + 20, y, name, col);
        let mut n = Text::<12>::new();
        let _ = write!(n, "{}", t.requests);
        self.right(c, COL_REQUESTS, y, n.as_str(), col);
        self.right(c, COL_TOKENS, y, tokens(t.usage.total()).as_str(), col);
        let mut cost = money(t.cost_nano);
        if t.unpriced > 0 {
            // A model without a known price was counted at a high one.
            let _ = cost.write_str("*");
        }
        self.right(c, COL_COST, y, cost.as_str(), col);
    }

    pub fn draw_usage(&self, c: &mut Canvas) {
        let f = self.f;
        let l = self.lang;
        self.crumb_title(c, tr(l, "settings.usage"));
        let Some(b) = self.usage.budget else {
            Self::card(c, SUMMARY, State::Normal);
            let text = tr(l, "settings.usage.unavailable");
            f.regular14.draw(c, SUMMARY.x + 20, SUMMARY.y + 52, text, color::muted());
            return;
        };
        let lg = ledger();
        let today = Filter::days(b.today, b.today);
        let month = Filter::days(b.month_start, b.today);

        // The system's work and the user's chats, side by side.
        Self::card(c, SUMMARY, State::Normal);
        let half = (CONTENT_W - 40) / 2;
        for (i, (title, system)) in
            [("settings.usage.system", true), ("settings.usage.yours", false)].iter().enumerate()
        {
            let x = SUMMARY.x + 20 + i as i32 * half;
            let glyph = if *system { icons::CPU } else { icons::MESSAGE_CIRCLE };
            self.icon(c, x, SUMMARY.y + 16, glyph, true);
            f.medium14.draw(c, x + 44, SUMMARY.y + 30, tr(l, title), color::foreground());
            let day = lg.total(&today.system(*system));
            let all = lg.total(&month.system(*system));
            let mut line = Text::<96>::new();
            let _ = write!(
                line,
                "{} {}   {} {}",
                tr(l, "settings.usage.today"),
                money(day.cost_nano).as_str(),
                tr(l, "settings.usage.month"),
                money(all.cost_nano).as_str()
            );
            f.regular14.draw(c, x + 44, SUMMARY.y + 52, line.as_str(), color::foreground());
            let mut line = Text::<96>::new();
            let _ = write!(
                line,
                "{} {}",
                tokens(all.usage.total()).as_str(),
                tr(l, "settings.usage.tokens_month")
            );
            f.regular14.draw(c, x + 44, SUMMARY.y + 74, line.as_str(), color::muted());
        }

        // The budget of the system's own work.
        Self::card(c, BUDGET, State::Normal);
        f.medium14.draw(
            c,
            BUDGET.x + 20,
            BUDGET.y + 28,
            tr(l, "settings.usage.budget"),
            color::foreground(),
        );
        let (status, col) = match b.stopped {
            0 => ("settings.usage.budget.open", color::muted()),
            1 => ("settings.usage.budget.day", color::danger()),
            _ => ("settings.usage.budget.month", color::danger()),
        };
        self.right(c, BUDGET.right() - 20, BUDGET.y + 28, tr(l, status), col);
        for (cap, (label, value)) in
            [("settings.usage.budget.daily", b.daily), ("settings.usage.budget.monthly", b.monthly)]
                .iter()
                .enumerate()
        {
            let minus = step_rect(cap, false);
            let plus = step_rect(cap, true);
            f.regular14.draw(c, minus.x, BUDGET.y + 50, tr(l, label), color::muted());
            let font = &f.medium14;
            ui::button(
                c,
                font,
                minus,
                "-",
                ButtonKind::Secondary,
                self.state(Target::BudgetStep(cap * 2)),
            );
            ui::button(
                c,
                font,
                plus,
                "+",
                ButtonKind::Secondary,
                self.state(Target::BudgetStep(cap * 2 + 1)),
            );
            let text = if *value == 0 {
                let mut t = Text::<16>::new();
                let _ = t.write_str(tr(l, "settings.usage.budget.none"));
                t
            } else {
                money(*value)
            };
            let w = f.medium14.width(text.as_str());
            let mid = (minus.right() + plus.x) / 2;
            f.medium14.draw_centered_v(
                c,
                mid - w / 2,
                minus.y,
                minus.h,
                text.as_str(),
                color::foreground(),
            );
        }

        // This month, feature by feature.
        Self::card(c, TABLE, State::Normal);
        let y = TABLE.y + 28;
        f.medium14.draw(
            c,
            TABLE.x + 20,
            y,
            tr(l, "settings.usage.by_feature"),
            color::foreground(),
        );
        self.right(c, COL_REQUESTS, y, tr(l, "settings.usage.requests"), color::muted());
        self.right(c, COL_TOKENS, y, tr(l, "settings.usage.tokens"), color::muted());
        self.right(c, COL_COST, y, tr(l, "settings.usage.cost"), color::muted());
        let mut unpriced = false;
        for (i, (feature, name)) in FEATURES.iter().enumerate() {
            let t = lg.total(&month.feature(*feature));
            unpriced |= t.unpriced > 0;
            self.usage_row(c, y + 30 + i as i32 * ROW_H, tr(l, name), &t, false);
        }
        let all = lg.total(&month);
        let line = y + 30 + FEATURES.len() as i32 * ROW_H;
        c.fill_rect(Rect::new(TABLE.x + 20, line - 18, TABLE.w - 40, 1), color::separator());
        self.usage_row(c, line, tr(l, "settings.usage.total"), &all, true);

        // By provider: only the ones that were used.
        let mut y = PROVIDERS_Y + 14;
        for (provider, name) in PROVIDERS {
            let t = lg.total(&month.provider(provider));
            if t.requests > 0 {
                self.usage_row(c, y, tr(l, name), &t, false);
                y += ROW_H - 4;
            }
        }
        let mut note = Text::<640>::new();
        let _ = write!(note, "{} {}.", tr(l, "settings.usage.note"), pricing::AS_OF);
        if unpriced {
            let _ = write!(note, " {}", tr(l, "settings.usage.unpriced"));
        }
        f.regular14.draw_wrapped(
            c,
            CONTENT_X + 4,
            y + 8,
            CONTENT_W - 8,
            18,
            note.as_str(),
            color::muted(),
        );
    }
}
