# Spike 0095: large tenant under load, rerun after the write and memory fixes

Measured 2026-12-05 by worker95, through HTTP, with the stub model (`scripts/load/stub.py`). No product
code changed. Harness, plans and raw results: `scripts/load/` (`README.md`; `results/0095-*.jsonl`,
`results/tables-0095.md`, server logs in `results/0095-logs/`). Before column: `docs/spikes/0091-large-tenant-load.md`.

## Summary

1. **Acknowledged writes are no longer lost, but "acknowledged" is not "stored".** At 1, 8, 64 and 256
   concurrent writers every acknowledged chat write was readable once the job queue was idle (0 of 247,
   1,154, 537 and 465 lost; 0091: 0 of 120, 165 of 251, 318 of 318, none completed). No job was
   dead-lettered. Not fixed: with 8 or more writers the server acknowledges 25 to 50 writes per second while
   the worker stores 2 to 6 per second, so a backlog of 1,000 to 2,200 jobs builds in 20 s and takes 1 to
   4 minutes to clear. A job whose request the client dropped stays leased for 300 s (Postgres) or is never
   run again (in-memory queue, 1 of 985). One kind of write is still lost: interviews, 87 percent at 4
   concurrent interviewers.
2. **Memory no longer grows with the square of the records; it grows linearly, and the line is steep.**
   1,000 saved facts take 1.15 to 1.19 GB (0091: 3.5 GB at 200). Long-interview records take about 0.75 MB
   each. The 6 GB guard stopped the server at about 7,800 records. 10,000 and 100,000 records were not
   reached; 100,000 would need 75 to 120 GB.
3. **Seeding is slower than memory is large: each record costs more than the last.** CPU per saved fact
   rose from 0.05 s (record 125) to 0.30 s (record 875), linear in the number of records. One writer
   seeds 1,000 facts in 191 to 241 s (5 to 4 per second, from 15 per second down to 3 within the 1,000).
   Cause found with stack samples: the in-memory store's `nodes_by_type` scans every node and deep-copies
   each match, and every ingest, every read view and every write transaction calls it (bottleneck 1).
4. **Reads now use more than one core.** 300 to 360 percent CPU of 4 cores (four tokio threads at 50 to
   96 percent each; 0091: one core, 72 to 122 percent). Search/open/list-files give 610 to 1,290 per
   second at 8 to 1,024 clients (0091: 418 to 913), ask 29 to 49 per second (0091: 25 to 30 at 8 or more clients). Search and
   list-files cost per request grows with the records (2.5 to 5.2 ms of CPU per search from 1,000 to
   5,020 records).
5. **Privacy held**: 0 leaks in about 17,000 acknowledged writes read back (10,861 chat, 6,030 interview
   replies, 27 files; 709 confidential).

## Machine and method

