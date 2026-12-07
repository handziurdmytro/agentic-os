---
id: aos-verify
type: module
title: aos-verify
summary: Decides pass/fail of an attempt by running the node's verify commands in the run's sandbox (CommandVerifier); the LLM judge is not built yet. Seam: Verifier.
tags: [module, verify]
related: [adr-0004-routing-ladder, adr-0006-structured-output-over-forced-tools, adr-0009-provider-neutral-model-seam, aos-model, aos-kernel]
sources: [crates/aos-verify/src/lib.rs, crates/aos-verify/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-07@a49fb38
---
# aos-verify

Seam: `Verifier` (verify) returning `Verdict {passed, checks, judge, reason}`; impl
`CommandVerifier` — `crates/aos-verify/src/lib.rs`.

## Depends on
- aos-core — TaskNode
- aos-sandbox — `Sandbox::exec`; the caller passes the same sandbox and id the agent's bash uses, so verification runs under the same confinement
- aos-tools — `shell_policy::classify` for unconfined verify commands
- aos-harness — `Approver`/`ApprovalRequest` (the same approver the attempts use); no cycle, aos-harness does not depend on aos-verify
- aos-model — reserved for the judge; unused so far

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

## Invariants
- A failing command fails the attempt (I9); there is no judge yet to override or add to it.
- A failed verdict always has a non-empty reason.
- Model-written verify commands never bypass ADR-0014/ADR-0017: with `unconfined(Unconfined {workdir, allow, approver})`
  (set by aos-cli when `bash_is_confined` is false: `--sandbox none` or `--network`) each command is
  classified by `aos_tools::shell_policy::classify`; ReadOnly/Reversible run, Irreversible asks the
  approver (`tool: "verify"`, input `{command}`, call id `verify-<node>-<n>`); denied or no approver:
  not executed, verdict fails with `verify command needs approval: <reason>`.
  (test: src/lib.rs::tests::unconfined_irreversible_command_denied_is_not_run, src/lib.rs::tests::unconfined_without_approver_fails_closed, src/lib.rs::tests::unconfined_read_only_command_runs_without_approval)
- Confined (bwrap without network): no classification, every command runs in the sandbox.

## Status
M3 slice: commands only. Not done: judge model via `Decider`/structured output, Opus judge for
high risk.
