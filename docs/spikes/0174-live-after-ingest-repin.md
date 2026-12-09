# Spike 0174: live writers after the ingest re-pin (spec 0172), at model latency 0 and 0.2 s

Measured 2026-12-09 by worker `sonnet-0174` on the same 4 vCPU, 16 GB shared machine as 0171, through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `09d37e7` (0172 landed) with a local accounting patch (`spikes/0174-load/port.py`, `proto.patch`; `CARGO_INCREMENTAL=0`; product code restored afterwards). A fresh 10,000-record tenant (26,736 commits) was seeded with the 0163 / 0166 / 0169 / 0171 recipe and restored from a snapshot before every row. Server defaults (pack refresh delay 30 s, job poll 5 s for the live rows, 1 s for the held rows, one lane). Row definitions as 0171: 8 save-only writers, 120 s (plus 2 s warm-up), open-loop paced, captures made first, harness readable-probe on, "queue" counts jobs queued (a held refresh is one). Differences from 0171: the tail wait after the writers stop is 50 s, not 90 s (to fit the time); in the 0.2 s rows the captures are made with the stub at 0 s, the harness waits for the queue to empty, and the stub answers in 0.2 s for the window and the drain (`KO_LOAD_LATENCY_LIVE`, `loadgen.py`); the mixed rows are 60 s as in 0171.

"Keeps up" below is 0171's reading: the queue is small at the end of the load, the claims are stored seconds after the writers stop, the worst save-to-claims lag is a few tens of seconds at most and does not grow through the row. A row where the lane is busy 99 to 100 percent can still keep up, because the groups of sources a job takes grow with the queue (about 1.2 sources a job at 7.5 a second, 9.6 at 25, 14 at 35 at latency 0); I give the lane figure beside each row.

## The answer in plain words

**1. Latency 0: the worker keeps up with every rate the writers could push through the API up to 25 a second target (22.6 a second acknowledged), and not at 35 (31.1 acknowledged).** 0171: 10 reliably, 12.5 in one run in two, not 15 and 25. Worker reruns at 7.5, 10, 12.5, 15, 20, 25: 0 in every row, in both runs of 25 (0171: 205 to 636 at the same rates). Queue at the end of the load 3, 16, 16, 4, 77, 243 jobs, claims stored 3.1, 6.2, 5.2, 6.2, 4.1, 6.2 s after the writers stop, worst lag 6.2, 9.5, 9.8, 12.4, 13.6, 13.1 s. The lane is 62, 80, 87, 93, 99.5 and 99.6 percent busy in those rows, so 20 to 25 a second is at the edge, not far below it. At 35 a second (31.1 acknowledged) the queue grows through the load (2,870 jobs at the end), claims are stored 57.9 s after the writers stop, worst lag 94.9 s, 81 percent over 60 s. The second run of 25 (22.4 acknowledged: queue 31, claims stored 0.0 s after, worst lag 11.7 s, pack freshness max 37.7 s, 0 reruns) agrees with the first. The highest rate is therefore between 25 and 35 a second target (22.6 and 31.1 acknowledged); I did not look for it. Acknowledged rates are under the target (1.5 to 2 percent at 7.5 to 10, 4 percent at 12.5, 5 percent at 15, 10 to 11 percent at 20, 25 and 35); I did not look into it, as 0171 did not.

**2. Latency 0: ADR 0018's 60 second bound holds in every row up to 25 a second, and fails at 35.** Pack freshness p50 / p95 / max: 7.5 a second 23.1 / 33.6 / 34.6 s; 10 25.3 / 34.6 / 35.6; 12.5 26.0 / 35.0 / 36.1; 15 27.7 / 35.3 / 36.4; 20 31.0 / 38.2 / 39.1; 25 31.0 / 42.7 / 44.3 (0171: 12.5 a second 78.7 / 80.6 in one run, 15 a second 72.4 / 109.5 / 112.2, 25 a second 167.0 / 176.2). At 35 a second 67.9 / 159.6 / 160.2 s, 64 percent over 60 s, because the lane is full of ingest jobs and the queue is not empty.

**3. Latency 0: lost-attempt time is 0 s in every row up to 25 a second (0171: 77 s of 140 s busy lane at 15 a second, at least 102 s of 168 s at 25).** Nothing was lost because the commits in between were harmless saves: the re-pin wrote the commit again 66, 102, 157, 257, 231 and 315 times for extraction and 70, 170, 363, 376, 337 and 315 times for beliefs (rows 7.5 to 25), no model call, and at most 15 re-pins one commit needed. At 35 a second 10 worker reruns (6 jobs, at most 3 a job) remain, every one because a commit had already been written again 32 times (`MAX_REPINS`) and the head moved once more (9 extraction commits, 1 belief commit); one lost attempt took 2.3 s (p50), 22.1 s lost of 180 s busy lane (12 percent). No job gave up in any row. What the re-pin costs: writing again took 12.8 ms (extraction) and 7.7 ms (beliefs) each at 7.5 a second and 36.5 and 31.5 ms at 25 a second; 2 percent of the busy lane at 7.5 a second, 8 percent at 15, 18 percent at 25 (section 4).

