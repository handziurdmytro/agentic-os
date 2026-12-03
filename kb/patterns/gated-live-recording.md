---
id: gated-live-recording
type: pattern
title: Refresh fixtures from live traffic behind two switches
summary: Live API recordings are made only by a human-run example gated by --live and AOS_LLM_LIVE=1, written to target/, and copied into tests/fixtures/ after review. Never by tests or CI.
tags: [pattern, llm, fixtures, testing, cost]
related: [aos-llm-messages, aos-llm-provider, aos-llm-transport, invariants, fixture-redaction-by-shape, adr-0003-own-anthropic-client]
sources: [crates/aos-llm/examples/record_fixtures.rs, tasks/T-0032.json, crates/aos-llm/examples/record_fixtures.rs::main, crates/aos-llm/examples/record_fixtures.rs::redact, tasks/T-0015.json, tasks/reports/T-0015.md, tasks/T-0019.json, b53eae6, tasks/T-0028.json, tasks/reports/T-0028.md]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# Refresh fixtures from live traffic behind two switches

## When
Hand-written fixtures under `crates/aos-llm/tests/fixtures/` drift from the real wire format, or a
new endpoint needs a real response shape. A recording costs real money, so only the owner runs it.

## How
1. Set both switches: the `--live` argument and `AOS_LLM_LIVE=1`. The example checks them before it
   parses other arguments; with either one missing it prints the disabled line and exits 0.
2. Run `cargo run -p aos-llm --example record_fixtures -- --live`, optionally with `--out DIR`. It makes four calls on claude-haiku-5-5 at effort low with small max_tokens:
   plain text, streamed text, streamed tool_use and count_tokens. Approximate cost under $0.01.
3. Outputs go to `target/fixture-recordings/` by default. A `--out` path under `tests/fixtures/` is
   refused. Only bodies are written, never headers. Each body first passes through
   `MessagesClient::redact_key` (exact key value, any format, T-0028), then through `redact` (token shapes).
4. A human reviews every file for keys or ids the redaction missed, then copies the wanted files into
   `tests/fixtures/` by hand. Nothing in the example writes to the repository's fixtures.

## Why
- Two independent switches stop a billed run started by `cargo run --example` in CI or by an agent (I2).
- Writing to `target/` and requiring review keep keys and request or message ids out of git (I1).
- A disabled run reads neither `ANTHROPIC_API_KEY` nor the network.

## Check
- Disabled path (no network, exit 0): `env -u ANTHROPIC_API_KEY -u AOS_LLM_LIVE cargo run -q -p aos-llm --example record_fixtures -- --live | grep -q 'live recording disabled'`
- Redaction: `cargo test -p aos-llm --example record_fixtures` (tests `redact_removes_api_key`,
  `redact_replaces_ids`, `redact_is_stable_and_idempotent`, `redact_removes_unprefixed_key`, which calls `MessagesClient::redact_key`).
- The live path has not been run as of 2026-11-30 (T-0015 needs the owner's budget approval).

## Known limits
- Spend: the recorder builds its own ledger from `RECORDER_LIMIT` (`SpendLimit { cap: MicroUsd(50_000) }`, 10 requests
  per minute, $0.05), not `from_env`. Each billed call is preceded by the free count_tokens call. Test:
  `record_fixtures::tests::recorder_calls_fit_the_cap` pins the cap value and that two plain calls plus one tool call
  fit under it (T-0032). That the environment cannot raise the cap is untested (unchecked).
- Raw bodies come from `MessagesClient::{create_raw, stream_raw, count_tokens_raw}`, which validate before
  I/O (T-0019, test `raw_methods_validate_before_io`). The recorder builds its own client and never touches
  a field of another type; the bypass is closed (see [aos-llm-messages](../modules/aos-llm-messages.md)).
- Redaction is two layers: the exact key value (T-0028) and the `sk-ant-` shape. The shape layer is
  a second line of defence; the human review step still applies. A prefix glued to a preceding letter or digit is
  left unreplaced by `replace_tokens` (unchecked). History: gotcha [fixture-redaction-by-shape](../gotchas/fixture-redaction-by-shape.md) (deprecated).
