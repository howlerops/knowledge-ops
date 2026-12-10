# 0159 (spike): the held backlog and the load rows after 0155 to 0158

- **Wave:** 85
- **Crates:** none
- **Depends on:** 0155, 0156, 0157, 0158
- **Plan reference:** ADR 0016 ("Where one job waits"); `docs/spikes/0154-where-one-job-waits.md`, `docs/spikes/0151-load-after-worker-reads.md`

## Files you own

`docs/spikes/0159-load-after-job-reads.md`, `spikes/0159-load/**`, `scripts/load/**`.

## Question

Four changes landed from spike 0154: reads repeated within a job answered once (0155),
conflicts read once (0156), the typed by-property index (0157), one commit for a
refresh's packs (0158). What do they give together, what does the worker wait on now,
and did anything get slower?

## What to do

1. The held backlog of 0153 and 0154 on the landed code (release build of `HEAD`, no
   product patch except, if you need it, the pause file and the accounting of
   `spikes/0154-job-time/proto.patch` reapplied locally and restored before you
   report; the old patch will not apply cleanly, port only what you need): time to
   empty, jobs and saves a second, SQL statements and commits a save, CPU of the server
   and of Postgres; every acknowledged save read back, no leaks, the 30 planted pairs
   each with exactly one conflict. Two runs. Compare with the 0154 baseline rows
   (142.1 and 129.7 s) and say whether the machine was comparable (rerun the old
   baseline binary only if cheap; otherwise say it was not rerun).
2. The time account of 0154 again for the ingest group and the Remember job: what the
   time is now (SQL by statement kind, commit, compute, text index, model), and the
   top repeated or per-item reads that remain.
3. Live rows at about 10,000 records as in 0151: accepted saves a second with
   save-only writers at 8 and 32, chat writers at 8, search and ask latency at 64
   clients, time for the queue to empty after a 20 s burst at 8 writers. One run each.
   Say in particular whether saves got slower (0157 adds an index write per node
   version) and what the head-moved retries and "summary failed" lines in the log are
   now (0158 made the pack commit bigger and pinned).
4. The 0157 migration on the seeded tenant: time to backfill and build the index on a
   tenant of this size created by the previous code, if you can make one cheaply (a
   seed taken with the commit before 0157, `38b0a0f`, then started with `HEAD`);
   otherwise say it was not measured.
5. One row with model latency: the stub at 0.2 s a call, held backlog, one run. Report
   the time to empty and where the time goes (the model limiter is expected to be the
   wait: 44 calls a group before 0158's reuse).
6. Rank what to do next, each with the time it would save by your account.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own prototype
edits. `CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About
two hours of machine time. Stub model only. Ports 39900-39999, scratch
`/var/tmp/ko-load159`, database names starting `ko_w159`. Do not set
`log_min_duration_statement` to 0 for more than one short row, and truncate nothing
you did not create; say how much the shared Postgres log grew. Never write a database
URL, the master key or a token into a kept file. Clean up and verify. Say what was not
measured and what went wrong.
