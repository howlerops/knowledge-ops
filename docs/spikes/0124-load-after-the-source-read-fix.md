# Spike 0124: the cost of a save at size after 0123

Measured 2026-12-07 by worker0124, through HTTP, with the stub model (latency 0), `ko-server` on the Postgres store, the 0122 harness
(`scripts/load/`, README section "Spec 0124 additions"). No product code changed. Raw results: `scripts/load/results/0124-*.jsonl`;
every table below is printed from them by `python3 -I tables122.py` and `python3 -I tables124.py` (`results/tables-0124.md`,
`results/tables-0124-against-0122.md`). Server log, gzipped and checked for URLs and keys (none): `results/0124-logs/`.
Baseline: `docs/spikes/0122-load-on-the-postgres-store.md`.

**Privacy: 0 leaks, 0 missing.** 13 read-backs of 8,503 acknowledged chat saves (confidential ones as admin, a second person, broad
searches by five people). Seeding segments A, B and C: 998, 4,349 and 1,634 saves read back; measure segments at 1,000, 6,006 and 7,999 records: 655, 355 and 512.
No file uploads or interviews were run (out of scope), so none are in the count.

## The answer in plain words

**0123 made a save much cheaper to accept and did not make it cheaper to finish.** Taking a save in (the answer the writer waits for, the
job left in the queue) costs 0.04 to 0.10 s at 1,000, 6,000 and 8,000 records; in 0122 it was 0.71 s at 8,574 records. Eight writers get
saves acknowledged at 11 per second at 8,000 records (0122: 1.95 at 8,574), seeding by chat saves runs at 11.4 records per second from
1,656 to 8,000 records (0122: 1.7 from 999 to 6,009), and 64 writers get 0.85 saves per second where 0122 got none. **But a save still costs
9.4 s from request to `stored` with one writer at 7,999 records (0122: 8.5 to 8.9 s at 8,617; 0.2 s on an empty graph)**: it was 1.3 s at 1,000
and 7.4 s at 6,006 records, so it grows with the tenant as before, and it is the same 800 SQL transactions per save as in 0122. The Source listing
was one of several whole-tenant reads; it was not the one that dominated the time to `stored`. Because saves are accepted five times faster
while the worker is as slow as before (about 2 jobs per second at 8,000 records), the backlog grows faster and **the time until a save
is readable got worse: p50 132 s with 8 writers at 8,000 records (0122: 29.9 s, 9 sampled), 46 of 60 sampled saves over the 60 s target; at 1,000
records it is already 52 s with 22 of 60 over 60 s.** Against the target of 50 saves per second each stored within 60 s: 4.5 times short at
accepting (8 writers, 8,000 records) and not met at all for "stored within 60 s" at any size measured with 8 writers.

**The next cost is the worker's ingest job**, which reads the whole tenant several times: `PackBuilder::plan` loads two complete snapshots
(all nodes and edges) to compare them, and lists every Claim and Conflict. In the stack samples of the draining worker (9 of the 11 busy
`ko_` samples of two drains) the time is there. The drain is 3.4 jobs per second at 6,009 records and about 2 at 8,000 (0122: 2.3 at 6,009).

