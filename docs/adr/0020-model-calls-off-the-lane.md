# ADR 0020: Model calls are made beside the tenant's lane, not in it

- **Status:** proposed 2026-12-10 by worker w0192 (spec 0192), built under the owner's standing
  instruction for ADR 0019 ("the most performant option regardless of the refactor required").
  The owner approves or reverses it with the merge.
- **Date:** 2026-12-10

## Context

Spike 0181: with a model that takes 0.2 s one tenant lane spends about 167 ms a save, 82.5 ms of it
in conflict detection, 35 in extraction, 10 in beliefs, 19 in re-pin rewrites. Almost all of the
first two is waiting for model calls while the lane is held. One lane is 8 to 13 times short of
ADR 0016's 50 saves a second. ADR 0019 took the pack refresh out of the lane; its last paragraph
left the same idea for the calls of extraction and detection "measured first". 0181 measured it.

What makes it possible: since specs 0172 to 0180 every step that plans against a head, calls the
model and then commits is written pinned to that head, and when the head moved it either writes
again on the new head (when what it read is unchanged, `ko_conflict::repin`) or fails with
`HeadMoved` and the job runs again. The lane is no longer what makes a job's result correct; it
keeps two jobs from losing each other's race over and over.

## Decision

**The rule.** A result computed against head H is committed at head H' only if what it depends on
is unchanged between them; otherwise it is computed again (at most twice) and then computed on the
lane, as before. The lane is held to read a pinned head and to commit, not while a model call is
in flight.

**What leaves the lane now.** An `Ingest` group (one job, or several coalesced) runs in two
stages. Stage one holds the lane: sources read, extraction requested and committed (this is
`ko_interview::Extractor`, which this spec does not change, so its one request per window still
waits on the lane). Stage two does not: the conflict checks (`ConflictEngine::plan_detect`: the
candidate reads at a pinned head, every pairwise model check, the cross-subject second check) are
made with no lane, no lock and no write. Then the group takes the lane for its commit phase:
`apply_detect` (the findings, in one commit), the sweep, beliefs, the marker, and the packs when
there is no pack delay. The index update and the graph events (which embed claims) run after the
lane is released. The next group's stage one runs while this group's checks wait for the model.

**What a plan depends on, and how it is checked.** Detection's findings are
`(new claim, candidate, relation)` triples; what is recorded from them (conflicts, edges,
questions, merges) is computed from the conflicts and edges at the head the write is made on, which
is read again at commit time. So a plan stays valid across any commit that leaves the claims it
names as the model saw them. `apply_detect` reads every claim the plan names (the new claims and
the candidate of each finding) at the head it commits on and compares them with what the plan read,
belief left out (rescoring never changes what a check means); a claim that differs or is gone makes
the plan stale and nothing is written. A claim the plan did not name, added in between, is later
than the plan in the order of saves (it is compared with the plan's claims by its own group's
detection), so it is not read. A plan with no findings writes nothing and needs neither head nor
lane. A stale plan is made again at most twice (`MAX_REPLANS`), then detection runs on the lane as
before (`ConflictEngine::detect`).

**Ordering of a tenant's saves.** Groups end in the order their extractions were committed (a
per-tenant chain, `Flight::turn`): group B's checks begin after group A has ended, so B's checks see
A's claims, A's conflicts and A's index entries, and A's findings are never written after B's. At
most `Runtime::with_model_phase_in_flight` (default 2) groups of a tenant are between their
extraction and their end: one in its model phase, one waiting; the lane takes the next group from
the queue only when one ends, so groups stay as big as the backlog, which is what makes them cheap
per save. `0` or `1` keeps today's single stage.

**Erasure.** A claim erased (retracted) while the checks run is a changed claim: the plan is stale
and is made again without it. An erased source is refused at commit by the graph (spec 0187), in
stage one as before; stage two commits nothing derived from a source. `Settle` and `PurgeErased`
take the lane (and the refresh slot) as before and do not wait for a group's model phase: a purge
rewrites history under the same commit ids, and a plan names claims by id and compares their
content, so a purge that redacts or removes a claim makes the plan stale, never wrong.

**Limits toward the provider.** The model limiter (`ko_models`, `KO_MODEL_MAX_CONCURRENCY`, 8 by
default) still bounds what reaches the provider and keeps asks ahead of background calls; the
provider's 429s are absorbed by the resilient wrapper's retry and back-off as before. The new
bound is per tenant: at most one group's checks run at a time (the chain above), so a tenant with
a backlog cannot take more than its model phase's share of the limiter's places away from the
other tenants, and the lane of one tenant never waits for another's. Fairness between tenants is
the limiter's FIFO background queue plus this per-tenant bound.

