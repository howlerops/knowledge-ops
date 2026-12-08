# Spike 0163: the held backlog after specs 0160 to 0162, with and without model latency

Measured 2026-12-08 13:08 to about 14:35 UTC (about 85 minutes of machine time, three release builds included) by worker0163 on the 4 vCPU, 16 GB shared machine (nobody else was building), through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `HEAD` `c815b47` (0160, 0161, 0162 landed; `CARGO_INCREMENTAL=0`). The held-backlog rows ran a copy of that build with a local patch that holds only the pause file and the job accounting of 0154 and 0159, ported again and extended for the Remember group (`spikes/0163-load/proto.patch`; **not landed**). The live rows ran the unpatched build. One tenant of 10,000 `Source` nodes, one restored copy of it per row, **made by `HEAD` itself** (not the migrated tenant of 0159; see deviations). Ports 39900-39999, databases `ko_w163*` (dropped), scratch `/var/tmp/ko-load163` (removed). Raw results: `scripts/load/results/0163/`.

## The answer in plain words

**The held backlog (1,260 saves, 30 planted pairs) now empties in 60 to 62 s at latency 0 (two runs: 61.9 and 59.8 s; 0159: 100.0 and 99.9 s) and in 322 to 329 s at 0.2 s a model call (two runs: 322.5 and 328.6 s; 0159: 490.5 s, one run). That is 1.65 times faster at 0 and 1.5 times at 0.2 s. One lane does 20.4 and 21.1 saves a second at 0, and 3.9 and 3.8 at 0.2 s; 50 a second is 2.4 times and 13 times away.** Every acknowledged save read back, no leaks, no failed or dead job, no head-moved rerun, each of the 30 pairs has exactly one conflict of two claims, in all four rows.

What made the difference, by the account:

- **0160 did what it was for.** The by-property read of `Claim` by `subject` costs 0.15 ms inside Postgres now (0159: 0.65 ms); the conflict-check step went from 576 to 249 ms (h1; 224 in h2) with the same number of statements.
- **0161 does not do what it was for in the pipeline, and I found why.** The by-subject reads did not fall: a group still sends 729 `Claim` by `subject` reads (0159: 728). **The kept set of claims by subject is lost between jobs.** `Runtime::tenant()` builds a new `TenantRuntime` (and with it a new `ConflictEngine`, whose `carry` is a field) for every job, so the set lives from a group's `detect` to the same job's `sweep` and is gone at the next group. A one-row diagnostic log (24 groups) shows 24 `detect` runs, every one attaching with no kept set, and 24 `sweep` runs, every one finding the set `detect` left (section 5). On the logged row 50 percent of a group's by-subject reads ask for a subject an earlier group had read (up to 85 percent late in the drain). Nothing in the tests the spec lists would see it: they run on one engine.
- **0162 halved the Remember wait but it is bounded by the number of distinct people in a group, and this harness has 8 people.** Remember jobs run in groups of 8 (157 of 158 groups), but the backlog has only 8 people (one a writer), so a group has on average 3.4 distinct people and each person's turns run one after another: 820 to 868 ms a group, 130 to 137 s of the 322 to 329 s (0159: 261 s of 490 s). A row with 60 writers (about 7.2 people a group, a part-valid row, section 2) took 357 ms a group, 56 s. At latency 0 the Remember jobs are 2.4 to 2.5 s of the 60 s.
- **What is left at latency 0 is the ingest group** (90 groups of 14 sources, 624 to 663 ms; 0159: 1,033 ms): packs 256 ms (40 percent, of which 129 ms is the server's own compute), conflict check 249 ms, 47 ms of one thing and another. At 0.2 s the ingest group is 2.19 s, 1.45 s of it waiting for the model in three waves (extraction, conflict check 14 calls, packs 28 calls); the limiter never queued a call.
- **The first group after a start is not slower because of the kept set** (every group is cold, see above). It is slower anyway: the first about six groups of a drain take 2.5 times as long inside Postgres per statement (0.25 to 0.31 ms against 0.10 to 0.12 for the by-property read, same statements). Prewarming `shared_buffers` did not remove it. I do not know the cause (section 5).

Ranked next steps, each with the time it would save by my account (section 6): at latency 0, packs off the group's path (about 23 s of 60), the kept set kept across jobs (about 7 s), one meter insert a job (about 4.5 s), the single-node reads (up to 6 s); together by my estimate they bring the drain to about 20 to 25 s, which is 50 a second with no margin and mostly from the first item. At 0.2 s: the Remember group's people (up to 75 s of 130 for a backlog like this one, none of it for one with distinct people), packs off the path (93 s), the conflict-check wave (about 24 s). **Even with all three, one lane at 0.2 s does not get beyond about 10 to 17 saves a second; 50 needs bigger groups or more lanes.**

## 1. The held backlog at latency 0, against 0159

Same row as 0153, 0154 and 0159: worker held by a pause file, 8 writers save 150 captures each (1,200 saves), 30 planted pairs (60 saves), 1,260 saves held, 2,520 jobs (1,260 `Ingest`, 1,260 `Remember`), then released at one lane, `KO_JOB_POLL_SECS=1`, accounting on, the harness's readable-probe on (as 0159's `h1`, `h2`).

