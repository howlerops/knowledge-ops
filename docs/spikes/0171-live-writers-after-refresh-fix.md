# Spike 0171: live writers after the refresh fix (spec 0170)

Measured 2026-12-08 by worker `sonnet-0171` on the same 4 vCPU, 16 GB shared machine as 0169, through HTTP, stub model (latency 0 in every live row), Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `3d831e3` (0170 landed) with a local accounting patch (`spikes/0171-load/port.py`, `proto.patch`; `CARGO_INCREMENTAL=0`; product code restored afterwards). A fresh 10,000-record tenant (26,745 commits, 19,998 claim versions, 215 MB) was seeded with the 0163 / 0166 / 0169 recipe (322 s writing, about 270 s draining) and restored from a snapshot before every row. Server defaults (pack refresh delay 30 s, job poll 5 s for the live rows, 1 s for the held rows, one lane). The harness's readable-probe was on in every row but `r15log`. Same row definitions as 0169: 8 save-only writers, 120 s, open-loop paced, captures made first, "queue" counts jobs queued (a held refresh is one). One addition: a 90 s tail wait after the writers stop in every row but `r15log`, so packs can be counted then.

## The answer in plain words

**1. The worker keeps up: yes, to 10 saves a second (target), and not reliably at 12.5.** 10 a second: two runs, 9.50 and 9.70 saves a second acknowledged, queue 57 and 15 jobs at the end of the load, claims stored 2.1 and 4.1 s after the writers stop, worst save-to-claims lag 12.2 and 7.9 s. 12.5 a second (11.8 and 11.5 acknowledged): the first run keeps up (queue 1, claims stored 0.0 s after, worst lag 9.8 s), the second does not quite (475 jobs queued at the end of the load, drained 9.3 s later, worst lag 47.5 s, one ingest job lost the head 100 times). 15 a second (13.6 acknowledged) and 25 a second (21.9) do not keep up (945 and 2,527 queued at the end of the load, claims stored 19.6 and 45.4 s after). 0169: about 1.8 a second, and nothing from 2.3 up. Everything from 1.9 to 7.5 is now flat (queue 1 to 12, lag p95 0.3 to 4.0 s). With the refresh no longer in the way, the limit is the ingest's own head race (section 7).

**2. ADR 0018's 60 second bound holds: yes, to 10 saves a second in both runs, in the first run at 12.5, not in the second run at 12.5 and not at 15 and 25.** Pack freshness (the time a refresh wrote a pack minus the earliest save that made it stale), p50 / p95 / max: 1.9 to 3.75 a second 18.8 to 20.3 / 31.6 to 32.3 / 32.2 to 32.9 s; 7.5 a second (two runs) 23.0 and 22.8 / 33.2 and 33.5 / 33.4 and 33.5 s; 10 a second (two runs) 25.7 and 24.2 / 39.0 and 33.6 / 41.2 and 36.4 s; 12.5 a second 27.4 / 38.1 / 39.7 s (first run) and 30.8 / 78.7 / 80.6 s with 27.7 percent over 60 s (second run); 15 a second 72.4 / 109.5 / 112.2 s, 59.5 percent over; 25 a second 167.0 / 176.2 / 176.2 s, 83.3 percent over. 0169 at 7.5 a second: 103 to 108 / 122 / 124 to 125 s, 93 percent over. The freshness is the delay (30 s) plus the run of a refresh (2 to 9 s), as ADR 0018 says; it fails when the worker is behind, as the ADR says too.

**3. One refresh holds the lane 1.6 to 8.8 s (0169: 90 to 97 s).** 1.6 to 1.8 s at 1.9 a second (about 100 packs), 2.0 to 2.3 s at 2.6, 2.6 to 3.1 s at 3.75, 4.2 to 5.3 s at 7.5, 3.9 to 6.8 s at 10, 4.2 to 8.8 s at 12.5, 5.3 to 8.3 s at 15; the longest one anywhere is 16.9 s (all 404 packs, the last refresh of the 25 a second row). It is 14.5 to 17.3 percent of the lane at 7.5 to 12.5 a second. Every refresh made one planning pass and re-planned no pack (not one re-planned pack in any row); it lost 0 to 3 commits to saves (almost always 1), and each loss cost a log read and a commit. Model calls of a refresh are the stale packs, once: 1,063 and 1,058 summary calls in the two 7.5 a second rows, for 1,063 and 1,058 packs written (0169: 3,126 for a refresh that wrote none yet).

