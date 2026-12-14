---
id: adr-0030-mcp-credential-gateway
type: adr
title: MCP credential gateway with stateless HMAC session tokens for distributed workers
summary: aos gateway holds MCP secrets and serves granted tools over HTTP; the coordinator signs a per-attempt HMAC-SHA256 session token carried in the job; workers hold only that token.
tags: [decision, mcp, secrets, distributed, aos-mcp, aos-kernel, aos-cli]
related: [adr-0025-credential-proxy, adr-0029-distributed-attempts, adr-0023-mcp-client, adr-0024-capability-enforcement, aos-mcp, aos-kernel, aos-cli, invariants]
sources: [crates/aos-mcp/src/token.rs, crates/aos-mcp/src/gateway.rs, crates/aos-mcp/src/remote.rs, crates/aos-mcp/tests/gateway.rs, crates/aos-kernel/src/distributed.rs, crates/aos-kernel/tests/gateway.rs, crates/aos-cli/src/gateway.rs, crates/aos-cli/src/distributed.rs]
status: draft
confidence: verified
last_verified: 2026-12-14@4af5660
decision: proposed
---
# ADR-0030: MCP credential gateway

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M7 part E

## Context
ADR-0029 refused `--allow-mcp` with `--distributed`: a worker would need the MCP secrets
(ADR-0025) in its own environment. docs/ARCHITECTURE.md asks for MCP tokens behind a proxy that
takes a session-scoped token. Workers may run on other hosts and must stay secret-free.

## Decision
1. Token: stateless, `base64url(payload).base64url(mac)` (no padding), mac = HMAC-SHA256 (crate
   `hmac` 0.13 over `sha2`) of the payload bytes; payload = serde_json of `SessionClaims {request,
   node, attempt, grants, expires_at_unix}` in that field order, grants = only `Mcp` caps, sorted
   by (server, tool), deduplicated, so the encoding is stable
   (test: crates/aos-mcp/src/token.rs::tests::canonical_encoding_is_stable).
   Verify: length <= 16 KiB, two parts, base64 decode, constant-time `verify_slice`, then parse,
   then `now >= expires_at_unix` = expired
   (test: crates/aos-mcp/src/token.rs::tests::tampered_payload_or_mac_and_other_keys_are_refused, crates/aos-mcp/src/token.rs::tests::expired_tokens_are_refused_at_the_expiry_second).
2. Key: env `AOS_GATEWAY_KEY` (raw bytes, >= 32, refused otherwise), read only by `aos gateway` and
   the coordinator (`aos solve --distributed --gateway`); never by workers. `GatewayKey` has a
   redacted Debug and no Serialize (test: crates/aos-mcp/src/token.rs::tests::short_or_missing_keys_are_refused_and_debug_hides_the_key).
3. Issue: `BusRunner::with_tokens(TokenIssuer)` sets `AttemptJob.mcp_token` just before publishing;
   aos-cli's issuer returns None for a job without Mcp grants, else a token with TTL =
   `--attempt-wait-secs`. No refresh and no revocation list in M7: a token dies with its TTL.
4. Gateway (`aos gateway`, `aos_mcp::gateway`): axum, plain HTTP, loopback unless `--allow-remote`
   (TLS is out of scope; use a TLS proxy). `GET /v1/tools` lists only granted tools with name,
   description, schema and risk; `POST /v1/call {server, tool, input, call_id}` checks the token,
   then the grant (403), then the tool (404), calls it through the in-process client with the
   server's timeout and returns the already-redacted `{content, is_error}`. 401 for a missing,
   forged or expired token, body never echoes it; body cap 1 MiB (413). Logs: server, tool,
   call_id, request, node, is_error; never headers, inputs or outputs
   (test: crates/aos-mcp/tests/gateway.rs::bad_and_expired_tokens_are_401_and_never_echoed, crates/aos-mcp/tests/gateway.rs::a_body_over_one_mib_is_refused).
5. Worker: `RemoteMcpTool` implements `aos_tools::Tool` with `capability() = Mcp{server, tool}`,
   so the harness grant auto-approval (ADR-0024) is unchanged; tools are listed once per attempt
   through `LocalRunner::with_remote_tools`, passed to the agent factory as `AttemptEnv.tools`.
   A job with a token and no gateway fails the attempt (`NO_GATEWAY`)
   (test: crates/aos-kernel/tests/gateway.rs::a_job_with_a_token_fails_on_a_worker_without_a_gateway).
6. The token is allowed on the bus (inside the job) and nowhere else: not in events, attempt
   reports or model requests; `SessionToken` Debug prints `[redacted]`
   (test: crates/aos-kernel/tests/gateway.rs::a_distributed_node_calls_a_granted_mcp_tool_through_the_gateway).

## Alternatives
- A token store with revocation in the shared database: revocable, but the gateway would need the
  event store and a write per attempt; deferred until a leaked-token scenario matters.
- JWT library: more surface (algorithm negotiation) for one fixed algorithm.
- Workers holding MCP secrets: rejected, a worker host is the least trusted part.
- mTLS between worker and gateway: needs a PKI; TLS proxy covers transport for M7.

## Consequences
- A stolen token lets its holder call only the granted tools until it expires (up to
  `--attempt-wait-secs`, default 1 hour); there is no per-token rate limit or concurrency cap.
- The `call_id` is for log correlation only; the gateway does not deduplicate retried calls.
- Coordinator and gateway must share the key out of band; rotating it invalidates every token.

## Revisit when
- Tokens must be revoked early, attempts outlive the wait, or the gateway faces untrusted networks.
