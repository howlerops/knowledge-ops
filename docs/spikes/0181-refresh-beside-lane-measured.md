# Spike 0181: what running the pack refresh beside the lane buys, costs, and whether it is correct

Measured 2026-12-09 by worker `sonnet-0181` on the same 4 vCPU, 16 GB shared machine as 0171 to 0178, through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), server defaults (limiter `KO_MODEL_MAX_CONCURRENCY` 8, pack refresh delay 30 s, job poll 5 s for the live rows and 1 s for the held rows, one process, one lane). Nothing of mine built or ran beside a timed row.

Two release binaries, both built in this session with `CARGO_INCREMENTAL=0`, same compiler, identical `Cargo.lock`:

- **old**: `git archive 528dbcc` into `/var/tmp/ko-load181/old` (before specs 0179 and 0180), 0177's accounting patch (`spikes/0177-load/port.py`, applied unchanged, no duplicate-definition problem this time), its own target directory.
- **new**: the working tree at `78053fe` (0179 and 0180 landed) with the accounting patch ported to it (`spikes/0181-load/port.py`, `spike_acct.rs`; see "Porting the accounting patch"), built in the shared `target/`. Old and new differ by two specs, so a difference below is "0179 plus 0180", not 0180 alone; I did not build a 0179-only binary.

One tenant was seeded once with the new binary (10,000 records, 26,714 commits, 128 people) and restored from the same snapshot (Postgres template database plus the data and index directories) before every row, so both binaries start from byte-identical data. The schema is the same in both commits (no migration between them). Rows ran one after the other, old and new alternating where a pair was run (the order is in "Row order"). All comparisons are inside this session. The session is a slow one (the 0178 factor): the old binary's held backlog at latency 0 is 64 ms a save to claims stored here, 60 in 0178's slow session and 25 in 0174's.

The row names: `s75`, `s10`, `s15` save-only at 7.5, 10 and 15 saves a second (8 writers, open-loop paced, 120 s plus 2 s warm-up, stub at 0.2 s a model call from the start of the window, tail of 75 s after the writers stop); `x75` mixed (8 chat writers, save and Remember, plus 8 ask clients) at 7.5 a second, latency 0; `y375` the same at 3.75 a second and 0.2 s; `h0`, `hl` the held backlog (1,260 saves: 150 captures a writer plus 30 contradicting pairs, the worker held until the end of the level) at latency 0 and 0.2 s; `e10`, `e11`, `e12` erasure rows (a `s10` row with an erase call in it); `l8`, `l16`, `l32` the new binary at 0.2 s and 10 a second with the limiter at 8, 16, 32. A suffix `old` or `new` and a number.

## The answer in plain words

**At 0.2 s a model call the refresh beside the lane is what keeps ADR 0018's 60 second bound at 7.5 saves a second and moves the knee, and it costs the lane's own jobs up to 33 percent more time a save (one pair minus 5 percent). At model latency 0 it buys little. Neither binary is near 50 saves a second.**

| | old (`528dbcc`) | new (0179 + 0180) |
|---|---|---|
| save-only 7.5 a second, 0.2 s (one pair) | does not keep up: 295 jobs queued when the writers stop, claims stored 32.7 s after, packs fresh 49 s after, pack freshness p95 91.5 s, 58 % of packs over 60 s | keeps up: 1 job queued, claims stored 1.1 s after, packs fresh 36.8 s after, freshness p95 43.7 s, **0 % over 60 s** |
| save-only 10 a second, 0.2 s | claims stored after the writers stop 107 and 61 s (two rows), packs over 60 s 70 and 54 % | 54, 21 and 5 s (three rows: `s10_new_1`, `s10_new_2`, `l8_new_1`), packs over 60 s 72, 6 and 0 % |
| save-only 15 a second, 0.2 s (one pair) | claims stored 268 s after the writers stop, 94 % of packs over 60 s | 140 s, 97 % over 60 s (the lane is saturated in both; the bound is broken in both) |
| mixed 3.75 a second, 0.2 s (one pair) | claims lag p95 47.6 s, pack freshness p95 83.7 s, 46 % over 60 s, ask p50 / p95 1.07 / 1.28 s | claims lag p95 21.7 s, freshness p95 53.9 s, **0 % over 60 s**, ask 1.08 / 1.39 s |
| mixed 7.5 a second, latency 0 (one pair) | saturated (queue 1,150 at the end), claims lag p95 88.5 s, 75 % over 60 s, ask 1.14 / 1.68 s | saturated (917), claims lag p95 76.3 s, 63 % over 60 s, ask 1.15 / 1.85 s |
| held backlog, latency 0, time to claims stored a save (two rows each) | 63.7 and 64.7 ms; packs fresh 87.2 and 85.1 s after the save start | 61.7 and 58.0 ms; packs fresh 76.7 and 73.5 s |
| held backlog, 0.2 s (one row each) | 277 ms a save to claims stored; packs fresh 308 s | 220 ms a save (-21 %); 289 s |
| lane ms a save, ingest group + Remember + Tick (save-only 10 a second, 0.2 s, rows `s10_*_2`) | 138 | 167 (+21 %), the refresh's 62 ms a save (old) and 78 (new) is beside it now |
| refresh lease minus its due time (mean / max over the save-only and mixed rows) | 6 to 16 s mean, 12 to 40 s max | 0.2 to 1.1 s mean, 0.8 to 5.1 s max |
| every acknowledged save readable, leaks, failed or dead jobs | 0 missing, 0 leaks, 0 | 0 missing, 0 leaks, 0 failed or dead, no refresh left without a successor |

What I would stand behind:

1. **The lease no longer waits for the lane.** A refresh is leased within about a second of being due (mean 0.2 to 1.1 s, worst 5.1 s) where the old binary leased it 6 to 16 s late on average and up to 40 s late. That is 0179 and 0180 doing what they were built for. Most refresh jobs of the new rows ran at least partly while a lane job was leased (4 of 5, 5 of 6, 4 of 5 and 8 of 9 in the save-only rows `s75`, `s10_1`, `s10_2`, `s15`; see the "beside a lane job" column), not all.
2. **It decides the 60 second bound where the lane keeps up.** At 7.5 saves a second, 0.2 s (one pair) and at 3.75 a second mixed (one pair) the old binary breaks the bound for 58 and 46 percent of packs and the new binary for none. At 10 a second, which is the knee of one lane at 0.2 s, the rows scatter so much between runs (claims stored after the writers stop 5 to 54 s on three identical new rows, 61 and 107 s on two old rows) that I can say the direction (new is ahead in every pair, whichever of the old or the new rows are paired) but not the size.
3. **Where the lane is saturated it still buys about two times in drain time** (15 a second: 268 against 140 s; held backlog at 0.2 s: 277 against 220 ms a save), not more, because the refresh's time was only a third of the lane.
4. **It does not make the lane faster; it makes it slower per save.** The ingest groups take between 5 percent less and 33 percent more time a save (the pairs: +11, +14, +21, -5, +32, +33, +13, +4) with a refresh running beside them (table "Lane"), and the whole lane time a save, refresh included, falls only 13 to 28 percent where the machine has room (save-only rows) and not at all in the mixed 7.5 a second row at latency 0, where server plus Postgres already use about three of four cores. I could not separate the cause: the limiter wait a job does not rise consistently (208 to 150, 213 to 247, 236 to 233, 270 to 314 ms in the four pairs), so CPU and Postgres contention are the more likely part (an estimate, not measured: no per-thread CPU split was taken during these rows).
5. **Nothing was lost.** No missing save, no leak, no failed or dead job, no refresh that went to back-off without a successor, in any of the 26 measured rows (server logs were not kept per row, so I did not check them for error lines). The packs were fresh within the bound after the writers stopped in every row that keeps up, and the end-state check (a pack differing from what the builder would select now) found 0 behind in the save-only rows and the same 64 of 464 in every held row (old and new alike: it is the planted pairs).
6. **A product bug, found by the erasure rows and present in both binaries: an erase request does not complete under 10 saves a second.** See "Bug found".

## Bug found (present in old and new): erasure starves under sustained saves

`POST /v1/people/{id}/erase` and `DELETE /v1/sources/{id}` answer `409 head_moved` ("the branch changed; retry") when the commit that writes the erasure loses the head to another writer, and neither retries inside the call. At 10 saves a second each attempt (about 0.5 to 0.9 s of reads and shredding before its commit) loses the head to a save or a lane job:

- **Person erase, a client that asks again every 0.25 s for up to 40 times** (`e10_new_1`, `e10_new_2` (new) and `e10_old_1` (old); `e10_new_1` asked once and was refused at once): 40 of 40 answers were 409 over 33 to 35 s on both binaries. On the old binary no source of the person was erased (no erasure commit at all); on the new one exactly one source of the person was erased (one erasure commit), and the 36 claims from saves acknowledged before the call (45 on the old row) stayed active, cited by 70 latest packs (86 on the old row). The key of a source is shredded before its commit, so each failed attempt can leave a source unreadable whose claims are still active and still cited by packs until a later attempt lands. No `Settle` was queued and no purge ran.
- **Source erase** (`e11_new_1`, `e11_old_1`): the same call for one source needed 39 attempts (20.6 s) on the new binary for the person's oldest source (a seeded one, cited by a pack) and 1 attempt for the newest (a save still in the queue, no claims); on the old binary 11 attempts (6.0 s) and 6 (3.2 s). One row each, so I do not read the difference between binaries as a difference.

The code is `ko_graph::Graph::erase_source_for` (`crates/graph/src/sources.rs`): it resolves the head, reads, shreds the key, and commits pinned to that head with no re-pin. The job paths re-pin (specs 0172 and 0176); the API path does not. This is not caused by 0179 or 0180 (the old binary does it too) and is not made worse by them that I can measure; it shows now because these rows are the first to erase under sustained writes. A fix is a bounded re-pin (or retry on `HeadMoved`) in `erase_source_for` and in the person loop, with the key shredded only once the commit has landed or the write is known to be retried. I did not change product code.

Evidence kept (rows `e10_*` person mode, `e11_*` and `e12_new_1` source mode): `results/0181/e10_*.jsonl` and `e11_*.jsonl` (the level record has the statuses of every attempt, no text), `e10_*.erasecheck.json`, `e11_*.erasecheck.json`.

**Once an erase lands it is correct, on both binaries.** In `e11_new_1`, `e11_old_1` and `e12_new_1` (erase the person's oldest and newest source while saves run; `e12_new_1` with a refresh running) the read after the row found: the source's claims retracted (1 for the oldest), no claim version with the erased text, no latest pack citing the erased claims, no pack version written after the erasure commit citing them, and no claim or edge from the erased source written after the erase. `Settle` waited for the running refresh (it was leased right after the refresh ended, the refresh being excluded both ways with erasure jobs) and `PurgeErased` ran (2 jobs done, 21 to 22 redacted commits). In `e12_new_1` the oldest source needed 5 attempts (3.0 s; its commit landed 7 s into a running refresh) and the newest 1. The API's purge answer reads state "pending, due in 30 days": that is the policy's term, the redaction of history by the `PurgeErased` job had already run.

**Cost of an erasure to the lane:** `PurgeErased` holds the lane for about 80 s (new), 84 s (old) and 93 s (`e12_new_1`) on this tenant (10,000 records, about 27,000 commits). The refresh is excluded during it: in `e12_new_1` the due refresh waited about 60 s and pack freshness p95 was 161.7 s. Claims lag p95 in `e11_new_1` and `e11_old_1` was 108.7 and 121.2 s; `s10_old_1`'s p95 was 106 s without any erasure, so I do not claim the erasure made it worse than the knee's own scatter.

## Step 1: save-only, 0.2 s, 120 s

Order of the rows: `s75_old`, `s75_new`, `s15_old`, `s15_new`, then (after the chain was reordered) `s10_old_1`, `s10_new_1` first and `s10_old_2`, `s10_new_2` later. Acknowledged saves a second are below the pace (7.5, 10, 15) because the open-loop writers wait for each save and the machine is slow; both binaries lose about the same.

| row | acked saves/s | save p50 / p95 (ms) | queue at end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max (s) | lane busy (job s / window) | ingest groups | server / PG CPU avg | pack freshness p50 / p95 / max (s), share over 60 s |
|---|---|---|---|---|---|---|---|---|---|---|
| s75_old_1 | 6.85 | 37 / 86 | 295 (295) | 32.7 | 49.4 | 29.9, 45.6, 48.3 | 142 s of 122 (99.9 % lane+refresh) | 64 | 90 % / 51 % | 64.0 / 91.5 / 94.7, 58.2 % |
| s75_new_1 | 6.33 | 34 / 87 | 1 (13) | 1.1 | 36.8 | 2.6, 3.9, 5.2 | 142 s of 122 (99.9 % lane+refresh) | 90 | 89 % / 43 % | 33.5 / 43.7 / 44.9, 0.0 % |
| s10_old_1 | 8.77 | 38 / 73 | 543 (504) | 107.4 | 132.7 | 76.7, 106.4, 108.9 | 184 s of 122 (99.9 % lane+refresh) | 80 | 105 % / 51 % | 96.4 / 143.1 / 146.0, 70.4 % |
| s10_new_1 | 8.37 | 44 / 104 | 445 (445) | 53.7 | 76.9 | 52.3, 57.8, 59.2 | 207 s of 122 (99.9 % lane+refresh) | 74 | 110 % / 62 % | 77.7 / 96.9 / 101.6, 72.4 % |
| s10_old_2 | 8.89 | 26 / 53 | 433 (433) | 60.7 | 85.7 | 36.7, 61.2, 62.7 | 150 s of 122 (99.9 % lane+refresh) | 79 | 98 % / 51 % | 63.9 / 97.6 / 99.9, 53.6 % |
| s10_new_2 | 8.22 | 32 / 73 | 144 (157) | 21.1 | 41.0 | 16.8, 22.1, 23.5 | 168 s of 122 (99.9 % lane+refresh) | 72 | 106 % / 52 % | 47.1 / 60.3 / 62.9, 6.3 % |
| s15_old_1 | 13.12 | 43 / 87 | 1396 (1389) | 267.9 | 282.8 | 176.0, 265.6, 270.4 | 329 s of 122 (99.9 % lane+refresh) | 112 | 135 % / 59 % | 206.0 / 295.4 / 298.6, 94.1 % |
| s15_new_1 | 12.61 | 50 / 111 | 1172 (1172) | 139.6 | 173.2 | 115.7, 138.9, 141.3 | 310 s of 122 (99.9 % lane+refresh) | 111 | 130 % / 70 % | 146.3 / 174.8 / 178.9, 96.7 % |

"Lane busy" in these tables is the lease log's lane seconds over the 122 s window: it is more than 122 when the lane is still draining after the writers stop (jobs leased to the lane include the old binary's refreshes). Read the next two tables for the split.