**4. The refresh is leased when due in the held backlog at 0.2 s: yes.** All seven refreshes of the two 0.2 s rows were leased 30.0 to 31.0 s after they were enqueued (due 30 s), the first one ahead of 872 and 880 older jobs. 0169: 89 s after it was enqueued, 59 s late, behind every older job. It is not leased when due in the live rows that are past keep-up: at 15 a second the second refresh was leased 33.8 s after it was due and at 25 a second the fifth 67 s after (section 3). The 60 s bound still fails in the held 0.2 s rows (100 percent over 60 s) because the claims themselves are stored 200 to 260 s after their saves.

**5. Packs written behind are always caught up by the next refresh: yes, in every row.** 0 packs behind at the end of all 14 rows read (12 save-only rows and 2 mixed rows), 90 s or more after the writers stopped in 13 of them (`r15log` was read at the end of its idle wait). The packs of the first pass are written built from the head they were planned at, so most refresh commits write packs behind: 409 of 417 (1.9 a second), 1,036 of 1,063 (7.5), 915 of 1,217 (10), 1,034 of 1,334 (12.5), 516 of 918 (15), 125 of 529 (25); the gap (commits between `built_from` and the head the pack was committed on) is p50 2 / 9 / 15 / 20 / 25 commits at 1.9 / 7.5 / 10 / 12.5 / 15 a second, never more than 49 (the mixed row). That is 1 to 3 s of saves. The end-state check is in section 5.

## 1. Live rows against 0169 row by row

8 save-only writers, 120 s (plus 2 s warm-up). "Acked" is saves acknowledged a second. 0169 values are from its table 1 and 2 (two runs where it had two). Claims lag is the time the Ingest job holding a save's claims was done minus the time the save was acknowledged.

| row (target saves a second) | 0169 acked / queue at end of load / lag p50, p95, max (s) / share over 60 s | 0171 acked / queue at end of load (peak) / lag p50, p95, max (s) / share over 60 s | claims stored after load (s): 0169 / 0171 | packs fresh after load (s): 0169 / 0171 | ingest head-moved reruns (jobs, worst): 0169 / 0171 |
|---|---|---|---|---|---|
| 1.9 | 1.83, 1.79 / 3, 1 / 0, 11.3, 17.8 and 0, 27.1, 33.5 / 0 % | **1.86** / 1 (2) / 0.0, 0.3, 1.5 / 0 % | 2.1, 0.0 / 1.1 | 30.9, 7.2 / 30.9 | 4 (3, 2) and 5 (3, 3) / 4 (2, 3) |
| 2.6 | 2.33 / 208 / 34.9, 87.9, 94.2 / 28.9 % | **2.57** / 3 (6) / 0.0, 0.3, 2.0 / 0 % | 7.2 / 1.1 | 11.4 / 28.8 | 3 (2, 2) / 37 (35, 3) |
| 3.75 | 3.38 / 302 / 36.4, 88.8, 94.5 / 30.0 % | **3.74** / 1 (1) / 0.0, 1.5, 3.0 / 0 % | 9.3 / 1.1 | 12.4 / 30.8 | 5 (3, 3) / 33 (31, 2) |
| 7.5, run 1 | 6.77 / 595 / 42.1, 91.4, 97.0 / 33.7 % | **7.36** / 12 (20) / 0.0, 4.0, 6.5 / 0 % | 16.5 / 2.1 | 21.7 / 30.9 | 54 (53, 2) / 211 (177, 6) |
| 7.5, run 2 | 6.77 to 6.78 / 600 to 605 / 42.0 to 45.1, 91.7 to 94.3, 96.9 to 99.4 / 33.7 to 36.4 % (four runs) | **7.35** / 11 (19) / 0.0, 4.0, 6.3 / 0 % | 16.5 to 19.6 / 3.1 | 23.8 to 26.9 / 29.9 | 34 to 70 / 205 (192, 4) |
| 10, run 1 (not in 0169) | | 9.50 / 57 (72) / 0.1, 8.8, 12.2 / 0 % | | / 10.4 | 372 (244, 25) |
| 10, run 2 | | 9.70 / 15 (56) / 0.1, 5.4, 7.9 / 0 % | | / 35.0 | 367 (230, 9) |
| 12.5, run 1 (not in 0169) | | 11.79 / 1 (92) / 0.3, 7.5, 9.8 / 0 % | | / 9.3 | 550 (285, 12) |
| 12.5, run 2 | | 11.47 / 475 (475) / 5.7, 42.7, 47.5 / 0 % | | / 20.6 | 577 (222, **100**) |
| 15 | 13.16 / 1,487 / 75.4, 115.3, 119.7 / 67.5 % | 13.56 / 945 (1,067) / 40.7, 79.9, 84.7 / 28.8 % | 34.1 / 19.6 | 43.4 / 27.8 | 490 (61, 100) / 636 (186, **100**) |
| 25 | 21.55 / 2,581 / 96.7, 131.3, 134.5 / 98.1 % | 21.88 / 2,527 (2,476) / 82.1, 115.7, 118.3 / 79.4 % | 81.6 / 45.4 | 95.0 / 65.0 | 316 (26, 100) / 565 (69, **100**) |

