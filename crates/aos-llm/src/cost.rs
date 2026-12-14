use crate::model::Model;
use crate::types::request::{MessagesRequest, Tool};
use crate::types::response::{CacheCreation, Usage};
use crate::{Error, Result};
use aos_core::{MicroUsd, Spend};
use serde::{Deserialize, Serialize};
use serde_json::Value;

pub const PRICE_TABLE_VERSION: &str = "2026-11-29";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct Prices {
    pub input: u64,
    pub cache_read: u64,
    pub output: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum RateCard {
    Flat(Prices),
    PromptTiered {
        up_to_threshold: Prices,
        above_threshold: Prices,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PricingMode {
    Standard,
    Batch,
}

const HAIKU_PROMPT_THRESHOLD: u64 = 100_000;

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
    fn divisor(self) -> u128 {
        match self {
            Self::Standard => 1,
            Self::Batch => 2,
        }
    }
}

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

fn split_cache_writes(usage: &Usage) -> (u64, u64) {
    let total = usage.cache_creation_input_tokens;
    let one_hour = usage
        .cache_creation
        .as_ref()
        .map_or(0, |c| c.ephemeral_1h_input_tokens.min(total));
    (one_hour, total - one_hour)
}

pub fn spend(model: &Model, usage: &Usage, mode: PricingMode) -> Result<Spend> {
    Ok(Spend {
        cost: total_cost(model, usage, mode)?,
        input_tokens: usage.input_tokens,
        cache_write_tokens: usage.cache_creation_input_tokens,
        cache_read_tokens: usage.cache_read_input_tokens,
        output_tokens: usage.output_tokens,
    })
}

pub fn input_ceiling(counted: u64) -> u64 {
    counted.saturating_add(counted / 10).saturating_add(1_024)
}

pub const MIN_CLAMPED_MAX_TOKENS: u32 = 2_048;

pub fn worst_case(
    req: &MessagesRequest,
    input_ceiling: u64,
    mode: PricingMode,
) -> Result<MicroUsd> {
    worst_case_at(req, input_ceiling, mode, req.max_tokens)
}

pub fn fitting_max_tokens(
    req: &MessagesRequest,
    input_ceiling: u64,
    mode: PricingMode,
    budget: MicroUsd,
) -> Result<Option<u32>> {
    let fits = |m: u32| worst_case_at(req, input_ceiling, mode, m).map(|w| w <= budget);
    if fits(req.max_tokens)? {
        return Ok(Some(req.max_tokens));
    }
    let floor = MIN_CLAMPED_MAX_TOKENS;
    if req.max_tokens <= floor || !fits(floor)? {
        return Ok(None);
    }
    let (mut lo, mut hi) = (floor, req.max_tokens);
    while hi - lo > 1 {
        let mid = lo + (hi - lo) / 2;
        if fits(mid)? {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    Ok(Some(lo))
}

pub(crate) fn worst_case_at(
    req: &MessagesRequest,
    input_ceiling: u64,
    mode: PricingMode,
    max_tokens: u32,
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
    let output = u64::from(max_tokens);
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

fn empty_usage() -> Usage {
    Usage {
        input_tokens: 0,
        output_tokens: 0,
        cache_creation_input_tokens: 0,
        cache_read_input_tokens: 0,
        cache_creation: None,
        service_tier: None,
        server_tool_use: None,
        iterations: None,
    }
}

fn is_advisor_iteration(iteration: &Value) -> bool {
    match iteration.get("type").and_then(Value::as_str) {
        Some("advisor_message") => true,
        Some("message") => false,
        _ => iteration.get("model").is_some_and(Value::is_string),
    }
}

fn advisor_iterations(usage: &Usage) -> Result<Vec<(Model, Usage)>> {
    let mut out = Vec::new();
    for iteration in usage.iterations.iter().flatten() {
        if !is_advisor_iteration(iteration) {
            continue;
        }
        let model = iteration
            .get("model")
            .and_then(Value::as_str)
            .ok_or_else(|| Error::UnknownPrice("advisor iteration without model".to_owned()))?;
        let counts = iteration
            .get("usage")
            .filter(|u| u.is_object())
            .unwrap_or(iteration);
        let parsed = serde_json::from_value(counts.clone()).unwrap_or_else(|_| empty_usage());
        out.push((Model::from_id(model), parsed));
    }
    Ok(out)
}

pub fn total_cost(model: &Model, usage: &Usage, mode: PricingMode) -> Result<MicroUsd> {
    let mut total = cost(model, usage, mode)?.0;
    for (advisor, advisor_usage) in advisor_iterations(usage)? {
        total = total.saturating_add(cost(&advisor, &advisor_usage, mode)?.0);
    }
    Ok(MicroUsd(total))
}

pub(crate) fn settle_amount(advisor: bool, model: &Model, usage: &Usage) -> Option<MicroUsd> {
    if advisor && usage.iterations.is_none() {
        return None;
    }
    total_cost(model, usage, PricingMode::Standard).ok()
}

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
        iterations: None,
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
            iterations: None,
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

    fn at(r: &MessagesRequest, n: u64, m: u32) -> MicroUsd {
        let mut c = r.clone();
        c.max_tokens = m;
        worst_case(&c, n, PricingMode::Standard).unwrap()
    }

    #[test]
    fn fitting_max_tokens_is_the_largest_that_fits_above_the_floor() {
        let fit = |r: &MessagesRequest, budget: MicroUsd| {
            fitting_max_tokens(r, 10_000, PricingMode::Standard, budget).unwrap()
        };
        let r = req(Model::Sonnet55, 16_000);
        assert_eq!(fit(&r, at(&r, 10_000, 16_000)), Some(16_000));
        assert_eq!(fit(&r, MicroUsd(u64::MAX)), Some(16_000));
        assert_eq!(fit(&r, at(&r, 10_000, 8_000)), Some(8_000));
        assert_eq!(fit(&r, MicroUsd(at(&r, 10_000, 8_000).0 + 9)), Some(8_000));
        assert_eq!(fit(&r, at(&r, 10_000, MIN_CLAMPED_MAX_TOKENS)), Some(2_048));
        assert_eq!(
            fit(&r, MicroUsd(at(&r, 10_000, MIN_CLAMPED_MAX_TOKENS).0 - 1)),
            None
        );
        let small = req(Model::Sonnet55, 1_000);
        assert_eq!(fit(&small, MicroUsd(at(&small, 10_000, 1_000).0 - 1)), None);
        let advised = with_advisor(req(Model::Sonnet55, 16_000), Some(3), Some(2_048));
        let budget = at(&advised, 10_000, 5_000);
        let got = fit(&advised, budget).unwrap();
        assert!(at(&advised, 10_000, got) <= budget);
        assert!(at(&advised, 10_000, got + 1) > budget);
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

    fn advisor_response_usage() -> Usage {
        let resp: crate::MessageResponse = serde_json::from_str(include_str!(
            "../tests/fixtures/messages/response_advisor.json"
        ))
        .unwrap();
        resp.usage
    }

    #[test]
    fn advisor_iterations_are_priced_at_the_advisor_rates() {
        let u = advisor_response_usage();
        let executor = cost(
            &Model::Sonnet55,
            &usage(1200, 300, 0, 0),
            PricingMode::Standard,
        );
        let advisor = cost(&opus(), &usage(900, 400, 0, 0), PricingMode::Standard);
        assert_eq!(executor.unwrap(), MicroUsd(5_400));
        assert_eq!(advisor.unwrap(), MicroUsd(11_600));
        let total = total_cost(&Model::Sonnet55, &u, PricingMode::Standard).unwrap();
        assert_eq!(total, MicroUsd(17_000));
        assert_eq!(settle_amount(true, &Model::Sonnet55, &u), Some(total));
    }

    #[test]
    fn nested_iteration_usage_shape_is_priced_the_same() {
        let mut u = usage(1200, 300, 0, 0);
        u.iterations = Some(vec![
            serde_json::json!({"type": "message", "usage": {"input_tokens": 1200, "output_tokens": 300}}),
            serde_json::json!({"type": "advisor_message", "model": "claude-opus-5-5", "usage": {"input_tokens": 900, "output_tokens": 400, "future": 1}}),
        ]);
        let total = total_cost(&Model::Sonnet55, &u, PricingMode::Standard).unwrap();
        assert_eq!(total, MicroUsd(17_000));
    }

    #[test]
    fn advisor_iteration_without_a_known_model_is_unknown_price() {
        let mut u = usage(10, 10, 0, 0);
        u.iterations = Some(vec![serde_json::json!({"type": "advisor_message"})]);
        assert!(total_cost(&Model::Sonnet55, &u, PricingMode::Standard).is_err());
        u.iterations = Some(vec![
            serde_json::json!({"type": "advisor_message", "model": "claude-future-9"}),
        ]);
        assert!(total_cost(&Model::Sonnet55, &u, PricingMode::Standard).is_err());
    }

    #[test]
    fn advisor_request_without_iterations_is_not_settled() {
        let u = usage(10, 10, 0, 0);
        assert_eq!(settle_amount(true, &Model::Sonnet55, &u), None);
        assert!(settle_amount(false, &Model::Sonnet55, &u).is_some());
        let mut with_empty = u;
        with_empty.iterations = Some(vec![]);
        assert!(settle_amount(true, &Model::Sonnet55, &with_empty).is_some());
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
