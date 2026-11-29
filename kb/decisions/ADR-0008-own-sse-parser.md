---
id: adr-0008-own-sse-parser
type: adr
title: Own SSE parser instead of reqwest-eventsource
summary: aos-llm parses SSE itself over reqwest's byte stream, because an auto-reconnecting EventSource could silently re-POST a billed Messages request.
tags: [decision, aos-llm, streaming, sse]
related: [adr-0003-own-anthropic-client, aos-llm]
sources: [tasks/T-0001.json, tasks/T-0003.json, docs/ARCHITECTURE.md]
status: active
confidence: inferred
last_verified: 2026-11-29@0000000
decision: accepted
---
# ADR-0008: Own SSE parser instead of reqwest-eventsource

Date: 2026-11-29 · Decision: accepted by the owner on 2026-11-29 · Raised by: aos-planner while planning M1

## Context
docs/ARCHITECTURE.md listed reqwest-eventsource as the preferred streaming library. An EventSource
client reconnects automatically on a dropped connection. For `POST /v1/messages` a reconnect is a
new, separately billed generation, and the partial output already streamed would be duplicated.

## Decision
- `crates/aos-llm/src/sse.rs` implements an incremental SSE parser (LF/CRLF/CR, multi-line data,
  UTF-8 split across chunks) over `reqwest::Response::bytes_stream()`.
- A dropped stream is an `Error::Stream`; whether to retry is the caller's decision (retry layer),
  never an implicit reconnect.

## Consequences
- ~200 lines of parser we own, fully unit-tested byte-by-byte.
- docs/ARCHITECTURE.md lists "reqwest" without reqwest-eventsource. This amends the library line of
  ADR-0003 (whose decision, an own typed client, stands).

## Alternatives considered
- reqwest-eventsource with retries disabled — possible, but its retry policy is the library's
  default behaviour, and the parser is the small part.

## Revisit when
A maintained crate offers a non-reconnecting SSE parser over a byte stream.
