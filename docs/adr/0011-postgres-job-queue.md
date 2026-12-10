# ADR 0011: The job queue is a Postgres table

- **Status:** accepted
- **Date:** 2026-12-03

## Context

`docs/PLAN.md` sketches the background-work queue (ingest, settle, gap finding, syncs, skills,
ticks, memories, conflict detection) as NATS JetStream. Today the queue is in memory
(`ko_worker::MemoryQueue`), so a restart loses queued work. Control-plane state (tenants,
model settings, usage) is moving to Postgres in the same change (spec 0044), so a Postgres
instance is already a hard dependency of every real deployment.

The expected volume is modest: jobs are created per source ingested, per interview answer
and per scheduled tick, in the tens per second at most, with handlers that take seconds.

## Decision

The job queue is one Postgres table, `jobs` (`crates/control-pg`, `PgQueue`):

- A worker leases the oldest available job with `SELECT ... FOR UPDATE SKIP LOCKED`, so
  concurrent workers never receive the same job and never block each other.
- A lease is a visibility timeout (`lease_expires_at`, judged on the database's clock). A job
  whose lease expires, because its worker crashed or is slow, is offered again.
- Delivery is **at least once**. Handlers are already required to be idempotent.
- `failed` requeues the job at the back and counts an attempt; the third failure moves it
  to `dead` with the last error. An expired lease counts as a failed attempt, so a job that
  kills every worker that touches it is dead-lettered too.
- Order is FIFO by an explicit `position`, which gives per-tenant FIFO as a special case.
  There is no per-tenant fairness: one tenant that enqueues thousands of jobs delays the
  others. Add a per-tenant round robin if that is seen in practice.
- Finished jobs are deleted; dead jobs stay for inspection.

## Consequences

- One fewer system to run, monitor, back up and secure. Queue state is covered by the same
  backups and point-in-time recovery as the registry.
- Enqueueing can be made transactional with registry changes later (same database).
- Throughput is bounded by Postgres write rates (an insert, a lease update and a delete per
  job) and by connection count, which is ample for the volume above. Dead tuples from the
  churn are handled by autovacuum; the table stays small because finished jobs are deleted.
- No push delivery: workers poll `next()`. Polling interval is the worker's choice; if
  latency matters, `LISTEN/NOTIFY` can be added without changing the table.
- The plan's mention of NATS JetStream is superseded for the job queue. Revisit if queue
  throughput becomes the bottleneck (sustained hundreds of jobs per second, or vacuum
  pressure on `jobs`); the `JsonJobQueue` trait and the worker's `JobQueue` trait keep that
  swap local.

## Alternatives considered

- **NATS JetStream** (the plan's sketch): purpose-built, push delivery, higher throughput.
  Rejected for now: another stateful system to operate, not transactional with the registry,
  and capacity we do not need.
- **Redis (streams or lists):** another system, weaker durability by default.
- **A cloud queue (SQS and similar):** ties the open core to one provider and is not
  available to self-hosted deployments.
- **Keep the in-memory queue:** loses work on restart; unacceptable for a real deployment.
