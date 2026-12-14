---
id: aos-cli
type: module
title: aos-cli
summary: Binary `aos`: run, resume, events, solve (with Jev/model judge, --distributed), worker, gateway and `aos ui`; bubblewrap default, bash Reversible when confined; composition root for Anthropic and Jev.
tags: [module, cli, sandbox]
related: [adr-0030-mcp-credential-gateway, adr-0029-distributed-attempts, aos-bus, adr-0026-parallel-nodes-in-worktrees, aos-mcp, adr-0023-mcp-client, adr-0025-credential-proxy, adr-0024-capability-enforcement, aos-librarian, aos-context, adr-0022-context-packs, aos-kernel, aos-api, aos-ui, adr-0021-request-follow-ups, aos-harness, aos-tools, aos-store, aos-model, aos-llm-provider, aos-jev, aos-verify, aos-sandbox, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0014-irreversible-tool-approval-and-sandbox-policy, adr-0015-spend-carried-across-resume, adr-0018-jev-first-for-typed-judgments, resume-sandbox-flags-not-logged]
sources: [crates/aos-cli/src/distributed.rs, crates/aos-cli/src/gateway.rs, crates/aos-cli/src/lib.rs, crates/aos-cli/src/main.rs, crates/aos-cli/src/app.rs, crates/aos-cli/src/args.rs, crates/aos-cli/src/approve.rs, crates/aos-cli/src/render.rs, crates/aos-cli/src/solve.rs, crates/aos-cli/src/stats.rs, crates/aos-cli/tests/stats.rs, crates/aos-cli/src/kbview.rs, crates/aos-cli/tests/kb.rs, crates/aos-cli/src/ui.rs, crates/aos-cli/src/mcp.rs, crates/aos-cli/tests/mcp.rs, crates/aos-cli/README.md, crates/aos-cli/Cargo.toml, crates/aos-cli/tests/e2e.rs, crates/aos-cli/tests/solve.rs, crates/aos-cli/tests/fixtures, tasks/T-0050.json, tasks/T-0051.json, tasks/T-0052.json]
status: active
confidence: verified
last_verified: 2026-12-14@ee67b28
---
# aos-cli

Responsibility: one binary `aos` that runs one agent session on one model against a workdir, logs
every event to SQLite, prints per-turn spend and remaining budget, and stops cleanly on limits.
Seam: none of its own; it is the composition root. `Deps` (`crates/aos-cli/src/app.rs::Deps`) holds
`Arc<dyn ModelProvider>`, `Arc<SpendLedger>` and `Arc<dyn Approver>`, so logic is testable without
the network.

## Depends on / used by
- aos-harness — `AgentLoop::start` / `resume`, `state::project`, `approval::Approver`, `RunOutcome`.
- aos-store — `Arc<dyn EventStore>` from `app::open_log` (`postgres://` URL or SQLite path, 2026-12-14); reads the log for `resume` and `events`.
- aos-bus — `InMemoryBus`, `JetStreamBus` behind the aos-cli feature `nats` (off by default) for distributed solve and `aos worker`.
- aos-model — `SpendLedger`, `SpendLimit::from_env`, `ModelProvider::capabilities`.
- aos-tools — the six model tools; `Bash` gets the sandbox and a confinement flag.
- aos-sandbox — `LocalSandbox` with `Confinement::Bubblewrap { extra_ro_paths }` (default) or
  `Confinement::None`; network flag from `--network`; `app::create_sandbox` passes the host cargo home
  (`$CARGO_HOME` else `$HOME/.cargo`, only if it exists) via `with_cargo_home` (2026-12-08).
