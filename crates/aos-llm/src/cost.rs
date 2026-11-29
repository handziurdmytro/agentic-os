//! Price table and cost accounting from usage.

use crate::model::Model;
use crate::types::response::Usage;
use crate::{Error, Result};
use aos_core::{MicroUsd, Spend};
use serde::{Deserialize, Serialize};

/// Version of [`PRICE_TABLE`]. Bump it with every table edit so stored costs can be attributed.
pub const PRICE_TABLE_VERSION: &str = "2026-11-29";

/// Rates in micro-USD per 1_000_000 tokens, one per token kind. Invariant: every rate is
/// uUSD per million tokens (1 USD = 1_000_000 uUSD); the cache-write rates are not stored and
/// are derived from `input` (5-minute TTL x 5/4, 1-hour TTL x 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prices {
    pub input: u64,
    pub cache_read: u64,
    pub output: u64,
}

/// How a model is priced. Invariant: `PromptTiered` selects its card by prompt size only; the
/// selected card applies to every token kind of the call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateCard {
    Flat(Prices),
    PromptTiered {
        up_to_threshold: Prices,
        above_threshold: Prices,
    },
}

/// Price multiplier for a call. Invariant: `Batch` is exactly half of `Standard` for every
/// token kind, applied to the whole cost before the single final rounding.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PricingMode {
    Standard,
    Batch,
}

/// Haiku prompts up to and including this many tokens use the low card.
const HAIKU_PROMPT_THRESHOLD: u64 = 100_000;

/// Rate table keyed by API model id, in micro-USD per million tokens, valid as of
/// [`PRICE_TABLE_VERSION`]. Cache-write rates are derived from `input`, so they are not listed.
static PRICE_TABLE: &[(&str, RateCard)] = &[
    (
        "claude-fable-5-2",
        RateCard::Flat(Prices {
            input: 8_000_000,
            cache_read: 200_000,
            output: 40_000_000,
        }),
    ),
    (
        "claude-mythos-5-2",
        RateCard::Flat(Prices {
            input: 8_000_000,
            cache_read: 200_000,
            output: 40_000_000,
        }),
    ),
    (
        "claude-opus-5-5",
        RateCard::Flat(Prices {
            input: 4_000_000,
            cache_read: 200_000,
            output: 20_000_000,
        }),
    ),
    (
        "claude-sonnet-5-5",
        RateCard::Flat(Prices {
            input: 2_000_000,
            cache_read: 100_000,
            output: 10_000_000,
        }),
    ),
    (
        "claude-haiku-5-5",
        RateCard::PromptTiered {
            up_to_threshold: Prices {
                input: 100_000,
                cache_read: 10_000,
                output: 500_000,
            },
            above_threshold: Prices {
                input: 500_000,
                cache_read: 50_000,
                output: 2_500_000,
            },
        },
    ),
];

/// Cost of one call in integer micro-USD, rounded up once at the end.
///
/// Errors: `UnknownPrice` when `model` has no entry in the price table.
/// The result saturates at `u64::MAX` rather than wrapping.
pub fn cost(model: &Model, usage: &Usage, mode: PricingMode) -> Result<MicroUsd> {
    let prices = select_prices(model, usage.prompt_tokens())?;
    let (cache_write_1h, cache_write_5m) = split_cache_writes(usage);
    let product = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
    // Quarter-units: the 5m write rate is input x 5/4 and the 1h rate is input x 2, so every
    // term is scaled by 4 to stay integral. The divisor carries the same factor of 4.
    let quarter_units = 4
        * (product(usage.input_tokens, prices.input)
            + product(usage.cache_read_input_tokens, prices.cache_read)
            + product(usage.output_tokens, prices.output))
        + 5 * product(cache_write_5m, prices.input)
        + 8 * product(cache_write_1h, prices.input);
    // 4 x 1_000_000 quarter-units per uUSD, doubled for batch.
    let divisor = 4 * 1_000_000 * mode.divisor();
    let micro_usd = quarter_units.div_ceil(divisor);
    Ok(MicroUsd(u64::try_from(micro_usd).unwrap_or(u64::MAX)))
}

