---
id: wiremock-dropped-server-keeps-port
type: gotcha
title: Dropped wiremock server still answers on its port
summary: After a wiremock MockServer is dropped, its port still accepts connections (requests get 404), so a transport-failure test passes nothing. Bind a std TcpListener and drop it to get a closed port.
tags: [gotcha, testing, wiremock, aos-llm]
related: [aos-llm-transport, aos-llm]
sources: [crates/aos-llm/src/transport_tests.rs::error_display_never_contains_key, tasks/reports/T-0011.md]
status: active
confidence: inferred
last_verified: 2026-11-30@5c007bd
---
**Symptom:** a test that expects `Error::Transport` (connection refused) after the wiremock
`MockServer` was dropped gets an `Error::Api` with status 404 instead. The request reaches a live
server with no matching mock.

**Cause:** the dropped `MockServer` leaves its listener port open, so the address still accepts
connections. Only the mocks are gone. Found in T-0011 attempt 2 (implementer observation; not
re-run for this entry).

**Fix:** for a closed port, bind `std::net::TcpListener::bind("127.0.0.1:0")`, read `local_addr()`,
and drop the listener. The port is then closed. Use `http://{addr}` as `base_url`. Pattern in
`src/transport_tests.rs::error_display_never_contains_key`.

**Detect earlier:** when a transport-failure test asserts `Error::Transport`, a failing assert on
`Api { status: 404 }` points to this. Keep the test asserting the error variant, not only the absence of secrets.
