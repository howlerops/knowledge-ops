# 0105: Interview work and ingest survive lost races; a dropped runner strands nothing

- **Wave:** 44
- **Crates:** `ko-worker`
- **Depends on:** 0093, 0095
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1)

## Files you own

`crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`

## Goal

Spike 0095 (`docs/spikes/0095-large-tenant-load-rerun.md`, "Anything that broke" 1 and 3,
bottleneck 2) found three faults left after 0093, all in this crate:

- Interview work loses replies with 4 or more concurrent interviewers (1,829 of 2,110).
  Suspected, not proven: `tenant/interview_work.rs` (about lines 409 to 441) turns every
  error, a lost head race included, into a `failed` flag and returns `Ok`, so the 0093
  retry never runs.
- `RuntimeError::is_head_moved` (`error.rs`) does not look inside every engine error that
  can wrap a store error (ingest's conflict, belief and pack variants), so some lost races
  are still counted as job failures.
- `MemoryQueue` keeps a leased job leased for ever when the future running it is dropped.

## Behaviour

1. **Reproduce first.** A failing test for each fault before its fix. If the cause of the
   interview loss is not the suspected one, find and fix the real one and say so.
2. A lost head race anywhere inside interview work is retried against the new head under
   the existing `JobRetry` rule; a reply the API acknowledged is ingested or the job is
   dead-lettered and logged, never dropped with `Ok`.
3. `is_head_moved` is true for `StoreError::HeadMoved` however deeply any engine error
   wraps it. Prefer a structural walk that cannot fall behind when a variant is added
   (state how); add a test per engine error type.
4. In `MemoryQueue`, a job whose runner went away is leasable again (a lease guard that
   requeues on drop, or equivalent) with its attempt count unchanged. `done` and `failed`
   behave as before.
5. No change to the `JobQueue` trait's existing methods. If `crates/control-pg` needs a
   matching change, report it; do not edit it.

## Acceptance tests

- `crates/worker/tests`: 8 concurrent interviews of one tenant with 10 replies each, mock
  model, no sleeps: every acknowledged reply is ingested, nothing dead-lettered.
- A job future dropped mid-run on `MemoryQueue` is run again by the next drain.
- `is_head_moved` cases as in 3. All existing tests pass unchanged.

## Out of scope

Group commit, the model limiter, `crates/api`, `crates/control-pg`.
