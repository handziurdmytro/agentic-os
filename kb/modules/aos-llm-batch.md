---
id: aos-llm-batch
type: module
title: aos-llm Message Batches client
summary: BatchClient in aos-llm: create validates every request before sending, results are read from base_url never results_url, JSONL is parsed incrementally and keyed by custom_id.
tags: [module, llm, batch, cost]
related: [aos-llm, aos-llm-transport, aos-llm-request, aos-llm-wire, aos-llm-stream, aos-llm-messages, invariants, forward-compatible-serde, serde-error-text-quotes-values, wiremock-header-matcher-splits-commas, adr-0003-own-anthropic-client]
sources: [crates/aos-llm/src/batch.rs, crates/aos-llm/src/batch.rs::BatchClient, crates/aos-llm/src/batch.rs::validate_requests, crates/aos-llm/src/batch.rs::check_batch_id, crates/aos-llm/src/batch.rs::jsonl_results, crates/aos-llm/src/batch.rs::BatchResult, crates/aos-llm/src/batch.rs::ProcessingStatus, crates/aos-llm/tests/batch.rs, crates/aos-llm/tests/fixtures/batch, crates/aos-llm/src/cost.rs::cost, tasks/T-0013.json, tasks/reports/T-0013.md, tasks/T-0022.json, tasks/reports/T-0022.md]
status: active
confidence: verified
last_verified: 2026-11-30@47eb8a1
---
# aos-llm Message Batches client

Responsibility: submit many Messages requests at half price for work nobody waits on, and read the
results back keyed by `custom_id`, because the API returns them in any order. Batch pricing is in
`cost.rs::cost` with `PricingMode::Batch` (see [aos-llm](aos-llm.md)). No seam: `BatchClient` is a
concrete type over `HttpClient`.

Status: T-0013 (2026-11-30) wrote the client. T-0022 (2026-11-30) made `BatchClient.http` private and
added the tests listed below; its changes are in the working tree until committed, so re-check
`last_verified` after the commit. Cancel and list endpoints are not implemented.

## Depends on / used by
- [aos-llm-transport](aos-llm-transport.md): JSON POST and GET, and the stream GET used by `results`.
  Betas are passed per request as a slice.
- [aos-llm-request](aos-llm-request.md): `MessagesRequest::validate()` and `required_betas()`, run on
  every batch item before sending.
- [aos-llm-wire](aos-llm-wire.md): `MessageResponse` inside `BatchResult::Succeeded`.

## Invariants
- `create` validates everything before any byte is sent: at least one request; `custom_id` matches
  `^[a-zA-Z0-9_-]{1,64}$` and is unique; `stream` is unset (`Some(false)` is rejected too); each
  `params` passes `validate()`. Failures are `Error::InvalidRequest`. Tests:
  `batch::tests::duplicate_custom_id_rejected_before_send`, `batch::tests::invalid_custom_id_rejected`.
- The `http` field is private (`batch.rs`, `BatchClient`). A `compile_fail,E0616` doctest on the type
  proves that `c.http` cannot be reached from outside the crate (test: doctest on `batch::BatchClient`,
  verified by T-0022). Callers reach the wire only through `create`, `retrieve` and `results`, so nobody
  can post an unvalidated batch body.
- Batch ids in URL paths must match `[a-zA-Z0-9_-]+` (`check_batch_id`), so an id cannot add a path
  segment. Tests: `batch::tests::check_batch_id_rejects_path_characters` (rejects `""`, `../x`, `a/b`,
  `a?b`, `a#b`, `a%2Fb`, `a b`, `é`; accepts `msgbatch_01ABC-x`) and
  `crates/aos-llm/tests/batch.rs::invalid_batch_id_sends_nothing` (`retrieve`, `results` and
  `results_by_custom_id` return `Error::InvalidRequest` and the server receives 0 requests).
- The results URL is always `{base_url}/v1/messages/batches/{id}/results`. The `results_url` field is
  deserialized and never followed, so the API key stays on the configured host (I1). Test:
  `crates/aos-llm/tests/batch.rs::results_path_ignores_results_url_host`.
- `create` sends the union of every item's `required_betas()`, sorted and deduplicated. Test:
  `crates/aos-llm/tests/batch.rs::create_sends_union_of_required_betas` (two advisor requests and one
  plain request produce exactly one `anthropic-beta` header line, value `advisor-tool-2026-03-01`). The
  header is compared as a list of raw values, because the `header(name, value)` matcher splits on commas
  (gotcha `wiremock-header-matcher-splits-commas`). Only one beta exists today, so the deduplication
  is what the test covers.
- JSONL parsing: lines split across chunks, CRLF, a final line without a newline, and blank lines are
  handled. Tests: `batch::tests::jsonl_line_split_across_chunks`,
  `batch::tests::jsonl_crlf_and_final_line_without_newline`.
- A malformed line yields one `Error::Decode` and the stream then ends, so a partial result set is
  never continued silently. Decode errors carry no serde text (`Error::decode`).
- `results_by_custom_id` returns `Error::Stream` on a repeated `custom_id`. Test:
  `crates/aos-llm/tests/batch.rs::results_by_custom_id_rejects_duplicate` (inline two-line JSONL).
  `results_keyed_by_custom_id` covers the keyed map on the happy path.
- Forward compatibility: `MessageBatch` ignores unknown fields; `ProcessingStatus` has a `serde(other)`
  Unknown variant (`batch::tests::unknown_processing_status`); `BatchResult` is `#[non_exhaustive]`
  with manual serde over `Value`, so an unknown `type` becomes `Unknown(Value)` holding the whole object
  (`batch::tests::result_variants_and_unknown`). `Errored` keeps its `error` as raw `Value`.

## Decisions (cheap to reverse)
- 2026-11-30: `BatchResult::Succeeded` carries `MessageResponse` unboxed, with
  `#[allow(clippy::large_enum_variant)]`, to match the card's spec. Boxing is the fix if a size issue appears.
- 2026-11-30: `created_at`, `ended_at`, `expires_at` are `Option<String>` (no date parsing yet).

## Open items
- Not guarded by the spend ledger yet: batch submissions are not reserved until T-0033 (ADR-0011, invariant I10). Reuse `messages::count_input_tokens` there.
- Rustdoc warning (T-0022 reviewer note, not blocking): the `BatchClient` doc comment links to the
  private fn `validate_requests`, so `cargo doc` warns "public documentation links to private item".
  The gate does not run rustdoc (gotcha `rustdoc-private-links-ungated`). Fix: write the link as plain
  code, or make the link target public.
- Batch cancel and list endpoints are not implemented.
- Follow-up card (T-0022 report): `created_at`, `ended_at`, `expires_at` as typed timestamps.
