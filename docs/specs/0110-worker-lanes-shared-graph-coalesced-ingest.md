# 0110: The worker marks its model calls, shares its graph handle and ingests waiting sources together

- **Wave:** 51
- **Crates:** `ko-worker`, `ko-ontology`
- **Depends on:** 0105, 0107, 0108
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1, items 3 to 5)

## Files you own

`crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`,
`crates/ontology/src/lib.rs` (the re-export in 2 only).

## Goal

Three fixes landed in other crates and do nothing for background work until the worker
uses them; and a tenant has one writer, so throughput has to come from doing more per job.

## Behaviour

1. **Background lane.** Every job the worker runs is wrapped in `ko_models::background(..)`
   (spec 0108; the marker does not cross `tokio::spawn`, so wrap inside any spawn). A test
   shows a model call made deep inside a job is granted in the background lane.
2. **One graph handle.** `runtime.rs` builds a new `Graph` per call, so the scope cache of
   spec 0107 is always cold. Hold one handle, or share one `ScopeCache` per store. Export
   `forget_cached` and `CACHE_CAPACITY` from `ko-ontology` and call `forget_cached` for the
   tenant after a purge. A counted test: 50 jobs of one tenant at an unchanged commit load
   the scope table once.
3. **Measure first.** With a counting store and the mock model, record how many commits
   and model calls one saved fact costs today, by step. Put the table in your report and in
   `crates/worker/AGENTS.md`.
4. **Coalesced ingest.** When the worker leases an `Ingest` job, it also takes the other
   waiting `Ingest` jobs of that tenant with an equal `cause`, up to a stated limit of
   sources, and ingests their sources as one job. Each taken job is finished (`done`) only
   when the combined work succeeded; on failure each is failed or retried under the
   existing rules, and a single bad source must not dead-letter the others (say how: for
   example fall back to running them one by one). Dropping the runner gives all of them
   back (`abandon`, spec 0105).
   Queue contract (additive, default keeps today's behaviour):

       /// Leases up to `max` further waiting jobs of `tenant` for which `pick` is true,
       /// oldest first. Default: none.
       async fn take_waiting(&self, tenant: TenantId, max: usize,
                             pick: &(dyn Fn(&Job) -> bool + Send + Sync)) -> Vec<QueuedJob>

   Implement it for `MemoryQueue`. `crates/control-pg` implements it in spec 0111; if the
   signature must differ, say so loudly in the report.
5. **Fewer commits per fact, where this crate decides it.** If the measurement shows
   commits the worker itself makes per job that can be joined without changing an engine
   crate, join them. List the rest with the crate that would have to change.
6. Idempotence, the per-tenant lane, the retry rules of 0093 and 0105, erasure and privacy
   are unchanged. No job content in logs.

## Acceptance tests

- 1 and 2 as stated.
- 40 saves queued for one tenant are ingested in at most a stated small number of jobs,
  every fact is readable, and the commit count is lower than 40 separate ingests by a
  stated factor (counted, mock model, no sleeps).
- A combined ingest with one failing source: the others are stored, the failing one
  follows the attempts rule.
- All existing tests of `ko-worker`, and `cargo test -p ko-api`, pass unchanged.

## Out of scope

Engine crates (`ko-interview`, `ko-packs`, `ko-belief`, `ko-conflict`), `crates/control-pg`,
`crates/api`.
