---
id: adr-0027-node-work-queue
type: adr
title: Task nodes travel over a leased work queue with redelivery, dead letters and idempotent publish
summary: Bus is a leased work queue: redelivery with attempt count, dead-letter subject after max deliveries, publish dedupe by id; node dispatch id is (request,node,attempt).
tags: [decision, bus, distributed, aos-bus, nats]
related: [aos-bus, adr-0001-modular-monolith, adr-0007-boxfuture-trait-seams, adr-0002-event-log-source-of-truth]
sources: [crates/aos-bus/src/lib.rs, crates/aos-bus/src/memory.rs, crates/aos-bus/src/nats.rs, crates/aos-bus/src/suite.rs]
status: active
confidence: verified
last_verified: 2026-12-14@dba429f
decision: proposed
---
# ADR-0027: Node work queue

Date: 2026-12-14 · Decision: proposed, awaiting the owner · Deciders: owner, M7 part B

## Context
Distributed mode (M7) runs nodes on workers that can crash mid-node. The kernel needs at-least-once
delivery that survives a dead worker, a way to stop poison messages, and safe re-publish after a
kernel restart. State stays in the event log (ADR-0002); the bus carries ids only.

## Decision
1. `pull(subject, max, lease)` returns `Delivery { message, delivery_id, attempt }`. The lease is
   the time a consumer has before the message is redelivered. `ack` removes it, `nak(delay)`
   requeues it after the delay, `extend` renews the lease by its original length (heartbeat).
2. A message not acked before its lease ends is redelivered with `attempt + 1`, in original order.
3. After `max_deliveries` (default 5) failed deliveries the message moves to `<subject>.dead`.
   In memory this happens on lease expiry or nak. On JetStream the consumer has
   `max_deliver = max_deliveries + 1` and the extra delivery is republished to the dead subject
   (id `<id>.dead`) by the puller and acked; so dead lettering needs a live puller.
4. Publish is idempotent by `BusMessage.id` within `BusConfig.dedupe_window` (default 120 s).
   JetStream uses `Nats-Msg-Id` with the stream `duplicate_window`.
5. Part D uses the id `"{request}:{node}:{attempt}"` for node dispatch: a kernel that restarts and
   republishes the same attempt is dropped by the bus, and a retry on a higher tier is a new attempt
   and so a new id. Workers must still be idempotent (at-least-once).
6. JetStream: one stream per subject prefix (`AOS_<PREFIX>`, subjects `<prefix>.>`, WorkQueue
   retention), one durable pull consumer per exact subject. The lease is fixed by the first pull
   of a subject (`ack_wait`); later pulls with another lease reuse the consumer.
7. The NATS client is behind crate feature `nats`, off by default (async-nats pulls in rustls,
   ring, tokio-rustls, nkeys, about 40 extra crates); the in-memory bus is the default.

## Alternatives
- Dead letters through the max-deliveries advisory: needs a second subscriber and advisory ordering
  guarantees; the puller-side republish is simpler and testable.
- Postgres `SKIP LOCKED` queue: no new service, but the bus seam then competes with the store.

## Addendum (2026-12-14)
`publish` to a subject ending in `.dead` is refused (`ReservedSubject`); only the dead-letter path
writes there. `Bus::retire(subject)` drops per-subject resources (memory queue, JetStream durable
consumer) when a request finishes, so per-request result subjects do not accumulate.

## Consequences
- Part D builds workers on `Bus` only; swapping memory for JetStream is a constructor change.
- Exactly-once is not offered; the idempotency key plus the event log give effectively-once nodes.
