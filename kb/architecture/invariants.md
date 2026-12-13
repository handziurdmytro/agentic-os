---
id: invariants
type: architecture
title: System invariants
summary: What must always hold in AOS (secrets, tests offline, serde forward-compat, errors, deps, event log, model switching, scopes, money) and how each is checked.
tags: [invariants, security, architecture]
related: [overview, adr-0025-credential-proxy, aos-llm-transport, adr-0002-event-log-source-of-truth, adr-0003-own-anthropic-client, adr-0004-routing-ladder, adr-0009-provider-neutral-model-seam, adr-0011-per-run-spend-ledger, adr-0016-comments-for-agents, comment-lint-blind-spots]
sources: [CLAUDE.md, crates/aos-mcp/src/secret.rs, Cargo.toml, crates/aos-core/src/event.rs, crates/aos-core/src/budget.rs, crates/aos-llm/src/messages.rs, crates/aos-llm/src/provider.rs, .claude/hooks/scope-guard.sh, .claude/hooks/impl-stop.sh, .claude/rules/rust.md, scripts/check.sh, scripts/comment-lint.sh]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# System invariants

Each invariant names how it is checked today. "review" means only aos-reviewer checks it — a
candidate for automation.

| # | Invariant | Check |
|---|---|---|
| I1 | Each provider key is read only from its own env var (`ANTHROPIC_API_KEY` in aos-llm, others in their adapter, ADR-0009) and never appears in code, logs, tests, kb/, commits or sandboxes. | review; tests `transport::tests::api_key_debug_is_redacted`, `client_debug_has_no_key`, `error_display_never_contains_key` (T-0011). MCP server tokens (ADR-0025): named in `[servers.<n>.auth]`, resolved by aos-mcp's `CredentialProxy`, sent only as an HTTP header or stdio child env, and every server text is redacted before leaving aos-mcp; tests `crates/aos-mcp/tests/http.rs::http_auth_header_is_sent_on_every_request_and_echoes_are_redacted`, `crates/aos-mcp/tests/stdio.rs::stdio_secret_reaches_the_child_env_and_every_echo_is_redacted`, `crates/aos-cli/tests/mcp.rs::solve_keeps_an_mcp_secret_out_of_the_event_log_and_every_model_request` |
| I2 | Tests never call the real API: wiremock + recorded fixtures. Live calls only in `examples/` behind an explicit flag. | review; `examples/record_fixtures.rs::main` two-switch gate (pattern gated-live-recording, T-0015); test `record_fixtures::tests::redact_removes_api_key`; exact-value redaction `transport::tests::redact_key_replaces_exact_value` (T-0028) |
| I3 | Unknown API fields and enum variants deserialize (`#[serde(other)]` or raw `Value`); `deny_unknown_fields` is forbidden on wire types. | unit tests per wire type; events: `crates/aos-core/src/event.rs::tests::unknown_event_kind_deserializes` |
| I4 | No `unwrap`/`expect`/`panic!` outside tests and binaries; typed `thiserror` errors. | `clippy::{unwrap_used, expect_used, panic}` = deny in root `Cargo.toml` |
| I5 | Public cross-crate types are `Serialize + Deserialize` (error enums exempt). Comments are for agents only: no `//`, `//!` or trailing or block comment in `crates/`; a `///` states only an invariant, contract, unit or hazard; each invariant ends with `(test: <path>::<name>)` or `(unchecked)`, where `(unchecked)` = no test cited, not proof of absence (ADR-0016). | `scripts/comment-lint.sh` (plain, `//!` and block comments; `(test:)` refs must resolve; blind spots in gotcha comment-lint-blind-spots); aos-reviewer item 5 judges content; `check.sh` runs the lint first, before fmt (since T-0065); its self-test runs under `--all`. Serde derive: review (unchecked). |
| I6 | Dependencies point toward aos-core; no cycles; aos-core has no I/O and no async runtime. | cargo rejects cycles; aos-core deps are serde, serde_json, thiserror only |
| I7 | The event log is append-only, `seq` gap-free per session; all state is a projection of it. | `crates/aos-store/src/lib.rs::check_batch` (shared rules) and `EventLog` contract; test: `crates/aos-store/src/memory.rs::tests`; SQLite tests in T-0039 |
| I8 | A node conversation runs on one model with fixed tools and fixed top-level effort; escalation = fresh session with the failure reason. | `crates/aos-core/src/model.rs::ModelChoice` contract; harness tests from M2 |
| I9 | Deterministic before probabilistic: a check that can be a command is a command. | verifier runs commands before any judge (aos-verify); review |
| I10 | Money is integer micro-USD (`aos_core::MicroUsd`), never floating point. Per-run spend cap (ADR-0011, accepted 2026-11-30): `AOS_MAX_SPEND_USD` (default 5.00, no unlimited value) refuses a billed send before I/O when its worst case would exceed the cap. Enforced on every Messages path: `MessagesClient` and `AnthropicProvider` take `Arc<SpendLedger>` (no ledger-free constructor), and each billed call runs count_tokens (free, unguarded), then reserves `worst_case` before the POST (test: `crates/aos-llm/tests/messages.rs::over_cap_request_sends_nothing`, `create_settles_to_actual_cost`; T-0032). `BatchClient` (T-0033) reserves the sum of batch-price worst cases once before its POST and never settles it (results are not reconciled), so the full sum stays charged. `MessagesClient::stream` settles on `message_stop` after a usage-carrying `message_delta`, and keeps the full reservation after any error, failed merge, early drop or stream without `message_stop` (T-0034; tests `stream_settles_on_message_stop`, `stream_error_keeps_reservation`, `stream_dropped_early_keeps_reservation`, `err_item_then_stop_keeps_reservation`); `stream_raw`, advisor requests and `BatchClient` keep the full reservation. Type and cost tests: `crates/aos-llm/src/cost.rs` has no f32/f64; `cost::tests::*` (T-0008); ledger: `crates/aos-model/src/spend.rs::tests::*` (T-0029); worst-case bound: `cost::tests::worst_case_bounds_every_usage_split` (T-0031), more than one advisor refused by `cost::tests::worst_case_refuses_two_advisors` (T-0035, see gotcha `worst-case-multi-advisor-underbound`). |
| I11 | Writes stay inside the active card's scope (dev harness). | `.claude/hooks/scope-guard.sh`, `.claude/hooks/impl-stop.sh`; `scripts/test-hooks.sh` |
| I12 | Haiku prompts stay ≤90k tokens (price ×5 above 100k); budgets use count_tokens, not characters. | aos-context (M5), router (M4) |
| I13 | No `unsafe` without an ADR. | `unsafe_code = "forbid"` in `[workspace.lints.rust]` |
| I14 | `scripts/check.sh` passes on every commit. | `scripts/check.sh`; implementer Stop hook runs the card's verify |
