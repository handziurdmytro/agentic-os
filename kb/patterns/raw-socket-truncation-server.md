---
id: raw-socket-truncation-server
type: pattern
title: Raw TcpListener server for body-truncation tests
summary: wiremock cannot make a body read fail, so tests needing a truncated body or a connection count use a std TcpListener thread that reads the request, writes a short body and drops the socket.
tags: [pattern, testing, transport, aos-llm]
related: [aos-llm-transport, wiremock-dropped-server-keeps-port, wiremock-header-matcher-splits-commas]
sources: [crates/aos-llm/src/transport_tests.rs::raw_server, crates/aos-llm/src/transport_tests.rs::body_read_failure_has_no_url, crates/aos-llm/src/transport_tests.rs::stream_not_retried_after_body_started, tasks/T-0020.json, tasks/reports/T-0020.md]
status: active
confidence: verified
last_verified: 2026-11-30@5c007bd
---
# Raw TcpListener server for body-truncation tests

## When
A test needs a response whose body read fails after a valid status line (`Content-Length` larger
than the bytes sent, then close), or needs to count how many TCP connections the client opened.
wiremock produces neither.

## How
- Bind `std::net::TcpListener` on `127.0.0.1:0` and run a `std::thread` with a scripted list of
  responses. For each accepted connection: increment an `Arc<AtomicUsize>`, read the request headers
  up to `\r\n\r\n` plus `Content-Length` body bytes, write the scripted response, drop the socket.
  Canonical: `crates/aos-llm/src/transport_tests.rs::raw_server`, `read_request`, `truncated_response`.
- No new dependency: the tokio `net` feature is not enabled in this workspace.

## Why
A body-read failure needs a socket that closes early, which wiremock cannot do. The connection
count is the only way to prove "not retried": a status error alone does not show whether a retry
happened.

## Check
- Negative tests (no retry expected) sleep about 100 ms before reading the connection count, because
  a wrongly retried request arrives after the error has been returned. A read taken immediately can miss it.
- `cargo test -p aos-llm --lib transport::http_tests::` runs the five T-0020 tests that use this helper.
