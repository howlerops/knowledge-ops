# Spike 0178: is the twofold slowdown of 0177 the session or specs 0175 and 0176

Measured 2026-12-09 by worker `sonnet-0178` on the same 4 vCPU (Intel Xeon 2.1 GHz), 16 GB machine as 0171, 0174 and 0177, through HTTP, stub model at latency 0, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), server defaults (limiter 8, pack refresh delay 30 s, job poll 1 s for the held rows and 5 s for the live rows, one lane). Nothing else ran during a timed row (builds and the seed finished first).

Two release binaries built in this session, `CARGO_INCREMENTAL=0`, same compiler, identical `Cargo.lock` and `Cargo.toml` in both commits:

- **new**: the working tree (`crates/` equal to `528dbcc`, after 0175 and 0176) with 0177's accounting patch (`spikes/0177-load/port.py`), built in the shared `target/`.
- **old**: `git archive 09d37e7` into `/var/tmp/ko-load178/old` with 0174's accounting patch (`spikes/0174-load/port.py`), built in its own target directory.

One tenant was seeded once (10,000 records, 26,689 commits, seeded with the new binary and the 0177 recipe) and restored from the same snapshot before every row, so old and new start from byte-identical data. The schema is the same in both commits (0175 changed only the start-up catalog check, not tables).

## The answer in plain words

**The slowdown is the session, not the code of specs 0175 and 0176.** The old binary (`09d37e7`), run in this same session on the same data, is just as slow as the new one, and about twice as slow as it was in 0174:

| held backlog, latency 0 (1,103 to 1,207 saves, 30 pairs) | claims stored after the save start (s) | ms a save | ingest lane s (groups) | Remember lane s | refresh jobs (s) | server / PG CPU s, whole drain |
|---|---|---|---|---|---|---|
| 0174 (`09d37e7`, its session) d30a | 32.0 | 25.4 | 27.7 (86) | 2.5 | 6.8 (one) | 24.2 / 22.1 |
| **old** run 1, 2, 3 (this session) | 64.8, 68.1, 71.4 (mean 68.1) | 54.9, 60.1, 64.7 (mean 59.9) | 49.1, 51.3, 54.7 (83, 81, 77) | 4.8, 5.2, 5.2 | 9.5 + 7.8, 9.4 + 7.9, 9.8 + 8.1 | 45.1 / 43.4, 46.1 / 44.9, 46.4 / 47.3 |
| **new** run 1, 2, 3 (this session) | 72.2, 69.2, 72.4 (mean 71.3) | 60.1, 57.3, 63.8 (mean 60.4) | 56.2, 52.9, 55.3 (85, 86, 83) | 4.8, 4.8, 5.8 | 9.9 + 8.3, 9.2 + 8.8, 9.4 + 8.1 | 45.7 / 48.7, 47.6 / 45.4, 46.6 / 48.9 |
| 0177 (`528dbcc`, its session) d30a, b, c | 61.6, 66.8, 64.8 | 55.2, 53.8, 57.8 | 47.4, 50.9, 47.9 (79, 87, 81) | 4.9, 4.7, 4.7 | 14.5, 17.3, 16.3 (two) | 44.0 / 40.0, 46.1 / 43.9, 42.9 / 42.1 |

Order of the runs: old1, new1, old2, new2, old3, new3 (alternating, nothing else running). Run order shows a mild upward drift (ms a save 54.9, 60.1, 60.1, 57.3, 64.7, 63.8), so within one session the later rows are a little slower; I do not know why.

- Old against new: ms a save 59.9 against 60.4 (mean of three). The run-to-run spread inside each side is about 10 ms (54.9 to 64.7 old, 57.3 to 63.8 new), twenty times the difference of the means (0.5 ms). Claims stored 68.1 against 71.3 s: the 3.2 s gap is a little larger than the ms a save gap because the new runs acknowledged slightly more saves (1,134 to 1,207 against 1,103 to 1,180, the writers are paced by the machine); it is inside the spread of 6.6 s (old) and 3.2 s (new). Per save CPU (server 0.038 to 0.042 s old, 0.038 to 0.041 s new; Postgres 0.037 to 0.043 old, 0.038 to 0.043 new) is the same.
- Old here against 0174: 2.2 to 2.5 times as long a save (59.9 against 25.4 ms), ingest group 592 to 710 ms against 322 ms, server and Postgres CPU 1.9 to 2.1 times. The commits and statements are the same work: SQL statements a save 91.2 to 93.5 (old) and 91.2 to 95.6 (new), worker commits a save 0.61 to 0.63 (old) and 0.60 to 0.63 (new), summary model calls a save 0.67 to 0.73 (both). The old binary's higher summary-call count (0174 had 0.37) therefore is not caused by 0175 or 0176; it follows the second pack refresh that a drain longer than the 30 s delay brings (the old binary shows two refresh jobs in every run here too).
- New against 0177: new here 57.3 to 63.8 ms a save against 0177's 53.8 to 57.8; the same code, the same harness, a different time of day. Another sign that the session level moves by about 10 percent between hours.
- Correctness is unchanged on both sides in every run: 0 missing, 0 leaks, 30 of 30 pairs with exactly one conflict, no failed or dead job, no head move.

