# Spike 0177: mixed load, model concurrency and the pack bound after specs 0175 and 0176

Measured 2026-12-09 by worker `sonnet-0177` on the same 4 vCPU, 16 GB shared machine as 0171 and 0174, through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `528dbcc` (0175 and 0176 landed) with a local accounting patch (`spikes/0177-load/port.py`, `spike_acct.rs`; `CARGO_INCREMENTAL=0`; product code restored afterwards). A fresh 10,000-record tenant (26,679 commits) was seeded and restored from a snapshot before every row. Server defaults (limiter `KO_MODEL_MAX_CONCURRENCY` 8, pack refresh delay 30 s, job poll 5 s for the live rows and 1 s for the held rows, one lane). Row definitions as 0171 and 0174 (8 writers, open-loop paced, 120 s plus 2 s warm-up, harness readable-probe on). Differences: the 0174 harness is copied to `scripts/load/*177*` and `spikes/0177-load/`; I added a `save_and_ask` workload, the `mixed` rows at 120 s, a lease log that also keeps a job's `not_before`, a clock-lag line on every lease, the limiter and refresh scripts, and a `second_at` level that starts a second server process mid-row.

"Keeps up" is 0171's and 0174's reading: the queue is small at the end of the load, the claims are stored seconds after the writers stop, the worst save-to-claims lag is a few tens of seconds at most and does not grow through the row.

