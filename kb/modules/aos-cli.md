---
id: aos-cli
type: module
title: aos-cli
summary: Binary `aos`: run, resume and events over the in-process harness; bubblewrap by default, bash Reversible only when confined; terminal approver. Composition root for the Anthropic adapter.
tags: [module, cli, sandbox]
related: [aos-kernel, aos-api, aos-ui, aos-harness, aos-tools, aos-store, aos-model, aos-llm-provider, aos-sandbox, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0015-spend-carried-across-resume, resume-sandbox-flags-not-logged]
sources: [crates/aos-cli/src/lib.rs, crates/aos-cli/src/main.rs, crates/aos-cli/src/app.rs, crates/aos-cli/src/args.rs, crates/aos-cli/src/approve.rs, crates/aos-cli/src/render.rs, crates/aos-cli/README.md, crates/aos-cli/Cargo.toml, crates/aos-cli/tests/e2e.rs, crates/aos-cli/tests/fixtures, tasks/T-0050.json, tasks/T-0051.json, tasks/T-0052.json]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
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
- aos-sandbox — `LocalSandbox` with `Confinement::Bubblewrap { extra_ro_paths }` (default) or
  `Confinement::None`; network flag from `--network`.
- aos-llm-provider (via `aos_llm`) — named only in `main.rs`, never in `app.rs` or `args.rs`.

## Invariants
- The CLI never reads `ANTHROPIC_API_KEY`; `main.rs::deps` calls `AnthropicProvider::from_env`, which
  reads it at the adapter edge (I1). Test: `rg -l aos_llm crates/aos-cli/src` prints only `main.rs`
  (card T-0050 verify; checked by the reviewer). The CLI never prints the key either: no output path
  in `crates/aos-cli/src` names it (verified by rg, T-0061, 2026-12-04).
- Paths are canonicalized in `app::run_task_with` (`canonical_workdir`) before `check_db_outside`;
  `resume_task_with` canonicalizes the stored workdir the same way (verified by reading, T-0061).
- `network` goes into `SandboxSpec` for both sandbox choices; `ro_paths` reach the sandbox only as
  `Confinement::Bubblewrap { extra_ro_paths }`, so under `--sandbox none` they have no effect
  (verified by reading `app::build_loop`, T-0061).
- `render.rs` is pure: no I/O. `render_event` and `render_outcome` return strings and the caller prints
  them (verified by reading render.rs, T-0061).
- The db must not sit inside the workdir, so `bash` cannot touch the log. `check_db_outside` compares
  the canonical parent of the db with the canonical workdir; `run` and `resume` both call it.
  Test: `app::tests::db_inside_workdir_refused`.
- Default sandbox is `bwrap` (`args.rs`, `--sandbox` default; test `args::tests::sandbox_defaults_to_bwrap`,
  T-0052). A missing bwrap fails before the session is created with `AppError::SandboxUnavailable`, exit 2,
  message `bubblewrap unavailable: <reason>; rerun with --sandbox none (...)`. No silent fallback (ADR-0014).
- `app::bash_is_confined(choice, network)` is true only for `Bwrap` with network off. Only then is bash
  Reversible and runs without a prompt; every other combination makes bash Irreversible. Test:
  `app::tests::bash_confined_only_with_bwrap_and_no_network` (all four combinations; T-0052).
- Exit codes: 0 completed, 1 runtime error, 2 configuration error, 3 budget exceeded (also a `resume`
  whose prior spend already exceeds the cap), 4 turn limit, 5 rate limited, 6 model stopped. Mapping is
  `app::exit_code(RunEndReason)`; test: `app::tests::exit_codes_map_reasons`. `AppError::exit_code`
  returns 2 only for configuration variants.
- `resume` charges the session's earlier spend to the new ledger with `reserve(prior)` then `settle(prior)`
  before any model call (ADR-0015, amends ADR-0011). Test: tests/e2e.rs::e2e_resume_after_turn_limit
  (T-0051, 2026-12-01): a fresh ledger at the resumed `/v1/messages` call already holds the first run's
  summed `ModelResponded` cost; the reserve/settle order itself is read in `app::resume_task_with`.
- Irreversible tool calls need an explicit `y`/`yes`; there is no auto-approve flag. Non-interactive
  (stdin or stderr not a TTY) denies without reading stdin or printing a prompt. Only `y`/`yes`
  (trimmed, case-insensitive) allows; EOF, read error, write error or a panicked read denies
  (ADR-0014; tests `approve::tests::non_interactive_denies_without_reading`, `yes_allows`,
  `other_answers_deny`, `eof_denies`; T-0049).
- Money renders as integer micro-USD only, `$D.DDDDDD`; `render.rs` contains no f32/f64 (I10;
  tests `render::tests::usd_formats_with_integer_math`, `model_turn_line_shows_spend_and_remaining`,
  `unpriced_turn_says_unpriced`; T-0049).

