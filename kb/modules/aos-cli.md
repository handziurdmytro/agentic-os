---
id: aos-cli
type: module
title: aos-cli
summary: Terminal client (ratatui): submit a request, watch the graph and per-node spend live, inspect events; in-process kernel or remote aos-api.
tags: [module, cli]
related: [aos-kernel, aos-api, aos-harness, aos-tools, adr-0014-irreversible-tool-approval-and-sandbox-policy]
sources: [crates/aos-cli/src/lib.rs, crates/aos-cli/src/approve.rs, crates/aos-cli/src/render.rs, crates/aos-cli/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-11-30@9a1d002
---
# aos-cli

Seam: binary `aos-cli`; lib `Target` — `crates/aos-cli/src/lib.rs`.
Lib modules (M2, T-0049): `approve` (terminal approver), `render` (event and spend lines).

## Depends on
- aos-core — types (`MicroUsd`, `Event`, `RunOutcome` fields)
- aos-kernel — in-process mode
- aos-harness — `approval::Approver` seam and `RunOutcome`, implemented/consumed by `approve` and `render`
- aos-tools — `Risk` (used for the approval prompt)

## Invariants
- Never prints the API key (I1) (check: review)
- Irreversible tool calls need an explicit `y`/`yes`; there is no auto-approve flag. Non-interactive
  (stdin or stderr not a TTY) denies without reading stdin or printing a prompt. Only `y`/`yes`
  (trimmed, case-insensitive) allows; EOF, read error, write error or a panicked read denies
  (ADR-0014; tests `approve::tests::non_interactive_denies_without_reading`, `yes_allows`,
  `other_answers_deny`, `eof_denies`; T-0049).
- Money renders as integer micro-USD only, `$D.DDDDDD`; `render.rs` contains no f32/f64 (I10;
  tests `render::tests::usd_formats_with_integer_math`, `model_turn_line_shows_spend_and_remaining`,
  `unpriced_turn_says_unpriced`; T-0049).

## Decisions (cheap to reverse)
- Approval prompt and errors go to stderr; stdout stays free for the final outcome — T-0049, 2026-11-30.
- Blocking stdin read runs in `spawn_blocking` behind `Arc<Mutex<Io>>` — T-0049, 2026-11-30.
- Tool text in `render_event` is cut to its first line and 200 chars; a `RunEnded` detail is shown whole
  (no cut specified; untested for multi-line detail) — T-0049, 2026-11-30.

## Status
M0: Target + stub main (exits 2; `crates/aos-cli/src/main.rs`). M2: `approve` and `render` exist in the
lib with unit tests; not yet wired into a binary command (card T-0050). TUI not started.