**Pack refreshes** (the lease log of the queue, and the `refresh_keys` lines of the accounting patch):

| row | refresh jobs | leases | done | packs built | summary calls | re-plans | re-pins | refresh seconds | beside a lane job (s, jobs) | lease minus due, mean / max (s) |
|---|---|---|---|---|---|---|---|---|---|---|
| s75_old_1 | 3 | 3 | 3 | 901 | 897 | 0 | 2 | 49.9 | 0.0, 0 | 15.6 / 21.8 |
| s75_new_1 | 5 | 5 | 5 | 993 | 975 | 4 | 5 | 60.9 | 47.0, 4 | 1.1 / 5.1 |
| s10_old_1 | 7 | 7 | 7 | 1346 | 1323 | 0 | 3 | 79.1 | 0.7, 1 | 8.8 / 22.7 |
| s10_new_1 | 6 | 6 | 6 | 1324 | 1304 | 1 | 6 | 86.9 | 75.4, 5 | 0.6 / 2.0 |
| s10_old_2 | 6 | 6 | 6 | 1343 | 1291 | 0 | 3 | 66.8 | 1.9, 1 | 6.1 / 16.1 |
| s10_new_2 | 5 | 5 | 5 | 1261 | 1246 | 2 | 5 | 77.7 | 67.2, 4 | 0.2 / 0.8 |
| s15_old_1 | 8 | 8 | 8 | 1895 | 1867 | 0 | 3 | 119.8 | 0.0, 0 | 8.9 / 39.5 |
| s15_new_1 | 9 | 9 | 9 | 1858 | 1790 | 7 | 9 | 118.9 | 105.6, 8 | 1.0 / 4.5 |

Each refresh of two rows, enqueued to ended (seconds from the first acknowledged save; "of which a lane job was leased" is the overlap of the refresh's run with any lane job's lease-to-done):

| row | refresh | enqueued (s) | due (s) | leased (s) | ended (s) | seconds | of which a lane job was leased | leases |
|---|---|---|---|---|---|---|---|---|
| s10_old_2 | 1 | -0.0 | 30.0 | 30.9 | 44.6 | 13.7 | 0.0 | 1 |
| s10_old_2 | 2 | 44.7 | 60.9 | 63.8 | 77.0 | 13.3 | 1.9 | 1 |
| s10_old_2 | 3 | 63.8 | 60.9 | 77.0 | 79.4 | 2.4 | 0.0 | 1 |
| s10_old_2 | 4 | 79.5 | 93.8 | 106.4 | 120.0 | 13.6 | 0.0 | 1 |
| s10_old_2 | 5 | 120.0 | 150.0 | 151.5 | 165.7 | 14.2 | 0.0 | 1 |
| s10_old_2 | 6 | 165.8 | 195.7 | 198.3 | 208.0 | 9.7 | 0.0 | 1 |
| s10_new_2 | 1 | 0.0 | 30.0 | 30.0 | 45.9 | 15.9 | 15.9 | 1 |
| s10_new_2 | 2 | 32.2 | 62.1 | 62.2 | 79.8 | 17.6 | 17.5 | 1 |
| s10_new_2 | 3 | 62.3 | 89.8 | 89.9 | 105.7 | 15.9 | 15.8 | 1 |
| s10_new_2 | 4 | 92.2 | 122.1 | 122.9 | 141.0 | 18.1 | 18.0 | 1 |
| s10_new_2 | 5 | 123.0 | 152.9 | 153.0 | 163.3 | 10.3 | 0.0 | 1 |

**Lane** (ms a save by job kind from the lease log; ingest group wall; the limiter's wait; model calls; re-pins that wrote again; worker reruns):

| row | lane ms a save: Ingest / Remember / Tick / refresh | ingest job wall (ms) | limiter wait a job (ms) | model calls a job | re-pins ok (extract, beliefs) | worker reruns | stub peak in flight |
|---|---|---|---|---|---|---|---|
| s75_old_1 | 143.4 / 26.4 / 0.4 / 59.7 | 1406 | 208 | 14.6 | 71, 76 | 0 | 8 |
| s75_new_1 | 159.1 / 24.3 / 0.4 / 78.6 | 1412 | 150 | 10.0 | 123, 116 | 0 | 8 |
| s10_old_1 | 150.0 / 21.9 / 0.4 / 73.9 | 1637 | 213 | 14.2 | 96, 82 | 0 | 8 |
| s10_new_1 | 171.7 / 30.5 / 0.3 / 85.2 | 2209 | 247 | 14.6 | 93, 115 | 0 | 8 |
| s10_old_2 | 117.9 / 20.4 / 0.2 / 61.7 | 1439 | 236 | 14.7 | 93, 75 | 0 | 8 |
| s10_new_2 | 142.6 / 24.2 / 0.2 / 77.5 | 1973 | 233 | 15.1 | 126, 108 | 0 | 8 |
| s15_old_1 | 178.1 / 27.0 / 0.2 / 74.9 | 1934 | 252 | 15.4 | 211, 141 | 3 | 8 |
| s15_new_1 | 169.9 / 31.8 / 0.3 / 77.4 | 2345 | 267 | 15.6 | 181, 151 | 5 | 8 |

Reading it:

- Re-pins: 75 to 115 re-pins an ingest group, of which at most 5 or 6 a row can be a refresh's commit (a refresh makes one `build packs` commit; the rest are the API's `save chat capture`, `chat turn` and `summarise chat thread` commits). Old rows have the same order of re-pins (71 to 211) with no refresh beside the lane, so the pack commit adds under 5 percent. `repin_check` does not say which commit moved the head when the check says harmless, so this is an upper bound from the commit log, not a count; the pack commits inside an ingest job's lease interval are 3 of 6 on both binaries (the old ones are jobs leased and waiting while the lane ran a refresh), so it does not separate them. The worker reran an ingest job after a lost head only in the 15 a second rows (3 old, 5 new) and never gave up.
- Re-plans in the refresh: 0 in every old row (the lane was held, nothing moved), 1 to 7 a row in the new rows, in 1 to 6 passes: a refresh now sees the head move under it and plans the packs whose inputs changed again. No refresh failed to commit.

