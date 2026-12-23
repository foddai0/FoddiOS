//! The price list: what the providers publish for their models, and the
//! cost of a request by it.
//!
//! Every figure shown to the user from here is an **estimate**: the
//! provider's invoice is what counts (discounts, taxes, price changes and
//! tools billed per use, such as web searches, are not in it).
//!
//! Sources, read on [`AS_OF`]:
//! - Anthropic: <https://platform.claude.com/docs/en/about-claude/pricing>
//! - OpenAI: <https://developers.openai.com/api/docs/pricing>
//!
//! To update: read the pages again, change the rows and [`AS_OF`], and run
//! the tests. Models that are not listed (other providers, new models) are
//! counted at [`UNKNOWN`], a deliberately high price, so the budget still
//! stops them, and are shown as "price not known".

use crate::usage::Usage;

/// The day the price list was last checked against the sources.
pub const AS_OF: &str = "2026-12-21";

/// Who serves a model.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
#[repr(u8)]
pub enum Provider {
    Anthropic = 0,
    OpenAi = 1,
    Moonshot = 2,
    /// A model that runs on this computer (llmd, ADR-0055): no price.
    Local = 3,
    /// Any other service with an OpenAI-compatible API.
    Custom = 4,
}

impl Provider {
    pub const ALL: [Provider; 5] = [
        Provider::Anthropic,
        Provider::OpenAi,
        Provider::Moonshot,
        Provider::Local,
        Provider::Custom,
    ];

    pub const fn from_u8(v: u8) -> Option<Provider> {
        match v {
            0 => Some(Provider::Anthropic),
            1 => Some(Provider::OpenAi),
            2 => Some(Provider::Moonshot),
            3 => Some(Provider::Local),
            4 => Some(Provider::Custom),
            _ => None,
        }
    }

    /// The word used in files.
    pub const fn word(self) -> &'static str {
        match self {
            Provider::Anthropic => "anthropic",
            Provider::OpenAi => "openai",
            Provider::Moonshot => "moonshot",
            Provider::Local => "local",
            Provider::Custom => "custom",
        }
    }

    pub fn from_word(w: &str) -> Option<Provider> {
        Provider::ALL.into_iter().find(|p| p.word() == w)
    }
}

/// Prices in millionths of a dollar per million tokens ($4 is 4_000_000).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Rates {
    /// Input that was not read from the provider's prompt cache.
    pub input: u32,
    /// Input written to the prompt cache.
    pub cache_write: u32,
    /// Input read from the prompt cache.
    pub cache_read: u32,
    pub output: u32,
}

/// One model of the price list.
#[derive(Clone, Copy, Debug)]
pub struct Price {
    pub provider: Provider,
    pub model: &'static str,
    pub rates: Rates,
    /// Prompts longer than this many tokens pay `long` instead (0: one
    /// price for every length).
    pub long_over: u32,
    pub long: Rates,
}

const fn usd(input: u32, cache_write: u32, cache_read: u32, output: u32) -> Rates {
    Rates { input, cache_write, cache_read, output }
}

const fn flat(provider: Provider, model: &'static str, rates: Rates) -> Price {
    Price { provider, model, rates, long_over: 0, long: rates }
}

/// OpenAI bills cached input at a lower price and has no price for
/// writing to the cache.
const fn openai(model: &'static str, input: u32, cached: u32, output: u32) -> Price {
    flat(Provider::OpenAi, model, usd(input, input, cached, output))
}

/// The price list. Cache writes are the 5-minute price, the only kind
/// FoddiOS uses.
pub const PRICES: &[Price] = &[
    flat(Provider::Anthropic, "claude-fable-5-2", usd(8_000_000, 10_000_000, 200_000, 40_000_000)),
    flat(Provider::Anthropic, "claude-fable-5-1", usd(10_000_000, 12_500_000, 250_000, 50_000_000)),
    flat(Provider::Anthropic, "claude-opus-5-6", usd(4_000_000, 5_000_000, 200_000, 20_000_000)),
    flat(Provider::Anthropic, "claude-opus-5-5", usd(4_000_000, 5_000_000, 200_000, 20_000_000)),
    flat(Provider::Anthropic, "claude-opus-5", usd(5_000_000, 6_250_000, 500_000, 25_000_000)),
    flat(Provider::Anthropic, "claude-opus-4-8", usd(5_000_000, 6_250_000, 500_000, 25_000_000)),
    flat(Provider::Anthropic, "claude-sonnet-5-6", usd(2_000_000, 2_500_000, 100_000, 10_000_000)),
    flat(Provider::Anthropic, "claude-sonnet-5-5", usd(2_000_000, 2_500_000, 100_000, 10_000_000)),
    flat(Provider::Anthropic, "claude-sonnet-5", usd(2_000_000, 2_500_000, 200_000, 10_000_000)),
    flat(Provider::Anthropic, "claude-sonnet-4-6", usd(3_000_000, 3_750_000, 300_000, 15_000_000)),
    Price {
        provider: Provider::Anthropic,
        model: "claude-haiku-5-5",
        rates: usd(100_000, 125_000, 10_000, 500_000),
        long_over: 100_000,
        long: usd(500_000, 625_000, 50_000, 2_500_000),
    },
    flat(Provider::Anthropic, "claude-haiku-4-5", usd(1_000_000, 1_250_000, 100_000, 5_000_000)),
    openai("gpt-6.3-astra", 8_000_000, 400_000, 40_000_000),
    openai("gpt-6.2-sol", 2_000_000, 100_000, 10_000_000),
    openai("gpt-6.1-terra", 1_000_000, 50_000, 5_000_000),
    openai("gpt-6-luna", 100_000, 10_000, 500_000),
];

