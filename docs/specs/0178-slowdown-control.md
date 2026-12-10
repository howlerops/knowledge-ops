# 0178 (spike): is the twofold slowdown the session or specs 0175/0176

- **Wave:** 100
- **Crates:** none
- **Depends on:** 0177
- **Plan reference:** ADR 0016; `docs/spikes/0177-mixed-load-and-model-concurrency.md` step 4

## Files you own

`docs/spikes/0178-slowdown-control.md`, `spikes/0178-load/**`, `scripts/load/**`.

## Question

Spike 0177 measured every timing at about twice spike 0174's (held backlog at latency 0:
54 to 58 ms a save against 25 ms; ingest group 600 against 322 ms; server and Postgres
CPU doubled). 0177 ran on commit `528dbcc` (after specs 0175 and 0176); 0174 ran on
`09d37e7`. Is the difference the machine, or the code? If the code, which change.

## What to do

Reuse 0177's harness (`spikes/0177-load/`, `scripts/load/*177*`); copy what you adapt
into `spikes/0178-load/`. Stub model, latency 0, server defaults.

1. Build two server binaries in the same session: **new** from the working tree, and
   **old** from `09d37e7`. Get the old source without changing git state:
   `git archive 09d37e7 | tar -x -C /var/tmp/ko-load178/old`, and build it there with
   its own target directory under `/var/tmp/ko-load178` (this spec permits that one
   separate target directory; the working tree still builds into the shared `target/`).
   Apply each side's accounting patch (0174's `port.py` to old, 0177's to new) so the
   same counters exist; say if a counter differs between the two.
2. Held backlog (1,260 saves, 30 pairs), latency 0: old, new, old, new, old, new
   (alternating, three each, nothing else running on the machine). Per run: seconds
   until claims are stored, ms a save, ingest group and Remember group wall time,
   refresh time, server CPU, Postgres CPU, worker commits a save, SQL round trips a
   save if the counter exists. Correctness as before (missing, leaks, pairs).
3. One live save-only row each at 10 saves a second, 120 s, alternating twice
   (old, new, old, new): 0174's columns.
4. If new is slower than old by more than the run-to-run spread: find which change.
   Candidates: `retry_deadlock` around `commit`/`merge`/`write_batch` and the
   `[40P01]` tagging (0175, `crates/store-pg`); `migrate`'s catalog check at start-up
   (0175); the wider re-pin rule and `MAX_CONCURRENT_CHECKS` 32 (0176,
   `crates/conflict`). Build new with one of them reverted at a time (a local patch,
   restored afterwards) and rerun step 2 once each. Name the cause with numbers, or
   say it was not found.
5. If new is not slower than old: say so, give both against 0174's and 0177's
   published numbers, and say what about the session differs (CPU count and model,
   Postgres idle transaction rate, disk write latency with a short `fio`-free check
   such as `pgbench -i -s 1` timing or `pg_test_fsync`, if present).

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits
(`git archive` is read-only and allowed). `CARGO_INCREMENTAL=0`; no `cargo clean`;
nothing deleted under `target/`. Delete `/var/tmp/ko-load178` (including the old build)
at the end; the disk has about 30 GB free, stop and report if it falls under 8 GB.
About 90 minutes of machine time; if short, keep steps 1, 2 and 4. Ports 39900-39999,
database names starting `ko_w178`. Kept result files under 2 MB. No statement logging.
Never write a database URL, the master key or a token into a kept file. Kill only your
own processes; leave none running. Do not hand back while a run of yours is still
going. Say what was not measured and what went wrong.
