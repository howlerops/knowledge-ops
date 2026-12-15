# 0226: Correction checks, re-check batches and interview work make their model calls beside the lane

- **Wave:** 118
- **Crates:** `ko-worker` (the three jobs run beside the lane), `ko-conflict` (a plan keeps the
  claims the model gave no usable answer for)
- **Depends on:** 0225 (extraction beside the lane), 0199 (the conflict re-check pass), 0192
  (ADR 0020, detection beside the lane)
- **Plan reference:** `docs/adr/0020-model-calls-off-the-lane.md` and its 0225 addendum (what was
  still on the lane: `Job::Detect` and the interview's own completion); the owner's request to
  finish moving model calls out of the tenant's lane

## Goal

After spec 0225 an upload's or a save's `Ingest` group holds the tenant's lane only to start and
to write. Three jobs still made model calls with the lane held, so a save or an erasure queued
behind them waited for the model:

1. `Job::Detect` (queued by a chat correction) ran `ConflictEngine::detect` on the lane.
2. Each batch of the conflict re-check pass (`Job::RecheckConflicts`, spec 0199) ran `detect`
   on the lane.
3. `Job::InterviewWork` ran wholly on the lane: the interviewer's next question
   (`Sessions::next_message`, one model call per reply) and, when the interview was finished,
   the ingest of its replies (`run_ingest`: extraction and conflict checks).

When this is done each of them holds the lane only to start and to write, as an `Ingest` group
does, and the results are the ones the lane gives.

## Files you own

`crates/worker/**`, `crates/conflict/**` (the small addition below),
`docs/adr/0020-model-calls-off-the-lane.md` (a dated note), this spec, `work/items/0226.toml`.

## Public API (contract)

All additive.

`ko-conflict`:

```rust
impl DetectPlan {
    /// The claims whose check got no usable answer from the model, in claim order (what
    /// `Detection::unchecked` says after `detect`). `apply_detect` returns them in its
    /// `Detection`, written or not.
    pub fn unchecked(&self) -> &[ClaimId];
}
```

`ko-worker`: no new public item. `Runtime::with_model_phase_in_flight` now also bounds these
three jobs (rule 5).

## Behaviour

1. **Detect.** With `with_model_phase_in_flight` 2 or more, a `Detect` job holds the lane only to
   start: it is counted as a group of the tenant and takes its place in the order of the tenant's
   groups at once (`Flight`), so groups whose extraction was committed before it end first and
   later groups wait for it. Then, beside the lane, it drops the claims that are erased (spec 0187)
   and plans (`ConflictEngine::plan_detect`); on the lane it drops the claims erased meanwhile and
   applies the plan (`apply_detect`). A stale plan is made again, at most `MAX_REPLANS` (2) times,
   then detection runs on the lane as before (`detect`). Then, still on the lane, the settle of
   `settle_commits` (withdrawn conflicts, the sweep, beliefs, packs), the index and the graph events
   of the commits made after the head read on the lane, as before. A job whose claims are all erased
   writes nothing.
2. **Re-check batches.** A batch reads its pass, its scope and its statements on the lane at the
   start (and ends a pass that is out of calls or out of statements there, as before). Then, as a
   `Detect` job: its flight, the plan beside the lane with the pass's counted model
   (`CountingChat`) and its scope (`for_pass`), the apply on the lane, a stale plan made again at
   most twice and then `detect` on the lane. Then on the lane, as before: the batch's settle, the
   index, the graph events, the cursor and the counters (`checked`, `model_calls`, `unchecked`,
   `hold`, `contradictions`, `conflicts_opened`), the pass written (`advance_recheck`) and the next
   batch queued. A request refused at the ceiling writes nothing of the batch and stops the pass
   at its ceiling, as before. The counted model counts every request a batch makes, those of a
   plan made again included.
3. **Interview work.** An `InterviewWork` job lets the lane go at once and is counted as a group
   of the tenant from the moment it holds its interview's lock (`InterviewLane::working`), so a
   second job of the same interview that only waits for the lock (a reply and a finish request
   each queue one) holds up nothing. The interviewer's next question
   (`Sessions::next_message`: read, model call, a write pinned to the head it checked) is made
   with no lane, as the request's own writes are. The interview's completion
   (`Sessions::complete`) and the job's flag writes take the lane. The ingest of a finished
   interview's replies is the staged ingest of spec 0225 run inside the job, under the job's
   per-interview lock (`InterviewBoard`): the lane to start, extraction window by window beside
   it, the group's place in the order of groups at its last window's write, the conflict checks
   beside the lane and the commit phase (findings, sweep, beliefs, the metric, the ingest markers)
   on it. So `done` still means the knowledge is in (ADR 0013), a reply is marked once, a retry
   ingests only what is unmarked, `InterviewTurns` is metered at the completion and
   `SourcesIngested` by the ingest, both as before.
4. **Lost races.** A lost head race of a `Detect` job or a batch beside the lane runs the job again
   whole on the lane, as an `Ingest` group's second stage does. An `InterviewWork` job that loses
   a head race is run again beside the lane, at most `JobRetry::head_moved_retries` times, then
   it goes through the queue's rule: it is never rerun with the lane held, because it takes its
   interview's lock first and the lane second (an interview's job never waits for the lane while
   another of its jobs holds the lane and waits for the lock).