## Step 2: mixed (8 chat writers, 8 ask clients), 120 s

| row | acked saves/s | save p50 / p95 (ms) | queue at end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max (s) | lane busy (job s / window) | ingest groups | server / PG CPU avg | pack freshness p50 / p95 / max (s), share over 60 s |
|---|---|---|---|---|---|---|---|---|---|---|
| x75_old_1 | 6.37 | 64 / 163 | 1150 (1150) | 34.8 | 44.2 | 61.3, 88.5, 92.7 | 122 s of 122 (99.9 % lane+refresh) | 57 | 162 % / 133 % | 91.9 / 128.9 / 130.1, 74.5 % |
| x75_new_1 | 6.01 | 65 / 154 | 917 (917) | 31.7 | 45.4 | 52.4, 76.3, 82.4 | 152 s of 122 (99.5 % lane+refresh) | 54 | 164 % / 128 % | 82.0 / 115.7 / 116.0, 62.6 % |
| y375_old_1 | 2.79 | 44 / 77 | 269 (269) | 24.1 | 35.6 | 26.4, 47.6, 50.5 | 98 s of 122 (99.7 % lane+refresh) | 36 | 137 % / 122 % | 57.6 / 83.7 / 83.7, 46.2 % |
| y375_new_1 | 2.73 | 53 / 115 | 114 (114) | 10.5 | 43.0 | 10.6, 21.7, 27.4 | 131 s of 122 (99.6 % lane+refresh) | 34 | 141 % / 127 % | 43.6 / 53.9 / 53.9, 0.0 % |

| row | ask p50 / p95 (s), n | chat_ask p50 / p95 | capture_save p50 / p95 |
|---|---|---|---|
| x75_old_1 | 1.141 / 1.678, 815 | 0.237 / 0.597 | 0.064 / 0.163 |
| x75_new_1 | 1.145 / 1.852, 784 | 0.249 / 0.659 | 0.065 / 0.154 |
| y375_old_1 | 1.067 / 1.277, 904 | 0.419 / 6.592 | 0.044 / 0.077 |
| y375_new_1 | 1.083 / 1.392, 868 | 0.443 / 4.467 | 0.053 / 0.115 |

| row | refresh jobs | leases | done | packs built | summary calls | re-plans | re-pins | refresh seconds | beside a lane job (s, jobs) | lease minus due, mean / max (s) |
|---|---|---|---|---|---|---|---|---|---|---|
| x75_old_1 | 4 | 4 | 4 | 730 | 722 | 0 | 3 | 44.0 | 0.1, 1 | 6.4 / 11.7 |
| x75_new_1 | 5 | 5 | 5 | 850 | 808 | 1 | 5 | 59.5 | 48.7, 4 | 0.7 / 2.9 |
| y375_old_1 | 3 | 3 | 3 | 520 | 516 | 0 | 2 | 57.2 | 0.0, 0 | 10.6 / 18.5 |
| y375_new_1 | 5 | 5 | 5 | 546 | 538 | 0 | 4 | 73.1 | 66.1, 4 | 0.8 / 3.0 |

| row | lane ms a save: Ingest / Remember / Tick / refresh | ingest job wall (ms) | limiter wait a job (ms) | model calls a job | re-pins ok (extract, beliefs) | worker reruns | stub peak in flight |
|---|---|---|---|---|---|---|---|
| x75_old_1 | 151.5 / 19.6 / 0.3 / 57.0 | 642 | 1 | 14.5 | 94, 77 | 0 | 1 |
| x75_new_1 | 200.2 / 33.8 / 0.5 / 81.4 | 1270 | 1 | 28.8 | 123, 102 | 1 | 1 |
| y375_old_1 | 215.3 / 70.7 / 1.3 / 167.3 | 1277 | 177 | 11.2 | 38, 52 | 0 | 8 |
| y375_new_1 | 286.4 / 106.4 / 0.7 / 218.7 | 2661 | 147 | 65.9 | 61, 56 | 0 | 8 |

The ask client is not slowed by the refresh beside the lane beyond what one pair can show (p50 1.14 against 1.15 s and 1.07 against 1.08 s; p95 +10 and +9 percent, inside what I saw between rows elsewhere). The chat writer's `chat_ask` p95 at 0.2 s is 6.6 s old and 4.5 s new (the ask waits for the model; the writers are not paced by the lane).

## Step 3: held backlog (1,260 saves, 30 pairs)

| row | claims stored (s) | packs fresh (s) | saves/s by claims | saves/s by packs | server / PG cores to claims | server / PG CPU s to claims | server / PG CPU s whole | SQL stmts a save | worker commits a save | model calls a save (extraction, conflict, summary, memory) | refresh jobs | head-moved | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| h0_old_1 | 69.3 | 87.2 | 15.69 | 12.47 | 0.61 / 0.59 | 42.1 / 41.0 | 46.0 / 46.4 | 96.1 | 0.64 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 2 | 0 | 0 | 0 / 1087 | 0 | 30 / 30 | 11027 / 11027 |
| h0_new_1 | 61.0 | 76.7 | 16.21 | 12.89 | 0.68 / 0.66 | 41.5 / 40.2 | 45.1 / 45.2 | 100.2 | 0.69 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 2 | 0 | 0 | 0 / 989 | 0 | 30 / 30 | 10929 / 10929 |
| h0_old_2 | 71.5 | 85.1 | 15.45 | 12.98 | 0.60 / 0.59 | 43.2 / 42.4 | 47.2 / 48.0 | 95.4 | 0.64 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 2 | 0 | 0 | 0 / 1105 | 0 | 30 / 30 | 11045 / 11045 |
| h0_new_2 | 54.7 | 73.5 | 17.24 | 12.83 | 0.70 / 0.67 | 38.1 / 36.7 | 41.1 / 40.0 | 101.5 | 0.71 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 2 | 0 | 0 | 0 / 943 | 0 | 30 / 30 | 10883 / 10883 |
| hl_old_1 | 284.7 | 307.7 | 3.61 | 3.34 | 0.23 / 0.28 | 66.3 / 80.4 | 68.5 / 83.3 | 189.1 | 0.67 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 4 | 0 | 0 | 0 / 1027 | 0 | 30 / 30 | 10966 / 10966 |
| hl_new_1 | 260.6 | 288.8 | 4.55 | 4.11 | 0.26 / 0.32 | 68.7 / 82.5 | 71.2 / 85.4 | 178.9 | 0.61 | 0.00, 0.00, 0.00, 0.00 (stub counts, whole level) | 5 | 0 | 0 | 0 / 1186 | 0 | 30 / 30 | 11126 / 11126 |

