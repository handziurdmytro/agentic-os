---
id: aos-model
type: module
title: aos-model
summary: Provider-neutral model seam (ADR-0009): ModelProvider, Decider/ModelDecider (ADR-0010), neutral chat types, capabilities, FakeProvider/FakeDecider, and SpendLedger (ADR-0011). No adapter code.
tags: [module, model, seam, budget, decider]
related: [adr-0009-provider-neutral-model-seam, adr-0010-typed-decision-seam, adr-0018-jev-first-for-typed-judgments, adr-0011-per-run-spend-ledger, adr-0007-boxfuture-trait-seams, trait-seam, api-thinking-blocks-model-bound, invariants, aos-core, aos-llm, aos-jev, aos-harness, aos-planner, aos-verify]
sources: [crates/aos-model/src/lib.rs, crates/aos-model/src/provider.rs::ModelProvider, crates/aos-model/src/decide.rs::Decider, crates/aos-model/src/decide.rs::ModelDecider, crates/aos-model/src/decide.rs::Question, crates/aos-model/src/chat.rs::ChatRequest, crates/aos-model/src/capabilities.rs::ModelCapabilities, crates/aos-model/src/fake.rs::FakeProvider, crates/aos-model/tests/seam.rs, crates/aos-model/src/spend.rs::SpendLedger, crates/aos-model/src/spend.rs::SpendLimit, crates/aos-model/src/spend.rs::Reservation, crates/aos-model/src/spend.rs::tests, crates/aos-model/src/error.rs::Error, crates/aos-core/src/model.rs::ProviderId, tasks/T-0016.json, tasks/reports/T-0016.md, tasks/T-0029.json, tasks/reports/T-0029.md, crates/aos-model/src/fake.rs::tests, tasks/T-0026.json, tasks/reports/T-0026.md, crates/aos-llm/tests/provider.rs, crates/aos-llm/src/transport_tests.rs, crates/aos-harness/tests/agent.rs, tasks/T-0056.json, tasks/reports/T-0056.md, tasks/T-0067.json, tasks/reports/T-0067.md]
status: active
confidence: verified
last_verified: 2026-12-08@a4a887b
---
# aos-model

Responsibility: the provider-neutral model seam; adapters live in their own crates. Seam: `aos_model::ModelProvider` (crates/aos-model/src/provider.rs::ModelProvider), held as `Arc<dyn ModelProvider>`.

## Depends on / used by
- aos-core: `ProviderId`, `ModelRef` (provider-qualified model identity), `Effort`, `MicroUsd`, `BoxFuture`.
- Used by aos-harness, aos-planner, aos-verify. They depend on this crate and never on an adapter, so their tests run against `FakeProvider`.
- Implemented by the Anthropic adapter `aos_llm::AnthropicProvider` (T-0014, working tree; see [aos-llm](aos-llm.md)). The OpenAI-compatible adapter is not written yet.

