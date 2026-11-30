---
id: aos-cli
type: module
title: aos-cli
summary: Binary `aos`: run, resume and events over the in-process harness; terminal approver and plain-line spend output. Composition root for the Anthropic adapter. Ratatui TUI deferred.
tags: [module, cli]
related: [aos-kernel, aos-api, aos-harness, aos-tools, aos-store, aos-model, aos-llm-provider, aos-sandbox, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0015-spend-carried-across-resume]
sources: [crates/aos-cli/src/lib.rs, crates/aos-cli/src/main.rs, crates/aos-cli/src/app.rs, crates/aos-cli/src/args.rs, crates/aos-cli/src/approve.rs, crates/aos-cli/src/render.rs, crates/aos-cli/README.md, crates/aos-cli/Cargo.toml, crates/aos-cli/tests/e2e.rs, crates/aos-cli/tests/fixtures, tasks/T-0050.json, tasks/T-0051.json]
status: active
confidence: verified
last_verified: 2026-12-01@0c6c105
---
# aos-cli

Responsibility: one binary `aos` that runs one agent session on one model against a workdir, logs
every event to SQLite, prints per-turn spend and remaining budget, and stops cleanly on limits.
Seam: none of its own; it is the composition root. `Deps` (`crates/aos-cli/src/app.rs::Deps`) holds
`Arc<dyn ModelProvider>`, `Arc<SpendLedger>` and `Arc<dyn Approver>`, so logic is testable without
the network.

## Depends on / used by
- aos-harness — `AgentLoop::start` / `resume`, `state::project`, `approval::Approver`, `RunOutcome`.
- aos-store — `SqliteEventLog` (the db); reads the log for `resume` and `events`.
- aos-model — `SpendLedger`, `SpendLimit::from_env`, `ModelProvider::capabilities`.
- aos-tools — the six model tools; `Bash` gets the sandbox and a confinement flag.
- aos-sandbox — `LocalSandbox` (in place, `Confinement::None`, no network).
- aos-llm-provider (via `aos_llm`) — named only in `main.rs`, never in `app.rs` or `args.rs`.

## Invariants
- The CLI never reads `ANTHROPIC_API_KEY`; `main.rs::deps` calls `AnthropicProvider::from_env`, which
  reads it at the adapter edge (I1). Test: `rg -l aos_llm crates/aos-cli/src` prints only `main.rs`
  (card T-0050 verify; checked by the reviewer).
- The db must not sit inside the workdir, so `bash` cannot touch the log. `check_db_outside` compares
  the canonical parent of the db with the canonical workdir; `run` and `resume` both call it.
  Test: `app::tests::db_inside_workdir_refused`.
- Exit codes: 0 completed, 1 runtime error, 2 configuration error, 3 budget exceeded (also a `resume`
  whose prior spend already exceeds the cap), 4 turn limit, 5 rate limited, 6 model stopped. Mapping is
  `app::exit_code(RunEndReason)`; test: `app::tests::exit_codes_map_reasons`. `AppError::exit_code`
  returns 2 only for configuration variants.
- `resume` charges the session's earlier spend to the new ledger with `reserve(prior)` then `settle(prior)`
  before any model call (ADR-0015, amends ADR-0011). Test: tests/e2e.rs::e2e_resume_after_turn_limit
  (T-0051, 2026-12-01): a fresh ledger at the resumed `/v1/messages` call already holds the first run's
  summed `ModelResponded` cost; the reserve/settle order itself is read in `app::resume_task`.
- Irreversible tool calls need an explicit `y`/`yes`; there is no auto-approve flag. Non-interactive
  (stdin or stderr not a TTY) denies without reading stdin or printing a prompt. Only `y`/`yes`
  (trimmed, case-insensitive) allows; EOF, read error, write error or a panicked read denies
  (ADR-0014; tests `approve::tests::non_interactive_denies_without_reading`, `yes_allows`,
  `other_answers_deny`, `eof_denies`; T-0049).
- Money renders as integer micro-USD only, `$D.DDDDDD`; `render.rs` contains no f32/f64 (I10;
  tests `render::tests::usd_formats_with_integer_math`, `model_turn_line_shows_spend_and_remaining`,
  `unpriced_turn_says_unpriced`; T-0049).

## Known gaps (open)
- `resume` always rebuilds the toolset with `SandboxChoice::None`, because the sandbox choice is not
  written to the log. `--sandbox bwrap` is refused today (`AppError::SandboxUnavailable`), so no session
  can yet be confined. When T-0052 enables bwrap, resume must read the confinement from the session
  config or refuse; otherwise a confined session silently resumes unconfined (ADR-0014 forbids fallback).
  Owner decision needed on how the choice is persisted (verified by reading `app::resume_task`, 2026-12-01).
- `bash_is_confined` returns false for every input until the sandbox card lands.
- No live run exists: tests/e2e.rs (T-0051) uses wiremock, so a real-key run is still owner-only.

## Decisions (cheap to reverse)
- Approval prompt and errors go to stderr; stdout stays free for the final outcome — T-0049, 2026-11-30.
- Blocking stdin read runs in `spawn_blocking` behind `Arc<Mutex<Io>>` — T-0049, 2026-11-30.
- Tool text in `render_event` is cut to its first line and 200 chars; a `RunEnded` detail is shown whole
  (no cut specified; untested for multi-line detail) — T-0049, 2026-11-30.
- The db-inside-workdir check canonicalizes the deepest existing ancestor, so a db directory that does not
  exist yet is still checked, without creating it first — T-0050, 2026-11-30.
- `--effort` has no default; when absent the provider's own default applies — T-0050, 2026-11-30.

## Status
M2 (T-0050): `run`, `resume` and `events` are wired in `app.rs` and `main.rs`; `args.rs` holds the clap
definitions. Plain lines, no TUI (ratatui deferred). Unit tests plus tests/e2e.rs (T-0051: run, budget
stop, resume, denied bash; wiremock Anthropic, real SqliteEventLog, offline). Config is
read from `AOS_MAX_SPEND_USD`, `AOS_MAX_REQUESTS_PER_MINUTE`, `XDG_STATE_HOME`/`HOME`; user docs in
`crates/aos-cli/README.md`.