- 4 vCPU, 16 GB, shared with other agents (builds in the background). **Load average at the start of the
  measured levels ranged from 0.1 to 7.0** (it is in every row of `tables-0095.md`, column "loadavg
  before"; my own server and generator are part of it). Free disk 13 to 17 GB, one transient dip to 6.1 GB
  caused by another agent's build (see "Anything that broke"). Treat throughputs as noisy and low; the shapes
  and the failure counts are the result. **Do not quote the throughputs as capacity.**
- **Server**: `ko-server` release build, `CARGO_INCREMENTAL=0 cargo build --release -p ko-api --bin ko-server`
  (the spec's `-p ko-server` is not a package name; the binary is in `ko-api`) from the shared working tree
  at HEAD `ae7f7ca` (contains 0093 `73c5400` and 0094 `a9af973`), binary sha256 `8060d37b6e1873e4...`, run
  from a private copy `/var/tmp/ko-load95/ko-server`. In memory. Postgres (port 55432, my database `ko_w95`)
  for the control plane (sessions, registry, usage, job queue) in the main sessions; sessions without
  Postgres are marked `np`. I did not need to start my own Postgres.
- **Model, people, load generator**: as in 0091 (stub on loopback with latency 0; 32 to 128 people signed in
  through the stub OIDC provider, cookie sessions; closed loop, N clients = N in flight, one asyncio
  process; 20 s per level after 5 s warm-up unless stated). Generator CPU 1 to 5 percent of one core,
  event-loop lag p99 under 5 ms, so the server was the limit.
- **Guards**: server over 6,144 MB resident stops the session (fired twice, below); free disk under 6.2 GB
  for three samples stops it (fired once on a transient). Kill by pid only.
- **Read-back**: after every write level the harness waits for the job table to have nothing queued and
  nothing leased (up to 420 to 600 s), then reads back every acknowledged write as its author (confidential
  ones as admin), as a second person (non-confidential must be visible, confidential must not), and by five
  people's broad searches for the confidential tokens.
- **Seed paths** (spec asks for a faster path through the public API if chat is too slow):
  - *chat*: ask with a `FACT ...` message, then `POST /v1/captures/{id}/save`, as in 0091. One record per
    save. Used for the first 1,000 records everywhere.
  - *interview*: `POST /v1/interviews`, `start`, 30 times `reply?wait=25`, `complete`. The 30 replies are
    ingested by one job, so the per-ingest scans are shared by 30 records. Records are claims from
    interview replies, not chat saves, and one person has one open interview at a time. Used to go from
    1,000 to the memory limit. **It is only safe with one interview writer** (see "Anything that broke").
  - *file upload*: tried and rejected. `POST /v1/files` of a document queues no ingest job (the stub saw 0
    model calls for 269 uploads of 50 statements each, `results/0095-probe-bulk-upload.jsonl`), so uploads
    seed nothing searchable. There is no other public ingest route (connectors are a closed crate).

### What was not measured, and why

- **10,000 and 100,000 records.** Memory: the 6 GB guard fired at about 7,800 records (below). 10,000 records would need an extrapolated 7.5 to 11.7 GB, and 100,000 is out of reach by any path I
  found (memory and per-record cost, extrapolations in section 2).
- **Reads and mixed load at the largest size (about 7,800).** The guard ended that session during seeding.
  The largest size with reads and the mixed run is **5,020 records**.
- **Ask with 1,024 clients**: nothing completes inside the 25 s window (same as 0091). At 30 to 49 asks per
  second 1,024 clients wait 20 to 34 s each; I did not run a longer window.
- **Ask with a 1 s model latency**, the persistent (Omnigraph) server, several replicas, a real provider:
  not run (no omnigraph build allowed; the 0091 numbers for the model cap stand untested).
- **Which function the interview failures come from.** The server never logs the error text of an interview
  job (by design, `interview_work.rs` `failure_kind`), so the cause below is from code, not from a log.

## 1. Lost writes (write_chat: ask, then save; in-memory release server with Postgres; fresh empty server per row; 20 s level)

| writers | | acknowledged | **lost** | errors returned | dead-lettered jobs | jobs queued when load stopped | until nothing queued | machine load |
|---|---|---|---|---|---|---|---|---|
| 1 | 0091 | 120 | **0** | - | 0 | - | - | 5 to 12 |
| 1 | now | 247 | **0** | none | 0 | 0 | 0 s (but 302 s until nothing leased, see 2) | 3.6 |
| 8 | 0091 | 251 | **165** | 1 `head_moved` event, 1 conflict 409 | 176 | - | - | 5 to 12 |
| 8 | now | 1,154 | **0** | 36 `head_moved` events, 1 thread 409 | 0 | 2,231 | 257 s | 0.1 |
| 64 | 0091 | 318 | **318** | 2 `head_moved` events | 326 | - | - | 5 to 12 |
| 64 | now | 537 | **0** | 16 `head_moved` events | 0 | 1,101 | 228 s | 3.5 |
| 256 | 0091 | none completed | - | 41 thread-create 409s | - | - | - | 5 to 12 |
| 256 | now | 465 | **0** | 7 `head_moved` events, 4 thread 409s | 0 | 955 | 63 s | 3.6 |
| 8 (no Postgres) | now | 985 | **1** | 26 `head_moved` events | 0 | - | 129 s | 3.1 |
| 64 (no Postgres) | now | 1,247 | **0** | 109 `head_moved` events | 0 | - | 222 s | 2.4 |
| 256 (no Postgres) | now | 1,053 | **0** | 103 `head_moved` events | 0 | - | 166 s | 1.5 |

- *Errors returned*: the SSE stream of the ask carries `event: error {"error":"the branch changed;
  retry","code":"head_moved"}`; the request is answered 200 and the save never happens, so it is not an
  acknowledged write. 1.4 to 10 percent of asks at 8 to 256 writers. The chat engine already tried 5 times; the caller must retry
  (0093 retries direct saves 20 times, not this path).
- *Dead-lettered*: none, by log (`job dead-lettered` never appears) and by the job table (no `dead` rows).
- *Lost*: 0 in every Postgres run once the queue was idle. The single loss without Postgres
  (`Wc32735cx0x41z`) was in a job running inside a request the generator cancelled at the end of the level;
  the in-memory queue keeps a leased job leased forever (`crates/worker/src/queue.rs` `leased` map, only
  `failed` requeues it), so it is a real loss there; with Postgres the same job comes back after the lease.
- *Throughput of acknowledgements*: 10.8, 49.3, 24.3, 23.3 per second at 1, 8, 64, 256 writers (0091: 12.9,
  25.3, 37.5, none). The 64 and 256 rows ran at machine load 3.5 against 0.1 for the 8-writer row, and the
  no-Postgres runs gave 41 to 50 per second at every level, so the 64 and 256 Postgres rows are depressed by
  load and probably by Postgres: `sqlx` slow-statement warnings (over 1 s) for a single-row `DELETE FROM jobs`
  (1.12 s, 1.64 s), `INSERT INTO usage_events` (2.85 s) and `INSERT INTO jobs` (1.02 s) are in
  `0095-logs/W64.server.log.gz` and `W256`. I did not isolate Postgres from the other agents' disk use.
- *Where the stored rate is*: records per second actually stored (acknowledged divided by load time plus
  time until nothing queued) is 12.3, 4.2, 2.2 and 5.6 at 1, 8, 64, 256 writers (Postgres), 6.6, 5.2, 5.7
  without. One writer stores as fast as it writes; more writers only pile up jobs.
- *Other write kinds* (first pass, 8 writers, 20 s, seed 60, `plan_wk.json`, `0095-results-w-first.jsonl`):
  chat with 1 s model latency 4.35 per second, p50 1.03 s (0091: 1.0 per second, p50 6.35 s), 0 lost after
  the leases expired (24 of 93 not yet stored at 240 s); feedback 214 per second, 100 conflict 409s, 3 of
  265 turns do not show the last rating (0091: 2 of 94); **interviews 237 of 268 lost** (below); file
  uploads 51 per second, 0 lost of 1,141, **55 HTTP 500** and 58 409s; mix 90/10 at 64 clients ran, ask
  17 per second, not further analysed.

## 2. Memory and seed rate

"Records" are saved claims; the chat path writes one per save, the interview path 30 per interview.
Every row was read back in full (0 missing, 0 leaks) before the next stage.

| records | path | server RSS | seed rate (one writer) | 0091 |
|---|---|---|---|---|
| 250 | chat | 246 to 287 MB | 8 to 15 per second | 2.1 GB at 150, 3.5 GB at 200; 1 writer 12.9 per second |
| 1,000 | chat | 1,148 to 1,187 MB (4 runs) | 191 to 241 s: 4.1 to 5.2 per second | not reached |
| 1,000 | chat, 3 writers | 875 MB at 1,000 acknowledged, 1,175 MB after the backlog | 11.8 acknowledged per second, 3.9 stored per second (171 s to drain 1,028 jobs) | - |
| 3,010 | chat 1,000 + interview 2,010 | 2,516 to 2,522 MB (2,482 at 3,040 in M) | 6.9 to 7.5 per second in the interview stage | not reached |
| 5,020 | + interview 2,010 | 3,989 to 3,996 MB | 3.8 per second | not reached |
| about 7,800 | + interview | **6,176 MB, guard stopped the server** (5,985 MB at 7,630) | 2.1 per second at 7,600 | - |
| 10,000 | - | **not reached** (linear extrapolation 7.5 to 11.7 GB) | - | - |
| 100,000 | - | **not reached** (extrapolation 75 to 117 GB) | - | - |

Rate over time, one writer, quiet machine (load about 1), `0095-results-m.jsonl`: chat, per 250 records
15.3, 7.1, 4.3, 3.1 per second (CPU 0.05, 0.12, 0.21, 0.30 s per record); interview path per 510 records
8.7 per second at 2,000, 5.6 at 3,000, 4.1 at 4,000, 3.2 at 5,000, 2.6 at 6,000, 2.1 at 7,600 (CPU 0.11,
0.17, 0.24, 0.30, 0.37, 0.47 s per record). Memory per record: 1.15 MB (chat, first 1,000), 0.70 to 0.78 MB
(interview). The per-record cost is linear in the size; a linear fit of the chat path (0.00034 CPU-s
per record per existing record) puts 10,000 saved facts at about 5 CPU-hours and 100,000 at about 20 CPU-days
(extrapolation, not measured).

## 3. Reads and ask by size (in-memory release server with Postgres)

Before column: 0091 session A (150 records, 64 people, load 5 to 12). Now: 1,000 records (`results-s-attempt1`,
128 people, loads 1.6 to 5.7), 3,010 and 5,020 records (`results-s5`, 128 people, loads 1.1 to 6.0).
Cells are ok per second / p50 seconds. Errors: none, except `open`: 1.6 to 2.5 percent are 404 (the harness
opens nodes it found as admin; a confidential node is invisible to a member, as designed).

| workload | clients | 0091 (150) | 1,000 | 3,010 | 5,020 |
|---|---|---|---|---|---|
| search | 8 | 457 / 0.016 | 955 / 0.008 | 789 / 0.010 | 612 / 0.012 |
| search | 64 | 566 / 0.110 | 849 / 0.062 | 811 / 0.079 | 653 / 0.097 |
| search | 256 | 418 / 0.620 | 1,061 / 0.231 | 857 / 0.298 | 661 / 0.386 |
| search | 1,024 | 535 / 1.92 | 988 / 0.884 | 871 / 1.17 | 707 / 1.45 |
| open | 8 | 813 / 0.009 | 719 / 0.009 | 1,059 / 0.007 | 976 / 0.007 |
| open | 64 | 609 / 0.093 | 1,065 / 0.058 | 1,144 / 0.055 | 1,105 / 0.057 |
| open | 256 | 519 / 0.50 | 1,196 / 0.208 | 1,213 / 0.209 | 1,149 / 0.220 |
| open | 1,024 | 630 / 1.63 | 1,289 / 0.777 | 1,205 / 0.842 | 1,152 / 0.879 |
| list_files | 8 | 824 / 0.008 | 1,018 / 0.008 | 802 / 0.009 | 686 / 0.011 |
| list_files | 64 | 679 / 0.089 | 1,102 / 0.057 | 920 / 0.069 | 762 / 0.083 |
| list_files | 256 | 908 / 0.27 | 1,070 / 0.227 | 904 / 0.281 | 779 / 0.328 |
| list_files | 1,024 | 913 / 1.13 | 829 / 1.17 | 960 / 1.07 | 817 / 1.25 |
| ask | 8 | 30.2 / 0.25 | 42.5 / 0.18 | 31.7 / 0.24 | 29.5 / 0.26 |
| ask | 64 | 26.6 / 2.31 | 49.1 / 1.25 | 32.7 / 1.96 | 29.3 / 2.15 |
| ask | 256 | 25.4 / 10.1 | 46.5 / 4.61 | 38.4 / 7.87 | 31.3 / 7.92 |
| ask | 1,024 | none in 25 s | none in 25 s | none in 25 s | none in 25 s |

p99 and the other columns are in `results/tables-0095.md`. Latency is clients divided by throughput, as in 0091.
Ask throughput fell from 42 to 29 to 31 per second as the records grew (same CPU, 4 busy threads).

**Is it still one core?** No. Server CPU at 8 to 1,024 clients: 1,000 records 152 to 320 percent; 3,010 records
261 to 355 percent; 5,020 records 281 to 363 percent (0091: 72 to 122 percent at 8 or more clients). Per-thread sampling
(`top_threads_pct`): four tokio workers each at 48 to 96 percent, the fifth thread idle, at every level.
So the global store mutex is gone as the read limit (0094: reads clone an `Arc<State>` and scan with no lock).
The new limit is CPU per request and it grows with the records. CPU-milliseconds per request, from CPU
percent over ok/s: search 2.5 (1,000), 3.8 (3,010), 5.2 ms (5,020); list_files 2.8, 3.7, 4.7 ms; open 2.1,
2.5, 2.9 ms; ask 60 (1,000), 108 (3,010), 118 ms (5,020). The machine was loaded (1 to 6), so some of this
is noise, but the direction is the same for every read and the stack samples explain it (bottleneck 1).

## 4. Mixed load, 90 percent reads, 10 percent writes, 256 clients, 60 s, at the largest size reached (5,020 records)

Weights as in 0091: search 40, open 20, list_files 10, ask 20, chat save 6, feedback 2, upload 1, interview 1.
Machine load 4.4.

| operation | ok per second | p50 s | p99 s | errors |
|---|---|---|---|---|
| search | 18.4 | 0.46 | 0.85 | - |
| open | 9.7 | 0.46 | 0.78 | 2 x 404 |
| list_files | 4.1 | 0.47 | 0.78 | - |
| ask | 8.7 | 16.1 | 27.7 | - |
| write_chat (ask then save) | 2.9 | 9.9 | 27.7 | 3 `head_moved` events |
| feedback rating | 0.58 | 0.57 | 0.85 | - |
| upload | 0.43 | 1.03 | 2.34 | - |
| interview | 0 | - | - | 20 x 409 (one open interview per person) |

Reads were 2,452 of 2,690 completed operations (91 percent). The server ran at 340 percent CPU (four threads at
82 to 88 percent). Search fell from 650 per second read-only to 18 per second here: the asks (p50 16 s)
hold about half of the clients, and the closed loop shows it. 0091's mix at 64 clients gave 98 operations per
second in total with 60 of 81 writes lost; here 45 per second at 256 clients, **0 of 175 chat writes, 27
files and 31 rated turns lost, 0 leaks**, but 420 jobs were still queued when the load stopped, 230 s until
nothing was queued and 299 s until nothing was leased.

## The first three bottlenecks now

### 1. `nodes_by_type` scans and deep-copies, and everything calls it (cost grows with every record)

Evidence: CPU per saved fact grows linearly (section 2); CPU per read request grows (section 3). Stack samples
(`scripts/load/prof.py`, 14 gdb samples of the busy threads, 64 clients, 4,000 records, interview-seeded;
`results/0095-results-s6.jsonl`, field `profile`; each level ran slower while being sampled):

- `list_files` (47 busy samples besides the main thread): 40 were copying or walking nodes
  (`Vec<Node>` collect, `Node::clone`, drop, the `im` iterator), 32 of them under `ko_store::store::records_of` <
  `ko_graph::graph::load_scopes` < `ko_api::files::list` (or `ko_files::Files`).
- `search` (48): the same `load_scopes` path (10 samples) and `ko_ontology::storage::load` / `load_nodes` (11); the
  policy check `Authorizer::decide_inner` (10).
- `open` (48): 28 in `load_scopes` < `ko_api::routes::get_node` (a read of one node loads every scope).
- background ingest (earlier sampling during seeding): `records_of::<Claim>` under `ko_packs::build::PackBuilder`,
  `ko_conflict::detect::Run::load` and `ko_interview::ingest::Extractor`.

Code: `crates/store/src/memory.rs` line 630, `nodes_by_type`: `state.nodes().filter(|n| n.ty == *ty).map(|n|
(**n).clone())`, a scan of every node and a deep copy of every match, no index by type. Called through
`records_of` (`crates/store/src/store.rs` line 150) by `load_scopes` (`crates/graph/src/graph.rs` line 46), which
`view_as` (line 303) runs for **every read view** and `Tx::new` (`crates/graph/src/tx.rs` line 74) for **every
write transaction**; by `records_of::<Claim>` in `crates/packs/src/build.rs:498`, `crates/conflict/src/detect.rs:740`,
`crates/interview/src/ingest.rs:980` and `:1841` (once per ingest); and by the ontology load per search and ask
(`crates/ontology/src/storage.rs:48`). 0094 made commits cheap; the typed scan was not part of it.

Cost to lift: small to medium. A by-type index in `State` (like the token index), `Arc<Node>` results instead of
deep copies, and a cached scope table per commit. Test that fails today: a per-request CPU assertion at 100
and 5,000 records that must stay within a factor of 1.5.

### 2. Writes are acknowledged long before they are stored, and the worker is starved by the request path

Evidence: section 1. Acknowledged 25 to 50 per second, stored 2 to 6 per second at 8 to 256 writers; 955 to
2,231 jobs queued when a 20 s load stops, 63 to 257 s to work them off; the stub's model calls during the
load window (no Postgres, 256 writers): 1,171 router calls and **3 extraction calls**, i.e. the ingest jobs
barely ran while asks were being served (same at 64 writers: 46 extraction calls for 986 acknowledged saves),
against 410 extraction calls at 8 writers. One writer keeps up (12.3 stored per second).

Mechanism and code (read, partly verified):
- Jobs run inside request handlers: `crates/api/src/routes.rs` `settle` (line 42) runs `Worker::run_until_idle`
  in the request that wrote. The lane (`crates/worker/src/worker.rs` `run_once` line 69, `Lanes`) lets one
  job per tenant run; a drain that finds the lane busy returns at once, so most requests acknowledge
  immediately and leave their job in the queue.
- A tenant's jobs and its asks share one FIFO in the model limiter (`crates/models/src/resilient.rs` `acquire`
  line 216; fairness is per tenant, not per kind of work), cap 8 by default. With 256 asks in flight a job's
  next model call waits behind them. This is consistent with the call counts above; I did not run the test
  that would prove it (a larger `KO_MODEL_MAX_CONCURRENCY`, or asks off).
- **A dropped request strands its job.** The job runs in the request's own future. When the client goes away
  the future is dropped mid-job. With Postgres the row stays `leased` until the 300 s lease
  (`crates/control-pg/src/queue.rs:28` `DEFAULT_LEASE`, no heartbeat) and then runs again: the writes were not
  lost, but 1 writer's last save was not stored for 302 s (`queue_wait.idle_s` 302.4 in W1; the job-table row
  at the end of the smoke run: `Ingest`, `leased`, `attempts 0`, lease expiry five minutes later). With the
  in-memory queue it is never run again (1 of 985 in W8np).