**Comparison with 0174 needs a caution first: this session was slower than 0174's for the same work.** The held backlog (section 4) took 2.1 to 2.8 times the time a save (claims stored 61.6, 66.8 and 64.8 s against 0174's 32.0 s), and the control row `mx75c` (0174's mixed row at 7.5 a second again) had a queue of 388 at the end where 0174's had 0. Server and Postgres CPU were both about twice as many seconds for the same number of commits a save. I could not tell the session from the code (I did not build 0174's binary), so every comparison with 0174 below is "slower here", not "0176 made it slower".

## The answer in plain words

**1. Mixed load (8 chat writers and 8 ask clients) keeps up at latency 0 up to nowhere I measured, and at 0.2 s up to about 1.7 saves a second acknowledged.** Latency 0: at 7.5, 10 and 15 a second target (6.61, 8.65, 12.98 acknowledged) the queue at the end of the load is 602, 1,601 and 2,965 jobs, claims are stored 11.5, 39.7 and 75.4 s after the writers stop, the worst lag is 53.7, 97.2 and 131.0 s and the lane is 99.6 to 99.8 percent busy. Even 0174's own row (7.5 a second, 60 s, `mx75c`) is not kept up here: queue 388, claims 9.4 s after, worst lag 33.6 s (0174: 0, 3.0 s, 15.3 s). I did not run anything below 7.5 at latency 0. Latency 0.2 s: the 2 a second row (1.73 acknowledged) keeps up (queue 2 at the end, claims stored 0.0 s after, worst lag 14.3 s); the 3.75, 5 and 7.5 rows are one row three times, because eight chat writers cannot push more than about 2.8 saves a second at 0.2 s (a chat turn waits for its model call), and that 2.8 a second is not kept up: queue 196, 179 and 264, claims stored 14.6 to 22.9 s after, lane 99.6 to 99.8 percent busy at 409 to 423 ms a save. The two worker reruns of 0174's mixed rows (`ThreadSummary` 20 to 33, `Scope` 1 to 8) are gone: 0 reruns at 7.5, and what is left is `MAX_REPINS` (1 rerun at 10, 7 at 15).

**2. The limiter (`KO_MODEL_MAX_CONCURRENCY` 8, 16, 32) buys shorter detection and an earlier end of the backlog, and costs more calls in flight at the model provider; it does not make the lane keep up at 10 or 15 a second.** At 0.2 s, save-only, with 2 ask clients: detection takes 1.74, 1.35 and 1.03 rounds a job at 7.5 a second (limiter 8, 16, 32; 2.38, 1.59, 1.04 at 10; 2.41, 1.71, 1.04 at 15), the job wall 1,203, 1,041 and 760 ms at 7.5 (1,270, 967, 922 at 10; 1,167, 1,017, 880 at 15), and the time the job waits for the limiter 244, 120 and 0 ms at 7.5. The claims are stored 10.5, 8.4 and 6.3 s after the writers stop at 7.5 (52.1, 22.9, 26.1 at 10; 96.9, 82.4, 63.7 at 15). The lane per save at 7.5 is 165, 164 and 159 ms (ingest 127, 116, 110 and refresh 38.5, 48, 49): the saving is about 17 ms of ingest a save, about 6 ms net. Ask latency does not get worse with more fan-out (p50 0.72, 0.68, 0.66 s at 7.5). The cost I measured is the calls in flight at the stub: peak 8, 16 and 22 (the stub has no rate limit). **What happens at a real provider's rate limit, where the limiter halves and recovers, I did not measure.** I do not recommend a default.

**3. ADR 0018's 60 s bound does not hold at 0.2 s with the build as it is (1 run in 4 at 5 and 7.5 a second), the cause is found, and the one fix I tried makes it hold at 7.5.** Pack freshness max, share over 60 s: r5a 63.0 s, 6.3 percent; r5b 50.9 s, 0 percent; r75a 78.0 s, 21.3 percent; r75b 62.6 s, 4.3 percent. The late refresh of 0174 (leased 45 to 62 s after it was enqueued) is found: the request-time worker drains (`settle` and `spawn_worker` in `ko-api` `routes.rs`, and the reindex in `config.rs`) are built without the pass clock, so a drain pass judges every lease at the `now` it started with; a due `PackRefresh` is promoted only when the lease's time is past its `not_before`, so it waits until a pass starts again (clock lag lines: up to 86 s on ingest leases, 0.0 s on the refresh lease). With `.with_pass_clock(monotonic_clock())` at those three sites (a local test build, `r75fix`) the refreshes are leased 0.5, 0.8, 0.5 and 4.1 s after they are due, pack freshness max is 58.0 s and 0 percent is over 60 s at 7.5 a second (r75a and r75b above: 78.0 and 62.6 s). One run, one rate; I did not run the fix at 5, 10 or 15 a second. A refresh is 10 to 19 s of lane at 0.2 s, so after the 30 s delay the bound has 11 to 20 s of room for the lane to get to it; above 7.5 a second the lane is also full of ingest groups and the bound is not decided by the clock alone.

## Steps asked for

## 1. Mixed rows: 8 chat writers and 8 ask clients, 120 s

Each row starts from the restored 10,000-record tenant (26,679 commits), stub model, server defaults (limiter 8, pack refresh delay 30 s, job poll 5 s, one lane). The chat writers are paced open-loop at the target saves a second in all (each save is a chat turn, a saved capture and a Remember job); the 8 ask clients ask as fast as they are answered. 120 s of load, 2 s warm-up, then 40 s of tail. "Acked" is saves a second acknowledged. "Queue at end" counts jobs queued when the writers stop (peak in brackets). "Claims stored after" is the time after the writers stop that the last claim was stored. Lag is the time the Ingest job holding a save's claims was done minus the time the save was acknowledged. "Lost-attempt time" is the sum of the attempts that ended in a worker rerun, and its share is of the busy lane (window from the first save to the last non-refresh job done times the lease-log busy share).

| row (target) | acked / s | queue at end (peak) | claims stored after load (s) | lag p50 / p95 / max (s) | re-pins ok extract / beliefs | reruns (jobs, worst) | lost-attempt s (share of busy lane) | lane busy | ask p50 / p95 (s) | packs fresh max (s), over 60 s |
|---|---|---|---|---|---|---|---|---|---|---|
| mx75 (7.5) | 6.61 | 602 (665) | 11.5 | 26.2 / 51.9 / 53.7 | 117 / 105 | 0 (0, 0) | 0.0 (0.0 %) | 99.6 % | 0.65 / 1.01 | 90.7, 29.8 % |
| mx10 (10) | 8.65 | 1601 (1565) | 39.7 | 62.0 / 93.1 / 97.2 | 198 / 111 | 1 (1, 1) | 4.0 (2.5 %) | 99.8 % | 0.83 / 1.38 | 133.7, 70.6 % |
| mx15 (15) | 12.98 | 2965 (2862) | 75.4 | 104.4 / 129.5 / 131.0 | 289 / 128 | 7 (2, 6) | 47.0 (23.9 %) | 99.7 % | 1.12 / 2.88 | 199.9, 84.9 % |
| my2 (2) | 1.73 | 2 (39) | 0.0 | 1.9 / 12.5 / 14.3 | 56 / 50 | 0 (0, 0) | 0.0 (0.0 %) | 97.1 % | 0.78 / 0.95 | 44.6, 0.0 % |
| my375 (3.75) | 2.76 | 196 (196) | 16.7 | 17.4 / 36.1 / 39.4 | 44 / 46 | 0 (0, 0) | 0.0 (0.0 %) | 99.8 % | 0.84 / 1.02 | 69.1, 21.1 % |
| my5 (5) | 2.75 | 179 (180) | 14.6 | 19.8 / 42.4 / 46.0 | 49 / 40 | 0 (0, 0) | 0.0 (0.0 %) | 99.6 % | 0.92 / 1.12 | 82.3, 42.1 % |
| my75 (7.5) | 2.88 | 264 (264) | 22.9 | 13.7 / 42.4 / 50.0 | 34 / 32 | 0 (0, 0) | 0.0 (0.0 %) | 99.7 % | 0.99 / 1.15 | 93.5, 57.4 % |
| mx75c (7.5-60s) | 6.60 | 388 (388) | 9.4 | 19.0 / 31.4 / 33.6 | 64 / 67 | 0 (0, 0) | 0.0 (0.0 %) | 99.5 % | 0.74 / 1.12 | 59.3, 0.0 % |

**Against 0174's mixed rows (latency 0, 60 s rows there, 120 s here):**

| | 0174 at 7.5 | 0177 at 7.5 | 0174 at 10 | 0177 at 10 | 0177 at 15 |
|---|---|---|---|---|---|
| acked a second | 6.70 | 6.61 | 8.77 | 8.65 | 12.98 |
| queue at the end | 0 | 602 | 519 | 1,601 | 2,965 |
| claims stored after the load (s) | 3.0 | 11.5 | 9.3 | 39.7 | 75.4 |
| worst lag (s) | 15.3 | 53.7 | 40.2 | 97.2 | 131.0 |
| worker reruns (jobs) | 21 (15) | **0** | 41 (7) | **1** (1) | **7** (2) |
| cause of the reruns | `ThreadSummary` 20, `Scope` 1 | | `ThreadSummary` 33, `Scope` 8 | `MAX_REPINS` 1 | `MAX_REPINS` 7 |
| lost-attempt time (share of busy lane) | 1.8 s (2.9 %) | 0 | 8.2 s (11.6 %) | 4.0 s (2.5 %) | 47.0 s (23.9 %) |

0171 for reference: 182 reruns at 7.5 (57 jobs), 105 at 12.5 (7 jobs, one 62 times).

**Reruns by cause.** The two causes of 0174 are gone: not one rerun in any row is a `summarise chat thread` commit (123 to 612 of them in the rows, adding a `ThreadSummary`) or a `create chat thread` commit (21 to 84, adding a `Scope`); 0176's rule lets both through. What is left is one cause, at latency 0 and from 10 a second up: **`MAX_REPINS`**, a job whose commit lost the head race 32 times in a row, every time to a harmless commit (chat turns, summaries, topic stats), and the 33rd time again: 1 extraction rerun at 10 a second, 6 extraction and 1 belief reruns at 15 (the most re-pins one commit needed: 32 and 32 at 15, 14 and 8 at 7.5). At 0.2 s there were no reruns in any mixed row (at most 7 re-pins one commit needed). These reruns cost 4.0 s (2.5 percent of the busy lane) at 10 and 47.0 s (23.9 percent) at 15 a second: a lost attempt there is 6.7 s on average (32 rewrites of 117 ms and the commit that finally lost). **The other two causes the spec asks about did not occur and could not**: the harness's asks are answerable (no `queue unanswered question` or `count repeated unanswered question` commit in any row's commit log) and every person already had a private scope from the seed (no `chat turn` commit created one), so what those two cost is not measured.

**What the re-pin costs in the mixed rows** (this is where the lane went instead of the reruns): writing the window again takes 90 to 117 ms (extraction) and 94 to 114 ms (beliefs) each in the mixed rows at latency 0, against 13 to 36 ms in 0174's save-only rows at the same rates; with the checks, **16.3, 21.5 and 27.1 percent of the busy lane at 7.5, 10 and 15 a second** (117 + 105, 198 + 111 and 289 + 128 rewrites). At 0.2 s it is 2.5 to 3.2 percent (34 to 56 rewrites of 23 to 77 ms).

**What the lane does a save** (lease log: union of the lease-to-done intervals of each job kind from the first save to the last non-refresh job, over the saves acknowledged):

| row | Ingest ms a save (share of window) | Remember | pack refresh | sum, saves a second at that cost |
|---|---|---|---|---|
| mx75 | 123 (74 %) | 5 (3 %) | 40 (24 %) | 168 ms, 6.0 |
| mx10 | 110 (71 %) | 13 (8 %) | 39 (26 %) | 162 ms, 6.2 |
| mx15 | 97 (77 %) | 4 (3 %) | 23 (19 %) | 124 ms, 8.1 (groups grow with the queue) |
| my2 | 292 (52 %) | 109 (19 %) | 152 (27 %) | 553 ms, 1.8 |
| my375 | 182 (44 %) | 94 (23 %) | 147 (36 %) | 423 ms, 2.4 |
| my75 | 177 (43 %) | 101 (25 %) | 131 (32 %) | 409 ms, 2.4 |

**Why the latency 0 rows do not keep up although 0174's did: this session is slower, and I cannot say how much of that is the code.** The control row `mx75c` is 0174's mixed row at 7.5 again (60 s): 6.60 acknowledged a second, queue **388** at the end (0174: 0), claims stored 9.4 s after the writers stop (0174: 3.0), worst lag 33.6 s (0174: 15.3), the lane 99.5 percent busy at 175 ms a save (Ingest 142, Remember 6, refresh 26). So the same row, at the same length, is not kept up here and was in 0174; the 120 s row only makes it longer (queue 296 at 58 s in `mx75`, 388 at 60 s in `mx75c`: the same trace). The held backlog (section 4) shows the same slowness with no race at all: 2.1 times the time a save. The mixed lane costs 162 to 175 ms a save here; I have no lane account of 0174's mixed rows to set beside it (its save-only rows cost about 84 ms a save at 7.4 a second, 62 percent busy). I did not build 0174's binary and run it today, so I cannot say how much of the difference is the session and how much the code since `09d37e7` (0175 and 0176 changed the commit path and detection).

At 0.2 s the eight chat writers cannot push the targets: 3.75, 5 and 7.5 are acknowledged at 2.76, 2.75 and 2.88 a second (a chat turn takes 0.30 to 0.44 s and a writer's whole cycle about 2.8 s), so those three rows are one row measured three times at about 2.8 a second, with the lane 99.6 to 99.8 percent busy and a queue that grows (196, 179 and 264 jobs at the end, the first claims stored 14.6 to 22.9 s after the writers stop, lag p50 14 to 20 s).


## 2. The model limiter: nine save-only rows at 0.2 s

Save-only writers (8, open-loop paced) plus 2 light ask clients (they ask as fast as they are answered), stub at 0.2 s, 120 s, `KO_MODEL_MAX_CONCURRENCY` 8, 16 and 32 at 7.5, 10 and 15 saves a second. "Rounds per detection run" is the number of passes the detection step took in a job (calls in brackets: model calls a run, most in one run); "job wall" is the wall time of a job that ran detection; "limiter wait" is the time a job spent waiting for a limiter slot; "stub peak" is the most model calls in flight at the stub. Ask latency is from the 2 light clients.

| row | acked saves / s | rounds per detection run (calls) | job wall (ms), sources a job | limiter wait a job (ms) | detection step (ms) | stub peak in flight | claims stored after (s), queue at end (peak) | lag p50 / p95 / max (s) | lane busy | ask p50 / p95 / p99 (s), n | refresh job lane time (s) each | packs fresh max (s) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| q8_75 (8:7.5) | 6.58 | 1.74 (9.0, max 20) | 1203.0, 13.7 | 244.5 | 760.1 | 8 | 10.5, 101 (162) | 15.5 / 26.2 / 28.9 | 99.9 % | 0.72 / 0.97 / 1.03, 325 | [19.3, 11.6, 14.6] | 75.5 |
| q16_75 (16:7.5) | 6.59 | 1.35 (9.3, max 20) | 1041.4, 14.0 | 119.8 | 620.0 | 16 | 8.4, 114 (122) | 12.7 / 20.3 / 23.0 | 99.9 % | 0.68 / 0.82 / 0.88, 349 | [15.6, 10.2, 13.0, 9.7] | 56.8 |
| q32_75 (32:7.5) | 6.59 | 1.03 (8.5, max 20) | 760.2, 8.5 | 0.0 | 399.6 | 22 | 6.3, 76 (95) | 7.4 / 15.1 / 17.1 | 99.9 % | 0.66 / 0.79 / 0.83, 357 | [14.1, 11.5, 13.6, 7.9] | 49.8 |
| q8_10 (8:10) | 9.06 | 2.38 (13.6, max 20) | 1270.3, 14.0 | 246.8 | 848.7 | 8 | 52.1, 392 (392) | 30.6 / 53.2 / 54.7 | 99.9 % | 0.71 / 0.86 / 0.94, 334 | [15.9, 10.8, 12.8, 14.9, 9.0] | 92.5 |
| q16_10 (16:10) | 8.78 | 1.59 (12.8, max 20) | 967.2, 12.9 | 116.4 | 551.5 | 16 | 22.9, 299 (299) | 19.0 / 36.5 / 38.3 | 99.9 % | 0.75 / 0.91 / 0.97, 320 | [14.7, 15.3, 18.8] | 101.0 |
| q32_10 (32:10) | 9.00 | 1.04 (11.7, max 20) | 922.3, 11.7 | 0.0 | 503.3 | 22 | 26.1, 312 (350) | 22.9 / 38.0 / 42.1 | 99.9 % | 0.68 / 0.89 / 0.95, 345 | [14.8, 12.8, 10.9, 15.9] | 85.7 |
| q8_15 (8:15) | 13.07 | 2.41 (13.9, max 20) | 1167.4, 14.0 | 246.1 | 722.6 | 8 | 96.9, 1120 (1124) | 95.8 / 98.1 / 98.9 | 99.9 % | 0.82 / 1.02 / 1.23, 287 | [18.0, 4.7, 15.3, 25.3] | 208.7 |
| q16_15 (16:15) | 13.10 | 1.71 (13.9, max 20) | 1017.3, 14.1 | 124.5 | 582.5 | 16 | 82.4, 1125 (1103) | 86.3 / 90.1 / 90.9 | 99.9 % | 0.81 / 1.00 / 1.15, 294 | [17.3, 16.4, 24.0] | 193.2 |
| q32_15 (32:15) | 13.07 | 1.04 (13.8, max 20) | 880.2, 13.3 | 0.0 | 443.7 | 22 | 63.7, 973 (973) | 66.5 / 76.9 / 77.8 | 99.9 % | 0.78 / 0.98 / 1.06, 303 | [16.8, 8.4, 15.8, 23.8] | 160.8 |

In plain words: at 7.5 a second the three limiter settings differ by 1.74, 1.35 and 1.03 rounds a job and 1,203, 1,041 and 760 ms of job wall, and the claims are stored 10.5, 8.4 and 6.3 s after the writers stop. The fan-out does the work that the 0176 cap on checks allows (at most 32 checks together): with limiter 32 detection is one round (1.03 to 1.04) in all three rates, with limiter 8 it is 1.7 to 2.4 rounds and the job waits 244 to 247 ms for the limiter. At 10 and 15 a second the limiter changes the end of the backlog less cleanly (claims 52.1, 22.9, 26.1 s after at 10; 96.9, 82.4, 63.7 at 15) and the queue at the end is large with any setting (392 to 1,125 jobs): the lane is full and the limiter shortens a job by 0.2 to 0.4 s of 1.0 to 1.3 s, which is not enough. Ask latency p50 / p95 does not rise with more fan-out (0.72 / 0.97, 0.68 / 0.82, 0.66 / 0.79 s at 7.5; 0.82 / 1.02, 0.81 / 1.00, 0.78 / 0.98 at 15).

What a higher setting costs, as measured: more model calls at once at the provider (stub peak 8, 16 and 22 of a possible 32; with 0.2 s calls and 8 jobs at a time the lane never has more than about 22 calls to make together), and nothing else I could see: no worse ask latency. The stub has no rate limit, so **the part of the limiter that matters at a real provider, halving on a rate-limit answer and the recovery after it, was not exercised.** I do not recommend a default.

Rows `q8_10` and `q8_15` were run twice. The first runs (`q8_10build`, `q8_15build`) overlapped a niced one-job build in the same machine (06:49 to 06:58) and were repeated; the table above is the second runs. For the record the first runs: 8.80 and 12.95 acknowledged, claims stored 47.1 and 171.5 s after, queue 492 and 1,249 at the end.

| row | acked saves / s | rounds per detection run (calls) | job wall (ms), sources a job | limiter wait a job (ms) | detection step (ms) | stub peak in flight | claims stored after (s), queue at end (peak) | lag p50 / p95 / max (s) | lane busy | ask p50 / p95 / p99 (s), n | refresh job lane time (s) each | packs fresh max (s) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| q8_10build (8:10) | 8.80 | 2.36 (13.4, max 20) | 1212.0, 13.3 | 228.9 | 773.7 | 8 | 47.1, 492 (516) | 48.8 / 60.8 / 62.5 | 99.9 % | 0.81 / 1.03 / 1.07, 289 | [14.9, 12.7, 12.4, 18.7] | 129.4 |
| q8_15build (8:15) | 12.95 | 2.41 (13.9, max 20) | 1412.2, 14.3 | 248.6 | 958.0 | 8 | 171.5, 1249 (1223) | 126.1 / 171.0 / 172.4 | 99.9 % | 0.93 / 1.15 / 1.22, 257 | [18.6, 13.3, 9.2, 9.6, 18.4, 14.7, 13.6, 12.2] | 212.1 |

## 3. The pack bound at 0.2 s (limiter 8, save-only): two runs each at 5 and 7.5 a second

Refresh time lines: seconds from the first save. "Enqueued" is when the `PackRefresh` job was put on the queue (the lease log's insert), "due" its `not_before` and the difference to the enqueue time, "leased" when the lane took it, "done" when it finished. "Lane busy between due and lease, job running at due" is the share of the time between the two that the lane was running a job, and the kind and remaining time of the job that was running at the moment the refresh became due. `older_passed` (jobs leased between due and lease that were enqueued before the refresh) was 0 in every row.

| row (target) | acked / s | queue at end (peak) | claims stored after load (s) | lag p50 / p95 / max (s) | re-pins ok extract / beliefs | reruns | lane busy | pack freshness p50 / p95 / max (s), over 60 s | refresh lane time each (s) |
|---|---|---|---|---|---|---|---|---|---|
| r5a (5) | 4.41 | 2 (54) | 0.0 | 1.3 / 10.7 / 14.4 | 117 / 130 | 0 | 99.7 % | 37.1 / 63.0 / 63.0, 6.3 % | [11.3, 10.0, 11.8] |
| r5b (5) | 4.36 | 4 (45) | 7.3 | 1.4 / 11.3 / 13.8 | 106 / 120 | 0 | 99.7 % | 27.2 / 50.6 / 50.9, 0.0 % | [10.0, 10.0, 1.4, 10.7, 6.2, 1.2, 1.5] |
| r75a (7.5) | 6.57 | 94 (116) | 11.5 | 5.8 / 19.0 / 21.7 | 117 / 105 | 0 | 99.9 % | 41.0 / 76.8 / 78.0, 21.3 % | [15.2, 18.2, 1.7, 9.3] |
| r75b (7.5) | 6.62 | 97 (96) | 15.6 | 10.3 / 20.0 / 23.0 | 93 / 113 | 0 | 99.9 % | 42.9 / 59.7 / 62.6, 4.3 % | [15.1, 14.6, 9.1, 7.2] |
| r75fix (7.5-fixed) | 6.67 | 42 (92) | 14.6 | 8.2 / 15.9 / 18.9 | 97 / 91 | 0 | 99.9 % | 42.0 / 56.6 / 58.0, 0.0 % | [13.2, 13.9, 14.0, 4.0] |

| row | refresh | enqueued (s) | due (s), due minus enqueued | leased (s) | done (s) | leased after due (s) | leased after enqueue (s) | lane time (s) | lane busy between due and lease, job running at due | clock lag at that lease (max in the row, s) |
|---|---|---|---|---|---|---|---|---|---|---|
| r5a | 1 | -0.0 | 30.0, 30.0 | 38.8 | 50.1 | 8.8 | 38.8 | 11.3 | 1.00, Ingest 0.7 s | 28.3 |
| r5a | 2 | 50.2 | 68.8, 18.6 | 74.3 | 84.3 | 5.5 | 24.2 | 10.0 | 0.99, Ingest 0.8 s | 28.3 |
| r5a | 3 | 84.4 | 104.3, 19.9 | 126.9 | 138.7 | 22.6 | 42.6 | 11.8 | 0.81, Ingest 0.7 s | 28.3 |
| r5b | 1 | -0.0 | 30.0, 30.0 | 31.5 | 41.5 | 1.5 | 31.5 | 10.0 | 0.99, Ingest 0.6 s | 31.7 |
| r5b | 2 | 41.5 | 61.5, 20.0 | 63.1 | 73.2 | 1.7 | 21.6 | 10.0 | 1.00, Ingest 0.7 s | 31.7 |
| r5b | 3 | 63.2 | 61.5, -1.7 | 73.2 | 74.6 | 11.7 | 10.0 | 1.4 | 0.19, Ingest 0.7 s | 31.7 |
| r5b | 4 | 74.7 | 93.1, 18.4 | 104.3 | 115.0 | 11.2 | 29.6 | 10.7 | 1.00, Ingest 0.7 s | 31.7 |
| r5b | 5 | 115.0 | 120.8, 5.8 | 121.2 | 127.4 | 0.4 | 6.2 | 6.2 | 0.99, Ingest 0.6 s | 31.7 |
| r5b | 6 | 121.2 | 120.8, -0.4 | 127.4 | 128.6 | 6.6 | 6.2 | 1.2 | 0.22, Ingest 0.6 s | 31.7 |
| r5b | 7 | 128.6 | 151.2, 22.6 | 153.3 | 154.8 | 2.1 | 24.7 | 1.5 | 0.00, none | 31.7 |
| r75a | 1 | 0.0 | 30.0, 30.0 | 37.0 | 52.2 | 7.0 | 37.0 | 15.2 | 1.00, Ingest 0.7 s | 61.7 |
| r75a | 2 | 37.0 | 46.0, 9.0 | 98.7 | 116.9 | 52.8 | 61.7 | 18.2 | 0.88, none | 61.7 |
| r75a | 3 | 98.7 | 67.0, -31.7 | 116.9 | 118.6 | 49.9 | 18.1 | 1.7 | 0.65, Ingest 1.8 s | 61.7 |
| r75a | 4 | 118.7 | 128.7, 10.0 | 134.1 | 143.3 | 5.3 | 15.4 | 9.3 | 0.86, Ingest 1.4 s | 61.7 |
| r75b | 1 | -0.0 | 30.0, 30.0 | 38.9 | 54.0 | 8.9 | 38.9 | 15.1 | 0.99, Ingest 0.8 s | 20.9 |
| r75b | 2 | 54.1 | 68.9, 14.8 | 88.3 | 102.9 | 19.4 | 34.2 | 14.6 | 1.00, Ingest 3.6 s | 20.9 |
| r75b | 3 | 103.0 | 118.3, 15.3 | 119.7 | 128.8 | 1.4 | 16.8 | 9.1 | 1.00, Ingest 1.6 s | 20.9 |
| r75b | 4 | 128.8 | 149.7, 20.9 | 153.8 | 160.9 | 4.0 | 24.9 | 7.2 | 0.00, none | 20.9 |
| r75fix | 1 | -0.0 | 30.0, 30.0 | 30.4 | 43.6 | 0.5 | 30.4 | 13.2 | 1.00, Ingest 0.8 s | 0.0 |
| r75fix | 2 | 43.7 | 73.6, 29.9 | 74.4 | 88.3 | 0.8 | 30.8 | 13.9 | 1.00, Ingest 1.3 s | 0.0 |
| r75fix | 3 | 88.3 | 118.3, 30.0 | 118.8 | 132.8 | 0.5 | 30.5 | 14.0 | 1.00, Ingest 0.6 s | 0.0 |
| r75fix | 4 | 132.8 | 162.8, 30.0 | 166.9 | 170.9 | 4.1 | 34.1 | 4.0 | 0.00, none | 0.0 |

**What the lane did between due and lease (rows r5a, r5b, r75a, r75b).** It ran ingest groups of 0.6 to 3.6 s one after another, 80 to 100 percent of the time, and nothing else. The refresh was not passed over by older jobs (0 passed), it was not leased because it was not yet judged due. r75a's second refresh: enqueued at 37.0 s, due at 46.0 s (9 s after the enqueue, not 30), leased at 98.7 s: 61.7 s after the enqueue and 52.8 s after it was due, with the lane 88 percent busy between. r5a's third: enqueued 84.4, due 104.3, leased 126.9 (22.6 s after due).

**Why 0174's refresh was leased 45 to 62 s after it was enqueued: found.**

1. `Job::PackRefresh.due` is `now + delay` (`schedule_pack_refresh`), where `now` is the `now` the job's pass was started with. The lease SQL (`control-pg` `queue.rs`) promotes a due `pack_refresh` ahead of older jobs, judging "due" as `not_before <= COALESCE($4, now())`, with `$4` the pass's own clock when it has one (spec 0170: `with_pass_clock(monotonic_clock())`).
2. The background drain has the pass clock. The request-time drains do not (`settle` and `spawn_worker` in `routes.rs`, the reindex in `config.rs`), and `worker_inline: true` in `ko-api` `main.rs` makes those the drains that run the jobs under load. 0174 said all three construction sites in `ko-api` have the pass clock; those three do not.
3. A pass without the clock keeps its starting `now` for every lease and every `due` it computes. The clock lag line (wall clock minus the lease's `now`) shows it: in q16_75 `now` stayed at about 36.3 s while the wall clock went from 54 to 65.6 s (lag 17.7 to 29.3 s), and the lag went to 0 at the refresh lease at 67.4 s, the first lease of a new pass. Ingest leases show lag up to 28 to 86 s across the rows; pack_refresh leases show 0.0 s in most rows.
4. So a refresh enqueued inside such a pass gets a `due` that is early in the wall clock (9 to 20 s after the enqueue in r75a and in the limiter rows I looked at, q16_75, q16_10, q32_15 and others) and is not promoted while the pass runs, because the lease judges it at the stale `now`; it waits for the pass to end and a new pass to start. At 0.2 s with a full lane a pass lasts tens of seconds.

**Check: the fix.** Local test build `ko-server-fix` with `.with_pass_clock(ko_worker::monotonic_clock())` added at the three request-drain sites (`spikes/0177-load/fix.py`, built and run, then removed from `crates/`). Row `r75fix`, 7.5 a second at 0.2 s, limiter 8: refreshes enqueued 0.0, 43.7, 88.3 and 132.8 s, due 30.0, 73.6, 118.3 and 162.8 s (30.0 s after the enqueue every time), leased 30.4, 74.4, 118.8 and 166.9 s (0.5, 0.8, 0.5 and 4.1 s after due; the last found the lane idle and waited for the 5 s poll), clock lag 0.0 s at the lease. Pack freshness p50 / p95 / max 42.0 / 56.6 / 58.0 s, 0.0 percent over 60 s (r75a 78.0 and 21.3 percent, r75b 62.6 and 4.3 percent). One run at one rate. What is *not* shown: the same at 5, 10 and 15 a second, and at 0.2 s with the queue growing (at 10 and 15 a second the lane is full of ingest groups and the bound can fail with a perfect clock: a refresh is 10 to 19 s of lane after its 30 s delay).

**Does ADR 0018's bound hold at 0.2 s, and what would fix it?** As built: no (1 run in 4 at 5 and 7.5 a second, freshness max 50.9 to 78.0 s, and at 10 and 15 a second 85.7 to 208.7 s in section 2's rows). What fixes the late lease: the pass clock at the three request-drain sites, or leasing at the database's clock instead of a pass's `now`; that restored the bound at 7.5 in the one row I ran. What would fix the rest: a cheaper refresh (section 6), because a refresh is 10 to 19 s of lane every 30 s from 5 a second up, and the bound is the delay plus that.

## 4. Held backlog (1,260 saves, 30 pairs), latency 0, three runs

The worker is held while the writers save for 14 s, then released. The writers are paced by the machine for 14 s, so the number of saves differs: 1,115, 1,241 and 1,122 acknowledged here against 1,260 in 0171 and 0174 (the commit log has 1,260 chat turns in every run here, and 1,116, 1,241 and 1,122 `save chat capture` commits; one Ingest job a capture save). The time to store the claims is therefore also given a save below.

| row | claims stored (s) | packs fresh (s) | saves/s by claims | saves/s by packs | server / PG cores to claims | server / PG CPU s to claims | server / PG CPU s whole | SQL stmts a save | worker commits a save | model calls a save (extraction, conflict, summary, memory) | refresh jobs | head-moved | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| d30a | 61.6 | 80.4 | 18.10 | 13.87 | 0.67 / 0.59 | 41.1 / 36.1 | 44.0 / 40.0 | 0.0 | 0.63 | 0.07, 1.00, 0.69, 1.13 (stub counts, whole level) | 0 | 0 | 0 | 0 / 1115 | 0 | 30 / 30 | 11055 / 11055 |
| d30b | 66.8 | 82.4 | 18.58 | 15.06 | 0.65 / 0.59 | 43.3 / 39.6 | 46.1 / 43.9 | 0.0 | 0.59 | 0.07, 1.00, 0.64, 1.02 (stub counts, whole level) | 0 | 0 | 0 | 0 / 1241 | 0 | 30 / 30 | 11180 / 11180 |
| d30c | 64.8 | 83.5 | 17.31 | 13.44 | 0.62 / 0.59 | 40.2 / 38.2 | 42.9 / 42.1 | 0.0 | 0.64 | 0.07, 1.00, 0.68, 1.12 (stub counts, whole level) | 0 | 0 | 0 | 0 / 1122 | 0 | 30 / 30 | 11061 / 11061 |

| | claims stored (s) | per acknowledged save (ms) | ingest groups, lane s | Remember lane s | refresh jobs, lane s | lane busy | server CPU s to claims | PG CPU s to claims |
|---|---|---|---|---|---|---|---|---|
| 0171 d30a, d30b | 26.8, 25.7 | 21.3, 20.4 | 89, 23.2 | 2.4 | 1, 5.8 | 59.6 % | | |
| 0174 d30a | 32.0 | 25.4 | 86, 27.7 | 2.5 | 1, 6.8 | 62.6 % | 20.5 | 18.0 |
| **0177 d30a** | **61.6** | 55.2 | 79, 47.4 | 4.9 | 2, 14.5 | 78.0 % | 41.1 | 36.1 |
| **0177 d30b** | **66.8** | 53.8 | 87, 50.9 | 4.7 | 2, 17.3 | 79.4 % | 43.3 | 39.6 |
| **0177 d30c** | **64.8** | 57.8 | 81, 47.9 | 4.7 | 2, 16.3 | 77.8 % | 40.2 | 38.2 |

**Is it slower than 0174's 32.0 s (and 0171's 25.7 and 26.8)? Yes: 61.6, 66.8 and 64.8 s, about twice.** Correctness is unchanged: 0 missing of 1,115 / 1,241 / 1,122, 0 leaks, 30 of 30 pairs with one conflict, no failed or dead job, no head move. **Where:** every job kind is slower by about the same factor and the work done is the same. An ingest group is 600 ms against 322 ms (79 to 87 groups of the same 13 to 14 saves), a Remember group 31 ms against 16 ms, a refresh 7.3 to 8.7 s against 6.8 s (and there are two, because the drain takes more than 30 s: the second refresh is 15 to 17 s of the 61 to 67 s), the server's CPU and Postgres's CPU are both 2.0 to 2.2 times as many seconds for the same commits a save (0.59 to 0.64 a save against 0.58). The worker's commits are the same kinds and counts. Only one thing differs in the count: summary model calls a save were 0.64 to 0.69 against 0.37 and memory calls 1.02 to 1.13 against 1.00 (stub counts for the whole level, cut at the harness's reset, so they include the pair saves and the leftover refresh); I did not find why.

Whether it is the session or the code I cannot say. For the session: the first CPU seconds of the server (start and sign-in of 128 people) were 4.8 against 3.2 s (0174) and 3.0 s (0171), sign-in 4.6 against 3.5 and 3.2 ms a person; the Postgres idle transaction rate was 98 a second against 155 and 132; the control mixed row is slower too. For the code: the commit path (`store_impl.rs` retry on deadlock, 0175) and detection (0176) changed since 0174. A row on the 0174 binary in this session would settle it and I did not run it (see "What was not measured").

## 5. `migrate` on a current schema with 8 writers committing

Rows `mig1` (first attempt, defective harness), `mig2` (rerun) and `mig0` (control: the second process starts with nothing writing). The second server process starts on the same database (current schema, `KO_MIGRATE_AT` 20 s into the level) and prints `SPIKE migrate_ms` for its `migrate` call (a local accounting line in `ko-api` `main.rs`).

| row | first process's `migrate` (ms), at its own start, idle | second process's `migrate` (ms) | writers at that moment | errors in the second process (migrate) | writers' errors | second process answers health after (s) |
|---|---|---|---|---|---|---|
| mig0 | 8.0 | 12.3 | none | none | none | not recorded |
| mig1 | 8.4 | 7.5 | 8 writers making their 300 captures each | none from `migrate` (42 text-index lock errors, below) | level record lost (harness error) | not recorded |
| mig2 | 10.7 | 8.1 | 8 writers making captures (2,400 in 86.1 s) | none | none in the 1,943 timed saves (p50 92 ms, p95 216 ms, 38.9 a second unpaced) | 13.5 |

**Result: `migrate` on a current schema takes 7.5 to 12.3 ms in the second process, with writers committing or without, and neither side reported an error from it.** It does no DDL and takes no table lock (0175), and I saw no stall: the longest gap between two acknowledged saves in the timed window of `mig2` is 0.18 s, there were no writer errors in 2,100 acknowledged saves, 0 missing and 0 leaks in the read-back (`verify`). **What this does not show, and I must say so:** the second process started 20 s into the level, which is inside the writers' capture-making phase (86 s of 2,400 captures), not inside the timed 50 s window of saves, so the moment of `migrate` had the 8 writers committing captures, not saves; I did not check how many commits a capture makes. The timed window itself ran with the second process up (and its worker leasing jobs). The second process took 13.5 s to answer health in `mig2` with the writers busy and the lane full.

Two more things seen. (a) In `mig1` the second process shared the first one's text-index directory and every text-index operation of the second failed with `LockBusy` ("text index unavailable"; 42 error lines, jobs of the second failed and ran one by one): two processes cannot share one text-index directory in the state of the product I ran; `mig2` gave the second process its own directory (`KO_SECOND_INDEX_DIR`, harness only) and the lock errors do not occur there. (b) `tantivy` warnings (`couldn't find segment in SegmentManager`, 251 lines in the `mig2` level) came from both processes' index writers and are not from `migrate`.


## 6. What to do next, ranked, with the time each saves and the distance from 50 saves a second

The lane model: one lane takes one group of jobs at a time, so saves a second is about 1 / (lane time a save), and the lane time a save falls as the groups grow (ingest groups of 1.2 sources at 2 a second, 13 to 14 at 10 a second). 50 saves a second needs about 20 ms of lane a save. **Every estimate below is a guess from the lane accounts in sections 1 to 3; none was built or run (the pass-clock fix of section 3 is the only change I ran).** Where one lane is the limit, a second lane per tenant is a step none of these replaces: I did not measure any.

Measured costs a save at the rate where the lane is full:

| load | lane ms a save | Ingest | Remember | pack refresh | keeps up to (saves a second acknowledged) | factor from 50 |
|---|---|---|---|---|---|---|
| save-only, 0.2 s, limiter 8, 7.5 target (q8_75) | 165 | 127 | not in the account | 38.5 | 6.6 with a queue of 101 at the end | 7.6 |
| mixed, latency 0, 7.5 target (mx75, mx75c) | 168 to 175 | 123 to 142 | 5 | 26 to 40 | not kept up at 6.6 (queue 388 to 602) | 7.6 or more |
| mixed, 0.2 s (my375, my75) | 409 to 423 | 177 to 182 | 94 to 101 | 131 to 147 | about 1.7 (2.4 by the lane cost, 2.8 acknowledged was not kept up) | 21 |

**For one lane at 0.2 s (save-only):**

1. **Cheaper pack refresh: rebuild only the packs whose cited claims changed.** A refresh is 10 to 19 s of lane (4.7 to 25.3 s in the limiter rows), 38 to 49 ms a save at 7.5 a second (23 to 30 percent of the lane), and it is what the 60 s bound is made of. If a refresh took a third of its packs (not measured: the share of packs that change), it would save about 25 to 33 ms a save of 165 (to about 135 ms, 7.4 a second by the lane cost, 6.8 from 50). It is also the step that decides whether the bound can hold above 7.5 a second.
2. **Limiter 32 instead of 8 (not a recommendation of a default):** 17 ms of ingest a save, about 6 ms net of the refresh share (165 to 159 ms), claims stored 10.5 against 6.3 s after the writers stop at 7.5 a second. About 4 percent of the lane; it is not a step to 50.
3. **The pass clock at the three request-drain sites (section 3):** 0 ms of lane, and it is what makes the bound hold at 7.5 a second (freshness max 58.0 against 62.6 and 78.0 s). It is the cheapest change in this list and the only one I ran.
4. **Fewer model rounds in ingest (the extraction call is the 0.2 s):** an ingest job at 0.2 s is 0.76 to 1.27 s of which detection is 0.4 to 0.85 s (limiter 8 to 32); the rest is the extraction call and what follows it, not split here (0174's section 6 has the time account of one job).

Together, if all worked as estimated, one lane at 0.2 s would be about 130 ms a save: 7.7 saves a second, a factor of about 6.5 from 50. None of them gets near 50 alone.

**For mixed load:**

1. **Run Remember groups beside the ingest groups.** At 0.2 s a Remember is 94 to 109 ms of the 409 to 553 ms a save in the mixed rows (23 to 25 percent of the lane at 3.75 to 7.5 target); concurrent with ingest it would take most of that off the lane: about 100 ms a save, 410 to about 310 ms, 2.4 to 3.2 a second by the lane cost; factor from 50 from 21 to 16. At latency 0 it is 5 to 13 ms a save, so not worth it there.
2. **Cheaper pack refresh** (as above): 131 to 152 ms a save of the lane in the mixed rows at 0.2 s (32 to 36 percent), 26 to 40 ms at latency 0 (24 percent). A third of the refresh would save about 90 to 100 ms a save at 0.2 s and about 10 ms at latency 0.
3. **Re-pin without writing the window again when the commits that moved the head are harmless** (the rewrite and check are 16.3, 21.5 and 27.1 percent of the busy lane at 7.5, 10 and 15 a second at latency 0, 117 + 105, 198 + 111 and 289 + 128 rewrites): about 27 ms a save at 7.5 (of 168), 35 ms at 10 and 34 ms at 15; at 0.2 s it is 2.5 to 3.2 percent, so nothing there. This also removes the `MAX_REPINS` reruns (1 at 10, 7 at 15, 47.0 s lost of the lane at 15).
4. **Limiter fan-out:** as above, 17 ms of ingest a save at 0.2 s.

Together, if all worked: mixed, latency 0, about 168 to about 130 ms a save (7.7 a second, factor 6.5 from 50); mixed, 0.2 s, 415 to about 200 ms (5 a second, factor 10). The 8 chat writers' own limit (2.8 acknowledged a second at 0.2 s, they wait for the model) is outside the worker: 50 a second at 0.2 s needs about 140 chat writers.

## What was not measured

- Anything at a real provider's rate limit: the limiter halving and recovering. The stub has no limit; the three settings differ only in calls in flight (peak 8, 16, 22).
- The two rerun causes `queue unanswered question` and the private-scope `create chat thread` in the mixed rows: the harness's asks are answerable and every person had a private scope from the seed, so neither occurred; what they cost is not measured. Detection re-pins are not exercised by any live row (no contradictions in the live rows), as in 0174.
- Mixed rows at latency 0 below 7.5 a second (so "keeps up to" at latency 0 has no value), and at 0.2 s more than the chat writers can push (2.8 a second): the targets 3.75, 5 and 7.5 are one row at about 2.8 a second.
- The pass-clock fix at 5, 10 and 15 a second and at latency 0; it was one row. Leasing at the database clock instead was not tried.
- The 0174 binary in this session. Whether the held backlog and the mixed rows are slower because of 0175 and 0176 or because of the session is not separated (section 4).
- Held backlog at 0.2 s; statement counts a save (the account's "SQL statements a save" column is 0.0, the counter was not wired in this port); Postgres statement logging (none was used).
- Limiter rows at latency 0, and limiter rows with chat load. The first runs of q8_10 and q8_15 overlapped a build and were repeated; one run of each else.
- `migrate` against a schema that needs DDL (step 5 is a current schema only), and `migrate` at the moment of the timed saves (the second process started during the capture-making phase of the writers, see section 5).

## What went wrong

- `port.py` (the accounting patch) did not apply to `528dbcc`: `retry_deadlock` had restructured `store_impl.rs`, the line numbers of `repin.rs` moved, and the added `spike_acct.rs` code was appended twice. Rewritten and checked; `crates/` was restored between failed attempts.
- A niced `-j1` diagnostic build overlapped `q8_10` and `q8_15` (06:49 to 06:58); both were repeated (first runs kept as `q8_10build` and `q8_15build`).
- `window.sh` used a relative path after `cd`, its rows did not run and it lifted the hold, so `r5a` started early; I killed `chain.sh` and `chain2.sh` (their children kept running) and ran `chain5.sh`.
- `limiter177.py` failed under `python3 -I` (module path); the first lost-attempt share used the lossy accounting denominator; the stub file was copied from the wrong directory in `summ_row.sh`; `latency_s` was null for the first limiter rows. All fixed and the tables regenerated.
- The migrate row `mig1` had two defects of my harness: the second server shared the first one's text-index lock directory (42 error lines in the second process, `LockBusy`, "text index unavailable", jobs failed on it), and the level record was lost to a `float - None` in `run_matrix.py` (`cpu_a[1]` empty when the second process starts mid-level), so its writer side was not recorded. Fixed (`KO_SECOND_INDEX_DIR`, `or 0.0`) and run again as `mig2`; section 5 says which numbers come from which row.
- The container restarted twice earlier in the day (before this run); the driver skips rows that have a done marker.

## Deviations from the spec

- Mixed rows at 0.2 s: the rows at 3.75, 5 and 7.5 are one measurement at about 2.8 a second (see section 1); not changed or tuned.
- The `mx75c` control row is 60 s (the length of 0174's), the others 120 s.
- The held backlog writers are paced by the machine, so the three runs have 1,115 to 1,241 saves (0174: 1,260); times a save are given.
- `r75fix` (a local build with the pass clock added) is beyond the spec; it is one row.
- The second server of the migrate row uses its own text-index directory in `mig2` (the product's behaviour of two processes sharing one index directory is not measured).
- No limiter default is recommended.

## Files kept

- `docs/spikes/0177-mixed-load-and-model-concurrency.md`: this report.
- `spikes/0177-load/`: `port.py`, `spike_acct.rs`, `restore.sh`, `dbsnap.sh`, `prewarm.sql`, `thread_cpu.py`, `run_seed.sh`, `jobtrig.sql`, `run_row.sh`, `run_live.sh`, `run_all.sh`, `run_study.sh`, `summ_row.sh`, `chain.sh`, `chain2.sh`, `chain5.sh`, `chain6.sh`, `window.sh`, `fix.py`.
- `scripts/load/`: `loadgen.py` (`save_and_ask`), `plans177.py`, `run_matrix.py` (`second_at`, `KO_SECOND_INDEX_DIR`), `live177.py`, `limiter177.py`, `refresh2_177.py`, `clock177.py`, `lanekinds177.py`, `migrate177.py`, `table177d.py`, `heldtable177.py` and the other `*177*.py` copies of the 0174 scripts, `README.md` (a Spec 0177 section).
- `scripts/load/results/0177/migrate.summary.txt` and `mig2.migrate.json`: the migrate lines (the second process's log is appended to by every row, so the `server2` line of `mig0` and `mig2` also holds the earlier rows' values; the last value of each line is that row's); the `saves_per_s` fields of `mig2.migrate.json` are 0.0 because the script anchors on the second process's start, which is before the timed window, so ignore them.
- `scripts/load/results/0177/`: the summaries of every row (`NAME.analysis.json` and the small files beside it). No raw server log was kept.

## Clean-up

`crates/` was restored with `git checkout -- crates` and `crates/kernel/src/spike_acct.rs` removed; the databases `ko_w177` and `ko_w177_new` were dropped; no process of mine is left; the scratch directory `/var/tmp/ko-load177` was removed. The Postgres log grew from 37,166 to 52,020 bytes (14,854 bytes) over the whole run: 0 `deadlock` lines in the growth (one before it), and the only errors in it are one `FATAL: role "root" does not exist` per row from the driver's own probe; no statement logging was used.
