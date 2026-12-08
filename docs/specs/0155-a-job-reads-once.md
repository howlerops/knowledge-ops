# 0155: A worker job asks the store a repeated question once

- **Wave:** 83
- **Crates:** `ko-store`, `ko-store-pg`, `ko-worker`
- **Depends on:** 0154
- **Plan reference:** ADR 0016 ("Where one job waits"); `docs/spikes/0154-where-one-job-waits.md` (sections 2, 5; prototype B in `spikes/0154-job-time/proto.patch`)

## Goal

Spike 0154: 34% of the statements of an ingest group are exact repeats within the job
(by-property reads 715, `get_node` 215, the branch head 164, edges 80 of 3,725), and a
Remember job repeats 16.5 of 31.7. A prototype that remembered them emptied the held
backlog 1.4 times faster. Build that properly: scoped to one job, never shared.

## Files you own

- `crates/store/src/**`, `crates/store/tests/**`, `crates/store/AGENTS.md`
- `crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`
- `crates/worker/src/**` except `text_search.rs`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`

## Public API (contract)

No removals or signature changes to `Store` or anything else public. Additions allowed;
list them. Suggested shape (yours to refine): a task-local read scope in `ko-store`
(`tokio::task_local!`), entered by the worker around one job
(`ko_store::job_reads::scope(fut).await`), consulted by `PgStore`. A task-local does not
follow `tokio::spawn`, which is the safe default: a spawned task reads without it.

## Behaviour

1. Inside a scope, `PgStore` answers from memory a read it has already answered in
   this scope, for reads addressed by a commit (the `Ref` resolved to a commit id):
   `get_node`, `get_nodes` (per id), by-property and by-property-path reads, edge
   reads, and others you find repeated in the 0154 account. Key: tenant, commit,
   the statement, its arguments. A result is what the store returned, errors are not
   remembered.
2. Inside a scope the branch head is resolved once and then remembered, until any
   commit attempt made in this scope on that tenant and branch returns, whether it
   succeeded or failed (`HeadMoved` included): then the head is forgotten and read
   again. A job that lost a race must see the new head on its rerun; prove it with a
   test (two writers, the loser's rerun succeeds, no "head moved again and again").
3. A purge or any history rewrite seen in this process drops every scope's memory for
   that tenant (or all of it). Say in `AGENTS.md` what remains: a job that began before
   another process's purge keeps what it read until the job ends, as its snapshot does
   today.
4. Outside a scope nothing changes: no request path, no search, no spawned task reads
   from a scope. Nothing is shared between two jobs, two tasks or two tenants.
5. The memory is bounded (a cap on entries or bytes, a constant; past it, stop
   remembering, do not evict cleverly) and freed when the scope ends, on every exit
   path including a failed or cancelled job.
6. The worker enters one scope per job run (each attempt of a rerun is a new scope, or
   the scope is cleared before the rerun; say which). Erasure, settle and purge jobs do
   not use a scope.
7. Reads that are not addressed by a commit (queue, control data, settings) are out of
   scope unless you can show they cannot change during a job; report what you left.

## Acceptance tests

- `ko-store-pg` (need `KO_TEST_DATABASE_URL`; count statements with the TCP relay of
  `crates/store-pg/tests/get_nodes.rs`): in a scope, a repeated `get_node`,
  by-property read and edge read send one statement; the head is read once across N
  reads at `Ref` head; outside a scope the counts are as today.
- A commit by this scope, and a failed commit (`HeadMoved`), each cause the next head
  read to go to the database; a read at the new head sees the new data.
- Two concurrent tasks with their own scopes on one tenant do not see each other's
  memory (one commits, the other's next scope reads the new head; within its own scope
  the old commit's reads stay those of the old commit).
- A purge drops the memory: a read after the purge goes to the database.
- The cap: past it, reads still return correct results.
- `ko-worker`: a job runs inside a scope (statement count of a Remember job or an
  ingest group falls against the same job without it; assert a bound, not an exact
  number), erasure jobs do not, and a job that fails leaves no memory behind.
- The store conformance suite and all existing tests of the three crates pass
  unchanged.

## Report

Statements per ingest group and per Remember job before and after on a small tenant
(your own test numbers), what is remembered and what is not, the cap, deviations.
