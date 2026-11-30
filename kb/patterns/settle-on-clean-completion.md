---
id: settle-on-clean-completion
type: pattern
title: Settle a reservation only on a clean completion signal; poison it on any anomaly
summary: A billed stream settles its reservation only on message_stop after a usage-carrying delta; any error, failed merge or out-of-order event drops it unsettled, so a later stop cannot release money.
tags: [pattern, budget, stream, llm, testing]
related: [aos-llm-messages, aos-llm-stream, aos-model, adr-0011-per-run-spend-ledger, billed-call-sends-count-tokens-first, invariants]
sources: [crates/aos-llm/src/messages.rs::MessagesClient::stream, crates/aos-llm/src/messages.rs::Settle, crates/aos-llm/src/messages.rs::Settle::poison, crates/aos-llm/src/messages.rs::Settle::observe, crates/aos-model/src/spend.rs::Reservation, crates/aos-llm/tests/messages.rs::error_event_then_stop_keeps_reservation, crates/aos-llm/tests/messages.rs::bad_usage_merge_then_stop_keeps_reservation, crates/aos-llm/tests/messages.rs::err_item_then_stop_keeps_reservation, crates/aos-llm/tests/messages.rs::stream_error_keeps_reservation, tasks/T-0034.json, tasks/reports/T-0034.md]
status: active
confidence: verified
last_verified: 2026-11-30@e2a9539
---
# Settle a reservation only on a clean completion signal; poison it on any anomaly

## When
A call reserves a worst case (ADR-0011) and settles it later on the reported usage, and the
result arrives as a sequence of events that can fail or be cut short. Today this is
`MessagesClient::stream`. Any future billed stream or per-event settlement follows the same rule.

## How
- Hold the `Reservation` in a state object owned by the returned stream, not in the caller. A caller
  that drops the stream then cannot release it by accident (`Reservation` has no refunding `Drop`).
- Settle at most once, and only at the final completion event (`message_stop`) when the usage used
  for the price came from a usage-carrying delta. Use `Option::take` so the second settle is impossible.
- Poison on any anomaly: an `Err` item, an `error` event, a usage merge that fails, a usage event
  before its start, or a second start. Poisoning sets the reservation to `None`, which drops it, so a
  `message_stop` that arrives afterwards finds nothing to settle. A flag that is checked later is not enough.
- A stream that ends without `message_stop`, or is dropped early, keeps the full reservation because
  nothing settles it. No code path is needed for that case.
- Canonical: `crates/aos-llm/src/messages.rs::Settle` (the doc comment states the invariant) and
  `MessagesClient::stream`, which calls `observe` on each `Ok` event and `poison` on each `Err` item.

## Why
The provider bills what it generated before a failure, and `message_start` reports output near zero.
Settling on partial usage, or on a stop that follows an error, would under-charge a call that was
billed. Keeping the worst case only stops work early, so it is the safe side of the error.

## Check
- Test that fails if a poison is missing: a stream with a good delta, then one bad event, then
  `message_stop`, must keep the worst case. Use inline SSE bodies. Plain fixtures do not prove this:
  `tests/fixtures/sse/error_overloaded.sse` has no `message_delta`, so `stream_error_keeps_reservation`
  passes even with no poison. The inline-body tests (`*_then_stop_keeps_reservation`) are the ones
  that catch a missing poison.
- Commands: `cargo test -p aos-llm --test messages`. Reviewer check: the `*_keeps_reservation` tests
  compare `ledger.charged()` with the worst case, not with zero.