**4. Latency 0.2 s (first live rows at 0.2 s): the worker keeps up to 10 a second target (8.7 and 8.8 acknowledged, two runs) with no margin, cleanly to 7.5 (6.6 acknowledged), and does not at 15 (13.2 acknowledged).** 1, 2, 3.75, 5, 7.5: queue 1, 1, 1, 5, 1 at the end of the load, claims stored 0.0, 0.0, 0.0, 1.1, 1.1 s after the writers stop, worst lag 2.7, 5.7, 8.4, 10.8, 15.1 s; the second run of 7.5: queue 8, claims stored 13.4 s after, worst lag 17.3 s. 10 a second (two runs): queue 125 and 87 at the end, claims stored 11.4 and 12.3 s after, worst lag 17.8 and 17.1 s, lane 100 percent busy, so the queue is not empty when the writers stop but the lag stays bounded; 15 a second: queue 583 (it grows through the row), claims stored 49.4 s after, lag p50 / p95 / max 25.0 / 53.4 / 54.3 s. 0171 computed a ceiling near 5 a second from the held rows (190 ms of lane a save); measured it is higher, 7.5 to about 9 acknowledged a second, because a job's cost is mostly its model calls (about 0.4 s) and a job takes more sources as the queue grows: 1.2 sources and 485 ms a job at 2 a second, 2.1 and 492 ms at 3.75, 12 and 1,009 ms at 10, 13.4 and 981 ms at 15 (232 ms a source against 73 ms). 

**5. Latency 0.2 s: ADR 0018's 60 second bound holds to 3.75 a second, fails at 5 and 7.5, and holds at 10.** Pack freshness max, share over 60 s: 1 a second 35.9 s, 0 percent; 2 38.2, 0; 3.75 40.7, 0; **5: 65.3 s, 11.0 percent**; **7.5: 89.0 s, 38.8 percent**; 10: 50.2 s, 0 percent; 15: 108.5 s, 55.1 percent. It is not monotonic, and it repeats: 7.5 a second again fails in the second run (73.6 s max, 43.5 percent over 60 s), 10 again holds (53.7 s, 0 percent). At 10 a second the four refreshes of the first run were leased 37.9, 21.0, 24.4 and 19.0 s after they were enqueued (second run 37.7, 28.5, 36.0, 8.5), in the second 7.5 a second run 59.6 and 45.0 s and at 5 a second the third refresh was leased 48.2 s after it was enqueued and at 7.5 the two were leased 49.9 and 62.4 s after (19 to 38 s in the rows where the bound held), behind ingest jobs, with the lane 99.4 and 99.8 percent busy. A refresh at 0.2 s holds the lane 5 s at 2 a second (about 106 packs) and 8 to 15 s from 5 a second up (200 to 360 packs), 11 to 27 percent of the lane. Why a due refresh waits behind the ingest jobs when the lane is full, I did not find (section 8). 

**6. Lost-attempt time at 0.2 s: 0 s in every row (0 reruns, 0 jobs gave up, no re-pin stopped).** Re-pins ok 17 / 54 / 131 / 151 / 193 / 121 / 140 (extraction, rows 1 to 15) and 0 / 64 / 135 / 159 / 179 / 110 / 114 (beliefs, the 1 a second row lost no belief commit, so none was written again). Writing again at 0.2 s: 10.9 to 15.4 ms each at 3.75 to 7.5 a second, 44.6 ms at 15; 2.3, 4.6 and 6.4 percent of the busy lane at 3.75, 7.5 and 15 a second.

