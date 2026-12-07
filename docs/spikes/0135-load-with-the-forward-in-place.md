# Spike 0135: the cost of a save at size with reads by property in effect

Measured 2026-12-07 by worker0135, through HTTP, stub model (latency 0), `ko-server` release build of HEAD `587e5ee` on the Postgres store, the 0133 harness
(`scripts/load/`, README "Spec 0135 additions"). No product code changed. Raw results `scripts/load/results/0135-*.jsonl`; tables printed by `python3 -I tables135.py`
(`results/tables-0135.md`); server logs gzipped in `results/0135-logs/` (checked: no URL, password or token). Machine: 4 vCPU, 16 GB, shared; Postgres 16 default settings;
load average at the start of every row is in the tables. Every row run once. **Size = number of `Source` nodes (saves) when the row began**: 1,000, 3,625, 5,998, 9,998.
(The harness names two segments "2,500" and "10,000" after a wrong `ALREADY`; the real counts are used everywhere here.)

## The answer in plain words

**The forward works and the worker is about 2.5 times faster than in 0133, but a save still gets slower to finish as the tenant grows, and the 60-second target is not met above about 1,000 records.**
- Accepting a save (`capture_save` p50 with 8 writers): 0.03 s at every size; 27 to 30 saves per second acknowledged with 8 writers at 1,000, 3,625, 5,998 and 9,998 records (target 50: about 0.55 times).
- One writer, time to `stored` (queue empty, job done in the request): **0.32 s at 1,000; 0.78 s at 3,625; 1.04 s at 5,998; 1.67 s at 9,998** (0133: 0.48 at 1,000, 0.97 at 2,498; 0124: 7.4 s at 6,006).
- Worker drain rate, measured as jobs queued after 20 s of 8 writers divided by the time to an empty queue: **13.4 jobs per second at 1,000; 6.6 at 3,625; 4.7 at 5,998; 3.0 at 9,998**. Seeding drains: 8.5, 4.7 and 3.0 per second at about 3,600, 6,000 and 10,000 (5,000 jobs took 1,633 s). 0133: 6.6, 2.6, 1.4 to 2.4 at 1,000, 2,498, 7,000.
- Time to readable with 8 writers, p50 / p95, share over 60 s: **38 / 50 s (1 of 61) at 1,000; 61 / 86 s (32 of 61) at 3,625; 74 / 111 s (36 of 61) at 5,998; 105 / 180 s (47 of 61) at 9,998.** 64 writers: 36 / 49 s (0 of 60), 52 / 81 s (21), 67 / 115 s (33). 0133: 50 s at 1,000, 101 s at 2,498.
- Gap to the target (50 saves per second each stored within 60 s, search and open under 300 ms p95, 500,000 records): accepted rate 0.55 to 0.6 of target; stored within 60 s met only at 1,000 records (8 and 64 writers); search p95 at 8 clients 0.03 to 0.09 s (met), at 64 clients 0.19 s at 1,000 then 0.48, 0.49, 0.54 s (not met above 1,000); open p95 at 64 clients 0.15, 0.19, 0.21, 0.35 s (not met at 9,998); 500,000 records not measured and not extrapolated (the drain fell 4.5 times for 10 times the records).

## Step 1: the property index (300 records, before any size)

At 299 records the server alone had scanned the property index **110 times** (`pg_stat_user_indexes`, before my own `EXPLAIN`s; 114 after them), and the type index 7,768 times: `nodes_by_prop` now reaches the index.
At the end of the run: props index 693,200 scans, 3.8 million tuples read (5.5 per scan); `node_versions_ty` (whole-type listings) 700,837 scans, **412 million tuples read (588 per scan)**.
Plan of the crate's statement, bound as the crate binds it (PREPARE with the lineage as arrays, `enable_seqscan` off, as `by_prop_tx` does; a psql reproduction, **not the crate's `explain_nodes_by_prop`**, which needs a test binary):
at 299 records 79 buffers, 0.30 ms; at 9,998 records, most claimed subject, 648 buffers, 4.05 ms (generic plan 1.9 ms). **No hash of every Claim version row** in this form (a nested loop with a Memoize over the bitmap of the property index); the 0133-style CTE form
still hashes every Claim (8.4 ms and 456 buffers for an arbitrary subject, 11.0 ms and 616 for the top one at 9,998; the probe in the harness). The buffer count follows the subject's own claim count, not the whole type. Not the next cost.

## Table (this run against 0133, 0124, 0122; load average at row start in brackets)

