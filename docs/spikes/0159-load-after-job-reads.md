# Spike 0159: the held backlog and the load rows after specs 0155 to 0158

Measured 2026-12-08 09:52 to about 11:10 UTC (about 80 minutes of machine time, builds included) by worker0159 on the 4 vCPU, 16 GB shared machine (nobody else was building), through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on), release build of `HEAD` `a4eb1f9` (0155 to 0158 landed, `CARGO_INCREMENTAL=0`). The held-backlog rows ran a copy of that build with a local patch that holds only the pause file and the job accounting of 0154 (`spikes/0159-load/proto.patch`, ported by hand from `spikes/0154-job-time/proto.patch`; none of the 0154 prototypes A, B, C; **not landed**; product files restored with `git checkout -- crates`). The live rows ran the unpatched build. One tenant of 10,000 `Source` nodes, one restored copy of it per row. Ports 39900-39999, databases `ko_w159*` (dropped), scratch `/var/tmp/ko-load159` (removed). Raw results: `scripts/load/results/0159/`.

## The answer in plain words

**The four changes together took the held backlog from 136 s to 100 s (1.36 times; two runs at 100.0 and 99.9 s), and the lane waits on the same thing as before, one small read at a time, only half as many reads. It is not the 83 s that 0154's prototypes promised, and the reason is a regression: the by-property read got slower per call.** A coalesced group of 14 saves now sends 1,620 SQL statements (was 3,570), makes 4.2 commits (was 31.4) and takes 1,033 ms (was 1,270 and 1,174). The packs step fell from 808 to 283 ms and the Remember job from 20.3 to 4.7 ms, as the specs aimed. But the **conflict-check step went from 299 to 576 ms with the same number of statements (886 against 876)**: the by-property read that dominates it (711 `Claim` by `subject` reads a group, none of them repeats) costs 0.55 to 0.65 ms inside Postgres per call now. On the same tenant and the same parameters, the statement before 0157 runs in 0.64 and 0.44 ms (most claimed subject; a subject of median size) and the 0157 statement in 1.14 and 0.95 ms, about 1.9 times, with the same buffers. That is probably why `ask` at 10,000 records is slower than in 0151 (p50 0.41 s at 8 clients against 0.32; 2.94 s at 64 against 2.13; the same number of SQL transactions, 483 against 487) and why the held backlog did not reach 83 s. I did not find the cause inside the statement (the two extra `NULL`-type probes cost about 7 percent; putting the type into the path of the index key, 15 to 25 percent, noisy; neither gets back to the old statement). **Saves did not get slower** (save-only 98.8 a second at 8 writers against 97.9; 52.7 at 32 against 55.1; p50 and p95 the same), and the queue empties faster: 61 s against 96 s after a 20 s burst of 8 chat writers, 126 s against 214 s after 8 save-only writers, 61 s against 124 s after 32. The 0157 migration on a 10,000-record tenant took about 7 s at start (110,603 text rows) and made the table and its indexes 60 percent bigger. **With 0.2 s a model call the limiter is not the wait (0 ms)**: the held backlog takes 490 s, and 53 percent of it is the 1,260 Remember jobs, each one model call run alone in the lane (207 ms each); the 88 ingest groups take 2.6 s each, 57 percent of it model time. 50 saves a second is still far: 12.6 a second now (79 ms a save in the lane, the target needs 20).

## 1. The held backlog against the 0154 baseline

The 0153 and 0154 row: worker held by a pause file, 8 writers save 150 captures each (1,200 saves), 30 planted contradicting pairs (60 saves), 1,260 saves held, 2,520 jobs (1,260 `Ingest`, 1,260 `Remember`), then released at one lane, `KO_JOB_POLL_SECS=1`, accounting on. 0154's baseline rows are `base-1` and `base-2` (the stock behaviour with the accounting on). My rows are `h1`, `h2` (two runs), and `np-h3` (a third run with the harness's readable-probe off, see "What went wrong"). SQL statements are what the driver reports, as in 0154.

