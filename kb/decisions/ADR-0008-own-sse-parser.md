---
id: adr-0008-own-sse-parser
type: adr
title: Own SSE parser instead of reqwest-eventsource
summary: aos-llm parses SSE itself over reqwest's byte stream, because an auto-reconnecting EventSource could silently re-POST a billed Messages request.
tags: [decision, aos-llm, streaming, sse]
related: [adr-0003-own-anthropic-client, aos-llm]
sources: [tasks/T-0001.json, tasks/T-0003.json, docs/ARCHITECTURE.md]
status: draft
confidence: inferred
last_verified: 2026-11-29@0000000
decision: proposed
---
# ADR-0008: Own SSE parser instead of reqwest-eventsource

Date: 2026-11-29 · Decision: proposed (needs the owner) · Raised by: aos-planner while planning M1

## Context
docs/ARCHITECTURE.md lists reqwest-eventsource as the preferred streaming library. An EventSource
client reconnects automatically on a dropped connection. For `POST /v1/messages` a reconnect is a
new, separately billed generation, and the partial output already streamed would be duplicated.

## Decision (proposed; the M1 cards T-0003 and T-0010 follow it)
- `crates/aos-llm/src/sse.rs` implements an incremental SSE parser (LF/CRLF/CR, multi-line data,
  UTF-8 split across chunks) over `reqwest::Response::bytes_stream()`.
- A dropped stream is an `Error::Stream`; whether to retry is the caller's decision (retry layer),
  never an implicit reconnect.

## Consequences
- ~200 lines of parser we own, fully unit-tested byte-by-byte.
- docs/ARCHITECTURE.md's library list changes from "reqwest + reqwest-eventsource" to "reqwest"
  when this is accepted.

## Alternatives considered
- reqwest-eventsource with retries disabled — possible, but its retry policy is the library's
  default behaviour, and the parser is the small part.

## Revisit when
A maintained crate offers a non-reconnecting SSE parser over a byte stream.