| row | time to empty (s) | jobs/s | saves/s | server cores | Postgres cores | server CPU s | Postgres CPU s | SQL statements a save | worker commits a save | head-moved reruns | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0159 h1 | 100.0 | 25.2 | 12.60 | 0.50 | 0.68 | 50.4 | 67.9 | 134.2 | 0.66 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| 0159 h2 | 99.9 | 25.2 | 12.61 | 0.49 | 0.68 | 49.4 | 68.4 | 133.4 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| **0163 h1** | **61.9** | 40.7 | 20.36 | 0.78 | 0.53 | 48.2 | 33.0 | 124.5 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11199 / 11199 |
| **0163 h2** | **59.8** | 42.1 | 21.07 | 0.79 | 0.52 | 47.4 | 31.1 | 123.6 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11199 / 11199 |

Means: 99.95 s to 60.85 s (**1.64 times**; 12.6 to 20.7 saves a second). Server CPU over the drain is the same (49.9 to 47.8 s) and Postgres CPU halves (68.2 to 32.0 s): the server is now the busier of the two (0.78 cores against 0.52). Statements a save fall only from 133.8 to 124.1 (the 0161 reads did not go, section 5); the number includes the harness probe's searches (about 110 statements each) as in 0159, so it overstates the worker's: on the probe-off logged row (`np-hlog`) a save costs 111 statements. The two rows are within 3.5 percent of each other. The 11,199 claims (not 11,200) come from a different seed tenant; marker count and distinct statements agree.

**Was the machine comparable?** I did not rerun 0159's binary. The two held rows differ by 3.5 percent; the idle poll costs 0.1 ms (as in 0159); load average at the start of the rows 0.8 to 2.3. Nothing says the machine was faster than in 0159; nothing proves it was the same. The tenant is also not the same one (deviations), which I cannot separate from the code change.

## 2. The held backlog at 0.2 s a model call, against 0159

The stub at 0.2 s a call from the start of the level (the captures made before the release are slower too).

| row | time to empty (s) | jobs/s | saves/s | server cores | Postgres cores | server CPU s | Postgres CPU s | head-moved reruns | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0159 lat | 490.5 | 5.1 | 2.57 | | | | | | | | | | |
| **0163 lat1** | **322.5** | 7.8 | 3.91 | 0.20 | 0.17 | 63.4 | 55.3 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11199 / 11199 |
| **0163 lat2** | **328.6** | 7.7 | 3.83 | 0.19 | 0.17 | 62.7 | 56.6 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11199 / 11199 |

Mean 325.6 s against 490.5 s (**1.51 times**). The two runs are 1.9 percent apart.

**Remember jobs a group and model calls in flight.** The backlog has **8 people**: the tenant's turns (about 10,700, the seed's and the held row's) are asked by 8 people (one per writer; the harness's writers decide, as the spec says). Remember jobs ran in groups of 8 (157 groups of 8, one of 4, in both runs); a group has on average **3.36 (lat1) and 3.31 (lat2) distinct people** (minimum 1 or 2, maximum 8). Per person the turns run in order, so a group is as long as its longest chain of calls. The stub's time-weighted count of calls in flight, over the whole drain (`results/0163/stub-inflight-0163.txt`):

| | all calls | Remember calls only |
|---|---|---|
| seconds with at least one call in flight | 263.5 (lat1), 270.9 (lat2) of about 339 to 345 | 125.9, 133.3 (the whole of their time) |
| mean in flight while any | 3.9, 3.8 | **2.0, 1.9** |
| seconds at 8 in flight | 83.6, 82.5 | 3.8, 3.4 |
| most in flight | 8 | 8 |

So a Remember group in this backlog had two calls in flight on average, not eight: 0162's concurrency is limited by the people, not by the limiter (limiter wait 0.0 ms in every group of every row). The ingest groups reach 8 in flight in the two waves.

