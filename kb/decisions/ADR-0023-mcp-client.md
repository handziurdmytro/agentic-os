---
id: adr-0023-mcp-client
type: adr
title: Own minimal MCP client instead of rmcp
summary: aos-mcp speaks MCP itself (JSON-RPC over stdio and streamable HTTP, protocol 2025-11-25): rmcp 3.13 fails a whole tools/call on an unknown content type and pulls a large, fast-moving tree.
tags: [decision, mcp, aos-mcp, dependencies, forward-compat]
related: [aos-mcp, aos-tools, adr-0024-capability-enforcement, adr-0008-own-sse-parser, adr-0003-own-anthropic-client, forward-compatible-serde]
sources: [crates/aos-mcp/src/client.rs, crates/aos-mcp/src/transport.rs, crates/aos-mcp/src/sse.rs, crates/aos-mcp/Cargo.toml, docs/ARCHITECTURE.md, https://crates.io/crates/rmcp/3.13.0]
status: active
confidence: verified
last_verified: 2026-12-14@6f9c0cc
decision: proposed
---
# ADR-0023: Own minimal MCP client instead of rmcp

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M6 part B

## Context
M6 adds MCP server tools to AOS. docs/ARCHITECTURE.md named rmcp, the official Rust SDK. Checked on
2026-12-14 (`cargo info rmcp`, source of rmcp 3.13.0): it offers a client over a child process
(`transport-child-process`) and streamable HTTP on reqwest 0.13 (`transport-streamable-http-client-reqwest`),
matching our tokio and reqwest; latest protocol 2026-07-28 (stateless, no `initialize`), with
2025-11-25 as the newest version that still has the handshake. But:
- `rmcp::model::ContentBlock` is a closed enum (text, image, audio, resource, resource_link) with no
  unknown variant, so one content item of a newer type makes the whole `tools/call` result fail to
  deserialize. That breaks invariant I3 (unknown wire variants must deserialize).
- The client features pull process-wrap, jiff, indexmap, unicode-normalization,
  unicode-general-category, tokio-util, tokio-stream, sse-stream, http, base64 and more; the crate is
  on its third major version, so upgrades are churn.
- AOS needs three methods (`initialize` + `notifications/initialized`, `tools/list` with
  pagination, `tools/call`) and test servers that we control anyway.

## Decision
1. aos-mcp implements a minimal JSON-RPC 2.0 client: stdio with newline-delimited JSON and
   streamable HTTP (POST; JSON or SSE response, session id header, protocol version header).
2. It sends `initialize` with protocol 2025-11-25 and keeps whatever version the server answers.
3. Every response is handled as `serde_json::Value`; content items are rendered by their `type`
   string, unknown ones as `[<type> content omitted]`.
4. SSE parsing is a 40-line parser in aos-mcp (aos-llm's is private and is the Anthropic adapter,
   ADR-0008, so no edge to it).
5. Server-to-client features (sampling, roots, elicitation) are not offered: pings are answered,
   other requests get -32601.

## Consequences
- Easier: forward-compatible by construction; dependencies limited to reqwest, tokio, toml,
  futures-util already in the tree (toml is new); tests run against a bash fake server and wiremock.
- Harder: we own protocol drift. Servers that accept only the stateless 2026-07-28 protocol and
  reject `initialize` will fail to connect (shown as a server error, never a crash).
- Not supported: OAuth (part C credential proxy), HTTP GET listening streams and resumption,
  `tools/list_changed`, progress, reconnects after a stdio server exits.
- Must hold: a server failure or timeout is an is_error tool result, never an AOS error
  (crates/aos-mcp/tests/stdio.rs::server_exit_mid_call_is_an_error_result_and_stays_one,
  crates/aos-mcp/tests/stdio.rs::timeout_is_an_error_result).

## Alternatives considered
- rmcp with `transport-child-process` + `transport-streamable-http-client-reqwest`: rejected for the
  closed `ContentBlock` (I3) and dependency weight; raw-`Value` calls through rmcp's peer would still
  drag the typed models and the tree.
- Implement the stateless 2026-07-28 protocol first: fewer servers speak it today; can be added as a
  second handshake mode.

## Revisit when
- rmcp gains an unknown content variant (or raw results) and AOS needs sampling, elicitation, OAuth
  or the stateless protocol; or more than one server in the owner's config needs 2026-07-28 only.