**Live rows, save-only, 10 saves a second, 120 s, latency 0** (old, new, old, new, one row each; 0174's `z10` beside):

| row | acked saves/s | save p50 / p95 (ms) | queue at end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max (s) | lane busy | ingest groups | server CPU avg of the window / PG | pack freshness p50 / p95 / max (s) |
|---|---|---|---|---|---|---|---|---|---|---|
| 0174 `z10` | 9.68 | 48 / 303 | 16 (58) | 6.2 | 28.9 | 0.1, 6.8, 9.5 | 79.5 % | 820 | 105 % / 51 % | 25.3 / 34.6 / 35.6 |
| old 1 | 9.38 | 30 / 610 | 16 (71) | 6.3 | 32.3 | 0.5, 8.6, 11.7 | 97.6 % | 367 | 122 % / 57 % | 26.5 / 35.9 / 37.1 |
| new 1 | 9.24 | 30 / 151 | 1 (80) | 0.0 | 14.6 | 1.2, 9.9, 11.5 | 98.8 % | 263 | 121 % / 60 % | 29.0 / 42.1 / 44.6 |
| old 2 | 9.30 | 28 / 604 | 14 (75) | 7.4 | 34.5 | 0.6, 8.6, 11.4 | 98.7 % | 347 | 127 % / 58 % | 26.6 / 35.8 / 36.8 |
| new 2 | 9.21 | 27 / 370 | 6 (76) | 6.3 | 33.4 | 0.7, 9.1, 11.9 | 98.8 % | 339 | 126 % / 58 % | 26.2 / 35.5 / 36.7 |

At 10 a second the row keeps up on both binaries and both are close to 0174's (acknowledged 9.2 to 9.4 against 9.68, lag p95 8.6 to 9.9 against 6.8 s, max 11.4 to 11.9 against 9.5 s). The signature of the slow session is the lane: 97.6 to 98.8 percent busy against 79.5 percent, with 263 to 367 ingest groups against 820 (the groups are larger when the lane is slower), server CPU 121 to 127 percent against 105. Old and new are indistinguishable (lane 97.6 to 98.7 against 98.8; lag p95 8.6, 8.6 against 9.9, 9.1; the two new rows differ from each other by more than from the old ones: claims stored 0.0 and 6.3 s, packs fresh 14.6 and 33.4 s, depending on whether the last refresh fell inside the window). No re-pin stopped, no worker rerun, no job gave up on any row. A live row at a rate that keeps up is not twofold slower, because the lane has spare time to absorb it until it reaches 98 percent; it is the held backlog, which runs the lane flat out, that shows the full factor.

## Step 4 was not needed

New is not slower than old by more than the run-to-run spread, so I did not build the single-revert binaries (`retry_deadlock` and the `[40P01]` tagging, `migrate`'s catalog check, the wider re-pin rule and `MAX_CONCURRENT_CHECKS` 32). There is no code slowdown to bisect at this resolution. What the data cannot exclude: a code effect smaller than about 10 ms a save of 60 (about 15 percent), the spread of three runs a side. 0175 and 0176 do not show a cost of that size or more in these rows.

## What is different about the session (step 5)

I have no 0174-session measurements of these things (0174 did not record them), so the check shows this session's figures, not a difference:

- CPU: 4 vCPU, Intel Xeon @ 2.1 GHz, no cgroup CPU limit (`cpu.max` absent); steal was 52,292 of about 7.4 million ticks since boot (0.7 percent); a single-thread Python loop of 5 million steps took 0.27 s alone and 0.27 to 0.44 s on four processes at once (the machine is idle then). So there is no sign of a throttled CPU now, but I did not measure steal during the rows.
- Disk write latency, `pg_test_fsync -s 2`, data volume: 8 kB `fdatasync` 105 µs (9,516 ops/s), `open_datasync` 102 µs, two 8 kB writes with `fdatasync` 107 µs. Fast, so a slow fsync is not the cause.
- `pgbench -i -s 1`: 0.20 s; `pgbench -c 4 -j 2 -T 10` 1,972 tps (2.0 ms); `-c 1` 1,051 tps (0.95 ms). No earlier figure to compare with.
- The idle Postgres transaction rate that 0177 used as a hint (98 a second against 155 and 132) is not a stable indicator: the harness's settle record read 152, 2, 101 and 145 a second before the four live rows and 24 and 18 before the first two held rows of this session, for rows that all start from the same restored database. I would not use it.
- The first CPU seconds of the server (start and sign-in of 128 people) were 4.8 s in the first live row here, 3.2 s in 0174 and 4.8 s in 0177: the start-up is also slow in the slow sessions, as it should be if the whole machine is slower.

So the difference between 0174's session and the sessions of 0177 and 0178 (and the later hours of 0178 itself, mildly) is the machine's speed, which this spike did not pin to a cause (noisy neighbour on the host, a different physical host, thermal or frequency state). It is real and reproducible within a session: both binaries slow by the same factor.

**Consequence for earlier comparisons:** any timing compared across 0171, 0174 and 0177 carries a factor of up to 2.2 for the machine. Compare binaries only inside one session (as this spike does), or put a held backlog control row of a known binary (here `d30` of the old binary: 59.9 ms a save) beside the rows.

## Differences in counters between the two binaries

0174's accounting patch has the statement counter, the commit counts, the model calls and the re-pin lines; 0177's adds `detect_calls` (calls and wall of detection's model phase) and `SPIKE migrate_ms=` at start-up. The old binary does not print those two (and `limiter178.py`'s columns are empty for it); nothing else differs. The SQL statements a save were 0.0 in 0177's held table (the table read a field the old summary script left empty); here the counter reads 91 to 96 a save for both binaries.

## What was not measured

- Step 4 (single-revert builds): not needed.
- The mixed and 0.2 s rows, the limiter, the pack-bound and migrate rows of 0177 on the old binary: not run.
- Steal and CPU frequency during the rows themselves, and any measure of 0174's session.
- Three runs a side for the held backlog, two for the live row (one at a time): a code difference under about 10 ms a save (15 percent) is not excluded.
- One tenant, one seed: both binaries use the same snapshot made by the new binary.

## What went wrong

- `spikes/0174-load/port.py apply` on the extracted `09d37e7` appended its re-pin lines to a `spike_acct.rs` that already contained them (the copy shipped beside it is the finished file), so the first old build failed with eleven duplicate-definition errors. I overwrote the old tree's `spike_acct.rs` with `spikes/0174-load/spike_acct.rs` and built again; no other change to the old tree.
- `heldtable178.py` reads the stub samples from the same directory as the results; the stub files are in the scratch root, so I linked both into one staging directory to produce the table.
- The waiting commands of my own turns were moved to the background by the tool timeout twice; the chain (`spikes/0178-load/chain.sh`) was not affected (it ran detached and finished 09:36).

## Deviations from the spec

- Nothing deviates in the rows (step 2: six held runs alternating; step 3: four live rows alternating). Step 4 skipped because step 2's condition did not hold; step 5 done with `pg_test_fsync`, `pgbench` and a CPU check.
- The old binary's accounting file differs from 0174's `port.py apply` output as in "What went wrong".
- The row names are `d30held_{old,new}_N` and `live_{old,new}_N`.

## Files kept

- `docs/spikes/0178-slowdown-control.md`: this report.
- `spikes/0178-load/`: `chain.sh` (the alternating rows), `run_seed.sh`, `run_row.sh`, `run_live.sh`, `run_all.sh`, `dbsnap.sh`, `summ_row.sh`, `restore.sh`, `prewarm.sql`, `jobtrig.sql`, `thread_cpu.py`: the 0177 scripts with the paths and database name changed (`ko_w178`, `/var/tmp/ko-load178`). The accounting patches are 0174's and 0177's `port.py`, not copied.
- `scripts/load/*178*`: the 0177 scripts renamed (`plans178.py`, `live178.py`, `heldtable178.py`, `table178c.py` and the others), and a Spec 0178 section in `README.md`.
- `scripts/load/results/0178/`: per row the level record, queue every 5 s, commits by message, transactions, analysis JSON, lane, refresh lines; no server log, no database URL.

## Clean-up

`crates/` restored with `git checkout -- crates` and `crates/kernel/src/spike_acct.rs` removed (done right after the new build); databases `ko_w178`, `ko_w178_new` (and the `ko_w178_bench` of the pgbench check) dropped; no process of mine left; `/var/tmp/ko-load178` (old source, old target directory, both binaries, the seed snapshot and the scratch results) removed. No statement logging was used; Postgres configuration unchanged.