The largest size reached is **7,999 records** (the 0122 aim was 8,617 and this spike's aim 10,000): seeding is quick now, but each segment ends
by waiting for the queue to drain (4,353 saves: 2,529 s; 1,636 saves: 1,728 s), and the two hours of machine time ran out. 10,000 was not reached; nothing is
said about it except as marked extrapolation.

## Machine and method

- 4 vCPU, 16 GB, shared with other agents; Postgres 16 on 55432, default settings, my database `ko_w124` (dropped at the end). **The 1-minute load average at the
  start of every row is in the tables below** (0.6 to 9.5; the high ones follow my own 64-client read levels). The kernel's own count is in the records
  (`server_sched`: on-CPU against runnable-waiting seconds). As in 0122, treat throughputs as lower bounds of a shared machine.
- Source: HEAD `952cb7e` ("Spec 0124 ...", after "Land 0123"), `CARGO_INCREMENTAL=0 cargo build --release -p ko-api --bin ko-server` (1 min 48 s), copied to the private
  scratch directory, sha256 `fbb2e5fb1c0d0105...`. Same environment as 0122 (`KO_STORE=postgres`, one database for control plane and graphs, group commit on,
  `KO_MODEL_MAX_CONCURRENCY` default, `RUST_LOG=warn`).
- Plan (`plans124.py`): segment A seeds by chat saves (8 writers, ask then save) to 1,000 records; B from 1,656 to 6,009; C from 6,364 to 8,000. Before B and C
  the database had been used by the measure rows of the segment before, so "records" in this report is the number of `Source` nodes (saves), read from the database
  (1,000, 6,006, 7,999). Each segment starts a new server on the kept database (as 0122's segments did). **Measure rows** at each size, in this order: the store's
  own SQL, branch operations (2 rounds), search, open and ask at 8 and 64 clients (20 s after 5 s warm-up), then write rows with 1 writer (40 s), 8 and 64 writers (20 s each), a
  `settle` wait of 40 s before each write row (new in `run_matrix.py`, see "What went wrong"), and at the largest size one more 8-writer row with stack samples.
  Each write row waits for the job table to be idle before its read-back.
- Spread: the widest run-to-run difference 0122 itself showed between repeats of the same row is 30 percent (1 writer on an empty graph: 3.1 and 4.45 saves per second); 8 writers
  19 percent, 64 writers 21 percent, searches at 8,500 records 12 to 20 percent, one writer's save time at 8,600 records 2 percent. **A difference inside 30 percent is called "inside spread"**
  below (a generous bound taken from 0122's repeats, not a statistic: I ran each row once).

## 1. Seeding by chat saves (8 writers), against 0122

Rate per 500 records, queue and drain. 0122 reported at 500, 1,000, 3,499 and 5,999 only.

| records at the end of the band | 0122 band s, per s (load) | 0124 band s, per s (load) | server RSS MB (0124) | queued jobs at that point (0124) |
|---|---|---|---|---|
| 500 | 37.7 s, 13.3 (6.3) | 21.4 s, **23.4** (3.2) | 42 | 949 |
| 1,000 | 147.4 s, 3.4 (5.5) | 113.9 s, 4.4 (1.9) | 210 | idle after drain |
| B: 2,156 (500 into B) | | 26.6 s, 18.8 (4.2) | 76 | 996 |
| 3,656 | 0122 3,499: 1,158 s since 999, 2.2 per s over the 2,500 (8.7) | 32.3 s, 15.5 (6.5); 16.5 per s over the first 2,000 of B | 83 | 3,988 |
| 5,656 | 0122 5,999: 1,837.8 s for 2,500, **1.4** (7.0) | 39.0 s, **12.8** (7.9) | 109 | 7,971 |
| C: 6,864 | | 39.9 s, 12.5 (4.4) | 175 | 998 |
| 7,364, 7,864 | | 42.7 s 11.7 (5.6); 44.8 s 11.2 (5.6) | 178, 182 | 1,999; 2,997 |

| segment | records seeded | writing s | per s | drain s (0122) | drain s (0124) | RSS MB after | database MB | CPU s of the server, per record seeded (writing and drain) | missing, leaks |
|---|---|---|---|---|---|---|---|---|---|
| A, 0 to 1,000 | 1,000 | 135.4 (0122: 185.2) | 7.4 (5.4) | 128.5 | **8.1** | 210 | 37 | 0.11 | 0, 0 |
| B, 1,656 to 6,009 | 4,353 | 383.5 (0122: 3,004.2 for 5,012) | **11.4 (1.7)** | 4,262.4 | **2,529.2** | 1,075 | 157 | 0.37 | 0, 0 |
| C, 6,364 to 8,000 | 1,636 | 143.0 | 11.4 | n/a | **1,728.5** | 1,342 | 212 | 0.60 | 0, 0 |

Reading: the rate of accepting saves falls slowly now (18.8 to 11.2 records per second from 2,000 to 8,000 records, minus 40 percent) where it fell from 13 to 1.4 in 0122 (minus 90 percent); the **server's CPU per seeded
record still grows with size: 0.11, 0.37, 0.60 s** (segment averages at about 500, 3,800 and 7,200 records), which is the part that lands in the worker. The queue holds 2 jobs per save
(7,971 queued at 5,656 records), and the drain of the same jobs is the cost: **6 minutes of writing, 42 minutes of draining** for segment B; B's drain rate was 3.9 jobs per second at the start (706 jobs
in 3 min, polled) and 3.4 over the whole drain (about 8,700 jobs, estimated from the queue depth at the last report plus the saves after it); C's drain, at 7,000 to 8,000 records, 2.1 per second
(2,321 to 1,010 jobs in 10.5 min, polled) and 1.9 over the whole (about 3,300 jobs, estimated). The seeding rate and the drain rate point in opposite directions; this is why seeding and draining to reach 7,999
records took 4,928 s (82 min, the three segments without their measure rows) against 0122's 10,418 s for 8,499 records.

## 2. Writes at each size (`write_chat`: ask then save)

"ack/s" is saves acknowledged per second in the window. "save to `stored`" is `capture_save` p50 for the 1-writer row (`work: stored`: the job ran inside the request; the other rows answer `accepted`).
"readable" is `ack_to_readable` (every 4th acknowledged save polled by its author: p50 / p95 s; n sampled, how many over 60 s). "drain" is the time until the job table had nothing queued
or leased after the load ended. Load is the 1-minute average at the start of the row.

| records | writers | ack/s | save p50 s (`capture_save`) | write_chat p50 s | errors | drain s | readable p50 / p95 s (n, over 60 s) | SQL xacts per ack | load |
|---|---|---|---|---|---|---|---|---|---|
| 1,000 | 1 | 0.75 (30 saves, 40 s) | 1.26 (`stored`) | 1.32 | - | 0 | 0.2 / 1.1 (7, 0) | 785 (not settled) | 6.9 |
| 1,000 | 8 | **21.9** (438) | 0.04 | 0.21 | - | 115 | 51.8 / 71.5 (60, **22**) | 450 (not settled) | 3.7 |
| 1,000 | 64 | 6.25 (125) | 0.71 | 6.99 | 33 `head_moved` (asks) | 28 | 19.4 / 24.1 (29, 0) | 1,128 (not settled) | 1.8 |
| 6,006 | 1 | 0.13 (5 saves) | **7.38** (`stored`) | 7.45 | - | 7.3 | 0.1 (1) | invalid, see below | 8.8 |
| 6,006 | 8 | 13.35 (267) | 0.07 | 0.39 | - | 236 | 107.2 / 185.0 (60, **45**) | 466 (not settled) | 4.2 |
| 6,006 | 64 | 2.4 (48) | 7.55 | 14.7 | 2 `head_moved` | 34 | 21.8 / 30.5 (11, 0) | 1,358 (not settled) | 1.4 |
| 7,999 | 1 | 0.1 (4 saves, 40 s) | **9.36** (`stored`) | 9.42 | - | 5.2 | 0.5 (1) | **800** (settled, idle 1.4 per s) | 5.3 |
| 7,999 | 8 | 11.15 (223) | 0.08 | 0.40 | - | 265 | 132.4 / 252.8 (60, **46**) | 398 (settled) | 1.4 |
| 7,999 | 64 | **0.85** (17) | 6.56 | 15.6 | - | 11 | 6.8 / 7.4 (4, 0) | 2,988 (settled) | 0.6 |
| 7,999 | 8, with 6 + 8 gdb stack samples | 8.72 (218) | 0.10 | 0.57 | - | 252 | 115.0 / 218.9 (54, **44**) | 398 (settled) | 1.1 |

Against 0122 at the largest size (0122: 8,617 records for 1 writer, 8,574 for 8 and 64): **1 writer 9.36 s against 8.52 and 8.72 s** (no gain; 10 percent slower on 7 percent fewer records, load 5.3 against 1.8 and 2.6);
**8 writers 11.15 acks per second against 1.95** (5.7 times; outside spread); **64 writers 0.85 against 0** (0122: 7 thread creations in 20 s, no save); readable p50 **132 s against 29.9 s** (worse;
0122 had 9 sampled, 0 over 60 s), drain 265 s for 223 saves (about 450 jobs: 1.7 per second) against 63 s for 79 jobs (1.25). The acknowledged rate with 8 writers falls with size, 21.9, 13.4, 11.2
per second, and with 64 writers faster, 6.25, 2.4, 0.85 per second (0122's empty-graph rows: 12.5 to 15.4 and 6.1 to 7.8), so the front door still depends on the size of the tenant (cost 2 below).
The 64-writer row at 8,000 records ran with the server at 174 percent of one core (most of 4), 15 of the 52 non-idle backend samples (one per second) waiting on `Lock/tuple` (the branch head row, 0122's limit 2).

SQL transactions per ack from the level window: the counter is the database's, so it includes work the previous level left behind unless a `settle` wait preceded the row (only the 7,999 rows had it:
see "What went wrong"). Clean figures: **800 per save with the job inline (1 writer), as in 0122 (799 and 810 at 8,617); 398 per accepted save with 8 writers** (the jobs run later, in the drain).

## 3. Reads at each size (closed loop, 20 s after 5 s warm-up)

ok per second; p50 / p95 s; SQL transactions per request (the level's transactions divided by ok requests); load at the start in brackets. 0122 values are from its size rows (S1, S2, S3) of the same names.

| op, clients | 1,000 records (0122: 999) | 6,006 (0122: 6,009) | 7,999 (0122: 8,499) |
|---|---|---|---|
| search 8 | 395 /s; 0.019 / **0.028**; 35 (1.6) [0122: 263; 0.028 / 0.047; 35 (5.8)] | 116; 0.072 / 0.102; 113 (1.3) [118; 0.071 / 0.102; 111 (3.1)] | 114; 0.072 / 0.104; 113 (1.2) [114; 0.071 / 0.109; 112 (1.5)] |
| search 64 | 520; 0.120 / **0.181**; 34 (3.5) [352; 0.175 / 0.285; 34 (7.1)] | 172; 0.385 / 0.563; 111 (3.6) [147; 0.434 / 0.642; 111 (4.7)] | 172; 0.369 / 0.562; 113 (3.4) [167 or 147; 0.399 / 0.578; 112 (0.9)] |
| open 8 | 455; 0.016 / 0.024; 31 (5.9) [271; 0.026 / 0.045; 33 (10.1)] | 389; 0.017 / 0.048; 36 (5.9) [311; 0.022 / 0.059; 35 (6.2)] | 346; 0.019 / 0.062; 36 (5.4) [292; 0.022 / 0.075; 38 (5.6)] |
| open 64 | 561; 0.110 / 0.162; 32 (6.3) [417; 0.147 / 0.227; 31 (10.4)] | 486; 0.112 / 0.267; 36 (5.9) [445; 0.124 / 0.235; 36 (6.8)] | 478; 0.109 / 0.288; 37 (6.7) [486 or 440; 0.106 / 0.349; 39 (4.7)] |
| ask 8 | 15.6; 0.50 / 0.73; 391 (7.3) [11.5; 0.68 / 1.04; 390 (11.2)] | 4.7; 1.72 / 2.09; 1,537 (6.6) [3.9; 2.04 / 2.59; 1,565 (9.5)] | 4.6; 1.77 / 2.18; 1,405 (8.1) [4.0; 1.93 / 2.44; 1,084 (6.0)] |
| ask 64 | 19.9; 3.18 / 5.01; 383 (7.2) [13.0; 5.07 / 7.26; 396 (11.2)] | 5.3; 12.0 / 14.1; 1,570 (7.3) [3.4; 14.8 / 17.0; 1,747 (8.6)] | 4.1; 12.8 / 17.0; 1,531 (8.0) [3.2; 15.3 / 18.0; 1,183 (8.3)] |

Search and open meet the 300 ms target at 8 clients at every size; at 64 clients **search p95 is 0.56 s at 6,000 and 8,000 records (target not met, same as 0122)**, open p95 0.29 s at 8,000 (just met). The reads are
unchanged within spread from 6,000 records on (0123 did not touch them: same SQL transactions per request, 111 to 113 per search); the 1,000-record rows are faster in this run (1.3 to 1.7 times) at a lower
load (1.6 to 6.3 against 5.8 to 11.2), which says the same machine-load effect 0122 warned about and nothing about the code. Reads fall with size as before: search 8 clients 395, 116, 114 per second. Ask is
390, 1,540, 1,400 transactions and 0.5, 1.7, 1.8 s at 8 clients (the 0122 values at 8,499, 1,084 and 1.93 s, are from its diagnostic row at lower load; its own S3 row gave 1,042: the ask rows differ 30 percent
among themselves in 0122).

Branch operations (ontology proposal, then diff and merge of its branch, as admin): diff **0.27 s, 1.5 s, 2.0 s** at 1,000, 6,006, 7,999 records (0122: 0.27, 1.4 to 1.6, 1.9 to 2.0), merge 0.02, 0.08 to 0.13, 0.12 to 0.16 s: unchanged.

## 4. Memory and database

| records | database MB | server RSS MB: fresh server, after reads, after the write rows | node versions | commits | 0122 (database MB, RSS after) |
|---|---|---|---|---|---|
| 1,000 | 37 to 52 | 46 to 136 to 324 | 11,543 | 5,001 | 34, 182 to 203 |
| 6,006 | 158 to 168 | 123 to 463 to 1,068 | 65,608 | 28,066 | 160 to 162, 1,070 |
| 7,999 | 212 to 227 | 153 to 777 to 1,385 and 1,442 | 87,359 | 37,324 | 219 to 223, 1,170 to 1,232 |

About 26 KB of database per record (212 MB at 7,999), as in 0122 (about 26). **A fresh server is 123 to 153 MB; what the server holds afterwards depends on the work it did, not on the records**: 463 MB after the reads at 6,006 records, 1,068 MB after
the write rows, 1,342 MB after segment C's drain. 0122's "0.14 MB per record" came from measuring after work in one process; a restart at each segment shows the part that is steady state (about 15 KB per record,
30 MB from 6,006 to 7,999) and the part that grows with the jobs (about 1 GB at 6,000 records and above: loads of whole snapshots and whole types in the worker, **not isolated**). Free disk 17.2 GB at the end; the guards (8 GB free, 8 GB database) never fired.

## 5. Stack samples at the largest size (gdb, `prof.py`; 7,999 records)

The release binary has no line tables (`debug = 0`), so a sample names the function, and file and line below come from reading the code at that function. "idle" are the parked main threads (`ko_server::run` in `block_on`),
which every sample contains; the counts below leave them out.

**8 writers (6 samples, 25 s; 8.7 saves per second while sampled), 28 busy thread samples, 22 not idle.** Not `View::nodes_of_type` first, as 0122 expected for this path. The frames that carry the time, innermost first:

Innermost `ko_` frame of the 22 non-idle samples (top of the tally; 19 shown by `prof.py`): `PgStore::nodes_by_type` 5, `Record<Scope>::from_node` 4, `node_from_row_as` 3, drop of `Node` 3, `PgStore::get_node` 2,
`PgRegistry::list` 1, `BTreeMap<PersonId,..>::insert` 1. The chains above them (top eight chains, 18 samples including the 6 idle): `Graph::scopes_at` < `Graph::view` < `ChatEngine::begin` (4 samples: 2 in `nodes_by_type`, 1 `Record<Scope>::from_node`, 1 drop of `Node`);
`ChatEngine::turns_of` < `View::inn` < `get_node` (2); `Extractor::extract_batch` < `Pipeline::ingest` < `run_ingest` in the worker, innermost `records_of::<Claim>` or `nodes_by_type` (3); the chat routes `ask_thread` (6), `create_thread` (2) and `save_capture` (2) with
`node_from_row_as`, `Record::from_node` and drops of `Node` inside `Graph` and `ChatEngine` (the listing that they read is not named in the cut chain).

| what the samples show | code |
|---|---|
| the scope table listed again (all `Scope` nodes: 796) | `crates/graph/src/graph.rs` 129 to 142 (`scopes_at`), 49 to 59 (`load_scopes`: `records_of::<Scope>`); `crates/chat/src/engine.rs` 129 (`begin`) |
| the worker's entity and claim lookups in an ingest job | `crates/interview/src/ingest.rs` 980 (`records_of::<Claim>` in `extract_batch`), 1572 (`resolve_entity`: every entity type on first use) |
| one `get_node` per turn of the thread (per thread, not per tenant) | `crates/chat/src/engine.rs` 175 to 188 |

Only 22 samples: this is an indication, not a profile. Together with the code it says: the **front door** reloads the whole scope table (796 `Scope` nodes at 7,999 records; 311 at 1,000, 625 at 6,006) whenever the head has moved since the last request,
because `ScopeCache` is keyed by (tenant, commit) and nothing carries a table forward to the commit that a save makes (`crates/graph/src/cache.rs` 106 to 114, `graph.rs` 134 to 141; `Tx::start_at` takes the same path at `crates/graph/src/tx.rs` 129).
0122 wrote "scopes_at is cached per commit, so it is not the cost"; with one save per 90 ms the head moves between nearly every two requests, so it is a miss. **The miss is an inference from the code and these samples; I did not count cache hits.**

**The worker draining the queue, two measurements.**
1. By hand during the drain after segment C (7,998 records, 10 samples, no load; `results/0124-profile-drain-during-seed-C.txt`): 15 busy samples, 5 not idle, **4 in `PackBuilder::plan`**: 2 `node_from_row_as` under `PgStore::load_snapshot` < `Store::diff`, 1 the `BTreeMap<NodeId,Node>` iterator of the same diff, 1 `records_of::<Claim>`; the 5th in `Worker::visibility_of` (`get_node`). Chain: `run_ingest` < `Pipeline::ingest` < `PackBuilder::plan`.
2. In the profiled 8-writer row (8 samples while the queue drained): 14 busy, 6 not idle, **5 of 6 in `PackBuilder::plan` under `Store::diff` < `PgStore::load_snapshot`** (3 `node_from_row_as`, 1 `EdgeId` map, 1 `NodeId` map); the 6th a search request's tenant-model lookup.

Code: `crates/packs/src/build.rs` 153 (`PackBuilder::plan` calls `store.diff(existing.built_from, head)`; `PgStore::diff`, `crates/store-pg/src/store_impl.rs` 482 to 491, loads **both snapshots whole**: `load_snapshot` 61 to 94 runs `ALL_NODES` and `ALL_EDGES`
(`crates/store-pg/src/sql.rs` 79 to 92) and the diff is computed in memory), and 498 and 478 and 591 (`select`, `open_conflicts`: `records_of::<Claim>` and `records_of::<Conflict>`, the whole type each time). What `plan` needs from the diff is whether any of the
pack's watched nodes changed.

## 6. 0122 against now, row for row

Full table with both sides' load: `results/tables-0124-against-0122.md`. "Inside spread" = within 30 percent (section "Machine and method"). Rows at "largest" are 8,499 to 8,617 in 0122 and 7,999 in 0124.

| row | 0122 | 0124 | verdict |
|---|---|---|---|
| seeding, first 500 records | 13.3 per s (load 6.3) | 23.4 (3.2) | outside spread (1.8 times); load differs |
| seeding, 500 to 1,000 | 3.4 per s | 4.4 | inside spread |
| seeding, 2,000 to 6,009 (0122: 999 to 6,009) | 1.7 per s over 5,012 records; 1.4 in the last 2,500 | 11.4 over 4,353; 12.8 in the last 500 | outside (6.7 times) |
| drain after seeding to 6,009 | 4,262 s (9,775 jobs, 2.3 per s) | 2,529 s (about 8,700 jobs, 3.4 per s) | outside (1.7 times) |
| server CPU per record seeded | 0.5 to 1.0 s at 6,000 to 8,500 | 0.37 (to 6,009), 0.60 (to 8,000) | about the same order, still rising |
| 1 writer, time to `stored` | 8.5 to 8.9 s at 8,617 | 9.4 s at 7,999 (1.26 s at 1,000; 7.4 s at 6,006) | no gain |
| 8 writers, acks per s at the largest size | 1.95 | 11.15 (8.72 while sampled) | outside (5.7 times) |
| 8 writers, readable p50 at the largest size | 29.9 s (9 sampled) | 132.4 s (60 sampled, 46 over 60 s) | worse |
| 64 writers, acks per s at the largest size | 0 (7 thread creations) | 0.85 | better, not usable |
| search 8 / 64 clients, p95 s, 6,000 and largest | 0.102, 0.109 / 0.642, 0.578 | 0.102, 0.104 / 0.563, 0.562 | inside spread |
| open 8 / 64 clients, p95 s, 6,000 and largest | 0.059, 0.075 / 0.235, 0.349 | 0.048, 0.062 / 0.267, 0.288 | inside spread |
| ask, 8 / 64 clients p50 s at 6,000 and largest | 2.04, 1.93 / 14.8, 15.3 | 1.72, 1.77 / 12.0, 12.8 | inside spread (64 clients at 6,000: 1.56 times, outside) |
| SQL transactions per search, open, ask (8,000) | 112, 38, 1,084 | 113, 36, 1,405 | same (ask inside spread) |
| SQL transactions per save with the job inline | 799, 810 (8,617) | 800 (7,999) | same |
| diff of a branch | 1.9 to 2.0 s (8,499) | 2.0 s (7,999) | same |
| database MB per record | 26 KB | 26 KB | same |
| 1,000 records, search and open at 8 and 64 clients | p95 0.047, 0.285 / 0.045, 0.227 (load 5.8 to 10.4) | 0.028, 0.181 / 0.024, 0.162 (load 1.6 to 6.3) | faster here, 1.3 to 1.7 times; machine load differs; not a code effect |

## 7. The next three costs that grow with the tenant, in order

**1. The worker's ingest job: whole snapshots and whole types per job (`ko_packs::PackBuilder::plan`, `ko_interview::Extractor::extract_batch`).** It decides when a save is `stored`.
- Evidence: 1 writer, job inline: 1.26 s, 7.4 s, 9.4 s at 1,000, 6,006, 7,999 records; at 8 writers the drain runs at 2 jobs per second with 20 leased at a time (consistent with each job taking about 9 s, arithmetic from 20 leased and 9.4 s, not
  measured separately); readable p50 52, 107, 132 s; server CPU per record 0.11, 0.37, 0.60 s; 9 of 11 busy `ko_` stack samples of the worker are in `PackBuilder::plan`'s diff or Claim listing (section 5).
- Size of the read: `ALL_NODES` counts 6,138, 32,157, 42,692 live nodes at 1,000, 6,006, 7,999 records, 0.07, 0.51 and 0.41 s of SQL (count only, same query as the diff; load differs), and the diff runs it and the edge query **twice** and
  decodes both snapshots (JSON props, 87,359 node versions).
- Code: `crates/packs/src/build.rs` 153 (diff), 478, 498, 591 (Claim and Conflict listings); `crates/store-pg/src/store_impl.rs` 482 to 491 and 61 to 94; `crates/interview/src/ingest.rs` 980, 1359, 1458, 1572, 1841.
- Needed (for 0125 to decide): ask the store whether the watched nodes changed between two commits (a query on `node_versions` by id and sequence) instead of a diff of two snapshots; select claims by scope and subject in SQL.
- **Extrapolation, not measured**: SQL alone for the two snapshots at 100,000 records, linear in the 7,999-record count query: about 10 s per job; at 500,000 about 50 s. The jobs per save (2) do not change.

**2. The front door's per-request scope table, `Graph::scopes_at`, missing on every moved head, and the single branch head.** It limits how fast saves are accepted as the tenant grows and is why 64 writers get 0.85 saves per second at 7,999 records.
- Evidence: acks per second at 8 writers 21.9, 13.4, 11.2 and at 64 writers 6.25, 2.4, 0.85 (1,000, 6,006, 7,999 records); `Scope` nodes 311, 625, 796; 7 of 22 non-idle samples in the scope listing (4 innermost in `Record<Scope>::from_node`, 2 in `nodes_by_type` and 1 in the drop of a `Node`, the last three named under `scopes_at`); thread creation p50 4.3 s with 64 writers
  (0.0057 s with 1 writer at 1,000 records); 15 of 52 non-idle backend samples on `Lock/tuple` at 64 writers.
- Code: `crates/graph/src/graph.rs` 129 to 142 and 49 to 59, `crates/graph/src/cache.rs` 106 to 114, `crates/graph/src/tx.rs` 129, `crates/chat/src/engine.rs` 129 (`begin`); the head lock `crates/store-pg/src/store_impl.rs` `lock_branch` (0122 limit 2).
- Needed: build the next commit's table from the previous one and the commit's own changes (a save adds a scope now and then), instead of listing the type.
- Extrapolation: the number of scopes follows the number of people and threads, not records; at 5,000 people the table is at least 5,000 scopes (not measured), listed per moved head.

**3. The ask path lists every `Pack` per target, and ask is 1,400 SQL transactions.** Asks run 4 to 5 per second at 8 and 64 clients from 6,000 records (0.5 s p50 and 15.6 per second at 1,000).
- Evidence: SQL transactions per ask 391, 1,537, 1,405 (1,000, 6,006, 7,999); asks per second 15.6, 4.7, 4.6 at 8 clients; Pack nodes 15,294 at 7,999 records (11,522 at 6,006; 2,108 at 1,000), `Thread` 11,677, `CaptureProposal` 16,117. **Not sampled in this run** (the spec asked
  for samples under 8 writers and in the worker); the code and the transaction count are the evidence, and 0122's samples at 8,499 records named the same family (`View::nodes_of_type`, `get_node`, authorization per node).
- Code: `crates/answer/src/engine.rs` 562 to 566 (a `best_pack` per target: each seed node, each type, the tenant) calling `crates/packs/src/build.rs` 429 to 445 (`view.records::<Pack>()`: every Pack of the tenant, then a Rust filter on the target), `crates/graph/src/view.rs` 99 to 123 (`nodes_of_type` authorizes every node
  one by one), `crates/chat/src/ask.rs` 199 to 205 (all `Memory`) and 470 to 476 (all `TopicStats`), `crates/api/src/chat.rs` 225 and 231 (all `CaptureProposal` and all `Feedback` of the tenant for the thread detail).
- Needed: find the pack by its id (`PackKey::pack_id()` exists and `plan` already uses `get_record` with it) instead of listing.
- Extrapolation: linear in Pack nodes, which are 1.9 per record (15,294 at 7,999): about 190,000 at 100,000 records, 950,000 at 500,000 (marked: not measured).

Others seen, not in the three: the diff of a branch (2.0 s at 7,999 records, same code path, `load_snapshot`; about 25 s at 100,000 records, **extrapolation**), the broad search (SQL for three common words: 54, 312, 338 ms at 1,000, 6,006, 7,999 records),
`get_node` per hit in search (113 SQL transactions per search at 6,000 and above), memory in the worker (section 4), 64 writers on one branch head (0122 limit 2).

## What was not measured

- 10,000 records (the aim) and anything larger: the budget went to waiting for the queue to drain (sections 1 and 2). Nothing above 7,999 is measured.
- 256 writers and 256 clients, list files, the mixed 90/10 row, interviews, uploads, restart, two processes (out of scope or left out for time); the 0122 rows for these have no 0124 partner.
- Ask and search stack samples (section 7, cost 3). Stack samples of the front door are 22 and of the worker 11: indications.
- A model with latency (the stub answers at once, as in 0122): with a real model the number of calls per save (about 11) caps the drain by arithmetic only.
- Repeats: every row was run once; the spread is 0122's, not mine. One-writer rows are 4 to 30 saves.
- The write rows at 1,000 and 6,006 records have no clean SQL transaction counts (see below), and 0122 has no write rows at those sizes (its empty-graph rows stand in, and they were not at the same size).
- Whether `scopes_at` misses: inferred, cache hits not counted. Whether the 1 GB of memory after work is the snapshots: not isolated.
- Cause of the 404s of the `open` level (192 to 537 per level, 2 to 6 percent, as in 0122): not investigated.

## What went wrong

- **The `pg_xacts` of the write rows at 1,000 and 6,006 records are contaminated.** The counter is the database's, and the 64-client ask level before them leaves the asks it dropped running in the server (about 100,000 transactions after the level
  ended). I found out at 6,006 records (7,065 transactions per ack for one writer, against 800 later) and added a `settle` level (waits, reports the idle transaction rate) before each write row of the 7,999-record segment; the earlier rows keep their numbers and are marked "not settled" in the table.
  Their acknowledged counts, times and read-backs are not affected.
- **Segment waits dominated the budget.** The queue drain after each seeding segment (2,529 s and 1,728 s) was waited for, as in 0122, so that the measure rows start with the queue empty. This used about 70 of the 117 minutes of the run;
  the largest size is 7,999 instead of 10,000 for this reason.
- Two `Bash` calls were refused by the automatic permission check once ("no verdict, transient"); I retried and the second attempt ran. No effect on the data.
- The 6,006-record 1-writer row has 5 saves, the 7,999 row 4 saves: the interval between 7 and 11 s per save leaves few in 40 s. The p50s are from 4 and 5 saves; 0122's rows have 3.
- The profiled 8-writer row at 7,999 ran with gdb stopping the server for each sample: 8.72 acks per second against 11.15 unprofiled; its numbers are shown but the unprofiled row is the one compared with 0122.
- A few requests timed out while seeding (segments B and C: 1 save, 1 ask and the write that held them, each); they were not acknowledged and are not counted. The server log has 38 `head moved again and again` warnings for ingest jobs and 31 jobs retried after `head_moved`, none dead-lettered (the job table was empty at the end of every segment).
- The first 0124 measure plan (A, B) was written before `settle` existed; B's rows are marked.
- Machine load varied (0.6 to 9.5); other agents ran builds during the 1,000-record rows. Rows with a load above 5 at the start are in the table with it.

## Deviations from the spec

- Largest size 7,999 records, not 10,000 (the aim) and not above (budget; see above).
- Segment A to 1,000 and B to 6,009 were run on the way, and the measure rows were run at 1,000, 6,006 and 7,999 records after each (the numbers of saves already stored, from the database), not at exactly 1,000, 6,000 and the largest size. The write rows add saves, so each segment after them starts from the larger count (1,656, 6,364).
- The stack samples of the worker are one hand-taken set during the drain after segment C (not in a plan) and one `profile_drain` set; both are listed.
- Added to the harness (all in `scripts/load/`): `plans124.py`, `tables124.py`, the `settle` and `profile_drain` features of `run_matrix.py`, two tallies of `prof.py`, the README section. Plan files for the three segments are kept (`plan_size124_*.json`, `plan_measure124_*.json`); `plans124.py profile` was not used.
- Rounded nothing away; where 0122's own repeats differ by 30 percent, a 30 percent difference is called inside spread.

## Files and cleanup

Changed (all under `scripts/load/` except this file): `README.md`, `run_matrix.py`, `prof.py`, `plans124.py`, `tables124.py`, `plan_size124_{A,B,C}.json`, `plan_measure124_{A,B,C}.json`,
`results/0124-seed-{A,B,C}.jsonl`, `results/0124-measure-{1000,6000,8000}.jsonl`, `results/0124-profile-drain-during-seed-C.txt`, `results/0124-logs/S1.server.log.gz`, `results/tables-0124.md`, `results/tables-0124-against-0122.md`,
`docs/spikes/0124-load-after-the-source-read-fix.md`. 0122's result files and the 0095 and 0112 plans are untouched; the defaults of `run_matrix.py` are still 0122's.

Cleanup, checked at the end: no process of mine running (no `ko-server`, stub, harness, gdb), ports 39700 to 39799 not listening, database `ko_w124` dropped (the other databases of the server are as they were), `/var/tmp/ko-load124` and the build log removed,
free disk 17 GB (it was 17.5 GB at the start; the guards never fired). The release binary is in the root `target/` as built, untouched.
