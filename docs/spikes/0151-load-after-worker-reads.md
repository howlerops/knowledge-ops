# Spike 0151: the cost of a save, an ask and a search at size after batch reads, the by-property statement and pack updates

Measured 2026-12-08 02:50 to 04:21 UTC (about 1 h 55 min of machine time, counting the 4.5-minute build) by worker0151, through HTTP, stub model (latency 0), `ko-server` release build of HEAD `ac864bf` (specs 0148, 0149, 0150 landed; `CARGO_INCREMENTAL=0`, built once) on the Postgres store with `KO_INDEX_DIR=/var/tmp/ko-load151/index`, the 0147 harness copied to `*151*` names (`scripts/load/plans151.py`, `tables151.py`, `pgclassify151.py`, `sampler151.sh`, `plan_*151*.json`) and extended (new files `windows151.py`, `commits151.py`; a save-only workload; wall-clock marks). No product code changed. Machine: 4 vCPU, 16 GB, shared; Postgres 16 default settings; load average at row start is in `results/tables-0151.md`. Every row run once. Raw results `scripts/load/results/0151-*.jsonl`; tables `results/tables-0151.md`, `windows-0151.md`, `commits-0151.md`; statement samples `results/0151-notes-pg-activity-all.txt.gz`.

**Sizes (number of `Source` nodes, counted from the database when each segment began): 1,086, 4,882, 6,868, 10,000, and the last rows ran on to 14,631.** The "2,500" and "6,000" seeding steps added nothing: the earlier segment's rows (16 and 32 writers and the save-only rows are new and add saves) had already taken the tenant past those sizes, as happened to 0147's 2,500. So the middle sizes are 4,882 and 6,868, not 2,500 and 6,000, and the comparison with 0147 at those two sizes is by neighbour, not by equal size. 0147's numbers are for 1,084 / 2,500 / 6,000 / 10,000. The empty queue before every row was kept (each write row waited for it).

## The answer in plain words

**At small sizes the three changes help; at 10,000 records the numbers are the same as 0147's, and the target is still far away. The by-property statement itself is much cheaper (EXPLAIN at 10,000: 1.3 to 1.8 ms and 800 to 1,270 buffers, was 7.2 to 7.5 ms and 1,930 to 2,300 buffers) but the worker still drains 12 jobs a second at 10,000 (0147: 13), search still costs 109 SQL transactions (0147: 114) and 64-client search p95 is 0.44 s (0147: 0.41 s). Saves accepted with 8 writers are 26 to 31 a second (0147: 27 to 36), and the write path now loses with more writers: 16, 32 and 64 writers get 22, 18 and 15 a second.**