- Head-moved detection has a hole: `RuntimeError::is_head_moved` (`crates/worker/src/error.rs` lines 88 to 113)
  unwraps `IngestError::Store` and `::Graph` but not `IngestError::Conflict`, `::Belief` or `::Pack`, which
  wrap further store errors, and ingest runs pack, belief and conflict steps. 23 lines `job failed ...
  error=head moved: expected ..., actual ...` (attempts 0 and 1) appear at 8 writers (`W8.server.log`), so
  some lost races are still counted as failures (requeued after 250 ms; none dead-lettered). Which variant
  is the source I did not establish.
- Postgres under write load: single-row statements over 1 s (section 1).

Cost to lift: medium. Run jobs from a task that does not die with the request (`spawn_worker` already exists
for the interview routes), give asks and jobs separate limiter lanes, a lease heartbeat or a short lease, and fix
`is_head_moved` (match through the engine errors). Test that fails today: 8 writers for 20 s, assert that
everything acknowledged is readable within 30 s of the last acknowledgement.

### 3. The in-memory store still keeps about 0.75 to 1.2 MB per record, so it holds about 8,000 records in 6 GB

Evidence: section 2 (1,000 chat records 1.15 GB; 7,630 interview records 5.99 GB). Linear, no longer
quadratic. A saved fact is many commits (0091 counted about 10 model calls and a number of commits per fact) and a commit still allocates a path in each of the maps (`State`'s
`im::OrdMap`s: nodes, edges, incident, token index) plus the commit record and its changes. I did not measure
what the 0.75 MB is made of; there was no heap profiler and no product change allowed.

