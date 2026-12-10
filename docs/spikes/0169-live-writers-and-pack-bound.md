# Spike 0169: live writers and the pack bound after 0167 and 0168

Measured 2026-12-08 by worker `sonnet-0169` on the 4 vCPU, 16 GB shared machine, through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `HEAD` `e6f0746` (0167 and 0168 landed) with the local accounting patch of `spikes/0169-load/port.py` (`CARGO_INCREMENTAL=0`). A fresh 10,000-record tenant (26,759 commits, 19,998 claim versions, 210 MB) was seeded with the same recipe as 0163 and 0166 (343 s writing, 269 s draining) and restored from a snapshot before every row. Server defaults throughout: pack refresh delay 30 s (`KO_PACK_REFRESH_DELAY_SECS` unset), job poll 5 s for the live rows, 1 s for the held rows (as 0166), one lane. The harness's readable-probe (searches for each saved token) was on in every row but `r7log`.

## The answer in plain words

**1. No whole index rebuilds under live writers: yes.** Not one `outcome="rebuilt"` line in any of the 20 rows (live rows from 1.8 to 21.6 saves a second, the control rows, the mixed row, the held rows). 0166 had 28 rebuilds of 55.6k nodes in 63 s. The index is caught up by `applied` catch-ups instead (for example 1,932 applied and 7,100 current in the 7.5 saves a second row, 4,772 applied in the 25 a second row). 0167 did what it was meant to.

**2. The worker keeps up: only up to about 1.8 saves a second.** Highest sustained rate: **1.8 saves a second acknowledged** (target 1.9; two runs, 1.83 and 1.79 a second: the queue is back to 1 to 3 jobs at the end of the load, claims stored 0 to 2 s after the writers stop, worst save-to-claims lag 17.8 and 33.5 s). At 2.3 saves a second (target 2.6) it does not (208 jobs queued at the end), nor at 3.4, 6.8, 13.2 and 21.6. At the 7.5 a second target the queue is 595 to 605 jobs at the end of the load in five runs out of five. It is the same at every rate from 2.3 up to 7.5: **the queue stands still for about 30 s, then the single pack refresh takes the tenant's lane for 90 to 97 s and the queue grows at the save rate**. A control row with the refresh held back for an hour (`KO_PACK_REFRESH_DELAY_SECS=3600`, row `r7nr`) keeps up at 7.5 a second exactly (7.50 acknowledged, queue never above 2, worst lag 0.4 s), so what stops the worker is the refresh, not the ingest. 0166's rows failed at 7.5 and 19.6 a second; mine fail from 2.3 on, for a different reason.

**3. ADR 0018's 60 second bound holds only at the lowest rate and in the short held backlog.** At 7.5 saves a second pack freshness is p50 103 to 108 s, p95 122 to 123 s, max 124 to 125 s, 92.8 to 93.8 percent over 60 s (five runs). At 1.8 a second it held in one run (max 47.3 s, 0 percent over 60 s) and nearly in the other (p95 62.3 s, max 63.1 s, 5.2 percent over 60 s). In the held backlog at latency 0 it holds (p50 50.7 s, max 52.0 s) and at 0.2 s it does not (p50 254 to 256 s, max 257 s, 100 percent over 60 s), unchanged from 0166. **What the refresh waited on**, from the joblog and the server log:

- In the live rows it did not wait for the queue: the refresh was leased on time (30.0 s after the first save, no older job queued) and **then lost the head race to the writers again and again**: its pack commit is pinned to the head it planned against, the saves move the head every 0.1 to 0.5 s, so it re-plans and tries again. Pack builder tries 4 times inside the job, then the job runs again ("head moved: running the job again", `kind="pack_refresh"`, `lost=1..16`). Each job run is 4 to 8 s (7.5 a second) and holds the tenant's lane, so no Ingest job runs meanwhile. It won at the 12th run, about 5 s after the writers stopped. 16 losses at 3.4 a second, 10 to 11 at 7.5, 20 at 2.3; 9 at 21.6 and 1 at 13.2 (there the first refresh was leased late, 106.6 s after the first save). Its summary model calls were made again each time: 3,126 `summary` calls were counted by the stub at the end of the 7.5 a second load for a refresh that had written no pack yet (663 packs in the end).
- In the held backlog at 0.2 s the refresh was due 30 s after its first save but was leased 59 s after it was due, after the last older job. 0168's promotion did not act. The reason I read in `crates/api/src/serve.rs` (`worker.drain(Utc::now())`) and `Worker::run_until_idle(now)`: one `now` is taken when a drain pass starts and the whole backlog is drained with it, and `next_for_at(.., now)` holds a job back until its `not_before` is before that `now`. A refresh enqueued during the pass is never due in it. I did not test this (no code changed); the lease time agrees with it (section 4).