**7. Mixed rows (8 chat writers and 8 ask clients, latency 0): the re-pin covers the chat turn, not the thread summary or the new thread.** At 7.5 (6.70 acknowledged) 21 reruns in 15 jobs (0171: 182 at 7.5, in 57 jobs), at 10 (8.77 acknowledged) 41 reruns in 7 jobs, one job 17 times (0171 at 12.5: 105 in 7 jobs, one 62 times). Every rerun has the same cause in the commit log: 20 of 21 and 33 of 41 are a `summarise chat thread` commit (it adds a `ThreadSummary` node, a type not on the allowlist `UNREAD_TYPES` = `CaptureProposal`, `Thread`, `Turn`), 1 of 21 and 8 of 41 a `create chat thread` commit (it adds a `Scope` node). Chat turn commits (on the allowlist as `Turn` and `Thread`) were re-pinned over. Remember's memories and a claim from another job caused no rerun in any row, and cannot while one lane runs: a Remember group or another ingest job holds the lane while the attempt runs, so they never commit between the plan and the commit. They would only show with a second worker process on the tenant, which I did not run. The 10 a second mixed row does not keep up (queue 519 at the end, claims stored 9.3 s after, worst lag 40.2 s); lost attempts are 8.2 s of 70.9 s of busy lane (11.6 percent); the 7.5 row keeps up (queue 0, worst lag 15.3 s, 1.8 s of 62.6 s lost, 2.9 percent).

**8. Held backlog (1,260 saves, 30 pairs): nothing changed.** 0 missing of 1,260, 0 leaks, 30 of 30 pairs with one conflict, 11,199 claims (marker and distinct), no failed or dead job, no head move, at 0 and at 0.2 s. Claims stored 32.0 s (latency 0; 0171: 26.8 and 25.7) and 264.1 s (0.2 s; 0171: 244.0 and 263.4).

## 1. Live rows at latency 0 against 0171 row by row

8 save-only writers, 120 s. Target is saves a second asked; acknowledged is saves a second acknowledged. 0171 values from its section 1 (two runs where it had two). Lag is the time the Ingest job holding a save's claims was done minus the time the save was acknowledged (p50, p95, max). "Reruns" is the worker's reruns of a job after `HeadMoved` (jobs, worst a job).

| row (target) | 0171 acked / queue at end (peak) / lag p50, p95, max (s) / claims stored after load (s) / packs fresh after load (s) / reruns (jobs, worst) | 0174 acked / queue at end (peak) / lag p50, p95, max (s) / claims stored after load (s) / packs fresh after load (s) | 0174 reruns (jobs, worst) / gave up | re-pins ok: extraction / detection / beliefs | lane busy |
|---|---|---|---|---|---|
| 7.5 | 7.36, 7.35 / 12 (20), 11 (19) / 0.0, 4.0, 6.5 and 0.0, 4.0, 6.3 / 2.1, 3.1 / 30.9, 29.9 / 211 (177, 6), 205 (192, 4) | **7.37** / 3 (35) / 0.0, 4.1, 6.2 / 3.1 / 33.1 | **0** / 0 | 66 / 0 / 70 | 62 % |
| 10 | 9.50, 9.70 / 57 (72), 15 (56) / 0.1, 8.8, 12.2 and 0.1, 5.4, 7.9 / 2.1, 4.1 / 10.4, 35.0 / 372 (244, 25), 367 (230, 9) | **9.68** / 16 (58) / 0.1, 6.8, 9.5 / 6.2 / 28.9 | **0** / 0 | 102 / 0 / 170 | 80 % |
| 12.5 | 11.79, 11.47 / 1 (92), 475 (475) / 0.3, 7.5, 9.8 and 5.7, 42.7, 47.5 / 0.0, 9.3 / 9.3, 20.6 / 550 (285, 12), 577 (222, **100**) | **12.04** / 16 (96) / 0.2, 7.6, 9.8 / 5.2 / 31.0 | **0** / 0 | 157 / 0 / 363 | 87 % |
| 15 | 13.56 / 945 (1,067) / 40.7, 79.9, 84.7 / 19.6 / 27.8 / 636 (186, **100**) | **14.18** / 4 (127) / 0.3, 9.2, 12.4 / 6.2 / 34.0 | **0** / 0 | 257 / 0 / 376 | 93 % |
| 20 (not in 0171) | | **17.94** / 77 (208) / 5.2, 12.6, 13.6 / 4.1 / 12.4 | **0** / 0 | 231 / 0 / 337 | 99.5 % |
| 25 | 21.88 / 2,527 (2,476) / 82.1, 115.7, 118.3 / 45.4 / 65.0 / 565 (69, **100**) | **22.62** / 243 (243) / 3.2, 11.4, 13.1 / 6.2 / 12.4 | **0** / 0 | 315 / 0 / 315 | 99.6 % |
| 25, second run | | **22.37** / 31 (209) / 3.8, 10.2, 11.7 / 0.0 / 7.2 | **0** / 0 | 272 / 0 / 358 | 99.7 % | | | |
| 35 (first that does not keep up) | | 31.08 / **2,870** (2,821) / 74.5, 93.5, 94.9 (81.3 % over 60 s) / **57.9** / 72.3 | **10 (6, 3)** / 0 | 644 / 0 / 288 (9 and 1 stopped at `MAX_REPINS`) | 99.9 % |