| row | 0122 (8,5xx) | 0124 (6,006 / 7,999) | 0133 (1,000 / 2,498 / 7,066 queue) | 0135 1,000 | 0135 3,625 | 0135 5,998 | 0135 9,998 |
|---|---|---|---|---|---|---|---|
| 1 writer, time to stored s | 8.5 to 8.9 | 7.4 / 9.4 | 0.48 / 0.97 / queue | 0.32 (2.2) | 0.78 (2.6) | 1.04 (2.1) | 1.67 (2.2) |
| 8 writers, acked per s | 1.95 | 13.4 / 11.2 | 28.2 / 31.0 / 23.8 | 29.7 (0.8) | 29.1 (0.9) | 27.3 (0.9) | 28.4 (0.8, profiled) |
| 8 writers, drain jobs per s | 1.25 | 3.9 / 1.7 to 2.1 | 6.6 / 2.6 / 1.4 to 2.4 | 13.4 | 6.6 | 4.7 | 3.0 |
| 8 writers, readable p50 / p95 s | 29.9 (8,574) | 107 / 132 | 50 / 101 | 38 / 50 | 61 / 86 | 74 / 111 | 105 / 180 |
| 64 writers, acked per s; readable p50 s | 0 | 2.4 / 0.85 | 17.4 / 17.2; 68 / 133 | 16.5; 36 | 15.7; 52 | 20.2; 67 | not run |
| search p95 s, 8 / 64 clients | 0.109 / 0.578 | 0.104 / 0.562 | 0.028 / 0.182 (1,000); 0.085 / 0.561 | 0.032 / 0.192 | 0.078 / 0.478 | 0.091 / 0.491 | 0.087 / 0.545 |
| open p95 s, 8 / 64 | 0.075 / 0.349 | 0.062 / 0.288 | 0.020 / 0.142 (1,000); 0.047 / 0.219 | 0.025 / 0.153 | 0.033 / 0.190 | 0.040 / 0.209 | 0.060 / 0.347 |
| ask p50 s, 8 clients | 1.93 | 1.77 | 0.44 (1,000); 1.55 | 0.40 | 0.95 | 1.42 | 1.68 |
| SQL transactions per search / open / ask | 112 / 38 / 1,084 | 113 / 36 / 1,405 | 35 / 32 / 390 (1,000) | 34 / 31 / 383 | 81 / 35 / 1,035 | 107 / 36 / about 1,500 | 109 / 38 / 1,286 |
| SQL transactions per save with job inline (1 writer, with its ask) | 800 | 800 | 1,061 / 1,084 | 1,062 | 1,132 | 1,147 | 1,209 |
| server RSS MB after reads | | 777 to 1,442 | 465 | 135 | 227 | 475 | 596 |
| branch diff s | | 1.5 / 2.0 | 0.26 / 0.53 | 0.28 | 0.71 | not read | 2.26 (reduced row, 1 round) |

Rates over 20 s windows; drain = (queued + leased after the load) / seconds to an empty queue, so it includes the worker sharing the machine with later requests. 64 writers dropped about 130 to 170 asks per row with `head_moved` (as in 0133).
Seeding by chat saves (8 writers): 8.4 saves per second to 1,000 (701 saves), 10.0 (1,500), 11.0 (1,325), 16.4 (2,923) in the later segments; 0133: 19 per second with its queue unfinished. Database size 36 MB at 1,000, 102 at 3,625, 163 at 5,998, 264 at 9,998 (about 26 KB per record).

## What is on top (database side sampling, because the server's threads are mostly waiting)

At 9,998 records, during the drain of the seed queue (4,600 jobs), `top` showed one Postgres backend at 100 percent CPU and the server threads mostly parked. Stack samples of the server (gdb, `prof.py`) were therefore mostly idle
(6 of 8 busy-thread samples were the parked main thread); the useful sampler was `pg_stat_activity` (200 probes; `results/0135-notes-pg-activity-during-seed-10000-drain.txt`): of 77 active statements in the second set, **51 (66 percent) were the lexical search statement** (`SEARCH`, `crates/store-pg/src/sql.rs` 74 to 82), mean running age 79 ms, up to 201 ms; **18 (23 percent) were whole-type node listings** (`LEFT JOIN node_text`, mean 33 ms); 7 were `nodes_by_prop` (9 percent). The first set (80 probes) agreed: 25 lexical, 20 listings, 6 by-prop of 53.

