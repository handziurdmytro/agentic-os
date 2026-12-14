---
id: aos-mcp
type: module
title: aos-mcp
summary: Own MCP client (JSON-RPC over stdio or streamable HTTP, protocol 2025-11-25); tools as mcp__<server>__<tool>; TOML config, capability filter, credential proxy, HTTP gateway with session tokens.
tags: [module, mcp, tools, capabilities]
related: [adr-0030-mcp-credential-gateway, adr-0023-mcp-client, adr-0024-capability-enforcement, adr-0025-credential-proxy, aos-tools, aos-harness, aos-cli, aos-core, forward-compatible-serde, adr-0008-own-sse-parser]
sources: [crates/aos-mcp/src/lib.rs, crates/aos-mcp/src/config.rs, crates/aos-mcp/src/secret.rs, crates/aos-mcp/src/client.rs, crates/aos-mcp/src/transport.rs, crates/aos-mcp/src/sse.rs, crates/aos-mcp/src/tool.rs, crates/aos-mcp/src/servers.rs, crates/aos-mcp/src/token.rs, crates/aos-mcp/src/gateway.rs, crates/aos-mcp/src/remote.rs, crates/aos-mcp/tests/gateway.rs, crates/aos-mcp/tests/stdio.rs, crates/aos-mcp/tests/http.rs, crates/aos-mcp/tests/fixtures/fake_server.sh, crates/aos-mcp/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-14@cee1dd4
---
# aos-mcp

Seam: `CredentialProxy` (`src/secret.rs`, ADR-0025); `McpTool` implements `aos_tools::Tool`. Entry
points: `McpConfig::load`, `McpServers::connect` / `connect_with(config, &dyn CredentialProxy)`, `McpServers::tools_for` (`src/servers.rs`), `McpClient` (`src/client.rs`).

## Depends on
- aos-core (`Capability::Mcp`, `allows_mcp`, `BoxFuture`), aos-tools (`Tool`, `ToolSpec`, `Risk`) (2026-12-14)
- toml, reqwest + futures-util (HTTP), tokio process/io-util (stdio), no rmcp (ADR-0023); hmac 0.13 +
  sha2 + base64 0.22 (tokens), axum + tokio net (gateway) (2026-12-14)
- Used by: aos-cli (composition root; `src/mcp.rs`, `src/gateway.rs`); aos-kernel tests (dev).

## Config (`config.rs`, owner file, not a wire type, so unknown keys are rejected)
- `[servers.<name>]` with `command` + `args` + `env` (variable names) + `cwd`, or `url`; plus
  `trust_read_only_hint` (default false) and `timeout_secs` (default 60, 1..=3600). Name matches
  `^[a-zA-Z0-9_-]{1,32}$`; exactly one of command/url; args/env/cwd only with a command; url http(s);
  env names `^[A-Za-z_][A-Za-z0-9_]*$`; `ANTHROPIC_API_KEY` and `JEV_API_KEY` are refused in `env`
  (test: src/config.rs::tests::invalid_configs_are_rejected, src/config.rs::tests::parses_stdio_and_http_servers_with_defaults).
- `[servers.<name>.auth]` (ADR-0025): url -> `token_env` (required), `header` (default
  `Authorization`, not one aos sets itself), `scheme` (default `Bearer`, `""` = bare token, one
  printable word); command -> `secret_env = [..]`. Names `^[A-Z_][A-Z0-9_]*$`, provider keys refused,
  a name in both `env` and `secret_env` or twice is refused (test: src/config.rs::tests::invalid_auth_is_rejected_with_the_reason, src/config.rs::tests::auth_parses_with_defaults_for_both_kinds).
- `default_path`: `$XDG_CONFIG_HOME/aos/mcp.toml`, else `$HOME/.config/aos/mcp.toml` (test: src/config.rs::tests::default_path_prefers_xdg_config_home).

## Credentials (`secret.rs`, M6 part C)
- `McpClient::connect_with` resolves `Endpoint::secret_vars()` once through the proxy (no call when
  empty); `EnvCredentialProxy::default()` reads the process env, `from_lookup` injects a lookup.
  Missing var -> `Error::Secret` naming server and variable, only that server fails; a value under
  `MIN_SECRET_BYTES` (8) is refused (test: tests/stdio.rs::stdio_missing_or_short_secret_fails_only_that_server, tests/http.rs::http_missing_token_fails_the_connect_naming_only_the_variable, src/secret.rs::tests::env_proxy_names_a_missing_variable_without_values).
- `SecretValue` / `Secrets` Debug and Display print `[redacted]` / var names; no Serialize (test: src/secret.rs::tests::short_secrets_are_refused_and_debug_hides_values).
- `Secrets::redact`: raw, JSON-escaped, percent-encoded and base64 (incl. embedded alignments) forms
  -> `[redacted:<VAR>]`, longest first (test: src/secret.rs::tests::redacts_raw_json_url_and_base64_forms).
  Applied to every listed tool value (`redact_value`, keys too), results (before the 64 KiB cap),
  JSON-RPC/HTTP error text (before the 2000-char cut) and connect/list errors (test: tests/stdio.rs::stdio_secret_reaches_the_child_env_and_every_echo_is_redacted, tests/http.rs::http_auth_header_is_sent_on_every_request_and_echoes_are_redacted).
  Hazard: other transformations of the token (hex, hashing, splitting) are not caught (unchecked).
- `McpTool::execute` refuses a call when `ToolContext.caps` is `Some` and does not `allows_mcp` it,
  before any I/O: is_error `... is not granted to this task node; nothing was sent` (test: tests/http.rs::ungranted_call_is_refused_before_any_request, tests/stdio.rs::ungranted_call_is_refused_by_the_tool_itself).

## Client contracts
- Handshake: `initialize` (2025-11-25, clientInfo `aos`); the answered version is sent as
  `MCP-Protocol-Version` on HTTP; then `notifications/initialized`; numeric ids from 1 per client.
- `list_tools` follows `nextCursor` up to 100 pages (repeat = error), once at connect; `tools/list_changed` ignored (test: tests/stdio.rs::lists_tools_across_pages_and_skips_unmappable_ones, tests/http.rs::http_json_responses_round_trip).
- `call_tool` never returns `Err`: JSON-RPC error -> is_error `MCP tool <s>/<t>: error <code>: <msg>`
  (message cut to 2000 chars); timeout -> `timed out after N s; the call may or may not have taken
  effect` and a `notifications/cancelled`; dead stdio server -> `the MCP server exited; ...`, and
  every later call on that server too (no reconnect) (test: tests/stdio.rs::is_error_results_and_rpc_errors_are_tool_errors, tests/stdio.rs::server_exit_mid_call_is_an_error_result_and_stays_one, tests/stdio.rs::timeout_is_an_error_result).
- `render_result`: `text` items joined with `\n`; any other item `[<type> content omitted]`, item
  without type `[unknown content omitted]`; no content but `structuredContent` -> its JSON; empty ->
  `(empty result)`; `isError: true` (bool only) sets is_error; capped at 64 KiB on a char boundary
  with `[output truncated: N of M bytes shown]` (test: src/client.rs::tests::text_is_joined_and_other_content_is_summarized, src/client.rs::tests::output_is_capped_on_a_char_boundary, tests/stdio.rs::long_output_is_capped_with_a_marker).
- Forward compatibility: responses are raw `serde_json::Value`; `ToolInfo` ignores unknown fields; a
  tool entry that does not parse is skipped with a warning (serde `classify()` only, no value
  text), never failing the server (test: tests/stdio.rs::lists_tools_across_pages_and_skips_unmappable_ones).

## Transports (`transport.rs`)
- stdio: newline-delimited JSON. The child gets `env_clear()` plus only the listed names copied
  from the parent (unset names are skipped) plus the proxy's `secret_env` values, stderr to /dev/null, `kill_on_drop`. A reader task
  routes responses by numeric id; server pings get `{}`; other server requests get -32601;
  notifications and non-JSON stdout lines are ignored; a line over 16 MiB closes the connection
  (test: tests/stdio.rs::env_is_cleared_except_listed_names, tests/stdio.rs::call_renders_text_and_summarizes_other_content).
  Hazard: `PATH` is not passed unless listed; the program itself is resolved with the parent's PATH.
  Hazard: only the direct child is killed on drop; grandchildren (e.g. `npx` workers) may survive (unchecked).
- streamable HTTP: one POST per message, `Accept: application/json, text/event-stream`, redirects off,
  `Mcp-Session-Id` from any response is sent back on later requests. 202/no id = notification;
  non-2xx -> `HTTP <status>` or `HTTP <status>: <body>` (first 64 KiB read, redacted, cut); the auth
  header (sensitive `HeaderValue`) goes on every POST; JSON body (object or batch) or SSE stream read until the event with the
  request id; bodies and SSE events over 16 MiB are errors. No GET listening stream, no resumption
  (test: tests/http.rs::http_sse_responses_round_trip, tests/http.rs::http_errors_become_tool_errors_and_failed_connects_are_errors).
- `sse.rs` is a 40-line parser (data lines, CRLF, comments ignored), chunking-invariant (test: src/sse.rs::tests::events_survive_any_chunking_and_ignore_other_fields). aos-llm's parser is not exposed and aos-mcp must not depend on the Anthropic adapter.

## Tools (`tool.rs`, `servers.rs`)
- Name `mcp__<server>__<tool>`; a tool name with chars outside `[A-Za-z0-9_-]` or a total over 64
  chars is skipped with a warning; a name already taken (e.g. server `x` tool `y__z` vs server
  `x__y` tool `z`) keeps the first in server-name order, later ones are skipped with a warning
  (test: src/tool.rs::tests::names_map_only_when_valid_and_short_enough, tests/stdio.rs::colliding_names_keep_the_first_server_in_name_order).
- Spec: description from the server cut to 4096 chars; `inputSchema` passed through (non-object ->
  `{"type":"object"}`); `strict: false`, so aos-llm sends no `strict` and the schema is never run
  through `check_strict_schema`.
- Risk: `Irreversible`; `ReadOnly` only when `trust_read_only_hint` and `annotations.readOnlyHint ==
  true`. `write_targets` is the trait default: `Exact([])` for ReadOnly, else `Unknown`.
  `capability()` = `Mcp { server, tool }` (test: src/tool.rs::tests::read_only_only_with_trust_and_a_true_hint, tests/stdio.rs::risk_follows_read_only_hint_only_when_trusted).
- `McpServers::connect` connects all servers concurrently; a failure is a `ServerStatus.error`, the
  others still load (test: tests/stdio.rs::a_failed_server_is_reported_and_others_still_load).
- `tools_for(None)` = every mapped tool (aos run, aos ui runs); `tools_for(Some(caps))` = only tools
  with `caps.allows_mcp(server, tool)` (solve attempts); order is stable, so a node's ToolSet is
  fixed (test: tests/stdio.rs::capability_filter_keeps_only_granted_tools).

## Gateway (M7 part E, 2026-12-14, ADR-0030; `token.rs`, `gateway.rs`, `remote.rs`)
- `GatewayKey` (env `AOS_GATEWAY_KEY`, >= 32 bytes, Debug redacted): `base64url(claims).base64url(hmac-sha256)`;
  claims keep only Mcp grants, sorted, deduped; verify: <= 16 KiB, constant-time MAC, parse,
  `now >= expires_at_unix` = expired (tests: src/token.rs::tests::tampered_payload_or_mac_and_other_keys_are_refused, src/token.rs::tests::canonical_encoding_is_stable).
- `Gateway::new(key, servers).router()`, `gateway::serve`: `GET /v1/tools` (granted `RemoteToolSpec`s);
  `POST /v1/call` -> 401 token / 400 body / 403 grant / 404 tool / 200 `{content, is_error}` via
  `McpTool::call` (redacted, server timeout); 1 MiB cap -> 413; `{error}` bodies never echo the token
  (tests: tests/gateway.rs::a_granted_call_returns_the_redacted_result_and_others_are_403, tests/gateway.rs::bad_and_expired_tokens_are_401_and_never_echoed, tests/gateway.rs::a_body_over_one_mib_is_refused).
- `GatewayClient` (http(s) without credentials, sensitive header, no redirects, total timeout 3630 s)
  -> `RemoteMcpTool`: McpTool name rule, unknown risk = Irreversible, `strict: false`, capability Mcp.
  Never Err: connect failure `...; nothing was sent`; transport, 5xx, unreadable 200 `...; the call
  may or may not have taken effect`; 401/403 with the reason (tests: tests/gateway.rs::remote_tools_mirror_the_grants_and_call_through_the_gateway, tests/gateway.rs::remote_errors_map_to_tool_errors_with_the_reason).
  Hazard: `call_id` (`<pid>-<n>`) is for logs only; retried calls are not deduplicated (unchecked).

## Testing notes
- Fake stdio server `tests/fixtures/fake_server.sh` (`bash <script> <extra tool>`; reused by aos-cli
  and aos-kernel tests via `CARGO_MANIFEST_DIR/../aos-mcp/...`) relies on serde_json's sorted keys,
  so test arguments must not contain a `name` key. HTTP tests: wiremock echoing the request id.

## Open
- No OAuth or MCP token refresh; gateway session tokens have no refresh or revocation (ADR-0030).
- Descriptions and outputs are untrusted; the harness guard checks `mcp__*` outputs, not descriptions.
