# 0106: Jobs outlive the request; audit and ask retry lost races; honest acknowledgement

- **Wave:** 44
- **Crates:** `ko-api`, `ko-chat`
- **Depends on:** 0093, 0095
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1)

## Files you own

`crates/api/src/**`, `crates/api/tests/**`, `crates/api/AGENTS.md`, `crates/chat/src/**`, `crates/chat/tests/**`, `crates/chat/AGENTS.md`

## Goal

From spike 0095 (`docs/spikes/0095-large-tenant-load-rerun.md`, bottleneck 2 and "Anything
that broke" 2 to 4):

- `routes.rs` `settle` runs the queue drain inside the request's own future. A client that
  goes away drops a job mid-run.
- `audit.rs` (lines 49 to 74), `scim.rs` (about 432) and `model_settings.rs` (about 372)
  give up after 5 lost head races and answer 500, after the write they audit was stored.
- An ask returns `head_moved` to the client after the chat engine's 5 tries (1.4 to 10
  percent of asks at 8 or more writers).
- A save answers as if stored while its job may wait minutes; nothing shows backlog or
  dead letters.

## Behaviour

1. **Reproduce first** for each of the first three.
2. The drain started by a request runs in a task that does not end when the request does
   (`spawn_worker` exists). A request that waited for the drain before may still wait for
   it, so single-writer behaviour and existing tests are unchanged; dropping the request
   does not cancel the job.
3. One shared helper retries a commit on a lost head race against the new head (bound 100,
   as `JobRetry`), used by audit, SCIM and model settings. No 500 for a lost race after the
   audited write was stored; if the bound is ever hit the response says so truthfully.
4. The ask path retries a lost head race itself until it succeeds or the same bound is
   hit; the client sees `head_moved` only then. State where the retry lives (`ko-chat` or
   the route) and why.
5. **Honest acknowledgement.** The save responses that queue work carry a field saying
   whether the work is already stored or only accepted (additive; existing fields
   unchanged). Admins get the queue's waiting count and dead-letter count and kinds (no
   content) through the existing admin surface; add a route only if none fits and list it
   in the report. Uses only existing `JobQueue` methods.
6. Tenancy and privacy rules unchanged; no job content in any response or log.

## Acceptance tests

- A request dropped while its job runs: the job completes and the write is readable.
- 8 concurrent uploads: no 500, every file has its audit record.
- 8 concurrent writers asking and saving: no `head_moved` reaches a client.
- The accepted/stored field and the admin counts, including a dead-lettered job.
- All existing tests of both crates pass unchanged (`ko-api` has 263).

## Out of scope

`crates/worker`, `crates/control-pg`, the UI, the model limiter.
