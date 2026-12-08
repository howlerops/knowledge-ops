# 0168: A pack refresh that is due does not wait behind the queue

- **Wave:** 92
- **Crates:** `ko-worker`, `ko-control-pg`, `ko-api`
- **Depends on:** 0164, 0166
- **Plan reference:** ADR 0018 (the bound); `docs/spikes/0166-load-after-delayed-packs.md` (Freshness)

## Goal

ADR 0018 promises a pack is rebuilt within 60 seconds of the save that made it stale.
Spike 0166: the `PackRefresh` job is taken in queue order, behind every job queued
before it became due, so a pack is as late as the backlog is long (256 s in one row,
75 to 98 s in live rows). Make a due refresh the next job of its tenant.

## Files you own

- `crates/worker/src/**` except `text_search.rs`; `crates/worker/tests/**` except
  `text_*.rs`; `crates/worker/AGENTS.md`
- `crates/control-pg/src/**`, `crates/control-pg/tests/**`, `crates/control-pg/migrations/**`, `crates/control-pg/AGENTS.md`
- `crates/api/src/**`, `crates/api/tests/**`

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. When a tenant has a `PackRefresh` (generation 0 or a retry) whose `not_before` has
   passed, it is the next job leased for that tenant, ahead of older `Ingest`,
   `Remember` and other jobs, in both the memory queue and the Postgres queue. Jobs of
   other tenants are unaffected. A refresh that is not yet due never blocks or
   reorders anything.
2. A refresh that jumps ahead covers the commits made so far; saves still in the
   queue get the next refresh as today (their ingest schedules it). Show that under a
   steady backlog the refreshes do not starve ingest: at most one refresh runs per
   delay period per tenant (the next one cannot be due sooner), and say what share of
   the lane that is in your test.
3. Erasure jobs keep their place relative to each other and are not delayed by this:
   say what order `Settle`, `PurgeErased` and a due refresh take and why it is safe
   (a refresh must never rebuild a pack from text an earlier-queued erasure is about
   to remove and leave it there: the erasure path rebuilds affected packs at once
   afterwards; test it).
4. The coalescing of `Ingest` and `Remember` groups (specs 0110, 0162) keeps working
   when a refresh is taken out of order.
5. Report the refresh's own run time as a limit: with a model of 0.2 s it took 18 to
   22 s for 462 packs in 0166, mostly model calls one after another. If the refresh's
   pack summaries are not requested concurrently under the model limiter the way an
   ingest group's were, make them so (same results, same one commit); if they already
   are, say so.

## Acceptance tests

- Memory and Postgres queues (the latter needs `KO_TEST_DATABASE_URL`): with N older
  jobs waiting and a refresh whose time has come, the next lease for that tenant is
  the refresh; before its time it is not; other tenants' order is unchanged.
- Worker (time through `now`, no sleeps): a backlog of ingest jobs larger than one
  delay period; packs made stale by the first saves are fresh within delay + one
  refresh run, not after the backlog; ingest still finishes; refreshes run no more
  than once per delay period.
- The erasure case of 3.
- Concurrency of summaries if you changed it: K summaries in flight together up to the
  limiter's allowance (a gate the test opens), results equal to the sequential path.
- All existing tests of the three crates pass unchanged with `KO_TEST_DATABASE_URL`.

## Report

How the queues pick the job, any migration, the order with erasure jobs, the share of
the lane, what you found for 5, deviations.