impl PricingMode {
    /// Factor the cost is divided by: 1 for standard, 2 for batch.
    fn divisor(self) -> u128 {
        match self {
            Self::Standard => 1,
            Self::Batch => 2,
        }
    }
}

/// Rates for `model`. Invariant: a `PromptTiered` card is chosen by `prompt_tokens` alone, and
/// an id missing from [`PRICE_TABLE`] is `UnknownPrice`.
fn select_prices(model: &Model, prompt_tokens: u64) -> Result<Prices> {
    let entry = PRICE_TABLE
        .iter()
        .find(|(id, _)| *id == model.as_str())
        .ok_or_else(|| Error::UnknownPrice(model.as_str().to_owned()))?;
    let (_, card) = entry;
    Ok(match *card {
        RateCard::Flat(prices) => prices,
        RateCard::PromptTiered {
            up_to_threshold,
            above_threshold,
        } => {
            if prompt_tokens <= HAIKU_PROMPT_THRESHOLD {
                up_to_threshold
            } else {
                above_threshold
            }
        }
    })
}

/// Splits `cache_creation_input_tokens` into (1h, 5m). Invariant: the parts sum to the total.
/// The breakdown's `ephemeral_5m` figure is not read; everything not billed at 1h is 5m, which
/// is also the rule when the breakdown is absent.
fn split_cache_writes(usage: &Usage) -> (u64, u64) {
    let total = usage.cache_creation_input_tokens;
    let one_hour = usage
        .cache_creation
        .as_ref()
        .map_or(0, |c| c.ephemeral_1h_input_tokens.min(total));
    (one_hour, total - one_hour)
}

