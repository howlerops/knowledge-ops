# 0154 (spike): where one worker job's time goes, and fewer commits per group

- **Wave:** 82
- **Crates:** none landed (a prototype as a local patch is allowed; see below)
- **Depends on:** 0153
- **Plan reference:** ADR 0016 ("More than one worker lane"), `docs/spikes/0153-more-than-one-worker-lane.md`, `docs/spikes/0151-load-after-worker-reads.md`

## Files you own

`docs/spikes/0154-where-one-job-waits.md`, `spikes/0154-job-time/**`, `scripts/load/**`.

## Question

With one lane, the worker empties a held backlog at 20 jobs a second at 10,000 records
while the server uses 0.62 of a core and Postgres 0.68 of four (0153). The lane is
waiting, not working. On what, and what is the cheapest change that takes one lane to
50 saves a second stored?

## What to do

1. Account for the wall time of the worker's jobs on the 0153 held backlog (the same
   input: `spikes/0153-worker-lanes/`, `scripts/load/plans153.py`; one lane). For each
   job kind (ingest group, packs, belief, conflict, others seen) give: jobs, mean wall
   time, and that time split into SQL round trips (count, total; the commit separately,
   with fsync), CPU in the server, the text index, the vault, the model limiter and
   stub, queue polling and leasing, and anything left over. Use timing spans or debug
   lines in a local patch; say how each number was taken. The parts must add up to the
   wall time within 10 percent, or say what is missing.
2. Count commits: how many store commits one coalesced ingest group makes and which
   step makes each (per source, per subject, per pack, belief, conflict), and how many
   jobs one save turns into. Count round trips that are repeats within one job (the
   head resolved again, the same node or listing read twice).
3. Rank the changes that would cut the waiting, each with the time it would save per
   job by your account: one commit per group instead of one per subject or pack,
   statements sent together (pipelining or one statement where there are N), the head
   resolved once per job, the idle poll (the 0153 run set `KO_JOB_POLL_SECS=1`; say
   what the default costs), follow-up jobs run by the job that enqueued them instead
   of a queue round trip, a rerun of the step that lost a head race instead of the
   whole job.
4. Prototype the one or two highest ranked, without landing (local patch, kept under
   `spikes/0154-job-time/`, product files restored before you report), and rerun the
   held backlog: time to empty, jobs a second, SQL round trips and commits per save,
   CPU of server and Postgres, every acknowledged save read back, the 30 planted
   pairs each with exactly one conflict, no leaks. Run each row twice.
5. Say what to build, in which crates, in what order, what each step is expected to
   give, and what could go wrong with it (what the commit boundary means for a crash
   in the middle of a group, for erasure, for what a reader sees between steps).

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own prototype
edits. `CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About
two hours of machine time. Stub model only. Ports 39900-39999, scratch
`/var/tmp/ko-load154`, database names starting `ko_w154`. Never write a database URL,
the master key or a token into a kept file. Clean up the databases, scratch directory
and processes and verify. Say what was not measured and what went wrong.
