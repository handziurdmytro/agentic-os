---
id: worst-case-multi-advisor-underbound
type: gotcha
title: worst_case can undercount a request with two advisor tools
summary: worst_case keeps the executor input of the last advisor tool and sums advisor costs; validate() accepts two advisors, so the reservation can be below the real bill. Refuse or take the max.
tags: [gotcha, budget, advisor, aos-llm]
related: [aos-llm, api-advisor-pairing, aos-model, adr-0011-per-run-spend-ledger]
sources: [crates/aos-llm/src/cost.rs::worst_case, crates/aos-llm/src/types/request.rs::MessagesRequest, crates/aos-llm/src/advisor.rs::validate_pair, tasks/T-0031.json, tasks/reports/T-0031.md]
status: active
confidence: verified
last_verified: 2026-11-30@6f665cc
---
**Symptom:** a request with two `Tool::Advisor` entries passes `MessagesRequest::validate` and
`cost::worst_case` returns a bound that may be below the real bill. The spend ledger (T-0029) then
admits a call it should refuse. Not reproduced by a run; the arithmetic follows from the code.

**Cause:** in `worst_case`, each advisor tool overwrites `executor_input` with `(U + 1) * ctx` for
its own `U` and `A`, so only the last advisor sets the executor input. Advisor costs are summed,
each at its own context. `validate()` checks each advisor pair but does not limit the advisor count.
No test covers two advisors.

**Fix:** open. Either refuse more than one advisor tool in `worst_case` with `InvalidRequest`, or set
`executor_input` to the maximum over advisors. Either change needs a test with two advisors. The
choice is for the owner; the conservative option is the refusal.

**Detect earlier:** a test in `cost::tests` that builds a request with two advisor tools and asserts
`worst_case >= cost()` of the executor at the largest `(U + 1) * ctx`.
