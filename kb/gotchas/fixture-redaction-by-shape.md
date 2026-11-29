---
id: fixture-redaction-by-shape
type: gotcha
title: Recorder redacts the API key by shape, not by value
summary: redact() strips only sk-ant- prefixed tokens, so a key without that prefix would reach a recording. ApiKey has no accessor, so exact-value redaction needs an aos-llm change.
tags: [gotcha, fixtures, secrets, aos-llm]
related: [gated-live-recording, aos-llm-transport, invariants]
sources: [crates/aos-llm/examples/record_fixtures.rs::redact, crates/aos-llm/examples/record_fixtures.rs::REDACTIONS, crates/aos-llm/src/transport.rs::ApiKey, tasks/T-0015.json, tasks/reports/T-0015.md]
status: active
confidence: verified
last_verified: 2026-11-30@eaaef9e
---
# Recorder redacts the API key by shape, not by value

## Symptom
A file under `target/fixture-recordings/` holds a key-like string that was not redacted. A reviewer
may also assume exact-value removal and copy a file that still holds the key.

## Cause
`redact(&str)` sees only text. It matches the `sk-ant-` prefix and the following token characters
(ASCII alphanumerics, `_`, `-`). `ApiKey` (`crates/aos-llm/src/transport.rs::ApiKey`) has no accessor,
and I1 keeps it that way, so the example cannot know the key value. A key without the prefix passes through.

## Fix
Owner decision. Option A: a narrow accessor or `redact_with_key` in aos-llm, via an aos-llm card.
Option B: keep the shape rule and review every file by hand before copying.

## Detect earlier
Before copying a recording into `tests/fixtures/`, `rg -n 'sk-ant-' <dir>` must print nothing.
Test `redact_removes_api_key` covers only the prefixed form.