## Invariants
- `send` runs `ChatRequest::validate` and `ModelCapabilities::check` before any I/O. A hinted feature the model lacks is `Error::Unsupported`, never dropped. test: crates/aos-model/tests/seam.rs::unsupported_hint_rejected_before_send
- An `Opaque` part is valid only for the `ModelRef` that produced it, also when nested in a tool result. test: crates/aos-model/tests/seam.rs::foreign_opaque_rejected; src/chat.rs::tests::rejects_foreign_opaque_even_nested
- Unknown part types deserialize and round-trip unchanged. test: crates/aos-model/tests/seam.rs::unknown_part_round_trips
- The trait is dyn-compatible. test: crates/aos-model/tests/seam.rs::provider_is_dyn_compatible
- Tool names are unique and cache hint indexes are in range. test: src/chat.rs::tests::rejects_duplicate_tools_and_bad_cache_index
- `count_tokens` is exact or `Unsupported`, never estimated; the fake returns `Unsupported` when `exact_token_count` is false. Neither outcome records the request nor consumes a scripted result. test: crates/aos-model/src/fake.rs::tests::count_tokens_neither_records_nor_consumes
- An `Opaque` part is returned verbatim and replays byte-equal. test: crates/aos-llm/tests/provider.rs::thinking_round_trips_as_opaque
- `send` returns `WrongProvider` for a foreign provider before any I/O. test: crates/aos-llm/tests/provider.rs::wrong_provider_rejected_without_request
- `send` never retries after output has begun: a body cut after the stream started yields `Error::Transport` on one connection, with retries enabled. test: crates/aos-llm/src/transport_tests.rs::stream_not_retried_after_body_started (module `transport::http_tests`, pulled in by `#[path]`)
- `Cost::Unknown` is logged as `cost_known: false`, not as zero. test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged
- `FakeProvider::requests()` returns accepted requests in send order. test: crates/aos-harness/tests/agent.rs::runs_tool_then_completes
- The fake obeys the same admission rules as an adapter: a wrong-provider, empty, unknown-model or unsupported-hint request is rejected, not recorded, and leaves the script intact. test: crates/aos-model/src/fake.rs::tests::rejected_request_not_recorded_and_script_kept
- The fake replays its script FIFO; an empty script returns `Error::Provider { retryable: false }` ("fake script exhausted"). test: fake.rs::tests::script_replays_in_order_then_exhausted. Verified by reading `send`: a request that passes admission is recorded before the script is popped, so it also counts in `requests()` when the script is exhausted. No test pins that count.
- `ProviderId` and a non-empty `ModelRef.model` are checked on deserialization too. test: crates/aos-core/src/model.rs tests

## Spend ledger (T-0029, ADR-0011)
Responsibility: one shared per-run cap and request rate limit that every adapter will reserve against. Types: `SpendLedger` (used as `Arc<SpendLedger>`), `SpendLimit`, `Reservation`, `SpendError`. Errors reach callers as `Error::Spend`. No I/O, no async; the lock is never held across an await.
- `reserve` admits only when settled plus outstanding plus worst case is at most the cap; otherwise `BudgetExceeded` and no state change. test: crates/aos-model/src/spend.rs::tests::over_cap_reservation_rejected
- `Reservation::settle(actual)` replaces the reserved amount; an `actual` above it is charged in full, even past the cap, because the money is spent. test: spend::tests::settle_lowers_charge_to_actual
- A `Reservation` dropped without settle keeps its full amount charged (conservative: stops work early, never overspends). test: spend::tests::dropped_reservation_stays_charged
- Concurrent reservations never exceed the cap. test: spend::tests::concurrent_reservations_never_exceed_cap
- Rate limit: at most `max_requests_per_minute` admitted reservations in any sliding 60 s window; a rejected call records no timestamp. Counts logical calls, not HTTP retries. test: spend::tests::rate_limit_trips_and_recovers
- `SpendLimit` has no unlimited value (cap > 0, rpm > 0). USD is parsed with integer arithmetic only (ASCII digits, optional dot and 1 to 6 fractional digits); a rejected value is never echoed in the error. Defaults: `AOS_MAX_SPEND_USD` 5.00, `AOS_MAX_REQUESTS_PER_MINUTE` 30. tests: spend::tests::env_defaults_to_five_dollars_and_30_rpm, env_parses_decimal_usd, env_rejects_invalid_and_zero
- `reserve_unmetered(worst_case)` applies the cap and tracks the charge like `reserve` but records no rate-limit timestamp and is never refused for rate; used by aos-jev. test: spend::tests::unmetered_reservation_skips_rate_limit_but_not_cap
- `Reservation` hazard: dropped without `settle` keeps the full amount charged (see test above). `reserve` checks the cap before the rate limit; a refusal changes no state. `Reservation::settle` with an actual above the amount charges it in full. `SpendLedger::charged` is settled plus outstanding.
- Lock poisoning is recovered with `into_inner`; no unwrap or expect outside tests. `SpendError` Display shows micro-USD numbers only. test: spend::tests::spend_error_display_shows_amounts_only
- Enforced by aos-llm `MessagesClient` and `AnthropicProvider` since T-0032 (every Messages path reserves before the POST), and by `BatchClient` since T-0033 (one reservation for the whole batch, never settled). Stream settlement since T-0034 (see [aos-llm-messages](aos-llm-messages.md)); the batch reservation is still never settled.

