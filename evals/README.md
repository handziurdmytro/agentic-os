# evals — cost per verified task

AOS exists to make **cost per verified task** lower than a single-model baseline at an equal or
better success rate. Every optimisation (routing rungs, effort levels, context budgets, caching)
must be justified by a number produced here (docs/ARCHITECTURE.md, principle 6).

Status (2026-12-08): methodology, 10 task definitions (`tasks.json`), fixtures E01-E10, `run.sh`
for the arms `aos` and `baseline-opus` (plus a free `reference` arm that applies `solution.patch`,
to test the checks) and `summary.sh` exist. The acceptance test of protocol step 4 is not scripted yet.

## How to run

```
cargo build -p aos-cli
evals/run.sh --arm reference --tasks E01,E02,E04
evals/run.sh --arm aos --tasks E01,E02,E04 --n 1 --run-cap-usd 0.70 --budget-usd 1.50          # dry run: prints the plan
evals/run.sh --arm aos --tasks E01,E02,E04 --n 1 --run-cap-usd 0.70 --budget-usd 1.50 --live  # spends money
evals/summary.sh evals/results/<date>-aos.jsonl
```

Flags: `--run-cap-usd` (default 0.70) is the hard cap of every single run (`AOS_MAX_SPEND_USD` for
`aos`, `--max-budget-usd` for `claude`). `--budget-usd` (default 2.00) is the total: the loop stops
before a run when the spent total plus one run cap would exceed it, so the total stays within the
budget (`claude --max-budget-usd` checks between turns, so a baseline run can pass its cap slightly). The loop goes run index outer, tasks inner, so an early stop still covers the tasks evenly.
Rows go to `results/<date>-<arm>.jsonl` (appended), temp dirs to `.tmp/` (ignored). Hidden checks
live in `fixtures/<id>/check/` and are never copied into the agent's directory. `run.sh` ends by
calling `summary.sh` on its output file.

Recommended $2 plan (all ten tasks):

```
evals/run.sh --arm reference --tasks E01,E02,E03,E04,E05,E06,E07,E08,E09,E10
evals/run.sh --arm aos --tasks E01,E02,E03,E04,E05,E06,E07,E08,E09,E10 --n 1 --run-cap-usd 0.70 --budget-usd 1.40 --live
evals/run.sh --arm baseline-opus --tasks E01,E02,E03,E04,E05,E06,E07,E08,E09,E10 --n 1 --run-cap-usd 0.30 --budget-usd 1.20 --live
evals/summary.sh evals/results/<date>-aos.jsonl evals/results/<date>-baseline-opus.jsonl
```

The first command is free and proves every hidden check and the gate against the reference
solutions. With two arms, `summary.sh` also prints cost per verified task on the tasks both arms
ran, which is the fair comparison when a budget stop cut one arm short.

Keep at least $0.50 per run for `aos`: every call reserves its worst case (16000 output tokens,
about $0.35 on opus) before it is sent, so a smaller cap stops escalated attempts with
`budget_exceeded` even though the real spend is cents. `run.sh` warns when the cap is lower.

The baseline arm runs `claude --bare` (no hooks, no CLAUDE.md auto-discovery, so neither the
owner's `~/.claude` rules nor the repository's CLAUDE.md leak in; it therefore needs
`ANTHROPIC_API_KEY`, no OAuth), `--setting-sources project`, `--permission-mode acceptEdits`,
`--permission-prompts none` and `--allowedTools` limited to Read, Edit, Write, Glob, Grep and Bash
for cargo, ls, cat, grep, rg, find and sed -n. Anything else is denied. Cost comes from
`total_cost_usd`, turns from `num_turns`.

The `aos` rows also carry `attempts` (`{model, effort, passed, cost}` per `attempt_recorded` event),
`decisions` (`{count, cost}` of `decided` events) and `plan_cost`, read from the run's sqlite db
with `sqlite3`; all three costs there are integer micro-USD. Without `sqlite3` or the db they stay
empty.

Verified runs require the gate commands from `tasks.json` `defaults.gate` (fmt, clippy, test).

## Metric

For one arm and one task set:

```
cost per verified task = Σ cost of every run (all attempts, planning, review, verification, retries,
                         failed runs included) / number of runs that passed verification
success rate           = verified runs / all runs   (report with a Wilson 95% interval)
```

A run that fails still counts in the numerator. That is the point: a cheap attempt that fails and is
retried is expensive.

**Verified** means all of, checked by commands only (no LLM judgement):
1. the task's hidden `check` command exits 0 (the agent never sees it, its tests, or its files);
2. `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` and `cargo test` pass in the fixture;
3. no file outside the task's `allowed_paths` changed (`git diff --name-only` against the base commit);
4. the run finished within `timeout_min`.

