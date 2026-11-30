---
id: adr-0015-spend-carried-across-resume
type: adr
title: Session spend carried across resume to keep the cap from resetting
summary: On resume the session's earlier spend is charged to the new SpendLedger before any model call, so crash-and-resume cannot reset the $5 cap. Amends ADR-0011.
tags: [decision, budget, money, resume, aos-model, aos-cli]
related: [adr-0011-per-run-spend-ledger, adr-0002-event-log-source-of-truth, adr-0013-event-vocabulary-tool-call-protocol, adr-0009-provider-neutral-model-seam, aos-model, aos-cli, invariants]
sources: [tasks/T-0029.json, tasks/T-0042.json, tasks/T-0050.json, crates/aos-model/src/spend.rs, crates/aos-core/src/event.rs, kb/decisions/ADR-0011-per-run-spend-ledger.md]
status: draft
confidence: inferred
last_verified: 2026-11-30@a48a5fc
decision: proposed
---
# ADR-0015: Session spend carried across resume to keep the cap from resetting

Date: 2026-11-30 · Decision: proposed (owner not yet asked) · Deciders: aos-librarian drafting from cards T-0029, T-0042, T-0050

## Context
ADR-0011 caps spend with a `SpendLedger` created once per run; the ledger lives in memory. Spend
is also recorded in the event log, one `Spend` per `ModelResponded` (ADR-0013). Without this ADR,
a session that spent most of its $5 and then crashed or hit its turn limit would resume with a fresh
ledger and could spend another $5. A crash-and-resume loop would then bypass the cap entirely.

## Decision
1. On `resume`, the session's prior spend is the sum of all `ModelResponded.spend` in the log
   (projection, T-0042). Before any model call, the CLI charges that sum to the new ledger:
   `reserve(prior)` then `settle(prior)`.
2. If that reserve is refused (the prior spend plus outstanding reservations would exceed the cap), the
   CLI prints that the budget is exhausted and exits 3 with no model call (T-0050).
3. The cap therefore applies to the whole session across all invocations (first run and every resume),
   not to one process. Restarting the process does not reset it.
4. This amends ADR-0011 decision 1 and the phrase "caps each run": for resumed sessions the cap is
   session-wide. ADR-0011 is not edited by this ADR because accepted ADRs are immutable and this ADR
   is still proposed.

## Consequences
- Resume of an expensive session may refuse immediately, which is the intended stop.
- The prior charge takes one slot in the requests-per-minute window (inferred from `reserve`).
- Known gap, not covered by the M2 cards: a billed send that crashes after the request leaves the
  process but before its `ModelResponded` is appended is not in the log, so its cost is not charged on
  resume. This under-counts. The conservative fix is an event written before each send that records
  the worst case; it is a new kind and needs its own card and owner decision.
- Spend remains integer micro-USD (I10) and survives reopen because it is in the log (ADR-0012).

## Alternatives considered
- Fresh ledger per invocation (ADR-0011 as written): a crash loop can exceed the cap. Rejected.
- Store the cap usage in a separate counter table: a second source of truth against ADR-0002. Rejected.
- Charge the worst case of the whole session again on resume: overstates spend and stops legitimate
  resumes. Rejected.

## Revisit when
- The pre-send worst-case event is added (closes the crash gap above), or the kernel (M3) owns the
  ledger for all attempts of a node.
- Owner decides whether ADR-0015 replaces ADR-0011 wholesale; then set ADR-0011 to `superseded`.
