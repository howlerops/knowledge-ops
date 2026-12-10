# 0114: Interactive writes do not hand `head_moved` to the client

- **Wave:** 54
- **Crates:** `ko-api`
- **Depends on:** 0106
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Result of the rerun, step 1)

## Files you own

`crates/api/src/**`, `crates/api/tests/**`, `crates/api/AGENTS.md`. If the retry has to
live in a lower crate (`ko-interview`, `ko-chat`, `ko-files`, `ko-graph`), stop and report
the exact change you need; do not make it.

## Goal

Spike 0112 (section 2 and limit 3; response bodies in
`scripts/load/results/0112-diag-409-bodies.jsonl`): on the persistent server a commit takes
1 to 5 s, so with 4 or more concurrent writers the routes that create a thread, create and
start an interview, answer an interview and upload a file answer
`409 {"code":"head_moved"}`. No interview completed at 4 or 8 concurrent interviewers. On
the in-memory server the same routes pass only because commits are instant. Spec 0106 gave
the audit ledger, SCIM, model settings and the chat turn a bounded retry; these routes
were not covered.

## Behaviour

1. Find every route that writes to the tenant graph and can return `head_moved`. List them
   in your report with what each does on a lost race today.
2. Each such route retries a lost head race itself, re-reading what it must re-read so the
   retried write is still correct (state per route why a retry cannot apply a stale
   decision, double-apply an effect, or bypass a permission check made on the old head).
   Bound: the same order as `audit::commit_retrying`; past the bound the route answers
   `503` with a retryable code, not `409`. Routes where the client supplied an expected
   version on purpose (optimistic concurrency that is part of the API, for example the
   merge route) keep their `409`; name them.
3. Leave `admin.rs` `put_clearances`, `custom.rs` and the merge route's counts alone unless
   they fall under 2; if you raise them, say so.
4. Tests need slow commits without sleeping: wrap the test store so that a commit yields to
   other tasks or loses a configurable number of races (see `FlakyQueue` and the helpers in
   `crates/api/tests/common/mod.rs`, and how 0106's `concurrent_writes.rs` forces races).

## Acceptance tests

- With a store that makes every commit lose N races (N below the bound): thread creation,
  interview create, start and reply, and file upload each succeed, with one effect each
  (one thread, one interview, one stored file, one audit entry).
- 16 concurrent interviews on the test world with forced races: all complete, no reply
  lost, no `409` seen by a client.
- Past the bound: `503` with the retryable code, and nothing half-written that a retry by
  the client would duplicate (or state exactly what remains and why it is safe).
- All existing `ko-api` tests pass unchanged.

## Out of scope

The store; the worker; making commits faster.