Pack freshness (the time a refresh wrote a pack minus the earliest save that made it stale, p50 / p95 / max, share over 60 s): 7.5 a second 23.1 / 33.6 / 34.6, 0 %; 10 25.3 / 34.6 / 35.6, 0 %; 12.5 26.0 / 35.0 / 36.1, 0 %; 15 27.7 / 35.3 / 36.4, 0 %; 20 31.0 / 38.2 / 39.1, 0 %; 25 31.0 / 42.7 / 44.3, 0 % (second run 29.9 / 36.4 / 37.7, 0 %); 35 67.9 / 159.6 / 160.2, 64.1 %. Refresh jobs hold the lane 5 to 11 s at 7.5 to 25 a second (the first and the last in the row are the longest and the shortest); 20 to 24 percent of the lane at 10 to 25 a second.

0 whole index rebuilds in every row, read-back 0 missing and 0 leaks in every row (checked in all rows below too). The re-pin count above is `acct-NAME.jsonl.repin` (extraction `write_window` commit, detection commit, belief commit; one line per loss). **Detection never lost a commit and never re-pinned in a save-only row, because it writes no commit when no contradiction is found**: every row has 0 `detect conflicts` commits (only the held rows, with 30 planted pairs, have them), so the detection re-pin was not exercised by any live row; it is covered by 0172's own tests, and I did not measure it.

How the pre-0172 reruns at 15 and 25 a second were built up in 0171 is in its section 7; here at 15 a second 0 jobs were run again and 257 + 376 commits were written again instead (about 10 ms each at 7.5 a second, 15 ms at 15, 36 ms at 25).

## 2. Live rows at model latency 0.2 s

Same writers, the stub at 0.2 s a model call for the window and the drain (the stub's latency is the harness's `latency`; `hist_s` of the stub samples shows the 0.2 s bucket). The number of sources a job takes is `extract knowledge from N source(s)` commits against saves: 1.2 at 2 a second, 2.2 at 3.75, 10.2 at 10, 14.2 at 15.

| row (target) | acked / queue at end (peak) / claims stored after load (s) / packs fresh after load (s) | lag p50, p95, max (s) / over 60 s | re-pins ok: extraction / beliefs | reruns / gave up | lane busy | pack freshness p50 / p95 / max (s), over 60 s |
|---|---|---|---|---|---|---|
| 1 | 0.95 / 1 (8) / 0.0 / 5.2 | 0.0, 1.2, 2.7 / 0 % | 17 / 0 | 0 / 0 | 50 % | 20.7 / 33.9 / 35.9, 0 % |
| 2 | 1.93 / 1 (8) / 0.0 / 10.3 | 0.7, 4.0, 5.7 / 0 % | 54 / 64 | 0 / 0 | 87 % | 22.7 / 37.6 / 38.2, 0 % |
| 3.75 | 3.42 / 1 (17) / 0.0 / 12.4 | 0.9, 6.3, 8.4 / 0 % | 131 / 135 | 0 / 0 | 98 % | 25.1 / 40.7 / 40.7, 0 % |
| 5 | 4.42 / 5 (40) / 1.1 / 14.5 | 0.9, 7.6, 10.8 / 0 % | 151 / 159 | 0 / 0 | 99.4 % | 34.8 / **65.3 / 65.3**, **11.0 %** |
| 7.5 | 6.57 / 1 (83) / 1.1 / 18.5 | 1.0, 11.7, 15.1 / 0 % | 193 / 179 | 0 / 0 | 99.8 % | 55.8 / 87.7 / **89.0**, **38.8 %** |
| 7.5, second run | **6.57** / 8 (92) / 13.4 / 31.9 | 1.0, 14.1, 17.3 / 0 % | 180 / 188 | 0 / 0 | 99.9 % | 56.5 / 73.6 / 73.6, **43.5 %** | | | | | |
| 10 | 8.80 / 125 (125) / 11.4 / 24.8 | 7.7, 15.1, 17.8 / 0 % | 121 / 110 | 0 / 0 | 100 % | 37.6 / 48.3 / 50.2, 0 % |
| 10, second run | **8.70** / 87 (120) / 12.3 / 17.5 | 6.2, 14.6, 17.1 / 0 % | 134 / 119 | 0 / 0 | 99.9 % | 36.6 / 51.7 / 53.7, 0 % | | | | | |
| 15 | 13.15 / **583** (555) / **49.4** / 64.9 | 25.0, 53.4, 54.3 / 0 % | 140 / 114 | 0 / 0 | 100 % | 61.8 / 105.7 / 108.5, 55.1 % |