Code: `crates/store/src/memory/state.rs`, `crates/store/src/memory.rs` (one `Arc<State>` per commit, kept for
the life of the process; I found no pruning of old commits). Cost to lift: unknown until profiled; options are fewer
commits per fact (batch pack and belief work, the 10 model calls and commits per fact of 0091 are unchanged),
dropping unreferenced old commit states, or the persistent store. This is a development-store limit; the
persistent server was not run here.

### Also seen (named, not ranked)

- **Ask is the expensive read**: 60 to 118 CPU-ms per ask at 1,000 to 5,000 records, 26 of 52 busy samples in
  `ko_policy::Authorizer::decide_inner` (the Cedar check per node in `View`), so 30 to 50 asks per second on four
  cores. The model cap (8 slots) from 0091 was not re-measured.
- Per-request lookups in Postgres: `PgRegistry::one` and `PgSessions::get` appear in 2 to 3 samples per level.
- `/auth/*` rate limit, concurrent first sign-ins, upload quota scan: not re-measured (0091 still stands).

## Anything that broke (bugs, with evidence and location)

1. **Interview work loses data under concurrency.** 4 interview writers: **1,829 of 2,110** acknowledged
   replies were never stored, then 3,776 of 3,830 cumulatively (`0095-results-s3-iv-c4-invalid.jsonl`; those
   sizes are void, which is why they are not in the tables). 8 writers in the first pass: 237 of 268. With one
   interview writer: 0 missing of 6,030 (sessions S4 and S5) and of 630 (probe). The log has one line per failed job, with no cause:
   `WARN ko_worker::tenant::interview_work: interview work failed tenant=... interview=... kind="other"` (63, 73
   and 242 lines). Likely cause, from code and not proven: `work_interview`
   (`crates/worker/src/tenant/interview_work.rs` lines 409 to 441) turns every error, including a lost
   head race, into a `failed` flag and returns `Ok`, so the 0093 retry in `run_in_lane`
   (`worker.rs:115`) never sees it, and the replies' ingest is not run again. The API answers 200/202 for the
   reply. Same loss as 0091 (259 of 261).