- **Where the "about 30 a second" comes from.** A writer's cycle in the harness is a chat ask (its own commit and 260 to 490 SQL transactions) and then the save. The save is the cheap half (p50 0.03 s; the ask is p50 0.10 to 0.13 s and p95 0.5 to 0.7 s at 8 writers). Rows that time only the save (new `write_save` rows: the captures are made first) are accepted at **98 a second with 8 writers at 10,000 records (a lower bound: captures ran out in some clients)** and 52 to 55 a second with 32 writers (save p50 0.41 s). So the save request alone is above the target of 50 a second on this machine; the ask in front of it is what holds a chat writer to 26 to 31. With 8 writers the machine's four CPUs are full (server 1.6 to 1.9 cores, Postgres 1.2 cores; the server's threads spent 52 to 63 s of each 20 s waiting for a CPU) and there is no lock wait in the database. **With 16 or more writers the writers wait on one row lock:** `SELECT head_id … FROM branches WHERE tenant = $1 AND name = $2 FOR UPDATE` (`PgStore::lock_branch`, every commit takes it). That statement is 34 to 41 percent of the active statements with 32 writers and 62 to 86 percent with 64 writers, almost all with wait event `Lock/tuple`; commits per second fall from 63 (8 writers) to 38 (32) and 30 (64) at 10,000 records. That is why more writers get less.
- **Pool.** The server's store pool is 16 connections (`crates/store-pg/src/lib.rs:101-102`, no setting) and the control pool is 10 (`crates/control-pg/src/migrate.rs:111`); 26 connections are open when idle. Busy connections (active or idle in transaction): mean 1.5 to 5, p95 4 with 8 writers and 11 to 14 with 32 or 64; at 64 writers at most 16 to 17, and 15 or more in 3 percent of the 0.3 s samples at most. The server logged 17 "time to acquire exceeded slow threshold" warnings (over 2 s, 2.24 s each) in the whole run, all in one row (below). Waits shorter than 2 s are not logged and not measured. So the pool is full only briefly with 64 writers; it is not the ceiling, the row lock is.
- **The worker is one lane.** One job runs at a time for a tenant (`crates/worker/src/worker.rs` `run_once`, `lanes.is_free`; the background drain is one loop, `serve.rs` `spawn_stoppable_drain`), so it can use one core and the drain rate is 1 over the time per job. The database is active in only 45 to 51 percent of the drain's wall time (60 at 1,086); the rest is the server's own CPU. Drain rate at 8 writers: **47, 26, 17, 12 jobs a second at 1,086 / 4,882 / 6,868 / 10,000** (0147: 33 / 26 / 19 and 15 / 13 and 12 at 1,084 / 2,500 / 6,000 / 10,000, first and second row). **The last save of a 20-second burst was stored 30, 48, 67 and 96 s after the load ended** (time the queue took to empty), so "stored within 60 s" is lost from about 6,000 records at 26 saves a second.
- **Times to readable in the tables are for the first 60 sampled saves only** (the probe takes every 4th acknowledgement while fewer than 60 wait, so it covers the first few seconds of the burst). Later saves of a burst wait the drain time above. 0147 used the same probe, so its "within 60 s" has the same blind spot.
- **A slow stretch.** Between about 04:02 and 04:12 two rows ran with the disk's sync very slow (stack samples: 51 of 65 busy threads in `__GI_fsync` under `ko_vault::blobs::write_atomic`; Postgres waits `IO/WALSync` and `LWLock/WALWrite`; save-only 32 writers 4.5 a second, 17 slow-acquire warnings in this one row). A test of 200 syncs afterwards gave p50 0.18 ms, p95 0.23 ms. The cause was not found. Those two rows (the first 32-writer save-only row and the gdb-sampled 32-writer chat row, 0.52 a second) are in the files and in the table, marked, and are not used for any statement here; the 32-writer save-only row was repeated (with stack samples) at 04:12 and gave 55 a second.
- **Everything saved is there:** 0 missing, 0 leaks in every read-back of every row. The server log has 4 "job failed … head moved" (retried; nothing lost) and 18 "head moved again and again: counting it as a failure" from the worker's commit losing a race to the writers, and 488 "summary failed; the turn is kept without one (error_kind=store)" (the chat thread summary commit failing under write load; the turn is kept).

## Numbers beside 0147

0147 sizes 1,084 / 2,500 / 6,000 / 10,000 (second 8-writer rows in brackets); 0151 sizes 1,086 / 4,882 / 6,868 / 10,000.

| row | 0147 | **0151** |
|---|---|---|
| 1 writer, time to `stored` s (job inline) | 0.22 / 0.31 / 0.56 / 0.85 | **0.17 / 0.42 / 0.57 / 0.80** |
| 8 writers, accepted saves per s | 31.1 / 36.2 / 34.2 (27.4) / 27.1 (32.2) | **30.9 / 27.9 / 25.1 / 26.0** |
| 16 writers (new) | n/a | **22.6 / 21.5 / 20.1 / 21.9** |
| 32 writers (new) | n/a | **19.1 / 17.9 / 17.9 / 18.2** |
| 64 writers | 19.4 / 18.1 / 17.4 / 19.7 | **17.0 / 17.1 / 15.1 / 15.3** |
| accepted save p50 s, 8 writers | 0.028 / 0.025 / 0.027 / 0.035 | 0.030 / 0.035 / 0.038 / 0.034 |
| worker drain, jobs per s, 8 writers | 33.3 / 25.7 / 19.2 (15.0) / 13.4 (11.6) | **47.3 / 26.3 / 17.4 / 12.3** |
| drain, 16 / 32 / 64 writers | n/a (64 not given) | 36.0 / 21.9 / 16.9 / 13.0; 31.2 / 19.6 / 16.9 / 13.4; 29.4 / 18.8 / 15.7 / 11.5 |
| drain of the seed (10,000) | 13.9 (3,982 jobs in 286 s) | 12.1 (1,990 jobs in 165 s) |
| seconds for the queue to empty after the 20 s of 8 writers | 42 (1,405 jobs, at 1,084) | 30 / 48 / 67 / 96 (1,414 / 1,275 / 1,168 / 1,181 jobs) |
| readable p50 / p95 s, 8 writers (first 60 sampled saves only) | 25.0 / 26.9; 30.6 / 35.7; 32.6 / 41.9 (39.2 / 50.0); 38.8 / 52.4 (48.3 / 66.2) | 23.9 / 25.7; 26.4 / 30.2; 32.2 / 40.0; 38.9 / 52.7 |
| readable p50 / p95 s, 16 / 32 / 64 writers | 64: 22.7 / 24.0; 25.3 / 29.5; 27.0 / 32.4; 36.0 / 48.9 | 16: 26.2 / 27.8; 30.5 / 34.5; 35.0 / 41.1; 41.3 / 51.7. 32: 27.8 / 29.7; 29.6 / 34.9; 31.2 / 39.8; 35.1 / 47.6. 64: 21.0 / 21.9; 25.5 / 30.2; 26.9 / 33.9; 30.5 / 41.0 |
| search p95 s, 8 / 64 clients | 0.024 / 0.120; 0.046 / 0.216; 0.074 / 0.475; 0.067 / 0.409 | **0.021 / 0.140; 0.061 / 0.392; 0.081 / 0.442; 0.074 / 0.440** |
| open p95 s, 8 / 64 | 0.019 / 0.137; 0.022 / 0.160; 0.039 / 0.160; 0.059 / 0.181 | 0.022 / 0.133; 0.034 / 0.177; 0.046 / 0.213; 0.059 / 0.254 |
| ask p50 s, 8 / 64 clients | 0.16 / 1.14; 0.24 / 1.44; 0.32 / 2.05; 0.37 / 2.24 | 0.119 / 0.887; 0.258 / 1.777; 0.325 / 2.134; 0.324 / 2.133 |
| SQL transactions per search | 35 / 59 / 113 / 114 | **30 / 87 / 101 / 109** |
| per open | 32 / 33 / 36 / 38 | 32 / 34 / 37 / 39 |
| per ask | 282 / 377 / 559 / 567 | **258 / 452 / 513 / 487** |
| per save, job inline (1 writer, includes its ask) | 1,123 / 1,138 / 1,217 / 1,238 | **447 / 476 / 502 / 535** |
| per acknowledged save, 8 writers (the drain is not in it) | 368 / 359 / 370 / 362 | 350 / 345 / 356 / 314 |
| per acknowledged save, 64 writers | about 900 | 888 / 897 / 874 / 871 |
| server RSS MB after the reads / after the write rows | 149 / 496; 281 / 637; 472 / 967; 617 / 1,129 | 150 / 640; 549 / 1,046; 794 / 1,295; 665 / 1,183 (1,261 at 14,631) |
| database MB at segment start | 38 / 73 / 165 / 276 | 38 / 151 / 207 / 287 (454 at 14,631) |
| index on disk MB (`du`, one sample every 30 s) | 2.1 at 2,500; 5.4 at 6,000; 9.3 at 10,000; 11.2 at 11,958 | not sampled at 1,086; 5 at about 4,900; 7 at 6,868; 10 at 10,000; 15 at 14,631 |
| branch diff s | 0.22 / 0.45 / 1.31 / 1.94 | 0.22 / 1.18 / 1.70 / 2.1 |
| leaks and losses | 0 / 0 | 0 / 0 |

Time to `stored` for one writer and the SQL transaction count per save fell by more than half (from 1,238 to 535 at 10,000); the per-search count did not fall (0148's batch read is in the statement mix, 7 to 17 percent of a search's statements, but per-node reads and head reads remain: see "next costs"). The accepted rate with 8 writers is 4 to 27 percent lower than 0147's at the three larger sizes; 0147's own second rows differ from its first by 10 to 30 percent, and every row here was run once, so I do not call that a regression. Server CPU for the 8-writer rows 158 to 192 percent. Rows are the 20 s windows of the harness (1 writer 40 s).

### Save-only rows (new): the save request alone (captures made first, 12 s window, worker draining in the background)

| size | writers | saves accepted per s (n) | save p50 / p95 s | queue empty after load s | note |
|---|---|---|---|---|---|
| 1,086 | 8 | 52.6 (631) | 0.044 / 0.105 | 47 | captures ran out (960 for 873 saves in 14 s): at least 52, about 62 over the whole 14 s |
| 1,086 | 32 | 52.3 (628) | 0.40 / 1.72 | 54 | commit rate 48.5 per s |
| 10,000 | 8 | 97.9 (1,175) | 0.054 / 0.130 | 214 (1,399 jobs, 6.5 per s) | some clients ran out of captures: a lower bound |
| 10,000 | 32 | 4.5 (54) | 4.30 / 11.17 | 9 | **slow-sync stretch, not usable** |
| 10,000 | 32 (repeat, stack samples on) | 55.1 (661) | 0.41 / 1.54 | 124 (765 jobs queued, 6.2 per s) | commits 57 per s human plus 87 per s by the worker |

Saves accepted faster than the worker drains (6 to 12 jobs a second at 10,000) build a queue: 98 saves a second for 12 s left 1,399 jobs and 214 s of work.

### Commits per second in the load window (`commits-0151.md`; from the `commits` table)

| writers | 1,086 | 4,882 | 6,868 | 10,000 |
|---|---|---|---|---|
| 8 chat writers: human commits per s (saves per s) | 77.9 (30.9) | 69.0 (27.9) | 62.9 (25.1) | 63.5 (26.0) |
| 16 | 55.2 (22.6) | 51.2 (21.5) | 47.5 (20.1) | 52.3 (21.9) |
| 32 | 40.7 (19.1) | 37.8 (17.9) | 37.5 (17.9) | 38.1 (18.2) |
| 64 | 33.0 (17.0) | 31.9 (17.1) | 30.1 (15.1) | 29.7 (15.3) |
| save only, 8 / 32 | 46 / 48.5 (lower bound) | | | 92 / 57 |

Human commits are chat turn, save, thread summary and thread create (about 2.4 per chat cycle). The worker's own commits (pack builds, ingest markers, belief) are bursty and add 0 to 87 a second in a window.

## The by-property statement as the server runs it now

The text is `ko_store_pg::sql::by_prop` after 0149 (a materialised candidate scan on the tenant's `node_text` partition by `props @>`, then one primary-key probe per candidate with `LIMIT 1`). I copied it from the crate into `plans151.py` (`BYPROP_NOW`, with the lineage parameters `$3` and `$4` of `main`) and **checked it against 885 samples of the server's own statement in `pg_stat_activity`: the first 572 characters (the sampler cuts at 600) are identical**. It was run as `PREPARE` with the server's parameter types and `EXPLAIN (ANALYZE, BUFFERS, COSTS OFF, TIMING OFF) EXECUTE` (the custom plan), and again with `plan_cache_mode = force_generic_plan` (the plan a prepared statement may switch to after five runs). `ko_store_pg::statement_text` itself was not called (no test binary was built). The plan is the same in all of them: bitmap OR over the two `props_idx` probes (`@>` exact and in-array), a CTE scan, an index scan of `node_versions_pkey` per candidate, and the newest-version subplan per candidate (an index scan backward, `LIMIT 1`). It no longer reads the type's rows.

| size (Source nodes) | statement | subject | candidates | shared buffers | planning ms | execution ms |
|---|---|---|---|---|---|---|
| 1,086 | old (0147's, psql) | arbitrary / most claimed | n/a | 199 / 269 | 0.9 | 0.93 / 0.98 |
| 1,086 | **now**, custom | arbitrary / most claimed | 10 / 22 | **79 / 161** | 0.7 | **0.23 / 0.39** |
| 1,086 | now, generic | most claimed | 22 | 161 | 0.6 | 0.32 |
| 4,882 | old | arbitrary / most claimed | n/a | 1,001 / 1,225 | 1.0 | 3.70 / 4.13 |
| 4,882 | **now**, custom | arbitrary / most claimed | 50 / 82 | **461 / 749** | 0.7 to 0.9 | **0.87 / 1.66** |
| 4,882 | now, generic | most claimed | 82 | 749 | 1.0 | 1.85 |
| 6,868 | old | arbitrary / most claimed | n/a | 1,347 / 1,667 | 1.5 to 1.6 | 7.91 / 9.17 |
| 6,868 | **now**, custom | arbitrary / most claimed | 60 / 106 | **551 / 963** | 0.8 to 0.9 | **1.03 / 1.95** |
| 6,868 | now, generic | most claimed | 106 | 963 | 0.9 | 3.04 |
| 10,000 | old | arbitrary / most claimed | n/a | 1,931 / 2,297 | 1.0 | 7.16 / 7.49 |
| 10,000 | **now**, custom | arbitrary / most claimed | 88 / 140 | **801 / 1,271** | 0.7 to 0.8 | **1.34 / 1.75** |
| 10,000 | now, generic | most claimed | 140 | 1,271 | 0.6 | 1.73 |

(0147's own psql numbers for the old statement: 215 / 287, 516 / 696 (2,500), 1,188 / 1,481 (6,000), 1,921 / 2,311 buffers at 10,000: the old rows here agree.) Cost of the new statement is 4 to 5 times lower at 10,000, but **it still grows with the tenant**: the candidates are all the Claims about the subject, and the most-claimed subject has 22, 82, 106, 140 of them. The buffers are in `results/tables-0151.md`; "read" in a few cells is a page that was not cached.

## Worker drain: the statement mix

`pg_activity` sampled every 0.3 s for the whole run; windows are cut with the harness's own marks (`windows151.py`: `t_from` to `t_idle` of the queue wait). Share of the active statements in the drain after 8 writers (no read-back inside the window); the full table with every other row is `results/windows-0151.md`.

| drain after 8 writers at | active statements | by-property | many nodes at once | node by id | whole-type listing | edges | commit / write | head / lineage | database busy share of the drain's wall time |
|---|---|---|---|---|---|---|---|---|---|
| 1,086 (30 s) | 56 | 21 | 0 | 5 | 14 | 2 | 50 | 5 | about 60 percent |
| 4,882 (49 s) | 82 | 41 | 1 | 5 | 23 | 4 | 17 | 2 | 50 |
| 6,868 (67 s) | 113 | 62 | 1 | 3 | 26 | 3 | 0 | 3 | 51 |
| 10,000 (96 s) | 152 | 64 | 0 | 1 | 22 | 3 | 7 | 1 | 47 |
| the seed drain to 10,000 (157 s, 1,990 jobs) | 238 | 55 | 2 | 2 | 28 | 2 | 6 | 2 | 45 |

(Samples are of time, so a share is a share of the time the database spent executing; "database busy share" is active statements divided by the number of 0.3 s ticks.) **By-property reads are 55 to 64 percent of the drain's statements at 6,868 and above, whole-type listings 22 to 28 percent, many-nodes reads (the 0148 statement) 0 to 2 percent.** Which type the whole-type listings read is a bound parameter and not visible in `pg_stat_activity`; stack samples name `records_of::<Claim>` (in `PackBuilder::plan` < `select_with_conflicts`, 2 of 17 busy drain samples) and `Graph::scopes_at` < `Tx::start_at` (the Scope type, 1). A drain statement is cheap now (the by-property statement 1 to 2 ms), yet the rate did not move: the other half of the drain's wall time is not a statement. The 10,000 stacks of the drain (17 busy samples in two rows): `nodes_by_prop_path` 3 (in `PackBuilder::plan` > `select_with_conflicts`, and in `conflict::detect::gather_candidates` < `Run::claims_about`), `Record<Claim>::from_node` deserialize 1, `Tenant::commit_with` (tantivy) 2.

## Statement mix of the reads and writes (share of active statements, 10,000 records; the 64-writer sentence below is at 6,868)

| row | by-property | many nodes | node by id | whole-type | edges | commit / write | head / lineage | top wait events of the active statements |
|---|---|---|---|---|---|---|---|---|
| search 8 / 64 clients | 0 | 9 / 11 | 36 / 42 | 0 | 28 / 11 | 13 / 26 | 15 / 11 | none 47 / 26, ClientRead 43 / 55 |
| ask 8 / 64 | 53 / 58 | 1 / 6 | 21 / 15 | 0 | 9 / 6 | 14 / 9 | 1 / 6 | none 50 / 63, ClientRead 36 / 28 |
| 8 chat writers, load | 24 | 0 | 14 | 9 | 15 | 19 | 11 | none 48, ClientRead 21, IO/WALSync 14 |
| 32 chat writers, load | 12 | 0 | 20 | 0 | 9 | 17 | 38 | none 27, ClientRead 23, Lock/transactionid 19 |
| 64 chat writers, load | 2 | 0 | 10 | 0 | 11 | 4 | **73** | **Lock/tuple 56**, ClientRead 15 |

At 64 writers at 6,868 the head/lineage statement is 86 percent and `Lock/tuple` 68 percent; the statement is `SELECT head_id AS id, … nextval('ko_seq') … FROM branches WHERE tenant = $1 AND name = $2 FOR UPDATE` (163 of 163 sampled `Lock/tuple` statements in one window, 29 of 29 `Lock/transactionid`). The connections idle in transaction at that time were mostly the same statement (22 of 32 samples): they hold a pool connection while they wait.

## SQL transactions

Per search, open, ask and per save: in the table above (settled by the harness: transactions of the database over the level, divided by requests). A save with its job inline (one writer) is 447 to 535 transactions including the ask that makes the capture; with 8 writers the acknowledged save costs 314 to 356 (the drain is not in it). The worker's own transactions per job were not measured separately.

## Stack samples

gdb samples of the busy threads (`prof.py`; counts are samples of busy threads, small; the process stops during a sample, so a sampled row is slower).

- **Search, 8 clients at 10,000 (23 busy):** `ko_graph::view::View` and `Graph` store calls under `routes::search` 10; `PgStore::resolve` 6 (one `SELECT head_id FROM branches` per store call, `store_impl.rs:260`); `PgStore::get_node` 3; `Authorizer::decide_inner` 1; the index's own candidate step 1.
- **Ask, 8 clients at 10,000 (21 busy):** `View` / `AnswerEngine` 11; `View::nodes_by_prop` > `PgStore::nodes_by_prop_path` 3; `PgStore::resolve` 3; `Authorizer::decide_inner` and `try_cedar` 4 (under `View::present` < `AnswerEngine::seeds`); tantivy collect 1.
- **8 chat writers, healthy (21 busy):** `PgStore::get_node` 5 under `ChatEngine::ask_thread` / `save_capture` (`View::node`), `write_commit` 1, `Tenant::payload` 1, `write_atomic` (fsync) 1.
- **32 save-only writers, healthy (11 busy):** `Tenant::commit_with` (tantivy commit, on blocking threads) 4, `lock_branch` 1, `get_node` 1.
- **32 chat writers during the slow stretch (65 busy):** `ko_vault::blobs::write_atomic` > `fsync` 51 (the per-blob write does a file sync, a rename and a directory sync, `crates/vault/src/blobs.rs:147-175`; the caller is not in the samples), `Tenant::commit_with` 6, `lock_branch` 1. That is what waiting on a slow disk looks like; it does not show that this is the ceiling in the healthy rows (1 of 21 samples there).

What I could not prove about the ceiling: how long the head lock is held per commit (so the commit rate it allows); which part of an ask is CPU and which is waiting (stack samples catch running threads, not tasks that wait on a lock or a socket); that the vault sync is in every save (only seen in samples); the cause of the slow stretch.

## Index, memory, restart

- Index on disk: the table above. First `KO_INDEX_DIR` listing and size sampled only from 03:12 on.
- **Restart, graceful SIGTERM, same database and index directory, queue empty, at 14,631 records (twice):** healthz 6.28 / 5.67 s (0147 at 11,958: 4.05 / 4.13), first search 0.05 / 0.04 s (0.02 / 0.03), first ask 0.16 / 0.19 s, 6.5 / 5.9 s from start to first answer. **The index was reopened and was current, not rebuilt**: the log shows 9 "current" catch-ups in each restart and no "applied" or "rebuilt". The one server start before them (the plan's own, 04:18) found the index 2 nodes behind and applied them (3 "applied" catch-ups, 6 nodes), which is why the file listing before and after differs (one new segment's 12 files; the files before the segment are the same: `results/0151-notes-index-files-*`). Different size from 0147's restart, so the slower healthz is not a like-for-like comparison.
- **Catch-ups over the whole run** (225,318 log lines from `ko_worker::text_search`, debug): current 199,872, applied 25,445 (170,120 nodes read, 6.7 per catch-up), rebuilt 1 (392 nodes, the first start on the empty database). No catch-up rebuilt after the first. Whole-snapshot loads: 17 `ALL_NODES` and 4 `ALL_EDGES` of 16,970 sampled active statements (0.12 percent), all in the first minutes of each segment, which is where the harness runs its own `all nodes` probe and the branch diff and merge; none in any read, write or drain window. The store's text search: 0.
- Step 1, the property index: the server uses it from the seed on (10,890 scans after seeding 300 records, 51,104 after the 8-writer row, 4.65 million at the end; `node_versions_ty` 61.7 million scans at 1.25 tuples per scan, 0147: 41 per scan, which fits the whole-type reads being fewer or by id now; I did not verify that reading).

## Gap to the target

Target: 50 saves a second each stored within 60 s, search and open under 300 ms at p95, one tenant of 500,000 records.

| target | measured at 10,000 records |
|---|---|
| 50 saves a second accepted | chat writers: 26 a second with 8 writers (52 percent), 15 to 22 with more; the save request alone: 98 a second with 8 writers, 55 with 32 (reached) |
| each stored within 60 s | **not met**: the worker drains 12 jobs a second, a quarter of 50; the last save of a 20 s burst at 26 a second was stored 96 s after the load ended; at 98 a second 214 s; sampled saves (first 60) p95 52.7 s |
| search p95 under 300 ms | 8 clients 0.074 s met; **64 clients 0.44 s, not met from about 4,900 records** (0.39 s) |
| open p95 under 300 ms | 8 clients 0.059 s, 64 clients 0.254 s: met |
| 500,000 records | not measured, not extrapolated; the largest size reached is 14,631 |

## The next three costs that grow with the tenant

1. **The worker: one job at a time per tenant, each job's reads and its own CPU grow with the tenant.** Drain 47 → 26 → 17 → 12 jobs a second at 1,086 → 10,000 records, the same as 0147's at 10,000 although the by-property statement is 4 to 5 times cheaper. Evidence: the lane (`crates/worker/src/worker.rs` `run_once`: `lanes.is_free`, one job per tenant; `crates/api/src/serve.rs` `spawn_stoppable_drain`: one loop); statements are 45 to 51 percent of the drain's wall time, 55 to 64 percent of them by-property and 22 to 28 whole-type; the stacks `PackBuilder::plan` > `select_with_conflicts` > `records_of::<Claim>` and `conflict::detect::gather_candidates` < `claims_about` < `nodes_by_prop_path`. Whether 0150's pack update path is taken in these jobs is not shown (the Claim listing in `select_with_conflicts` is still in 2 samples). At 10,000 this drains 12 jobs a second against 50 offered.
2. **Reads one store call at a time, each with its own head read.** 109 SQL transactions per search and 487 per ask at 10,000 (30 and 258 at 1,086); search p95 0.44 s at 64 clients; 0148's batch read is present (7 to 17 percent of a search's statements) but node-by-id (28 to 49 percent), edge reads (16 to 41 percent) and head reads (2 to 16 percent) remain. Evidence: `PgStore::resolve` 6 and `get_node` 3 of 23 busy search samples; code `crates/store-pg/src/store_impl.rs:260` (`resolve`, one query per call), `crates/graph/src/view.rs:260-270` (`present_all` calls `present` one node at a time; a Claim also goes through `redact_erased`), `Authorizer::decide_inner` per node. Unchanged from 0141 (116) and 0147 (114).
3. **The commit path under concurrency: one row lock, and a tantivy commit and a sync outside the database in every save.** 16 or more writers wait on `branches … FOR UPDATE` (`PgStore::lock_branch`; group commit applies only when no expected head is given, `store_impl.rs:292`), commit rate falls from 63 to 30 a second as writers go from 8 to 64, and the worker's own commit loses the race to the writers (4 failed attempts, 18 "head moved again and again", 488 failed thread summaries). Evidence: 38 to 86 percent of the active statements at 32 and 64 writers, `Lock/tuple`; `Tenant::commit_with` in 4 of 11 busy samples of the save-only row; `write_atomic` fsync in 51 of 65 samples in the slow stretch. This is the next ceiling when the CPU is not: a save-only row is 98 a second at 8 writers and 55 with 32.

## Not measured

500,000 records and any size over 14,631; a real model with latency (stub only); the machine at more than 4 vCPUs (the 8-writer ceiling is CPU-bound on this one; not tested with more cores, so what a larger machine would give is open); an open-loop offered rate of 50 a second (the harness is closed-loop: the save-only rows are the nearest); a 16-writer or 64-writer save-only row; stack samples of 64 writers, of searches and asks at sizes below 10,000, and of the drain at sizes below 10,000; the server's own prepared statement plan (the statement was copied and its text matched pg_activity, the plan was not captured from the server; `statement_text` and `explain_nodes_by_prop` were not called); which type the whole-type listings read; statements per drain job; SQL transactions of the worker alone, settled; lock hold time and the number of syncs per save; pool waits under 2 s (only the sqlx slow-acquire warning at 2 s is logged); the cause of the slow-sync stretch (04:02 to 04:12); repeats of any row; the index size at 1,086; the first search after a restart when the index is behind or missing (the plan's own start found it 2 nodes behind and applied them quickly; no larger gap provoked); a restart in the middle of a drain; the share of saves stored within 60 s per save (the probe covers only the first 60 sampled; the last-save times above are the time the queue took to empty, not measured per save).

## What went wrong

- The "2,500" and "6,000" sizes were not measured: my segments added 2,000 to 3,500 saves each (more writer rows than 0147's, and the save-only rows) so the seed step found the tenant already past them. I noticed at the second segment and kept going rather than reseed, because the budget did not allow it. Sizes are 1,086 / 4,882 / 6,868 / 10,000.
- The 8-writer save-only rows ran out of captures (1,086: 960 for 873 saves; 10,000: 1,600 for 1,175 and idle clients), so those rates are lower bounds. The first draft of the plan used 120 captures per writer; the 10,000 plan used 200.
- Slow-sync stretch (see above): two rows are not usable, one was repeated. gdb stops the server for each sample, which slowed the sampled rows (the 8-writer sampled row at the end shows 19 a second); sampled rows are not listed as measurements of rate.
- The sampler (one `psql` call every 0.3 s, two to three times the work of 0147's one query) sees a statement only if it is running at the tick; shares are of time. Windows hold 29 to 238 statements for the drains and 43 to 916 for loads.
- The 1-writer rows have the inline job inside the request, so their transactions include the job; the read rows were run directly after write rows' leftovers in a few cases (load average at the row start 1.6 to 7.0 for reads, in `tables-0151.md`).
- A tracked copy of some of my kept files was made by the lead while the run was going (the WIP commit); I made no git change.

## Deviations from the spec

Sizes as above; `explain_nodes_by_prop` and `statement_text` replaced by the copied statement checked against `pg_stat_activity`; debug log level as 0147 (`warn` plus `debug` for `ko_worker::text_search`); the restart was run twice at 14,631 only; the kept server log is the lines that are not catch-up lines plus 100 first and every 2,000th catch-up line (the whole log was 54 MB); save-only rows, 16 and 32 writers, wall-clock marks, `windows151.py` and `commits151.py` are additions to the harness (earlier plans keep working: `run_level` takes `pre=0` by default and `run_matrix.py` only adds fields to records).

## Files changed

`scripts/load/plans151.py`, `tables151.py`, `pgclassify151.py`, `windows151.py`, `commits151.py`, `sampler151.sh`, `plan_check151_300.json`, `plan_size151_{2500,6000,10000}.json`, `plan_measure151_{1000,2500,6000,10000}.json`, `plan_extra151_10000.json`, `loadgen.py` (the `write_save` workload, `precreate`), `run_matrix.py` (wall-clock marks, `{tenant_simple}` `{lines}` `{maxs}` placeholders, `pre`), `README.md` (section for 0151), `results/0151-*.jsonl`, `results/0151-notes-*`, `results/0151-logs/*.gz`, `results/tables-0151.md`, `results/windows-0151.md`, `results/commits-0151.md`, this file. Run with `KO_LOAD_API_PORT=39811 KO_LOAD_API2_PORT=39812 KO_LOAD_STUB_PORT=39810 KO_LOAD_PG_DB=ko_w151 KO_LOAD_ROOT=/var/tmp/ko-load151 KO_LOAD_BIN=/var/tmp/ko-load151/ko-server`. Cleanup: database `ko_w151` dropped, `/var/tmp/ko-load151` removed, no listener on ports 39800 to 39899 and no `ko-server`, harness or sampler process left (verified).
