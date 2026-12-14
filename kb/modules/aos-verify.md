---
id: aos-verify
type: module
title: aos-verify
summary: Decides pass/fail of an attempt: the node's verify commands in the run's sandbox, then an optional Decider judge per acceptance item (CommandVerifier). Seam: Verifier.
tags: [module, verify]
related: [adr-0018-jev-first-for-typed-judgments, adr-0010-typed-decision-seam, aos-jev, adr-0004-routing-ladder, adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model, aos-kernel]
sources: [crates/aos-verify/src/lib.rs, crates/aos-verify/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-15@b07aadc
---
# aos-verify

Seam: `Verifier` (verify) returning `Verdict {passed, checks, judge, reason, decisions}`; impl
`CommandVerifier` — `crates/aos-verify/src/lib.rs`.

## Depends on
- aos-core — TaskNode
- aos-sandbox — `Sandbox::exec`; the caller passes the same sandbox and id the agent's bash uses, so verification runs under the same confinement
- aos-tools — `shell_policy::classify` for unconfined verify commands
- aos-harness — `Approver`/`ApprovalRequest` (the same approver the attempts use); no cycle, aos-harness does not depend on aos-verify
- aos-model — `Decider`, `Question`, `Decision` for the judge
- tracing — warns when diff evidence or a criterion command is unavailable (2026-12-15)

## CommandVerifier (M3 slice, 2026-12-07)
- Each command runs as `sh -c <cmd>` with cwd `.` (the sandbox root = workdir), timeout 300 s by
  default (`with_timeout_secs`).
- Passed iff every command exits 0 without timing out. Stops at the first failure, so `checks`
  ends with the failing command. (test: src/lib.rs::tests::first_failure_is_the_reason, src/lib.rs::tests::timeout_fails_the_check)
- `output_tail` is the last 2 KiB of stdout then stderr, cut on a char boundary.
- `reason` names the first failing command, its exit status and its output tail; it is fed to the
  next attempt's task text by the kernel.
- A node without verify commands fails with a reason (test: src/lib.rs::tests::empty_verify_fails).
- A sandbox error (e.g. unknown id, spawn failure) is `Error::Sandbox`, not a failed verdict.

## Formatting hook
- `Verifier::format(node, sandbox)` (default no-op) runs `cargo fmt` for the kernel's Rust gate; `CommandVerifier` runs it in its sandbox, skips it when the unconfined policy wants approval, and ignores its exit status. (test: crates/aos-kernel/tests/solve.rs::rust_gate_appends_commands_and_formats_before_verify)

## Invariants
- A failing command fails the attempt (I9) and the judge is never asked. (test: src/lib.rs::tests::judge_error_fails_and_failed_command_skips_judge)
- Judge (`with_judge(decider, threshold, high_risk)`, ADR-0018): after all commands pass and the
  node has acceptance items, one YesNo `accept-<n>` per item, asked concurrently; evidence is the
  goal, each command with its tail, and `git status --short; git diff` (first 12 000 bytes). Pass
  only if every P(yes) >= threshold; a judge error fails with `judge unavailable`. `Risk::High`
  nodes use `high_risk`. `judge` names the decider; `decisions` carry cost for the kernel.
  A judge answer refused with `Spend(BudgetExceeded)` (the ledger cannot afford the call; the
  refusal happens before I/O) fails the verdict with reason `JUDGE_SKIPPED_BUDGET`
  "verify commands passed; judge skipped: budget". No judge configured (`--judge none`) passes on
  the commands alone. (test: src/lib.rs::tests::judge_refused_by_the_budget_is_skipped_and_not_verified, 2026-12-14)
  (test: src/lib.rs::tests::judge_asks_one_question_per_acceptance_item, judge_below_threshold_fails_and_high_risk_uses_other_decider)
- Diff evidence (2026-12-15): the judge's diff runs `git status --short && git diff --no-color` with stderr kept. On a nonzero exit, timeout or exec error the evidence item is `Working tree changes unavailable: <stderr tail or status>` and a `tracing::warn!` fires; the verdict is not failed by it. Before, `2>/dev/null` hid a broken git and the judge saw an empty diff (eval 2026-12-14 aos-self). (test: src/lib.rs::tests::failing_diff_is_reported_not_hidden, src/lib.rs::tests::diff_exec_error_is_reported_not_fatal, src/lib.rs::tests::successful_diff_is_evidence)
- Criterion commands (2026-12-15): with a judge configured, backticked spans of each acceptance item that start with a `CRITERION_COMMANDS` prefix (whole words: cargo tree/check/test/clippy/metadata, rg, grep, git diff/log/show/status) and contain no `SHELL_METACHARS` (`; & | > < $` backtick, newline, CR, parens) or `FORBIDDEN_FLAGS` prefix (`--pre`, `--output`, `--ext-diff`, `--config`) run via the same `check` path (sandbox, timeout). Evidence `Command `<cmd>` from this criterion exited <code>; output tail:` goes to that item's question only; a nonzero exit is evidence, not a failure. A span equal to a verify command is not rerun (its tail is reused). Caps: 3 per item, 6 runs per node; a command cited by two items runs once. Unconfined, an Irreversible-classified span is skipped without asking. (test: src/lib.rs::tests::criterion_command_output_goes_to_its_own_item_only, unsafe_or_unlisted_spans_are_not_run, span_equal_to_a_verify_command_is_not_run_twice, criterion_commands_respect_item_and_node_caps, no_judge_runs_no_criterion_commands, criterion_commands_extracts_allowlisted_spans)
- Second opinion (`with_second_opinion(decider)`): an `accept-<n>` answer with P(yes) in `UNCERTAIN_BAND` [0.35, 0.65] is asked again of the second decider, whose P(yes) decides; both decisions are kept (costs counted), the reason shows both. A second-opinion error keeps the first answer. Never for `Risk::High` (already a model judge). aos-cli sets Haiku (low effort) as second opinion when the judge is Jev. (test: src/lib.rs::tests::uncertain_answer_is_settled_by_the_second_opinion, src/lib.rs::tests::confident_or_high_risk_answers_skip_the_second_opinion)
- A failed verdict always has a non-empty reason.
- Model-written verify commands never bypass ADR-0014/ADR-0017: with `unconfined(Unconfined {workdir, allow, approver})`
  (set by aos-cli when `bash_is_confined` is false: `--sandbox none` or `--network`) each command is
  classified by `aos_tools::shell_policy::classify`; ReadOnly/Reversible run, Irreversible asks the
  approver (`tool: "verify"`, input `{command}`, call id `verify-<node>-<n>`); denied or no approver:
  not executed, verdict fails with `verify command needs approval: <reason>`.
  (test: src/lib.rs::tests::unconfined_irreversible_command_denied_is_not_run, src/lib.rs::tests::unconfined_without_approver_fails_closed, src/lib.rs::tests::unconfined_read_only_command_runs_without_approval)
- Confined (bwrap without network): no classification, every command runs in the sandbox.

## Decisions
- 2026-12-13: second opinion in the uncertain band (eval 2026-12-13 E05: Jev rejected a correct node at P(yes) 0.46 and the request ended on the budget).
- 2026-12-08: added `Verifier::format` for the kernel Rust gate (eval 2026-12-08-*-rescored.jsonl: nodes passed AOS verify but failed fmt/clippy).

## Status
M3 slice: commands and judge (2026-12-08). The judge ran live in the 2026-12-09 and 2026-12-13 evals. Previously listed: Opus judge for
high risk.
