---
id: cli-flag-wiring-outside-scope
type: gotcha
title: New CLI flag fails review when main.rs is out of scope
summary: A card that adds clap flags to args.rs but leaves the wiring in main.rs outside scope.write fails review with a scope gap. Put main.rs in scope.write whenever a flag must reach app.rs.
tags: [gotcha, cli, tasks, scope, planner]
related: [aos-cli, scope-glob-star-crosses-slash]
sources: [tasks/T-0052.json, tasks/reports/T-0052.md, crates/aos-cli/src/main.rs]
status: active
confidence: verified
last_verified: 2026-12-01@cdf5479
---
**Symptom:** the first attempt of a CLI card parses `--ro-path` and `--network` but they never reach
the sandbox. The implementer stops with a scope gap because the wiring lives in `main.rs`, which is
not in `scope.write`. The retry costs one tier-up attempt (T-0052: attempt 1 failed, attempt 2 passed
after the planner added `crates/aos-cli/src/main.rs`).

**Cause:** in aos-cli the clap structs are in `args.rs`, but the call into `app.rs` happens in
`main.rs`. A card scoped to `args.rs` and `app.rs` can add flags and not pass them on.

**Fix:** when a card adds or changes a flag, list both `args.rs` and `main.rs` in `scope.write`, and
name the call it must change (`run_task_with`, `resume_task_with`) in the goal. Check the `verify` list
for an `rg` on the wiring, as T-0052 did.

**Detect earlier:** `scripts/task.sh validate` cannot see this; the planner must read the call graph
from `main.rs` before writing the card.