No whole index rebuild in any of the 18 rows (12 save-only, 2 mixed, 4 held; 0169: 0 of 20), read-back 0 missing and 0 leaks in every row. A job that gave up at 100 losses is counted as a failure and ran again; I did not look for dead jobs in the live rows' queue. Catch-ups applied and current (for example 2,915 and 5,350 in the first 7.5 a second row) are in `scripts/load/results/0171/tables-0171.md`. The acknowledged rate is under the target from 10 a second up for the reason 0169 saw (saves slow down when the worker is behind, and the harness pacing is per writer); I did not look into it further. The "ingest reruns" are higher than 0169 at every rate where 0169 had few: with the refresh no longer holding the lane the ingest runs and meets the writers (section 7).

Queue (jobs queued) from the first save, every 15 s, for the rows that matter: 7.5 a second 1, 1, 19, 1, 19, 1, 20, 1 (the jobs that gather during a 5 s refresh run, gone at the next poll); 12.5 a second run 2 2, 2, 20, 2, 28, 111, 237, 360, 475; 15 a second 1, 1, 177, 355, 534, 711, 890, 1,067; 25 a second 23, 334, 664, 973, 1,304, 1,614, 1,946, 2,255. The other rows are in the tables file.

## 2. Per refresh job: lane time, lost commits, re-planned packs, model calls

Lane time is lease to done or requeue of the queue-table trigger log (the 0169 pitfall: the accounting file loses jobs that overlap idle polls), summed over a job's leases. Lost commits, re-planned packs, passes and model calls are from one line a `PackBuilder::refresh_keys` call (local patch): lost commits are the head moves the commit met (re-pins), re-planned are the keys planned again at a new head, model calls are summary calls. Every refresh call succeeded (no head-moved failure of a refresh in any row).

| row | refresh jobs | lane time each (s) | lost commits each | re-planned packs each | model calls each | model calls total | older jobs a refresh passed |
|---|---|---|---|---|---|---|---|
| 1.9 | 5 | 1.6, 1.6, 1.7, 1.8, 0.1 | 1, 1, 1, 1, 0 | all 0 | 94, 104, 106, 105, 8 | 417 | 0 |
| 2.6 | 5 | 2.0, 2.1, 2.3, 2.3, 0.2 | 1, 1, 1, 1, 0 | all 0 | 125, 119, 129, 131, 10 | 514 | 0 |
| 3.75 | 5 | 2.6, 3.1, 2.7, 2.9, 0.2 | 1, 1, 1, 1, 0 | all 0 | 168, 174, 166, 174, 17 | 699 | 0 |
| 7.5 run 1 | 5 | 5.1, 4.4, 4.5, 4.2, 0.8 | 1, 1, 1, 1, 0 | all 0 | 276, 254, 249, 257, 27 | 1,063 | 0 |
| 7.5 run 2 | 5 | 5.3, 4.6, 4.8, 5.1, 0.8 | 1, 1, 1, 0, 0 | all 0 | 278, 252, 254, 248, 26 | 1,058 | 0 |
| 10 run 1 | 4 | 6.8, 5.4, 5.7, 3.9 | 1, 1, 1, 0 | all 0 | 298, 317, 300, 302 | 1,217 | 0 |
| 10 run 2 | 5 | 6.3, 4.8, 5.6, 5.2, 0.8 | 1, 1, 1, 0, 0 | all 0 | 296, 315, 294, 302, 32 | 1,239 | 0 |
| 12.5 run 1 | 4 | 8.8, 5.3, 6.9, 4.2 | 1, 1, 1, 0 | all 0 | 350, 326, 358, 300 | 1,334 | 0 |
| 12.5 run 2 | 3 | 6.2, 6.1, 7.1 | 2, 1, 0 | all 0 | 349, 315, 388 | 1,052 | 0 |
| 15 | 3 | 8.3, 5.3, 6.4 | 3, 1, 0 | all 0 | 355, 161, 402 | 918 | 12 (the second) |
| 25 | 5 | 5.3, 0.8, 4.2, 0.8, 16.9 | 1, 0, 2, 0, 0 | all 0 | 86, 0, 39, 0, 404 | 529 | 3,011 (second to fourth) |