"Highest that keeps up": 10 a second target (8.8 and 8.7 acknowledged) in two runs, with the queue not empty at the end (125 and 87 jobs), claims stored 11 to 12 s after the writers stop, lag max 17.1 to 17.8 s and the lane full; 7.5 has the same lag (15.1 and 17.3 s) with a shorter queue in one run; 15 a second does not (the queue grows from 3 s to 555 and the claims are stored 49 s after). 0171's near-5-a-second ceiling (190 ms of lane a save from the held rows) was too low: it is about 8 to 9 saves a second acknowledged. The held backlog at 0.2 s costs 210 ms of lane a save (264.1 s for 1,260 saves, section 5) and counts 1.00 memory call a save in the stub's samples; in the live rows a Remember job is 11 ms with no model time in its account, and the ingest job costs 73 ms a source at 13 sources a job. I did not find why the held row has the memory calls and the live rows do not.

## 3. Re-pins, worker reruns and what caused them, per row

Counts of lines in `acct-NAME.jsonl.repin`. A "stopped" re-pin is a loss at the job's own commit where `only_adds_unread` answered false or `MAX_REPINS` was reached; every stopped re-pin ended in a worker rerun (counts equal: 9 + 1 = 10 at 35 a second, 21 and 41 in the mixed rows).

| row | extraction re-pins ok | detection re-pins | belief re-pins ok | stopped (cause) | worker reruns (jobs, worst) | gave up | most re-pins one commit needed (extraction, beliefs) |
|---|---|---|---|---|---|---|---|
| 7.5, 10, 12.5, 15, 20 | 66, 102, 157, 257, 231 | 0 | 70, 170, 363, 376, 337 | none | 0 | 0 | 3 and 2, 2 and 3, 4 and 4, 4 and 4, 4 and 5 |
| 25 | 315 | 0 | 315 | none | 0 | 0 | 15 and 11 |
| 35 | 644 | 0 | 288 | extraction: `MAX_REPINS` 9; beliefs: `MAX_REPINS` 1 | 10 (6, 3) | 0 | 32 and 32 |
| 0.2 s, 1 to 15 | 17 to 193 | 0 | 0 to 179 | none | 0 | 0 | at most 3 |
| mixed 7.5 | 84 | 0 | 132 | extraction: `summarise chat thread` adds `ThreadSummary` 20, `create chat thread` adds `Scope` 1 | 21 (15, 4) | 0 | |
| mixed 10 | 57 | 0 | 79 | extraction: `ThreadSummary` 33, `Scope` 8 | 41 (7, 17) | 0 | |

At 35 a second the loss that ends a job is not a commit that was not harmless: 32 re-pins in a row were harmless and the 33rd lost again. A re-pin costs 54.5 ms (extraction) and 44.2 ms (beliefs) at 35 a second, so 32 of them are about 1.7 s of a lost attempt of 2.3 s (p50). It happened in 6 jobs of about 275 (the first writes).

## 4. Lost attempts as a share of the busy lane, and the cost of writing again

"Busy lane" is the share of the window from the first save to the last non-refresh job done that the queue's lease log shows a job leased (as 0171). Lost-attempt time is the sum of the lengths of the attempts that ended in `HeadMoved` (measured in the patch from the start of the attempt, so unlike 0171's gap measure it includes each job's first attempt).

| row | lost-attempt time of busy lane | 0171 | writing again + checks, share of busy lane (extraction rewrite ms each, check ms each; beliefs rewrite ms each) |
|---|---|---|---|
| 7.5 | 0 s of 78 s | 3.0 and 1.9 s | 2.0 % (12.8, 3.0; 7.7) |
| 15 | 0 s of 119 s | 77 s of 140 s | 7.9 % (15.3, 3.0; 12.5) |
| 25 | 0 s of 128 s | at least 102 s of 168 s | 17.7 % (36.5, 3.6; 31.5) |
| 35 | 22.1 s of 180 s (12 %) | | 50.2 s of 180 s: 27.9 % (extraction 54.5 ms, check 3.5; beliefs 44.2 ms) |
| 0.2 s, 3.75 / 7.5 / 15 | 0 | | 2.3 % (10.9, 2.5; 7.5) / 4.6 % (15.4, 2.9; 11.7) / 6.4 % (44.6, 3.2; 37.4) |
| mixed 7.5 / 10 | 1.8 s of 62.6 s (2.9 %) / 8.2 s of 70.9 s (11.6 %) | | 17.6 % at 10 (80.9, 6.2; 92.3) |

