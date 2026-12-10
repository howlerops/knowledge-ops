# Spike 0192: what moving detection's model calls beside the lane buys

Measured 2026-12-10 by worker `w0192b`, same shared machine as 0181 (4 vCPU; other workers were building and testing on it during some rows, load average 1 to 9 at row start), through HTTP, stub model at 0.2 s a model call, Postgres 16 store, server defaults (limiter 8, pack refresh delay 30 s, poll 5 s), one process, one lane, one tenant.

Binaries, both release builds with `CARGO_INCREMENTAL=0`:

- **old**: `git archive f8f1808` (main before this work), built in `/var/tmp/ko-load192/old` with its own target directory. The tree was compared with a second archive of `f8f1808` (`crates/`, `Cargo.lock`): no difference.
- **new**: the working tree with spec 0192 (stage two of an ingest group beside the lane, cap 2 groups in flight a tenant), built in the shared `target/`. It also carries other items' uncommitted work (a schema change of 0193 among it), so old and new differ by more than this spec. The snapshot was seeded with the old binary and the new binary migrated it on start; the migration is before the load in every row.

Tenant: 2,999 records (8,111 commits, 128 people), seeded once with the old binary and restored from the same snapshot (template database plus data and index directories) before every row. This is smaller than 0181's 10,000: the absolute numbers are not comparable with 0181's, only old against new here. No accounting patch (`KO_ACCT_FILE`) was used, so there are no pack-freshness numbers in this session; "stored" below is claims committed, the bound of ADR 0018 for saves.

Rows (`rN_old`, `rN_new`: 8 save-only writers, open-loop paced at N saves a second offered, 120 s, tail until the queue is idle; `m375_*`: 8 chat writers paced at 3.75 a second beside 8 ask clients, 120 s). One row per binary and rate; the 0181 scatter between identical rows (a factor of 2 to 4 near the knee) applies here too, so read the direction and the order of size, not the digits.

## The answer in plain words

**At 0.2 s a model call, one lane stores saves within 60 s at about 17 acknowledged saves a second with the new binary and about 12.6 with the old: the knee moved from between 12.6 and 16.9 to between 17.3 and 20.1 acknowledged saves a second (roughly +35 percent by the lower bounds). It is still a third of ADR 0016's 50 a second.** Lane time a save falls by about half at 10 to 15 saves a second (110 to 58 ms at 15), because the group's conflict checks wait beside the lane. Extraction's model request still holds the lane, and that (with the sweep, beliefs and the commits) is what is left.

| offered / acked saves a second | old: claims stored after the writers stop, lag p95, over 60 s | new: same | old lane ms a save | new lane ms a save (off the lane) |
|---|---|---|---|---|
| 7.5 / 6.4 and 5.9 | 1.1 s, 3.3 s, 0 % | 1.1 s, 1.5 s, 0 % | 157.5 | 132.2 (142.7) |
| 10 / 8.4 and 7.1 | 14.7 s, 16.7 s, 0 % | 1.1 s, 8.1 s, 0 % | 134.5 | 82.8 (116.5) |
| 15 / 12.6 and 11.3 | 47.6 s, 45.9 s, 0 % (queue 539) | 1.1 s, 2.3 s, 0 % | 110.2 | 58.1 (74.4) |
| 20 / 16.9 and 14.0 | 85.4 s, 83.3 s, **47 %** (queue 971) | 42.7 s, 47.0 s, 0 % (queue 621) | 100.6 | 52.6 (68.8) |
| 25 / 20.6 and 17.3 | 123.2 s, 120.0 s, **68.5 %** (queue 1,451) | 46.8 s, 44.8 s, 0 % (queue 696) | 97.6 | 40.7 (63.7) |
| 30 / - and 20.1 | not run | 81.3 s, 80.4 s, **50.9 %** (queue 1,198) | - | 41.2 (65.1) |
| 40 / - and 28.1 | not run | 221 s, 218 s, 96.4 % | - | 55.5 (67.0) |