0169's refresh at 7.5 a second: 96.7 to 99.1 s the first job, 10 to 11 head losses with the whole plan done again each time, 3,126 summary calls and no pack written yet when the writers stopped. Now: one planning pass and 5 s. The model calls of a row are close to the packs written (every refresh rebuilds the packs its covered saves made stale: 250 to 400 of the tenant's 404 packs per 30 s refresh from 7.5 a second up, so past about 4 saves a second a refresh rebuilds most packs and its cost stops growing with the rate). The last short refresh of a row (0.1 to 0.8 s, 8 to 32 calls) is the one the last ingest groups queued.

## 3. Pack freshness

For every pack a refresh wrote, the time it was written minus the earliest save time of a commit that made it stale (0166 / 0169 definition).

| row | packs | refreshes | p50 / p95 / max (s) | share over 60 s |
|---|---|---|---|---|
| 1.9 | 417 | 5 | 18.8 / 31.6 / 32.2 | 0 % |
| 2.6 | 514 | 5 | 19.8 / 32.1 / 32.2 | 0 % |
| 3.75 | 699 | 5 | 20.3 / 32.3 / 32.9 | 0 % |
| 7.5 run 1, 2 | 1,063, 1,058 | 5, 5 | 23.0 / 33.2 / 33.4 and 22.8 / 33.5 / 33.5 | 0 % |
| 10 run 1, 2 | 1,217, 1,243 | 4, 5 | 25.7 / 39.0 / 41.2 and 24.2 / 33.6 / 36.4 | 0 % |
| 12.5 run 1, 2 | 1,334, 1,052 | 4, 3 | 27.4 / 38.1 / 39.7 and 30.8 / **78.7 / 80.6** | 0 % and 27.7 % |
| 15 | 918 | 3 | 72.4 / 109.5 / 112.2 | 59.5 % |
| 25 | 540 | 5 | 167.0 / 176.2 / 176.2 | 83.3 % |
| 15, 60 s, statement log | 702 | 2 | 30.9 / 45.1 / 45.1 | 0 % |

The refreshes of the keeping-up rows are leased on the 30 s beat (7.5 a second: 30.0, 60.1, 90.3, 120.4 s after the first save) and run 4 to 9 s, so the oldest save in a pack is 33 to 41 s old when its pack is written. Where the bound failed it failed because the lane was busy when the refresh fell due: in the second 12.5 a second run the third refresh was enqueued at 60.0 s after the first save, due at about 90 s and leased at 135.9 s, after an ingest job that lost the head 100 times and the backlog it left (queue 111 to 475 from 77 s on); at 15 and 25 a second the lane is in ingest groups the whole time (lane busy 98.7 and 99.9 percent). At 15 a second the second refresh was enqueued at 38.4 s after the first save, due at about 68 s, leased at 102.2 s (it passed 12 older jobs but waited behind running ones); at 25 a second the fifth was enqueued at 73.5 s, due at about 103 s, and leased at 170.4 s after the ingest queue was empty, passing no job (the lane ran 20-source ingest groups of 17 s each in between). Why 0168's promotion did not act at 25 a second I did not find: in the held backlog it did (section 4), and the log of that row does not say.

## 4. Held backlog (1,260 saves, 30 planted pairs, 2,520 jobs), delay 30 s, two runs each

Worker held while the 8 writers save, then released at one lane, `KO_JOB_POLL_SECS=1`, as 0166 and 0169.

| row | claims stored (s) | packs fresh (s) | saves a second by claims | refresh jobs: lane time each (s), model calls each | refresh leased after it was enqueued (s), older jobs passed | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) | failed or dead, head-moved |
|---|---|---|---|---|---|---|---|---|---|---|
| 0169 d30a, d30b (latency 0) | 29.9, 27.9 | 37.1, 38.2 | 42.1, 45.2 | 1: 6.3, 7.2; 462 | about 30 (at the end, 0 passed) | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |
| **d30a, d30b** | **26.8, 25.7** | 39.1, 39.1 | 47.0, 49.0 | 1: 5.8, 5.6; 462 | 30.4, 30.0 (0 passed) | 0 / 1,260 | 0 | 30 / 30 | 11,199 / 11,199 | 0, 0 |
| 0169 l30a, l30b (0.2 s) | 222.8, 221.8 | 243.4, 240.4 | 5.66, 5.68 | 1: 20.2, 19.4 | **89 (59 s after due), 0 of 1 ahead** | 0 / 1,260 | 0 | 30 / 30 | 11,199 | 0, 0 |
| **l30a** | **244.0** | 259.4 | 5.16 | 3: 12.7, 13.2, 12.7; 383, 378, 355 | **30.4, 31.0, 30.7; passed 872, 396, 0** | 0 / 1,260 | 0 | 30 / 30 | 11,199 / 11,199 | 0, 0 |
| **l30b** | **263.4** | 295.3 | 4.78 | 4: 12.6, 13.5, 13.2, 1.2; 371, 387, 370, 10 | **30.0, 30.3, 30.8, 30.6; passed 880, 439, 15, 0** | 0 / 1,260 | 0 | 30 / 30 | 11,199 / 11,199 | 0, 0 |

