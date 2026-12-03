use crate::model::Model;
use crate::types::request::{MessagesRequest, Tool};
use crate::types::response::{CacheCreation, Usage};
use crate::{Error, Result};
use aos_core::{MicroUsd, Spend};
use serde::{Deserialize, Serialize};

/// Version of `PRICE_TABLE`. Bump it with every table edit so stored costs can be attributed. (unchecked)
pub const PRICE_TABLE_VERSION: &str = "2026-11-29";

/// Rates in micro-USD per 1_000_000 tokens, one per token kind. Invariant: every rate is
/// uUSD per million tokens (1 USD = 1_000_000 uUSD); the cache-write rates are not stored and
/// are derived from `input` (5-minute TTL x 5/4, 1-hour TTL x 2).
/// (test: src/cost.rs::tests::cache_write_5m_and_1h_multipliers)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prices {
    pub input: u64,
    pub cache_read: u64,
    pub output: u64,
}

/// How a model is priced. Invariant: `PromptTiered` selects its card by prompt size only; the
/// selected card applies to every token kind of the call.
/// (test: src/cost.rs::tests::haiku_switches_card_above_100k_prompt)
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
/// (test: src/cost.rs::tests::batch_halves_cost)
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PricingMode {
    Standard,
    Batch,
}

/// Haiku prompts up to and including this many tokens use the low card.
/// (test: src/cost.rs::tests::haiku_exactly_100k_uses_low_card)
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

