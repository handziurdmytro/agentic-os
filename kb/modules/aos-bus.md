---
id: aos-bus
type: module
title: aos-bus
summary: Pull-based work queue and notifications; in-process now, NATS JetStream in M7. Carries ids, never state. Seam: Bus.
tags: [module, bus]
related: [adr-0001-modular-monolith, adr-0002-event-log-source-of-truth]
sources: [crates/aos-bus/src/lib.rs, crates/aos-bus/Cargo.toml]
status: active
confidence: verified
last_verified: 2026-12-04@4ab355f
---
# aos-bus

Seam: `Bus` (publish, pull, ack) — `crates/aos-bus/src/lib.rs`.

## Depends on
- aos-core — BoxFuture

## Invariants
- At-least-once delivery; consumers idempotent (check: M3/M7 tests)
- `Bus::publish` ignores `BusMessage.id` and assigns it; `Bus::ack` stops redelivery of the message (unchecked)
- An un-acked message is redelivered after its ack deadline (inferred from the `Bus::ack` contract in crates/aos-bus/src/lib.rs; no implementation yet)
- Payload is ids/metadata only; state lives in the event log (check: review)

## Status
M0: trait + BusMessage. In-process impl with the kernel (M3).

## Decisions (cheap to reverse)
- 2026-11-29: crate-local `Error` is `#[non_exhaustive]` with an M0 `Unimplemented` variant; replace it as real errors appear.