Per save (the held rows hold different numbers of saves because the writers run for a fixed 14 s): time to claims stored a save 63.7 and 64.7 ms (old, latency 0), 61.7 and 58.0 (new); 277 (old, 0.2 s) and 220 (new). Time to packs fresh after the first save: 87.2 and 85.1 s (old), 76.7 and 73.5 (new) at latency 0; 308 and 289 s at 0.2 s. At latency 0 the lane needs 52 (old) or 59 ms (new) a save and the refresh adds 18 or 20, so the saving is what the lane no longer waits for in its last refresh, not a faster lane. Correctness in every held row: 0 missing, 0 leaks, 30 of 30 pairs with exactly one conflict, 0 failed or dead, the claim count equal to the distinct claim count (no duplicate extraction), no head move.

| row | refresh jobs | leases | done | packs built | summary calls | re-plans | re-pins | refresh seconds | beside a lane job (s, jobs) | lease minus due, mean / max (s) |
|---|---|---|---|---|---|---|---|---|---|---|
| h0_old_1 | 2 | 2 | 2 | 811 | 811 | 0 | 0 | 19.3 | 0.0, 0 | 0.5 / 0.5 |
| h0_new_1 | 2 | 2 | 2 | 781 | 748 | 2 | 1 | 20.2 | 12.1, 1 | 0.3 / 0.4 |
| h0_old_2 | 2 | 2 | 2 | 820 | 820 | 0 | 0 | 18.6 | 0.0, 0 | 0.2 / 0.4 |
| h0_new_2 | 2 | 2 | 2 | 756 | 726 | 4 | 1 | 17.0 | 11.1, 1 | 0.3 / 0.6 |
| hl_old_1 | 4 | 4 | 4 | 1182 | 1178 | 0 | 0 | 53.6 | 0.0, 0 | 0.3 / 0.5 |
| hl_new_1 | 5 | 5 | 5 | 1373 | 1365 | 28 | 6 | 73.8 | 61.0, 4 | 0.8 / 1.7 |

| row | lane ms a save: Ingest / Remember / Tick / refresh | ingest job wall (ms) | limiter wait a job (ms) | model calls a job | re-pins ok (extract, beliefs) | worker reruns | stub peak in flight |
|---|---|---|---|---|---|---|---|
| h0_old_1 | 47.3 / 4.7 / 0.3 / 17.7 | 688 | 1 | 15.5 | 0, 0 | 0 | 1 |
| h0_new_1 | 53.3 / 5.6 / 0.3 / 20.4 | 735 | 1 | 14.8 | 0, 1 | 0 | 1 |
| h0_old_2 | 49.8 / 4.9 / 0.3 / 16.8 | 717 | 1 | 15.4 | 0, 0 | 0 | 1 |
| h0_new_2 | 49.7 / 6.1 / 0.3 / 18.0 | 692 | 1 | 14.9 | 1, 0 | 0 | 1 |
| hl_old_1 | 104.1 / 129.2 / 0.3 / 52.2 | 1468 | 270 | 15.1 | 0, 0 | 0 | 5 |
| hl_new_1 | 108.3 / 109.1 / 0.2 / 62.2 | 1514 | 314 | 15.0 | 1, 2 | 0 | 5 |

## Step 4: correctness under the new concurrency

| row | acked | missing | leaks | failed or dead jobs | unfinished other than refresh | refreshes left in table | refresh requeues, without successor | claims never readable (probe) |
|---|---|---|---|---|---|---|---|---|
| s75_new_1 | 774 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 183 |
| s10_new_1 | 1020 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 175 |
| s10_new_2 | 1003 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 237 |
| s15_new_1 | 1537 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 127 |
| x75_new_1 | 731 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 0 |
| y375_new_1 | 334 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 0 |
| h0_new_1 | 989 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| h0_new_2 | 943 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| hl_new_1 | 1186 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| e10_new_2 | 1008 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 239 |
| e11_new_1 | 1036 | 1 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 1 of 219 |
| e12_new_1 | 1041 | 1 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 163 |
| l8_new_1 | 1008 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 238 |
| l16_new_1 | 1010 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 239 |
| l32_new_1 | 1026 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 242 |

The same read on the old binary's rows, for comparison:

| row | acked | missing | leaks | failed or dead jobs | unfinished other than refresh | refreshes left in table | refresh requeues, without successor | claims never readable (probe) |
|---|---|---|---|---|---|---|---|---|
| s75_old_1 | 835 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 182 |
| s10_old_1 | 0 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 176 |
| s10_old_2 | 1084 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 209 |
| s15_old_1 | 1601 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 100 |
| x75_old_1 | 773 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 0 |
| y375_old_1 | 342 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 0 |
| h0_old_1 | 1087 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| h0_old_2 | 1105 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| hl_old_1 | 1027 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 60 |
| e10_old_1 | 1069 | 0 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 0 of 212 |
| e11_old_1 | 1064 | 1 | 0 | 0 (dead 0) | 0 | 0 | 0, 0 | 1 of 217 |

("acked" is the harness read-back of every acknowledged save through search, by its author or by the admin for confidential ones; "claims never readable" is the lag probe's sample. Rows `s10_old_1` and `s10_new_1` ran before the end-of-row read was added, so their jobs and refresh columns are empty or zero from the table's point of view: the level record's own read-back says 1,070 and 1,020 acknowledged, 0 missing, 0 leaks. There is one tenant in the harness; "leak" is the harness's own check that a confidential or private record is not readable by another person, and the second tenant of the spec does not exist in it.)

