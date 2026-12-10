# Spike 0141: the cost of a save and an ask at size after 0137, 0139 and 0140

Measured 2026-12-07 (16:31 to 18:08 UTC, about 97 minutes of machine time) by worker0141, through HTTP, stub model (latency 0), `ko-server` release build of HEAD `73fca4e` on the Postgres store, the 0135 harness
(`scripts/load/`, README "Spec 0141 additions", `plans141.py`, `tables141.py`). No product code changed. Raw results `scripts/load/results/0141-*.jsonl`, tables `results/tables-0141.md`, server logs gzipped in
`results/0141-logs/` (checked: no URL, password or token). Machine: 4 vCPU, 16 GB, shared; Postgres 16 default settings; load average at the start of each row is in the tables. Every row run once.
**Size = number of `Source` nodes (saves) when the row began, counted from the database before every segment**: 1,069, 2,500, 5,999, 9,999. (The 1,000 row is 1,069 because a diagnostic 20 s run of 8 writers, below, preceded it.)

## The answer in plain words

**The reads are much cheaper than in 0135 (an ask at 10,000 records takes 0.47 s, not 1.68 s, and 600 SQL transactions, not 1,286), the worker is 1.3 to 1.6 times faster, but a save still takes longer to finish as the tenant grows and the 60-second target is not met above about 2,500 records. The lexical search in conflict detection is on top, as expected.**
- Accepting a save (8 writers, `capture_save` p50): 0.03 s at every size; 31 to 34 saves per second acknowledged (target 50: 0.6 to 0.7 times). 64 writers: 18 to 21 per second.
- One writer, time to `stored` (job done in the request): **0.30 s at 1,069; 0.44 at 2,500; 0.84 at 5,999; 1.31 at 9,999** (0135: 0.32, 0.78, 1.04, 1.67 at 1,000, 3,625, 5,998, 9,998).
- Worker drain rate (jobs queued after 20 s of 8 writers divided by seconds to an empty queue): **17.8 jobs per second at 1,069; 13.1 at 2,500; 7.9 at 5,999; 4.5 at 9,999** (0135: 13.4, 6.6, 4.7, 3.0). 64 writers: 14.8, 10.4, 7.0, 4.8. Seeding drains: 10.0 per second at about 6,000 (3,965 jobs in 395 s), 5.6 at about 10,000 (4,970 jobs in 881 s; 0135: 3.0).
- Time to readable with 8 writers, p50 / p95, share over 60 s: **36 / 44 s (0 of 61) at 1,069; 40 / 50 s (1 of 62) at 2,500; 47 / 71 s (16 of 61) at 5,999; 107 / 145 s (37 of 61) at 9,999** (the profiled repeat at 9,999: 75 / 123 s, 41 of 60). 64 writers: 30 / 40 s (0), 35 / 51 s (0), 45 / 68 s (12), 62 / 102 s (32 of 60).
- SQL transactions: per ask **272, 373, 577, 600** (0135: 383, 1,035, about 1,500, 1,286); per search 35, 58, 116, 116 (unchanged by these specs); per save with the job inline (1 writer, with its ask) 1,056, 1,072, 1,140, 1,220 (0135: 1,062, 1,132, 1,147, 1,209). Per acknowledged save with 8 writers (the worker's share is not in it) 370, 369, 368, 314 to 360. The per-save cost of the worker was not settled separately (not measured).
- Ask p50 with 8 clients: **0.18, 0.26, 0.41, 0.47 s** (0135: 0.40, 0.95, 1.42, 1.68). 64 clients: p50 1.2, 1.6, 2.9, 3.2 s.
- Gap to the target (50 saves per second each stored within 60 s, search and open under 300 ms p95, 500,000 records): accepted rate 0.6 to 0.7 of target; stored within 60 s with 8 writers met at 1,069 and 2,500 only (16 of 61 late at 5,999, 37 of 61 at 9,999); search p95 at 8 clients 0.03 to 0.11 s (met), at 64 clients 0.17, 0.31, 0.54, 0.58 s (not met above 1,069); open p95 at 64 clients 0.14, 0.16, 0.20, 0.38 s (not met at 9,999); 500,000 records not measured and not extrapolated (the drain rate fell 4 times for 9 times the records, and everything on top is linear in the Claim count).

## Step 1: the property index (300 records, before any size)

First seed of 300 records on a fresh database: **the server scanned the property index 0 times** (`pg_stat_user_indexes`, `node_text_<tenant>_props_idx`: 0 scans, 0 tuples; the type index `node_versions_ty` 8,273 scans). The index exists, is valid (parent and partition), definition `gin (props jsonb_path_ops) WITH (fastupdate=off)`. Cause found, not fixed: the tables of the new tenant had no statistics until autovacuum analysed them at 16:34:54, after the 18-second seed (`pg_stat_user_tables.last_autoanalyze`); the planner then did not pick the index even with `enable_seqscan` off (`by_prop_tx`, `crates/store-pg/src/lib.rs` 316). After the analyse the same server scanned it **23,178 times in a 20 s run of 8 writers** (tuples read 68,020), 1,136,934 scans by the end of the run, 9.9 million tuples (8.7 per scan). Judged: the index is reached; I continued. The first minute of a fresh tenant runs without it (a startup effect; 0135 saw 110 scans in its 299-record seed, so it is timing-dependent, not stable).
The crate's statement (`sql::BY_PROP`, `store_impl.rs` 562, bound by hand in psql as the crate binds it, with `enable_seqscan` off; **not `PgStore::explain_nodes_by_prop`**, which needs a test binary): at 300 records one subject 23 buffers, bitmap OR of two probes of the props index, a Memoize on the version table, **no hash or listing of the Claim versions**; at about 12,000 records, the most claimed subject (166 claims), 1,504 buffers, still the props index, no Claim hash. Not the next thing that grows. (The harness's 0133-style CTE probe still hashes every Claim and shows 193, 499, 1,152, 1,942 buffers at the four sizes; the buffer count follows the subject's claim count.)

## Table (this run against 0135, 0133, 0124, 0122; load average at row start in brackets)

| row | 0122 (8,5xx) | 0124 (6,006 / 7,999) | 0133 (1,000 / 2,498) | 0135 1,000 / 3,625 / 5,998 / 9,998 | 0141 1,069 | 0141 2,500 | 0141 5,999 | 0141 9,999 |
|---|---|---|---|---|---|---|---|---|
| 1 writer, time to stored s | 8.5 to 8.9 | 7.4 / 9.4 | 0.48 / 0.97 | 0.32 / 0.78 / 1.04 / 1.67 | 0.30 (2.1) | 0.44 (2.2) | 0.84 (2.0) | 1.31 (2.2) |
| 8 writers, acked per s | 1.95 | 13.4 / 11.2 | 28.2 / 31.0 | 29.7 / 29.1 / 27.3 / 28.4 | 33.8 (0.8) | 34.4 (0.8) | 32.3 (1.3) | 31.0 (0.9); 29.6 (2.3, profiled) |
| 8 writers, drain jobs per s | 1.25 | 3.9 / 1.7 to 2.1 | 6.6 / 2.6 | 13.4 / 6.6 / 4.7 / 3.0 | 17.8 | 13.1 | 7.9 | 4.5; 4.7 |
| 8 writers, readable p50 / p95 s | 29.9 | 107 / 132 | 50 / 101 | 38 / 50; 61 / 86; 74 / 111; 105 / 180 | 36 / 44 | 40 / 50 | 47 / 71 | 107 / 145; 75 / 123 |
| 8 writers, over 60 s (of about 61) | | | | 1; 32; 36; 47 | 0 | 1 | 16 | 37; 41 |
| 64 writers, acked per s; readable p50 / p95 s | 0 | 2.4 / 0.85 | 17.4; 68 / 133 | 16.5; 36 / 49. 15.7; 52 / 81. 20.2; 67 / 115. not run | 20.7; 30 / 40 | 18.1; 35 / 51 | 17.5; 45 / 68 | 18.5; 62 / 102 |
| search p95 s, 8 / 64 clients | 0.109 / 0.578 | 0.104 / 0.562 | 0.028 / 0.182 | 0.032 / 0.192; 0.078 / 0.478; 0.091 / 0.491; 0.087 / 0.545 | 0.027 / 0.167 | 0.061 / 0.309 | 0.109 / 0.538 | 0.095 / 0.583 |
| open p95 s, 8 / 64 | 0.075 / 0.349 | 0.062 / 0.288 | 0.020 / 0.142 | 0.025 / 0.153; 0.033 / 0.190; 0.040 / 0.209; 0.060 / 0.347 | 0.020 / 0.140 | 0.026 / 0.163 | 0.042 / 0.198 | 0.072 / 0.376 |
| ask p50 s, 8 clients | 1.93 | 1.77 | 0.44 | 0.40; 0.95; 1.42; 1.68 | 0.18 | 0.26 | 0.41 | 0.47 |
| SQL xacts per search / open / ask | 112 / 38 / 1,084 | 113 / 36 / 1,405 | 35 / 32 / 390 | 34 / 31 / 383; 81 / 35 / 1,035; 107 / 36 / 1,500; 109 / 38 / 1,286 | 35 / 32 / 272 | 58 / 34 / 373 | 116 / 35 / 577 | 116 / 38 / 600 |
| SQL xacts per save, job inline (1 writer, with its ask) | 800 | 800 | 1,061 / 1,084 | 1,062; 1,132; 1,147; 1,209 | 1,056 | 1,072 | 1,140 | 1,220 |
| server RSS MB after reads | | 777 to 1,442 | 465 | 135; 227; 475; 596 | 121 | 271 | 590 | 659 |
| database MB (end of segment) | | | | 36; 102; 163; 264 | 40 | 75 | 167 | 275 |
| branch diff s | | 1.5 / 2.0 | 0.26 / 0.53 | 0.28; 0.71; -; 2.26 | 0.27 | 0.50 | 1.78 | 1.98 |

Rates over 20 s windows; drain = (queued + leased after the load) / seconds to an empty queue (includes the worker sharing the machine with later requests); read levels run in the order search, open, ask, then the write rows, so write rows follow 64-client asks (settle levels in between). Each level of 64 writers dropped some asks with `head moved` as in 0135. Seeding: 2,269 saves in 163 s (13.9 per s) to 5,999 and 2,856 saves in 198 s (14.4 per s) to 9,999; the harness progress lines show about 31 saves per second for each 500 records until the queue is 5,000 deep (9,644 records at 80 s), then the last 356 saves took 118 s. Machine load 0.7 to 7.2 (high values follow my own 64-client read levels).

## What is on top

**Statement kinds, sampled from `pg_stat_activity` (database `ko_w141` only, one probe every 0.3 s; statements active at the probe)**. Files `results/0141-notes-pg-activity-*.txt`, sorted by `scripts/load/pgclassify141.py`.

| phase at 10,000 records | probes | text search | by-property read | whole-type listing | node by id | edges | commit / write | branch head / other |
|---|---|---|---|---|---|---|---|---|
| seed drain, queue 5,000 deep (350 statements, 160-char text; 44 listing-or-by-id not separable) | 350 | **59 percent** (207) | 17 (60) | up to 12.6 (44, with by-id) | | 1 | 6 | 4 |
| 8 writers 25 s and the first minute of the drain (full text) | 317 | **59.3** (188) | 21.5 (68) | 6.3 (20) | 2.2 (7) | 4.7 | 1.9 | 4 |
| asks, 8 clients (full text, 98 statements) | 98 | 15.3 (15) | 20.4 (20) | 4.1 (4) | **17.3** (17) | 14.3 | 11.2 | 10.2 branch head / lineage |
| asks, 8 clients (160-char text, 110 statements) | 110 | 17.3 | 31.8 | 30 (listing or by-id) | | 4.5 | 4.5 | 7.3 |

0135's shares during its drain: text search 66, whole-type listings 23, by-property 9. Now: text search 59 to 65, by-property 17 to 21, whole-type listings at most 12.6 (6.3 where the statement text is complete): **the listing share fell by half or more, the text search share is about the same and it is still the top**. The text search statements run 72 to 90 ms on average, up to 265 ms, while the machine serves other work.
`node_versions_ty` (whole-type listings) over the whole run: 1.15 million scans, 64 million tuples, **56 per scan** (0135: 412 million, 588 per scan); the property index 1.14 million scans, 9.9 million tuples.

Stack samples (gdb, `prof.py`; the server's threads are mostly parked, because they wait on Postgres, as in 0135): drain of the seed queue at 10,000 (14 samples, 1 busy: `PgRegistry::list` under `Worker::run_until_idle`, `results/0141-profile-drain-during-seed-10000.txt`); 8 writers under load (6 samples, 22 busy of which 6 parked): `get_node` (3, under `View::present` and `Graph::principal`), `drop_glue::<Node>` under `Graph::scopes_at` (3), `nodes_by_prop_path` (1, `ChatEngine::ask_thread`), `ingest::claims_about` < `Record<Claim>::from_node` (1); drain after the 8 writers (8 samples, 11 busy of which 8 parked): `ko_conflict::detect::detect` < `records_of::<Claim>` < `Record<Claim>::from_node` (1), `detect::Run::claims_about` < `nodes_by_prop` (1), `Graph::principal` < `edges_from` (1, a search request); asks, 8 clients at 9,999 (6 samples, 19 busy of which 6 parked): **13 of 13 busy samples in `View` / `AnswerEngine::ask_as`, 6 of them `PgStore::get_node` < `ScrubbingStore::get_node` < `View::node` / `View::present`** (`__libc_send` the innermost frame, 10 times), 3 `nodes_by_prop_path` (under `View::nodes_by_prop` in `ask_as`), 1 `Authorizer::decide_inner`.

Which of the five you named still shows up:
- **Claim listing for Node packs**: not seen (no `PackBuilder::plan` or `select_with_conflicts` frame in any sample; 0137).
- **`best_pack`'s Pack listing**: not seen in stacks; no sampled statement carries a Pack type filter that can be told apart (the type is a bind parameter), so not proven absent.
- **Person / entity / Topic / Question listings in ingest**: not seen.
- **The lexical step of conflict detection: yes, on top** (59 to 65 percent of active statements in the drain; see cost 1).
- **`View::node` one read at a time in asks: yes** (6 of 13 busy ask samples; 17 percent of ask-time statements are `node by id`; still 600 transactions per ask).
- **One whole-type listing remains: the Claim listing of `ensure_all_claims`** (`crates/conflict/src/detect.rs` 253 to 261, `records_of::<Claim>`, called at 759 for the subject-name substring test), seen in the post-load drain sample (`detect` < `records_of::<Claim>` < `from_node`) and as the `v.ty = $2 ... node_id > $5` paged listing (`nodes_by_type_page`) in 20 of 317 statements. It lists 11,910 Claims at the end of the run.

## The next three costs that grow with the tenant

1. **The lexical step of conflict detection** (caller `crates/conflict/src/detect.rs` 773, `search_text(..., &n.statement, Some(&[Claim]), limit)`; statement `crates/store-pg/src/sql.rs` 72 to 82, `store_impl.rs` 617). Evidence: 59 to 65 percent of active statements during drains; `EXPLAIN (ANALYZE, BUFFERS)` of the broad search (the harness probe, three common words, a statement per size): **40.7 ms and 22,578 buffers at 1,069 records, 88.7 ms / 66,025 at 2,500, 313 ms / 188,239 at 5,999, 451 ms / 307,675 at 9,999, 512 ms / 330,256 at 12,000**: linear in the Claim count. This also explains why the worker slows from 17.8 to 4.5 jobs per second and the time to stored from 0.30 to 1.31 s. Caveat as in 0135: the stub writes templated statements that share words; real text may match fewer rows, but stop words would still. Needed: leave common words out of the query or cap the candidates (spike 0138, a decision is open); not tried.
2. **The Claim listing in `ensure_all_claims` and the per-subject reads of detection and ingest** (`detect.rs` 253 to 261 and 759; `claims_about` `detect.rs` 223, `ingest.rs` 1633). Evidence: one stack sample in the drain at `records_of::<Claim>`; `nodes_by_type_page` in 6 to 13 percent of statements; by-property reads (cheap each: 5.5 to 9 tuples per scan, the plan above) are 17 to 21 percent of statements, 1.1 million scans in the run; the time to stored of one writer grows 4.4 times for 9 times the records. The listing reads every Claim in the tenant for a substring test of the subject's name: it needs an index or a cap, or goes with cost 1.
3. **Asks read one node at a time, and a search costs 116 transactions** (`crates/graph/src/view.rs` 114 `View::node`, `PgStore::get_node` `store_impl.rs` 493; `AnswerEngine::ask_as`). Evidence: transactions per ask 272, 373, 577, 600 (0135 up to 1,500); ask p50 0.18 to 0.47 s; 13 of 13 busy ask samples in `View`; node-by-id 17 percent, edges 14 percent and branch-head lineage lookups 10 percent of the statements during asks; per search 35 transactions at 1,069 and 116 from 5,999 (unchanged by 0137, 0139, 0140), 64-client search p95 0.58 s. Beyond that: server RSS 659 MB and database 275 MB at about 10,000 records (about 26 KB per record), also growing.

## Privacy read-back

11,898 acknowledged chat saves read back (seed segments, every write row, the diagnostic run, the 300-record check; each level's own verify): **0 missing, 0 leaks** (including confidential saves and the harness's leak checks). The database holds 11,910 `Source` nodes; the 12 more than acknowledged are saves whose acknowledgement the client never saw (request timeouts in seeding, 64-writer drops), not read back. Server logs (cumulative per session): 12 `combined ingest failed; running its jobs one by one`, 12 `head moved again and again`, 80 `extraction item skipped`, 25 `summary failed`, 0 `job failed`; jobs table empty at the end (0 dead-lettered). No uploads or interviews.

## Not measured

500,000 records or anything above about 12,000; the crate's own `explain_nodes_by_prop` (psql reproduction instead); a real model with latency; the worker's SQL transactions per save settled (only per acknowledged save and per save with the job inline); stack samples of 64 writers; the ask sample at 64 clients (one 90-probe window caught only 30 statements); 8-writer repeats (two rows at 9,999 differ: readable p50 107 s and 75 s, so the 5,999 to 9,999 step is not known to within that spread); the 5,999 diff reading is one run; no Postgres settings were changed, none was tuned.

## What went wrong

- The first seed (300 records) showed zero property-index scans because the new tenant had no statistics yet; I ran a 20 s diagnostic of 8 writers (767 saves, saved as `results/0141-diag-300-8writers.jsonl`) to find out, which is why the first size is 1,069 and not 1,000.
- `ALREADY` was read from the database before every segment, as asked; the harness's own segment names are 2,500, 6,000, 10,000 and the real counts (2,500, 5,999, 9,999) are the ones used here. The 2,500 segment seeded only 125 saves (the 1,069 row added 1,306).
- My first `pg_stat_activity` sampler cut statements at 160 characters, so "node by id" and whole-type listings could not be told apart in the seed-drain and first ask sets; I made the sampler keep 600 characters from then on (the last two sets). Two samplers started by waiting for a level record that is written at the level's end, so one window fell on the next level; their timing is stated above. Statement ages in the notes are partly negative because of how the age is computed (the sample's own transaction time); ignore them except for the long-running text search rows.
- The final profiled 8-writer row at 9,999 (74.8 s p50) and the unprofiled one (106.6 s) differ by 30 percent; both are reported. gdb samples of the worker were again mostly idle.
- Finished about 97 minutes in, inside the two hours; the report and cleanup took the rest.

## Deviations from the spec

Sizes 1,069, 2,500, 5,999, 9,999 (1,000 / 2,500 / 6,000 / 10,000 asked); the 2,500 size was reached by a 125-save seed after the 1,000 row's writers. Rate "per 500 records" reported from the harness's progress lines for 6,000 and 10,000 only. The full row set including 64 writers was run at every size, with the stack-sample rows at 9,999 only. `nodes_by_prop` plan by psql. A diagnostic run was added. `pg_stat_activity` sampling by a shell loop (not part of the harness).

## Files changed

`scripts/load/plans141.py`, `tables141.py`, `pgclassify141.py`, `README.md` (section), `plan_check141_300.json`, `plan_diag141.json`, `plan_size141_{2500,6000,10000}.json`, `plan_measure141_{1000,2500,6000,10000}.json`,
`results/0141-*.jsonl`, `results/0141-notes-pg-activity-*.txt`, `results/0141-profile-drain-during-seed-10000.txt`, `results/0141-logs/*.gz`, `results/tables-0141.md`, this file.
Cleanup: database `ko_w141` dropped (verified: not in `pg_database`), `/var/tmp/ko-load141` removed (verified), no listener on ports 39700 to 39799, no server, stub, harness, gdb or sampler process left.
