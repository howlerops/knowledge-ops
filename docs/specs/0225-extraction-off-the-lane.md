# 0225: Claim extraction makes its model calls beside the lane

- **Wave:** 117
- **Crates:** `ko-interview` (the extractor split into a plan and a write), `ko-worker` (the staged
  `Ingest` group extracts beside the lane)
- **Depends on:** 0192 (ADR 0020, detection beside the lane), 0216 (a file's sources ingested in
  batches)
- **Plan reference:** `docs/adr/0020-model-calls-off-the-lane.md` (its deferred step: "this is
  `ko_interview::Extractor`, which this spec does not change, so its one request per window still
  waits on the lane"), gap audit 2026-12-14 gap 2

## Goal

ADR 0020 took conflict detection's model calls out of the tenant's lane, but claim extraction
still made its model request (one per window of about 1,800 characters) with the lane held. A
long upload, a transcript of many sources, therefore held up every save and erasure of its
workspace while the model answered, bounded only by `FILE_INGEST_BATCH` (4 sources a job). When
this is done an `Ingest` group holds the lane only to start (a short read, the pack refresh
schedule) and, for each window, to check and commit what the model said; the model requests
themselves are made with no lane, no lock and no write. A save or an erasure queued meanwhile
goes ahead between two windows.

## Files you own

`crates/interview/**`, `crates/worker/**`, `docs/adr/0020-model-calls-off-the-lane.md` (a dated
note), this spec, `work/items/0225.toml`, and the one Out of scope line of
`docs/specs/0216-uploads-cannot-fill-the-disk.md` that names this step.

## Public API (contract)

All additive. `Extractor::extract` keeps its signature and its results.

`ko-interview` (`ingest.rs`):

```rust
/// Times a window whose plan went stale is planned again beside the lane before it is extracted
/// on the lane, as before (2).
pub const MAX_REPLANS: u32;

/// An extraction made in steps; opaque. Holds the sources read at the start, the ontology,
/// the windows left, the entities found so far and what was written.
pub struct ExtractRun { /* private */ }
impl ExtractRun {
    pub fn is_done(&self) -> bool;          // no window left
    pub fn windows_left(&self) -> usize;
    pub fn replans(&self) -> u32;           // of the next window
    pub fn extracted(&self) -> &Extracted;  // written so far
    pub fn finish(self) -> Extracted;
}

/// One window's model reply and what the request was built from; opaque.
pub struct WindowPlan { /* private */ }
impl WindowPlan { pub fn head(&self) -> &CommitId; }

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowWrite { Written, Stale }

impl Extractor {
    /// Reads the sources and the ontology at the head of `branch`. No model call, no write.
    pub async fn begin(&self, ctx, branch: &BranchName, sources: &[SourceId], cause: Cause,
                       now: DateTime<Utc>) -> Result<ExtractRun, IngestError>;
    /// Beside the lane: the next window's request, built at the head as it is now, and its model
    /// calls (the extraction request, a truncated reply's halves, the rewording of untranslated
    /// statements). Writes nothing. `None` when no window is left.
    pub async fn plan_window(&self, ctx, run: &mut ExtractRun) -> Result<Option<WindowPlan>, IngestError>;
    /// On the lane: checks what the plan read and commits the window, or `Stale` (nothing
    /// written, the window is back at the front of the run with one more replan).
    pub async fn write_window_plan(&self, ctx, run: &mut ExtractRun, plan: WindowPlan)
        -> Result<WindowWrite, IngestError>;
    /// On the lane: the next window as `extract` does it, request and write in one (the fallback).
    pub async fn extract_next_window(&self, ctx, run: &mut ExtractRun) -> Result<(), IngestError>;
}
```

`ko-worker`: no new public item. `Runtime::with_model_phase_in_flight` now also bounds the groups
of a tenant that are extracting (see rule 5).

## Behaviour

1. **The split.** `Extractor::extract` is `begin`, then `extract_next_window` until the run is
   done: the old loop, unchanged (windows in order, the truncation split and the size cap, the
   re-pin over saves of spec 0172, one commit a window). `plan_window` + `write_window_plan`
   make the same request from the same inputs and write the reply with the same code
   (`write_window`), so a window whose plan is not stale is written exactly as `extract` writes it.
2. **What a plan depends on.** A window's request is built from the ontology, the sources of the
   window (text, author's name), the entities the run found in its earlier windows (in memory)
   and the current claims listed about them. `write_window_plan` reads, at the head it commits
   on: every source of the window (`Graph::open_source`; the record with its labels and scopes,
   and its author's name, must equal what the run read), the claims listed about the run's known
   entities (listed again at that head: the same claims, in the same order, with the same text,
   so the request built there would be the request the model answered) and the ontology (equal).
   Anything else, an entity added in between or a claim about an entity the request did not
   list, is later than the plan in the order of writes; the write reads the
   head as it is (entity listings, existing claims, open questions), as `extract` reads the head
   it commits on. A changed dependency makes the plan stale: nothing is written and the window
   goes back to the front of the run with one more replan.
3. **Erasure and access.** A source erased while the plan runs (tombstone, or its key shredded)
   makes the plan stale and its segments are dropped from the run, so nothing from it is ever
   written; a window left with no segment is dropped. A relabelled source (labels, scopes) makes
   the plan stale and the run keeps the new record, so the window is planned again and written
   with the new labels. A source whose text changed has its remaining segments cut again from
   the new text. The graph's own refusal at commit (spec 0187) is a backstop and is read as stale.
4. **Bounded.** A head moved under the write (a save, another process) is checked again on the
   new head and written there, at most `ko_conflict::repin::MAX_REPINS` times, then the plan is
   stale. A window stale `MAX_REPLANS` (2) times is extracted on the lane by
   `extract_next_window`, as before the spec.
5. **The worker.** With `with_model_phase_in_flight` 2 or more, an `Ingest` group holds the lane
   only to read the head, schedule the pack refresh (spec 0164) and board: the group is counted
   from here. Its extraction then runs beside the lane, window by window: `plan_window` without the
   lane, `write_window_plan` with it (a fresh read scope for each step). The group takes its place
   in the order of conflict checks (`Flight`) while it holds the lane for its last window's write,
   so groups end in the order their extractions were committed, as ADR 0020 states, and a group's
   checks see the claims of every group whose extraction was committed before it. Then the group
   goes on as in spec 0192 (checks beside the lane, commit phase on it). A tenant takes a new group
   only while fewer than `with_model_phase_in_flight` of its groups are extracting and fewer than
   that are past their extraction. `0` or `1` keeps everything on the lane (`run_ingest`).
6. **Failures.** An extraction that fails beside the lane indexes what it committed and goes
   through the same rule as a failed second stage (one job: a lost head race runs the job again on
   the lane, anything else goes through the queue's rule; several: each alone on the lane). A
   group whose sources were all erased before it started is done. `FILE_INGEST_BATCH` stays 4: it
   still bounds a group's size, its memory, the work lost to a crash and how long a file's batch
   delays the conflict checks of the groups behind it.

## Acceptance tests

- `ko-interview` `tests/ingest_plan_write.rs`:
  `planned_and_written_windows_equal_the_one_call_extraction` (1),
  `a_plan_whose_listed_claim_changed_is_stale_and_planned_again` (2, 4),
  `a_source_erased_while_its_window_is_planned_writes_nothing_from_it` (3),
  `a_relabelled_source_makes_the_plan_stale_and_the_new_labels_are_written` (3),
  `a_claim_added_in_between_does_not_make_the_plan_stale` (2),
  `a_window_stale_too_often_is_extracted_on_the_lane` (4).
- `ko-worker` `tests/extract_beside_lane.rs`:
  `a_save_goes_ahead_while_an_uploads_extraction_waits_for_the_model` (5),
  `a_source_erased_while_its_extraction_is_planned_gets_no_claim` (3, 5),
  `a_stale_extraction_plan_is_made_again_and_writes_what_the_lane_would` (2, 4, 5),
  `extraction_beside_the_lane_writes_what_the_lane_writes` (1, 5: same claims and conflicts for
  `with_model_phase_in_flight` 0, 1, 2 and 4).
- Every existing test of `ko-interview`, `ko-worker` (including `model_phase.rs` and
  `file_lane.rs`), `ko-conflict`, `ko-api` and `ko-store-pg` passes.

## Notes on the build

- The read set is checked per window, not per run: a window's request depends on the windows
  before it (their entities, the claims they wrote), so the plan of window k+1 is made after
  window k is written. `MAX_REPLANS` counts per window.
- A claim added about an entity the request already listed changes that listing, so it makes the
  plan stale (the request would not be the same); one added about an entity the request did not
  list does not.
- Two existing tests changed. `concurrency.rs::jobs_of_different_tenants_run_in_parallel` asserted
  that each of two drains ran one tenant's job; with the lane free during extraction one drain may
  start both groups and run them side by side, so it now asserts that both jobs ran (two in
  flight is still asserted). `ingest_survives_saves.rs`'s two tests of the spec 0172 re-pin rule
  (a writer that changes what the job read; writers that never stop) count model calls of the
  on-lane extractor, so they run with `with_model_phase_in_flight(1)`; the staged path's
  counterparts are the tests above.
- A head-moved error from the write where the head did not move (a store that reports a race it
  did not have) is returned, as `only_adds_unread` does on the lane; the worker plans the window
  again up to `JobRetry::head_moved_retries` times, then the group fails as a lost race does.

## Out of scope

- Letting a tenant whose groups are all extracting take non-ingest lane jobs (an erasure) before
  one of them ends: it needs the queue to lease by kind (`JobQueue`, `crates/control-pg`). The
  wait is at most one group's extraction, as it was with the lane held.
- `Job::Detect` and the interview's own completion (`run_ingest` inside `InterviewWork`) still
  extract on the lane.