The end-of-row pack state, from `behind181.py` (a pack that differs from what the builder would select now; the 64 are the planted pairs, in every held row of both binaries): save-only rows 0 of 404 behind on both binaries; `e10_new_2` 2 of 404 (the erased person's packs); held rows 64 of 464.

**Packs fresh within the bound after the writers stop** (new binary, rows that keep up): `s75_new_1` 36.8 s after the last save, `s10_new_2` 41.0 s, `l8_new_1` 36.6 s, `l16_new_1` 39.9 s, `y375_new_1` 43.0 s (all under 60 s); the saturated rows finish when the queue has drained (`s15_new_1` 173 s).

**A refresh that ended in back-off without a successor:** none: no refresh was requeued in any row except where the table's "requeues" column says otherwise (it is 0 everywhere) and no `pack_refresh` job was left in the table at the end of a row.

### The erasure rows

One row each, plus the person-erase pair. Read it as: does the erase complete, and is anything of it left behind afterwards.

| row | binary | mode | attempts and time to success | claims retracted | claims still active after | latest packs citing erased text | packs written after erasure citing it | Settle / PurgeErased |
|---|---|---|---|---|---|---|---|---|
| `e10_new_2` | new | person | 40 of 40 refused (35 s); one source erased by one commit | 0 | 36 active, still cited | 70 | not applicable (no purge ran) | none queued |
| `e10_old_1` | old | person | 40 of 40 refused (32.6 s); no erasure commit | 0 | 45 active, still cited | 86 | not applicable | none queued |
| `e11_new_1` | new | source | oldest 39 (20.6 s), newest 1 | 1 | 0 | 0 | 0 | settled after the running refresh; purge done |
| `e11_old_1` | old | source | oldest 11 (6.0 s), newest 6 (3.2 s) | 1 | 0 | 0 | 0 | settled; purge done |
| `e12_new_1` | new | source | oldest 5 (3.0 s), newest 1 | 1 | 0 | 0 | 0 | settled after the refresh; purge done |

In the source rows the newest save is erased too and is therefore the 1 "missing" in the read-back of `e11_*` and `e12_new_1` (expected: it was erased on purpose). Apart from that all rows have 0 missing saves.

## Step 5: model limiter 8, 16, 32 (new binary, save-only 10 a second, 0.2 s)

| row | acked saves/s | save p50 / p95 (ms) | queue at end (peak) | claims stored after load (s) | packs fresh after load (s) | claims lag p50, p95, max (s) | lane busy (job s / window) | ingest groups | server / PG CPU avg | pack freshness p50 / p95 / max (s), share over 60 s |
|---|---|---|---|---|---|---|---|---|---|---|
| l8_new_1 | 8.26 | 29 / 67 | 19 (63) | 5.3 | 36.6 | 6.7, 8.8, 11.4 | 151 s of 122 (99.9 % lane+refresh) | 71 | 97 % / 53 % | 39.5 / 51.7 / 51.7, 0.0 % |
| l16_new_1 | 8.28 | 34 / 79 | 125 (127) | 13.7 | 39.9 | 13.3, 17.2, 18.8 | 160 s of 122 (99.9 % lane+refresh) | 77 | 112 % / 62 % | 42.7 / 55.6 / 58.7, 0.0 % |
| l32_new_1 | 8.40 | 33 / 71 | 12 (58) | 3.2 | 37.7 | 5.5, 7.6, 9.6 | 151 s of 122 (99.9 % lane+refresh) | 77 | 110 % / 60 % | 37.8 / 48.2 / 48.5, 0.0 % |
| s10_new_1 | 8.37 | 44 / 104 | 445 (445) | 53.7 | 76.9 | 52.3, 57.8, 59.2 | 207 s of 122 (99.9 % lane+refresh) | 74 | 110 % / 62 % | 77.7 / 96.9 / 101.6, 72.4 % |
| s10_new_2 | 8.22 | 32 / 73 | 144 (157) | 21.1 | 41.0 | 16.8, 22.1, 23.5 | 168 s of 122 (99.9 % lane+refresh) | 72 | 106 % / 52 % | 47.1 / 60.3 / 62.9, 6.3 % |

| row | lane ms a save: Ingest / Remember / Tick / refresh | ingest job wall (ms) | limiter wait a job (ms) | model calls a job | re-pins ok (extract, beliefs) | worker reruns | stub peak in flight |
|---|---|---|---|---|---|---|---|
| l8_new_1 | 126.5 / 23.0 / 0.3 / 68.2 | 1761 | 228 | 14.9 | 142, 94 | 0 | 8 |
| l16_new_1 | 134.8 / 23.3 / 0.3 / 72.0 | 1711 | 91 | 13.7 | 136, 112 | 0 | 16 |
| l32_new_1 | 121.6 / 25.2 / 0.4 / 63.1 | 1620 | 0 | 14.1 | 136, 130 | 0 | 28 |
| s10_new_1 | 171.7 / 30.5 / 0.3 / 85.2 | 2209 | 247 | 14.6 | 93, 115 | 0 | 8 |
| s10_new_2 | 142.6 / 24.2 / 0.2 / 77.5 | 1973 | 233 | 15.1 | 126, 108 | 0 | 8 |

Reading: at 8, 16 and 32 the new binary kept up at 10 a second offered (acked about 8.3 a second, the harness's ceiling at this rate): claims stored after the writers stopped 5.3, 13.7 and 3.2 s, packs fresh after 36.6, 39.9 and 37.7 s, freshness p95 51.7, 55.6 and 48.2 s and none over 60 s, in all three. The limiter wait a job falls as the limit rises (228, 91, 0 ms) and the stub's peak in flight follows (8, 16, 28) but the lane time a save does not move in a way beyond the spread (Ingest 126.5, 134.8 and 121.6 ms a save). Against the two `s10_new_*` rows with the same settings (limiter 8 as in the earlier rows; claims stored 54 and 21 s, freshness p95 97 and 60 s) the three limiter rows are all better, but those rows ran later and hours apart from the `s10` rows, and the `s10` rows alone scatter from 54 to 21 s on identical settings. I cannot separate a limiter effect from the run-to-run (and time-of-day) spread: a limiter of 32 is not worse than 8, and nothing here says it is better.

## Step 6: where the lane's time goes now

| row | lane ms a save (Ingest + Remember + Tick) | extraction (model call + writes) | detection | beliefs | affected_by, sweep, mark, trigger | of which re-pin rewrites (extract + beliefs; inside the two columns before) | Remember (reads, calls, writes) | other (leases, commits outside steps, waits) | refresh beside (ms a save) |
|---|---|---|---|---|---|---|---|---|---|
| h0_old_1 | 52 | 5.8 | 25.5 | 3.2 | 8.0 | 0.0 (0.0 + 0.0) | 2.5 (1.5, 1.0, 0.0) | 7.3 | 17.7 |
| h0_new_1 | 59 | 6.0 | 27.7 | 4.2 | 9.8 | 0.1 (0.0 + 0.1) | 3.0 (1.9, 1.1, 0.0) | 8.5 | 20.4 |
| h0_new_2 | 56 | 6.8 | 25.6 | 3.3 | 8.6 | 0.1 (0.1 + 0.0) | 3.2 (1.9, 1.3, 0.0) | 8.6 | 18.0 |
| hl_old_1 | 234 | 20.1 | 67.1 | 3.6 | 8.2 | 0.0 (0.0 + 0.0) | 126.1 (1.7, 124.4, 0.0) | 8.5 | 52.2 |
| hl_new_1 | 218 | 22.8 | 68.7 | 3.4 | 8.1 | 0.2 (0.1 + 0.2) | 106.8 (1.2, 105.6, 0.0) | 7.8 | 62.2 |
| s10_old_2 | 138 | 23.0 | 80.8 | 2.9 | 5.7 | 10.3 (6.1 + 4.2) | 0.0 (0.0, 0.0, 0.0) | 26.1 | 61.7 |
| s10_new_2 | 167 | 35.0 | 82.5 | 10.2 | 7.8 | 19.4 (11.3 + 8.2) | 0.0 (0.0, 0.0, 0.0) | 31.5 | 77.5 |
| x75_new_1 | 234 | 27.4 | 118.0 | 18.5 | 19.1 | 49.3 (23.1 + 26.1) | 31.2 (1.1, 0.6, 0.0) | 20.3 | 81.4 |

(The steps are the accounting patch's, as 0174 to 0178: the means of a sample of jobs scaled to the lane seconds of the lease log. "Extraction" is the extraction step: the model call, the window's writes and its re-pin rewrites; "detection" is the conflict check's model calls and writes; "other" is the rest of the lane jobs' time, the Remember jobs where the sample missed them (0.0 shown in the save-only rows), leases and waits. At latency 0.2 s the detection's model rounds are the largest piece, then extraction.)

| row | latency | lane ms a save (lane jobs only) | refresh ms a save | lane ms a save with refresh in it | saves a second one lane can do (lane jobs only / with refresh) | times over the 20 ms of 50 saves a second (lane jobs only / with refresh) |
|---|---|---|---|---|---|---|
| h0_old_1 | 0 | 52 | 18 | 70 | 19.1 / 14.3 | 2.6 / 3.5 |
| h0_new_1 | 0 | 59 | 20 | 80 | 16.9 / 12.6 | 3.0 / 4.0 |
| h0_new_2 | 0 | 56 | 18 | 74 | 17.8 / 13.5 | 2.8 / 3.7 |
| hl_old_1 | 0.2 s | 234 | 52 | 286 | 4.3 / 3.5 | 11.7 / 14.3 |
| hl_new_1 | 0.2 s | 218 | 62 | 280 | 4.6 / 3.6 | 10.9 / 14.0 |
| s10_old_2 | 0.2 s | 138 | 62 | 200 | 7.2 / 5.0 | 6.9 / 10.0 |
| s10_new_2 | 0.2 s | 167 | 78 | 245 | 6.0 / 4.1 | 8.4 / 12.2 |
| y375_new_1 | 0.2 s | 394 | 219 | 612 | 2.5 / 1.6 | 19.7 / 30.6 |
| x75_new_1 | 0 | 208 | 81 | 289 | 4.8 / 3.5 | 10.4 / 14.5 |

One lane needs 20 ms of lane time a save for 50 saves a second. At latency 0 it is 3.0 to 4.0 times over (59 ms a save in the new held rows; a mixed row has the chat writers' Remember jobs too: 234 ms a save at 7.5 a second in `x75_new_1`, CPU-bound at about three of four cores). At 0.2 s it is 8 to 13 times over (167 to 218 ms a save, lane jobs only).

**Ranked next steps (all figures are estimates from the tables above, not measurements):**

1. **Detection's and extraction's model calls outside the lane, hold the lane only to write** (ADR 0019's last paragraph). At 0.2 s detection is 67 to 83 ms a save of the lane's 138 to 234 (lane jobs only) and extraction 20 to 35 ms; at latency 0 they are 28 and 6 of 59. If the calls moved out and the lane kept the reads and the commits, the lane would need about 40 to 60 ms a save at 0.2 s (an estimate: lane time minus the model rounds, 2.4 rounds of 0.2 s a group over 13 sources), 3 to 5 times less, which is 17 to 25 saves a second for one lane. The largest single step and the only one that moves the 0.2 s rows near 50. It also moves the lane's CPU to the model workers, and it brings back the head race: a group planned off the lane writes against a head that moved, which the re-pin rule already handles for the API's commits.
2. **A second ingest lane** (a second tenant lane for ingest, not for erasure). The server plus Postgres use 1.4 to 1.7 cores (save-only 0.2 s rows) of 4, so the machine has room at 0.2 s; at latency 0 and in mixed rows (3 of 4 cores) it does not. The gain is at most 2 times at 0.2 s (an estimate: lane time is waiting for model rounds), less after the extra re-pins (the re-pin rewrites are already 7 to 12 percent of the lane at 10 a second, and they would rise with a second writer).
3. **Remember beside the lane.** Remember is 107 to 126 ms a save in the held rows at 0.2 s (about half of the lane there: the held rows carry the chat writers' Remember jobs), 106 in `y375_new_1` (mixed), 31 in `x75_new_1` and 3 at latency 0 in the held rows. If it ran beside the lane as the refresh does, the lane would shed that share: up to about 2 times in the held 0.2 s backlog and 10 to 25 percent in the mixed rows (an estimate; the other lane work stays, and the machine has less room at latency 0). It has the same shape as the refresh (its model call is the time) and 0180's two leases and slot show how.
4. **Re-pin without rewriting the window.** The rewrites are 10 to 19 ms a save at 10 a second, 0.2 s (7 to 12 percent of the lane; 19.4 against 10.3 in `s10_*_2`, because the refresh's commit and the API's now land on a longer window), 49 ms in `x75_new_1` (mixed, latency 0: 21 percent of the lane, an estimate for a CPU-bound row) and about 0 in the held rows (no API writers). At most 7 to 12 percent at 10 a second (an estimate), so it is last, but it grows with the rate of the API's commits.

Not on the list but found: `PurgeErased` holds the lane for 80 to 84 s on this tenant (10,000 records, about 27,000 commits) whenever an erasure runs, on both binaries; under 10 saves a second that is a stall of the whole lane (claims lag p95 109 and 121 s in `e11_new_1` and `e11_old_1`).

## Porting the accounting patch (step "port it carefully")

`crates/worker/src/worker.rs` changed most in 0180: `run_once` is now one lease for a due refresh (`lease_refresh`) and `run_lane_once`; `run_until_idle` polls refreshes and the lane together in one task. The ported `port.py` (`spikes/0181-load/port.py`, `spike_acct.rs`) therefore differs from 0177's here:

- The lane's job record (begin, kind, finish) is opened around `run_lane_once` (not `run_once`, which the server no longer calls); `begin()` returns whether it opened a record and a call that finds one open (another drain's idle poll) leaves it alone and does not finish it. 0177's accounting reopened the record on every poll and so lost any job that overlapped another drain's idle poll; the old binary's accounting still does, so the **sample** of jobs in `acct-*.jsonl` is larger for the new binary than for the old one. Every figure below that uses the accounting means (ingest wall, limiter wait, steps, model calls a job) is a mean of a sample; every ms-a-save figure uses the lease log, which is complete.
- A refresh has its own job record: `run_refresh` runs inside `in_refresh(...)`, a wrapper that sets a thread-local around each poll of the refresh future, and `spike_acct::job()` picks the refresh's record when it is set. SQL events, commit notes, steps and model spans recorded from inside the refresh's polls go to it; the lane's record is not polluted by them (in 0177's single record they would be). What it cannot do: events recorded from a spawned task or from another request's task while the refresh's future is not being polled still land in the lane's record, so statements and `save chat capture` commits are process-wide, as in 0174 to 0178 (the steps table leaves the API's own commit messages out).
- The pause file (`KO_WORKER_PAUSE_FILE`) holds both the lane and the refresh lease; the clock-lag line (`clock`) is written at the lane's lease and at the refresh's lease.
- `repin.rs` changed in 0180 (the pack branch and the deleted-pack case); the reason of each `return Ok(false)` is now keyed by the new line numbers, with a new reason `pack_tenant_type` for a tenant type named `Pack`. The old binary's patch is 0177's unchanged.
- **Not carried over:** (a) which commit made a harmless re-pin (the check returns only a bool; the cause is known only when it stops), so "re-pins caused by pack commits" is an upper bound from the commit log, not a count; (b) the accounting of `run_once` (kept for tests only); (c) one record per refresh when two tenants are served by one process (there is one tenant here); (d) a per-step split of a refresh job beyond `refresh_packs` and `fresh_probe` (the 0171 lines): the refresh's model calls overlap, so their wall is a sum, not a part.

## Row order and what ran

Chain (alternating): `s10_old_1`, `s10_new_1`, `s75_old_1`, `s75_new_1`, `s15_old_1`, `s15_new_1`, `h0_old_1`, `h0_new_1`, `e10_new_1` (the call was refused at once: first version of the harness, and the end-of-row read had a bug, so the row is not used), `h0_old_2`, `h0_new_2`, `e10_new_2`, `e10_old_1`, `hl_old_1`, `hl_new_1`, `e11_new_1`, `e11_old_1`, `s10_old_2`, `s10_new_2`, `x75_old_1`, `x75_new_1`, `y375_old_1`, `y375_new_1`, `l8_new_1`, `l16_new_1`, `l32_new_1`, `e12_new_1`. The order was changed three times (to put the held and erasure rows before the mixed and limiter rows) by holding the chain between two rows; no row was cut short.

## What was not measured

- Spec 0179 and spec 0180 apart: one binary has both (no 0179-only build).
- The 7.5, 15 a second and the mixed rows once per binary (the 10 row three times new and twice old): at the knee (10 a second) the spread between runs of one binary is as large as the difference between binaries, so the 10 row proves only the direction.
- CPU per thread and Postgres wait events during the rows (the cause of the 4 to 33 percent slower ingest groups): no CPU profile or `pg_stat_activity` split was taken, so "contention for CPU or Postgres, not the limiter" is a reading of the limiter columns, not a measurement.
- The second tenant of the spec (the harness has one); a second process (the cross-process rules of 0180's queue leases are tested in the crate's tests, not here).
- A refresh under erasure beyond three rows (`e11_new_1`, `e12_new_1`, and what the two person-erase rows reached).
- Other model latencies than 0 and 0.2 s; other tenant sizes.

## What went wrong

- The first erasure row (`e10_new_1`) asked once and took the first 409 for the result; the end-of-row read had a format-string bug and the database was restored by the next row before I could re-run it. The harness now asks again (up to 40 times, 0.25 s apart) and the read was fixed; `e10_new_2`, `e10_old_1` are the rows used.
- The extra read-back level I first added to the plan was redundant (a write level already waits for the queue and reads every acknowledged save back), so I dropped it before the second row.
- The first two rows (`s10_old_1`, `s10_new_1`) ran with a `summ_row.sh` that did not yet write the end-of-row read, so their `check.json` is missing; their level records have the read-back.
- The "lane busy" column of the live table counts the drain after the writers stop in saturated rows (more than 100 percent of the window), and I left it as the lease log gives it.

## Deviations from the spec

- Step 1: rows at 7.5 and 15 once per binary and the 10 row twice per binary, as asked; the third new 10 row is `l8_new_1` (the limiter 8 row of step 5, same configuration).
- Step 3: the held rows are at latency 0 twice per binary and at 0.2 s once, as asked.
- Step 4's erasure row ran three times on the new binary (`e10_new_2` person erase, `e11_new_1` source erase, `e12_new_1` source erase timed into a running refresh) and twice on the old binary, because the first design (person erase) found the bug above.
- "Ran while a lane job ran" is the overlap of the refresh's lease-to-done with a lane job's lease-to-done in the queue's lease log, not an observation inside the process; a lane job that is only leased and waiting counts.

## Files kept

- `docs/spikes/0181-refresh-beside-lane-measured.md`: this report (generated by `scripts/load/mkreport181.py` from the kept results).
- `spikes/0181-load/`: `port.py` and `spike_acct.rs` (the ported accounting patch), `chain.sh` (rows one after the other, `NAME:KIND:RATE:LAT:BIN[:LIM[:ERASE]]`), `run_row.sh`, `run_live.sh`, `run_seed.sh`, `run_all.sh`, `dbsnap.sh`, `restore.sh`, `summ_row.sh`, `jobtrig.sql`, `prewarm.sql`, `thread_cpu.py`: 0178's scripts with the names changed.
- `scripts/load/*181*`: 0178's analysis scripts renamed, plus `beside181.py` (refreshes beside the lane, lane ms a save by kind), `steps181.py`, `check181.py` (end-of-row read), `erasecheck181.py`, `table181e.py`, `mkreport181.py`; `loadgen.py` has an `erase_driver` (`KO_LOAD_ERASE_AT`, `KO_LOAD_ERASE_MODE` `source` or `person`, `KO_LOAD_ERASE_TRIES`).
- `scripts/load/results/0181/`: per row the level record, queue every 5 s, commits by message, analysis JSON, refresh lines, `beside`, `check`, `erasecheck`; no server log, no database URL, no token.

## Clean-up

Done after the last row and the report: no process of mine left (checked by pid and by command line), databases `ko_w181*` dropped, `/var/tmp/ko-load181` removed with a checked variable, `git checkout -- crates` run (the accounting patch is under `crates/` only while measuring) and `git status --short` shows no `crates/` entry. `target/release/ko-server` in the repo's shared `target/` was built from the patched working tree by this spike (the new binary was built there, as the spec allows); it is NOT a clean build and should be rebuilt before it is used for anything else. Nothing under `target/` was deleted.