"Lane ms a save": old = ingest jobs' lease-to-done union over the window (the whole job holds the lane) from `lanekinds192.py`; new = the sum of the `ko_worker::lane` "lane released" holds (`ingest extract` plus `ingest settle`) over the window divided by saves acknowledged (`lane192b.py`); the bracket is the groups' model phase, which runs beside the lane (`off_lane_ms` of the "ingest group second stage" line). Group size grows with the backlog (2.3 saves a group at 7.5 a second, 5.2 at 10, 6 at 15, 14 from 20), which is much of why the lane time a save falls with the rate in both binaries.

Mixed (one pair, 3.75 saves a second offered, 8 ask clients): old 2.25 saves a second acked, claims stored 2.1 s after, lag p95 8.5 s, ask p50 / p95 0.80 / 1.02 s, chat_ask p95 7.9 s; new 2.48, 1.1 s, 7.6 s, 0.75 / 0.98 s, 6.9 s. Lane ms a save, 277 saves: old 267.5, new 374.6 (off the lane 240). Not worse for the asks; the lane time a save is higher in the new row (the lane also carried the asks' capture and Remember work, and the groups were small, 3 saves, so the stage-two hand-over cost is not amortised). One pair: I would not read more into it than "no harm to asks seen".

## What I would stand behind

1. **Below the knee the new binary stores saves sooner**: at 10 and 15 saves a second the lag p95 is 8.1 and 2.3 s against 16.7 and 45.9 s, and the queue at the end of the load is 1 against 109 and 539.
2. **The knee moves from about 13 to about 17 to 20 acknowledged saves a second**, by the rows above. At 20 offered the new binary kept the bound (47 s) where the old broke it for 47 percent; at 25 offered 0 against 68.5 percent.
3. **The new binary acknowledged fewer saves a second at the same offered pace** (-8 to -17 percent at 7.5 to 25) with save p50 / p95 within the scatter (18 to 31 ms against 22 to 25 ms): the paced writers are closed loops over a machine that was also running the detached model phase and other workers' builds. This makes the comparison at equal offered pace slightly favourable to the new binary, which is why the table also gives the acknowledged rate.
4. **The lane is no longer the limit alone.** At 30 offered the lane held 41 ms a save (about 0.8 of a second a second) while the queue still grew: server and Postgres CPU, extraction's request (112 ms of the lane a save at 7.5 a second is its model call, held with the lane) and the pack refreshes (40 to 50 ms a save of lane-equivalent time, beside the lane since 0179) take the rest. The next step is extraction's request.
5. **Nothing was lost**: in all 14 rows 0 missing acknowledged saves, 0 leaks, 0 dead or failed jobs, no unfinished non-refresh job, no `panic` or `ERROR` line in the server logs checked (r10_new, r30_new).

## What is not measured

- No second pair at any rate, so no estimate of scatter; no 60 s held-backlog row; no erasure row (the test suite covers an erased claim making a plan stale: `crates/conflict/tests/detect_plan.rs`, `crates/worker/tests/model_phase.rs`).
- No pack freshness (no accounting patch in the binaries); no per-thread CPU split.
- Tenant of 3,000 records, not 10,000: the pack refresh share of the lane is smaller than in 0181 and the per-save costs differ.
- Latency 0 was not run; the gain is the model wait, so at latency 0 it is expected to be small.

## Evidence

Per-row files (level record, queue, commits, lease log, analysis JSON) are in `scripts/load/results/0192/` if kept by `summ_row.sh`; the session's scratch (`/var/tmp/ko-load192`) was deleted after the rows. Tooling: `spikes/0192-load/chain.sh`, `scripts/load/plans192.py`, `scripts/load/live192.py`, `scripts/load/lanekinds192.py`, `scripts/load/lane192b.py` (the new binary's lane holds from its log).
