---
id: aos-jev
type: module
title: aos-jev
summary: Decider backend for Jev (TypeSafe AI decision model) over POST /v1/systemone; choice asked in both option orders, one retry when busy, key from JEV_API_KEY only, cost on the SpendLedger.
tags: [module, jev, decider, judge]
related: [adr-0018-jev-first-for-typed-judgments, adr-0010-typed-decision-seam, adr-0011-per-run-spend-ledger, aos-model, aos-verify, aos-cli]
sources: [crates/aos-jev/src/lib.rs::JevDecider, crates/aos-jev/src/wire.rs::encode, crates/aos-jev/src/wire.rs::decode, crates/aos-jev/tests/http.rs, crates/aos-jev/src/lib.rs::cost_of]
status: active
confidence: verified
last_verified: 2026-12-08@a4a887b
---
# aos-jev

Responsibility: answer an `aos_model::Question` with Jev. Seam: implements `aos_model::Decider`
(crates/aos-jev/src/lib.rs::JevDecider).

## Depends on / used by
- aos-model: `Decider`, `Question`, `Decision`, `SpendLedger`. aos-core: `MicroUsd`.
- Used by aos-cli (`--judge jev`), through aos-verify's judge.

## Invariants
- The key comes only from `JEV_API_KEY` (base url `JEV_BASE_URL`, default https://api.typesafe.ai);
  it never appears in Debug output or error text (`<redacted>`). test: src/lib.rs::tests::key_only_from_jev_api_key_and_never_in_debug, tests/http.rs::validation_error_is_request_and_key_is_redacted
- The question is validated before any I/O. test: tests/http.rs::invalid_question_sends_nothing
- Wire format as mneme: `{model: jev-1.14.0, state: {evidence}, questions: {name: {type, instructions, criteria}}}`;
  YesNo is `noul`, Score sends the level list and reads probabilities keyed `"0".."n-1"`.
  test: src/wire.rs::tests::yes_no_and_score_encode_like_mneme
- A choice is sent twice in one request, as `<name>` and `<name>__reversed` with reversed option
  order (order kept on the wire by a hand-written map serializer); probabilities are averaged per
  option. test: src/wire.rs::tests::choice_is_sent_in_both_orders_and_order_is_kept, choice_averages_both_orders
- 429/503/529 and timeouts: one retry after the backoff, then `Busy`; 400/413/422: `Request`;
  missing or out-of-range answers, bad JSON or a body over 1 MiB: `Unusable`.
  tests: tests/http.rs::busy_is_retried_once, busy_twice_is_busy, timeout_is_retried_then_busy, missing_answer_and_oversized_body_are_unusable
- Cost is 0.042 USD per 1M input tokens, rounded up to whole MicroUsd. With a ledger, the request
  body length in bytes is reserved first (an upper bound on tokens) and settled to the real cost.
  test: src/lib.rs::tests::cost_rounds_up_to_whole_micro_usd, tests/http.rs::sends_bearer_key_and_settles_cost

## Decisions (cheap to reverse)
- 2026-12-08: reserves with `reserve_unmetered`: the ledger's requests-per-minute limit is for Anthropic, and a burst of acceptance-item questions tripped it in the eval (evals/results/2026-12-08-*-rescored.jsonl). Money is still reserved and settled. (test: tests/http.rs::many_concurrent_questions_ignore_the_anthropic_rate_limit)
- 2026-12-08: Score value is the most likely level index, not Jev's expected `score`.
- 2026-12-08: a failed call leaves its reservation charged (ledger rule), conservative.

## Status
Never run against the live API; wiremock tests only.
