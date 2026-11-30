---
id: adr-0011-per-run-spend-ledger
type: adr
title: Per-run spend ledger with hard cap and request rate limit in aos-model
summary: A shared SpendLedger in aos-model caps each run at $5 by default (no unlimited value) and limits requests per minute; every billed send reserves a worst case before I/O and settles on usage.
tags: [decision, budget, aos-model, aos-llm, money]
related: [adr-0009-provider-neutral-model-seam, adr-0003-own-anthropic-client, adr-0008-own-sse-parser, aos-model, aos-llm, aos-llm-messages, aos-llm-provider, aos-llm-batch, aos-llm-transport, invariants, api-advisor-pairing]
sources: [tasks/T-0029.json, tasks/T-0030.json, tasks/T-0031.json, tasks/T-0032.json, tasks/T-0033.json, tasks/T-0034.json, crates/aos-model/src/lib.rs, crates/aos-model/src/spend.rs, crates/aos-llm/src/cost.rs, crates/aos-llm/src/transport.rs, crates/aos-llm/src/cost.rs::tests::worst_case_refuses_two_advisors, crates/aos-llm/src/convert.rs::ADVISOR_MAX_USES, crates/aos-llm/src/convert.rs::ADVISOR_MAX_TOKENS, tasks/T-0035.json, CLAUDE.md]
status: active
confidence: inferred
last_verified: 2026-11-30@eeb9e69
decision: accepted
---
# ADR-0011: Per-run spend ledger with hard cap and request rate limit in aos-model

Date: 2026-11-30 · Decision: accepted by the owner on 2026-11-30 · Deciders: owner, aos-librarian drafting from cards T-0029..T-0034

## Context
A bug in an agent loop can issue many billed Messages calls in a short time. Without an
in-process guard, the only backstop is the Anthropic Console workspace spend limit, which acts
outside AOS and only after money is spent. The owner wants a run to be unable to exceed a small
budget by construction. ADR-0009 puts every adapter behind `aos-model`, so a guard placed there
caps all providers with one object. Status as of 2026-11-30: T-0029 (SpendLedger), T-0030 (crate-private HttpClient methods) and T-0031 (worst-case bound) are done. T-0032 passed review: `MessagesClient` and `AnthropicProvider` reserve before every billed send, so the cap is enforced on all Messages paths. T-0033 passed review: `BatchClient::create` reserves the batch-price worst case of every item once before its POST, and the reservation is never settled. T-0034 passed review (opus/high, after one sonnet/medium FAIL): streams settle on `message_stop` after a usage-carrying delta and keep the full reservation on any anomaly. All six spend-cap cards (T-0029..T-0034) are done. The owner accepted this ADR on 2026-11-30, with the $5 default cap and the advisor limits `max_uses` 3 and `max_tokens` 2048 (item 8).

## Decision
1. `aos-model` gets a `SpendLedger` (std only, integer micro-USD per invariant I10). It is created
   once per run, held as `Arc<SpendLedger>`, and passed to every adapter. Until aos-kernel exists
   (M3) the caller creates it; there is no ledger-free constructor for an adapter.
2. Limits come from `SpendLimit`: `AOS_MAX_SPEND_USD` (default `5.00`) and
   `AOS_MAX_REQUESTS_PER_MINUTE` (default `30`). Parsing uses integer arithmetic only. Zero,
   negative, unparsable or overflowing values are rejected. There is no unlimited value.
3. Every billed send reserves a worst case before the request is sent. The sequence is: validate;
   pre-check that the output-only part fits the remaining budget (no I/O if not); `count_tokens`
   (free, not counted against the rate limit); worst case = count widened by 10% + 1024, all input
   priced as 1-hour cache write, plus `max_tokens` at output price; `reserve`; send. `count_tokens`
   is the only I/O before the reservation.
4. `reserve` refuses with no I/O when `charged + worst_case > cap`, where `charged` is settled spend
   plus all outstanding reservations. It also refuses when the sliding 60 s window already holds
   `max_requests_per_minute` admitted reservations (`RateLimited`).
5. Settlement uses actual usage. `create` settles on `cost()` of the response usage. Streams settle
   on `message_stop` after a usage-bearing `message_delta`. A failure after reservation, a partial
   stream or a dropped reservation keeps the full worst case charged. This is conservative: it can
   stop work early but cannot overspend. Revisit if error storms exhaust the cap.
6. `HttpClient` request methods become `pub(crate)` (T-0030), so no public path sends a request
   without passing through a guarded client.
7. Batches reserve the sum of worst cases at batch price and are not settled; the full sum stays
   charged until batch results are reconciled (follow-up).
8. Advisor tools must carry `max_uses` and `max_tokens`. `to_wire` sets 3 and 2048 (`ADVISOR_MAX_USES`,
   `ADVISOR_MAX_TOKENS` in crates/aos-llm/src/convert.rs, accepted by the owner); requests
   without them are refused as unbudgetable, and so is a request with more than one advisor tool
   (T-0035). Advisor sub-call cost is not priced yet: an advisor
   request settles at its full reservation, and pricing advisor iterations is a follow-up.
9. The Anthropic Console workspace spend limit remains the external backstop and is set by the owner.

## Consequences
- A forgotten guard does not compile: constructors take a ledger, and the transport methods are
  not reachable from outside the crate.
- Concurrent callers cannot overspend together: the sum of outstanding worst cases is bounded by the cap.
- Worst cases overstate real spend, so the effective budget per run is lower than the cap. This is
  the cost of never under-reserving.
- The count endpoint is called once per billed send, and once per item for batches. These calls
  are free but add latency.
- New invariant to hold (tests named in the cards): a ledger never admits a reservation that would
  push `charged` above `cap`; the 1h-write and `max_tokens` bound is never below the real bill
  for the request shapes accepted (see `cost::worst_case` in crates/aos-llm/src/cost.rs).
  `worst_case` refuses a request with more than one advisor tool as unbudgetable (test
  `cost::tests::worst_case_refuses_two_advisors`, T-0035), so no accepted shape is undercounted.

## Alternatives considered
- No guard, rely on the Console limit alone: the backstop acts after spend and per workspace, not per run.
- Character-count estimates of input: rejected, CLAUDE.md requires count_tokens budgets.
- Settle-after-only (no reservation): cannot stop the first runaway call, and concurrent calls all see the same headroom.
- Unlimited mode for experiments: rejected; experiments raise the cap explicitly.

## Revisit when
- Error storms (repeated 5xx or 529 with retries) exhaust the cap on runs that were not actually billed:
  consider settling failed attempts on reported usage when it is present.
- Advisor iterations are priced, so advisor requests can settle on usage.
- Batch results are reconciled, so batch reservations can be released.
- The kernel (M3) owns the ledger, replacing the per-caller creation in this ADR.