**Cost 1 (grows with the tenant): the lexical step of conflict detection.** Caller `crates/conflict/src/detect.rs` 773 (`search_text(..., &n.statement, Some(&[Claim]), limit)`), implemented at `crates/store-pg/src/store_impl.rs` 603 with `sql.rs` 74 to 82. It matches rows whose `tokens` overlap the claim's own words with `&&` and then counts overlap per row.
With a real Claim statement of the run (11 words) at 9,998 records, `EXPLAIN (ANALYZE, BUFFERS)` of the statement as bound: **152.8 ms, 255,803 buffers**; the GIN index returns **46,082 rows** (every Claim version, because common words such as "the", "by", "at", "was", "team", "marker", "recorded" are in the token set), probes `node_versions` for each, keeps 7,866, sorts for the top 32.
The `search_broad` probe (three of those words, no type filter) went 48.6 ms at 1,000 records to 445.5 ms (201,262 buffers) at 9,998. Caveat: the stub model writes templated statements that all share words, so real text may match fewer rows; stop words would still. Linear in the Claim count. Needed: leave common words out of the query or cap the candidates; not tried.
**Cost 2: whole-type listings in the worker.** `nodes_by_type` samples 18 of 77; type index `node_versions_ty` read 412 million tuples in the run against 3.8 million for the property index. Gdb samples (8 under load, 12 in the drain at 9,998): `PackBuilder::plan` < `select_with_conflicts` < `records_of::<Claim>` < `nodes_by_type` (3 of the 4 busy worker samples; `crates/packs/src/build.rs` 477 per 0133, not re-read) and `ko_conflict::detect::detect` (1). The listing 0129 left (Claim for Node targets) shows; `ensure_all_claims` (`detect.rs` 759) cannot be told apart from it in these samples. Person, entity, Topic and Question listings (0130) and the Claim listing under a named subject (0131): not seen.
**Cost 3: asks read one node at a time.** 23 busy ask samples at 9,998 records, 13 of 17 non-parked in `Store` < `View` < `AnswerEngine::ask_as` (`PgStore::get_node` < `ScrubbingStore::get_node` < `View::node`: 5 + 2 + 1 samples, 11 with `__libc_send` as the innermost frame), 1,286 transactions per ask, 4.55 asks per second at 8 clients, p50 1.68 s, 64 clients p95 17.4 s. `best_pack`'s Pack listing is not isolated (1 `nodes_by_type`, 1 `Authorizer::decide_inner`). Code lines as in 0133 (`crates/graph/src/view.rs` 79 to 85, `crates/answer/src/engine.rs` 563), not re-read.
Eight writers at 9,998 (6 samples under load, 21 busy of which 6 parked): `get_node` 3, `node_from_row_as` 3, `ChatEngine::ask_thread` < `View` chains, one `nodes_by_prop` under `ingest::claims_about`. `PgQueue::unfinished` / `work_state` (0136) did not appear.

## Privacy read-back

10,796 acknowledged chat saves read back (seed segments and every write row, including confidential saves and the harness's leak checks): **0 missing, 0 leaks.** Server logs: 45 sessions' cookie warnings, 480 `extraction item skipped`, 79 `head moved again and again`, 74 `combined ingest failed; running its jobs one by one`, 47 `summary failed`, 5 `job failed` (`head moved`); no job dead-lettered (jobs table empty at the end). No uploads or interviews.

## Not measured

64 writers at 9,998 records; a separate unprofiled 8-writer row at 9,998 (the one row is profiled; its acks per second look the same as the others); 3 or more branch rounds at 9,998; the diff at 5,998; stack samples of 64 writers; the crate's own `explain_nodes_by_prop` (psql reproduction instead); a model with latency; sizes above 9,998; 500,000 records. The 1,000-record seed drain (5.8 s) is not a drain rate (the queue was almost empty when the writing stopped). The 10,000 row has one writer for 40 s (23 saves), 8 writers 25 s with 6 + 8 gdb samples. One stack-sample set of the server's drain was taken by hand (`results/0135-profile-drain-during-seed-10000.txt`).

## What went wrong

- I passed `ALREADY = 1000` to the second seed segment after the measure rows had added 1,032 saves, so the harness's segment names are wrong; I counted `Source` nodes from the database for the later ones (4,675, 7,077) and the tables use the counts from the `types` probe. Seeding to 10,000 therefore started from 7,077 and ended at 9,998.
- Draining dominated: 1,633 s for the last seed queue (about 27 minutes of 115). To stay inside the two hours the largest size got a reduced set (no 64 writers). The run took about 115 minutes of machine time.
- gdb samples of the worker were mostly idle (it waits on Postgres); I found the lexical search through `pg_stat_activity`, which is not a stack but names the statement.
- An early attempt to copy my psql helper scripts into the results was refused by the sandbox because they contain the database URL; they stay in the scratch directory and were removed. The plans do not contain it.

## Deviations from the spec

Sizes 1,000, 3,625, 5,998, 9,998 (not 2,500 and 6,000 exactly). Largest size: reduced row set. `nodes_by_prop` plan by psql `PREPARE`/`EXECUTE` of the crate's statement text. `pg_stat_activity` sampling added.

## Files changed

`scripts/load/plans135.py`, `tables135.py`, `README.md` (section), `plan_*135*.json`, `results/0135-*.jsonl`, `results/0135-logs/*.gz`, `results/0135-notes-pg-activity-during-seed-10000-drain.txt`, `results/0135-profile-drain-during-seed-10000.txt`, `results/tables-0135.md`, this file.