## Decider seam (ADR-0010, ADR-0018, 2026-12-08)
Seam: `Decider` (`crates/aos-model/src/decide.rs::Decider`), `decide(&Question) -> BoxFuture<Result<Decision>>`.
- `Question` (`YesNo { yes, no }`, `Choice { options }` 1..=255 unique names, `Score { levels }` 2..=10 unique) is validated before any I/O; unknown variants deserialize to `Unknown` and fail `validate`. (test: src/decide.rs::tests::validate_checks_kinds, unknown_variants_deserialize_and_decision_round_trips, fake_tests::invalid_question_sends_nothing)
- `ModelDecider` wraps any `ModelProvider` with `structured_output`, asks via `output_schema` (ADR-0006) with evidence wrapped as `<evidence>` data, retries once on bad JSON/cutoff, sums cost across rounds, else `Error::Unusable`. (test: src/decide.rs::fake_tests::model_decider_retries_once_and_sums_cost, model_decider_unusable_after_two_bad_replies)
- - `ModelDecider` on `SpendError::RateLimited` sleeps the reported `retry_after_ms` (capped at `MAX_RATE_LIMIT_WAIT_MS` = 60 000), then sends once more; a second rate limit is returned. Callers race `decide` against their `CancelToken`, so dropping the future cancels the wait. (test: src/decide.rs::fake_tests::model_decider_waits_and_retries_after_rate_limit, model_decider_caps_rate_limit_wait_and_retries_once)
- `FakeDecider` sits behind `--features fake`. `Error::Busy` and `Error::Unusable` cover decider failures.

## Decisions (cheap to reverse)
- 2026-11-29: `ModelRefError` lives in aos-core `model.rs`, not in aos-model `error.rs`, because T-0016 could not write error.rs.
- 2026-11-29: seam tests drive futures with a no-op waker, so the crate needs no async runtime.
- 2026-11-29: the fake sits here behind feature `fake`, so consumer tests never depend on a vendor.
- 2026-11-30: the ledger keeps one `charged` counter (settled plus outstanding); settle computes `charged - reserved + actual` saturating.
- 2026-11-30: the budget check runs before the rate check, so a budget refusal never consumes a rate slot.
- 2026-11-30: `retry_after_ms` is at least 1; a reservation exactly 60 s old is no longer counted.
- 2026-11-30: the fake keeps recording a request that reaches an exhausted script (current behaviour, unpinned by tests); changing it is an open decision for the owner.
- 2026-11-30: ADR-0011 (per-run spend ledger, $5 default cap) accepted by the owner; its advisor limits (max_uses 3, max_tokens 2048) are set in aos-llm, not here.
- 2026-12-08 (M4 part C): `ChatRequest.advisor` is now set by the harness for the advisor rung; `ModelCapabilities.advisor` gates it (test: crates/aos-model/src/capabilities.rs::tests::names_first_missing_feature_in_order).

- 2026-12-08: Jev reservations skip the Anthropic requests-per-minute limit and ModelDecider waits and retries once on rate limit, because the eval (evals/results/2026-12-08-*-rescored.jsonl) failed a judge with "rate limit of 30 requests per minute reached". aos-model now depends on tokio (time).