2. **Upload answers 500 after storing the file.** `crates/api/src/audit.rs` lines 49 to 74 retries the audit
   commit 5 times on a lost head race and then returns 500 (`audit commit error=head kept moving`, 70 lines,
   55 HTTP 500 of 1,141 uploads at 8 writers; 0091 had 3 of 418). The file exists; the client is told it
   failed and the audit record is missing. The same 5-try loop is in `scim.rs:432` and
   `model_settings.rs:372`.
3. **A leased job is lost with its request** (bottleneck 2).
4. **`head_moved` reaches the caller from the ask** (section 1). Not a loss, but 2 to 10 percent of chat
   writes at 8 or more writers have to be retried by the client.
5. **Disk guard**: one session stopped at 17:59 on "free 6.1 GB" while the disk was at 13 to 16 GB a minute
   later; another agent's build (`backends/omnigraph/target` is 18 GB) was the cause. My guard was 6.5 GB
   then; I lowered it to 6.2 GB for three samples in a row. Session `S4`, 3,010 records, was lost and rerun.
6. **Memory guard**: fired at 6,145 MB in session S5 and at 6,176 MB in session M (last progress line: 7,630
   records at 5,985 MB, 86 s before the stop). In S5 the record count at that moment was not logged (progress every 5,000);
   M was run again with progress every 500 records.