**The refresh is now leased when due at 0.2 s.** 30.0 to 31.0 s after it is enqueued (the delay), ahead of the older jobs, in all seven refreshes of both rows. The reason 0169 gave (`now` fixed per drain pass) was right and 0170's pass clock fixed it. What it costs: at 0.2 s the backlog now has 3 to 4 refreshes instead of one, each rebuilding about 380 packs for 12.6 to 13.5 s of the lane, so the claims are stored later than in 0169 (244.0 and 263.4 s against 222.8 and 221.8) and the whole row ends later (259.4 and 295.3 s against 243.4 and 240.4); summary calls 1,116 and 1,138 against 462. Pack freshness (from the save): p50 226.4 and 230.6 s, p95 267.1 and 272.0, max 267.5 and 299.9, 100 percent over 60 s (0169: p50 254 to 256 s, max 257 s, 100 percent). Better at p50 by about 25 s and worse at the tail. The 60 s bound cannot hold in this row whatever the refresh does: a pack cannot be fresher than the claims in it, and the claims are stored 200 to 260 s after their saves (claims lag p50 196.6 and 202.0 s, max 250.3 and 257.1 s). What the refresh now does is the part ADR 0018 promises: each refresh finishes about 43 s after it is enqueued (30 s delay plus 13 s run), counted from the claims it covers. At latency 0 the row is as 0169 (claims 26.8 and 25.7 s against 29.9 and 27.9; the refresh at 49.7 and 49.3 s after the first save, 30 s after it was enqueued by the first ingest job, no older job left to pass; freshness p50 52.5 and 52.2 s, max 53.6 and 53.2 s, 0 percent over 60 s).

Model calls a save (stub counts over the level, extraction, conflict, summary, memory; this is the 0169 column, now read from the stub's samples cut at the harness's reset): d30 0.07, 1.00, 0.37, 1.00; l30 0.07, 1.00, 0.89 to 0.90, 1.00. The extra summary calls of l30 are the repeated refreshes. Lane cost of a save at 0.2 s is about 190 ms (244 s for 1,260 saves) against 20 ms at latency 0, so a model at 0.2 s a call puts the keep-up limit near 5 saves a second before any head race (computed from this row, not measured live).

## 5. Packs behind, in the live rows

(a) **When written.** From the commits table: for each pack version a refresh wrote, (seq of the commit that wrote it) minus 1 minus (seq of the commit named by its `built_from`) = commits between `built_from` and the head it was committed on (`behind171.py`). A refresh whose commit lost the head race to saves writes the packs it planned at the first head with that head as `built_from` (0170: additions do not force a re-plan), so they are behind by the saves that landed during the pass.

| row | packs written | written behind | gap p50 / p95 / max (commits) | refresh commits |
|---|---|---|---|---|
| 1.9 | 417 | 409 | 2 / 2 / 2 | 5 |
| 2.6 | 514 | 504 | 2 / 3 / 3 | 5 |
| 3.75 | 699 | 682 | 4 / 5 / 5 | 5 |
| 7.5 run 1, 2 | 1,063, 1,058 | 1,036, 784 | 9 / 12 / 12 and 8 / 11 / 11 | 5, 5 |
| 10 run 1, 2 | 1,217, 1,239 | 915, 905 | 15 / 18 / 18 and 14 / 16 / 16 | 4, 5 |
| 12.5 run 1, 2 | 1,334, 1,052 | 1,034, 664 | 20 / 21 / 21 and 14 / 19 / 19 | 4, 3 |
| 15 | 918 | 516 | 25 / 33 / 33 | 3 |
| 25 | 529 | 125 | 0 / 30 / 30 | 3 |
| mixed 7.5, 12.5 | 517, 471 | 261, 96 | 44 / 44 / 44 and 0 / 49 / 49 | 2, 2 |

A gap of 9 commits at 7.5 saves a second is the 1 to 2 s of the planning and the summaries; the biggest gap anywhere is 49 commits (the mixed row at 12.5, where the head moves about 26 commits a second).