## 1. Live keep-up rows

8 save-only writers, 120 s (plus 2 s warm-up), open-loop paced (each writer keeps its own schedule of 8 over the rate seconds, so latency does not change the rate), captures made first. Counted: saves acknowledged. **Each save-only save is one Ingest job in the window**: the capture's Remember job is made when the harness makes the capture (a chat ask), before the window; the held rows and the mixed row have both jobs a save (1,260 Remember and 1,260 Ingest in the held rows, 111 and 110 in the mixed row, from the queue log). The acknowledged rate is below the target from 2.6 up (2.33 for 2.6; 6.77 for 7.5; 13.2 for 15; 21.6 for 25; the control row reaches 7.50) because saves are slowed while the worker is stalled. "Claims lag" is, for each save, the time the Ingest job that holds its claims was done minus the time the save was acknowledged. "Queue" is jobs queued (the held refresh counts as one).

| row | target / acked saves a second | saves | queue at end of load (peak) | claims stored after load (s) | packs fresh after load (s) | whole rebuilds | catch-ups applied / current | head-moved reruns, ingest (jobs, worst a job) | head-moved reruns, refresh | claims lag p50 / p95 / max (s) | share over 60 s |
|---|---|---|---|---|---|---|---|---|---|---|---|
| r1p9 | 1.9 / 1.83 | 227 | 3 (22) | 2.1 | 30.9 | 0 | 731 / 1,363 | 4 (3, 2) | 5 | 0.0 / 11.3 / 17.8 | 0 % |
| r1p9b (second run) | 1.9 / 1.79 | 223 | 1 (57) | 0.0 | 7.2 | 0 | 667 / 1,470 | 5 (3, 3) | 8 | 0.0 / 27.1 / 33.5 | 0 % |
| r2p6 | 2.6 / 2.33 | 287 | 208 (208) | 7.2 | 11.4 | 0 | 649 / 3,471 | 3 (2, 2) | 20 | 34.9 / 87.9 / 94.2 | 28.9 % |
| r3p75 | 3.75 / 3.38 | 414 | 302 (302) | 9.3 | 12.4 | 0 | 961 / 4,601 | 5 (3, 3) | 16 | 36.4 / 88.8 / 94.5 | 30.0 % |
| r3p75s (75 s wait after the captures) | 3.75 / 3.38 | 414 | 302 (289) | 9.3 | 12.4 | 0 | 975 / 4,603 | 3 (1, 3) | 16 | 36.5 / 89.5 / 95.2 | 30.4 % |
| **r7** (spec row) | 7.5 / 6.77 | 827 | 595 (595) | 16.5 | 21.7 | 0 | 1,932 / 7,100 | 54 (53, 2) | 11 | 42.1 / 91.4 / 97.0 | 33.7 % |
| r7b, r7c, r7d, r7s (four more runs of it) | 7.5 / 6.77 to 6.78 | 827 to 828 | 600 to 605 (581 to 600) | 16.5 to 19.6 | 23.8 to 26.9 | 0 | 1,877 to 1,892 / 6,973 to 7,188 | 34 to 70 (31 to 67, 2 to 4) | 10 to 11 | 42.0 to 45.1 / 91.7 to 94.3 / 96.9 to 99.4 | 33.7 to 36.4 % |
| **r15** (spec row) | 15 / 13.16 | 1,603 | 1,487 (1,452) | 34.1 | 43.4 | 0 | 3,008 / 27,241 | 490 (61, **100**) | 1 | 75.4 / 115.3 / 119.7 | 67.5 % |
| **r25** (spec row) | 25 / 21.55 | 2,629 | 2,581 (2,581) | 81.6 | 95.0 | 0 | 4,772 / 22,526 | 316 (26, **100**) | 9 | 96.7 / 131.3 / 134.5 | 98.1 % |
| r7nr (control: refresh held an hour) | 7.5 / 7.50 | 914 | 1 (2) | 0.0 | (held) | 0 | 3,251 / 4,591 | 246 (244, 2) | 0 | 0.0 / 0.2 / 0.4 | 0 % |
| r15nr (control: refresh held an hour) | 15 / 13.23 | 1,614 | 1,025 (1,080) | 16.5 | (held) | 0 | 2,818 / 30,199 | 572 (55, **100**) | 0 | 56.7 / 82.1 / 84.8 | 46.5 % |

