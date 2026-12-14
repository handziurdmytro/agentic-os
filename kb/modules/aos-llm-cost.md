---
id: aos-llm-cost
type: module
title: aos-llm cost table, worst case and advisor pricing
summary: cost.rs owns every price: per-call cost, worst-case reservation bound, input ceiling, and the advisor iteration pricing that makes ChatResponse cost and ledger settlement true for advisor calls.
tags: [module, llm, cost, budget, advisor]
related: [aos-llm, aos-llm-provider, aos-llm-messages, aos-model, aos-kernel, adr-0011-per-run-spend-ledger, adr-0019-per-attempt-budget, api-advisor-iterations-shape-unverified]
sources: [crates/aos-llm/src/cost.rs::fitting_max_tokens, crates/aos-llm/src/cost.rs, crates/aos-llm/src/cost.rs::total_cost, crates/aos-llm/src/cost.rs::settle_amount, crates/aos-llm/src/cost.rs::worst_case, crates/aos-llm/src/types/response.rs::Usage, crates/aos-llm/tests/fixtures/messages/response_advisor.json, crates/aos-llm/src/provider.rs::AnthropicProvider]
status: active
confidence: inferred
last_verified: 2026-12-09@8a5e8f0
---
# aos-llm cost

Prices live only here (`PRICE_TABLE`, version `PRICE_TABLE_VERSION`); no other crate holds a rate. Table basics are in [aos-llm](aos-llm.md) (Cost accounting).

## Invariants
- `cost` is integer micro-USD, one ceiling after summing all token kinds, saturating at `u64::MAX`; the 5-minute cache write is 5/4 of input and the 1-hour write 2x, `Batch` is half. (test: crates/aos-llm/src/cost.rs::tests::ceil_rounding_applied_once, crates/aos-llm/src/cost.rs::tests::cache_write_5m_and_1h_multipliers, crates/aos-llm/src/cost.rs::tests::batch_halves_cost)
- Haiku picks its card by prompt size alone, at most 100_000 tokens is the low card. (test: crates/aos-llm/src/cost.rs::tests::haiku_exactly_100k_uses_low_card, crates/aos-llm/src/cost.rs::tests::haiku_switches_card_above_100k_prompt)
- `input_ceiling(counted)` = counted + counted/10 + 1024; it is for reservations only, which settle on real usage. (test: crates/aos-llm/src/cost.rs::tests::input_ceiling_margin_and_saturation)
- `worst_case` is never below the real bill when billed input is at most the ceiling: all input priced as 1h writes plus `max_tokens` output; with an advisor of limits `U` and `A`, context `ceiling + max_tokens + U*A` is re-read by `U+1` executor iterations and `U` advisor calls at the advisor's rates. (test: crates/aos-llm/src/cost.rs::tests::worst_case_bounds_every_usage_split, crates/aos-llm/src/cost.rs::tests::worst_case_advisor_adds_bounded_iterations)
- `worst_case` refuses (`InvalidRequest`) two advisors, an advisor without limits, and any raw tool; an unpriced model is `UnknownPrice`. (test: crates/aos-llm/src/cost.rs::tests::worst_case_refuses_two_advisors, crates/aos-llm/src/cost.rs::tests::worst_case_advisor_requires_limits, crates/aos-llm/src/cost.rs::tests::worst_case_raw_tool_refused)
- `Usage.iterations` is kept as raw JSON values. An iteration of type `advisor_message`, or any non-`message` iteration with a string `model`, is an advisor iteration; its counts are read flat or from a nested `usage` object, unknown fields ignored.

## Advisor pricing (M4 part D)
- `total_cost` = executor `cost` + `cost` of each advisor iteration at that iteration's model rates (each rounded up on its own). `spend` and `AnthropicProvider::send` use it, so `ChatResponse.cost` and `Spend` carry the advisor tokens. Fixture: executor 1200 in / 300 out at sonnet = 5_400, advisor 900 in / 400 out at opus = 11_600, total 17_000. (test: crates/aos-llm/src/cost.rs::tests::advisor_iterations_are_priced_at_the_advisor_rates, crates/aos-llm/src/cost.rs::tests::nested_iteration_usage_shape_is_priced_the_same, crates/aos-llm/tests/provider.rs::advisor_response_cost_includes_advisor_tokens)
- An advisor iteration with no model or an unpriced model makes the whole cost an error (`Cost::Unknown`, no settlement). (test: crates/aos-llm/src/cost.rs::tests::advisor_iteration_without_a_known_model_is_unknown_price)
- Settlement: an advisor request now settles to `total_cost` when the response carries `iterations`; with no `iterations` it stays charged at the worst case. Non-advisor requests settle as before. (test: crates/aos-llm/tests/messages.rs::advisor_response_settles_to_executor_plus_advisor_cost, crates/aos-llm/src/cost.rs::tests::advisor_request_without_iterations_is_not_settled, crates/aos-llm/tests/messages.rs::advisor_request_sends_beta_header)
- Token counters in `Spend` and `ChatResponse.usage` stay executor-only; advisor tokens are in the cost only.
- The `iterations` shape is hand-written in the fixture, not recorded: [api-advisor-iterations-shape-unverified](../gotchas/api-advisor-iterations-shape-unverified.md).

## Provider price query
- `AnthropicProvider::worst_case_cost` answers the kernel's per-attempt cap; see [aos-llm-provider](aos-llm-provider.md) and ADR-0019.

## Decisions
- 2026-12-09 (M4 part D): advisor iterations priced per iteration model and settled on usage; the raw-JSON `iterations` field keeps unknown shapes from failing a response.
- 2026-12-09 (M4 part D): the doc comments of `cost.rs`, `messages.rs`, `provider.rs` and `types/response.rs` were removed under the no-comments rule; their contracts are in this card, [aos-llm](aos-llm.md) and [aos-llm-messages](aos-llm-messages.md).
- `fitting_max_tokens(req, ceiling, mode, budget)`: `Some(max_tokens)` when the full worst case fits; else the largest value in [`MIN_CLAMPED_MAX_TOKENS` 2048 (defined in aos-model, re-exported here), max_tokens) whose `worst_case` fits (binary search, `worst_case` is monotone in output); `None` below the floor or when `max_tokens` <= 2048. (test: crates/aos-llm/src/cost.rs::tests::fitting_max_tokens_is_the_largest_that_fits_above_the_floor, 2026-12-14)
- Reservation sequence for sends (validate, output-only precheck at the floor, count, clamp `max_tokens` to the headroom, reserve, settle on usage or `message_stop`, full charge on any error or early drop); see [aos-llm-messages](aos-llm-messages.md). (test: crates/aos-llm/tests/messages.rs::create_settles_to_actual_cost, crates/aos-llm/tests/messages.rs::stream_settles_on_message_stop, crates/aos-llm/tests/messages.rs::error_keeps_reservation)