5. **Bounds and order.** These jobs count toward `with_model_phase_in_flight` as ingest groups
   do: the drain takes a tenant's next lane job only while fewer than that many of its groups and
   jobs are under way. A job's findings are written in its place in the order of the tenant's
   groups (ADR 0020): never after those of a group that took its place later.
6. `0` or `1` keeps all three on the lane, as before (`run_in_lane`).

## Acceptance tests

`ko-conflict` `tests/detect_plan.rs`: `a_plan_keeps_the_claims_the_model_gave_no_answer_for`.

`ko-worker` `tests/model_calls_beside_lane.rs`:

- `a_save_goes_ahead_while_a_corrections_check_waits_for_the_model` (1, 5)
- `a_claim_erased_while_its_check_is_planned_writes_nothing` (1)
- `a_stale_check_plan_is_made_again_and_writes_what_the_lane_would` (1)
- `checks_beside_the_lane_write_what_the_lane_writes` (1, 6: caps 0, 1, 2, 4)
- `a_save_goes_ahead_while_a_recheck_batch_waits_for_the_model` (2, 5)
- `a_recheck_beside_the_lane_finds_and_counts_what_the_lane_does` (2, 6: conflicts, cursor and
  counters equal for caps 0, 1, 2, 4)
- `a_save_goes_ahead_while_the_interviewer_waits_for_the_model` (3)
- `a_save_goes_ahead_while_a_finished_interviews_extraction_waits` (3)
- `a_finished_interview_writes_what_the_lane_writes_once` (3, 6: claims and conflicts equal for
  caps 0 and 2; replies marked once; one extraction; metrics equal)

Every existing test of `ko-worker`, `ko-interview`, `ko-conflict`, `ko-chat`, `ko-api` and
`ko-store-pg` passes.

## Notes on the build

- One existing test changed: `recheck.rs::live_saves_wait_for_one_batch_at_most` asserted that a
  save queued behind a pass is extracted after exactly the first batch's checks (7 model calls).
  Beside the lane the save waits for none of them (it was extracted before any, in the run that
  found this), which is the point of this spec, so the test now runs with
  `with_model_phase_in_flight(1)`, the on-lane bound it states; the staged counterpart is
  `a_save_goes_ahead_while_a_recheck_batch_waits_for_the_model`.
- `DetectPlan` dropped `Detection::unchecked` (it was filled in the plan's run and not carried):
  harmless for a save group, wrong for a re-check batch (`unchecked`, `hold`). Hence the
  `ko-conflict` addition.
- While an interview job answers replies it counts toward the tenant's bound: with the default
  of 2, two interviews of one tenant answering at the same moment make a save wait for one of the
  answers. Before this spec one interview's answer held the whole lane.

## Out of scope

- The voice route and Slack, which call `Sessions` directly, and `Job::Remember` (its model calls
  are grouped, spec 0162).
- Beliefs and the sweep's model calls inside a commit phase (ADR 0020 keeps them on the lane), and
  the pack builds (summary model calls) of a `Detect` job's settle (`settle_commits`) and of a
  batch's settle: they are the steps after detection that this spec keeps as they were.