/// What a model that is not in the list is counted at: as much as the
/// dearest listed model, so that the budget errs on the careful side.
pub const UNKNOWN: Rates = usd(10_000_000, 12_500_000, 10_000_000, 50_000_000);

/// A model that runs on this computer costs nothing per token.
pub const FREE: Rates = usd(0, 0, 0, 0);

impl Rates {
    /// The user's own price for a service: what a million tokens of input
    /// and of output cost, in millionths of a dollar. Cached input counts
    /// as plain input.
    pub const fn own(input: u32, output: u32) -> Rates {
        usd(input, input, input, output)
    }
}

/// The list entry of a model: the exact id, or the id followed by a
/// version suffix (`claude-haiku-4-5-20251001`); the longest match wins.
pub fn find(provider: Provider, model: &str) -> Option<&'static Price> {
    PRICES
        .iter()
        .filter(|p| p.provider == provider)
        .filter(|p| {
            model == p.model
                || model.strip_prefix(p.model).is_some_and(|rest| rest.starts_with('-'))
        })
        .max_by_key(|p| p.model.len())
}

/// The estimated cost of a request in nano-dollars (billionths of a
/// dollar), and whether the model's price is known.
pub fn cost(provider: Provider, model: &str, u: &Usage) -> (u64, bool) {
    let (rates, known) = if provider == Provider::Local {
        (FREE, true)
    } else {
        match find(provider, model) {
            Some(p) if p.long_over > 0 && u.prompt() > u64::from(p.long_over) => (p.long, true),
            Some(p) => (p.rates, true),
            None => (UNKNOWN, false),
        }
    };
    (cost_at(&rates, u), known)
}

/// The estimated cost of a request at the given prices, in nano-dollars.
pub fn cost_at(rates: &Rates, u: &Usage) -> u64 {
    // Millionths of a dollar per million tokens, times tokens, is
    // 10^-12 dollars: a thousand of those make a nano-dollar.
    let pico = u.input.saturating_mul(u64::from(rates.input))
        + u.cache_write.saturating_mul(u64::from(rates.cache_write))
        + u.cache_read.saturating_mul(u64::from(rates.cache_read))
        + u.output.saturating_mul(u64::from(rates.output));
    pico.div_ceil(1000)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(input: u64, cache_write: u64, cache_read: u64, output: u64) -> Usage {
        Usage { input, cache_write, cache_read, output }
    }

    #[test]
    fn the_examples_of_the_price_page() {
        // "50,000 input tokens and 15,000 output tokens" on Claude Opus 5.5
        // cost $0.20 + $0.30.
        let (c, known) = cost(Provider::Anthropic, "claude-opus-5-5", &u(50_000, 0, 0, 15_000));
        assert!(known);
        assert_eq!(c, 500_000_000);
        // With 40,000 of them read from the cache: $0.04 + $0.008 + $0.30.
        let (c, _) = cost(Provider::Anthropic, "claude-opus-5-5", &u(10_000, 0, 40_000, 15_000));
        assert_eq!(c, 348_000_000);
    }

    #[test]
    fn long_prompts_and_suffixes() {
        let short = cost(Provider::Anthropic, "claude-haiku-5-5", &u(100_000, 0, 0, 1000)).0;
        assert_eq!(short, 10_000_000 + 500_000);
        // The whole prompt counts for the threshold, cached or not.
        let long = cost(Provider::Anthropic, "claude-haiku-5-5", &u(1, 0, 100_000, 1000)).0;
        assert_eq!(long, 500 + 5_000_000 + 2_500_000);
        assert_eq!(find(Provider::Anthropic, "claude-opus-5-5").unwrap().model, "claude-opus-5-5");
        assert_eq!(find(Provider::Anthropic, "claude-opus-5").unwrap().model, "claude-opus-5");
        assert_eq!(
            find(Provider::Anthropic, "claude-haiku-4-5-20251001").unwrap().model,
            "claude-haiku-4-5"
        );
        assert!(find(Provider::Anthropic, "claude-opus-55").is_none());
        assert!(find(Provider::OpenAi, "claude-opus-5-5").is_none());
    }

    #[test]
    fn unknown_and_local_models() {
        let (c, known) = cost(Provider::Moonshot, "kimi-k3", &u(1_000_000, 0, 0, 0));
        assert!(!known);
        assert_eq!(c, 10_000_000_000);
        assert_eq!(cost(Provider::Local, "qwen2-0.5b", &u(5000, 0, 0, 5000)), (0, true));
        // One token of the cheapest kind still counts for something.
        assert_eq!(cost(Provider::Anthropic, "claude-haiku-5-5", &u(0, 0, 1, 0)).0, 10);
    }

    #[test]
    fn the_list_is_sane() {
        for p in PRICES {
            assert!(p.rates.cache_read <= p.rates.input, "{}", p.model);
            assert!(p.rates.input <= p.rates.cache_write, "{}", p.model);
            assert!(p.rates.input < p.rates.output, "{}", p.model);
            assert!(p.rates.output <= UNKNOWN.output, "{}", p.model);
            assert!(crate::Name::<40>::new(p.model).is_some());
        }
        assert_eq!(AS_OF.len(), 10);
    }
}
