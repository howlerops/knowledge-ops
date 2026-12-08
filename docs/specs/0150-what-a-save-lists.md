# 0150: A save's jobs do not list a whole type

- **Wave:** 78
- **Crates:** `ko-packs`, `ko-worker`
- **Depends on:** 0140, 0148
- **Plan reference:** ADR 0016; `docs/spikes/0147-load-after-the-index-catch-up-fix.md`

## Goal

Spike 0147: the worker drains 33 jobs a second at 1,084 records and 13 at 10,000.
Whole-type listings are 24% of its statements at 10,000; stack samples show
`PackBuilder::plan` > `select_with_conflicts` > `records_of::<Claim>`. Spec 0140 left
the Claim and Conflict listing for Tenant and Type pack targets and the Role listing in
`profiles_in`. When this is done, the jobs a save queues read in proportion to what the
save touched, not to the tenant.

## Files you own

- `crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`
- `crates/worker/src/**` except `text_search.rs`, `crates/worker/tests/**`,
  `crates/worker/AGENTS.md`

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. First find out, with a counting store in a test, which jobs queued by one saved
   source (follow the chain: ingest, extraction, conflict detection, pack staleness,
   pack builds, anything else) call `nodes_by_type` or `records_of` on Claim, Conflict,
   Role or any other type whose size grows with the tenant, and how many times per
   save. Report the table.
2. For each such call decide and implement one of:
   a. read by property or by the nodes the job already has in hand instead;
   b. if the job is building a Tenant or Type pack (whose content is by nature drawn
      from the whole tenant), do not rebuild it once per save: mark it stale and
      rebuild at most once per period or on read, using whatever the pack staleness
      model already has (read `crates/packs/src/stale.rs`, ADR and spec 0140 first).
      Do not invent a new scheduling mechanism if the tick or the stale mark can
      carry it; say which you used.
   c. if neither is possible inside your lane, leave it and report why.
3. A pack served to a reader is never older than the staleness rules already promise;
   if you change when a pack is rebuilt, state the new promise in
   `crates/packs/AGENTS.md` and keep every existing test passing unchanged. If an
   existing test pins a rebuild per save, do not edit it: report it.
4. Node-by-node loops in your lane that have the ids in hand use `Store::get_nodes` /
   `View::nodes` (spec 0148): `crates/packs/src/build.rs` around 158 and 635,
   `crates/packs/src/stale.rs` around 39 and 103.

## Acceptance tests

- `crates/worker/tests/save_reads.rs::a_saves_jobs_list_no_growing_type`: a tenant
  with 50 sources and one with 400; run one more save's jobs to the end on each with a
  counting store; no whole-type listing of Claim or Conflict, and the number of store
  calls differs by less than 20% between the two sizes. If item 2c applies, the test
  names the remaining calls explicitly rather than hiding them.
- `crates/packs/tests/pack_reads.rs`: added cases for whatever changed in 2a/2b.

## Out of scope

`ko-conflict`, `ko-answer`, `ko-chat`, the store, the number of model calls per save.