**Crash recovery.** A group's jobs stay leased by the worker that holds them for the whole of both
stages (heartbeat as before). A crash loses the model results in memory; the lease expires and the
jobs run again from the start, which is idempotent (spec 0105's rule, unchanged). A group whose
stage two fails is run again on the lane (a lost head race: the job at once, as `run_in_lane`;
any other error: the queue's rule; several coalesced jobs: each alone). Dropping the drain gives
every leased job back.

**Memory and Postgres queues, two processes.** No queue change: the lane is per process and
`next_lane_for_at` already hands out more than one lane job of a tenant when the lane is free. A
second process on the same database already ran jobs of one tenant beside the first, and the
pinned commits and the claim comparison above are what make that safe; nothing here relies on the
in-process lane for correctness.

## What is off the lane, and what is not

Off the lane (stage two of an `Ingest` group): the conflict checks of `ConflictEngine::plan_detect`,
that is every candidate read and every model request of detection (the pairwise checks and the
cross-subject second check). Nothing else.

Still on the lane, with the model call inside it:

- **Extraction's model request.** `ko_interview::Extractor::extract` reads at a pinned head, calls the
  model and commits in one function that this spec does not own (`crates/interview` is another
  item's lane). The worker cannot release the lane inside it without a wrapper around the chat
  model, and that is not safe: releasing the lane for the request lets the previous group's
  `apply_detect` commit (and any other job) move the head under an extraction that re-pins only over
  a narrow set of harmless commits, so a busy tenant would redo extraction's model calls, which costs
  more than it saves. It needs a split of the extractor into a plan and a write, or a wider
  harmless set in `ko_conflict::repin` checked against everything extraction reads (entity listings
  by type, open questions by text). Left as a follow-up for the interview item.
- **`Job::Detect`** (queued only by a correction of a claim, `Runtime::correct`): not staged. It is
  rare and is not on the save path; it runs `ConflictEngine::detect` on the lane as before.
- Beliefs, the sweep (which makes model calls only when an open conflict has a new claim on its
  subject), the marker and, with no pack delay, the packs. Remember jobs are unchanged.

## Consequences

- The lane time of a save falls by detection's model rounds; measured in
  `docs/spikes/0192-model-calls-off-the-lane.md`.
- A group's checks may be made twice when a claim they name changes (an erasure, a correction).
- A save is stored (extraction committed) before its conflict checks are made, as before; the
  checks now may end a model round after the next group's claims were extracted.
- Lane holds are logged (`ko_worker::lane`, one line each: tenant, what held it, milliseconds), and
  one line per group says how long its model phase took off the lane.

## Addendum 2026-12-14: extraction beside the lane (spec 0225)

The deferred step is done. `ko_interview::Extractor` is split into a plan (`plan_window`: the
window's request at the head as it is, its model calls, no lane, no write) and a write
(`write_window_plan`, on the lane: the read-set rule of this ADR applied to the window's sources,
the claims its request listed and the ontology, then the same commit `extract` makes, or `Stale`).
A stale window is planned again at most `ko_interview::MAX_REPLANS` (2) times, then extracted on
the lane as before. An `Ingest` group now holds the lane only to start and for each window's
write; it takes its place in the order of conflict checks at its last window's write, so groups
still end in the order their extractions were committed. `with_model_phase_in_flight` also bounds
the groups of a tenant that are extracting; `0` or `1` keeps everything on the lane.
`Job::Detect` and the interview's own completion still extract on the lane.

## Addendum 2026-12-14: correction checks, re-check batches and interview work (spec 0226)

The two jobs the 0225 addendum left on the lane, and the re-check pass of spec 0199, now follow
the rule of this ADR when `with_model_phase_in_flight` is 2 or more:

- **`Job::Detect`** (a chat correction) and **each `RecheckConflicts` batch** hold the lane only
  to start; a batch reads its pass, scope and statements there. Each takes its place in the order
  of the tenant's groups at once (`Flight::take_off` on the lane), so groups committed before it
  end first and later ones wait for it: its findings are never written after a later group's. It
  plans beside the lane (`plan_detect`; a batch with the pass's counted model and scope), drops the
  claims erased meanwhile and applies on the lane (`apply_detect`, the read-set rule above; a stale
  plan is made again at most twice, then `detect` on the lane). The settle, the index and the graph
  events, and a batch's cursor, counters and next job, stay on the lane as before. `DetectPlan`
  now carries the claims the model gave no usable answer for, so a batch counts them as `detect`
  did. A lost head race reruns the job whole on the lane.
- **`Job::InterviewWork`** holds no lane while the interviewer's next question is asked
  (`Sessions::next_message` reads, asks and writes pinned to the head it checked, as the request's
  own writes do); the completion and the job's flag writes take the lane; a finished interview's
  sources go through the staged ingest of spec 0225 inside the job, so `done` still means the
  knowledge is in (ADR 0013). The job counts toward the bound once it holds its interview's lock.
  Lock order is the interview's lock, then the lane, so a staged interview job is never rerun
  with the lane held: a lost race is rerun beside it, then goes through the queue's rule.

Not changed, still on the lane with any model call they make: beliefs and the sweep in a commit
phase (as above), and the pack builds of `settle_commits` when packs are not delayed; the other
job kinds (`Remember`, grouped by spec 0162; `Settle`; `FindGaps`; `RunSkill`; `Sync`; `Tick`);
and every job when `with_model_phase_in_flight` is 0 or 1.
