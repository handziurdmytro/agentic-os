---
id: aos-bus
type: module
title: aos-bus
summary: Leased work queue (publish, pull, ack, nak, extend) with redelivery, dead letters and id dedupe; InMemoryBus always, JetStreamBus behind feature nats. Carries ids, never state. Seam: Bus.
tags: [module, bus]
related: [adr-0029-distributed-attempts, adr-0001-modular-monolith, adr-0002-event-log-source-of-truth, adr-0007-boxfuture-trait-seams, adr-0027-node-work-queue]
sources: [crates/aos-bus/src/lib.rs, crates/aos-bus/src/memory.rs, crates/aos-bus/src/nats.rs, crates/aos-bus/src/suite.rs, crates/aos-bus/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-14@dba429f
---
# aos-bus

Seam: `Bus` (publish, pull, ack, nak, extend) in `crates/aos-bus/src/lib.rs`. Impls: `InMemoryBus`
(`memory.rs`, tokio mutex plus `tokio::time::Instant`) and `JetStreamBus` (`nats.rs`, feature `nats`,
off by default). `retire(subject)` drops the per-subject resources of a finished request (default no-op; memory: the queue and its dead queue; JetStream: the durable consumers, the stream keeps nothing for a drained subject). Helpers: `is_dead_subject`, `BusMessage::json`, `publish_json`, `decode_json`, `dead_subject`.
Design record: adr-0027-node-work-queue.

## Depends on
- aos-core: BoxFuture
- tokio (sync, time), serde, serde_json, thiserror; async-nats and futures-util only with `nats`

## Invariants
- `pull` is non-blocking for the in-memory bus and returns at most `max` messages, FIFO per subject (test: crates/aos-bus/src/memory.rs::tests::fifo_per_subject)
- `Delivery.attempt` starts at 1; an un-acked message is redelivered after its lease with attempt + 1 (test: crates/aos-bus/src/memory.rs::tests::lease_expiry_redelivers)
- `ack` stops redelivery (test: crates/aos-bus/src/memory.rs::tests::ack_stops_redelivery)
- `nak(delay)` hides the message for the delay (test: crates/aos-bus/src/memory.rs::tests::nak_delays_redelivery)
- `extend` renews the lease by its original length (test: crates/aos-bus/src/memory.rs::tests::extend_keeps_lease)
- After `BusConfig.max_deliveries` (default 5) the message moves to `<subject>.dead` (tests: crates/aos-bus/src/memory.rs::tests::max_deliveries_goes_to_dead_letter, crates/aos-bus/src/memory.rs::tests::expiry_after_max_deliveries_goes_to_dead_letter)
- A repeated `BusMessage.id` inside `dedupe_window` is dropped silently; after the window it is accepted (tests: crates/aos-bus/src/memory.rs::tests::duplicate_id_is_dropped, crates/aos-bus/src/memory.rs::tests::duplicate_id_allowed_after_window)
- A leased message is never handed to a second consumer (test: crates/aos-bus/src/memory.rs::tests::two_consumers_never_share_a_message)
- Ack, nak or extend of an unknown or expired delivery id is `Error::NotFound` (test: crates/aos-bus/src/memory.rs::tests::unknown_delivery_id_is_not_found)
- NATS URL credentials never appear in errors (tests: crates/aos-bus/src/nats.rs::tests::redacts_credentials, crates/aos-bus/src/nats.rs::tests::connect_error_never_leaks_password)
- JetStream behaves as the in-memory bus; the same suite (`src/suite.rs`) runs only when `AOS_TEST_NATS_URL` is set (test: crates/aos-bus/src/nats.rs::tests::jetstream_suite)
- JetStream lease is fixed by the first pull of a subject in a `JetStreamBus` (consumer `ack_wait`); dead lettering needs a live puller (unchecked)
- Payload is ids/metadata only; state lives in the event log (check: review)

## Status
M7 part B: real work-queue trait, in-memory bus, JetStream bus (feature `nats`, verified against a
live server only when `AOS_TEST_NATS_URL` is set). Used since M7 part D by aos-kernel (`BusRunner`, `Worker`; ADR-0029): jobs on `aos.attempts` with id `request:node:attempt`, reports on `aos.results.<request>` with id `<key>:result`; aos-cli enables JetStream through its own `nats` feature.

## Decisions (cheap to reverse)
- 2026-12-14: feature `nats` is off by default because async-nats adds rustls, ring and nkeys to the build.
- 2026-12-14: errors are `Connect`, `Publish`, `Pull`, `Ack`, `Decode`, `NotFound`; the M0 `Unimplemented` variant is gone.
- `publish` to a subject ending in `.dead` fails with `Error::ReservedSubject`; only the dead-letter path writes there (tests: crates/aos-bus/src/memory.rs::tests::publishing_to_a_dead_subject_is_rejected, crates/aos-bus/src/nats.rs::tests::jetstream_suite)
- `retire` removes the queue (memory) or the durable consumer (JetStream) and is idempotent; consumers do not pile up per request (tests: crates/aos-bus/src/memory.rs::tests::retire_drops_the_queue_so_subjects_do_not_pile_up, crates/aos-bus/src/nats.rs::tests::jetstream_retire_deletes_the_consumer gated by AOS_TEST_NATS_URL)
