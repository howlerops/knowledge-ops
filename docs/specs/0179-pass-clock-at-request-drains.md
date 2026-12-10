# 0179 (fix): the pass clock at the request-time drains

- **Wave:** 101
- **Crates:** `ko-api`
- **Depends on:** 0170
- **Plan reference:** ADR 0018 ("A due refresh goes first"); `docs/spikes/0177-mixed-load-and-model-concurrency.md` step 3

## Files you own

`crates/api/src/routes.rs`, `crates/api/src/config.rs`, `crates/api/src/serve.rs`,
`crates/api/tests/request_drain_clock.rs` (new), `crates/api/AGENTS.md`.

## Problem

Spec 0170 gave the worker a pass clock (`Worker::with_pass_clock(monotonic_clock())`) so
that a pack refresh that becomes due while a long pass is running is leased next. Only
the three background drains in `crates/api/src/serve.rs` got it. The drains a request
starts do not have it: `settle` and `spawn_worker` in `crates/api/src/routes.rs` and the
reindex drain in `crates/api/src/config.rs`. Under live saves those are the passes that
run, each judges every lease at the `now` it started with, and a refresh that became due
after that waits for the pass to end. Spike 0177 measured refreshes leased up to 53 s
after due and ADR 0018's 60 second bound failing at 5 and 7.5 saves a second; with the
clock at the three sites (`spikes/0177-load/fix.py`) they were leased 0.5 to 4.1 s after
due and the bound held.

## What to build

1. Every `ko_worker::Worker` the API crate builds for the running server uses the pass
   clock. Do it so that a future site cannot forget: one private constructor in the API
   crate (for example `fn server_worker(runtime) -> ko_worker::Worker`) used by all six
   sites, and no other `ko_worker::Worker::new` in `crates/api/src`.
2. A test, `crates/api/tests/request_drain_clock.rs`, that fails without the fix: with
   the in-memory store and the mock model made slow enough by a deterministic means
   that needs no wall-clock sleep (if the existing test seams cannot do that, say so and
   use the smallest seam that can, inside your owned files), a request-started drain
   that has several ingest jobs queued and a `PackRefresh` that becomes due after the
   pass started leases the refresh before the remaining ingest jobs. If this cannot be
   shown through the public router without a wall-clock sleep, test the constructor
   instead (the worker it returns has a pass clock) plus a source check that
   `crates/api/src` contains no other `Worker::new`, and say in the report which you did.
3. Update `crates/api/AGENTS.md` with the invariant.

## Acceptance

`scripts/adlc verify 0179` passes; the new test fails on the tree before your change
(say how you checked). No behaviour change for tests that fix the time: they build
their own workers and are not touched.
