---
id: clippy-unwrap-in-integration-tests
type: gotcha
title: clippy unwrap_used fails integration test files
summary: New tests/*.rs files fail clippy -D warnings on unwrap()/expect() because workspace lints apply to integration tests; add the file-level allow as tests/transport.rs does.
tags: [gotcha, rust, clippy, tests]
related: [aos-llm, aos-llm-stream, aos-llm-transport]
sources: [crates/aos-llm/tests/stream_fixtures.rs, crates/aos-llm/tests/transport.rs, tasks/reports/T-0010.md, .claude/rules/rust.md]
status: active
confidence: verified
last_verified: 2026-11-30@78e1724
---
# clippy unwrap_used fails integration test files

Symptom: `cargo clippy -p <crate> --all-targets -- -D warnings` fails on `unwrap()` or `expect()`
inside a new `crates/<crate>/tests/*.rs` file, although the rule text allows them in `tests/`.

Cause: the workspace lints deny `clippy::unwrap_used` and `clippy::expect_used`. The rule in
`.claude/rules/rust.md` exempts `tests/`, but the lint still fires on integration test files
(inferred: each file under `tests/` is its own crate, so the `#[cfg(test)]` exemption does not reach it).

Fix: put this at the top of the test file, as `crates/aos-llm/tests/transport.rs` and
`crates/aos-llm/tests/stream_fixtures.rs` do:

    #![allow(clippy::unwrap_used, clippy::expect_used)]

Detect earlier: run `cargo clippy -p <crate> --all-targets -- -D warnings` after writing the first
integration test, before the card reaches review.