Against 0166's live rows (older build, 60 s rows, queue counted the same way): 7.5 saves a second: 429 queued at the end of load, claims stored 22.7 s after; 19.6 saves a second: 1,221 queued, claims 24.8 s after, packs 41.3 s after, and 28 index rebuilds in 63 s in the last of them. At the same 7.5 a second 0169's queue is 595 to 605 at the end of a 120 s load (about 5 jobs a second of stall growth in both) and the claims are stored 16.5 to 19.6 s after the writers stop; the **text index is no longer in it, the refresh is**. 0166 did not measure a lag a save.

Queue (jobs queued) from the first save, every 15 s (the sampler wrote every 5 s; `queue.txt` has all of them):

- r1p9: 0 s 1, 33 s 6, 48 s 11, 63 s 7, 78 s 1, 93 s 7, 108 s 1; end 3. r1p9b: 33 s 6, 48 s 32, 64 s 57, 79 s 1, 94 s 1; end 1.
- r2p6: 31 s 2, 46 s 37, 61 s 71, 76 s 106, 91 s 140, 106 s 174, 121 s 208; end 208. r3p75: 31 s 5, 47 s 55, 62 s 104, 77 s 154, 92 s 204, 122 s 302; end 302.
- r7: 15 s 1, 30 s 1, 45 s 99, 60 s 197, 75 s 296, 90 s 397, 105 s 496, 120 s 595; end 595.
- r15: 4 s 14, 19 s 190, 34 s 369, 49 s 568, 64 s 745, 79 s 943, 94 s 1,121, 109 s 1,320; end 1,487. r25: 1 s 25, 17 s 336, 32 s 666, 62 s 1,266, 92 s 1,926, 122 s 2,581; end 2,581.
- r7nr: 1 to 2 jobs the whole time.

Whole-row checks: read-back 0 missing and 0 leaks in every row. No failed or dead jobs in any row, but at 15 and 25 a second four and two `head moved again and again` warnings (an Ingest job lost the head 100 times in a row and was counted as a failure, then ran again).

## 2. Pack freshness

For every pack a refresh rebuilt: (the time the refresh wrote the pack) minus (the earliest save time of a commit that made it stale), as 0166.

| row | packs | refreshes | p50 / p95 / max (s) | share over 60 s | what the refresh did |
|---|---|---|---|---|---|
| r1p9 | 398 | 5 | 27.3 / 43.1 / 47.3 | 0 % | job times 17.7, 9.2, 3.5, 2.6, 0.2 s; 5 head losses |
| r1p9b | 385 | 4 | 30.5 / 62.3 / 63.1 | 5.2 % | first job 33.6 s (7 losses) |
| r2p6 | 391 | 2 | 93.7 / 120.3 / 123.4 | 73.1 % | first job 94.2 s (20 losses over its runs) |
| r3p75 / r3p75s | 484 / 477 | 2 | 95.4 / 120.1 / 123.1 and 97.0 / 120.4 / 123.8 | 81.2 / 82.2 % | first job 94.1 and 95.0 s, 16 losses |
| r7 (five runs) | 644 to 663 | 2 | 103.0 to 107.7 / 121.5 to 123.3 / 123.8 to 125.4 | 92.8 to 93.8 % | first job 96.7 to 99.1 s, 10 to 11 losses |
| r15 | 584 | 3 | 133.7 / 154.0 / 154.0 | 100 % | first leased 106.6 s after the first save (due at about 30 s); then 20.6, 0.8, 7.8 s |
| r25 | 829 | 4 | 131.9 / 185.1 / 185.3 | 100 % | first job 91.7 s |
| rmix (1.9 a second, mixed) | 196 | 2 | 38.7 / 63.0 / 63.0 | 10.2 % | first job 33.6 s (4 losses) |
| r7log (7.0 a second, 60 s) | 507 | 2 | 44.2 / 62.9 / 64.5 | 12.6 % | first job 36.7 s (4 losses) |
| d30a, d30b (held, latency 0) | 462 | 1 | 50.7 / 51.7 / 51.7 and 50.8 / 52.0 / 52.0 | 0 % | one job, 6.3 and 7.2 s, at the end |
| l30a, l30b (held, 0.2 s) | 462 | 1 | 256.0 / 257.1 / 257.1 and 253.6 / 254.7 / 254.7 | 100 % | one job, 20.2 and 19.4 s, at the end |