## Known gaps (open)
- The sandbox choice (`--sandbox`, `--ro-path`, `--network`) is not written to the event log. `resume`
  takes the same flags again, and `main.rs` passes them to `app::resume_task_with`. Omitting them on
  resume uses the default `bwrap` with network off, so a session first run with `--sandbox none` or
  `--network` can silently resume with different confinement and bash risk. The shape of the fix is
  an owner decision (persist the choice in the log, or refuse resume without the flags). Verified by
  reading `app::resume_task_with` and `main.rs`, 2026-12-01 (T-0052). Gotcha: resume-sandbox-flags-not-logged.
- Reviewer follow-ups (T-0052, not scheduled):
  - `RunOpts.sandbox` is redundant: `run_task_with` ignores it in favour of `SandboxConfig`.
  - The library `resume_task` wrapper defaults to `SandboxChoice::None`. Only tests/e2e.rs calls it, so
    the library default is unconfined while the CLI default is bwrap.
  - No test covers the bubblewrap-unavailable path (`AppError::SandboxUnavailable`, exit 2).
- `Target` (`InProcess` | `Remote { url }`, lib.rs) is defined but unused in the crate (rg, T-0061,
  2026-12-04). Inferred: reserved for a remote mode over aos-api. Keep or remove is open.
- No live run exists: tests/e2e.rs (T-0051) uses wiremock, so a real-key run is still owner-only.

## Decisions (cheap to reverse)
- Approval prompt and errors go to stderr; stdout stays free for the final outcome — T-0049, 2026-11-30.
- Blocking stdin read runs in `spawn_blocking` behind `Arc<Mutex<Io>>` — T-0049, 2026-11-30.
- `render_event` cuts tool input and error text to 200 chars (`MAX_LINE_CHARS`); only error text is also
  cut to its first line; the `RunEnded` detail is never cut (untested for multi-line detail) — T-0049,
  2026-11-30; corrected T-0061, 2026-12-04 (the first-line cut never applied to tool input).
- clap help text lives in `#[command(about = ...)]`, `#[arg(help = ...)]` and `#[value(help = ...)]`, not in `///`, so code has no comments; `aos --help` output is unchanged (2026-12-07).
- The db-inside-workdir check canonicalizes the deepest existing ancestor, so a db directory that does not
  exist yet is still checked, without creating it first — T-0050, 2026-11-30.
- `--effort` has no default; when absent the provider's own default applies — T-0050, 2026-11-30.
- `--sandbox` defaults to `bwrap` and `--network` defaults off; the sandbox flags are on both `run` and
  `resume` — T-0052, 2026-12-01.

## Contracts moved from code docs (2026-12-07)
- `approve::MAX_INPUT_CHARS` is a character count, truncation marker included; longer tool input is cut in the prompt (unchecked). `TerminalApprover` is default-deny: approves only when `interactive` (test: src/approve.rs::tests::non_interactive_denies_without_reading); a join failure, write or read error or poisoned lock denies (unchecked).
- `AppError::exit_code` is 2 for configuration errors and 1 otherwise; `main.rs` `Failure` code 2 is reserved for them (unchecked). `Deps.ledger` is the same `Arc` the provider was built with, one per process run (ADR-0011) (unchecked).
- `RunOpts.workdir` is stored as given and canonicalized by `run_task_with`; `network` defaults off; `allow_cmds` is a hazard: unconfined bash runs commands with those token prefixes without approval (unchecked). `check_db_outside` needs a canonical workdir (unchecked). Default db: `$XDG_STATE_HOME/aos/events.db`, else `$HOME/.local/state/aos/events.db`; an empty variable counts as unset (test: src/app.rs::tests::default_db_path_prefers_xdg_state_home).
- `run` checks in order and opens the log only after the path and model checks; the tool set on resume must match the logged one; `events` prints one JSON line per event (unchecked).

## `aos ui`
- Each run gets a fresh provider and ledger pair; `ProviderFactory` is called once at launch so a missing API key fails there; the live map entry is removed when the run task ends however it ends; one `GitCheckpoints` per canonical workdir is shared by all runs on it; the session list is newest first by seq-0 time, or the `Forked` time for a fork (unchecked). `UiApprover` approves only on an explicit user decision; a dropped sender denies (unchecked). `ui.rs::run` validates like `aos run` before spawning. Shutdown cancels live runs and waits up to 5 s (unchecked).
Local control page and JSON API (`crates/aos-cli/src/ui.rs`, `ui/http.rs`); contract for the page is in
[aos-ui](aos-ui.md). Same flags as `run`; launched with `--sandbox`, `--network`, `--allow-cmd`.

## Status
M2 (T-0050): `run`, `resume` and `events` are wired in `app.rs` and `main.rs`; `args.rs` holds the clap
definitions. Plain lines, no TUI (ratatui deferred). Unit tests plus tests/e2e.rs (T-0051: run, budget
stop, resume, denied bash; wiremock Anthropic, real SqliteEventLog, offline). M2 T-0052 (2026-12-01):
bubblewrap default with `--ro-path` and `--network`; `resume` takes the same flags. Config is read from
`AOS_MAX_SPEND_USD`, `AOS_MAX_REQUESTS_PER_MINUTE`, `XDG_STATE_HOME`/`HOME`; user docs in
`crates/aos-cli/README.md`.
