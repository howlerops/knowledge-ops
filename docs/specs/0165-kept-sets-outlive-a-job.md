# 0165: The kept sets of packs and conflict detection outlive a job

- **Wave:** 89
- **Crates:** `ko-worker`, `ko-packs`, `ko-conflict`
- **Depends on:** 0156, 0161, 0163
- **Plan reference:** ADR 0016 ("After the lookup fixes and grouped Remember jobs"); `docs/spikes/0163-load-after-lookups-and-remember.md` ("Finding on 0161", `spikes/0163-load/diag.patch`)

## Goal

Specs 0156 and 0161 keep, per tenant, ids of open conflicts (`crates/packs/src/conflicts.rs`)
and of claims by subject (`crates/conflict/src/carry.rs`), advanced from the log, so
that the next job does not read them again. They were built on the belief that the
worker keeps one `PackBuilder` and one `ConflictEngine` per tenant for the life of the
process. It does not: `Runtime::tenant` (`crates/worker/src/runtime.rs`) builds a new
`TenantRuntime` for every job. Spike 0163 measured the result: by-subject reads did not
fall (729 a group), half of them for subjects an earlier group had read. Make the sets
live as long as the `Runtime`.

## Files you own

- `crates/worker/src/**` except `text_search.rs`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`
- `crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`
- `crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. Each kept set becomes a handle that can be shared (`Arc`), created by the
   `Runtime` once and given to every `PackBuilder` and `ConflictEngine` it builds
   (builder methods such as `with_kept(...)`; a builder or engine made without one
   keeps a private set as today). The state is owned by the `Runtime`, never a
   process-wide static: two `Runtime`s in one process (tests of a restart, two stores)
   share nothing.
2. Per tenant, as today: nothing of one tenant is used for another.
3. The worker's purge drops the tenant's sets in the `Runtime`'s handles (today's
   calls in `crates/worker/src/tenant.rs` act on a per-job object and drop nothing
   that lasts). Any other history rewrite or tenant removal the worker performs does
   the same; list what you found.
4. Concurrency: jobs of one tenant run one at a time, but requests and `Tick` may
   build packs or detect in the same process. The handles must be correct when two
   tasks of one tenant use them at once (take and give back, or a lock; a set taken by
   one task makes the other read as before, never wait on a model call). Show it with
   a test.
5. Memory: the caps of 0156 and 0161 hold per tenant; add a cap on the number of
   tenants kept in a `Runtime` (drop the least recently used) and say what it is.
6. A failed or cancelled job leaves the set either advanced correctly or dropped,
   never half updated.
7. Check the other per-builder state for the same mistake and report it (do not fix
   outside this spec): anything in `ko-packs`, `ko-conflict`, `ko-belief`, `ko-chat`,
   `ko-answer` documented as lasting "for the builder" or "for the engine".

## Acceptance tests

- `ko-worker`, with a counting store: two ingest groups of one tenant run by one
  `Worker` as separate jobs; the second group's `Claim` by `subject` reads are bounded
  by its new claims' subjects, not by their linked nodes, and its conflict status reads
  are zero (assert both; say what they were before).
- Results identical to a `Runtime` with the kept sets off, on fixed inputs (packs,
  conflicts, model requests).
- Purge: after the worker's purge job, the next job reads afresh (count) and nothing of
  the erased claim is held.
- Two `Runtime`s on one store share nothing.
- Two tasks of one tenant at once (Behaviour 4).
- The tenant cap evicts and the evicted tenant still gets correct results.
- All existing tests of the three crates pass unchanged, with `KO_TEST_DATABASE_URL`
  set for `ko-worker`; also run `cargo test -p ko-api` with it and report.

## Report

Reads before and after in the worker test, what 7 found, deviations.
