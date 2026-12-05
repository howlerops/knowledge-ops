# 0093: Acknowledged writes survive concurrent writers

- **Wave:** 42
- **Crates:** `ko-worker`, `ko-api`
- **Depends on:** 0075, 0091
- **Plan reference:** `docs/spikes/0091-large-tenant-load.md` (bottleneck 1)

## Goal

Spike 0091 found that with 8 people saving facts at once, 165 of 251 writes the server
answered `200 saved` were never stored, and with 64 all were lost. One writer loses none.
A job whose commit meets `StoreError::HeadMoved` is put back at once, fails again, and is
dead-lettered after `MAX_ATTEMPTS = 3`; every request also starts its own drain of the
queue, so the drains race on one tenant. Acknowledged must mean stored.

## Files you own

`crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`,
`crates/api/src/routes.rs`, `crates/api/tests/concurrent_writes.rs` (new),
`crates/api/AGENTS.md`. If the Postgres queue (`crates/control-pg`) needs the same
change, report exactly what; do not edit it.

## Behaviour

1. **First reproduce.** Write the failing test before any fix: N concurrent writers
   through the API test world (N = 8 and 64), each saving distinct facts, then read back
   every acknowledged one. It must fail on today's code for the reason the spike gives;
   if the cause is different, say so and fix the real one.
2. **One tenant's jobs do not race each other.** At most one job of a tenant runs at a
   time in a process (a per-tenant lane or lock), whatever number of drains are running;
   jobs of different tenants still run in parallel. Concurrent `run_until_idle` calls
   are safe and do not multiply work.
3. **A head-moved failure is not a failure of the job.** It is retried against the new
   head and does not count toward `MAX_ATTEMPTS`; any bound that remains is stated and
   justified. Other errors keep the existing attempts rule, with a delay between
   attempts taken from an injectable clock (tests do not sleep).
4. **Direct (non-job) writes** in a request (the chat save path, if it commits outside
   a job) either retry on head-moved or return an error: never `200` for a write that
   was not stored. Find every such path in `routes.rs` and say what each does.
5. **Nothing dies silently.** A dead-lettered job is logged at error with tenant and job
   kind (no content) and is countable by the existing admin or metrics surface if one
   exists (report if none does; do not add an API route outside your lane).
6. No change to what a single writer sees; tenancy rules unchanged.

## Acceptance tests

- `crates/api/tests/concurrent_writes.rs`: 8 and 64 concurrent writers, 0 lost of all
  acknowledged, no dead-lettered job; deterministic (mock model, no sleeps). Also two
  tenants written concurrently: both complete and neither waits for the other's lane
  (show by ordering, not by timing).
- `crates/worker/tests`: a job that meets head-moved many times still completes; a job
  with a real error is dead-lettered after the attempts rule and reported.
- All existing tests of both crates pass unchanged.

## Out of scope

Fewer commits per fact, batching pack and belief work, model concurrency limits,
`crates/control-pg`.