(b) **Behind at the end.** For the latest version of each pack: does the selection the builder would make now (active claims of the pack's target, belief at least 0.2, best 40, no confidential claim for the open profile; `behind171_end.sql`, written from `crates/packs` `PackConfig`) differ from what the pack cites in a way that matters (a cited claim no longer eligible, or an uncited eligible one would be selected: room left, or belief above the lowest cited). Ties between equal beliefs are not counted. Read after the row's idle wait and the 90 s tail (so 90 s or more after the last save). **0 behind of 404 packs in every row:** 1.9, 2.6, 3.75, 7.5 (two), 10 (two), 12.5 (two), 15, 25, both mixed rows; `r15log` too, read at the end of its idle wait (about 15 s after the load). Positive control: with the citations of 5 node packs emptied inside a rolled-back transaction the same SQL reports those 5 and no others. So the next refresh did catch up every pack written behind, including those at 25 a second where the refreshes were 70 to 100 s late; the check does not test claims that were saved and never refreshed because no refresh was queued (every row ended with the queue empty).

The first version of this check counted any claim after `built_from` and reported 9 packs behind at the end of the first 7.5 a second row; they were packs already at the 40-claim cap, or claims confidential for the open profile, not behind packs. I replaced it before any other row was read.

## 6. Mixed row

8 chat writers (an ask and a save each) paced in all at the rate in the name, beside 8 ask clients as fast as they go, 60 s, from the same tenant. Two rows, because the highest keep-up rate of the save-only rows (12.5) does not keep up when asks and thread commits share the head.

| row | saves a second acked | asks a second, p50 / p95 (s), errors | queue at end of load (peak) | claims stored after load (s) | claims lag p50 / p95 / max (s) | pack freshness p50 / p95 / max (s), share over 60 s | ingest reruns (jobs, worst) |
|---|---|---|---|---|---|---|---|
| 0169, 1.9 | 1.70 | 26.1; 0.300 / 0.410; 0 | 62 (99) | 3.1 | 0.8 / 30.5 / 33.5 | 38.7 / 63.0 / 63.0, 10.2 % | 8 (6, 2) |
| **7.5** (6.67 acked) | 6.67 | 22.1; 0.351 / 0.497; 0 | 19 (325) | 3.1 | 2.1 / 25.5 / 28.5 | 26.6 / 40.0 / 40.0, 0 % | 182 (57, 32) |
| **12.5** (10.9 acked) | 10.9 | 20.5; 0.371 / 0.576; 0 | **966** (1,148) | 11.3 | 33.7 / 53.9 / 56.4 | 56.1 / 70.8 / 71.3, 38.0 % | 105 (7, 62) |

The mixed row keeps up at 6.7 saves a second and not at 10.9. The chat half of a save (ask, p50 0.093 s) is as fast as in 0169; the ask clients' p50 0.35 to 0.37 s against 0.30 s. At 10.9 saves a second the API commits about 26 times a second (from the commit log: 10.8 saves, 10.8 chat turns, 4.0 thread summaries, 0.5 new threads a second) where the save-only rows have 1 commit a save, and an ingest attempt that took 0.19 s in the save-only rows takes 0.59 s (p50 of a lost attempt) beside the asks: 105 reruns in 7 jobs, one job 62 times. The highest keep-up rate of the mixed row is between 6.7 and 10.9 saves a second; I did not look for it.

## 7. The next limit: ingest jobs losing the head race

### Who moves the head

The saves, and only the saves. In the one statement-logged row (`r15log`, 15 a second target, 60 s, 853 saves, 13.8 a second acknowledged, 400 reruns in 208 jobs, one job gave up at 100) I took the stretch of the job that lost the head 100 times (16.2 s, 100 lost attempts) and read every `INSERT INTO commits` of it from the log: **212 commits, all `save chat capture`** (13.1 a second). Not one commit by the job, by a Remember group or by the pack refresh. The tenant has one lane, so another job kind or the refresh cannot commit while an ingest job runs; they can only be the reason the lane is busy (the refresh holds it 4 to 9 s every 30 s). In the second stretch I read (31 lost attempts, 5.4 s) the same: 72 saves, and the one `extract knowledge from 20 source(s)` commit of the job that finally won. The job's first commit is the one that loses: it is pinned to the head read at the start of the attempt, and the attempt reads, calls the model and only then commits. In the mixed row the movers also include the API's chat turn, thread summary and thread creation commits (section 6). At the other rates the commit log of each row shows the same shape: save-only commits from the API (11.7 a second in the 12.5 row, 13.5 in the 15 row) and the job's own commits (`extract knowledge`, `recompute claim beliefs`, `mark sources ingested`).

### Where it starts

| row | reruns (jobs, worst a job) | jobs that gave up at 100 | a lost attempt p50 / p95 (s) | lane time in lost attempts (sum of gaps, a lower bound) |
|---|---|---|---|---|
| 7.5 (two) | 211 (177, 6), 205 (192, 4) | 0 | 0.05 and 0.16 / 0.18 and 0.20 | 3.0, 1.9 s |
| 10 (two) | 372 (244, 25), 367 (230, 9) | 0 | 0.19 and 0.05 / 0.33 and 0.23 | 22.7, 12.0 s |
| 12.5 (two) | 550 (285, 12), 578 (222, **100**) | 0, 1 | 0.06 and 0.17 / 0.39 and 0.21 | 30.7, 55.7 s |
| 15 | 638 (186, **100**) | 2 | 0.19 / 0.25 | 77.0 s of 140 s lane busy |
| 25 | 569 (69, **100**) | 4 | 0.23 / 0.34 | 102.4 s of 168 s |
| 15, statement log | 401 (208, 100) | 1 | 0.15 / 0.20 | 24.2 s of 68.7 s |

It starts at about 7.5 a second (one rerun for every 4 saves) and the worker still keeps up there, because an attempt is short (0.05 to 0.2 s) and the lane has room. From 12.5 a second a job can lose 12 or 100 times in a row and one run of it took the lane 16 s; at 15 a second more than half of the lane's busy time is lost attempts. The measure is the gaps between a job's consecutive lost-attempt log lines, so the first attempt of each job is not in it: it is a lower bound (638 reruns at the p50 of 0.19 s would be 119 s at 15 a second).

### How much work a rerun repeats

From the statement-logged stretch of 100 lost attempts: **449 statements and 33 ms inside Postgres per lost attempt, 160 ms wall** (107 node reads, 94 and 65 edge reads, 56 head reads, 39 claim-by-property reads, 42 usage inserts); the second stretch gave 469 statements and 35 ms. From the stub's counters sampled every 2 s over the same 16 s: **about one extraction call and about 20 of the `conflict` kind a lost attempt** (extraction 601 to 687 and conflict 848 to 2,588 between two stub samples 14 s apart, about 86 attempts at 0.16 s): the group was a big one (up to 20 sources), and the conflict-kind calls are made per claim of the group before the group's first commit. Over a whole row: conflict-kind calls a save 1.00 with no reruns (the held rows), and 1.68 (7.5), 3.05 (10), 2.69 (12.5), 5.53 (15), 3.60 (25) in the live rows; extra calls a rerun 2.9, 6.4, 4.4, 11.8 and 12.2: **at 15 a second 7,500 of the 9,150 conflict-kind calls of the row are repeats**, and they grow with the size of the group (a rerun repeats a whole group). With a stub at 0 s this costs lane time only; with a model of 0.2 s a call (the held rows) each lost attempt would cost a call chain of the same length, and I did not run a live row at 0.2 s.

### What would remove it, with the time each would save (estimates from the numbers above, none tried)

1. **Commit after a check of what the job read, not "the head did not move" (the 0170 re-pin applied to ingest).** On `HeadMoved` the job reads the commits between, and when none of them changed a node the extraction read (a save adds a Source, a Turn and a Thread; the ingest listed claims and entities) it commits the same result pinned to the new head, without a new read or a model call. 0170 did this for the refresh and the cost of a loss became 0 to 3 commits a refresh. For ingest it would save all the lost-attempt time: 77 to 119 s of 140 s lane busy at 15 a second, at least 102 s of 168 s at 25 a second, 56 s of 122 s in the failed 12.5 run; 7,500 model calls at 15 a second; and the lane at 15 a second would be at about half its busy share, which should move the keep-up limit above 15 a second (not shown). This is also the only fix that survives a real model: the window between the pin and the commit holds the model call, and at 15 saves a second a window of 1 s holds 15 saves on average, so no attempt would ever commit.
2. **Do not let a job that keeps losing hold the lane** (smaller groups after a loss, or give the lane back to the refresh when the job has lost 10 times). Saves: at 15 a second the second refresh was 33.8 s late and at 25 a second the fifth 67 s late because jobs of 16 to 25 s held the lane; about that much freshness in the rows past keep-up. It moves nothing in the rows that keep up and is covered by 1.
3. **Raise the 100-loss limit or back it off:** a job that gives up is counted a failure and queued again; four did at 25 a second. Not a saving by itself.

## 8. What I would do next, in order

1. The ingest re-pin above. It is the whole gap between 10 (12.5 in one run) and the next target, and it is the only change that moves the 15 and 25 a second rows: lane time in lost attempts is 55 to 85 percent of the busy lane at 15 a second.
2. A live row with the stub at 0.2 s a call (the saves per second the lane can do is then about 5, from the held rows: 190 ms a save, where the 0.58 worker commits, the 1.00 conflict call and the 1.00 memory call a save are the cost). Without it the keep-up figures above are for a model that answers at once. A refresh at 0.2 s holds the lane 13 s for 380 packs (the held rows), so at 7.5 a second and above the refresh alone would take 43 percent of the lane (computed, not measured).
3. A refresh that rebuilds only packs whose cited claims changed: at 7.5 a second a refresh makes 250 to 280 summary calls every 30 s for 404 packs and keeps 1,060 calls in 120 s. At a model price that is the largest bill left; at stub latency it is small. No lane time saved at latency 0 (4 to 9 s a refresh).

## What was not measured

- Any live row with model latency (all live rows are at 0 s; the held rows at 0.2 s show the lane cost a save).
- 32 writers, restart rows, a delay other than 30 s, the 0154 time account of a refresh job (the accounting file loses jobs that overlap idle polls; lane times are from the queue log).
- Where in the ingest attempt the 160 ms go beyond the statement counts, and which of the job's own steps repeat what (the logged stretch contains no commit of the job, so the failing commit is the first one it makes, but I did not read the ingest code path to the line).
- Why 0168's promotion did not lease the fifth refresh of the 25 a second row when due (section 3).
- Why the acknowledged save rate is under the target from 10 a second up.
- The `tantivy::indexer::segment_manager` warnings (`couldn't find segment in SegmentManager`) that the server logs show in the rows; I did not look at them (0 whole rebuilds, no read-back misses).
- The highest keep-up rate between 10 and 15 (12.5 is one in two) and in the mixed row (between 6.7 and 10.9 saves a second).
- The end-state packs-behind check is the builder's selection rule written in SQL, not a call of the builder, and ties between equal beliefs are not counted; the written-behind gap is in commits, not seconds.
- A packs check 90 s after the writers stopped for `r15log` (about 15 s after).

## What went wrong

- The first end-state check for packs behind was wrong (an upper bound); replaced and checked with a positive control (section 5).
- The held table's model-call column read zeros again: the harness resets the stub counters at the start of the level and after it, and the stub's samples hold a first piece (the seed's leftover refresh makes 4,267 summary calls before the level) and the level's piece. `heldtable171.py` now cuts the samples where a counter falls and takes the last piece.
- I stopped the row driver once (after the 25 a second row started, which ran to the end) to reorder the remaining rows; no row was cut short. `r15log` had no 90 s tail wait.
- A checkpoint commit (`bba5c08`) was made by someone else while I worked; it holds my owned files only, no product code.
- Statement logging: one row (`r15log`, 60 s, 853 saves). The shared Postgres log (`/var/tmp/ko-pg/log`) was 26,470 bytes when I started and 35,358 just before the row; **it grew by 712,743,947 bytes in that row** (to 712,780,071) and I left it, as 0169 did. Statement logging was reset on the database (`ALTER DATABASE .. RESET`) and checked off afterwards (no database-level settings remain). The row kept only its tail (`r15log.pglog.gz`, 34 MB, not kept in the repository).

## Deviations from the spec

- Step 1: rows at 10 (twice) and 12.5 (twice) were added to find the highest rate that keeps up, because 7.5 and 15 bracket it; the second run of "the highest rate that keeps up" is both. 7.5 has two runs as asked, 15 and 25 one.
- Step 4: the mixed row was run at 12.5 (the highest keep-up rate of the save-only rows) and at 7.5, because 12.5 does not keep up in the mixed row.
- Step 6: "packs still behind 90 s after the writers stop" is the end-state check of section 5(b); the `r15log` row was read earlier.
- A tail wait (`after_load_s` of a `settle` level in `run_matrix.py`) and per-refresh accounting lines (`.refresh` files) were added to the harness.

## Files kept

`spikes/0171-load/`: `port.py` (0169's accounting patch ported to `3d831e3` plus the pack-refresh lines: lost commits, passes, re-planned keys, summary calls), `spike_acct.rs`, `proto.patch` (the applied patch as a diff), `restore.sh`, `dbsnap.sh`, `prewarm.sql`, `jobtrig.sql`, `run_seed.sh`, `run_row.sh` (also writes the commit log, the pack-behind JSON and the starting commit seq), `run_live.sh`, `run_all.sh`, `batch.sh`, `thread_cpu.py`. `scripts/load/`: `plans171.py`, `plan_seed171.json`, `plan_fixed171.json`, `plan_live171_{rate,mixed}.json` (the plan files are written by `plans171.py` per row; the kept ones are the last row's), `live171.py`, `table171.py`, `table171b.py` (refresh jobs and packs behind), `heldtable171.py` (the model-call column fixed), `refresh171.py`, `behind171.py` and `behind171_end.sql`, `race171.py`, `attempts171.py` (the statement-logged stretch), `fresh171.py`, `pglog171.py`, `summ171.sh`; `run_matrix.py` (the tail wait). Results `scripts/load/results/0171/`: per row the level record, queue every 5 s, refresh lines, the packs-behind JSON, the stub samples, the analysis JSON; `tables-0171.md` (every table of this report), `attempts-r15log.txt`. About 1.8 MB.