A re-pinned write is a statement count of 3.8 (extraction) and 4.4 (beliefs) at 25 a second against 31 and 12.6 for the first attempt of the same job: most reads of the window are answered from the job's read scope (spec 0155), the rest of the time is the commit itself (lock, inserts, commit, 8 to 10 ms) and, in the busy rows, waiting. I cannot split the rewrite into reads and commit from this accounting, so "reads repeated" is bounded above by the whole rewrite time in the table.

## 5. Held backlog (1,260 saves, 30 pairs, 2,520 jobs), delay 30 s, one run each

| row | claims stored (s) | packs fresh (s) | saves a second by claims | refresh jobs: lane time each (s), model calls each | refresh leased after it was enqueued (s), older jobs passed | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) | failed or dead, head-moved |
|---|---|---|---|---|---|---|---|---|---|---|
| 0171 d30a, d30b | 26.8, 25.7 | 39.1, 39.1 | 47.0, 49.0 | 1: 5.8, 5.6; 462 | 30.4, 30.0 (0 passed) | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |
| **0174 d30a** (latency 0) | **32.0** | 41.3 | 39.4 | 1 | 0 passed | 0 / 1,260 | 0 | 30 / 30 | 11,199 / 11,199 | 0, 0 |
| 0171 l30a, l30b (0.2 s) | 244.0, 263.4 | 259.4, 295.3 | 5.16, 4.78 | 3: 12.7, 13.2, 12.7 and 4: 12.6, 13.5, 13.2, 1.2 | 30.4, 31.0, 30.7 (872, 396, 0 passed) and 30.0 to 30.8 (880, 439, 15, 0) | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |
| **0174 l30a** | **264.1** | 295.0 | 4.77 | 4: 13.5, 13.6, 13.1, 2.8; 369, 381, 359, 60 | 30.0, 31.0, 30.3, 30.9 (896, 451, 43, 0 passed) | 0 / 1,260 | 0 | 30 / 30 | 11,199 / 11,199 | 0, 0 |

Nothing changed in the correctness columns. Claims at latency 0 are 5 s later than in either 0171 run (32.0 against 26.8 and 25.7); I ran it once and did not find why (the backlog is written while no save races, so the re-pin does not act: 0 re-pins in both rows, 0 head moves); the 0.2 s row is inside 0171's two runs. Model calls a save (stub counts, extraction, conflict, summary, memory; the whole level cut at the harness's reset): d30a 0.07, 1.00, 0.37, 1.00; l30a 0.07, 1.00, 0.93, 1.00. Pack freshness in the held row at 0.2 s p50 229.1 s, max 302.0 s, 100 percent over 60 s: the 60 s bound cannot hold there whatever the refresh does (the claims are stored 200 to 270 s after their saves; lag p50 201.6, max 270.0 s).

## 6. Time account of one job at 0.2 s

From `acct-NAME.jsonl` (the 0154 accounting; one line a job, and it loses jobs that overlap an idle poll, so the ingest sample is 70, 26, 4, 8 and 33 jobs at 2, 3.75, 5, 10 and 15 a second; the 7.5 row has 1 ingest line and is not used) and `.repin`. An "ingest job" is the worker's job of one group of sources (extraction, detection, beliefs, marker, trigger). Mean milliseconds a job; the parts do not overlap (an instant is given to the first category, model, sql, commit, queue, limiter, index, vault, write, that covers it; `other` is the server's own CPU, scheduling and pool waits).

| | keeps up (3.75 a second) | keeps up, lane full (5) | edge (10) | does not keep up (15) |
|---|---|---|---|---|
| ingest jobs in the sample, sources a job | 26, 2.1 | 4, 4.3 | 8, 12.3 | 33, 13.4 |
| job wall | 492 | 556 | 1,009 | 981 |
| model (model intervals a job: 3.1 / 5.3 / 13.3 / 14.4) | 401 (82 %) | 401 (72 %) | 584 (58 %) | 603 (62 %) |
| statements, time in them (and number a job) | 49 (181) | 97 (391) | 276 (1,154) | 243 (1,202) |
| index catch-up | 11 | 10 | 35 | 40 |
| queue and limiter waits | 1 | 2 | 5 | 5 |
| other | 27 | 44 | 104 | 85 |
| steps: extraction / detection / belief scoring / mark ingested | 216 / 238 / 5 / 11 | 223 / 288 / 7 / 11 | 245 / 672 / 19 / 12 | 248 / 638 / 19 / 13 |
| re-pins of the row (extraction + beliefs), time writing again and checking (ms each) | 131 + 135 (10.9 + 2.5 and 7.5) | 151 + 159 (12.0 + 2.6 and 9.4) | 121 + 110 (28.2 + 2.8 and 23.4) | 140 + 114 (44.6 + 3.2 and 37.4) |
| waiting from enqueue to lease, p50 / p95 / max (s) | 0.33 / 5.3 / 7.1 | 0.35 / 6.0 / 9.3 | 6.0 / 13.2 / 15.4 | 23.4 / 51.8 / 52.8 |
| Remember job (1 a save): wall | 11 | 10 | 12 | 11 |
| pack refresh job: lane time | 6.0 to 7.1 s, 147 to 171 calls | 7.7 to 10.6 s, 198 to 261 | 7.9 to 12.9 s, 214 to 312 | 8.9 to 15.7 s, 4 refreshes |