| row | time to empty (s) | jobs/s | saves/s | server cores | Postgres cores | server CPU s | Postgres CPU s | SQL statements a save | worker commits a save | head-moved reruns | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| 0154 base-1 | 142.1 | 17.7 | 8.87 | 0.57 | 0.70 | 81.4 | 100.1 | 291.5 | 2.62 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| 0154 base-2 | 129.7 | 19.4 | 9.71 | 0.60 | 0.68 | 78.0 | 88.5 | 292.7 | 2.62 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| **h1** | **100.0** | 25.2 | 12.60 | 0.50 | 0.68 | 50.4 | 67.9 | 134.2 | 0.66 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| **h2** | **99.9** | 25.2 | 12.61 | 0.49 | 0.68 | 49.4 | 68.4 | 133.4 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| np-h3 (probe off) | 108.4 | 23.2 | 11.62 | 0.46 | 0.68 | 50.3 | 73.5 | 122.2 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| 0154 AB (prototypes) | 87.5 and 79.3 | 28.8 and 31.8 | 14.4 and 15.9 | 0.64 and 0.68 | 0.63 and 0.62 | 56.3 and 53.6 | 55.5 and 49.1 | 195 and 193 | 0.65 | | | | | | |

Means: 0154 baseline 135.9 s; now 99.95 s (h1, h2), **1.36 times**; with np-h3 in, 102.8 s (1.32 times). Server CPU over the drain 79.7 s to 49.9 s, Postgres CPU 94.3 s to 68.2 s. Statements a save fall from 292 to 134 (54 percent), worker commits a save from 2.62 to 0.66 (the same as 0154's prototype A). Every acknowledged save read back (0 of 1,260 missing), no leaks, no failed or dead job, no head-moved rerun (held backlog, no writers), the 30 planted pairs each with exactly one conflict of two claims, 11,200 claims = 11,200 distinct statements, in every row.

**Was the machine comparable?** I did not rerun the 0154 baseline binary (it needs a build of `0ed79db` with its patch, about 9 minutes, and a row: not cheap). What I can say: my three rows are 100.0, 99.9 and 108.4 s, an 8 percent spread (0154's was 9 percent); the idle poll costs 0.1 ms as in 0154; a probe of 300 `fsync`s of 8 KB on the same disk gave p50 0.12 ms, p95 0.18 ms (0151 measured p50 0.18 ms); load average before the rows 0.6 to 2.2. Nothing says the machine was slower or faster than in 0154; nothing proves it was the same. The 0154 prototype rows (AB, 83.4 s mean) are the best guide to what these four changes were meant to give: they are 17 s better than what landed.

The seed of these rows was made by the code just before 0157 (see section 4) and migrated by `HEAD`, so the tenant is a migrated one (its `node_text` table is 94 MB bigger than a fresh one would be, see section 4); 0154's tenant was made by its own code.

## 2. The time account again

Same method as 0154 (section 1 of that report): every `Worker::run_once` is cut into non-overlapping parts (commit, SQL, queue, limiter, model, text index, vault, store write outside SQL, "other" = the server's own compute and scheduling), plus steps of an ingest group. The parts add up to the wall time by construction; they agree with the harness (sum of the jobs' wall times 99.5 s against a drain of 100.0 s in `h1`). Rows `h1` and `h2` (90 and 89 groups; 14 sources a group on average, up to 20).

**Ingest group** (mean over the groups; 0154's run 1 and 2 beside):

| part | h1 ms | h2 ms | 0154 run 1 | 0154 run 2 |
|---|---|---|---|---|
| wall time of the job | 1,032.9 | 1,044.6 | 1,270.4 | 1,173.5 |
| SQL round trips (statements a group) | 701.9 (1,618) | 720.2 (1,626) | 819.0 (3,574) | 727.5 (3,684) |
| commit (COMMIT with its fsync; commits a group) | 4.0 (4.2) | 3.7 (4.2) | 13.9 (31.4) | 14.2 |
| store write path outside SQL | 3.5 | 3.6 | 9.7 | 9.7 |
| queue (leasing, taking, done) | 5.7 | 5.8 | 5.0 | 5.3 |
| model limiter wait | 0.0 | 0.0 | 0.0 | 0.0 |
| model calls (42 a group, to the stub; part not overlapped with SQL) | 3.5 | 3.7 | 4.0 | 3.7 |
| text index (candidate search of the conflict check) | 35.3 | 37.7 | 36.9 | 37.5 |
| vault | 1.0 | 1.2 | 1.2 | 1.0 |
| other: the server's own compute, scheduling, pool waits | 276.2 | 266.9 | 377.1 | 370.7 |
| server CPU of the job | 519 | 515 | 827.5 | 813.7 |

Now the group is **68 percent SQL, 27 percent the server's own compute, 3 percent the text index; commits, write path, queue, model and vault together 2 percent**. The statements are half as many; each costs more (0.43 ms a statement against 0.23): the cheap repeated reads are gone and the expensive ones are what is left.

**By step** (h1, ms a group, statements, model calls, commits; 0154 run 1 in brackets): extraction 51.4 (67 stmts, 1 call, 1 commit) [46.7, 110]; **conflict check 575.6 (886 stmts, 14.0 calls, 0.2 commits) [298.7, 876]**; `affected_by` 16.4 (121) [20.9, 147]; sweep 14.9 (30) [9.9, 35]; beliefs 26.6 (97, 1 commit) [28.6, 159]; **packs 283.2 (246 stmts, 27.2 calls, 1 commit) [807.6, 2,029, 28 commits]**; marker 3.8 (11, 1 commit) [2.6]; `trigger_since` 15.5 (45) [26.4]. h2 is within 3 percent of h1 in every step. The conflict check is now 56 percent of the group, the packs 27 percent.

**Remember job** (1,260 jobs): wall 4.7 and 4.4 ms (h1, h2; 0154: 20.3 and 18.7): SQL 3.0 (16 statements; 0154: 18.0, 30.5), queue 0.3, model 0.5 (1 call), other 1.0. The by-person read of 0157 is `by_prop ty=Memory key=person`, **once a job, 0.54 to 0.70 ms inside Postgres** (0154: twice, 7.7 ms each). Total: 90 groups at 1,033 ms = 93.0 s (93 percent of the drain), 1,260 Remember jobs = 6.0 s (6 percent), one tick, 2,593 idle polls 0.3 s.

**The statements that remain** (logged row, Postgres log with parameters, `pglog159.py`; **row `np-hlog`: the same pipeline with 340 held saves and the harness's readable-probe off, so these are the worker's statements only**; 23 groups of 14.8 sources; 254 MB of the shared Postgres log). A group sends 1,485 statements, 689 ms inside Postgres, 8.2 of them `BEGIN` or `COMMIT`. The top by-property reads (`by_prop ty=… key=…` is the by-property statement split by the type and property in its parameters):

| statement | runs a group | ms inside Postgres each | ms a group | repeats within the job |
|---|---|---|---|---|
| `Claim` by `subject` (the conflict check: the claims about each candidate subject) | **727.7** | 0.654 | **476** | 0 |
| `get_node` (`node_versions LEFT JOIN node_text`) | 211.5 | 0.503 | 106 | 14.8 |
| edges from a node | 118.6 | 0.050 | 6 | 0 |
| `usage_events` insert (the meter, one transaction each) | 87.2 | 0.072 (0.66 in the account, wall) | 6 (57 wall) | 0 |
| edges by id | 60.0 | 0.045 | 3 | 0 |
| edges to a node | 46.7 | 0.124 | 6 | 0 |
| tenant model settings (one per model call) | 41.4 | 0.024 | 1 | **40.4** |
| `Pack` by `target` | 27.9 | 0.613 | 17 | 0 |
| tenant row (one per model call) | 21.4 | 0.075 | 2 | **19.7** |
| head with lineage | 24.8 | 0.042 | 1 | **23.8** |
| `Conflict` by `claims` | 16.1 | 0.579 | 9 | 0 |
| `Claim` by `object` | 13.7 | 0.630 | 9 | 0 |

**Repeats within a job are 118 of 1,485 statements (8 percent), against 34 percent in 0154**; the ones left are the reads 0155 left out on purpose (settings and tenant row once per model call, the lineage head) and 15 `get_node` of nodes this job changed. **What remains is per-item reads: 728 `Claim` by `subject` reads a group, about 51 for each of the 14 sources, none a repeat by the log's parameters** (each is another candidate's subject), which is 69 percent of the time Postgres spends on a group. In the row with the probe on (`hlog`) the same account reads 1,924 statements and 477 repeats a group (101 head reads and 99 `get_node` repeats, against 7 and 15 with the probe off): the probe's searches (about 23 requests in a group's window) are in the process-wide count (see "What went wrong"). The synthetic captures share words ("team", "recorded"), so the number of candidate subjects per source is probably higher than real text would give; the 51 is the harness's number.

## 3. The live rows at 10,000 records, against 0151

One run each, from the same restored 10,000-record tenant (so every row starts at 10,000, where 0151's rows followed one another on a growing tenant), the unpatched `HEAD` build, the default poll (5 s) as in 0151, stub latency 0. `reads` is one session (search then ask at 8 and 64 clients, 20 s each); the write rows are a session each. 0151's numbers are from its 10,000-record segment (`docs/spikes/0151-load-after-worker-reads.md`; its 32-writer save-only row is the repeat at 04:14).

| row | 0151 | **0159** |
|---|---|---|
| save-only, 8 writers: accepted a second (p50 / p95 s) | 97.9 (0.054 / 0.130), a lower bound (captures ran out) | **98.8 (0.046 / 0.129)**, captures ran out in 321 calls |
| save-only, 32 writers | 55.1 (0.414 / 1.54) | **52.7 (0.412 / 1.58)** |
| chat writers 8: accepted a second (save p50 / p95 s) | 26.0 (0.034 / 0.060) | **25.8 (0.037 / 0.072)** |
| chat ask half, 8 writers, p50 / p95 s | not in the table | 0.134 / 0.723 |
| SQL transactions per acknowledged save, 8 chat writers | 314 | 349 |
| queue empty after the 20 s burst, 8 chat writers (jobs queued; jobs a second) | 96 s (1,181; 12.3) | **61 s (1,194; 19.6)** |
| queue empty after save-only 8 writers (12 s) | 214 s (1,399; 6.5) | **126 s (1,401; 11.1)** |
| queue empty after save-only 32 writers | 124 s (765; 6.2) | **61 s (746; 12.2)** |
| readable p50 / p95 s, first 60 sampled (chat 8; save-only 8) | 38.9 / 52.7; 31.0 / 45.8 | 32.8 / 40.1; 25.9 / 33.1 |
| search p95 s, 8 / 64 clients | 0.074 / 0.440 | 0.070 / 0.476 |
| search SQL transactions a request | 109 | 110 and 108 |
| ask p50 s, 8 / 64 clients | 0.324 / 2.133 | **0.414 / 2.936** |
| ask SQL transactions a request | 487 | 483 and 473 |
| read-back | 0 missing, 0 leaks | 0 missing, 0 leaks in every row (acked 596, 1,400, 746) |

**Did saves get slower?** No. The save request (the thing 0157's index write could slow) is the same: 98.8 against 97.9 a second, p50 46 ms against 54 ms with 8 writers; 52.7 against 55.1 with 32 (p50 412 ms against 414, p95 1.58 s against 1.54 s), inside the spread 0151 itself had between two 8-writer rows (26.0 and 19.0). SQL transactions per acknowledged save with 8 chat writers rose from 314 to 349 (11 percent) and ask p50 rose 28 percent (8 clients) and 38 percent (64 clients) with the same number of SQL transactions: the per-call by-property cost, section 1, is the likely reason; I did not prove it by changing it. Search is the same (p95 0.070 against 0.074; 0.476 against 0.440 at 64 clients, 8 percent, one run). The drain after a burst is faster by 1.6 to 2.0 times (11 to 20 jobs a second against 6 to 12), and the last save of the 8-writer chat burst and of the 32-writer save-only burst is stored 61 s after the load ended (0151: 96 and 124 s), just over the 60 s of the target; the save-only 8-writer burst of 1,401 jobs still takes 126 s.

**Head-moved reruns and "summary failed" in the server log** (counted by `table159.py`; the debug line of a rerun is on in my rows, `RUST_LOG=warn,ko_worker::worker=debug`, and was not in 0151, so reruns cannot be compared with 0151):

| row | ingest groups | "head moved: running the job again" (reruns) | reruns a group | "head moved again and again" (counted as failure) | "combined ingest failed" | "summary failed" (all `error_kind=store`) | slow pool acquires |
|---|---|---|---|---|---|---|---|
| chat 8 | 61 | 104 | 1.7 | 1 | 1 | 1 | 0 |
| save-only 8 | 101 | 181 | 1.8 | 1 | 1 | 2 | 0 |
| save-only 32 | 56 | 282 | 5.0 | 2 | 1 | 135 (+1 "job failed … head moved", attempt 0) | 0 |

0151, same rows: "again and again" 1, 1 and 2 (chat 8, save-only 8, save-only 32); "summary failed" 1 (chat 8, repeat row), 0, 136; the 488 I mentioned in 0151's prose is the whole run's total. So 0158's bigger, pinned pack commit **did not change the failure lines**: "again and again" is still 1 or 2 a row, "summary failed" is still about 135 with 32 writers (the thread summary's commit losing the head race to the writers: it belongs to the chat path, not to the packs), and there were no slow pool acquires (0151: 17 in the slow-disk row). What the reruns cost I did not measure: a head-moved rerun repeats the group's work so far, and with 32 writers there are five a group.

## 4. The 0157 migration on a tenant made by the previous code

Done. The older tree (`38b0a0f`, the commit before 0157: 0155 and 0156 in, `node_text` without `ty`) was exported with `git archive` into the scratch directory and built there with its own target directory (8 min 40 s; `CARGO_INCREMENTAL=0`; free space on `/` never under 11.8 GB). With that binary the seed of 10,000 chat saves (8 writers, 349 s writing, 510 s draining the queue; 0 missing, 0 leaks) made the tenant: 110,603 `node_text` rows (20,000 of them `Claim` versions), 200 distinct claim subjects, 288 MB, `node_text` with no `ty` column. A copy was started with the `HEAD` server (`info` log):

| step | what the log and the database say |
|---|---|
| `migrate` (schema statements to "tables up to date") | **7.2 s** (10:20:01.47 to 10:20:08.70): `ALTER TABLE … ADD COLUMN ty`, backfill of `ty` for 110,603 rows in 10,000-row steps, `CREATE INDEX CONCURRENTLY … typed` 1.15 s, attach |
| server listening | 3.5 s after that (10:20:12.2), 11 s after the first line; the first start of the old tenant by the new server is therefore about 7 s later than a normal start |
| the same server restarted twice on the migrated tenant | healthz 4.8 and 3.6 s (the schema statement alone takes 1.0 s every start) |
| size | `node_text` heap 86 MB to 155 MB (every row was rewritten once; the dead versions stay until vacuum); props index 11 to 14 MB; tokens index 26 to 33 MB; primary key 9.4 to 10 MB; **new typed index 14 MB**; the table with its indexes 158 MB to 252 MB (**+94 MB, +60 percent**); database 288 to 382 MB |
| after | `VACUUM (ANALYZE)` of the partition 0.34 s (I do not know how much autovacuum had already done in the 40 s the server ran); all `ty` filled in (0 NULL of 110,603) |

The backfill is linear in the table by its code (a primary-key walk, 10,000 rows a statement, each its own transaction); I measured one size (7.2 s for 110,603 rows, about 0.065 ms a row for the whole migration), so a tenant of ten times the text rows would take about 70 s by that rate and I did not measure that. The migration blocks the start of the server for that time and doubles the heap until vacuum; neither is a problem at this size. All the held rows and live rows above were taken on the migrated tenant after that `VACUUM` (I vacuumed it so autovacuum would not start in the middle of a row; the unvacuumed copy was used by one aborted row only, see "What went wrong").

## 5. The model-latency row

`lat`: the same held backlog (1,260 saves, 2,520 jobs), the stub at 0.2 s a call from the start of the level (the captures made before the release are slower too, about 80 s), accounting on, one run.

| | |
|---|---|
| time to empty | **490.5 s** (5.1 jobs a second, 2.57 saves a second); 0154's baseline at latency 0 was 136 s, this tenant at latency 0 now 100 s |
| the 88 ingest groups | 2,592 ms each, 228.1 s (47 percent of the drain) |
| the 1,260 Remember jobs | **207 ms each, 261.2 s (53 percent)** |
| one group by part | model 1,465 ms (57 percent), SQL 789 (30), other 284 (11), text index 37.5 (1.4), commit 4.3, queue 5.2, vault 1.1, write 4.0; **limiter 0.0** |
| one group by step | extraction 260 (1 call), conflict check 1,104 (14.3 calls: model 476, SQL 494), packs 1,094 (27.8 calls: model 790, SQL 177); the rest 17 to 31 each |
| model calls a group | 43.1 (1 + 14.3 + 27.8): the 0158 reuse does nothing here, it only acts after a head move |
| raw model time a group | 8,804 ms in 43.1 calls (204 ms each), 1,465 ms of wall: on average 6.0 calls in flight |
| one Remember job | model 175.6 of 207.3 ms (85 percent); its 1 call has no one to share the wait with (the lane runs one job at a time) |

**The limiter is not the wait.** The model limiter has 8 places and never queued a call (0 ms in all 88 groups): the pipeline starts at most about 8 calls at a time itself (14.3 conflict-check calls in waves, 27.8 pack summaries in waves of up to 8: 790 ms is 3.9 call times for 27.8 calls), so the group waits for the model in waves, not for the limiter. What the lane waits on is (1) **one Remember job after another, each a lone call: 261 of 490 s**; (2) the two waves of a group (conflict check and packs, 1.27 s of the 1.47 s of model time). SQL counts in the `lat` Remember job (177 statements a job) are not the job's: during a 207 ms job, other requests (the harness's probe) send about 160 statements; the SQL account of a long job in this process-wide count is only an upper bound.

## 6. What to do next, ranked, by this account

Per ingest group of 1,033 ms (90 groups in the 100 s drain; 100 ms a group is 9 s of the 100). At 0.2 s a model call the last two entries change the order.

1. **Get the by-property statement back to its pre-0157 cost per call, without losing the Memory fix.** About 790 by-property reads a group (728 `Claim` by `subject`, 28 `Pack` by `target`, 16 `Conflict` by `claims`, 14 `Claim` by `object`) at 0.55 to 0.65 ms inside Postgres; the statement before 0157 ran the `Claim` by `subject` case in about half the time on the same tenant (0.64 against 1.14 ms, 0.44 against 0.95 ms). By that ratio the group saves about 230 ms (22 percent; **about 20 s of the 100 s**, which is the gap to 0154's 83 s prototype row) and `ask` should return to about 0.32 s at 8 clients (that follows from the statement mix of an ask, not measured). Where to look (measured pieces, not a cause): the two `NULL`-type probes cost 7 percent; the type in the path of the key 15 to 25 percent (one tenant, noisy, `results/0159/byprop-variants.txt`); the expression index has to rebuild `{"t": ty, "p": props}` for every candidate on its recheck, which I did not test. A cheap plan: probe `props` for types that name a value in one type only (Claim by subject, Pack by target) and the typed key for Memory by person, which is what 0157 needed.
2. **Do not read the claims about a candidate's subject again for every claim of every group**: 728 reads a group, no repeats within a job, 476 ms inside Postgres (69 percent of a group's database time; 449 ms of the group's SQL wall). A memory of the claims by subject for the tenant, advanced from the commit log like 0156 does for conflicts, or a candidate limit per new claim, would take away between half and all of it: **110 to 230 ms a group (10 to 20 s of the 100 s)**; the share of reads that repeat across groups (the same subject read by the next group) is not measured, and the synthetic text decides it.
3. **Remember jobs one at a time** (when the model has latency): 1,260 lone model calls are 53 percent of the drain at 0.2 s a call. Running 8 at once, or one call for several chat threads, would take about 230 of the 490 s (47 percent); with latency 0 it is worth 6 s of 100 (the job is 4.7 ms).
4. **The two model waves of a group** (when the model has latency): 42 calls a group, 1.47 s of model wall at 0.2 s. Fewer pack summaries per group (0154 point 5: refresh a pack when a reader asks, or every N groups) takes the packs step from 1,094 ms to a few hundred: up to 35 to 60 s of 490.
5. **The meter**: 87 `usage_events` inserts a group, each its own autocommitted transaction (0.66 ms wall in the account, 57 ms a group): one statement a job saves about 50 ms (5 percent, 5 s of 100).
6. **The reads left within a job** (118 of 1,485 statements: settings and tenant row once per model call, the lineage head 24 times, `get_node` 15): about 30 to 40 ms a group (3 to 4 percent, 3 to 4 s of 100), cheap: the settings and the tenant row can be read once per job if they cannot change during one.
7. **The server's own compute between statements** is 276 ms a group (27 percent, 519 ms of CPU a group): I do not have its split; a profile of the worker thread is the measurement to take before an estimate.

Together 1 to 3 and 5 to 6 would bring the lane from 79 ms a save (100 s for 1,260) to about 45 to 55 ms by this account (my estimate, not a measurement of them together); 50 saves a second (20 ms a save) still needs the packs off the group's path (point 4), as in 0154.

## 7. Not measured

The 0154 baseline binary rerun (so no direct comparison of the machine's speed; see section 1); the `Conflict` by `claims` and `Memory` by `person` statements before and after 0157 in psql (the seed has no conflicts or memories; only their per-call time in the Postgres log, 0.51 to 0.58 and 0.54 to 0.70 ms, with no "before" figure); the cause of the 1.9 times by-property cost; the cost of a head-moved rerun and the pack reuse of 0158 under live writers (reruns are counted, not timed); the live rows with 1, 16 and 64 writers, the `open` row and a restart (0151 had them; the spec did not ask); the migration on a size other than 110,603 rows and on a database with the old tenant under load; more than one tenant; more than one lane; the held backlog with the stub at other latencies (one: 0.2 s); a profile of the server's own compute; tenants with real text (the candidate counts of the conflict check, about 51 subjects read per source, are the synthetic text's).

## 8. What went wrong

- **The first held row was aborted and discarded.** The migrated tenant's snapshot (the copy used by the row) still had the 94 MB of dead versions from the backfill and autovacuum would have run in the middle of a row; I killed my own row (by pid and by name: the runner, harness, server, stub, sampler loop), vacuumed the copy and took the snapshot again. Its partial files were deleted.
- **The process-wide account counts every statement the server runs in a job's window**, not only the worker's: the harness's readable-probe polls up to 60 searches a second during a drain (about 23 requests in a group's window) and their statements are in the counts. In `h1` and `h2` (probe on, as in 0154 and 0153) statements a save are 134 and 133; in `np-h3` (probe off) 122. The time to empty was 100.0, 99.9 (probe on) and 108.4 s (probe off): the probe does not slow the drain, the 8 percent is run-to-run spread. The repeats in section 2 are from the probe-off logged row; the probe-on logged row (`hlog`) counts 1,924 statements and 477 repeats a group, 101 head reads and 99 `get_node` repeats a group of it (against 7 and 15 without the probe) being request handlers, not the worker. The probe-off switch is `KO_LOAD_NO_PROBE=1` (new, default off).
- **The long `lat` jobs' SQL counts are inflated** by the same effect (section 5).
- **A `grep` pattern ending a wait loop matched "error" in a crate name** (`thiserror`): twice a wait ended at once, nothing was lost.
- **Foreground `sleep` is blocked**: waits are `timeout N bash -c 'until …'` loops.
- **The shared Postgres log grew by about 535 MB** (the two logged rows with `log_min_duration_statement = 0` on the harness database for 80 and 70 s: 281 MB and 254 MB; the setting was reset after each; the file is now 534,665,626 bytes). I did not truncate it. **The lead may want to rotate it.**
- My `byprop` experiment variants (an extra index) were built on a restored copy of the tenant only, not on the template; that copy was dropped.

## 9. Deviations from the spec

- Held backlog: three runs of the full row (`h1`, `h2`, and `np-h3` with the readable-probe off), two small logged rows (340 saves, `hlog` with the probe on, `np-hlog` with it off) and the latency row; the spec asked for two runs, a time account, one logged row. The logged rows are small (a quarter of the backlog) to keep the shared Postgres log growth down.
- The held and latency rows ran a patched binary (pause file and accounting, as the spec allows); the live rows the unpatched one. The pause file means the held rows are not the stock binary: the accounting is on in every held row, as in 0154.
- The live rows were taken each from a restored copy of the 10,000-record tenant, not one after another on a growing tenant as 0151 did; `open` and the 1, 16 and 64-writer rows were left out; search and ask are at 8 and 64 clients, one run each.
- The tenant of every row is one made by `38b0a0f` and migrated by `HEAD` (section 4), then vacuumed; not a tenant made by `HEAD` from scratch.
- One earlier plan file was changed: `scripts/load/loadgen.py` has the `KO_LOAD_NO_PROBE` switch (additions only, default off; the earlier plans work as before; `python3 -m py_compile scripts/load/*.py` passes). New: `plans159.py`, `table159.py`, `pglog159.py` (0154's `pglog154.py` with the by-property statement split by type and property), `byprop159.py`.

## Files

`docs/spikes/0159-load-after-job-reads.md` (this file); `spikes/0159-load/`: `port.py` (the by-hand port of the pause file and the accounting, to `a4eb1f9`), `proto.patch` (the result, `git apply`-able on `a4eb1f9`), `spike_acct.rs` (the accounting module, copied from 0154's patch), `restore.sh` (puts `crates/` back), `dbsnap.sh` (seed template and restore), `run_row.sh`, `run_all.sh`, `run_live.sh` (rows), `exp_type_in_path.py` (the by-property variants); `scripts/load/`: `plans159.py`, `plan_seed159.json`, `plan_start159.json`, `plan_fixed159.json` (last one written, the logged row), `plan_live159_{reads,chat8,save8,save32}.json`, `table159.py`, `pglog159.py`, `byprop159.py`, and `loadgen.py` (the probe switch); `acct154.py`, `rows154.py`, `table154.py` from 0154 are used as they are. Results `scripts/load/results/0159/`: every row's level record `NAME.jsonl`, server log, commits by message, transactions, the stub's `/_stats` (held rows), the accounting files gzipped (`acct-*.jsonl.gz`), the accounts as text (`account-*.txt`), the tables (`tables-held-0159.md`, `tables-live-0159.md`), the Postgres-log analyses (`hlog.pglog-analysis.txt`, `np-hlog.pglog-analysis.txt`; not the logs), `byprop-0157-before-after.txt`, `byprop-variants.txt`.

## Cleanup

- `crates/` restored with `git checkout -- crates`; the new file `crates/kernel/src/spike_acct.rs` removed by hand. `git status --short` shows only owned paths. `scripts/adlc lane 0159 --owned-only`: ok.
- Databases `ko_w159`, `ko_w159_old`, `ko_w159_new` dropped (none named `ko_w159*` remain); no other database or schema touched. `/var/tmp/ko-load159` (binaries, the older tree and its target directory, snapshots, results copies, logs) removed; nothing under the repository's `target/` deleted (the stock and accounting builds went into it, `CARGO_INCREMENTAL=0`, no `cargo clean`). No server, stub, harness, sampler or runner process of mine is left (checked with `pgrep`). `python3 -m py_compile scripts/load/*.py` passes; `__pycache__` removed.
- No database URL with a password, master key or token is in a kept file (checked with `grep`).
