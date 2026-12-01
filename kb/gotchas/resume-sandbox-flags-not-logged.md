---
id: resume-sandbox-flags-not-logged
type: gotcha
title: Resume without the original sandbox flags changes confinement
summary: The sandbox choice is not in the event log, so aos resume without the original --sandbox/--ro-path/--network runs bash under the bwrap default, not the original confinement. Repeat the flags.
tags: [gotcha, cli, sandbox, resume, security]
related: [aos-cli, aos-sandbox, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0013-event-vocabulary-tool-call-protocol]
sources: [crates/aos-cli/src/args.rs, crates/aos-cli/src/main.rs, crates/aos-cli/src/app.rs::resume_task_with, tasks/T-0052.json, tasks/reports/T-0052.md]
status: active
confidence: verified
last_verified: 2026-12-01@cdf5479
---
**Symptom:** a session started with `--sandbox none` (or `--network`) is resumed with a bare `aos resume`.
Bash then runs under the default `bwrap` with network off, so bash risk and approval prompts change
without any message. The reverse also holds: a session first run under bwrap and resumed with
`--sandbox none` gets unconfined bash with per-call approval.

**Cause:** the sandbox choice is not written to the event log (verified by reading `app::resume_task_with`,
2026-12-01). `resume` rebuilds the toolset from the flags it is given; the harness compares only the
logged tool names (`AgentLoop::resume`), so a different confinement passes the check.

**Fix:** pass the same `--sandbox`, `--ro-path` and `--network` values to `resume` as to `run`. The
permanent fix (persist the choice, or refuse resume without it) is an open owner decision; see
`aos-cli` Known gaps.

**Detect earlier:** a test that resumes with a different `SandboxChoice` than the run and asserts the
outcome; none exists yet. Until then, check the flags in the resume command line.
