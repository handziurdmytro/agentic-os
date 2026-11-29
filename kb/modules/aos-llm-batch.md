---
id: aos-llm-batch
type: module
title: aos-llm Message Batches client
summary: BatchClient in aos-llm: create validates every request before sending, results are read from base_url never results_url, JSONL is parsed incrementally and keyed by custom_id.
tags: [module, llm, batch, cost]
related: [aos-llm, aos-llm-transport, aos-llm-request, aos-llm-wire, aos-llm-stream, invariants, forward-compatible-serde, serde-error-text-quotes-values, adr-0003-own-anthropic-client]
sources: [crates/aos-llm/src/batch.rs, crates/aos-llm/src/batch.rs::BatchClient, crates/aos-llm/src/batch.rs::validate_requests, crates/aos-llm/src/batch.rs::check_batch_id, crates/aos-llm/src/batch.rs::jsonl_results, crates/aos-llm/src/batch.rs::BatchResult, crates/aos-llm/src/batch.rs::ProcessingStatus, crates/aos-llm/tests/batch.rs, crates/aos-llm/tests/fixtures/batch, crates/aos-llm/src/cost.rs::cost, tasks/T-0013.json, tasks/reports/T-0013.md]
status: active
confidence: verified
last_verified: 2026-11-30@24399c1
---
# aos-llm Message Batches client

Responsibility: submit many Messages requests at half price for work nobody waits on, and read the
results back keyed by `custom_id`, because the API returns them in any order. Batch pricing is in
`cost.rs::cost` with `PricingMode::Batch` (see [aos-llm](aos-llm.md)). No seam: `BatchClient` is a
concrete type over `HttpClient`.

Status: T-0013 (2026-11-30). Verified against the working tree; the code was not yet committed when
this card was written. Re-check `last_verified` after the commit. Cancel and list endpoints are not
implemented.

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
- Batch ids in URL paths must match `[a-zA-Z0-9_-]+` (`check_batch_id`), so an id cannot add a path
  segment. Untested (inferred from source).
- The results URL is always `{base_url}/v1/messages/batches/{id}/results`. The `results_url` field is
  deserialized and never followed, so the API key stays on the configured host (I1). Test:
  `crates/aos-llm/tests/batch.rs::results_path_ignores_results_url_host`.
- `create` sends the union of every item's `required_betas()`, sorted and deduplicated. Only the empty
  union is tested (`create_posts_requests_with_custom_ids`). See open items.
- JSONL parsing: lines split across chunks, CRLF, a final line without a newline, and blank lines are
  handled. Tests: `batch::tests::jsonl_line_split_across_chunks`,
  `batch::tests::jsonl_crlf_and_final_line_without_newline`.
- A malformed line yields one `Error::Decode` and the stream then ends, so a partial result set is
  never continued silently. Decode errors carry no serde text (`Error::decode`).
- `results_by_custom_id` returns `Error::Stream` on a repeated `custom_id`. Test: `results_keyed_by_custom_id`
  covers the keyed map only; the duplicate branch is untested.
- Forward compatibility: `MessageBatch` ignores unknown fields; `ProcessingStatus` has a `serde(other)`
  Unknown variant (`batch::tests::unknown_processing_status`); `BatchResult` is `#[non_exhaustive]`
  with manual serde over `Value`, so an unknown `type` becomes `Unknown(Value)` holding the whole object
  (`batch::tests::result_variants_and_unknown`). `Errored` keeps its `error` as raw `Value`.

## Decisions (cheap to reverse)
- 2026-11-30: `BatchResult::Succeeded` carries `MessageResponse` unboxed, with
  `#[allow(clippy::large_enum_variant)]`, to match the card's spec. Boxing is the fix if a size issue appears.
- 2026-11-30: `created_at`, `ended_at`, `expires_at` are `Option<String>` (no date parsing yet).

## Open items
- Reviewer gap (T-0013, not blocking): no test checks the `anthropic-beta` header for a non-empty
  union. Add a wiremock test with two requests that require different betas and assert the header.
- Batch cancel and list endpoints are not implemented.
