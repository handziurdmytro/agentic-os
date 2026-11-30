---
id: worst-case-multi-advisor-underbound
type: gotcha
title: worst_case undercounted a request with two advisor tools
summary: Resolved by T-0035: worst_case refuses more than one advisor tool with InvalidRequest before pricing. Kept for history; do not reintroduce a last-advisor-wins sum.
tags: [gotcha, budget, advisor, aos-llm]
related: [aos-llm, api-advisor-pairing, aos-model, adr-0011-per-run-spend-ledger]
sources: [crates/aos-llm/src/cost.rs::worst_case, crates/aos-llm/src/types/request.rs::MessagesRequest, crates/aos-llm/src/advisor.rs::validate_pair, crates/aos-llm/src/cost.rs::tests::worst_case_refuses_two_advisors, tasks/T-0031.json, tasks/reports/T-0031.md, tasks/T-0035.json, tasks/reports/T-0035.md]
status: deprecated
confidence: verified
last_verified: 2026-11-30@08ca831
---
**Symptom (before T-0035):** a request with two `Tool::Advisor` entries passed `MessagesRequest::validate`
and `cost::worst_case` returned a bound that could be below the real bill. The spend ledger (T-0029)
would then admit a call it must refuse. Found by reading the code during review of T-0031; not
reproduced by a live run.

**Cause:** in `worst_case`, each advisor tool overwrote `executor_input` with `(U + 1) * ctx` for its
own `U` and `A`, so only the last advisor set the executor input, while advisor costs were summed.
`validate()` checks each advisor pair but does not limit the advisor count.

**Resolution (T-0035, verified):** `cost.rs::worst_case` counts `Tool::Advisor` entries before any
pricing and returns `Error::InvalidRequest("more than one advisor tool cannot be budgeted")` when there
is more than one. Refusal was chosen over taking the maximum over advisors. No AOS path builds two
advisors (`to_wire` adds at most one). `validate()` still accepts two advisors; only the budget refuses
them. Test: `cost::tests::worst_case_refuses_two_advisors` (Standard and Batch modes).

**Detect earlier:** the test above is the guard. If a card ever needs two advisors, it must choose
between taking the maximum over advisors and a new `validate()` rule, and add a test for that choice.
