# 0164: Packs are refreshed on a delay

- **Wave:** 90
- **Crates:** `ko-worker`, `ko-interview`, `ko-packs`, `ko-answer`, `ko-api`, `ko-control-pg`
- **Depends on:** 0158, 0162, 0165
- **Plan reference:** ADR 0018; ADR 0016

## Goal

Build ADR 0018: the save's job stops rebuilding packs; one pending refresh per tenant
runs after a delay and rebuilds what became stale since the last one.

## Files you own

- `crates/worker/src/**` except `text_search.rs`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`
- `crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`
- `crates/interview/src/**`, `crates/interview/tests/**`, `crates/interview/AGENTS.md` (the ingest pipeline
  calls the pack refresh; it needs a way to leave it out, additive, default unchanged)
- `crates/answer/src/**`, `crates/answer/tests/**`, `crates/answer/AGENTS.md`
- `crates/api/src/**`, `crates/api/tests/**`
- `crates/control-pg/src/**`, `crates/control-pg/tests/**`, `crates/control-pg/migrations/**`
- `docs/DEPLOY.md` (the new setting only)

## Public API (contract)

No removals or signature changes. Additions allowed; list them. `PackBuilder::refresh`
and `refresh_many` keep their meaning (they rebuild now).

## Behaviour

1. **Setting.** `Worker` (or `Runtime`) gets a pack refresh delay, default
   `Duration::ZERO`: at zero everything behaves exactly as today and every existing
   test passes unchanged. The server reads `KO_PACK_REFRESH_DELAY_SECS` (0 to 3600,
   default 30) and documents it in `docs/DEPLOY.md`.
2. **Save path, delay above zero.** The ingest group does everything it does today
   except the pack refresh. Instead it makes sure one pending pack refresh exists for
   the tenant, due at (time of the first commit it has not covered) + delay. A second
   group before it runs does not move the due time later and does not add a second
   job. Find how the group passes its commits to `refresh_many` today and keep that
   information for the refresh: either the job carries the commit the last refresh
   covered and the refresh takes everything since from the log, or the builder's own
   record does; it must survive a restart and a merge or gap falls back to a full
   staleness check.
3. **The refresh job.** A new job kind, one per tenant. It is not run before it is
   due: the queue (memory and Postgres implementations) must be able to hold a job
   until a time; add that to the queue in the smallest way that fits it (a `not_before`
   on the job row, respected by the lease) and say what you did. When it runs it
   rebuilds every pack stale since the last refresh with `refresh_many` (one commit,
   spec 0158), in the tenant's lane like any job. If saves arrive while it runs, the
   next refresh is scheduled for them. A failure retries by the queue's rules and
   never loses the fact that packs are due.
4. **Not delayed.** Erasure, retraction, settle and purge paths rebuild the packs that
   cite removed text at once, exactly as today, whatever the delay. Test that a
   retracted or erased claim's text is in no pack after its job, with a pending
   delayed refresh outstanding and without one.
5. **Tick and other callers** that refresh packs (`Tick` refreshes popular subjects)
   keep working; they must not run a refresh of the same tenant concurrently with the
   delayed one (the lane already ensures that; confirm).
6. **Answers.** When the answer path loads a pack and it has, among the claims it
   found for this question, an active claim about the pack's target that the pack does
   not cite and that was committed after the pack was built, the pack is "behind":
   find how the answer uses a pack's summary and citations today
   (`crates/answer/src/{engine.rs,compose.rs}`, `best_pack`) and make a behind pack
   never override or hide the newer claim, and never be the only evidence presented as
   current. Use only what the answer already read; add no store read per ask beyond a
   constant. If packs carry no usable build marker for this, report it instead of
   adding a write per save.
7. **Reads of a pack by the API** show when it was built, if they do not already;
   report what exists.
8. **Tenancy.** The new job and its queue state are per tenant and take `&TenantCtx`
   wherever they touch tenant data.

## Acceptance tests

- Delay zero: the whole existing suite of the five crates passes unchanged.
- Delay above zero (tests drive time through the worker's `now`, no sleeps):
  - after an ingest group, claims are present, no pack was rebuilt, one refresh job is
    pending with the right due time; running the worker before the due time does not
    run it; at the due time it runs and the packs equal those the inline path builds
    for the same saves (equivalence on fixed inputs);
  - three groups before the due time: one refresh job, one rebuild per stale pack, the
    due time is that of the first group;
  - saves during a refresh get their own refresh after it;
  - a restart between the group and the due time (new `Runtime` on the same store and
    queue, memory and Postgres) still runs the refresh;
  - a failing refresh is retried and the packs end up built;
  - the erasure and retraction cases of Behaviour 4;
  - the Postgres queue holds a job until its time (needs `KO_TEST_DATABASE_URL`), and
    other jobs behind it are not blocked by it.
- Answers: a tenant where a pack says X and a newer uncited claim says Y about the
  same target: the composed answer's evidence and prompt put Y first and mark the pack
  as older (assert on the request sent to the mock model and on the answer's
  citations); with the pack rebuilt the behaviour is as today.
- `ko-api`: the setting parses, rejects out-of-range values, defaults to 30, and a
  server test with delay 0 behaves as today.
- Model calls for 3 groups touching the same subject: fewer with the delay than
  inline (count them).

## Report

What the queue change is, where the "covered up to" record lives, what the answer
path does with a behind pack, model calls before and after in your tests, deviations,
and anything in ADR 0018 that turned out wrong.