/// Cost of one call in integer micro-USD, rounded up once after summing every token kind.
/// (test: src/cost.rs::tests::ceil_rounding_applied_once)
///
/// Computed in quarter-units (4 x 1_000_000 per uUSD) so the 5/4 cache-write rate stays integral.
/// Errors: `UnknownPrice` when `model` has no entry in the price table.
/// (test: src/cost.rs::tests::unknown_model_is_unknown_price)
/// The result saturates at `u64::MAX` rather than wrapping. (unchecked)
pub fn cost(model: &Model, usage: &Usage, mode: PricingMode) -> Result<MicroUsd> {
    let prices = select_prices(model, usage.prompt_tokens())?;
    let (cache_write_1h, cache_write_5m) = split_cache_writes(usage);
    let product = |tokens: u64, rate: u64| u128::from(tokens) * u128::from(rate);
    let quarter_units = 4
        * (product(usage.input_tokens, prices.input)
            + product(usage.cache_read_input_tokens, prices.cache_read)
            + product(usage.output_tokens, prices.output))
        + 5 * product(cache_write_5m, prices.input)
        + 8 * product(cache_write_1h, prices.input);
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
/// (test: src/cost.rs::tests::haiku_switches_card_above_100k_prompt, src/cost.rs::tests::unknown_model_is_unknown_price)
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
/// (test: src/cost.rs::tests::cache_creation_without_breakdown_is_5m)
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
/// (test: src/cost.rs::tests::spend_fills_token_counters)
pub fn spend(model: &Model, usage: &Usage, mode: PricingMode) -> Result<Spend> {
    Ok(Spend {
        cost: cost(model, usage, mode)?,
        input_tokens: usage.input_tokens,
        cache_write_tokens: usage.cache_creation_input_tokens,
        cache_read_tokens: usage.cache_read_input_tokens,
        output_tokens: usage.output_tokens,
    })
}

/// Input-token ceiling for a `count_tokens` result: `counted + counted / 10 + 1_024`, saturating.
///
/// Invariant: the margin (10% plus 1_024 tokens) covers that `count_tokens` is documented as an
/// estimate that can differ slightly from billed input. The ceiling is for reservations only,
/// which are settled on real usage, so the margin costs headroom, never money.
/// (test: src/cost.rs::tests::input_ceiling_margin_and_saturation)
pub fn input_ceiling(counted: u64) -> u64 {
    counted.saturating_add(counted / 10).saturating_add(1_024)
}

/// Upper bound of what `req` can be billed, in micro-USD.
///
/// Invariant: the result is never below the real bill when the billed input is at most
/// `input_ceiling` tokens. Every input token is priced as a 1-hour cache write (the most
/// expensive input kind) and `req.max_tokens` output tokens are added (thinking is output). With
/// an advisor tool of limits `U = max_uses` and `A = max_tokens`, the context
/// `input_ceiling + max_tokens + U * A` is re-read by each of the `U + 1` executor iterations and
/// by each of the `U` advisor calls, which are priced at the advisor model's rates. All
/// arithmetic saturates. Everything is priced through [`cost`], so the rate table, the Haiku
/// prompt tier and the single rounding are shared.
/// (test: src/cost.rs::tests::worst_case_bounds_every_usage_split, src/cost.rs::tests::worst_case_advisor_adds_bounded_iterations)
///
/// Invariant: `req` carries at most one advisor tool. Two advisors would each overwrite the
/// executor input, so only the last one would count; such a request is refused before pricing.
/// (test: src/cost.rs::tests::worst_case_refuses_two_advisors)
///
/// Errors: `UnknownPrice` for an unpriced executor or advisor model; `InvalidRequest` for an
/// advisor without `max_uses` and `max_tokens`, for more than one advisor, and for any raw tool
/// (it may carry per-use fees).
/// (test: src/cost.rs::tests::worst_case_advisor_requires_limits, src/cost.rs::tests::worst_case_raw_tool_refused)
pub fn worst_case(
    req: &MessagesRequest,
    input_ceiling: u64,
    mode: PricingMode,
) -> Result<MicroUsd> {
    let advisors = req
        .tools
        .iter()
        .filter(|t| matches!(t, Tool::Advisor(_)))
        .count();
    if advisors > 1 {
        return Err(Error::InvalidRequest(
            "more than one advisor tool cannot be budgeted".to_owned(),
        ));
    }
    let output = u64::from(req.max_tokens);
    let mut executor_input = input_ceiling;
    let mut advisor_cost = 0u64;
    for tool in &req.tools {
        match tool {
            Tool::Raw(_) => {
                return Err(Error::InvalidRequest(
                    "raw tool cannot be budgeted: it may carry per-use fees".to_owned(),
                ));
            }
            Tool::Advisor(a) => {
                let (Some(uses), Some(advisor_max)) = (a.max_uses, a.max_tokens) else {
                    return Err(Error::InvalidRequest(
                        "advisor without max_uses and max_tokens cannot be budgeted".to_owned(),
                    ));
                };
                let (uses, advisor_max) = (u64::from(uses), u64::from(advisor_max));
                let ctx = input_ceiling
                    .saturating_add(output)
                    .saturating_add(uses.saturating_mul(advisor_max));
                executor_input = uses.saturating_add(1).saturating_mul(ctx);
                let one = cost(&a.model, &worst_usage(ctx, advisor_max), mode)?;
                advisor_cost = advisor_cost.saturating_add(uses.saturating_mul(one.0));
            }
            _ => {}
        }
    }
    let executor = cost(&req.model, &worst_usage(executor_input, output), mode)?;
    Ok(MicroUsd(executor.0.saturating_add(advisor_cost)))
}

/// Synthetic usage: `input` tokens all as 1-hour cache writes plus `output` tokens.
fn worst_usage(input: u64, output: u64) -> Usage {
    Usage {
        input_tokens: 0,
        output_tokens: output,
        cache_creation_input_tokens: input,
        cache_read_input_tokens: 0,
        cache_creation: Some(CacheCreation {
            ephemeral_5m_input_tokens: 0,
            ephemeral_1h_input_tokens: input,
        }),
        service_tier: None,
        server_tool_use: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        let u = usage(200_000, 1_000, 0, 0);
        let c = cost(&Model::Haiku55, &u, PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(100_000 + 2_500));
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

    /// Haiku low card: 1 input token = 0.1 uUSD, 1 cache-read token = 0.01 uUSD; summed 0.11 -> 1, per-kind rounding would give 2.
    #[test]
    fn ceil_rounding_applied_once() {
        let c = cost(&Model::Haiku55, &usage(1, 0, 0, 1), PricingMode::Standard).unwrap();
        assert_eq!(c, MicroUsd(1));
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

    fn req(model: Model, max_tokens: u32) -> MessagesRequest {
        MessagesRequest::builder(model, max_tokens)
            .message(crate::Message {
                role: crate::Role::User,
                content: vec![crate::ContentBlock::text("hi")],
            })
            .build()
            .expect("valid request")
    }

    fn with_advisor(
        mut r: MessagesRequest,
        max_uses: Option<u32>,
        max_tokens: Option<u32>,
    ) -> MessagesRequest {
        r.tools.push(Tool::Advisor(crate::AdvisorTool {
            model: Model::Opus55,
            max_uses,
            max_tokens,
            caching: None,
        }));
        r
    }

    #[test]
    fn input_ceiling_margin_and_saturation() {
        assert_eq!(input_ceiling(0), 1_024);
        assert_eq!(input_ceiling(100), 100 + 10 + 1_024);
        assert_eq!(input_ceiling(10_000), 10_000 + 1_000 + 1_024);
        assert_eq!(input_ceiling(u64::MAX), u64::MAX);
        assert_eq!(input_ceiling(u64::MAX - 5), u64::MAX);
    }

    #[test]
    fn worst_case_bounds_every_usage_split() {
        for model in [Model::Sonnet55, Model::Haiku55] {
            for (n, m) in [
                (1_000u64, 500u32),
                (99_000, 2_000),
                (100_001, 1_000),
                (250_000, 64_000),
            ] {
                let r = req(model.clone(), m);
                let bound = worst_case(&r, n, PricingMode::Standard).unwrap();
                let m = u64::from(m);
                let q = n / 4;
                let splits = [
                    usage(n, m, 0, 0),
                    usage(0, m, 0, n),
                    usage(0, m, n, 0),
                    with_ttl(usage(0, m, n, 0), 0, n),
                    with_ttl(usage(0, m, n, 0), n, 0),
                    with_ttl(usage(0, m, n, 0), n / 2, n - n / 2),
                    with_ttl(usage(q, m, q * 2, n - q * 3), q, q),
                    usage(0, 0, 0, 0),
                ];
                for u in &splits {
                    let real = cost(&model, u, PricingMode::Standard).unwrap();
                    assert!(bound >= real, "{model:?} n={n}: {bound:?} < {real:?}");
                }
            }
        }
    }

    #[test]
    fn worst_case_batch_is_half_of_standard() {
        for model in [Model::Sonnet55, Model::Haiku55, Model::Opus55] {
            let r = req(model, 1_234);
            let s = worst_case(&r, 5_001, PricingMode::Standard).unwrap().0;
            let b = worst_case(&r, 5_001, PricingMode::Batch).unwrap().0;
            assert!(b * 2 >= s - 1 && b <= s, "batch {b} standard {s}");
        }
    }

    #[test]
    fn worst_case_unknown_price_errors() {
        let r = req(Model::Other("claude-future-9".into()), 10);
        let err = worst_case(&r, 100, PricingMode::Standard).unwrap_err();
        assert!(matches!(err, Error::UnknownPrice(_)));
        let mut r = with_advisor(req(Model::Sonnet55, 10), Some(1), Some(10));
        if let Some(Tool::Advisor(a)) = r.tools.first_mut() {
            a.model = Model::Other("claude-future-9".into());
        }
        let err = worst_case(&r, 100, PricingMode::Standard).unwrap_err();
        assert!(matches!(err, Error::UnknownPrice(_)));
    }

    #[test]
    fn worst_case_advisor_requires_limits() {
        for (u, a) in [(None, None), (Some(2), None), (None, Some(100))] {
            let r = with_advisor(req(Model::Sonnet55, 10), u, a);
            let err = worst_case(&r, 100, PricingMode::Standard).unwrap_err();
            assert!(matches!(err, Error::InvalidRequest(ref m)
                if m == "advisor without max_uses and max_tokens cannot be budgeted"));
        }
    }

    /// Hand bound: ctx = 12_000; executor 3 x ctx at the 1h-write rate plus output; two Opus advisor calls.
    #[test]
    fn worst_case_advisor_adds_bounded_iterations() {
        let base = req(Model::Sonnet55, 1_000);
        let plain = worst_case(&base, 10_000, PricingMode::Standard).unwrap();
        let r = with_advisor(base, Some(2), Some(500));
        let got = worst_case(&r, 10_000, PricingMode::Standard).unwrap();
        assert!(got > plain);
        let hand = 144_000 + 10_000 + 212_000;
        assert!(got >= MicroUsd(hand), "{got:?} < {hand}");
    }

    #[test]
    fn worst_case_raw_tool_refused() {
        let mut r = req(Model::Sonnet55, 10);
        r.tools.push(Tool::Raw(
            serde_json::json!({"type": "web_search_20250305"}),
        ));
        let err = worst_case(&r, 100, PricingMode::Standard).unwrap_err();
        assert!(matches!(err, Error::InvalidRequest(_)));
    }

    #[test]
    fn worst_case_refuses_two_advisors() {
        let r = with_advisor(
            with_advisor(req(Model::Sonnet55, 10), Some(2), Some(100)),
            Some(3),
            Some(200),
        );
        assert_eq!(r.tools.len(), 2);
        for mode in [PricingMode::Standard, PricingMode::Batch] {
            let err = worst_case(&r, 100, mode).unwrap_err();
            assert!(matches!(err, Error::InvalidRequest(ref m)
                if m == "more than one advisor tool cannot be budgeted"));
        }
    }
}
