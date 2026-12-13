---
id: adr-0025-credential-proxy
type: adr
title: MCP credentials through a proxy at the transport edge
summary: MCP tokens are named in config, resolved once per connect by a CredentialProxy, sent only as an HTTP header or stdio child env; all server text leaving aos-mcp is redacted.
tags: [decision, mcp, aos-mcp, secrets, security, aos-tools, aos-harness]
related: [aos-mcp, adr-0023-mcp-client, adr-0024-capability-enforcement, invariants, adr-0007-boxfuture-trait-seams, aos-tools, aos-harness, aos-cli]
sources: [crates/aos-mcp/src/secret.rs, crates/aos-mcp/src/config.rs::AuthConfig, crates/aos-mcp/src/client.rs::McpClient, crates/aos-mcp/src/transport.rs, crates/aos-mcp/src/tool.rs, crates/aos-tools/src/lib.rs::ToolContext, crates/aos-harness/src/agent.rs, crates/aos-mcp/tests/http.rs, crates/aos-mcp/tests/stdio.rs, crates/aos-cli/tests/mcp.rs]
status: active
confidence: verified
last_verified: 2026-12-14@cee1dd4
decision: proposed
---
# ADR-0025: MCP credentials through a proxy at the transport edge

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M6 part C

## Context
Part B (ADR-0023) gave HTTP servers no auth and copied stdio `env` values as is. Real servers
(GitHub, hosted MCP) need a token. Invariant I1 says a key is read only from its own env var at the
edge and never appears in logs, the event log, kb, sandboxes or the model's context. A server can
echo its token back (401 bodies, tool results, descriptions, schemas), so injecting it is not
enough: whatever the server sends must be scrubbed before aos-mcp hands it to the harness.

## Decision
1. Config names variables, never values: `[servers.<n>.auth]` with `token_env` + `header` (default
   `Authorization`) + `scheme` (default `Bearer`, empty = bare token) for a url, `secret_env = [..]`
   for a command. Names match `^[A-Z_][A-Z0-9_]*$`; provider keys and a name also in plain `env`
   are refused (test: crates/aos-mcp/src/config.rs::tests::invalid_auth_is_rejected_with_the_reason).
2. Seam `CredentialProxy::resolve(server, vars) -> BoxFuture<Result<Secrets>>` (dyn-compatible,
   ADR-0007), called once per connect. `EnvCredentialProxy` reads the process env (or an injected
   lookup in tests). A missing variable fails only that server, naming the variable; a value under
   8 bytes is refused because redacting it would over-redact (test: crates/aos-mcp/tests/stdio.rs::stdio_missing_or_short_secret_fails_only_that_server, crates/aos-mcp/tests/http.rs::http_missing_token_fails_the_connect_naming_only_the_variable).
3. `Secrets` holds `SecretValue`s whose Debug and Display print `[redacted]`; neither derives
   Serialize; the value is readable only inside aos-mcp. The HTTP header value is marked sensitive.
4. Injection happens only in `transport.rs`: the header on every POST, the stdio values added after
   `env_clear()` (test: crates/aos-mcp/tests/http.rs::http_auth_header_is_sent_on_every_request_and_echoes_are_redacted, crates/aos-mcp/tests/stdio.rs::stdio_secret_reaches_the_child_env_and_every_echo_is_redacted).
5. `Secrets::redact` replaces raw, JSON-escaped, percent-encoded (upper/lower hex, form) and base64
   (standard and URL-safe, padded, plus the three alignments inside a larger blob) forms with
   `[redacted:<VAR>]`, longest pattern first. Applied to tool results, JSON-RPC and HTTP error text
   (redact first, cut after), connect and list errors, and every listed tool value (name,
   description, schema) (test: crates/aos-mcp/src/secret.rs::tests::redacts_raw_json_url_and_base64_forms).
6. Defence in depth: `ToolContext.caps` (set by `AgentLoop::with_capabilities`) lets `McpTool`
   refuse an ungranted call before any I/O, behind the harness filter (test: crates/aos-mcp/tests/http.rs::ungranted_call_is_refused_before_any_request).

## Consequences
- Easier: tokens reach only the server; an end-to-end solve keeps the token out of the SQLite log,
  stdout and every model request (test: crates/aos-cli/tests/mcp.rs::solve_keeps_an_mcp_secret_out_of_the_event_log_and_every_model_request).
- Harder: redaction is substring based; a server that transforms the token otherwise (hashing,
  hex, splitting, other encodings) is not caught. Values stay in memory unzeroized for the process.
- Not covered: OAuth flows, token refresh (a token is resolved once per connect), stdio servers
  that read files for credentials.

## Alternatives considered
- Pass tokens through plain `env`: rejected, no redaction and the value is indistinguishable from
  ordinary config.
- Redact in the harness: rejected as the only layer, because aos-mcp errors and descriptions reach
  stderr and the model before the harness sees tool output; the harness guard stays a second layer.

## Note for M7
A distributed variant (vault-backed proxy handing out short-lived session tokens to remote workers,
so the worker never holds the long-lived token) implements the same `CredentialProxy` seam; not
built now.

## Revisit when
- MCP OAuth is needed, a server needs token refresh, or workers run on other hosts (M7).