The job is its model calls at every rate: extraction is one call of 0.2 s (216 to 248 ms for the step) and detection is one round of conflict-check calls (238 ms for one to two sources) that grows with the sources a job has: 638 to 672 ms at 12 to 13 sources, about three rounds of 0.2 s for some 12 calls (so the calls are not all in flight at once; I did not look for the limit, the stub's peak in flight was 7 in the 2 a second row). Statements are 150 a job at 1.2 sources and about 1,200 at 13 sources (90 a source), 10 to 25 percent of the wall. A re-pin is 2.5 to 3.2 ms for the check and 7.5 to 45 ms for the commit written again. Waiting before the lease is the queue: it is about 0.3 s when the row keeps up and 23 s (p50) when it does not.

## 7. What to do next at 0.2 s, ranked, with the time each would save

All estimates from the table above; none tried.

1. **Issue the conflict-check calls of a group together** (the detection step takes about three rounds of 0.2 s at 12 to 13 sources a job, 638 to 672 ms; one round would be about 240 ms). Saves about 400 ms of a 981 to 1,009 ms job, 40 percent, in every row that has groups of ten sources or more (10 a second and up), so the ceiling at 0.2 s would move up, by an amount I cannot give from this account (the lane is also spent on refreshes and statements). Nothing in the rows from 1 to 7.5 a second: detection there is already one round.
2. **Fewer and cheaper refreshes** (a refresh rebuilds 200 to 360 packs at 0.2 s every 30 s: 8 to 15 s of lane each, 11 to 27 percent of the lane from 5 a second up, 40 s of 264 s in the held row; 0171 asked for three to four refreshes of 13 s ahead of the backlog and got them again: 3 refreshes ahead of 896, 451 and 43 jobs). Rebuilding only the packs whose cited claims changed would bring it to the changed packs (a refresh at 2 a second took 5 s for 106 packs); at 10 a second, if a refresh needed a third of its packs, that would be about 4 s of 12 s a refresh (a guess, the share of packs that change is not measured). It would also let the 60 s bound hold at 5 and 7.5 a second where the refreshes were 18 to 20 s late because the lane was busy (section 8).
3. **Run Remember groups and ingest groups at once.** A Remember job is 11 ms of lane a save; at 8.8 saves a second that is 10 percent of the lane (about 12 s of 120), at 13 about 14 percent. Not more: the group of Remember jobs here makes no model call (0.1 ms of model in its account), so the 0.2 s a call is not in it. The held row's "1.00 memory call a save" is a different load (saves with turns).
4. **A re-pin that does not read again** (`Tx::repin(new_head)` in `ko-graph`, as 0172's note says). Saves at most the rewrite time: 2 to 6 percent of the busy lane at 0.2 s (2.8 s of 120 at 3.75 a second, 11 s at 15), but 18 percent at 25 a second at latency 0 (22.5 s of 127). The reads are mostly answered from the job's read scope already (3.8 statements a rewrite against 31 for a first write at 25 a second), so the saving is smaller than the table: I estimate about half.
5. (Not asked, found) **Raise `MAX_REPINS` or let a job that keeps winning the re-pin race take the new head's plan without discarding the reply**: at 35 a second at latency 0 it is the only cause of reruns (10, 22.1 s lost); not relevant at 0.2 s (at most 3 re-pins).

## 8. Why a due refresh was not promoted at 25 a second in 0171 (step 7, a little)

Not solved. In this run, at latency 0 the refreshes are leased on the 30 s beat up to 25 a second (lane 99.6 percent busy at 25), and in every latency 0 row up to 25 a second no refresh passed an older job, because none had to; at 35 a second 3 of 5 refreshes were leased ahead of older jobs (3,593 passed, up to 1,738 for one), and at 0.2 s and 15 a second 1 of 4 (365 passed); so the promotion acts when the queue is long, and the 25 a second miss of 0171 does not reproduce. At 0.2 s with the lane 99 to 100 percent busy the refresh is late in the rows at 5 and 7.5 a second: lease minus enqueue was 48.2 s for the third refresh at 5 a second (enqueued 76.9 s after the first save, leased at 125.1 s; between 95 and 125 s the log shows 133 ingest leases and no gap) and 49.9 s and 62.4 s at 7.5, against 19 to 38 s in the rows where the bound held (the delay is 30 s; I did not find why lease minus enqueue is below 30 s in some rows, it is not the enqueue time alone that sets when a refresh is due). The server is built with the pass clock (`Worker::with_pass_clock(monotonic_clock())` at all three construction sites in `ko-api`), so 0171's candidate explanation (`now` fixed for a pass that never ends) does not apply. I did not read the lease code any further.

## What was not measured

- Detection re-pins (no live row writes a detection commit; only the held rows have contradictions, and the worker is held while the writers run).
- A second worker process or another tenant on the lane, so a Remember commit or another job's claim moving the head under an ingest attempt was not seen (not possible on one lane).
- Where in a rewrite the milliseconds go (reads against commit); statements counted by the driver's events only.
- Statement logging (not used in any row, no database setting changed): the shared Postgres log (`/var/tmp/ko-pg/log`) is 184,332 bytes at the end of my work; I did not record its size at the start (it was 182,815 bytes at 03:09, in the middle of the rows), so it grew by 1,517 bytes between those two reads and by an unknown amount before.
- The limit between 25 and 35 a second at latency 0, and between 7.5 and 10 at 0.2 s (one run of each failing row); 32 writers; mixed rows at 0.2 s; the mixed 12.5 row; the 90 s tail wait of 0171 (50 s here: packs behind at the end were not counted, only freshness).
- Packs-behind accounting (`behind174.py` ran for each row and its JSON is kept, I did not read it for this report).
- Why the acknowledged rate is under the target from 12.5 up (as 0171).
- Why a due refresh waits (section 8), and why the held row at latency 0 is slower than 0171's.
- The 7.5 row's ingest account at 0.2 s (1 job in the sample).

## What went wrong

- The first build failed on quotes in my accounting patch (format strings in `spike_acct.rs`); fixed and rebuilt once. A first version of `repin174.py` read `check_us` from belief lines that have none; fixed before any table was made.
- The `acct` file loses jobs that overlap an idle poll (0154's pitfall): the busy lane of the report is from the lease log, not from it; the ingest sample of the time account is small at 5 and 10 a second (4 and 8 jobs).
- Analysis scripts ran beside rows a few times (a second or two of one core, a few times) while rows were running; I did not see an effect and I did not repeat rows for it.
- The size of the first kept results directory was over 5 MB (raw accounting of the latency 0 rows); I kept the small files and a gzip of the accounting of the 0.2 s rows only.
- The 7.5 a second row at 0.2 s gave claims stored 1.1 s and 13.4 s after the writers stop in two runs, so the "keeps up" edge at 0.2 s is a band between 7.5 and 10 rather than a line; I ran each of those twice and 15 once.

## Deviations from the spec

- Step 1: 20 a second was run once; "the highest rate that keeps up" is the highest I could drive (25) and it has a second run; "the first that does not" is 35, added because every spec rate kept up; one run of 35.
- Step 2: 10 and 15 a second added because 7.5 kept up; second runs of 7.5 and of 10 (the highest that keeps up is 10).
- Step 4: mixed at 7.5 and 10 a second as asked (0171 had 7.5 and 12.5).
- Step 5: one run each, as asked. Step 7: only what is in section 8.
- The tail wait is 50 s (0171: 90 s).

## Files kept

`spikes/0174-load/`: `port.py` (0171's accounting patch ported to `09d37e7` plus the re-pin lines: re-pin ok or stopped with the reason and the commit that was not harmless, every write attempt with its time and statements, the worker's reruns with the length of the lost attempt), `proto.patch` (the applied patch as a diff), `spike_acct.rs`, `restore.sh`, `dbsnap.sh`, `prewarm.sql`, `jobtrig.sql`, `run_seed.sh`, `run_row.sh`, `run_live.sh`, `run_all.sh`, `batch.sh` (rows `name:rate:latency[:mixed]`), `summ_row.sh`, `thread_cpu.py`. `scripts/load/`: `loadgen.py` (`KO_LOAD_LATENCY_LIVE`), `plans174.py`, `repin174.py`, `table174c.py`, `acct174.py`, the renamed 0171 scripts, `summ174.sh`, README section. Results `scripts/load/results/0174/`: per row the level record, queue every 5 s, stub samples, refresh lines, analysis JSON (`live174.py`, `repin174.py`, `refresh174.py`, `race174.py`), the re-pin lines (gzip), the accounting of the 0.2 s rows (gzip); `tables-0174.md`.