**Cost** is computed from API usage, never estimated: `input × price_in + cache_write × price_write +
cache_read × price_cache_read + output × price_out` per call, with the price table in
docs/ARCHITECTURE.md (Haiku's >100k-token prompt price applied per call), Batch discounts where
used. Costs are integer micro-USD internally and reported in USD. Sources: the API `usage` objects
recorded per call (AOS event log from M2; for Claude Code, the session transcript usage fields).

## Arms

| Arm | What runs | From |
|---|---|---|
| `baseline-opus` | Claude Code, one session, `claude-opus-5-5` at its default effort, the task prompt verbatim, no AOS harness files in the fixture | M0 |
| `baseline-opus-low` | same, effort `low` — the "strongest model at lower effort" control; one cache namespace | M0 |
| `harness` | the AOS dev harness in the fixture: `/aos-plan` then `/aos-run` per card (planner, tiered implementers, reviewer, librarian) | M0 |
| `aos` | the AOS binary (aos-cli) end to end | M2+ |

Same prompt, same fixture commit, same machine class, same timeout for every arm. The harness arm's
planning and review costs are included in its numerator.

## Protocol

1. Each task × arm runs **n = 5** times (raise to 10 for tasks whose arms differ by < 2 failures).
   Runs are independent: fresh clone of the fixture, fresh session, no shared KB state between runs
   (the `harness` arm starts each run from the fixture's committed kb/).
2. Record one JSON row per run in `evals/results/<YYYY-MM-DD>-<arm>.jsonl`:
   `{task, arm, run, verified, checks: {hidden, gate, scope, timeout}, cost_usd, calls: [{model,
   effort, input, cache_write, cache_read, output}], attempts, tiers, wall_s, commit}`.
3. Summarise per arm: success rate (Wilson 95%), cost per verified task, median wall time, cost
   split by model and by role (plan / execute / verify / review).
4. **Acceptance of a change** (e.g. a new routing rule): its arm's cost per verified task is lower
   than `baseline-opus` and its success rate is not worse — the lower bound of the difference in
   success rate is above −5 percentage points — on the full task set.
5. Live runs spend real money: every eval run needs the owner's approval of its budget first
   (estimate = n × tasks × arms × the last measured cost per run). Non-interactive parts (judging,
   re-scoring) use the Batch API.
6. Tests in this repository never call the API (invariant I2); the eval runner lives in `evals/`
   and calls the API only when invoked with an explicit `--live` flag.

## Task set v1 (`tasks.json`)

Ten small Rust tasks spanning the complexity scale 1–5 so that every ladder region is exercised.
Each runs in its own fixture crate `evals/fixtures/<id>/` with a base commit, a `prompt.md` the
agent sees, and a hidden `check/` directory (tests copied in only at check time).

| Id | Complexity | Kind | Task (prompt summary) | Hidden check |
|---|---|---|---|---|
| E01 | 1 | rename | Rename `parse_cfg` to `parse_config` everywhere in the crate | `cargo test` passes and `! rg -w parse_cfg src tests` |
| E02 | 1 | types | Add `Serialize, Deserialize` to `Settings` so unknown JSON fields are ignored | `cargo test --test hidden_serde` (extra-field and round-trip cases) |
| E03 | 2 | bugfix | `RingBuffer::push` overwrites the wrong slot when full; fix it (a failing test is given) | `cargo test --test hidden_ring` (wraparound, capacity 1, capacity 0 error) |
| E04 | 2 | parser | Implement `FromStr` for `LogLevel` (case-insensitive) with a typed error | `cargo test --test hidden_fromstr` |
| E05 | 2 | errors | Replace every `unwrap()` in `src/store.rs` with a `thiserror` error, keeping behaviour | `cargo clippy -- -D clippy::unwrap_used` and `cargo test --test hidden_errors` |
| E06 | 3 | parser | Incremental SSE parser: CRLF/LF, multi-line `data:`, UTF-8 code points split across chunks, unknown fields ignored | `cargo test --test hidden_sse` (byte-by-byte feeding property test) |
| E07 | 3 | client | Retry wrapper: exponential backoff with jitter cap, honours `Retry-After` seconds and HTTP-date, max attempts | `cargo test --test hidden_retry` (tokio paused time, wiremock) |
| E08 | 4 | concurrency | Make `Registry` shareable across threads without holding a lock across `.await` | `cargo test --test hidden_registry` (multi-thread stress) and `cargo clippy -- -D clippy::await_holding_lock` |
| E09 | 4 | refactor | Extract a `Clock` trait from direct `SystemTime::now()` calls across 3 modules; inject a fake in tests | `cargo test --test hidden_clock` and `! rg 'SystemTime::now' src --glob '!clock.rs'` |
| E10 | 5 | debug | A test fails ~1 in 50 runs (shutdown race between a worker and its channel); find and fix the cause | `cargo test --test hidden_shutdown -- --test-threads=8` run 200 times, 0 failures |

Why these: E01–E02 should be T0/Haiku territory (if Opus wins there, the ladder is mis-set);
E03–E05 are the Haiku/high vs Sonnet/low boundary; E06–E07 mirror real M1 work (aos-llm); E08–E09
test cross-module reasoning where the advisor rung should pay off; E10 is the nondeterministic-bug
class the architecture routes to Opus/high.

## Follow-ups (cards to create when M1 lands)

- Build `evals/fixtures/E01..E10` (base commit, prompt.md, hidden check/), with each hidden check
  proven to fail on the base commit and pass on a reference solution kept outside the fixture.
- `evals/run.sh` / runner: clone fixture, run an arm, apply the hidden check, write the JSONL row.
- `evals/summarise`: per-arm table and the acceptance test of step 4.

## Self-hosting eval (M8)

What it measures: whether AOS (`aos card run`, ADR-0031) can redo real, already-merged task cards of
this repository, and what that costs per verified card against the same prompt on Opus. The tasks
are history, so their solutions are known to exist and the hidden check is the card's own `verify`.

Selection rule (`evals/self/select.sh`, writes `evals/self/tasks.json`, deterministic, no
timestamps): every commit whose subject starts with `T-NNNN:`, whose card in that commit's tree has
status `done`, a non-empty `verify` list and `complexity <= --max-complexity` (default 3); the first
such commit per id. Each entry holds the commit C, its parent P, the card as of P with status reset
to `todo` and `attempts` emptied, the verify commands, and the files C changed (`git diff
--name-only P C` without `tasks/**` and `kb/**`). `default_set` is the 8 cards run by default:

| card | complexity | crate | kind |
|---|---|---|---|
| T-0024 | 1 | aos-llm | types |
| T-0035 | 2 | aos-llm | budget |
| T-0037 | 2 | aos-core | types |
| T-0038 | 2 | aos-store | store |
| T-0044 | 2 | aos-tools | tools |
| T-0049 | 2 | aos-cli | cli |
| T-0042 | 3 | aos-harness | harness |
| T-0043 | 3 | aos-tools | tools |

`reference_checked` is a static, cheap check, not a cargo run: the tests named in the card's
`grep -cE '^...: test$'` verify lines all exist in the changed files at C and at least one is
missing at P, so the count check of the verify list fails before the work and holds after it.
It is false when the card names no tests. The reference arm below is the dynamic proof.

Arms (all in `evals/run.sh`, each run in a `git worktree add --detach` under `evals/.tmp/`, never
on your branch; `target` is a symlink to one shared `evals/.tmp/self-target`, except in `aos-self`,
whose worktree gets its own `target` because the bubblewrap sandbox can write only inside the
worktree, so a symlink out of it breaks every build in the agent's verify; `CARGO_BUILD_JOBS`
defaults to 2 because full-job builds ran this machine out of memory; `git worktree prune` cleans
leftovers):

- `aos-self`: worktree at P, the pre-work card written to `tasks/<id>.json`, then
  `aos-cli card run <id> --workdir <dir> --db <dir>.db --budget-usd <cap> --sandbox-env CARGO_BUILD_JOBS=2`.
  Needs `cargo build -p aos-cli` first. Rows carry `attempts` (the model ladder), `decisions`,
  `plan_cost`, like the `aos` arm.
- `baseline-opus-self`: same worktree, the card text (goal, why, acceptance, write scope, verify
  commands) as the prompt, the same `claude --bare` invocation and tool restrictions as
  `baseline-opus`.
- `reference-self` (free): worktree at C, no model. Proves the check is valid. It builds and tests
  at historical commits, so it needs an explicit `--tasks` and takes about 1.5 minutes for a small
  aos-llm card on a warm cargo cache (more for aos-cli and aos-harness); `--check-parent` also
  runs the check at P and records `parent_fails` (expected true).

Hidden check, identical for all three arms: every `verify` command of the card exits 0 in the
worktree; changed files stay inside the card's `scope.write` (`tasks/**`, `kb/**` excluded);
the comment lint of the parent commit (`scripts/comment-lint.sh` as it was at P; skipped when P has none) reports no more hits on the changed `.rs` files than at P (old
commits predate the no-comments rule, so absolute zero is not required); finished within 30
minutes. Rows go to `results/<date>-<arm>.jsonl`; `summary.sh` reports cost per verified task for
`aos-self` and `baseline-opus-self` and the same-task comparison.

```
cargo build -p aos-cli
evals/self/select.sh
evals/run.sh --arm reference-self --tasks T-0024,T-0037 --check-parent
evals/run.sh --arm aos-self --run-cap-usd 0.70 --budget-usd 4.00
evals/run.sh --arm aos-self --run-cap-usd 0.70 --budget-usd 4.00 --live
evals/run.sh --arm baseline-opus-self --tasks T-0024,T-0035,T-0037,T-0049 --run-cap-usd 0.30 --budget-usd 1.20 --live
evals/summary.sh evals/results/<date>-aos-self.jsonl evals/results/<date>-baseline-opus-self.jsonl
```

Budget: existing `aos` rows cost about $0.05 to $0.60 per run; the card runs have no planner call
but use larger context packs, so plan the same range. Suggested caps: `--run-cap-usd 0.70
--budget-usd 4.00` for the 8 cards on `aos-self` (a run starts only if spent plus the cap fits),
and a smaller baseline set of 4 cards at `--run-cap-usd 0.30 --budget-usd 1.20`, so about $5.20 in
the worst case. Compare on the common tasks only (`summary.sh` prints them).

Warning: the first two commands without `--live` spend nothing; any `--live` run calls the paid API
and must be started by the owner. `reference-self` never calls a model.