7. Harness: my first queue wait (240 s) was shorter than the 300 s lease, so the first pass shows a few
   "missing" writes that were only stranded (W8 1, W64 2, 1 s-latency run 24 of 93; all present after the leases
   expired). Kept as `0095-results-w-first.jsonl` and `first-*.gz` logs; the tables use the second pass.

## Privacy read-back

Same checks as 0091 on every acknowledged write of the sessions that used the final harness (W, np, 1,000,
3,010, 5,020, mixed, memory): 10,861 chat saves (709 confidential), 6,030 interview replies, 27 files, 31 rated
turns: **0 leaks**. A second person found every non-confidential chat save and none of the confidential ones; the
admin found every confidential one (members hold no clearance for `confidential`, not even the author, as in 0091);
five people's broad searches for `Marker`, `recorded` and `team` returned none of the confidential tokens; another
person's personal file and private thread were 404. Interview replies were read back as their author only; the
second-person check for them was not made. **Missing** (acknowledged but unreadable after the queue was idle): 1
(W8np, section 1), plus the interview losses above (which are in the invalid or first-pass files). The label path
for `lead` clearance was not tested (nobody but the admin and the authors could be created without SCIM).

## Fixed, not fixed

- Fixed since 0091: acknowledged chat saves survive 1 to 256 writers (0 lost, 0 dead-lettered, was 165 of 251
  and 318 of 318); the 6 GB wall (3.5 GB at 200 records, now 1.15 GB at 1,000); reads use four threads (search 1.5 to 2.5 times, open up to 2.3 times, list-files about the same, ask
  1.4 to 1.9 times the 0091 throughput at 1,000 records).
- Not fixed: stored lag behind acknowledgement (minutes at 8+ writers); stranded leases; interview loss;
  upload 500; per-record cost growing with the records (seeding, search, list-files, ask); memory
  linear at about 1 MB per record; ask at 1,024 clients; sizes of 10,000 and 100,000.

## What one machine could not show

Sizes of 10,000 and 100,000 on any store; the persistent server; a real provider's latency; behaviour with
several replicas. Absolute numbers: four shared cores at a load average of 0.1 to 7.

## Files and cleanup

`scripts/load/` (harness changes: queue-wait and lease-aware read-back, per-thread CPU, seed stages with
rates and memory, interview seed path, stack-sample profiler, ports and database for 0095, logs kept; plans
`plan_w*.json`, `plan_sizes.json`, `plan_memory.json`, `plan_profile.json`; results and gzipped server logs in
`scripts/load/results/`). Removed after the runs: `/var/tmp/ko-load95/` (binary copy, data, scratch), database
`ko_w95` (and the probe database `ko_w95b`). Nothing of mine is running. Not committed by me.