- aos-llm-provider (via `aos_llm`) — named only in `main.rs`, never in `app.rs` or `args.rs`.
- aos-context, aos-kb, sha2 (2026-12-13) — `context.rs`: `DirKb` roots and the count_tokens adapter; aos-librarian (2026-12-13) — `LlmLibrarian` over the same learned KB; aos-mcp (2026-12-14) — `McpServers` in `mcp.rs`, `Gateway`, `GatewayKey`, `GatewayClient` in `gateway.rs`.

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
- Money renders as integer micro-USD only, `$D.DDDDDD` (six fraction digits); `render.rs` contains no f32/f64 (I10;
  tests `render::tests::usd_formats_with_integer_math`, `model_turn_line_shows_spend_and_remaining`,
  `unpriced_turn_says_unpriced`; T-0049). `render_event` returns `None` for kinds it does not show; `capability_denied` renders `  capability denied: <tool>: <reason cut to 200>` (test: src/render.rs::tests::capability_denied_is_shown); `truncate_chars` never splits a char and keeps at most `max` chars when `max >= 3` (unchecked).

## Request outcomes across restarts
- `GET /api/requests/{id}`: in-memory outcome only while live in this process (`ui.rs::UiState::live_outcome`), else `aos_kernel::outcome_from_events`; 404 if the first event is not `request_received`. Test: `crates/aos-cli/tests/ui.rs::request_outcome_survives_a_restart`, `unknown_request_is_404_and_list_needs_token`.
- `GET /api/requests`: newest first via `SqliteEventLog::request_sessions`; plain runs and attempt sessions excluded. Test: `crates/aos-cli/tests/ui.rs::requests_list_newest_first_and_skips_plain_sessions`.

## Known gaps (open)
- The sandbox choice (`--sandbox`, `--ro-path`, `--network`) is not written to the event log. `resume` takes the same flags again, and `main.rs` passes them to `app::resume_task_with`. Omitting them on resume uses the default `bwrap` with network off, so a session first run with `--sandbox none` or `--network` can silently resume with different confinement and bash risk. The shape of the fix is an owner decision (persist the choice in the log, or refuse resume without the flags). Verified by reading `app::resume_task_with` and `main.rs`, 2026-12-01 (T-0052). Gotcha: resume-sandbox-flags-not-logged.
- Reviewer follow-ups (T-0052, not scheduled): `RunOpts.sandbox` is redundant (`run_task_with` uses `SandboxConfig`); the library `resume_task` defaults to `SandboxChoice::None` (only tests/e2e.rs calls it) while the CLI default is bwrap; no test covers `AppError::SandboxUnavailable` (exit 2).
- `Target` (`InProcess` | `Remote { url }`, lib.rs) is unused in the crate (rg, T-0061, 2026-12-04); inferred: reserved for a remote mode over aos-api. No live run exists either: tests/e2e.rs uses wiremock (T-0051).