**A part-valid row with more people (`p60lat1`).** I wanted the same backlog with 60 writers (60 people) at 0.2 s. It did not make the backlog: the 60 clients' captures took 724 s to make (the model latency applies to every ask), only 959 of 1,200 were made in the budget and 200 saves were acknowledged in the 14 s window, so the row has **308 saves** (not 1,260; 22 ingest groups) but the **1,260 Remember jobs** of every turn asked. Its Remember part is a valid measurement of a group with many people: **groups of 8 with 7.22 distinct people on average (3 to 8), 357 ms a group (reads 47, calls 300 of which model 259), 56.4 s for the 158 groups; 5.4 Remember calls in flight on average while any** (20.2 s at 8), against 820 to 868 ms and 130 to 137 s with 8 people. Its ingest side (308 saves, 105 s, 350 statements a save with the probe on) is not comparable and I did not use it. I did not repeat the row (15 minutes).

## 3. The time account at both latencies

Same method as 0154 and 0159: every `Worker::run_once` is cut into non-overlapping parts; the parts add up to the wall time; they agree with the harness (sum of the jobs' wall times 58.4 + 2.5 s against a drain of 61.9 s in `h1`). The Remember group has three steps of its own in the patch (`rg_reads`, `rg_calls`, `rg_writes`). SQL counts in a long job are process-wide (the probe's searches during a drain are in them; a Remember group at 0.2 s counts 700 statements, 600 of them not the worker's); times are the job's own. All rows have the accounting on.

**Ingest group** (mean over groups, ms; 0159 `h1` beside):

| part | 0159 h1 | 0163 h1 | 0163 h2 | 0163 lat1 | 0163 lat2 |
|---|---|---|---|---|---|
| groups (sources a group) | 90 (14.0) | 88 (14.3) | 90 (14.0) | 88 (14.3) | 88 (14.3) |
| wall time | 1,032.9 | **663.4** | **623.8** | **2,185.6** | 2,163 |
| SQL round trips | 701.9 | 342.7 | 314.0 | 407.2 | |
| commit (COMMIT with fsync; commits a group) | 4.0 (4.2) | 4.3 (4.2) | 4.3 | 4.7 | |
| store write path outside SQL | 3.5 | 3.8 | 3.6 | 4.0 | |
| queue | 5.7 | 6.0 | 5.9 | 5.8 | |
| model limiter wait | 0.0 | 0.0 | 0.0 | 0.0 | 0.0 |
| model calls (43 a group; part not overlapped with SQL) | 3.5 | 4.1 | 3.8 | **1,452.0** | 1,448 |
| text index | 35.3 | 37.4 | 36.5 | 37.7 | |
| vault | 1.0 | 1.1 | 1.1 | 1.1 | |
| other: the server's own compute, scheduling, pool waits | 276.2 | **262.2** | **253.0** | 271.1 | |
| server CPU of the job | 519 | 524 | 506 | 552 | |

At latency 0 the group is now 52 percent SQL, 40 percent the server's own compute, 6 percent the text index (h1). At 0.2 s it is 66 percent model wait, 19 percent SQL, 12 percent own compute. The server's own compute did not change (262 against 276 ms): it is now the second largest part and nobody has profiled it.

**By step** (ms a group; SQL ms and statements in brackets; 0159 `h1` in the last column):

| step | 0163 h1 | 0163 h2 | 0163 lat1 (model ms, calls) | 0159 h1 |
|---|---|---|---|---|
| extraction | 44.5 (27.3, 70) | 42.9 (26.2, 70) | 250.0 (198.0, 1) | 51.4 |
| **conflict check** | **248.6** (141.2, 898) | **223.9** (120.2, 865) | 756.7 (475.0, 14.3) | 575.6 (886) |
| `affected_by` | 17.2 (9.9, 120) | 16.9 | 19.3 | 16.4 |
| sweep | 10.0 (6.1, 36) | 7.4 | 9.8 | 14.9 |
| beliefs | 19.9 (12.0, 99) | 18.4 | 22.3 | 26.6 |
| **packs** | **255.9** (119.7, 244) | **247.8** (116.1, 248) | **1,057.6** (779.0, 28.0) | 283.2 (246) |
| marker | 3.7 | 3.8 | 4.2 | 3.8 |
| `trigger_since` | 16.1 | 16.2 | 17.5 | 15.5 |

(The steps do not add up to the wall time: about 45 ms of a group, 7 percent, is outside any step: leasing the group, taking the waiting jobs, the lane.) The model wall at 0.2 s is 1,452 ms a group: raw 8,849 ms in 43.3 calls (204 ms each), so 6.1 calls in flight on average; extraction 198 ms is one call, the conflict check 475 ms is 14.3 calls in 2.3 call times, the packs 779 ms is 28 calls in 3.8 call times. **Nothing waited on the limiter in any group of any row.**

**Remember group** (mean ms a group):

| | 0163 h1 | h2 | lat1 | lat2 | p60lat1 (7.2 people) | 0159 Remember job (per job) |
|---|---|---|---|---|---|---|
| groups (jobs a group) | 158 (8.0) | 158 (8.0) | 158 (8.0) | 158 (8.0) | 158 (8.0) | 1,260 (1) |
| wall time | **16.1** | 15 | **820.5** | 868 | **357** | 4.7 at 0 s, 207 at 0.2 s |
| reads (`rg_reads`) | 4.8 | | 6.0 | 6.1 | 47.1 | |
| model calls (`rg_calls`) | 4.1 (0.9 model) | | 806 (694 model, 8 calls) | 853 | 300 (259 model) | |
| writes (`rg_writes`) | 0.0 | | 0.1 | 0.1 | 0.1 | |
| total | 2.5 s (4 percent of the drain) | 2.4 s | **129.6 s (40 percent)** | 137.2 s (42 percent) | 56.4 s | 6.0 s and 261.2 s |

**The Remember group wrote nothing in any row.** The stub's memory reply is `{"add": [], ...}` and the harness's saves are statements, not preferences, so the curator adds nothing: `rg_writes` is 0.0 ms, one commit never happened, and **0162's write side (one commit a person, the later-turn-sees-the-earlier-memory rule, the lost-head rerun) was not exercised by this load**. The 16 ms a group at latency 0 is reads and calls only.

**The statements left** (the logged row `np-hlog`: 340 held saves, 25 ingest groups of 13.6 sources, probe off, so these are the worker's own; the Postgres log grew by 247.8 MB, see "what went wrong"): a group sends 1,377 statements, 268 ms inside Postgres, 8.1 of them `BEGIN` or `COMMIT`, 117 repeats within the job (8.5 percent; 0159: 118 of 1,485):

| statement | runs a group | ms inside Postgres each | ms a group | 0159 |
|---|---|---|---|---|
| `Claim` by `subject` (narrow statement) | **667.8** | **0.152** | **101.5** | 727.7 at 0.654 = 476 |
| `get_node` (`node_versions LEFT JOIN node_text`) | 196.5 | 0.527 | 103.6 | 211.5 at 0.503 |
| edges from a node | 107.8 | 0.042 | 4.5 | 118.6 |
| `usage_events` insert (the meter) | 80.1 | 0.060 (0.66 wall in the account) | 4.8 (about 53 wall) | 87.2 |
| edges by id | 55.2 | 0.037 | 2.0 | 60.0 |
| tenant model settings | 41.8 (40.8 repeats) | 0.017 | 0.7 | 41.4 |
| edges to a node | 41.5 | 0.119 | 4.9 | 46.7 |
| `Pack` by `target` | 25.7 | 0.112 | 2.9 | 27.9 at 0.613 |
| head with lineage | 25.0 (24.0 repeats) | 0.036 | 0.9 | 24.8 |
| tenant row | 21.3 (19.9 repeats) | 0.055 | 1.2 | 21.4 |
| `Conflict` by `claims` | 14.7 | 0.116 | 1.7 | 16.1 at 0.579 |
| `Claim` by `object` | 12.6 | 0.116 | 1.5 | 13.7 at 0.630 |
| `get_nodes` by `unnest` (12 a group) | 12.1 | 0.430 | 5.2 | |

All the by-property reads chose the narrow statement (0160's per-(tenant, type, key) choice); the only wide one is `Memory` by `person` in the Remember group (6.5 a job at 0.09 ms). Postgres time a group is 268 ms against 689; the biggest single piece is now `get_node` (104 ms), then by-subject reads (102 ms). Inside Postgres a group is 268 ms; the account's SQL part (round trips, client side included) is 343 ms, and the server's own compute 262 ms.

## 4. The live rows at 10,000 records

One run each from the same restored 10,000-record tenant, the unpatched `HEAD` build, default poll (5 s) as in 0151 and 0159, stub latency 0. 0151's and 0159's figures are those of `docs/spikes/0159-load-after-job-reads.md` section 3.

| row | 0151 | 0159 | **0163** |
|---|---|---|---|
| search p50 / p95 s, 8 clients | | - / 0.070 | **0.0571 / 0.0748** (155.7 a second) |
| search p50 / p95 s, 64 clients | | | **0.371 / 0.456** (200.3 a second); p95 0159: 0.476, 0151: 0.440 |
| ask p50 / p95 s, 8 clients | 0.324 / | 0.414 / | **0.325 / 0.394** (24.4 a second) |
| ask p50 / p95 s, 64 clients | 2.133 / | 2.936 / | **2.520 / 3.178** (24.3 a second) |
| search, ask SQL transactions a request | 109, 487 | 110, 483 | 109, 485 and 495 (8 and 64 clients) |
| save-only, 8 writers: accepted a second (p50 / p95 s) | 97.9 (0.054 / 0.130) | 98.8 (0.046 / 0.129) | **99.2 (0.048 / 0.113)** (1,190 acknowledged) |
| chat writers 8: accepted a second (save p50 / p95 s) | 26.0 (0.034 / 0.060) | 25.8 (0.037 / 0.072) | **28.6 (0.035 / 0.070)** |
| chat ask half, 8 writers, p50 / p95 s | | 0.134 / 0.723 | 0.128 / 0.553 |
| SQL transactions per acknowledged save, 8 chat writers | 314 | 349 | **332** |
| queue empty after the 20 s burst, 8 chat writers (jobs queued; jobs a second) | 96 s (1,181; 12.3) | 61 s (1,194; 19.6) | **39.2 s (1,307; 33.3)** |
| queue empty after save-only 8 writers (12 s) | 214 s (1,399; 6.5) | 126 s (1,401; 11.1) | **80.4 s (1,435; 17.8)** |
| read-back | 0 missing, 0 leaks | 0 / 0 | 0 missing, 0 leaks in both write rows (acknowledged 572 chat, 1,190 save-only) |

**Is ask back to 0151's?** At 8 clients yes: p50 0.325 s against 0.324 (0151) and 0.414 (0159); the SQL transactions a request are the same (485 against 483 and 487), so the 0159 slowdown was the by-property statement's cost per call, as 0159 suspected and did not prove; 0160 took it away. At 64 clients it is 2.52 s against 2.13 (0151) and 2.94 (0159): better than 0159 by 14 percent, still 18 percent above 0151, one run each and the load at 64 clients is queueing on a machine with 4 cores, so I would not read more into it. Saves did not get slower. **The drain after a burst is 1.6 times faster than 0159 and 2.4 to 2.7 times faster than 0151**: the queue empties 39 s after the 8-writer chat burst (target 60 s: met) and 80 s after the 8-writer save-only burst (still over).

Server log counts (`table163.py`; the debug line of a rerun is on in my rows as in 0159):

| row | ingest groups | head-moved reruns | reruns a group | "head moved again and again" | "summary failed" (`store`) | job failed |
|---|---|---|---|---|---|---|
| chat 8 | 64 | 104 | 1.6 | 1 | 1 | 0 |
| save-only 8 | 123 | 201 | 1.6 | 2 | 1 | 1 |

0159: 1.7 and 1.8 reruns a group, "again and again" 1 and 1. Not changed by this work; what a rerun costs is not measured.

Not run: save-only 32 writers, `open`, 1, 16 and 64-writer rows, a restart row, the migration row (the spec did not ask for them).

## 5. The first group after a start (0161's cold cost), and why 0161 does not act

**The kept set is lost at every job.** A diagnostic build (`spikes/0163-load/diag.patch`: log lines in `attach` and at the end of `detect`; one row of 340 saves, probe off; `results/0163/diag-carry-lines.txt`) shows, in 24 ingest groups:

- `detect` attached **24 times with no kept set** (`had=false`), every group, the first and the 24th alike.
- `sweep`, run in the same job straight after, attached 24 times **with the set `detect` had left** (`had=true`, e.g. 18 subjects with claims and 798 without) (the sweep's own reads are not counted in these lines).
- `detect` read 816, 120, 979, 865, 75, 1,067, 1,051, 933, ... subjects itself: the same as the number of by-subject statements without the carry.
- Cause: `crates/worker/src/runtime.rs` `Runtime::tenant()` calls `TenantRuntime::build` on every call and the worker calls it for every job; the `ConflictEngine` (`carry` field, `crates/conflict/src/lib.rs`) is built inside it (`crates/worker/src/tenant.rs` line 248). The `PackBuilder`'s carry of open conflicts (0156) lives in the same object and I did not test it, but it is built in the same place.
- What a kept set could answer, on the logged row (`xgroup163.py`): `Claim` by `subject` 668 reads a group, 7,996 distinct subjects in 25 groups, **335 reads a group (50 percent) ask for a subject an earlier group had already read** (806 of 946 in the last groups); `Pack` by `target` 49 percent, `Claim` by `object` 49 percent. (The reads are about subjects linked to a new claim, and most are nodes with no claims; these count by value, the kept set also remembers "has no claims".)

So "the first group pays conflict detection's cold cost" is true of **every** group in the pipeline today, and the first group after a start does not pay more of it than the second. The tests of 0161 (one engine across runs) cannot see this; a test that builds the runtime twice for one tenant would.

**The first groups are slower anyway.** The first about six groups of a drain take much longer than the later ones with the same statements. Per ingest group, detect step, sources a group of 18 to 20, SQL ms (statements) and group ms:

| row | group 1 | group 2 to 6 (of 18 to 20 sources) | later groups of 18 to 20 sources (n) | detect SQL ms per statement, first 6 against after |
|---|---|---|---|---|
| h1 | 1,359 ms; detect 511, SQL 342 (1,195 stmts) | 1,090 to 1,177 ms; detect 468 to 518 | 805 ms; detect 317, SQL 174 (1,186) (56) | 0.29 to 0.16, then 0.12 to 0.14 |
| h2 | 1,269; detect 468, SQL 343 (1,402) | 1,121 to 1,161; detect 457 to 547 | 772; detect 296, SQL 153 (1,177) (55) | |
| lat1 | 3,254; detect 1,136, SQL 551 (2,242) | 2,884 to 3,036 | 2,722; detect 966, SQL 214 (1,189) (55) | |
| lat2 | 3,211; detect 1,103, SQL 536 | 2,665 to 3,101 | 2,705; detect 959, SQL 212 (55) | |
| diag (probe off) | 1,268; detect 519, SQL 348 (981) | 1,200 to 1,312 | 990; detect 316, SQL 162 (1,117) (12) | |
| pw1 (probe off, shared buffers prewarmed) | 1,458; detect 632, SQL 423 (1,049) | 1,322 to 1,438 | 948; detect 307, SQL 156 (1,123) (12) | 0.33 to 0.40, then 0.12 to 0.15 |

(h1 and h2 are with the probe on, so their early statement counts are inflated by its searches; diag and pw1 are not.) The first group is 1.3 to 1.5 times a later group of the same size at latency 0 (1,359 against 805 ms), the first six groups 1.3 to 1.7 times; at 0.2 s 1.2 times (the model waits do not change). Inside Postgres, on the logged row, the by-property statement costs 0.25 to 0.31 ms in the first six groups and 0.09 to 0.12 ms after. **Postgres's own buffers are not the cause**: `pg_prewarm` of 106 MB of the tenant's hot tables and indexes before the row (`pw1`) left the first six groups as slow (SQL 380 to 430 ms against 156). I do not know what it is. Candidates I did not test: the planner or statement caches of each pooled connection; a GIN pending list that the first writes of a drain leave long (the by-property index is a GIN over `props`); statistics out of date for the rows the first groups add. The cost is about 6 groups times 0.2 to 0.5 s, 1.5 to 3 s of a 60 s drain, a start-up cost and not a rate.

## 6. What to do next, ranked, with the time each would save

By my account; estimates, not measurements of the changes. A group at latency 0 is 624 to 663 ms, 90 groups in the 60 s drain (so 100 ms a group is 9 s); at 0.2 s it is 2.19 s, 88 groups in 192 s, and the Remember groups are 130 s.

**At latency 0 (drain 60.9 s; 25.2 s is 50 saves a second):**

1. **Packs out of the group's path** (ADR 0018 and spec 0164 are about this): the packs step is 256 ms a group, 40 percent (SQL 120 ms, the server's own compute 129 ms, model 2). Taking it away saves about **23 s of 60** (if the delayed refresh costs nothing on the lane).
2. **Keep the conflict kept set across jobs** (build the engine once per tenant, not per job, or hold the carry in the runtime): 335 of the 668 by-subject reads a group go (50 percent; 85 percent late in a drain), each 0.15 ms inside Postgres and about 0.24 ms in the account including the round trip: **about 80 ms a group, 7 s of 60** (and none of the cold cost, which is the same in every group today). The tests need a runtime built twice.
3. **One meter insert a job instead of 80 to 87 of them** (each its own autocommitted statement, 0.66 ms in the account): about 50 ms a group, **4.5 s of 60**.
4. **The single-node reads** (`get_node`: 196 a group at 0.53 ms inside Postgres, 104 ms; 14 repeat within the job): how many can be batched into one `get_nodes` I did not look at; up to about 70 ms a group, **up to 6 s**.
5. The repeats within the job (settings 41 and the tenant row 20 and the lineage head 24, 117 statements a group): about 10 ms a group, **1 s**.
6. The server's own compute (262 ms a group, 40 percent): unprofiled; it is 129 ms of the packs step and 70 ms of the conflict step. A profile of the worker thread is the measurement to take before an estimate.

**How far from 50 a second:** 20.4 and 21.1 now, **2.4 times short**; 35 s must go from 60. Items 1 to 4 add up to about 40 s by this account, so the drain would be about 20 to 25 s, which is 50 to 60 a second *only if all four work as estimated and item 1 delivers its 23 s*; without item 1 the other three bring it to about 45 s, 28 saves a second.

**At 0.2 s a model call (drain 325.6 s; 25.2 s is 50 saves a second):**

1. **Remember: the people in a group.** 130 to 137 s of 325 (41 percent) at 2.0 calls in flight. With 8 people in the backlog a group's calls are chains (3.4 people, about 2.4 turns each). Putting one person's several turns in one model call, or taking up to 8 *people* rather than 8 jobs when a person has several waiting, would make a group about one call time: **up to about 75 s** here (to about 50 s). **For a backlog whose people are distinct it is already there** (7.2 people a group: 56 s, from `p60lat1`), and the further gain is small (about 10 s). How many people share a lane in a real deployment decides which of the two it is; the harness cannot say.
2. **Packs out of the group's path**: the packs step is 1,058 ms of 2,186 (48 percent: 28 calls in 3.8 call times, 779 ms, plus SQL 143 and own compute 129): **about 93 s of 325** (28 percent).
3. **The conflict-check calls** (14.3 a group in 2.3 call times, 475 ms): one wave of 8 plus one of 6. Fewer, larger calls (several candidates in one request) or all in one wave: **about 24 s** (270 ms a group, if one call time is left).
4. The latency-0 items 2 to 5 (about 18 s together at this latency too, they are the same SQL and cost the same milliseconds a group).
5. The extraction call (198 ms, one call a group): no cheaper unless two groups' extractions overlap.

**How far from 50 a second:** 3.9 and 3.8 now, **13 times short**. Items 1 to 3 (about 190 s) would bring the drain to about 133 s, 9.5 saves a second, still 5 times short. The floor of one lane with the groups as they are (20 sources at most): extraction one call, conflict check one wave, packs off the path: 3 call times a group, 0.6 s, plus about 0.45 s of SQL and own compute, 1.05 s a group, 88 groups, **about 90 s, 14 saves a second at best**. **At 0.2 s one lane cannot reach 50 a second with groups of 20**; it needs groups several times bigger or more than one lane.

## 7. Not measured

- **0162's writes**: no Remember group wrote a memory (the stub's curator adds nothing), so the one-commit-a-person write, a later turn seeing an earlier memory, the lost-head rerun and a failed call in a group are untested by load. The Remember group's wall at 0.2 s may be longer with real writes.
- A held backlog with many people at both latencies (the one try, `p60lat1`, is valid for the Remember part only, at 0.2 s only); latency 0 with many people (the Remember jobs are 4 percent of the drain there, not worth it).
- 0156's carry of open conflicts in the pack builder (the same per-job construction suggests it is lost too; not tested).
- The cause of the slow first six groups; the cost of a head-moved rerun; the live rows at 1, 16, 32 and 64 writers, `open`, and a restart; more than one tenant and more than one lane; a tenant migrated from older code (0159's was; this one is made by `HEAD`); real text (the synthetic captures share words, so about 50 subjects a source are linked and read; the repeat share across groups is the synthetic text's); a profile of the server's own compute; readable-latency of the saves in the live rows (the harness records it; I did not tabulate it).
- 0159's machine speed (not rerun).

## 8. What went wrong

- **The first port of the 0159 patch failed halfway** (the anchor around `join_waiting` moved with 0162): `port.py` had edited seven files and exited; I restored with `git checkout -- crates` (my own edits), fixed the anchor, and applied again. Nothing was built from the half-applied tree.
- **`p60lat1` did not make the 1,260-save backlog** (section 2): the model latency applies to the pre-created asks; the row is a Remember-only measurement. Not repeated.
- **The probe (the harness's readable-probe) inflates statement counts and early-group times in the probe-on rows** (`h1`, `h2`, `lat1`, `lat2`), as in 0159; `np-hlog`, `diag` and `pw1` ran with `KO_LOAD_NO_PROBE=1`. The statement counts of a Remember group at 0.2 s (700) are mostly the probe's.
- **The seed took 16 minutes** (345 s writing at 29 records a second, 436 s draining; two harness timeouts logged, `chat_ask` and `write_chat`, one each; no data loss: the held rows read back everything). The tenant has 110,535 `node_text` rows, 19,998 claim versions and 286 MB.
- **A `git` checkpoint by the lead (`8787ae4`, `41cdfb3`) committed my harness files while I worked**; it did not contain the patched `crates/`. Nothing to do.
- **The shared Postgres log grew by 247.8 MB** (from 67,905 to 247,886,932 bytes then 247,891,823 bytes at the end) in the one logged row (`np-hlog`, `log_min_duration_statement = 0` on `ko_w163` for 75 s; reset with `ALTER DATABASE ... RESET`, `pg_db_role_setting` is empty after). I did not truncate it; **the lead may want to rotate it**.
- `foreground sleep` is blocked here; waits are `timeout N bash -c 'until ...'` loops.

## 9. Deviations from the spec

- Held backlog: two runs at latency 0 (`h1`, `h2`) and two at 0.2 s (`lat1`, `lat2`) as asked; extra rows: `np-hlog` (one logged row, 340 saves, probe off, statements for the account), `p60lat1` (60 writers, part valid), `diag` (340 saves, a diagnostic build with log lines on conflict detection's kept set; probe off), `pw1` (the same with `pg_prewarm` before; probe off).
- Step 4 (live rows): ask and search at 8 and 64 clients, save-only 8 writers, chat 8 writers with the queue-empty time; the 32-writer save-only row 0159 had was not asked and not run. One run each, from a restored copy of the tenant.
- The tenant is one made by `HEAD`'s own code (10,000 chat saves through the stock build), vacuumed and analysed, not 0159's tenant made by the code before 0157 and migrated; the tables differ in size and distribution (e.g. 19,998 claim versions on how many subjects I did not count), so a part of any difference to 0159 may be the tenant. The migration row was not asked.
- The patch (`proto.patch`) is 0159's accounting and pause file ported to `HEAD` plus: `set_kind` placed after `join_remember` (so a Remember group is one record with its job count), three steps in `ChatEngine::remember_group` (`rg_reads`, `rg_calls`, `rg_writes`) and `note_group` (jobs and distinct people in the record). `diag.patch` is a second, separate local edit of `crates/conflict` (log lines), used for one row. Both restored.
- `scripts/load/stub.py` has a time-weighted count of calls in flight (`hist_s`, `hist_memory_s`; additions only; reset by `POST /_config {"reset": true}`); `plans163.py` has an optional writers argument. Earlier plans work as before.
- Step 5: measured by the first six groups of the held rows against later groups of the same size, not by a restarted server on a warm database (the harness has no restart in a held row); the prewarm row is the only control.

## Files

`docs/spikes/0163-load-after-lookups-and-remember.md` (this file); `spikes/0163-load/`: `port.py` (the by-hand port, to `HEAD` `c815b47`; edits `crates/{kernel,api,models,vault,worker,interview,store-pg,chat}`), `spike_acct.rs` (the accounting module with `note_group`), `proto.patch` (its result as a diff), `diag.py` and `diag.patch` (the log lines of section 5), `restore.sh` (puts `crates/` back), `dbsnap.sh`, `run_row.sh` (also `PREWARM=1` and a writers argument), `run_all.sh` (rows `h1`, `h2`, `lat1`, `lat2`, `np-hlog`, `p60lat1`), `run_live.sh`, `prewarm.sql`; `scripts/load/`: `plans163.py`, `plan_seed163.json`, `plan_fixed163.json` (last one written), `plan_live163_{reads,chat8,save8}.json`, `table163.py` (live rows, from 0159's), `pglog163.py` (0159's with the statement shape in the key), `xgroup163.py` (reads that repeat an earlier group's), `summ163.py` (Remember and ingest groups, in-flight, first groups, steps), `stub.py` (the in-flight count); `acct154.py` and `table154.py` and `rows154.py` are used as they are. Results `scripts/load/results/0163/`: every row's level record, server log gzipped, commits by message, transactions, the accounting files gzipped, the stub's `/_stats` gzipped, the tables (`tables-held-0163.md`, `tables-live-0163.md`), the accounts (`accounts-0163.txt`, `account154-*.txt`), `stub-inflight-0163.txt`, `first-groups-0163.txt`, `np-hlog.pglog-analysis.txt` (not the log itself), `diag-carry-lines.txt`.

## Cleanup

- `crates/` restored with `git checkout -- crates`; the new file `crates/kernel/src/spike_acct.rs` removed by hand. `git status --short` shows only owned paths; `scripts/adlc lane 0163` passes.
- Databases `ko_w163`, `ko_w163_new` dropped (none named `ko_w163*` remain); no other database or schema touched. `/var/tmp/ko-load163` (binaries, snapshots, results copies, logs) removed; nothing under the repository's `target/` deleted (the three builds went into it, `CARGO_INCREMENTAL=0`, no `cargo clean`). No server, stub, harness, sampler or runner process of mine is left. `python3 -m py_compile scripts/load/*.py` passes; `__pycache__` removed.
- No database URL with a password, master key or token is in a kept file.