Where the bound held (1.8 a second, the latency-0 backlog) it is because the refresh was short or the work was short, not because anything made the refresh early. The saves' packs are fresh about 30 s plus the refresh's run after the save when nothing gets in the way, which is what the first refreshes of the low rows show (p50 27 to 31 s). Whenever the refresh meets a writer rate above about 2 a second it is late by the length of the load.

## 3. Held backlog (1,260 saves, 30 planted pairs, 2,520 jobs), delay 30 s, two runs each

Worker held while the 8 writers save, then released at one lane, `KO_JOB_POLL_SECS=1`, as 0166.

| row | claims stored (s) | packs fresh (s) | saves/s by claims | refresh job (s) | missing / checked | leaks | pairs with one conflict | claims marker / distinct | failed or dead, head-moved |
|---|---|---|---|---|---|---|---|---|---|
| 0166 d30a, d30b (latency 0) | 27.9, 31.1 | 37.1, 38.3 | 45.2, 40.5 | 6.3 to 6.6 | 0 / 1,260 | 0 | 30 / 30 | 11,200 | 0, 0 |
| **d30a, d30b** | **29.9, 27.9** | **37.1, 38.2** | 42.1, 45.2 | 6.3, 7.2 | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |
| 0166 l30a, l30b (0.2 s) | 222.1, 222.1 | 243.8, 243.7 | 5.67 | 22.0, 20.9 | 0 / 1,260 | 0 | 30 / 30 | 11,200 | 0, 0 |
| **l30a, l30b** | **222.8, 221.8** | **243.4, 240.4** | 5.66, 5.68 | 20.2, 19.4 | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |

The same as 0166 to within a second or two (the 11,199 claims, not 11,200, are the 0163 seed's, as in 0163). Pack freshness (from the save, which includes the harness's pause): latency 0 p50 50.7 and 50.8 s, p95 51.7 and 52.0 s, max 51.7 and 52.0 s, 0 percent over 60 s (0166: p50 50.5 and 51.7, max 51.7 and 53.0); 0.2 s p50 256.0 and 253.6 s, p95 257.1 and 254.7 s, max 257.1 and 254.7 s, **100 percent over 60 s** (0166: p50 255.2 and 255.6, max 256.2 and 256.6; "up to 256 s late"). **0168 changed nothing here**: the one refresh job was leased right after the last older Ingest job in all four rows, 89 s after it was enqueued at 0.2 s (due after 30 s; 59 s late), behind every older job, so "refreshes ahead of older jobs" is 0 of 1 in the held rows. Correctness columns (stub model; the model-call count a save is not in this table because the harness's stub counter was read after a reset and shows 0 in the table script; the freshness and job counts are from the queue log).

## 4. Share of lane time taken by refresh jobs, and refreshes ahead of older jobs

Lane time here is lease to done of the job in the queue log, all its runs included (the job-accounting file loses jobs that overlap the idle polls: a global record, as in 0166), over the window from the first save to the last claims stored.

| row | refresh lane time (s), each job | share of the window | lane busy (all jobs) | refreshes ahead of older jobs |
|---|---|---|---|---|
| r1p9 | 17.7, 9.2, 3.5, 2.6, 0.2 | 26.7 % of 123.7 s | 37.1 % | 0 of 5 |
| r1p9b | 33.6, 2.2, 7.3, 1.5 | 35.6 % of 121.1 s | 45.6 % | 0 of 4 |
| r2p6 | 94.2, 2.2 | 73.0 % of 129.1 s | 81.1 % | 0 of 2 |
| r3p75 | 94.1, 2.5 | 71.8 % of 131.1 s | 82.6 % | 0 of 2 |
| r7 (five runs) | 96.7 to 99.1, 4.0 to 4.6 | 69.4 to 70.1 % of 138 to 141 s | 90.0 to 92.4 % | 0 of 2 |
| r15 | 20.6, 0.8, 7.8 | 13.7 % of 155.8 s | 99.9 % | 1 of 3 (passed 1,283 older jobs) |
| r25 | 91.7, 6.6, 13.2, 3.6 | 54.7 % of 203.9 s | 99.9 % | 2 of 4 (passed 781 and 287) |
| rmix | 33.6, 0.9 | 51.6 % of 65.1 s | 65.7 % | 0 of 2 |
| d30a, d30b (held, 0 s) | 6.3, 7.2 | 17.6 and 20.8 % of the busy lane time | | 0 of 1 |
| l30a, l30b (held, 0.2 s) | 20.2, 19.4 | 8.3 and 8.1 % | | 0 of 1 |

Where a refresh did run ahead of older jobs (15 and 25 a second) 0168's lease works as written. In the low rows the queue was short when the refresh was leased, so "0 ahead" does not test 0168 there; the held rows are the case 0168 was written for, and in them the refresh was leased right after the last older Ingest job was done in all four (27.6, 28.0, 89.0 and 89.2 s after the first Ingest lease; due at about 30 s). The refresh is not a small share of the lane in the live rows: 52 to 73 percent of the window at 2.3 to 7.5 a second, because of the repeated runs.

## 5. Mixed live row

8 chat writers (an ask and a save each: two jobs a save, Remember at the ask) paced at 1.9 saves a second in all, beside 8 ask clients as fast as they go, 60 s, from the same tenant. The rate is the highest of section 1 that kept up.

- Saves 1.70 a second acknowledged (102 in the window, 110 with the warm-up), save p50 0.041 s, p95 0.32 s; chat ask half p50 0.097 s, p95 0.143 s.
- **Ask p50 0.300 s, p95 0.410 s, 26.1 asks a second, no errors** (0166's 8 ask clients alone: 0.267 and 0.323 s at 29.6 a second; 0166's chat8 row had its ask half 0.119 / 0.665 s).
- Queue at the end of the load 62 (peak 99), claims stored 3.1 s after, packs fresh 7.2 s after; claims lag p50 0.8, p95 30.5, max 33.5 s; remember lag p50 0.2, p95 30.1, max 33.1 s.
- Rebuilds 0 (370 applied, 8,014 current). Head-moved reruns: ingest 8 (6 jobs, worst 2); refresh 4 (the first refresh job took 33.6 s and ran 5 times).
- Pack freshness p50 38.7, p95 63.0, max 63.0 s, 10.2 percent over 60 s: the bound is missed by 3 s in this row, by the 33.6 s refresh.

## 6. What still stalls the worker under live writers

The slowest live row is the 25 a second row (claims stored 81.6 s after load, 2,581 jobs queued); the row I understand best is the 7.5 a second row (five runs, and a statement-logged run, `r7log`, 60 s, probe off, 7.0 a second, 435 saves).

**6.1 The pack refresh loses the head race to the writers (all rows from 2.3 a second).** Evidence: the joblog shows the first refresh `lease` at 30.0 s and `done` at 126.7 to 127.8 s (r7, r7b, r7d), the log shows `head moved: running the job again kind="pack_refresh"` with `lost=1..11` every 8 s, the server used about 1.0 cores through the stall while no Postgres statement ran longer than 2 s (activity sampler empty), and in `r7log` (60 s) the refresh window (36.7 s, 4 losses) holds 78,743 statements of which only 13.9 s were inside Postgres:

| statement shape in the refresh window of r7log | runs | time in Postgres |
|---|---|---|
| node by id with its text (`node_versions` left join `node_text`) | 16,946 | 6.1 s (0.36 ms) |
| `Claim` by property (`node_text_<tenant>` `cand` read) | 12,126 | 4.2 s (0.35 ms) |
| commit lines by `line = ANY(..)` | 6,100 | 1.9 s (0.31 ms) |
| node by id list (`unnest .. LATERAL`) | 28,670 | 0.7 s (0.03 ms) |
| edge reads `to_id` / `from_id` | 633 / 6,883 | 0.4 s / 0.07 s |
| the writers' own commits in the window | 212 | 0.1 s |

Nothing is slow statement by statement (all 0.03 to 0.6 ms); the stall is the same planning done again for every lost head (the other 22.8 s of the window are the server's own work: planning, hashing, the stub model calls). At the stub's 0.2 s a call the repeated summary calls would cost much more than this row shows.

What I would do next, with the time it would save (my estimates, not measured): **keep the work of a lost refresh and re-plan only what changed** (the pack builder's `kept` map is per call; the job's rerun starts empty), or commit the packs at the head they were planned on with a check that the packs' inputs did not change instead of the head not moving. Saves: the first refresh's 90 to 97 s of lane in each 7.5 a second row (the whole stall: queue 595 to 0, claims lag p95 91 to 0.2 s as `r7nr` shows), 4 of 5 of the 3,126 summary calls, and packs fresh p50 103 s to the delay plus one run (about 35 s). Without this nothing else on this list can show.

**6.2 The held refresh is leased only after the backlog (the 0.2 s held rows).** `now` is fixed per drain pass (section "The answer", point 3). Next: take `Utc::now()` for each `run_once` (or at least each lease) so a refresh that falls due during a long backlog is leased then. Saves: at 0.2 s in the held backlog the refresh would be leased about 30 s after it was enqueued instead of 89 s, and packs fresh would be near the 30 s delay plus its 20 s run after the first ingest rather than after the whole 222 s backlog (about 150 to 190 s saved on a 243 s row, and the 60 s bound would hold if the backlog is long). It also helps the live rows at 15 and 25 a second, where the first refresh was leased 106.6 s after the first save (due about 30 s).

**6.3 Ingest jobs lose the head race to the writers above about 13 saves a second.** r15: 490 reruns in 61 jobs, worst 100, four `head moved again and again` warnings; r25: 316 reruns in 26 jobs, worst 100, two. The saves land every 40 to 80 ms; an Ingest group attempt is longer than that. The control row `r15nr` (15 a second with the refresh held back) is the proof that this is the ingest's own limit: 13.2 a second acknowledged, 1,025 jobs queued at the end of the load, lag p50 56.7 s, 572 reruns in 55 jobs and one `head moved again and again`. So the ingest alone keeps up at 7.5 a second and not at 13.2; where in between I did not look. Next: not looked at beyond the counts; the lane sits in reruns (lane busy 99.9 percent in both rows). It belongs after 6.1 because the refresh hides it below 13 a second.

**6.4 What is not a stall now:** the text index (0 rebuilds in 20 rows; in one sample of the 7.5 a second stall the index's merge thread used 0.34 core and the pool's workers 0.1 to 0.2 each), and the harness probe (`r7log` with the probe off shows the same stall: 36.7 s refresh job with 4 losses at 7.0 a second).

## What I did not measure

- No fix was tested: 6.1 and 6.2 are named from the logs and the code, not tried. Whether a refresh made to survive the head race would also fix the 15 and 25 a second rows (6.3 would remain).
- The reason the acknowledged save rate falls below the target in the stalled rows (6.77 for 7.5; 7.50 in the control): saves are slowed (p99 0.3 s) but I did not find where.
- A second run of every spec row beyond the highest keep-up rate and the 7.5 row (that one has five runs); 15 and 25 a second are one run each, as asked.
- The time account of a job (the 0154 accounting) for the refresh job: the accounting file loses a job that overlaps an idle poll, and the refresh job runs for 90 s while polls come every second. The lane times in section 4 are from the queue log; the steps inside the refresh are not split (statements from `r7log`, a 60 s row, are).
- 0.2 s live rows (not asked), the 32-writer rows, restart rows. No delay other than 30 s (and 3,600 s as the control).
- The probe: all rows but `r7log` have it on. The probe's own reads (`refresh_probe_s`: 0.8 to 4.5 s a row in the refresh jobs, after the commit) are inside the refresh jobs' lane time.

## What went wrong

- The first live row (`r7`) showed the stall with no explanation; five more runs of the row were used to find it: `r7b` added an activity and CPU sampler, `r7c` a gdb stack sampler (`prof.py`: it saw only index merge and pack planning frames, no lane thread) and `r7d` a per-thread CPU sampler (`thread_cpu.py`). The cause came from the server log's `head moved` lines for `pack_refresh`, which I first filtered out by `kind="ingest"`.
- Rows `r3p75s` and `r7s` (a 75 s wait after the captures) test whether the refresh's coverage of the captures' commits makes the first refresh long: it did not (same results as without).
- The control rows `r7nr` and `r15nr` hold the refresh for an hour; the harness's `wait_idle` counts that job as queued, so it never returned. For `r7nr` I set the job's `not_before` to the past in the row's own database after the claims were stored; I then added `KO_LOAD_STOP_AT_CLAIMS` to `run_matrix.py` (not used by the rows that ran). `idle_s` (139 s) of `r7nr` is that wait, not a measure.
- The model-call column of the held table prints zeros: the stub's counter is read after `/_config reset` in this harness version; the 0166 report had it from another file. The calls per save are not reported for 0169 held rows.
- One statement-logged row (`r7log`, 60 s, 435 saves) was run. The shared Postgres log grew by **433,922,467 bytes** (9 KB to 434 MB) in that row; statement logging was set back (`ALTER DATABASE .. RESET log_min_duration_statement`). The log is not mine to truncate and I left it. The row kept only its tail (`r7log.pglog.gz`, not kept in the repository).
- The first row used `KO_RUST_LOG` default of 0166 plus `ko_worker::text_search=debug` for the rebuild and catch-up counts; this adds a debug line to each catch-up (about 8,000 lines a row).

## Deviations from the spec

- Step 1: the spec's three rows (7.5, 15, 25) plus rows at 1.9 (twice), 2.6, 3.75 (twice: with and without the 75 s wait) and four more runs of 7.5, and two control rows (refresh held), because 7.5 did not keep up and the highest keep-up rate had to be found. The second run of "the highest rate the worker keeps up with" is `r1p9b`.
- The rate rows use an open-loop pacing I added to the harness (`KO_LOAD_SAVE_RATE`) and not 0166's gap after each save, so latency does not change the rate; they are still not at the target rate once the worker stalls (the acknowledged rate is in the table).
- Step 3's held rows do not have a model-call column (see above). Step 6's "time account of the slowest row" is the queue log, the server log and the statement log of a 60 s version, not the 0154 accounting.
- The two control rows (`r7nr`, `r15nr`) are extra.

## Files kept

`docs/spikes/0169-live-writers-and-pack-bound.md` (this file). `spikes/0169-load/`: `port.py` and `spike_acct.rs` (0166's accounting and pack-freshness patch ported to `e6f0746`; it applied unchanged), `proto.patch` (the applied patch as a diff), `restore.sh`, `dbsnap.sh`, `prewarm.sql`, `jobtrig.sql` (a trigger on the harness database's `jobs` table: lease, requeue and done events with the number of older jobs queued when a refresh is leased), `run_seed.sh`, `run_row.sh` (queue sampler every 5 s, activity and CPU samplers, `PROF=1` gdb samples, `PROF=2` per-thread CPU, `PGLOG`, `PGLOG_MIN`), `run_live.sh` (rows `rate` and `mixed`, extra server variables), `run_all.sh` (held rows `d30a d30b l30a l30b`), `thread_cpu.py`. `scripts/load/`: `loadgen.py` (`KO_LOAD_SAVE_RATE` and `KO_LOAD_CHAT_RATE` pacing, the `chat_and_ask` workload, `KO_LOAD_PRE_SETTLE`, capture id in the acknowledged saves), `run_matrix.py` (per-save acknowledgements file, `KO_LOAD_STOP_AT_CLAIMS`), `plans169.py`, `plan_seed169.json`, `plan_fixed169.json`, `plan_live169_{rate,mixed}.json`, `live169.py` (one row from the files), `table169.py`, `heldtable169.py`, `fresh169.py`, `pglog169.py`. Results `scripts/load/results/0169/`: each row's level record, acknowledged saves, queue every 5 s, queue log, claims and turn maps, server log, accounting and freshness files, activity, CPU and thread files, `tables-live-0169.md`, `held-0169.md`, `pglog-r7log.txt`, `prof-r7c.txt`, `threads-r7d.txt`.