## Decisions (cheap to reverse)
- Approval prompt and errors go to stderr; stdout stays free for the final outcome; the blocking stdin read runs in `spawn_blocking` behind `Arc<Mutex<Io>>` — T-0049, 2026-11-30.
- `render_event` cuts tool input and error text to 200 chars (`MAX_LINE_CHARS`); only error text is also cut to its first line; the `RunEnded` detail is never cut (untested for multi-line detail) — T-0049, 2026-11-30; corrected T-0061, 2026-12-04 (the first-line cut never applied to tool input).
- clap help text lives in `#[command(about = ...)]`, `#[arg(help = ...)]` and `#[value(help = ...)]`, not in `///`, so code has no comments; `aos --help` output is unchanged (2026-12-07).
- The db-inside-workdir check canonicalizes the deepest existing ancestor, so a missing db directory is still checked, uncreated — T-0050, 2026-11-30.
- `--effort` has no default (the provider's applies) — T-0050, 2026-11-30. Default db stays `$XDG_STATE_HOME`-based for all commands — 2026-12-08 (M4 part A).
- `--sandbox` defaults to `bwrap` and `--network` defaults off; the sandbox flags are on both `run` and `resume` — T-0052, 2026-12-01.

## Contracts moved from code docs (2026-12-07)
- `approve::MAX_INPUT_CHARS` is a character count, truncation marker included; longer tool input is cut in the prompt (unchecked). `TerminalApprover` is default-deny: approves only when `interactive` (test: src/approve.rs::tests::non_interactive_denies_without_reading); a join failure, write or read error or poisoned lock denies (unchecked).
- `AppError::exit_code` is 2 for configuration errors and 1 otherwise; `main.rs` `Failure` code 2 is reserved for them (unchecked). `Deps.ledger` is the same `Arc` the provider was built with, one per process run (ADR-0011) (unchecked).
- `RunOpts.workdir` is stored as given and canonicalized by `run_task_with`; `network` defaults off; `allow_cmds` is a hazard: unconfined bash runs commands with those token prefixes without approval (unchecked). `check_db_outside` needs a canonical workdir (unchecked). Default db: `$XDG_STATE_HOME/aos/events.db`, else `$HOME/.local/state/aos/events.db`; an empty variable counts as unset (test: src/app.rs::tests::default_db_path_prefers_xdg_state_home).
- `run` checks in order and opens the log only after the path and model checks; the tool set on resume must match the logged one; `events` prints one JSON line per event (unchecked).

## `aos ui` & `aos solve`
- `aos ui` (`ui.rs`, `ui/http.rs`, contract in [aos-ui](aos-ui.md)): fresh provider+ledger per run; `ProviderFactory` checked at launch; live map cleaned on end; shared `GitCheckpoints` per canonical workdir; session list newest first; `UiApprover` denies on dropped sender; shutdown cancels live runs (5 s wait).
- `aos solve` (`solve.rs`, ADR-0018): `--judge jev|model|none` (and optional `judge` in `POST /api/solve`); defaults to `jev` when `JEV_API_KEY` is non-empty, else `model` (`claude-haiku-5-5`/low). High-risk nodes always use `claude-sonnet-5-5`/medium. `JevDecider::from_env` reads `JEV_API_KEY` at the adapter edge and shares the request `SpendLedger`. (tests: src/solve.rs::tests::judge_defaults_to_jev_only_with_a_key, tests/solve.rs::model_judge_runs_after_commands_and_is_priced, model_judge_rejection_fails_the_node)
- The low-risk judge decider is also the kernel decider (`complexity`, `next_step`) and the tool guard of
  every solve attempt (`with_guard`, threshold 0.3); `--judge none` turns all off. No `--guard` flag.
  `POST /api/solve` shares `prepare`, so it gets the same; `aos run` and `aos ui` sessions have no guard.
  (test: tests/solve.rs::model_decider_guards_attempt_tool_calls)
- `aos stats import <db>...` (`stats.rs`) copies sessions holding `attempt_recorded` from other event DBs into the main one (`--db`); present sessions are skipped, a missing source errors and is not created (test: tests/stats.rs::import_copies_routing_sessions_once, tests/stats.rs::import_refuses_a_missing_source). All commands share one default db via `db_path`. 2026-12-09 (M4 part E): the stats view assumes every tier and advisor pair is usable (no provider is built for it).
- `aos stats [--db PATH] [--json]` (`stats.rs::show`): table of buckets (kind, complexity, rung `tier/effort+advisor`, n, pass rate, mean cost USD) then per (kind, complexity) the pick of a default `StatsRouter` over an all-usable ladder with exploration off (source, expected cost, n); kinds with complexity outside 1-5 get no pick; empty db prints `no observations yet` (test: tests/stats.rs::stats_prints_buckets_and_picks_as_a_table, tests/stats.rs::stats_json_matches_the_report, tests/stats.rs::stats_on_an_empty_database_says_so). `GET /api/stats` returns the same `StatsReport`.
- `--router policy|stats` (default `stats`; optional `router` in `POST /api/solve`): `prepare` aggregates `routing_observations()` of the same db into a `StatsRouter` over the policy, so an empty db routes by policy (2026-12-09, M4 part B; test: tests/solve.rs::solve_with_an_empty_db_routes_by_policy).
- Context packs (2026-12-13, M5 part C, ADR-0022; `context.rs`): `prepare` opens `DirKb` with `<workdir>/kb` read-only when it is a directory and opens (an error goes to `Prepared.notes`, printed by `solve_with` / logged by `aos ui`, and the kb is retried without it) plus `<db dir>/kb/<project-key>` writable, created on demand; project-key = basename with chars outside `[A-Za-z0-9_-]` as `-` (`root` if empty) + `-` + first 8 hex of sha256(canonical path) (test: src/context.rs::tests::project_key_is_sanitized_basename_and_path_hash, src/context.rs::tests::workdir_kb_is_read_only_and_learned_kb_lives_in_the_state_dir, src/context.rs::tests::broken_workdir_kb_is_ignored_with_a_note, tests/solve.rs::solve_uses_a_workdir_kb_read_only_in_the_context_pack).
- `ProviderCounter` (a `TokenCounter` over `ModelProvider::count_tokens`, so the HTTP client's retry policy applies and `aos_llm` stays out of `src/` except main.rs): one item = one user message, minus a per-model baseline (`BASELINE_TEXT` `-`) counted once and cached; errors become `aos_context::Error::Count` (test: tests/context.rs::counter_subtracts_a_cached_per_model_baseline, tests/context.rs::counter_honours_the_client_retry_policy_and_reports_errors).
- `aos solve --no-context` / `context: false` in `POST /api/solve` and follow-up bodies (`#[serde(default = true)]`) leave `KernelDeps.context` None: no `context_assembled`, no kb dir (test: src/args.rs::tests::solve_parses, tests/solve.rs::no_context_logs_no_context_event, tests/ui.rs::solve_and_follow_up_bodies_default_context_on).
- Lessons (M5 part D, 2026-12-13): `context::learning` opens the KB once and returns the `PackAssembler` plus, when `SolveRunOpts.librarian`, an `LlmLibrarian` (haiku) with the low-risk judge decider (none under `--judge none`: exact-title dedup only), attached with `with_librarian`; a construction error goes to `notes`. Off with `--no-context` (no KB) or `aos solve --no-librarian` / `librarian: false` in the solve and follow-up bodies (default true). (test: src/args.rs::tests::solve_parses, tests/solve.rs::solve_records_a_lesson_in_the_learned_kb, tests/solve.rs::no_librarian_records_no_lesson, tests/ui.rs::solve_and_follow_up_bodies_default_context_on)
- 2026-12-09 (ADR-0021): `aos solve --follow-up <REQUEST> "<text>"` (flag, not a subcommand, so all solve options stay; conflicts with `--workdir`) runs `LocalKernel::follow_up` in the workdir from `aos_kernel::request_workdir` (`solve::follow_up_workdir`); output shows only the new round's plan and attempts. `POST /api/requests/{id}/message` shares `prepare` and `spawn_solve` with `/api/solve`. (test: tests/solve.rs::follow_up_continues_the_request_in_its_workdir, tests/ui.rs::follow_up_message_runs_a_new_round_of_an_ended_request)
- Grants (M6 part A, ADR-0024): `aos solve --allow-mcp SERVER/TOOL` and `--allow-net HOST` (repeatable) and `allow_mcp`/`allow_net` (`#[serde(default)]`) in the `/api/solve` and follow-up bodies go through `solve::granted` (exit 2 / HTTP 400 on a malformed value, checked before any side effect) into `SolveRunOpts.granted` -> `Prepared.granted` -> `SolveOpts.granted`; `solve_with` also prints `capability_denied` events. Not logged; `--allow-net` not enforced yet; `--allow-mcp` is (next item). (test: src/solve.rs::tests::grants_parse_mcp_tools_and_hosts, src/args.rs::tests::solve_parses, tests/ui.rs::solve_rejects_a_malformed_grant, tests/ui.rs::solve_and_follow_up_bodies_default_context_on)
- Parallel nodes (M7 part A, 2026-12-14, ADR-0026): `aos solve --parallel N` (clap range 1..=8, default 1) and `parallel` in the solve and follow-up bodies (`#[serde(default)]` 1, `solve::check_parallel` 400 before any side effect) go `SolveRunOpts.parallel` -> `Prepared.parallel` -> `SolveOpts.parallel`. `prepare` always attaches `WorktreeDeps {sandbox: the same LocalSandbox, spec: app::sandbox_spec(workdir, cfg), dir: <db dir>/worktrees}`; the factory builds tools on `AttemptEnv.root`/`sandbox` and drops the checkpointer when the root is not the workdir. Hazard: every worktree builds cargo from scratch (own target dir), so N > 1 multiplies build time and memory. (test: src/args.rs::tests::solve_parses, src/solve.rs::tests::parallel_is_checked_against_one_to_eight, tests/ui.rs::solve_and_follow_up_reject_parallel_out_of_range)
- `aos kb list|search|show|path` (`kbview.rs`, 2026-12-13, M5 part E; all take `--workdir DIR` default `.` and `--db PATH`): `KbView::open` canonicalizes the workdir, refuses a db inside it, and opens `<workdir>/kb` plus the learned KB (`context::learned_kb_dir`) as read-only `DirKb` roots, never creating the learned directory (a broken repo `kb/` is ignored with a stderr note, as in `context::open_kb`). `list [--json]` prints id, type, root (`repo` before `learned`, then id), status, last_verified, summary cut to 80 chars; `search <QUERY> [--limit 10] [--json]` prints score, id, root, summary; `show <ID>` prints `path:`, `root:`, a blank line and the file's full text, unknown id exits 2; `path` prints the learned directory. An empty KB prints `no entries (learned kb: DIR)`, one without learned entries ends with `no learned entries yet (...)`. The root of an entry comes from `DirKb::root_of`. `GET /api/kb`, `/api/kb/search`, `/api/kb/entry` return the same data (see [aos-ui](aos-ui.md)). (test: tests/kb.rs::list_prints_repo_then_learned_sorted_by_id, tests/kb.rs::list_json_carries_root_and_learned_dir, tests/kb.rs::empty_learned_kb_says_so_and_creates_nothing, tests/kb.rs::search_ranks_hits_with_their_root, tests/kb.rs::show_prints_path_and_full_markdown_and_refuses_unknown_ids, tests/kb.rs::path_prints_the_learned_dir_without_creating_it, tests/kb.rs::a_db_inside_the_workdir_is_refused)
- MCP (M6 part B, `mcp.rs`): `--mcp-config PATH` on run, resume, ui, solve; without it `aos_mcp::config::default_path` is used only if that file exists; an explicit missing or invalid file is `AppError::Mcp`, exit 2. Servers connect once per process (`main.rs`) into `SandboxConfig.mcp: McpHandle` (equality = same Arc); failed servers and skipped tools print `aos: ...` to stderr and the run continues. `app::loop_in(.., caps)` appends `mcp.tools_for(caps)` after the six built-ins: `None` for run/resume/ui runs (all tools), `Some(node caps)` from the solve factory, so a solve attempt offers only `--allow-mcp` tools and the harness approves them without the approver. `aos mcp list [--mcp-config]` prints `config:`, per server `<name>: ok, N tools` + `  <tool>  <risk>  <aos name>` or `<name>: error: ...`, then `warning:` lines; exit 1 if a server failed, 0 with no config (test: tests/mcp.rs::mcp_list_prints_server_tool_and_risk, tests/mcp.rs::mcp_list_reports_a_failed_server_and_exits_1, tests/mcp.rs::an_explicit_missing_or_invalid_config_is_a_configuration_error, tests/mcp.rs::solve_offers_only_granted_mcp_tools_and_runs_them_without_the_approver). Resume needs the same config or the tool set check refuses it.
- MCP credentials (M6 part C, ADR-0025): `mcp.rs` uses `McpServers::connect` = `EnvCredentialProxy` over the process env; `[servers.<n>.auth]` tokens never reach stdout, the event log or model requests (all text is redacted inside aos-mcp); a missing variable prints `aos: MCP server <n>: secret <VAR> is not set ...` and the run continues. aos-cli has no tracing calls (test: tests/mcp.rs::solve_keeps_an_mcp_secret_out_of_the_event_log_and_every_model_request). All of M6 together (write scope, grant, secret) is in tests/mcp.rs::m6_scenario_scopes_grants_and_secrets_hold_together.

## Distributed solve and `aos worker` (M7 part D, 2026-12-14, ADR-0029; `src/distributed.rs`)
- `--db` takes a SQLite path or a `postgres://` URL everywhere (`app::db_url`, `open_log`); output shows `app::db_label` (`postgres://***@host/db`), `check_db_outside` skips URLs, `app::state_dir` falls back to the default state dir for URLs (test: src/distributed.rs::tests::postgres_dbs_are_labelled_without_the_password_and_skip_the_workdir_check).
- `aos solve --distributed --bus <nats-url|memory> [--attempt-wait-secs 3600] [--gateway URL]` -> `solve_distributed(opts, DistributedOpts)`: `check_distributed` refuses unconfined sandboxes and `--allow-mcp` without `--gateway`; with `--gateway` and MCP grants it needs `AOS_GATEWAY_KEY` (exit 2) and adds `BusRunner::with_tokens(gateway::issuer(key, wait))`; the coordinator connects no MCP servers in this mode; `memory` spawns one in-process `Worker` per `--parallel` (tests: src/distributed.rs::tests::distributed_mcp_grants_need_a_gateway_and_a_key, src/distributed.rs::tests::worker_and_distributed_solve_flags_parse, src/distributed.rs::tests::gateway_flags_parse, src/gateway.rs::tests::issued_tokens_carry_only_mcp_grants_and_skip_jobs_without_them).
- `aos worker --bus <nats-url> [--db] [--concurrency 1..=8] [--lease-secs 60] [--name] [--judge] [--sandbox bwrap] [--ro-path] [--gateway URL]`: refuses `memory`, leases under 3 s, non-bwrap sandboxes and a gateway URL that is not http(s) without credentials; DenyAll approver; jobs dir `<state dir>/jobs`; `local_runner` clears `cfg.mcp` and, with a gateway, adds `LocalRunner::with_remote_tools(gateway::remote_tools(url))`; `app::loop_in(.., caps, env.tools)` appends them; agents get a provider per attempt on `AttemptEnv.ledger` via `LedgerProvider`; Ctrl-C stops between jobs (test: src/distributed.rs::tests::a_worker_refuses_the_memory_bus_and_an_unconfined_sandbox, src/distributed.rs::tests::a_worker_checks_its_gateway_url).
- `aos gateway [--mcp-config] [--listen 127.0.0.1:7878] [--allow-remote]` (`gateway.rs`, M7 part E, ADR-0030): non-loopback listen needs `--allow-remote`; needs `AOS_GATEWAY_KEY` and an MCP config (exit 2); connects servers once with `EnvCredentialProxy`, prints failures to stderr, the URL and tool count to stdout, serves `aos_mcp::gateway` until Ctrl-C (tests: src/gateway.rs::tests::listen_must_be_loopback_unless_remote_is_allowed, src/gateway.rs::tests::the_gateway_needs_a_key_and_a_config).
- Decision 2026-12-14: aos-cli feature `nats = ["aos-bus/nats"]`, off by default; without it a nats URL fails with a rebuild hint (test: src/distributed.rs::tests::a_build_without_nats_says_how_to_get_it). Hazard: the workspace gate does not compile aos-cli with `nats`; check with `cargo clippy -p aos-cli --features nats --all-targets`.
