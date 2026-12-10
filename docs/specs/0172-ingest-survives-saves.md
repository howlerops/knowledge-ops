# 0172: An ingest job that does not redo its work when a save lands

- **Wave:** 96
- **Crates:** `ko-interview`, `ko-conflict`, `ko-worker`
- **Depends on:** 0170, 0171
- **Plan reference:** ADR 0016; `docs/spikes/0171-live-writers-after-refresh-fix.md` (section 7)

## Goal

Spike 0171: with live writers the ingest job's first commit loses the head to the API's
own "save chat capture" commits (only those move the head under it; the lane is serial).
The worker then runs the whole job again from nothing (`Worker::run_in_lane`, up to 100
times): at 15 saves a second that is 636 reruns, at least 77 s of 140 s of busy lane,
and 7,500 of 9,150 conflict-check model calls are repeats; jobs give up after 100. The
extraction's model call sits between the pinned head and the commit
(`Pipeline::extract_batch` in `crates/interview/src/ingest.rs`), so with a real model
(0.2 s and more) almost every attempt would lose. Make a lost head cost a cheap check
and a second commit, not a rerun, when the commits in between did not change what the
job read. The same for the conflict-detection commits of the job if they lose the same
way (say what you found).

## Files you own

- `crates/interview/src/**`, `crates/interview/tests/**`, `crates/interview/AGENTS.md`
- `crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`
- `crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`

`crates/packs/src/build.rs` (`refresh_keys`, `moved_keys`, spec 0170) is the pattern to
read, not to edit. If the right fix needs a change in a store crate (`ko-store`,
`ko-store-pg`, `ko-graph`), `ko-chat` or `ko-packs`, stop and report what you need and
why; do not make it.

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. **On `HeadMoved` the job's work is kept.** Read the commits between the head the
   job planned at and the new head. If none of them changed anything the job's result
   depends on, write the same result pinned to the new head (still a pinned commit: if
   that head moves too, check again). No model call is repeated and nothing is
   extracted again. A bounded number of such re-pins per commit (say what and why);
   past it, the existing rerun path.
2. **What the result depends on, and you must get this right.** List it in the crate's
   `AGENTS.md` and check each item against the commits in between: the sources the
   group reads (text, labels, erasure state), the entities and claims listed to the
   model and matched against (a new or changed entity or claim on a subject the group
   writes could mean a duplicate entity, a missed supersession or a missed conflict),
   the ontology and settings read, anything the conflict step read for the claims it
   compared. A commit in between that only adds a new Source/capture and its own
   nodes (the API's save) touches none of these. When in doubt the job is planned
   again from the new head, as today; a wrong re-pin is worse than a slow job.
3. **A group with several sources** (`MAX_INGEST_GROUP`): the same rule for the group's
   commit(s).
4. **Erasure and retraction.** A source of the group erased, or a claim the job cites
   or supersedes retracted, between plan and commit: the job is planned again and the
   result never contains the erased text or cites the retracted claim. Purges run on
   the tenant's lane (spec 0165, 0168); say why they cannot fall in between.
5. **The read scope (spec 0155).** A re-pinned commit must not leave the job's read
   scope answering later reads of the same job from the old head where that matters
   (the job's later steps read what the first commit wrote, and what the saves in
   between wrote). Say what you did (`job_reads::forget_head`, a new scope, or
   nothing needed) and test it.
6. **The worker's rerun** stays as the fallback and its limit is unchanged; say what
   the reruns in your worker test fall to.
7. If `Remember` (ko-chat) loses the same race, measure nothing and change nothing
   there; say in the report whether its code has the same shape.

## Acceptance tests

Deterministic: a racer the test store runs before a commit (see
`crates/packs/tests/common/logging.rs` and `crates/worker/tests/common/mod.rs` for the
racer queues 0170 added; copy the idea into your own test helpers).

- A racer that saves an unrelated capture before the ingest commit, 1, 6 and 25 times
  in a row: the job finishes in one run, extraction and conflict-check model calls
  equal a run with no racer, and the stored claims, entities, citations and conflicts
  equal that run's (compare whole results, not counts only).
- A racer that adds a claim on a subject the group writes: planned again; the result
  equals a run that started after the racer.
- A racer that changes or retracts a claim the job listed or supersedes: planned
  again; no stale supersession, no citation of the retracted claim.
- A racer that erases one of the group's sources: planned again; nothing of that
  source is written.
- A racer that never stops touching the job's inputs: the job gives up through the
  existing path after the bound; nothing partial is written.
- Worker level: real saves through the API-side save path land while an ingest job
  runs (a gate, no sleeps): the job is leased once and handled once.
- All existing tests of the three crates pass with `KO_TEST_DATABASE_URL` set, and
  `ko-api`'s tests pass (run them; do not edit them).

## Report

The mechanism; the full list of what the result depends on and how each is checked;
the bounds; what you found for the conflict step and for `Remember`; the read scope;
additions to the API; deviations; anything found and not fixed.
