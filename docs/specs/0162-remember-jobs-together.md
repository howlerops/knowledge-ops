# 0162: Remember jobs of a tenant run their model calls together

- **Wave:** 87
- **Crates:** `ko-worker`, `ko-chat`
- **Depends on:** 0155, 0159
- **Plan reference:** ADR 0016 ("After the four job fixes"); `docs/spikes/0159-load-after-job-reads.md` (section 5, the model-latency row; section 6 point 3)

## Goal

With a model of 0.2 s a call, the held backlog of 1,260 saves takes 490 s and 53% of
it is the 1,260 `Remember` jobs: each makes one model call and they run one after
another in the tenant's lane (207 ms each). An ingest group already makes its model
calls several at once. Do the same for `Remember`: the waiting jobs of a tenant are
taken together, their model calls run concurrently under the model limiter, and
their writes are committed after.

## Files you own

- `crates/worker/src/**` except `text_search.rs`, `crates/worker/tests/**`,
  `crates/worker/AGENTS.md`
- `crates/chat/src/**`, `crates/chat/tests/**`, `crates/chat/AGENTS.md`

## Public API (contract)

No removals or signature changes. Additions allowed; list them. `ChatEngine::remember`
keeps working for one turn.

## Behaviour

1. The worker takes up to N waiting `Remember` jobs of one tenant as one group (the
   way `Ingest` jobs are coalesced: read that code, `Worker::with_max_coalesced`, the
   `Group` type and its failure path). N is a constant with a builder override; choose
   it against the model limiter's background share and say why.
2. For the group: the reads each turn needs, then the model calls concurrently (never
   more in flight than the limiter allows; the limiter decides, not a second cap that
   starves requests), then the memory writes. The memories written are those the
   one-at-a-time path writes for the same turns in queue order: where two turns of the
   group concern the same person, the later turn's decision must see the earlier
   turn's memory exactly as it does today (process such turns in order, or split the
   group at that point; do not guess).
3. One commit for the group's writes if the result is identical to separate commits
   for readers after the group ends; otherwise separate commits. Say which and why.
4. A turn whose model call fails does not fail the others: it is retried as its own
   job by the queue's rules, as the ingest group's failure path does.
5. Lost head race: the group reruns without repeating model calls whose inputs did not
   change, if you can show the inputs are the same; otherwise it reruns as today. Say
   which.
6. Still one lane per tenant: a Remember group and an Ingest group of one tenant do
   not run at once. The per-job read scope (0155) covers the group.
7. Memory off for a person, and intents that write nothing, return before any model
   call as today.

## Acceptance tests

- Equivalence on fixed inputs (several threads, several people, two turns about one
  person in one group, a correction): same memories, same order of versions, as the
  one-at-a-time path. Keep that path callable for the test.
- With a model that records when each call starts and ends (no wall-clock sleeps: use
  a gate the test opens): K jobs of different people have K calls in flight at once,
  up to the limiter's allowance; two turns of one person are not in flight together
  if 2 requires order.
- One failing call: the other memories are written, the failed job is back in the
  queue once, nothing is dead-lettered early.
- A head moved by another writer during the model calls: the result is correct and
  the calls are not repeated (or are, if you chose so in 5; then assert that).
- An `Ingest` job waiting behind a `Remember` group of the same tenant does not start
  until the group ends.
- All existing tests of both crates pass unchanged; run with `KO_TEST_DATABASE_URL`,
  and also `cargo test -p ko-api` with it (report; do not edit it).

## Report

N and why, what is committed together, what a rerun repeats, deviations.
