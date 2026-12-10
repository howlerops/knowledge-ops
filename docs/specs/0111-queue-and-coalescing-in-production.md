# 0111: Coalesced ingest is safe across scopes and on in production; the Postgres queue gives jobs back

- **Wave:** 52
- **Crates:** `ko-worker`, `ko-control-pg`, `ko-api`
- **Depends on:** 0105, 0110
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1, items 2 and 4)

## Files you own

`crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`,
`crates/control-pg/src/queue.rs`, `crates/control-pg/tests/**`, `crates/control-pg/AGENTS.md`,
`crates/api/src/config.rs`, `crates/api/src/serve.rs`, `crates/api/src/main.rs`,
`crates/api/src/queue.rs` (or wherever `SharedJobQueue` lives; name it in your report),
`crates/api/tests/concurrent_writes.rs`, `crates/api/AGENTS.md`,
`backends/omnigraph/src/bin/ko-server-omnigraph.rs` (the runtime builder call only).

## Goal

Spec 0110 can ingest a tenant's waiting saves together, 20 times fewer commits, but it is
off by default, it joins sources of different people and scopes in one extraction request,
and the Postgres queue implements neither `take_waiting` nor `abandon`.

## Behaviour

1. **Privacy first.** One extraction request must never hold sources whose visibility
   differs: a claim attributed to the wrong source would take the wrong scope and labels.
   The worker coalesces only sources with the same scope, the same labels and the same
   owner kind (state exactly what "same" compares and where it is read). If that cannot be
   decided cheaply for a job, the job is not coalesced. Test: saves of two scopes and of a
   confidential and a plain label queued together are ingested in separate requests (assert
   on the prompts the mock model received) and each claim carries its own source's scope
   and labels.
2. **On by default in the servers.** Both server binaries build their runtime with
   `with_ingest_coalescing(MAX_COALESCED_SOURCES)`; `KO_INGEST_COALESCE` (1 to 100, 1 =
   off) overrides it. The existing worker test that needs one job per ingest keeps the
   library default of 1.
3. **Postgres queue.** `PgJobQueue` (and the shared wrapper the API uses) implement
   `take_waiting` (same tenant filter and order as `next_for`, `FOR UPDATE SKIP LOCKED`,
   `pick` applied in Rust without awaiting, at most `max` leased) and `abandon` (the lease
   is released, attempts unchanged; `abandon` is synchronous and runs in `Drop`, so say how
   the update is issued and what happens if the runtime is shutting down).
4. **Lease heartbeat.** A job that is still running keeps its lease; a job whose process
   died is leasable again after a stated short time (not 300 s). No wall-clock sleeps in
   tests: the clock is injected or the interval is a parameter.
5. Tests against Postgres use the server on port 55432 as the existing `control-pg` tests
   do (see how they are gated); do not start or stop it.

## Acceptance tests

- 1 as stated.
- Through the API test world with coalescing on: 40 saves, all readable, jobs and commits
  as in spec 0110's test.
- Postgres: `take_waiting` leases only the picked tenant's waiting jobs, in order, never
  one another process leased; `abandon` makes a job leasable at once with attempts
  unchanged; a lease without heartbeat expires after the stated time, one with heartbeat
  does not.
- All existing tests of the three crates pass unchanged.

## Out of scope

Engine crates, one commit for all packs (`ko-packs`), the UI.