/// Cost plus the four token counters of one call. Invariant: `cache_write_tokens` is
/// `usage.cache_creation_input_tokens`; `cost` equals [`cost`] for the same arguments.
pub fn spend(model: &Model, usage: &Usage, mode: PricingMode) -> Result<Spend> {
    Ok(Spend {
        cost: cost(model, usage, mode)?,
        input_tokens: usage.input_tokens,
        cache_write_tokens: usage.cache_creation_input_tokens,
        cache_read_tokens: usage.cache_read_input_tokens,
        output_tokens: usage.output_tokens,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::response::CacheCreation;

    fn usage(input: u64, output: u64, cache_write: u64, cache_read: u64) -> Usage {
        Usage {
            input_tokens: input,
            output_tokens: output,
            cache_creation_input_tokens: cache_write,
            cache_read_input_tokens: cache_read,
            cache_creation: None,
            service_tier: None,
            server_tool_use: None,
        }
    }

    fn with_ttl(mut u: Usage, ephemeral_5m: u64, ephemeral_1h: u64) -> Usage {
        u.cache_creation = Some(CacheCreation {
            ephemeral_5m_input_tokens: ephemeral_5m,
            ephemeral_1h_input_tokens: ephemeral_1h,
        });
        u
    }

    fn opus() -> Model {
        Model::Opus55
    }

    #[test]
    fn opus_input_output_exact() {
        // 1234 * 4 + 5678 * 20 uUSD, exact at 1 uUSD granularity.
        let c = cost(&opus(), &usage(1234, 5678, 0, 0), PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(4936 + 113_560));
        let full = cost(
            &opus(),
            &usage(1_000_000, 1_000_000, 0, 0),
            PricingMode::Standard,
        )
        .unwrap();
        assert_eq!(full, MicroUsd(24_000_000));
    }

    #[test]
    fn cache_write_5m_and_1h_multipliers() {
        // 600k at 5m = 600k * 5_000_000 / 1M = 3_000_000; 400k at 1h = 400k * 8_000_000 / 1M.
        let u = with_ttl(usage(0, 0, 1_000_000, 0), 600_000, 400_000);
        let c = cost(&opus(), &u, PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(3_000_000 + 3_200_000));
    }

    #[test]
    fn cache_creation_without_breakdown_is_5m() {
        let u = usage(0, 0, 1_000_000, 0);
        let c = cost(&opus(), &u, PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(5_000_000));
    }

    #[test]
    fn cache_read_price() {
        let c = cost(&opus(), &usage(0, 0, 0, 1_000_000), PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(200_000));
        let s = cost(
            &Model::Sonnet55,
            &usage(0, 0, 0, 1_000_000),
            PricingMode::Standard,
        )
        .unwrap();
        assert_eq!(s, MicroUsd(100_000));
    }

    #[test]
    fn haiku_switches_card_above_100k_prompt() {
        // Prompt 200_000 uses the high card: 200_000 * 500_000 + 1_000 * 2_500_000 (per M).
        let u = usage(200_000, 1_000, 0, 0);
        let c = cost(&Model::Haiku55, &u, PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(100_000 + 2_500));
        // Prompt 150_001 via cache reads: the high card prices the cache read at 50_000/M.
        let r = cost(
            &Model::Haiku55,
            &usage(1, 0, 0, 150_000),
            PricingMode::Standard,
        )
        .unwrap();
        assert_eq!(r, MicroUsd(7_500 + 1));
    }

    #[test]
    fn haiku_exactly_100k_uses_low_card() {
        let c = cost(
            &Model::Haiku55,
            &usage(100_000, 0, 0, 0),
            PricingMode::Standard,
        )
        .unwrap();
        assert_eq!(c, MicroUsd(10_000));
        // Prompt = 50_000 input + 50_000 cache read = 100_000: low card, cache read at 10_000/M.
        let split = cost(
            &Model::Haiku55,
            &usage(50_000, 0, 0, 50_000),
            PricingMode::Standard,
        )
        .unwrap();
        assert_eq!(split, MicroUsd(5_000 + 500));
    }

    #[test]
    fn batch_halves_cost() {
        let full = usage(1_000_000, 1_000_000, 0, 0);
        let c = cost(&opus(), &full, PricingMode::Batch).unwrap();
        assert_eq!(c, MicroUsd(12_000_000));
        let one = cost(&opus(), &usage(1, 0, 0, 0), PricingMode::Batch).unwrap();
        assert_eq!(one, MicroUsd(2));
    }

    #[test]
    fn ceil_rounding_applied_once() {
        // Haiku low card: 1 input token = 0.1 uUSD, 1 cache-read token = 0.01 uUSD.
        // Summed before rounding: 0.11 -> 1. Rounding each kind would give 2.
        let c = cost(&Model::Haiku55, &usage(1, 0, 0, 1), PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(1));
        // A single 0.1 uUSD token still costs 1 uUSD.
        let one = cost(&Model::Haiku55, &usage(1, 0, 0, 0), PricingMode::Standard).unwrap();
        assert_eq!(one, MicroUsd(1));
    }

    #[test]
    fn unknown_model_is_unknown_price() {
        let m = Model::Other("claude-future-9".into());
        let err = cost(&m, &usage(1, 1, 0, 0), PricingMode::Standard).unwrap_err();
        assert!(matches!(err, Error::UnknownPrice(ref id) if id == "claude-future-9"));
        assert!(spend(&m, &usage(1, 1, 0, 0), PricingMode::Batch).is_err());
    }

    #[test]
    fn spend_fills_token_counters() {
        let u = usage(10, 20, 30, 40);
        let s = spend(&Model::Sonnet55, &u, PricingMode::Standard).unwrap();
        // Sonnet: 10 * 2_000_000 + 20 * 10_000_000 + 30 * 2_500_000 + 40 * 100_000 (per M).
        assert_eq!(s.cost, MicroUsd(299));
        assert_eq!(
            s.cost,
            cost(&Model::Sonnet55, &u, PricingMode::Standard).unwrap()
        );
        assert_eq!(s.input_tokens, 10);
        assert_eq!(s.output_tokens, 20);
        assert_eq!(s.cache_write_tokens, 30);
        assert_eq!(s.cache_read_tokens, 40);
    }
}
