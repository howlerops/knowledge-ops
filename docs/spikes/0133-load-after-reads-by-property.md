# Spike 0133: the cost of a save at size after 0125 to 0132

Measured 2026-12-07 by worker0133, through HTTP, with the stub model (latency 0), `ko-server` on the Postgres store, the 0122/0124 harness
(`scripts/load/`, README section "Spec 0133 additions"). No product code changed. Raw results: `scripts/load/results/0133-*.jsonl`; the tables
below are printed from them by `python3 -I tables133.py` (`results/tables-0133-against-0124-0122.md`) and `python3 -I tables122.py results/0133-*.jsonl`
(`results/tables-0133.md`). Server log of the last session, gzipped and checked for URLs, passwords, secrets and tokens (none): `results/0133-logs/`
(the harness overwrites the log with each session's, so the logs of the first three sessions are gone).
Baselines: `docs/spikes/0122-load-on-the-postgres-store.md`, `docs/spikes/0124-load-after-the-source-read-fix.md`.

**This run did not reach what the spec asked for, and the reason is the finding.** Planned: clean rows at 1,000, 6,000 and 10,000 records. Done: clean rows at
**1,000 and 2,498 records**; at **7,066 records** the queue of ingest jobs could not be drained in the budget (about 5,300 jobs left after 41 minutes of
draining), so the rows there have a backlog behind them and are marked. 10,000 records was not reached. Nothing above 7,066 is measured.

**Privacy: 0 leaks, 0 missing, in 6,405 acknowledged chat saves read back** (seed A 998; measure rows at 1,000: 79 + 638 + 349; seed to 2,498: 2,498; the four
write rows after it: 41 + 712 + 348 + 742; every read-back includes the confidential saves, 46 of the 998 and 138 of the 2,498 at the seeds, and the leak checks of 0124's harness). **Not read
back: about 6,300 acknowledged saves** (the 5,000 of segment B, which I stopped while its queue was undrained, and the 1,277 of the 7,066-record write rows, run with
`no_wait`): their jobs were never finished, so a read-back would say "missing" for a reason that is not a loss. Leaks were therefore not checked for those either. No uploads
or interviews were run (out of scope).

## The answer in plain words

**After 0125 to 0132 a save is no cheaper to finish at size than before. The worker is slower than in 0124.** Taking a save in is as cheap as in 0124
(0.03 to 0.2 s; 28 to 31 saves per second acknowledged with 8 writers at 1,000 and 2,498 records, 24 at 7,066), and with one writer on an empty queue a save is
stored in 0.48 s at 1,000 records and 0.97 s at 2,498 (0124: 1.26 s at 1,000, 7.4 s at 6,006, 9.4 s at 7,999; I have no clean 1-writer row above 2,498 because the queue
was never empty). But the worker that makes a save readable did **1.4 to 2.0 jobs per second at 7,000 records** (polled: 2.4 per second while 8,500 were queued, 1.4 at
5,400; 0124: 3.4 at 6,009 and about 2 at 8,000), **1.4 to 2.6 at 2,498 records** (2.6, 1.8 and 1.4 in the drains of the three write rows), and 4.2 to 6.6 at 1,000. At 7,066 records, 5,333 jobs were still queued after 41 minutes of draining. With 8 writers
the median time from acknowledgement to readable is **50 s at 1,000, 101 s at 2,498 (46 of 60 over 60 s)**, 0124's 52 s at 1,000 and 107 s at 6,006 (45 of 60): no better, at a smaller size.
With 64 writers it is 68 s and 133 s (37 and 51 of 60 over 60 s; 0124: 19 s and 22 s with 6 and 2 saves per second acknowledged: the faster the front door takes saves in,
the longer the queue).

**Why: the fix of 0128 to 0132 is not in effect in the server.** `nodes_by_prop` is answered from its index in the store crate (checked below on the live database
with `EXPLAIN`), **but the running server never uses that path**: `ko-server` wraps the store in `ScrubbingStore` (`crates/api/src/main.rs` 172), which forwards `nodes_by_type` (249 to 256) and
not `nodes_by_prop`, so every call falls to the trait's default (`crates/store/src/store.rs` 95 to 108): list the whole type, decode every node, filter in memory. Three
independent pieces of evidence (below): stack samples name `ScrubbingStore::nodes_by_prop` calling `nodes_by_type`; the database's own counters show the props index scanned 8 times in
the whole run (all by my four `EXPLAIN`s) against 90 million rows read through the type index; the drain got slower, not faster. The listing is now done **once per subject** instead of once per job, so it can cost more than before.
Not fixed here (out of scope); the one-line cause is the missing forward.

Against the target (50 saves per second, each stored within 60 s, search and open under 300 ms at p95, 500,000 records): **accepting**, 28 to 31 saves per second with 8 writers
at up to 2,498 records (1.6 to 1.8 times short); **stored within 60 s: not met at any size measured with 8 or 64 writers** (median 50 s at 1,000 records, and the p95 74.7 s);
**search and open**: met at 8 clients at every size; at 64 clients search p95 is 0.56 s at 7,066 records (not met; 0.27 s at 2,498, met); open p95 0.22 s at 7,066 (met);
**500,000 records**: not measured, and nothing is extrapolated from a drain that already failed to keep up at 7,000 (a queue of 9,800 jobs left 5,300 after the 41 minutes it had).

## Machine and method

- 4 vCPU, 16 GB, shared with other agents; Postgres 16 on 55432, default settings, my database `ko_w133` (dropped). The 1-minute load average at the start of every row is in the tables below
  (0.7 to 7.6; the high ones follow my own 64-client read levels). `server_sched` (on-CPU against runnable-waiting seconds) is in the records. Treat throughputs as lower bounds of a shared machine.
- Source: HEAD `4da2092` ("Land 0129 to 0132 ..."), `CARGO_INCREMENTAL=0 cargo build --release -p ko-api --bin ko-server` (4 min 19 s, it waited on other builds), copied to the scratch directory, sha256 `474fc8d13348bbee...`. The working tree
  had no product changes of its own (`git status`: only `scripts/load/run_matrix.py`, mine). Same environment as 0124 (`KO_STORE=postgres`, one database, group commit on, `RUST_LOG=warn`).
- Sessions, in time order (all with `plans133.py`, the 0124 levels): **A** seed to 1,000 by chat saves (8 writers), then **measure-1000** (SQL probes, branch operations, search/open/ask at 8 and 64 clients, with a settle after each ask level, then 1, 8, 64 writers with a settled queue before each).
  **B** seed from 1,000 to 6,000 (the harness count), stopped by me while draining (see "What went wrong"); the database then held 7,066 `Source` nodes because the measure rows had added 987 saves. **Backlog** (`measure-7000-backlog`): the same reads and writes at 7,066 records with 5,300 to 7,700 jobs queued,
  write rows with `no_wait`. **Mid** (a new database): seed to 2,498, drain (595 s), then the full measure set with stack samples (asks at 8 clients; 8 writers under load and in the drain).
- Spread: as 0124, 30 percent from 0122's repeats ("inside spread" below is a generous bound, not a statistic); every row run once.
- "Records" is the number of `Source` nodes (saves), as in 0124. SQL transactions per ack include the ask that precedes each save (`write_chat`), as in 0124's table.

## 1. Seeding by chat saves (8 writers), against 0122 and 0124

| band | 0122 per s | 0124 per s | 0133 per s (queue at that point) |
|---|---|---|---|
| first 500 | 13.3 | 23.4 | segment A 37 (queue 972); mid 31 (975) |
| to 1,000 | 3.4 | 4.4 | A: 7.7 over all 1,000 (129 s); mid 29 |
| 2,000 to 2,500 | | | mid: 500 in 80 s (6.2), queue 3,538 at 2,500 |
| B, 1,000 to 6,000 | 1.7 (999 to 6,009) | 11.4 over 4,353 | 19 at the start, 12.5 over the last 500; 5,000 in 260 s (19 per s) |

Drain after the writing stopped: **A (998 saves): 7.2 s** (0124: 8.1 s); **mid (2,498 saves): 595 s** (3,538 jobs queued when the writing stopped: 5.9 per second); **B: not drained** (9,803 queued at 10:00:51; polls by hand in `results/0133-notes-seed-B-drain-polls.txt`):

| time | queued jobs | rate since the last poll |
|---|---|---|
| 10:00:51 | 9,803 | |
| 10:09 | 8,585 | 2.4 per s |
| 10:19:22 | 7,270 | 2.0 per s |
| 10:30:04 | 6,278 | 1.6 per s (25 gdb samples in it) |
| 10:40:07 | 5,413 | 1.4 per s |

0124's drain of the same kind of queue, 0 to 6,009 records, 8,700 jobs: 3.4 per second (2,529 s). Here 4,389 jobs (9,822 to 5,433) took 2,356 s: 1.9 per second, falling as the Claim nodes grew (4,403 Claims at 7,066 records, ingested 4,383 of 7,066 saves).
Machine load during this drain was 1.1 to 1.9, below 0124's.

## 2. Writes at each size (`write_chat`: ask then save)

"readable" is `ack_to_readable` (every 4th acknowledged save polled by its author, once a second): p50 / p95 s, n sampled, over 60 s. Load is the 1-minute average at the start of the row.
The 7,066-record rows have a queue of 5,100 to 7,700 jobs in front of them: acks per second and times to accept are valid, `work` is `accepted` because of the queue (not because of the save), and **readable, drain and read-back were not measured**.

| records | writers | ack/s | save `capture_save` p50 s | `work` | drain s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load |
|---|---|---|---|---|---|---|---|---|
| 1,000 | 1 | 1.9 (76, 40 s) | 0.48 | stored | 0 | 0.8 / 1.1 (19, 0) | 1,061 (settled, idle 1.4 to 2.2 per s) | 1.9 |
| 1,000 | 8 | 28.2 (563) | 0.03 | accepted | 192 | 49.9 / 74.7 (60, **20**) | 419 (settled) | 0.8 |
| 1,000 | 64 | 17.4 (348; 138 `head_moved` of asks) | 0.13 | accepted | 158 | 68.5 / 114.9 (60, **37**) | 1,178 (settled) | 0.7 |
| 2,498 | 1 | 1.0 (40) | 0.97 | stored | 0 | 0.4 / 1.0 (9, 0) | 1,084 (settled, 3.2 per s) | 1.6 |
| 2,498 | 8 | 31.0 (619) | 0.03 | accepted | 558 | 100.7 / 168.6 (60, **46**) | 391 (settled) | 0.8 |
| 2,498 | 64 | 17.2 (343; 133 `head_moved`) | 0.13 | accepted | 361 | 132.8 / 252.1 (60, **51**) | 1,179 (settled) | 0.9 |
| 2,498 | 8, with 6 + 8 gdb samples | 27.0 (742) | 0.03 | accepted | 1,066 | 186.9 / 318.9 (60, **55**) | 359 | 2.2 |
| 7,066 (queue) | 1 | 10.2 (406, 40 s) | 0.03 | accepted | not measured | not measured | 246 (not settled: the worker runs) | 4.2 |
| 7,066 (queue) | 8, with 6 gdb samples | 23.8 (596, 25 s) | 0.07 | accepted | not measured | not measured | 430 (not settled) | 2.8 |
| 7,066 (queue) | 64 | 13.8 (275; 110 `head_moved`) | 0.20 | accepted | not measured | not measured | 1,150 (not settled) | 4.3 |

Reading:
- **Time to `stored` for one writer** (the job runs inside the request when the queue is short): 0.48 s, 0.97 s at 1,000 and 2,498 records. 0124: 1.26 s, 7.4 s, 9.4 s at 1,000, 6,006, 7,999. So the time to `stored` is lower at 1,000 records (inside the noise of one 40 s row, load 1.9 against 6.9, 2.5 times) and I have no clean row at 6,000 or above to say whether the 7 to 9 s of 0124 has gone. The 1-writer row at 7,066 records answered `accepted` for all 406 saves, because jobs were waiting.
  The 1-writer rows at 1,000 and 2,498 records ran 1,061 and 1,084 SQL transactions per save with its ask (0124 at 7,999: 800); not comparable to 0124's 785 at 1,000 (not settled there).
- **Drain and readable are the cost.** At 8 writers the queue after 20 s of load was 1,275 jobs at 1,000 records and 1,425 at 2,498; the drain took 192 s and 558 s: **6.6 and 2.6 jobs per second**. At 64 writers: 4.2 and 1.8 per second (660 and 647 jobs, 158 and 361 s). 0124 at 1,000 and 6,006: 115 and 236 s (8 writers), 28 and 34 s (64 writers; but it acknowledged 6 and 2 saves per second, a quarter of the jobs).
  Acknowledging 3 to 7 times more saves per second (64 writers: 17 against 6.3 and 2.4) while finishing at the same speed makes the wait longer.
- Acks per second with 8 writers: 28.2, 31.0, 23.8 at 1,000, 2,498, 7,066 (queue behind it) against 0124's 21.9, 13.4 (6,006), 11.2 (7,999). The unprofiled 2,498 and 1,000 rows are outside the 30 percent spread of 0124's 1,000 row only for 64 writers (17.4 against 6.25), inside for 8 writers (1.29 times).
  The 0124 rows at the larger sizes have no partner at the same size; 7,066 with a queue against 7,999 without is not a like-for-like pair (the profiled 7,066 row ran 23.8 per second against 0124's profiled 8.7).
- The front door slows less with size than in 0124: 8 writers 28, 31, 24 per second (1,000, 2,498, 7,066); 64 writers 17.4, 17.2, 13.8; 0124 had 21.9, 13.4, 11.2 and 6.25, 2.4, 0.85. This is the pack, scope and Source reads of 0123 and 0125 to 0127 (the front door's samples no longer show `scopes_at`; see section 4).
  **Caveat**: at 7,066 the tenant had 4,403 Claims and 8,393 Packs against 15,294 Packs in 0124 at 7,999 because the queue was not drained (half the ingest work had not happened). Anything the front door reads that grows with Packs or Claims is cheaper here than in a drained tenant of the same size; the 7,066 front-door numbers are therefore an upper bound on what a drained tenant would show. Not measured drained.

## 3. Reads at each size (closed loop, 20 s after 5 s warm-up)

ok per second; p50 / p95 s; SQL transactions per request; load at the start in brackets. The 7,066 rows ran with the worker draining a queue (its transactions are 23 to 31 per second, 500 to 600 in a 20 s window, 0.5 percent of an ask's and about 5 transactions per search: inside the rounding; its CPU is not).

| op, clients | 1,000 records: 0124 | 1,000: 0133 | 2,498: 0133 (0124 had none) | 7,066, queue: 0133 | 7,999: 0124 |
|---|---|---|---|---|---|
| search 8 | 395; 0.019 / 0.028; 35 (1.6) | 416; 0.018 / 0.028; 35 (1.7) | 269; 0.028 / 0.052; 58 (2.5) | 157; 0.044 / 0.085; 100 (1.1) | 114; 0.072 / 0.104; 113 (1.2) |
| search 64 | 520; 0.12 / 0.181; 34 | 531; 0.116 / 0.182; 34 (3.3) | 340; 0.180 / 0.270; 57 (4.7) | 200; 0.279 / **0.561**; 100 (3.7) | 172; 0.369 / 0.562; 113 |
| open 8 | 455; 0.016 / 0.024; 31 | 552; 0.013 / 0.020; 32 (6.8) | 460; 0.015 / 0.028; 33 (6.1) | 351; 0.019 / 0.047; 36 (4.7) | 346; 0.019 / 0.062; 36 |
| open 64 | 561; 0.110 / 0.162; 32 | 645; 0.093 / 0.142; 32 (7.3) | 560; 0.103 / 0.182; 33 (6.7) | 458; 0.125 / 0.219; 35 (5.9) | 478; 0.109 / 0.288; 37 |
| ask 8 | 15.6; 0.50 / 0.73; 391 | 17.8; 0.44 / 0.64; 390 (7.6) | 9.7; 0.82 / 1.07; 765 (7.1) | 5.0; 1.55 / 1.99; 1,428 (4.1) | 4.6; 1.77 / 2.18; 1,405 |
| ask 64 | 19.9; 3.18 / 5.01; 383 | 21.2; 2.92 / 4.33; 389 (4.8) | 12.5; 5.30 / 6.75; 797 (4.2) | 6.8; 9.44 / 11.36; 1,433 (4.5) | 4.1; 12.77 / 17.0; 1,531 |

Search and open meet the 300 ms target at 8 clients at every size and at 64 clients except **search at 7,066 records, p95 0.56 s** (the same as 0124's 0.562 at 7,999 and 0122's 0.64 at 6,009). The 1,000-record rows are the same as 0124's within spread (1.0 to 1.2 times, mostly lower load). The ask costs
**390, 765, 1,430 SQL transactions** at 1,000, 2,498, 7,066 records (0124: 391, 1,537, 1,405): the ask path was not touched by 0125 to 0132 and scales with the tenant as before (section 4, cost 3). The 7,066 reads are faster than 0124's at
7,999 for search (1.4 to 1.7 times: 100 against 113 transactions per search, fewer claims and packs) which I read as the undrained tenant, not as a gain. Branch operations: diff 0.26 and 0.24 s at 1,000, 0.53 and 0.48 s at 2,498 (0124: 0.27, 1.5 s at 6,006, 2.0 s at 7,999); merge 0.02 to 0.04 s.
At 7,066 and 8,424 the count of nodes the diff loads was 32,293 and 37,086 live nodes (0.45 and 0.36 s of SQL for the count alone).

## 4. Stack samples (gdb, `prof.py`) and what is on top

The release binary has no line tables, so a sample names the function; file and line come from the code at that function. The parked main thread (`ko_server::run` in `block_on`) is in every sample and is left out below.

**The worker draining (35 samples by hand at 7,000 records with 8,500 to 6,300 jobs queued, in two sets; and 8 samples in the 2,498-record row's drain).** Non-idle thread samples: 5 in the first set, 13 in the second, 5 at 2,498 records: 23.
**21 of the 23 are in a `claims_about` lookup, under `ScrubbingStore::nodes_by_prop`: 20 in `ko_conflict::detect::Run::claims_about`, 1 in `ko_interview::ingest::claims_about`**; inside them: `ScrubbingStore::nodes_by_type` (`PgStore::nodes_by_type` < `node_from_row_as`, the decode of every Claim row: 12 samples, plus 3 in `nodes_by_type` itself) and the in-memory filter of the trait's default
(`Vec::retain` with `prop_matches`, and the drop of the `Node`s it discards: 5; one more in the drop of a `Node`). The other two: `PackBuilder::select_with_conflicts` < `records_of::<Claim>` (the listing 0129 said it left, for Node targets) and `PackBuilder::plan` < `render_prompt`.
Table of the full frames: `results/0133-profile-drain-during-seed-B.txt`, `results/0133-profile-drain-during-seed-B-2.txt`, and the `profile_drain` field of the 2,498-record row.

| what the samples show | code |
|---|---|
| a type listing per subject, decoded and thrown away | `crates/conflict/src/detect.rs` 223 to 240 (`claims_about`: one `nodes_by_prop` per subject), `crates/interview/src/ingest.rs` 1633 to 1650 (`claims_about`), `crates/packs/src/build.rs` 627 and 657, `crates/belief/src/engine.rs` 426 |
| answered by the trait's default because the server's store wrapper does not forward it | `crates/api/src/main.rs` 172 (`impl Store for ScrubbingStore`: `nodes_by_type` at 249 to 256, no `nodes_by_prop`), `crates/store/src/store.rs` 95 to 108 (default), `crates/store-pg/src/store_impl.rs` 548 (the indexed one, never reached from the server) |
| the leftover listing of 0129 | `crates/packs/src/build.rs` 477 (`select_with_conflicts`), the Claim listing for Node targets |

**8 writers (profiled rows: 6 samples under load, 25 busy at 7,066 records; 16 busy at 2,498).** At 7,066 records, 25 busy thread samples, 19 not idle:
- `PgQueue::unfinished` < `PgJobQueue::unfinished` < `work_state` < `save_capture`: **4 of 19** (`row_job`: decoding every unfinished job row). It lists **every queued job in the database** on each save, only to answer `stored` or `accepted` (`crates/api/src/routes.rs` 75 to 84, called at `crates/api/src/chat.rs` 497 and 538; the query is `crates/control-pg/src/queue.rs` 439 to 448, rows decoded by `row_job` at 131). Cost is proportional to the queue, not the tenant: 5,000 to 7,700 jobs here. This did not appear in 0124 because the queue it ran with was short.
- `Graph::principal` < `Graph::view` < `edges_from` < `PgStore::edges_at`: 3 (`crates/graph/src/graph.rs` 300; one edge query per request).
- the worker's `claims_about` listing (3) in the same process; `write_commit` and `Record<Source>::from_node` under `Tx::commit_at` (1 each). The **`Scope` listing that 7 of 22 samples showed in 0124 is not named in any frame** here, and neither is a `Source` listing (two samples are `Graph` < `ChatEngine::ask_thread` in chains whose inner frame is not named: they may be `principal` or `scopes_at`; I cannot tell).
At 2,498 records (16 busy): 5 `node_from_row_as`, 2 under `ChatEngine::ask_thread` < `View` (the ask in the write row), 2 under `ingest::claims_about`, the rest scattered. The `Scope` listing is not named in any frame (7 of 22 samples in 0124).

**Asks (8 clients; 6 samples each; 21 busy at 7,066 and 23 at 2,498).** Not sampled in 0124.
- `View::node` < `get_node` < `AnswerEngine::ask_as` (**5 of 15 non-idle at 7,066; 6 of 17 at 2,498**): one `get_node` per node touched, `crates/graph/src/view.rs` 79 to 85, and `node_from_row_as` under the same chain (3 + 3).
- `Authorizer::decide_inner` < `authorize_node` < `View::present` < `nodes_of_type` (2 at 7,066, 4 at 2,498): `crates/graph/src/view.rs` 108 to 121, a type listing authorizing node by node; the listings `crates/chat/src/ask.rs` 201 (`Memory`) and 473 (`TopicStats`) and `crates/packs/src/build.rs` 437 (`best_pack`: `view.records::<Pack>()`, then a Rust filter on the target; called per target at `crates/answer/src/engine.rs` 563) are the ones that reach it. The samples do not tell the callers of `nodes_of_type` apart; the transaction count (1,428 per ask) says it is mostly per-node reads.

**Which of the leftover listings (work/done/0129 to 0131 and the crates' notes) show up.**
- 0129 ("every Claim for Node targets, Tenant and Type targets, `best_pack` and `stale_after` list every Pack"): the Claim listing for Node targets shows (1 sample, `select_with_conflicts` < `records_of::<Claim>`); `best_pack` shows in asks only as part of `nodes_of_type`/`View::node` and is not isolated.
- 0130 ("Person, entity, Topic and Question listings"): not seen in any sample (the worker's time is above them, in `claims_about`). Not sampled does not mean cheap: 4,383 ingest markers at 7,066 records and the listings are per job.
- 0131 ("one Claim listing when the subject has a name"): not seen (`ensure_all_claims`, `crates/conflict/src/detect.rs` 759).
- Which are on top is decided by one thing, the missing forward: until it is fixed, the leftovers are second.

## 5. `nodes_by_prop` against the live database

**In the store crate: yes, from its index. In the running server: no.**
1. *The index exists and is valid on the live database*: `node_text_props` is a GIN index (`jsonb_path_ops`, `fastupdate=off`) on the parent, and the tenant's partition has `node_text_<tenant>_props_idx` with the same definition (`pg_indexes`; `pg_index.indisvalid`: 1 valid of 1; record `sql` of `0133-measure-1000.jsonl`).
2. *The store's statement (`sql.rs` 62 to 70, with `enable_seqscan` off as `by_prop_tx` sets) with a real Claim `subject`, as `EXPLAIN (ANALYZE, BUFFERS)` on the database* (the diagnostic `PgStore::explain_nodes_by_prop` needs a test binary: I reproduced its statement in psql, with the lineage taken from `branches` as 0124 did for `search`; **this is a reproduction, not the crate's own call**):
   a `BitmapOr` of two `Bitmap Index Scan on node_text_<tenant>_props_idx` finds the candidates (14 versions at 1,000 records, 76 at 7,066 for the most claimed subject; 4 to 8 buffers for the index probes). **Caveat: in my reproduction the planner also joins through a hash of every Claim version row (1,996 at 1,000, 8,827 at 7,066, by the `node_versions_ty` index), so the whole statement reads 232 buffers (2.4 ms) at 1,000 records and 1,121 buffers (3.3 ms) at 7,066: it grows with the Claim count.**
   The crate's statement binds the lineage as parameters, not as a CTE, and its own tests report 67 to 89 buffers at 5,000 to 50,000 nodes; I did not run its own diagnostic, so whether the live statement has the plan of my reproduction is **not shown**. Either way 3 ms is a small cost beside decoding 8,827 Claims, but it is not "independent of the tenant" in this reproduction.
3. *The server's own use of it*: `pg_stat_user_indexes`. On the fresh database of the 2,498-record session, after seeding, draining and ingesting 2,498 saves and through all its measure rows: the props index **4 scans in total, all mine** (my 2 `EXPLAIN`s: 2 index scans each; the same 4 before the first measure row and after the last), against `node_versions_ty`, the index of `nodes_by_type`, **90,166 scans (83 million tuples read) at the start of the reads, 216,705 (407 million) after the write rows**.
   On the 7,066-record database: 8 props scans (the 4 of the earlier session and my 4), `node_versions_ty` 234,258 scans (418 million tuples) when that session began, 259,261 (508 million) at its end: 25,000 scans and 90 million tuples in 8 minutes. The Postgres server has no `pg_stat_statements` loaded (`shared_preload_libraries` empty; I may not change it), so this counter is the evidence from the live side; with the stack samples (section 4) it settles it. The ratio of `node_versions_ty` scans to saves says the claims are listed whole, per subject.

## 6. 0122, 0124 and now, row for row

Full table with load on both sides, from the raw results: `results/tables-0133-against-0124-0122.md` (nothing typed by hand). "Inside spread" = within 30 percent. Sizes differ: 0133 has 1,000, 2,498 and 7,066 (queue); 0124 has 1,000, 6,006 and 7,999; 0122 has 8,5xx.

| row | 0122 | 0124 | 0133 | verdict |
|---|---|---|---|---|
| 1 writer, time to `stored`, 1,000 records | no row | 1.26 s (load 6.9) | 0.48 s (1.9) | 2.6 times; loads differ; one 40 s row |
| 1 writer, time to `stored`, largest | 8.5 to 8.9 s at 8,617 | 9.36 s at 7,999 | **not measured** (queue; 0.97 s at 2,498) | no pair |
| 8 writers, ack/s, 1,000 | no row | 21.9 | 28.2 | inside spread (1.29x) |
| 8 writers, ack/s, largest | 1.95 (8,574) | 11.15 (7,999); 8.72 profiled | 23.8 profiled (7,066, queue) | not comparable (queue); the 2,498 row gives 31.0 |
| 64 writers, ack/s, 1,000 | no row | 6.25 | 17.4 | outside (2.8 times); 0124's 64-writer row at 1,000 had a short queue |
| 64 writers, ack/s, largest | 0 | 0.85 (7,999) | 13.8 (7,066, queue) | not comparable (queue); 2,498: 17.2 |
| 8 writers, readable p50, 1,000 / 6,006 / 7,999 | 29.9 s (8,574) | 51.8 / 107.2 / 132.4 s | 49.9 s (1,000); 100.7 s (2,498) | **no gain** (inside spread at 1,000; 2,498 as bad as 0124's 6,006) |
| worker drain, jobs per second | 2.3 (6,009); 1.25 (8,574) | 3.9 to 3.4 (6,009); 1.7 to 2.1 (8,000) | 6.6 (1,000, 8 writers; 4.2 at 64); 2.6, 1.8, 1.4 (2,498; 8 writers, 64, profiled); **1.4 to 2.4 (7,000)** | **worse at 7,000** (about 0.6 times 0124's 3.4 at 6,009 under a lower machine load) |
| seeding rate to 6,000 (writing only) | 1.7 per s | 11.4 per s | 19 per s (1,000 to 6,000, 260 s) | outside (1.7 times) |
| search 8 / 64 clients, p95 s, largest | 0.109 / 0.578 | 0.104 / 0.562 | 0.085 / 0.561 (7,066) | inside spread |
| open 8 / 64 clients, p95 s, largest | 0.075 / 0.349 | 0.062 / 0.288 | 0.047 / 0.219 | inside spread |
| ask 8 / 64, p50 s, largest | 1.93 / 15.3 | 1.77 / 12.8 | 1.55 / 9.4 (queue) | inside spread (64: 1.36 times) |
| SQL transactions per search / open / ask, largest | 112 / 38 / 1,084 | 113 / 36 / 1,405 | 100 / 36 / 1,428 | same (search: fewer packs and claims in an undrained tenant) |
| SQL transactions per save with the job inline | 799, 810 (8,617) | 800 (7,999) | 1,061 (1,000, with its ask), 1,084 (2,498) | not comparable sizes |
| database MB per record | 26 KB | 26 KB | 22 KB at 7,066 (queue: 154 MB at 7,066 records; 72 MB at 2,498: 29 KB) | same order |

## 7. The next three costs that grow with the tenant, in order

**1. The server answers `nodes_by_prop` by listing the whole type, once per subject, because `ScrubbingStore` does not forward it.** It decides when a save is readable, and at 7,000 records it was the whole worker's time in the samples.
- Evidence: section 4 (21 of 23 non-idle worker samples; `ScrubbingStore::nodes_by_prop` < `nodes_by_type` named in the frames) and section 5 (no index scan by the server in a whole session, 216,705 type-index scans and 407 million tuples read in the 2,498-record session); the drain falls 6.6, 2.6, 1.4 to 2.4 jobs per second at 1,000, 2,498, 7,000 records; readable p50 50 s, 101 s with 8 writers.
- Code: `crates/api/src/main.rs` 172 (missing method; `nodes_by_type` forwarded at 249 to 256), `crates/store/src/store.rs` 95 to 108 (default), callers `crates/conflict/src/detect.rs` 232, `crates/interview/src/ingest.rs` 1642, `crates/packs/src/build.rs` 627 and 657, `crates/belief/src/engine.rs` 426.
- Needed (for a spec): forward `nodes_by_prop` in `ScrubbingStore` (and test that a store wrapper cannot silently fall to a default: the 0128 tests ran on `PgStore` directly); then measure again. Not fixed or tried here.
- **Extrapolation, not measured**: the listing cost follows the Claim count, 4,403 at 7,066 records and about two per save, so at 500,000 records one subject lookup would list about 1,000,000 claims; a job looks up several subjects.

**2. `work_state` lists every unfinished job in the database on each save (`crates/api/src/routes.rs` 75 to 84).**
- Evidence: 4 of 19 non-idle samples of 8 writers at 7,066 records were in `row_job` < `PgQueue::unfinished` < `work_state` < `save_capture`; the queue then held 5,100 to 7,700 jobs. The cost is per queued job, and a queue is what the drain problem produces: each save decodes the whole queue (queue length at 64 writers: 7,700 jobs), and it is the reason a save can only be `stored` when the whole database's queue is short, not the tenant's.
  Not visible at 1,000 and 2,498 records (queues of 1,300 to 1,400 after the load: not sampled there).
- Code: `crates/api/src/routes.rs` 75 to 84 (called at `crates/api/src/chat.rs` 497 and 538), `crates/control-pg/src/queue.rs` 439 to 448 (the query), 131 (`row_job`).
- Needed: ask the queue whether the tenant has an unfinished job (a count by tenant), not for all of them. Extrapolation: linear in the queue; a queue of 100,000 jobs would decode 100,000 rows per save (arithmetic, not measured).

**3. The ask path lists and authorizes node by node: 1,430 SQL transactions per ask at 7,066 records.**
- Evidence: transactions per ask 390, 765, 1,430 at 1,000, 2,498, 7,066; 15.6 to 17.8, 9.7, 5.0 asks per second at 8 clients; 5 of 15 and 6 of 17 non-idle ask samples in `View::node` < `get_node`, and `View::nodes_of_type` with the authorizer (6 of 32).
  The listings 0129 left (`best_pack`, 0129's note) are in this path.
- Code: `crates/graph/src/view.rs` 79 to 85 and 108 to 121, `crates/answer/src/engine.rs` 563 calling `crates/packs/src/build.rs` 431 to 437 (`best_pack`: every `Pack`, filtered in Rust), `crates/chat/src/ask.rs` 201 and 473, `crates/api/src/chat.rs` for the thread detail.
- Needed: as 0124 said: find the pack by its id, authorize in the store, read nodes in batches.
- Extrapolation: linear in Packs (1.9 per record in a drained tenant, per 0124), about 950,000 Packs at 500,000 records.

Others seen, not in the three: per-request `Graph::principal` edge query (3 samples), the broad search (SQL: 54 ms at 1,000, 270 to 350 ms at 7,066 and 8,424 records), the diff of a branch (0.26 s, 0.5 s; 2 s at 8,000 in 0124), RSS 465 MB after reads at 7,066 and about 110 MB after the whole mid session (0124: 777 to 1,442 MB).

## What was not measured

- 10,000 records, 6,000 records (the 6,000 row became 2,498 plus 7,066 with a queue), and any size above 7,066. No row at which one writer's save time to `stored` was measured above 2,498 records.
- Readable p50 / p95, the drain after the load and the read-back at 7,066 records. The drain rate at 7,000 records comes from polling the queue with and without gdb, by hand, not from a harness row.
- SQL transactions per ask and per save at 7,066 are not settled: the worker kept running. (Asks: the worker adds about 0.5 percent, see section 3. Saves: 246 to 1,150 per ack include the worker's.)
- A drained tenant at 7,000 records, so the packs and claims of 0124's 7,999 are not reproduced; it is therefore unknown what the reads of a drained 7,066-record tenant cost now.
- The effect of the missing forward: no fix was tried; "it would be the cause" is an inference from the stack samples and the counters, not a before-and-after.
- 256 writers or clients, list files, the mixed 90/10 row, interviews, uploads, restart, two processes (out of scope or left out). A model with latency. Repeats: every row once (1-writer rows 40 to 76 saves).
- The 8-writer profiled row at 7,066 and the ask samples are 6 samples each (21 to 25 busy thread samples): indications.
- Cause of the 404s of the `open` level (224 to 464 per level) not investigated.
- The `nodes_by_prop` plan with the crate's own diagnostic (needs a test binary).

## What went wrong

- **Segment B's drain was not waited for.** It ran 41 minutes at 1.4 to 2.4 jobs per second with 5,300 jobs left, and the budget (two hours) had 60 minutes left; waiting would have meant at least another hour (arithmetic from the falling rate). I stopped the harness (SIGTERM; the harness does not clean up, so I stopped its server and stub by pid), then ran the reads and writes at 7,066 records with the queue still in place, and then a second, new database seeded to 2,498 records, where the drain took 10 minutes. This is why there is no 6,000-record row, no clean row above 2,498, and why 6,300 saves were not read back.
  I judged a clean small size more useful than a contaminated large one, and did both with the queue marked.
- Waiting for drains dominated again: 41 minutes of segment B (10:00 to 10:41), 10 minutes for the seed drain of the 2,498 session, and 9 + 6 + 18 minutes for the write rows' drains of the same session (558, 361, 1,066 s).
- The run is **about 6 minutes over the two hours** (09:40 to 11:46) because the 2,498 session's last row (the profiled 8 writers) had to wait out its drain (1,066 s) to emit its record.
- My first `IDXSTAT` statement matched the wrong index names (`node_text_props` is the parent; the partition's is `node_text_<tenant>_props_idx`), so the first two `pg_stat_user_indexes` records in `0133-measure-1000.jsonl` read `indexes=0`. I read the counters by hand from psql at the time (props scans 4, mine) and corrected the plan; the corrected statement is in the 7,066 and 2,498 sessions. The 1,000-record file keeps the wrong records.
- The harness' own log of the 1,000, B and 7,066 sessions is overwritten by the next session; only the 2,498 session's log is kept (58 `extraction item skipped ... already recorded`, 5 `head moved again and again`, 5 `combined ingest failed; running its jobs one by one`, 6 `summary failed`: none dead-lettered).
- Four `Bash` background watchers I started were stopped by their 30-minute limit, harmless; the first `until grep -q "error"` wait loop matched the word in crate names and returned at once.
- Machine load varied (0.6 to 7.6); high values follow my own 64-client read levels.

## Deviations from the spec

- Sizes: 1,000, **2,498** (not 6,000), **7,066 with a queue** (not 10,000, no clean row). Reason above.
- Stack samples of the worker are by hand (35 samples at 7,000 records, `results/0133-profile-drain-during-seed-B*.txt`) plus 8 in the `profile_drain` of the 2,498 row; of 8 writers and of asks at 7,066 records (queue behind them) and at 2,498.
- `nodes_by_prop` plan: `EXPLAIN` of the store's statement through psql, not the crate's `explain_nodes_by_prop`; plus the `pg_stat_user_indexes` counters. `pg_stat_statements` is not loaded on this server.
- Harness changes (`scripts/load/` only): `plans133.py`, `tables133.py`, `{subject}` and `{subject_top}` in `run_matrix.py`'s `sql_level`, the README section; `plan_*133*.json` plans.

## Files and cleanup

Changed (all under `scripts/load/` except this file): `README.md`, `run_matrix.py`, `plans133.py`, `tables133.py`, `plan_size133_{A,B,M}.json`, `plan_measure133_{A,backlog}.json`, `results/0133-seed-{A,B}.jsonl`,
`results/0133-measure-1000.jsonl`, `results/0133-mid-2500.jsonl`, `results/0133-measure-7000-backlog.jsonl`, `results/0133-notes-seed-B-drain-polls.txt`, `results/0133-profile-drain-during-seed-B.txt`, `results/0133-profile-drain-during-seed-B-2.txt`,
`results/0133-logs/S1-mid-2500.server.log.gz`, `results/tables-0133.md`, `results/tables-0133-against-0124-0122.md`, `docs/spikes/0133-load-after-reads-by-property.md`. Earlier runs' result files and plans are untouched. No database URL is in any file (grep).

Cleanup, checked at the end: no process of mine (no `ko-server`, stub, harness, gdb, `prof.py`, sleep), ports 39800 to 39899 not listening, database `ko_w133` dropped (the other databases `ko_e2e`, `ko_test`, `ko_v72`, `ko_v78`, `ko_w83` untouched), `/var/tmp/ko-load133` removed (binary copy, logs, build log),
free disk 21 GB (about 22 GB at the start; the disk and database guards did not fire; largest database 171 MB at 7,066 records). The release binary in the root `target/` was rebuilt in place by `cargo build` (not removed or redirected).
