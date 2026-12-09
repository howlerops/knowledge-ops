# 0180: a pack refresh runs beside the tenant's lane

- **Wave:** 102
- **Crates:** `ko-worker`, `ko-control-pg`, `ko-conflict`
- **Depends on:** 0168, 0170, 0176, 0179
- **Plan reference:** ADR 0019, ADR 0018

## Files you own

`crates/worker/src/**`, `crates/worker/tests/refresh_beside_lane.rs` (new),
`crates/worker/tests/pack_delay.rs`, `crates/worker/AGENTS.md`,
`crates/control-pg/src/queue.rs`, `crates/control-pg/tests/refresh_beside_lane.rs` (new),
`crates/control-pg/AGENTS.md`, `crates/conflict/src/repin.rs`,
`crates/conflict/tests/repin_pack_commits.rs` (new), `crates/conflict/AGENTS.md`.

## Problem

Read ADR 0019. `Worker::run_once` leases a job only for a tenant whose lane is free and
holds the lane for the whole job. A `PackRefresh` at a 0.2 s model holds it 10 to 19 s,
nearly all of it summary calls. Since spec 0170 the refresh survives a moved head by itself.

## What to build

1. **Lease.** A due `PackRefresh` of a tenant can be leased while that tenant's lane is
   busy, and runs without entering the lane. At most one refresh (either kind word,
   `pack_refresh` or `pack_refresh_retry`) runs for a tenant at a time, in this process and
   across processes sharing a Postgres queue (the lease in `PgQueue` must not hand a second
   one out while one is leased and its lease has not expired). The memory queue and
   `PgQueue` behave the same. If the `JobQueue` trait needs a new method, add it with a
   default that keeps other implementers compiling; do not change existing signatures.
2. **Lane jobs keep going.** While a refresh runs, the tenant's other jobs are leased and
   run in the lane as now, and a drain pass does not wait for the refresh before it takes
   the next lane job. `run_until_idle` still returns only when the refresh it started is
   concluded (callers rely on "idle" meaning nothing is running).
3. **Erasing jobs exclude a refresh both ways.** Find the job kinds that delete or purge
   tenant knowledge (spec 0168 names them for "a due refresh never passes an earlier
   erasure job"). Keep that rule, and add: such a job is not started while a refresh of its
   tenant runs (it waits; simplest is that a running refresh holds a second per-tenant
   mutex that these jobs also take, plus the queue-side rule for other processes). Say in
   the report which kinds and how each direction is enforced in both queues.
4. **Pack commits are harmless to lane jobs.** In `ko_conflict::repin::only_adds_unread`: a
   commit that changes only pack nodes and edges between pack nodes and anything is
   harmless, if and only if ingest, detection and belief scoring never read a pack node or
   an edge that starts or ends at one. Check that by reading the code (`ko-interview`
   ingest, `ko-conflict` detect, `ko-belief`), not by assumption, and say what you found.
   Use the pack type's real name from `ko-packs`/`ko-kernel` (do not add a dependency on
   `ko-packs` from `ko-conflict`: layering forbids it; a constant with a test in
   `ko-worker` that it equals the real name is fine). The existing guard against a tenant
   ontology defining a type of the same name applies. If a pack refresh's commit also
   touches other node types, list them and stop if any is read by a lane job.
5. **The refresh still fails to back-off** when it cannot commit (spec 0170); nothing in
   `ko-packs` changes. `PassClock` behaviour and "a due refresh goes first" are unchanged:
   a due refresh is now started at once instead of waiting for the lane.

## Tests (offline, deterministic, no sleeps)

- `crates/worker/tests/refresh_beside_lane.rs`: (a) with a mock model that blocks the
  summary calls on a gate the test controls, an `Ingest` job of the same tenant is leased,
  runs and is done while the refresh is still waiting, and both end with the right graph
  (the refresh's packs cite what the ingest added only if it was planned after it; the next
  refresh, already queued by the save, catches up); (b) two due refreshes of one tenant
  never run at once; (c) an erasing job queued while a refresh runs starts only after it,
  and a refresh does not start while an erasing job runs; (d) another tenant's jobs are
  unaffected; (e) `run_until_idle` returns only after the refresh concluded.
- `crates/control-pg/tests/refresh_beside_lane.rs` (needs `KO_TEST_DATABASE_URL`, skipped
  without like the crate's other tests): the one-refresh-at-a-time rule and both erasure
  rules hold across two `PgQueue` handles; an expired refresh lease can be taken again.
- `crates/conflict/tests/repin_pack_commits.rs`: a pack-only commit between the heads is
  harmless; one that also changes a claim is not; a tenant ontology type named like the
  pack type makes it not harmless.
- Existing tests keep passing unchanged in meaning. If one asserted that a refresh holds
  the lane, change it and say so.

## Acceptance

`scripts/adlc verify 0180` passes, and with `KO_TEST_DATABASE_URL` set
`cargo test -p ko-worker -p ko-control-pg -p ko-conflict -p ko-api -p ko-packs` passes
(report the tail). Report: the design in a few lines, every public addition, deviations,
and anything in ADR 0019 that turned out wrong.