## Contracts moved from code docs (2026-12-14, chat.rs and capabilities.rs)
- `ToolSpec.strict` (serde default true) asks the adapter for strict tool use; false for foreign (MCP) schemas (test: crates/aos-llm/src/convert.rs::tests::non_strict_tools_omit_strict). `input_schema` is a JSON Schema object (unchecked).
- System text travels in `ChatRequest::system`, not as a role (unchecked). `ChatMessage.parts` are in provider order (unchecked).
- `Part::Opaque` is valid only for the `ModelRef` that produced it (test: tests/seam.rs::foreign_opaque_rejected) and is carried verbatim (test: crates/aos-llm/tests/provider.rs::thinking_round_trips_as_opaque); unknown part types deserialize to `Unknown` (test: tests/seam.rs::unknown_part_round_trips). `ChatResponse.model` produced `parts`; Opaque parts are replayed only to that model.
- `CacheHint.after_message` indexes into `ChatRequest::messages`. `ChatRequest::validate` performs no I/O and requires messages non-empty, `max_output_tokens > 0`, unique tool names, opaque parts of `model` and cache hints in range (test: src/chat.rs::tests::rejects_empty_messages_and_zero_tokens, src/chat.rs::tests::rejects_duplicate_tools_and_bad_cache_index, src/chat.rs::tests::rejects_foreign_opaque_even_nested). Optional fields are hints: a model lacking the feature rejects the request (test: tests/seam.rs::unsupported_hint_rejected_before_send, src/fake.rs::tests::rejected_request_not_recorded_and_script_kept).
- Unknown `StopReason` deserializes to `Other` (test: src/chat.rs::tests::unknown_variants_deserialize). `Usage` counts are as reported, never estimated (unchecked). `Cost::Unknown` = no price, not zero (test: crates/aos-harness/tests/agent.rs::per_turn_spend_logged); `Free` = free tier, tokens still recorded (unchecked).
- `ModelCapabilities`: a false flag means a request hinting that feature is rejected with `Error::Unsupported` (test: tests/seam.rs::unsupported_hint_rejected_before_send); `context_window` and `max_output` are tokens; `check` names the first missing feature in the order effort, output_schema, cache, advisor, tools (test: src/capabilities.rs::tests::names_first_missing_feature_in_order).

## Status
T-0016 (2026-11-29): seam trait, chat types, capabilities, `FakeProvider` and five seam tests are real. T-0014 (2026-11-30, working tree) added the first adapter in aos-llm; this crate still has no adapter code. T-0029 (2026-11-30, review): SpendLedger, SpendLimit, Reservation and SpendError with nine `spend::tests`; `cargo test -p aos-model` passes. T-0026 (2026-11-30, review): three `fake::tests` cover the FakeProvider contract; these run only with `--features fake`, which scripts/check.sh now runs as a separate step (see [feature-gated-tests-skipped-by-workspace](../gotchas/feature-gated-tests-skipped-by-workspace.md)). Mapping ladder rungs to `ModelRef` is M2 (ADR-0009). T-0056 (blocked after attempts 1-3, passed on attempt 4 via T-0067, 2026-12-01): comment policy applied to the crate; the `Reservation` drop hazard is kept.

## Attempt scope and worst-case seam (M4 part D, ADR-0019)
- `SpendLedger::begin_attempt(cap) -> AttemptScope`: one active scope on the shared ledger. A reservation that would push the scope's charged amount over `cap` is refused with `BudgetExceeded` (cap = the scope cap) and marks `cap_refused()`; settlements roll into both the scope and the ledger; reservations made before the scope do not count in it; dropping the scope ends it and the request cap still holds. (test: crates/aos-model/src/spend.rs::tests::attempt_scope_caps_inside_and_settles_into_the_ledger, crates/aos-model/src/spend.rs::tests::attempt_scope_ends_on_drop_and_parent_cap_still_holds, crates/aos-model/src/spend.rs::tests::reservation_made_before_the_scope_does_not_count_in_it)
- `SpendLedger::headroom()`: the smaller of the request remainder and the open attempt scope's remainder (`cap - charged`); adapters clamp `max_tokens` to it before reserving. (test: crates/aos-model/src/spend.rs::tests::headroom_is_the_tighter_of_request_and_attempt, 2026-12-14)
- `MIN_CLAMPED_MAX_TOKENS` (2048): the smallest `max_tokens` an adapter may lower a call to; the kernel fits rungs by the worst case at this value. Lives here so aos-kernel need not depend on aos-llm. (test: crates/aos-kernel/tests/solve.rs::rung_fits_when_its_floor_call_fits_though_the_full_call_does_not, 2026-12-14)
- `ModelProvider::worst_case_cost(model, input_tokens, max_output_tokens, advisor) -> Option<MicroUsd>`: the most one send can reserve, `None` when unknown; the default impl returns `None`. `FakeProvider` returns `calls * (input + output)` with `calls` 2 for an advisor, `None` for an unserved model. (test: crates/aos-kernel/tests/solve.rs::worst_case_single_call_comes_from_the_provider)
- Decisions: 2026-12-09 (M4 part D): the price lookup is a provider method so the kernel carries no price table (ADR-0019).
