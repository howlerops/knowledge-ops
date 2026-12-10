# Spike 0122: load on `ko-server` with the Postgres store

Measured 2026-12-07 by worker0122, through HTTP, with the stub model (`scripts/load/stub.py`, latency 0 unless a row says
otherwise). No product code changed. Harness, plans and raw results: `scripts/load/` (`README.md`, section "Spec 0122
additions"; `results/0122-*.jsonl`). Every table below comes from `python3 -I tables122.py results/0122-*.jsonl`; the full
output is `results/tables-0122.md`. Server logs of the sessions quoted are gzipped in `results/0122-logs/` (colour codes
removed; no URL, key or token in them: checked). Before columns: 0095 (`docs/spikes/0095-large-tenant-load-rerun.md`,
in-memory server), 0112 (`docs/spikes/0112-load-on-the-persistent-server.md`, bucket).

**Privacy: 0 leaks.** 44 read-backs of 17,167 acknowledged writes (chat saves, interview replies, uploads; confidential ones as
admin; a second person; broad searches by five people), 0 leaks, 0 missing. Rows in which nothing was acknowledged have nothing
to read back; they are named in "What went wrong in the run" (rows without a read-back).

## Summary (the gap to the target, in plain words)

Target (ADR 0016): one tenant, 5,000 people, 500,000 records, a peak of 50 saves per second each stored within 60 s of its
acknowledgement, search and open under 300 ms at the 95th percentile.

**One `ko-server` on Postgres is about 3 times short of the write target at its best (15.4 saves per second at 8 writers
on an empty graph), 6 to 7 times short at 64 writers, and acknowledges nothing at 256 writers; it slows with every
record: at 8,617 records (1.7 percent of the target size) one writer needs 9 s per save and 8 writers manage about 2 saves per
second (25 times short). The largest size reached was 8,617 records in about 2.9 hours of seeding; 10,000 and 100,000 were not
reached. The Postgres store is not what limits it any more: the cost sits in the engines above the store, which read
every Source of the tenant at the start of every write, and in a single branch head that every interactive write must win.**

| | target | measured here (one server, Postgres store) | gap |
|---|---|---|---|
| saves acknowledged per second | 50 peak | empty graph: 3.1 to 4.5 (1 writer), **12.5 to 15.4 (8)**, 6.1 to 7.8 (64), **0 in 20 s (256)**; 120 s windows: 3.5 to 4.5 (64), 0.05 to 0.16 (256). At 8,574 records: 0.1 (1 writer), 1.95 (8), 0 (64) | 3 times short at best; 6 to 7 at 64 writers; 25 times short at 8.5k records |
| stored within 60 s | every save | 20 s of load: 24.7 to 27.4 s p50 at 8 writers, 15 to 19 s at 64 (met); **120 s of load at 64 writers: 106 to 125 s p50, every one of 60 sampled saves over 60 s (not met)**; at 8,574 records 8 writers: 29.9 s p50, 48.5 s max (9 sampled) | met only for short bursts; the worker does almost nothing while writers write |
| records | 500,000 | 8,499 with reads (8,617 at the end), 1.7 percent | 58 times larger than anything run |
| search, open p95 | under 300 ms | search: 47 ms (1k records), 102 ms (6k), 109 ms (8.5k) at 8 clients; 285, 642, 624 ms at 64 clients. open: 45, 60, 75 ms at 8 clients; 227, 235, 335 ms at 64 | met at 8 clients at every size; at 64 clients search fails past 1k records, open at 8.5k |
| mixed 90/10, 256 clients | n/a | 10.2 (1k), 6.1 (6k), 3.6 (8.5k) operations per second in total | p50 of search 5.8, 26, 34 s |

1. **Writes.** The store keeps up: stored-in-Postgres is not the delay (a commit is durable when it returns). The server does not:
   ~490 to 610 SQL transactions per ask-and-save pair (`pg_stat_database` counters ÷ saves, empty graph), 1.0 to 1.7 cores of
   server CPU, peak 15.4 saves per second at 8 writers, and **fewer writers is faster**: 64 writers get half of 8, 256 get none
   (all four runs: 0 acknowledged; 151 to 152 `503 write_busy` on thread creation in 20 s, 18 to 63 asks that ended in an SSE `error`
   event `head_moved`). 0112 on the bucket was 0.25 to 1.3 per second at 1 to 8 writers and nothing completed at 32 or more:
   this is 12 times faster at 8 writers, and it now completes at 64.
2. **Cost per save grows with the records.** One save takes 0.22 to 0.31 s (p50, ask plus save) on an empty graph and 8.9 to
   9.2 s at 8,617 records (1 writer, `work: stored`, two runs of 3 saves each). Seeding by chat saves, 8 writers: 13 records per
   second over the first 500, 5.4 per second over 1,000, 1.7 per second over the next 5,012 (2.2 per second at 2,500, a 3,004 s
   stage). CPU per record at 6,000 to 8,500 records is 0.5 to 1.0 s. Stack samples put the time in `Tx::start_at` (loads
   every Source node, `crates/graph/src/tx.rs` 79), its decode (`node_from_row_as`) and the `BTreeMap<SourceId,..>` it builds.
3. **Stored lag.** Every save queues about 2 jobs, and the worker is starved while writers write. 64 writers for 120 s: nothing was
   readable until the load ended (106 to 125 s p50, all 60 sampled over 60 s). The queue drains at **20 to 30 jobs per second
   on an empty graph (733 jobs in 24.8 s in the quiet run) but 2.4 per second at 6,000 records** (the 3,004 s seed left 9,775 jobs; they took
   **4,262 s to drain**). With a 1 s model (stub latency) the drain is 1.0 to 1.2 jobs per second whatever the writers (model
   limiter: 8 calls in flight, peak 8 seen).
4. **Reads** at size: search ceiling 360 per second at 1,000 records, 135 to 156 at 6,000 to 8,500 (256 clients); ask 11.5 per second
   at 8 clients (1k), 3.9 (6k); **ask at 256 clients completed nothing in 20 s at 6k and 8.5k**. Server RSS 203 MB, 1,070 MB, 1,232
   MB (1k, 6k, 8.5k; 1,360 MB at the end). Database: 34, 160, 219 MB (26 KB per record).
5. **Two server processes** on one database at 64 writers: 10.6 per second against 7.8 (20 s) and 5.6 against 4.5 (120 s), with
   different machine load in the two (6.7 against 1.9): no clear gain; no loss of an acknowledged write (0 missing), the
   stored lag at 120 s is the same (123 s p50).
6. **Restart** at 8,499 records: healthy after 3.4 to 3.5 s, first search 0.03 s, first ask 0.9 to 1.4 s, 4.3 to 5.0 s from
   start to first answer; a graceful stop is 0.7 s idle and **25.1 s under load**. Restarted under load (31 saves acknowledged in the level, 34 read back): 0
   missing, 0 leaks, the 65 queued jobs ran after the start.
7. **Faults found, not fixed** (below): an ask that is acknowledged and then ends in `head_moved` inside a 200 response; `write_busy`
   503 at 256 writers; summaries dropped on store errors; none loses an acknowledged write.

## Machine and method

- 4 vCPU, 16 GB, shared with other agents. **Load average at the start of each row is in its row** ("load"); it ranged from 0.1 to 11.2
  (other agents' builds and test runs; the 1 and 8 writer rows of run D ran at 1.0 and 0.9). The kernel's own count says how often the server
  waited for a core: `server_sched` in run D, in segment S3 and in every later row (on-CPU against runnable-waiting seconds; for example the 8-writer row
  of the quiet run: 30.5 s on CPU, 38.4 s waiting, over a 20 s window; 1 writer 9.2 s on CPU, 0.1 s waiting). **Treat throughputs as lower bounds
  of this shared machine, not as capacity.** Postgres 16 on 55432, default settings (`shared_buffers` 128 MB, `max_connections` 100,
  `synchronous_commit` on, `fsync` on), my database `ko_w122`.
- Source: HEAD `3aeef98` ("Land 0121"). `CARGO_INCREMENTAL=0 cargo build --release -p ko-api --bin ko-server` (3 min 55 s), copied to
  `/var/tmp/ko-load122/ko-server`, sha256 `9a8f28a89be634e2...`. Run with `KO_STORE=postgres`, `KO_DATABASE_URL` (control plane and graphs in the one database;
  `KO_STORE_DATABASE_URL` unset), `KO_VAULT_DIR` and `KO_MASTER_KEY` (generated once per session, kept in a 0600 file under the session
  directory so that a restart or a later segment reads the same vault), `KO_MODEL_MAX_CONCURRENCY` default (8), `KO_INGEST_COALESCE` default, group commit on (the server
  turns it on with `KO_STORE=postgres`), `RUST_LOG=warn`.
- Harness as in 0112 (closed loop, N clients = N requests in flight, 16 to 128 people signed in through the stub OIDC provider, a fresh
  database per write row, read-back after every write level, `ack_to_readable` probe of every 4th acknowledged non-confidential save). New in `scripts/load/`:
  kind `pgstore`; `second_server` level and `"split": true` (a second process on port 39612 on the same database; every second person talks to it);
  `branch_ops` (ontology proposal, branch list, diff, merge timed); `sql` (EXPLAIN ANALYZE of the store's own queries at the size reached);
  per-level `pg_activity` (wait events of my database's backends, once a second), `pg_xacts` (commits plus rollbacks of the database during the level),
  `server_sched`; database size and relation sizes in snapshots; seeding guards for database size (8 GB, never near: 0.22 GB) and free disk (8.5 GB).
- Seed paths: **chat saves** (ask, then save; real saves through the API, so claims, packs, beliefs exist) up to 6,009 records, then **interview
  replies** (30 per interview, one ingest job per interview) up to 8,499; both are public routes. The size session is run in segments on one kept
  database (`attach` without a server pid starts a new server and stub on the same data): S1 to 999, S2 to 6,009, interview seeds to 7,359, S3 to
  8,499 and then the restart rows. A server start comes before each segment's reads, which clears caches.
- Words: "acked" is the 2xx answer to the save. "`work`" is the field of the save response (`stored`: the job ran inside the request; `accepted`:
  queued). "idle s" is the time from the end of the load until the job table had nothing queued and nothing leased. "lost" is acknowledged and not readable after idle.
  "load" is the 1-minute load average at the start of the row.

## 1. Writes and backlog (20 s levels, `write_chat`: ask, then save; fresh server and database per row)

Four complete runs of the same plan on different machine load (run, load at the start of the 8-writer row): **A** (6.2), **B** (4.0), **C**
(diag run, 4.8; 8, 64 and 256 writers only) and **D** (0.9, quiet). Acked per second, then save p50 / p95 s, in the order A, B, C, D:

| writers | acked per s (A / B / C / D) | save p50 s (A / B / C / D) | save p95 s (D) | errors (D) | `work` | queued when load stopped (D) | idle s (A / B / C / D) | ack to readable p50 / p95 / max s (D; n; over 60 s) | lost | dead | 
|---|---|---|---|---|---|---|---|---|---|---|
| 1 | 3.1 / 3.8 / - / **4.45** | 0.31 / 0.24 / - / 0.22 | 0.37 | - | stored | 0 | 0 / 0 / - / 0 | 0.4 / 1.0 / 1.0 (25; 0) | 0 | 0 |
| 8 | 12.5 / 15.3 / 15.0 / **15.4** | 0.34 / 0.31 / 0.30 / 0.27 | 1.62 | - (1 `head_moved` in B) | accepted | 713 + 20 leased | 29.3 / 35.3 / 31.3 / 24.8 | 24.7 / 26.0 / 26.8 (65; 0) | 0 | 0 |
| 64 | 6.1 / 7.2 / 6.1 / **7.75** | 6.9 / 5.5 / 6.6 / 5.4 | 8.3 | 50 `sse_error:head_moved` | accepted | 241 + 20 | 9.5 / 9.4 / 9.5 / 11.5 | 16.6 / 19.7 / 20.0 (37; 0) | 0 | 0 |
| 256 | **0 / 0 / 0 / 0** | - | - | 152 `503 write_busy` (thread creation), 63 `sse_error:head_moved` | - | 1 | - | - | - | 0 |

120 s windows (nothing is stored while the writers write: the sampled saves become readable after the load ends):

| writers | acked per s (A / B / D) | acked in 120 s (D) | save p50 / p95 s (D) | errors (D) | queued when load stopped (D) | idle s (A / B / D) | ack to readable p50 / p95 / max s (D; n; over 60 s) | lost | dead | load (D) |
|---|---|---|---|---|---|---|---|---|---|---|
| 64 | 3.48 / 3.64 / **4.52** | 542 | 5.9 / 14.5 | 270 `sse_error:head_moved` | 1,011 + 20 | 54.9 / 54.2 / 60.2 | **119.9 / 123.5 / 123.8 (60; 60)** (A 125.3, B 105.8) | 0 | 0 | 4.1 |
| 256 | 0.12 / 0.05 / **0.16** | 19 | 43.9 / 94.1 | 438 `sse_error:head_moved`, 201 `503 write_busy` | 185 | 4.2 / 3.2 / 3.2 | 18.7 / 37.1 / 37.1 (4; 0) | 0 | 0 | 2.6 |

- No `500`, no 404, no dead-lettered job, nothing lost in any row. The two failure kinds are `head_moved` (an ask whose commit lost the race to the head: the server answers 200, streams `ack` and
  `noted`, then `event: error {"error":"the branch changed; retry","code":"head_moved"}`; first body in `results/0122-results-w4.jsonl`, key `bad_body_samples`)
  and `503 write_busy` on thread creation (`{"code":"write_busy","details":{"retry_after_seconds":1}}`).
- The server is not idle and not alone on the machine: 1.5 to 1.8 cores (`server_cpu_avg_pct` 150 to 181 in D at 8 to 64 writers) with `runnable_waiting_s` 38 to 45 s per 20 s level.
  At 1 writer, on a quiet machine, it uses 0.44 cores and waits 0.1 s: a save is 0.22 s of mostly sequential work.
- **SQL statements per save**: `pg_xacts` ÷ acknowledged saves: 494 (1 writer, run B), 492 (D), 609 (8 writers, D); about 8,500 transactions per second reach Postgres at 8 writers.
- Postgres wait events of my database's backends (sum of backend-samples over the level, once a second, `pg_activity`, run C and D):
  8 writers: `WALSync` / `WALWrite` 3 + 3 samples of 19 (the commit itself is a small part), `Lock/tuple` 1; **64 writers: `Lock/tuple` 11 of 19 samples
  (about 0.6 backends waiting at any time), `idle in transaction` (a backend holding the branch lock while the server works) 5**; **256 writers: `Lock/tuple` 88 to 116 of 19
  (5 to 6 backends waiting on the branch row on average)**. `Lock/tuple` is the `FOR UPDATE` on the branch row (`crates/store-pg/src/store_impl.rs` 39, `sql.rs` 157).
- Model calls per saved fact (stub counts, 1 writer, run A, 62 saves): conflict 70, extraction 71, memory 71, router 71, summary 413: **11.2 calls per save** (a number used below).

Model with latency (not asked by the spec; `plan_latency122.json`; the stub answers after 1 s; 30 s windows; load 2.4 and 0.3):

| row | writers | acked | per s | save p50 / p95 s | queued when load stopped | idle s | ack to readable p50 / p95 / max s (n; over 60 s) | lost | dead |
|---|---|---|---|---|---|---|---|---|---|
| PL8 | 8 | 86 | 2.87 | 1.08 / 2.08 | 164 + 18 leased | 158.2 | 91.4 / 145.0 / 153.3 (21; 17) | 0 | 0 |
| PL64 | 64 | 216 | 7.2 | 8.95 / 9.07 | 437 + 15 | 427.4 | 182.8 / 328.1 / 362.4 (53; 50) | 0 | 0 |

The stub's peak in flight was 8 in both rows (`KO_MODEL_MAX_CONCURRENCY` 8): the worker's 452 jobs took 427 s (1.1 per second).

## 2. Concurrent interviews and uploads (20 s)

Two runs (A: load 5.0, 4.3, 4.9, 6.0; B: load 6.9, 4.9, 3.6, same plan):

| row | clients | completed A / B | per s (B) | save p50 / p95 s (B) | errors | queued after load (B) | idle s (B) | lost | dead |
|---|---|---|---|---|---|---|---|---|---|
| PI4 | 4 interviewers | 100 / 95 | 4.75 | 0.80 / 1.29 | none | 1 | 1.1 | 0 | 0 |
| PI8 | 8 | 93 / 101 | 5.05 | 1.57 / 2.13 | none | 4 | 1.1 | 0 | 0 |
| PI16 | 16 | 50 / 101 | 5.05 | 2.88 / 4.13 | none | 14 | 3.1 | 0 | 0 |
| PU8 | 8 uploaders | 830 / 922 | 46.1 | 0.14 / 0.27 | none | 762 / 911 | 24.0 / 24.9 | 0 | 0 |

Interviews complete (`interview_complete:200:done` for every one; no `head_moved` reaches the client: 0112 completed 0 at 4 and 8 on the bucket), about 5 per second whatever the number of interviewers (an interview takes 0.8 s at 4 interviewers and 2.9 s at 16). Uploads are acknowledged at 41.5 to 46.1 per second and queue a job (`work: accepted`) that is worked off in 24 to 25 s. No 500 in any row (0095: 55 of 1,141 uploads).
Interview replies are read back as their author only (not as a second person); non-confidential by construction.

## 3. Size: seeding, memory, database, reads

**Seeding** (8 writers by chat saves, 2 to 6 interviewers by interview replies; stub model; load average in the last column; "drain" is the wait for the Postgres job table to be idle):

| stage | path | records at the end | writing s | records per s written | drain s | server RSS MB at the end | database MB | missing | leaks | load |
|---|---|---|---|---|---|---|---|---|---|---|
| S1 | chat, 8 writers | 999 | 185.2 | 5.4 (13.3 over the first 500: 37.7 s; 3.4 over the next 500) | 128.5 | 203 | 34 | 0 | 0 | 5.8 |
| S2 | chat, 8 writers, 3,000 s budget | 6,009 | 3,004.2 | 1.7 (2,500 records at 1,158 s: 2.2 per s) | **4,262.4** | 1,070 | 162 | 0 | 0 | 3.2 |
| iv1 | interview, 2 interviewers | 6,639 | 567.3 | 1.1 | 8.2 | 201 | 175 | 0 | 0 | 1.1 |
| iv2 | interview, 6 interviewers | 7,359 | 794.2 | 0.9 | 9.7 | 1,152 | 193 | 0 | 0 | 1.3 |
| S3 | interview, 4 interviewers | 8,499 | 1,449.0 | 0.8 | 9.4 | 1,232 | 219 | 0 | 0 | 1.5 |

Total seeding wall time including drains: 10,418 s, **2.9 hours of the 3 hour budget**. The interview path leaves no backlog (its ingest runs in the interview's own job), so end to end it is the faster
path past 6,000 records (0.8 to 1.1 per second against 0.7 per second for chat once its drain is counted: 5,012 records in 7,266 s). The chat path's seeding rate falls from 13 per second to
under 2 as the graph grows, while its job queue grows by 2 per save and the worker catches up only after the writers stop. CPU per record: 0.5 to 1.0 s at 6,000 to 8,500 (`cpu_s` in the progress events).

**Database and memory per size** (snapshots, `deep`; row counts, then MB of each relation with its TOAST and indexes):

| records | commit rows | node version rows | edge version rows | database MB | `node_text` MB (props and search words) | `commits` MB | `node_versions` MB | `usage_events` MB | server RSS MB (after the reads) |
|---|---|---|---|---|---|---|---|---|---|
| 999 | 4,957 | 11,450 | 5,125 | 34 | 12.6 | 4.0 | 3.8 | 3.2 | 203 (182 after the mix) |
| 6,009 | 27,979 | 65,491 | 30,224 | 162 | 77.6 | 21.1 | 20.9 | 19.5 | 1,070 |
| 8,499 | 37,937 | 85,114 | 42,677 | 219 | 114.7 | 29.0 | 27.5 | 22.7 | 1,232 (1,360 at the end) |

About **4.5 commits, 10 node versions and 26 KB of database per record**; resident memory 0.14 MB per record from 1,000 to 8,500 records (from 203 to 1,232 MB). After a restart it is 134 to 180 MB again.

**Reads** (closed loop, 20 s per row after 5 s warm-up; ok per second, then p50 / p95 / p99 in seconds; load average at the start in brackets; the server was at 90 to 160 percent of one core):

| op | clients | 999 records | 6,009 records | 8,499 records |
|---|---|---|---|---|
| search | 8 | 262.6 /s; 0.028 / 0.047 / 0.115 (5.8) | 117.5 /s; 0.071 / 0.102 / 0.136 (3.1) | 113.9 /s; 0.071 / 0.109 / 0.145 (1.5) |
| search | 64 | 351.7 /s; 0.175 / 0.285 / 0.353 (7.1) | 147.1 /s; 0.434 / 0.642 / 0.671 (4.7) | 146.5 /s; 0.475 / 0.624 / 0.676 (3.3) |
| search | 256 | 359.9 /s; 0.694 / 1.047 / 1.187 (9.6) | 134.9 /s; 2.036 / 2.757 / 2.859 (5.9) | 156.4 /s; 1.837 / 2.314 / 2.429 (5.7) |
| open | 8 | 271.4 /s; 0.026 / 0.045 / 0.110 (10.1) | 310.6 /s; 0.022 / 0.060 / 0.088 (6.2) | 291.5 /s; 0.022 / 0.075 / 0.110 (5.6) |
| open | 64 | 417.3 /s; 0.147 / 0.227 / 0.279 (10.4) | 444.8 /s; 0.124 / 0.235 / 0.521 (6.8) | 439.6 /s; 0.119 / 0.335 / 0.656 (6.6) |
| open | 256 | 445.0 /s; 0.570 / 0.789 / 0.937 (10.3) | 439.0 /s; 0.495 / 1.420 / 2.079 (7.7) | 425.1 /s; 0.484 / 1.794 / 2.794 (7.8) |
| list files | 8 | 443.7 /s; 0.016 / 0.026 / 0.078 (10.9) | 537.0 /s; 0.014 / 0.019 / 0.048 (7.4) | 477.6 /s; 0.016 / 0.022 / 0.054 (7.3) |
| list files | 64 | 649.9 /s; 0.096 / 0.155 / 0.207 (11.2) | 812.6 /s; 0.076 / 0.110 / 0.147 (7.6) | 788.8 /s; 0.080 / 0.110 / 0.142 (8.0) |
| list files | 256 | 644.7 /s; 0.389 / 0.563 / 0.609 (11.2) | 833.5 /s; 0.311 / 0.404 / 0.452 (7.7) | 756.1 /s; 0.344 / 0.459 / 0.528 (9.1) |
| ask | 8 | 11.5 /s; 0.680 / 1.040 / 1.117 (11.2) | 3.9 /s; 2.04 / 2.59 / 2.77 (9.5) | 3.85 /s; 2.02 / 2.45 / 2.53 (9.5) |
| ask | 64 | 13.0 /s; 5.07 / 7.26 / 7.91 (11.2) | 3.4 /s; 14.8 / 17.0 / 17.6 (8.6) | 3.2 /s; 15.3 / 18.0 / 19.2 (8.3) |
| ask | 256 | 9.0 /s; 18.7 / 23.7 / 24.8 (10.4) | **0 completed** (7.9) | **0 completed** (8.8) |

Each cell: ok per second; p50 / p95 / p99 s (load at the start). `open` rows carry 110 to 536 `404` per level (2 to 6 percent; the harness opens ids it collected earlier; not investigated, as in 0112; no 500). **list files lists the
tenant's few `FileItem` nodes, so it is not a whole-type listing of the big types**. Against the target (p95 under 300 ms): search is inside it at 8 clients at every size and at 64 clients only at 999 records (285 ms);
open inside at 8 clients and at 64 clients up to 6,009 records (235 ms), outside at 8,499 (335 ms). **The reads' throughput falls with size** (search 351 to 147 per second at 64 clients) while the server's
CPU rises from 84 to 150 percent: per-request SQL transactions (`pg_xacts` ÷ requests): search **34 at 999 records, 111 at 6,009**, open 31 to 33, ask 390 (999) to 1,565 (6,009).

**Mixed 90/10 at 256 clients, 60 s** (`mix`: search 40, open 20, list files 10, ask 20, chat save 6, feedback 2, upload 1, interview 1 by weight):

| records | operations per second (all) | search ok/s, p50 / p95 s | open | list files | thread create p50 s | ask | errors | server CPU % | RSS MB after | load |
|---|---|---|---|---|---|---|---|---|---|---|
| 999 | 10.2 | 5.42, 5.8 / 8.8 | 2.37, 5.5 / 6.9 | 1.27, 3.7 / 5.0 | 22 | 0.42, 53 s | 3 x 404 | 106 | 183 | 9.9 |
| 6,009 | 6.1 | 2.98, 26.3 / 47.8 | 1.93, 7.8 / 10.7 | 0.73, 6.8 / 7.4 | 23 | none completed | 3 x 404 | 200 | 1,071 | 9.1 |
| 8,499 | 3.6 | 1.15, 33.8 / 42.6 | 1.42, 9.8 / 16.4 | 0.75, 8.0 / 11.7 | 25 | none completed | 3 x 404 | 163 | 1,171 | 9.2 |

0112 (bucket, 997 records): 0.4 to 0.5 operations per second and 3.4 to 3.8 GB resident after 60 s. Here: **the memory does not grow in the mixed run** (183, 1,071 and 1,171 MB after it, the same as before it) and the stop that followed at 8,499 records was 0.7 s.
256 people in flight wait 5 to 34 s (p50) for a search. No save or upload was acknowledged in the 6,009 and 8,499 mixed rows (only thread creations), so they have no read-back of their own (see "What went wrong in the run").

## 4. Restart at the largest size (8,499 records)

| restart | stop s (graceful) | RSS before MB | healthz s | first search s | first ask s | start to first answer s | RSS after MB | load |
|---|---|---|---|---|---|---|---|---|
| after the mixed run, idle | 0.7 | 1,171 | 3.36 | 0.03 | 0.90 | **4.31** | 134 | 7.7 |
| under load (4 writers for 12 s, no wait, 31 saves acknowledged) | **25.1** | 236 | 3.50 | 0.03 | 1.42 | **4.99** | 180 | 4.3 |

After the second restart the harness waited for the queue (201 s: 65 jobs queued at the stop ran after the start; the server log of the stop says "shutdown: jobs were still running when the grace period ended; a durable queue ..."),
then read back every acknowledged save of the segment: 34 chat saves, 0 missing, 0 leaks, ledger 200 with 500 distinct commits. Time to the first answer on the bucket (0112): 4.4 to 7.7 s at 997 records. Not measured: the restart at an
empty tenant (an unkept 20-record smoke run answered in 0.36 s), so the growth of start-up time with size has only these 8,499-record points and the 0.4 s one.

## 5. Two server processes on the one database (64 writers)

Same rows as section 1; the second process (port 39612, same database, same vault key file, its own `KO_PUBLIC_URL`) takes every second person; cookie sessions are in Postgres, so both accept every person.
`cpu_s_delta` is the CPU each process used during the level.

| row | run (load) | acked | per s | one server, same run set (per s) | save p50 / p95 s | errors | idle s | ack to readable p50 / p95 / max s (n; over 60 s) | lost | dead | CPU s server 1 / 2 |
|---|---|---|---|---|---|---|---|---|---|---|---|
| PT64, 20 s | A (6.4) | 146 | 7.3 | 6.1 to 7.2 (load 4 to 6) | 5.8 / 10.7 | 19 `head_moved` | 11.7 | 16.7 / 21.4 / 21.7 (35; 0) | 0 | 0 | 14.7 / 14.8 |
| PT64, 20 s | B (6.7) | 213 | **10.6** | 7.75 (load 1.9) | 3.5 / 6.6 | 48 `head_moved` | 9.4 | 15.8 / 20.8 / 22.0 (51; 0) | 0 | 0 | 22.1 / 20.5 |
| PT64L, 120 s | A (9.9) | 543 | 4.52 | 3.5 to 3.6 (load 6 to 7) | 6.9 / 16.4 | 167 `head_moved`, 1 timeout | 46.3 | 115.3 / 120.6 / 122.0 (60; 60) | 0 | 0 | 96.1 / 96.6 |
| PT64L, 120 s | B (6.6) | 666 | **5.55** | 4.52 (load 4.1) | 4.9 / 13.8 | 245 `head_moved`, 1 timeout | 50.1 | 123.2 / 126.3 / 126.7 (62; 61) | 0 | 0 | 125.0 / 126.1 |

A second process raises the rate by 0 to 40 percent at 64 writers (the two sets ran at different loads; in B the machine was busier for the two-server rows, `runnable_waiting_s` 68 s and 344 s), does not remove
`head_moved`, and does not change the stored lag (60 of 60 sampled over 60 s at 120 s). Each process used about one core. No acknowledged write was lost with two processes and one tenant (the branch lock holds). Two processes at 256 writers were not run.

## 6. The first three limits now

The order is by distance to the target. The model limiter is only a limit with a model that has latency (section 1, `PL`); with latency 0 it never binds. The store is not on the list: its own cost
(a commit 3 to 5 ms in 0116; `WALSync` and `WALWrite` are 6 of the 19 samples' waits at 8 writers) is a small part of a save.

### Limit 1. The engines above the store: the cost of a save is O(records in the tenant) and has hundreds of SQL round trips (engines: graph, chat, ingest; not the store)

- Evidence: one save is 0.22 to 0.31 s on an empty graph, **9 s at 8,617 records** (1 writer, `work: stored`, 2 runs, 3 saves each). Seeding by chat falls from 13 records per second (first 500) to 5.4, to 2.2 at
  2,500, to 1.7 over 6,000 with CPU per record rising to 0.5 to 1.0 s. A save and an ask are 490 to 610 SQL transactions on an empty graph (`pg_xacts`), an ask at 6,009 records 1,565, a search 111 (34 at 999).
  Stack samples, 8 writers at 6,000 records (36 busy-thread samples of the whole run, `prof.py`): `node_from_row_as` 8, `Vec<Node>` drop and `try_fold` 3 + 3, `driftsort` of `(SourceId, ..)` 3, `BTreeMap<SourceId,..>` insert 2 + 1,
  `PackBuilder` under `run_ingest` 3; chains end in `ko_graph::tx::Tx`, `ChatEngine::ask_thread`, `ChatEngine::save_capture`. At 8,499 records with 8 writers: 28 samples, 14 of them in `node_from_row_as` and the `Vec<Node>` drop, chains `Tx` ← `ChatEngine::{ask_thread,save_capture,create_thread}`.
- SQL cost of the same listing, from the store's own query (`BY_TYPE`) run through `psql` on the live database: all Sources with their text: **6,014 rows, 2.26 MB, 0.104 s** at 6,009 records and **8,504 rows, 3.21 MB, 0.138 s** at 8,499. The query is fast; what is slow is that
  every transaction runs it and decodes it (376 bytes of text per record).
- Code: `Tx::start_at` (`crates/graph/src/tx.rs` 69 to 90) calls `store.nodes_by_type(.., Source)` and builds `sources: BTreeMap<SourceId, (LabelSet, BTreeSet<ScopeId>)>` for **every write transaction**; `scopes_at` (`crates/graph/src/graph.rs` 129) is cached per
  commit, so it is not the cost; `PgStore::nodes_by_type` (`crates/store-pg/src/store_impl.rs`, query `BY_TYPE` in `sql.rs`) returns the whole type; `View::nodes_of_type` (`crates/graph/src/view.rs` 108) does the same for reads (`ask` through `AnswerEngine::ask_as`, `PackBuilder`).
  ADR 0016 named the same scan (`load_scopes`) for the in-memory server; the Postgres store did not remove it, it moved it into SQL and decoding.
- Needed: a write transaction that reads only the sources it touches, by id or page (`nodes_by_type_page` exists in `ko-store-pg`), and reads that fetch a hit's neighbours in one query instead of one `get_node` per hit (search at 8,499 records: `get_node` 6, `Authorizer::decide_inner` 5,
  `resolve` 4, `search_text` 3 of 26 samples). **Extrapolation, not measured**: at 100,000 records the Source listing is about 38 MB and about 1.6 s of SQL per write transaction, at 500,000 about 190 MB and 8 s (linear in the 8,499-record figures).

### Limit 2. One branch head per tenant, won by every interactive write: more writers is slower (the store's branch lock and the routes' retry)

- Evidence: acknowledged per second peaks at 8 writers (12.5 to 15.4), is 6.1 to 7.8 at 64 and **0 at 256 in all four runs** (section 1); at 256 writers 151 to 152 thread creations answer `503 write_busy` in 20 s (200 to 203 in 120 s) and 18 to 63 asks end in `head_moved` (411 to 438 in 120 s). Postgres
  wait events: `Lock/tuple` (a backend waiting for the branch row `FOR UPDATE`) 11 of 19 samples at 64 writers, **88 to 116 of 19 at 256**, and `idle in transaction` 5 to 8 (a backend holding the lock while the server works between its statements). Two processes did not remove it (section 5: 0 to 40 percent).
  At 8,574 records 64 writers acknowledged nothing in 20 s (`Lock/tuple` 12, `idle in transaction` 5 of 19 samples).
- Code: `crates/store-pg/src/store_impl.rs` 39 `lock_branch` (the row lock, SQL in `sql.rs` 157: `... FROM branches WHERE tenant = $1 AND name = $2 FOR UPDATE`; a caller with a stale expected head learns `HeadMoved` before queueing), `crates/store-pg/AGENTS.md` ("commits **with** an expected head are never grouped": group commit, on in `main.rs` 337, only helps writes without one,
  and the interactive writes carry one), `crates/api/src/retry.rs` (`WRITE_TRIES`, `busy()` is the `503`, `retrying`), the chat route in `crates/api/src/chat.rs` (`ask_thread` streams `error` after `ack` when the retries are spent).
- Needed: interactive writes that do not pass an expected head when nothing depends on it (so group commit takes them), or a per-tenant write queue in front of the lock instead of N retrying clients.

### Limit 3. The queue and the worker: "acknowledged" is not "stored" for as long as the writers write, and the drain is as slow as Limit 1 (the queue, bounded by the engines; the model limiter with a real model)

- Evidence: every save queues about 2 jobs (`work: accepted` above 1 writer). At 64 writers for 120 s, **nothing is readable until the load ends** (ack to readable p50 106 to 125 s, all 60 sampled over 60 s, runs A, B, D; two-server run 115 to 126 s). The drain after the load: 733 jobs in 24.8 s on an empty graph (30 per second);
  **9,775 jobs in 4,262 s at 6,009 records (2.3 per second)**; at 8,574 records 8 writers' 79 jobs took 63 s. Model limiter: with a 1 s model the drain is 1.0 to 1.2 jobs per second (452 jobs in 427 s at 64 writers; 182 in 158 s at 8), the stub's peak in flight was 8, and the saves wait 8.9 s for the asks' router call (`PL64`).
  With 11.2 model calls per save (above) and 8 calls in flight: at 1 s per call about 0.7 saves per second, at 0.2 s about 3.6 (arithmetic, not measured).
- Code: `crates/api/src/routes.rs` `settle` (the detached drain after a save) and `work_state` (`JobQueue::unfinished` of `crates/control-pg/src/queue.rs`, one call per save response; its cost with a queue of 10,000 was not isolated),
  `crates/worker/src/worker.rs` `run_ingest` (704; builds the pack and claims through `Tx`, so Limit 1's cost per job), `crates/models/src/resilient.rs` (`Lane`, interactive and background lanes; `KO_MODEL_MAX_CONCURRENCY`).
- Needed: 50 saves per second is about 100 jobs per second; the worker does 2.3 per second at 6,000 records. The jobs must stop paying Limit 1's cost, and the model limiter's capacity must be set from the model's latency (about 560 calls per second at 50 saves per second).

### Where it goes next (not in the three, measured)

- **Reads**: search 135 to 156 per second at 256 clients on 6,000 to 8,500 records (was 360 at 999); `search_text` itself is cheap at these sizes (`EXPLAIN ANALYZE` of the store's `SEARCH` query: one item word 0.14 ms at 999, 1.1 ms at 6,009, 5.0 ms at 8,499; three common words
  48.6 ms, 241 to 352 ms, 324 ms); the cost is in the per-hit `get_node` and policy calls (34 to 111 transactions per search). 0116 measured 1.7 s p50 for `search_text` at 500,000 nodes (`docs/spikes/0116-postgres-graph-store.md`); here the broad term costs 324 ms at 85,114 node versions (not measured above that).
- **Whole-type listing**: `Claim` (8,499 live): 0.10 to 0.17 s of SQL; `Source` with text: 0.10 to 0.14 s (above). Both are what Limit 1 runs per write.
- **Diff and merge** (ontology proposal branch, HTTP, as admin): diff 0.27 s at 999 records, 1.4 to 1.6 s at 6,009, **1.9 to 2.0 s at 8,499**; merge 0.02 to 0.04 s, 0.10 to 0.14 s, 0.15 s. The diff loads two whole snapshots (`ALL_NODES`: 6,338, 32,220, 39,773 live nodes counted by SQL in 0.11, 0.35, 0.42 s; one `slow statement` warning in the server log at 999 records).
  Extrapolation, not measured (linear in the 8,499 figures): about 23 s at 100,000 records, about 110 s at 500,000; 0116 measured 10 to 16 s at 100,000 nodes on the prototype.
- **Memory** grows 0.14 MB per record (203 to 1,232 MB over 7,500 records): extrapolated to 500,000 records about 70 GB (not measured; the cause was not isolated).
- **Database size**: 26 KB per record; about 13 GB at 500,000 records (extrapolation); erasure, the scrub (`VACUUM FULL` of the tenant partition) and its time at size were not run.

## Comparison: 0095 (in memory), 0112 (bucket), this run, against the target

| | target | 0095: in-memory server (Postgres control plane) | 0112: persistent server on a bucket | this run: Postgres store |
|---|---|---|---|---|
| saves acknowledged per second (1 / 8 / 64 / 256 writers) | 50 peak | 10.8 / 49.3 / 24.3 / 23.3 | 0.25 / 1.2 / 0 completed / 0 | **3.1 to 4.5 / 12.5 to 15.4 / 6.1 to 7.8 / 0** |
| stored (readable) within 60 s | every save | worker stores 2 to 6 per second; backlog of 1,000 to 2,200 jobs, 1 to 4 minutes | 1,000 saves written in 20 minutes stored 26 to 28 minutes after the last; 68 s p50 at 64 writers (120 s) | 25 to 27 s at 8 writers (20 s); **106 to 125 s at 64 writers over 120 s**; seed drain 4,262 s for 5,012 saves |
| largest size reached | 500,000 | about 7,800 (6 GB guard); reads at 5,020 | 997 | **8,499** (8,617 at the end) |
| seeding rate (records per second written) | - | 5 to 4 per second to 1,000; 2.1 at 7,600 (interviews) | 0.8 at 1,000 | 5.4 at 1,000; 1.7 over 1,000 to 6,000 (drain 4,262 s); 0.8 to 1.1 by interviews at 6,000 to 8,500 |
| search p95 at 8 / 64 clients | under 300 ms | p50 8 to 16 ms at 8 clients, 457 to 955 per second (1,000 to 5,020 records) | 52 ms / 418 ms (997 records, 231 per second) | **47 ms / 285 ms at 999; 109 ms / 624 ms at 8,499 (114 / 147 per second)** |
| open p95 at 8 / 64 / 256 clients | under 300 ms | not tabulated here | 38 ms / 278 ms / 1.24 s (997) | 45 ms / 227 ms / 0.79 s (999); 75 / 335 ms / 1.79 s (8,499) |
| ask at 8 / 64 / 256 clients (per second, p50 s) | - | 29 to 49 per second | 12.1, 0.66 s / 12.5, 5.4 s / 5.3, 21.6 s (997) | 11.5, 0.68 s / 13.0, 5.1 s / 9.0, 18.7 s (999); 3.85, 2.0 s / 3.2, 15.3 s / **0** (8,499) |
| mixed 90/10, 256 clients, operations per second | - | 64 clients: asks 17 per second, search 18 per second | 0.4 to 0.5 (997); 3.4 to 3.8 GB resident, 28 s stop | 10.2 (999), 6.1 (6,009), 3.6 (8,499); 183 to 1,171 MB, 0.7 s stop |
| memory at the largest size | - | 1.15 to 1.19 GB per 1,000 facts | 925 to 962 MB (997) | 1,232 MB (8,499) |
| interviews at 4 / 8 concurrently | all completed | 87 percent of replies lost at 4 | 0 completed | **95 to 100 and 93 to 101 completed in 20 s, 0 lost** |
| restart to first answer | - | - | 4.4 to 7.7 s (997) | 4.3 to 5.0 s (8,499) |
| two processes, one tenant | - | - | one server per bucket only | 64 writers: 0 to 40 percent more, 0 lost |
| privacy read-back | 0 leaks | 0 in about 17,000 | 0 | **0 in 17,167 (44 read-backs)** |

## Faults found, not fixed

1. **`head_moved` reaches the client inside a 200 ask.** At 64 and 256 writers the thread-ask answers 200, streams `ack` and `noted`, then `event: error` with code `head_moved` (18 to 63 per 20 s at 64 to 256 writers; 207 to 438 per 120 s). The HTTP status is a success and the failure is only in the stream; the harness counts it as a failed write and does not save. Bodies: `bad_body_samples.chat_ask` in `results/0122-results-w4.jsonl`. Code: spec 0114's retry (`crates/api/src/retry.rs`) is not applied on this stream, or its tries are spent (not isolated).
2. **`503 write_busy`** on thread creation at 256 writers (152 to 203 per level) is the designed answer after the retries (`retry.rs` `busy()`); it is the visible form of Limit 2.
3. **Summaries dropped silently**: `ko_chat::ask: summary failed; the turn is kept without one ... error_kind=store` 23 times in the size session's log (`results/0122-logs/S1.server.log.gz`), 1 to 2 in write rows. The turn is stored without a summary; nothing reaches the client.
4. **Connection pool and Postgres limits**: `sqlx::pool::acquire` warned twice (2.0 s to get a connection, 64 writers at 8,574 records) and up to 26 client backends were seen against `max_connections` 100; two server processes would take twice that. The pool size is not set by an environment variable that I found; not isolated.
5. **Graceful stop under load takes 25.1 s** (4 writers for 12 s, then SIGTERM; the logged reason is jobs still running at the end of the grace period); no data lost, the jobs ran after the restart.
6. **`open` returns 404 for 2 to 6 percent of ids the harness collected** (110 to 536 per level at 999 to 8,499 records). Same as 0112; not investigated.
7. Not a fault of the server: 850 `extraction item skipped ... already recorded` warnings in the size session come from the stub model returning the same claim for different messages.

No wedge, no `commit not found`, no 500, no dead-lettered job, no lost acknowledged write in any row (0112's wedge did not occur: no row of this run is on the bucket).

## What was not measured, and why

- **10,000 and 100,000 records.** Seeding cost per record rises with the graph (Limit 1); the 3 hour budget ended at 8,499. **Extrapolation, not measurement**: at about 1 record per second (the rate at 6,000 to 8,500 by interviews, which itself falls with size) 100,000 records is at least 28 hours of writing.
- **5,000 people**: at most 128 people were signed in; one tenant. **Several tenants**, replicas, Postgres on another machine, a tuned Postgres (`shared_buffers`, connection pool, `max_connections`), the second server at 256 writers.
- **A real model's latency** beyond the stub's 1 s rows (`PL8`, `PL64`) and none of them at size.
- **Postgres CPU.** The harness' sampler of Postgres process CPU gave negative values on read rows (backends opened and closed between its two reads); I do not use `pg_cpu_pct` anywhere. The server's CPU, the kernel's own scheduling counters (`server_sched`) and the database's transaction counter are what the tables use.
- **Erasure and the scrub at size** (`VACUUM FULL` of the tenant partition), backup, WAL growth, autovacuum behaviour; **diff and merge of a branch that changes many nodes** (the ontology proposal changes one type; the cost measured is the snapshot load).
- **Reads of search at sizes between 999 and 6,009**, ask at 256 clients below 999 records, and the effect of `KO_INGEST_COALESCE=1` (not run).
- **Cause of the memory growth** (0.14 MB per record) and of the steep rise in `ask` cost: stack samples point at the engine's per-request loads; no instrumented build was allowed.

## What went wrong in the run

- **Harness bugs, mine, caught before use**: the first `pg_activity` query was invalid SQL (`group by 1` over an expression with `count(*)`), so runs A and B have no wait-event data (C and D have); the first `sql` level put `EXPLAIN` after `WITH`
  (`syntax error` for the two search statements in `results/0122-results-size-s1.jsonl`: that event is not used; I repeated the level on the same database at 999 records: `results/0122-results-size-s1-sql.jsonl`). The `Source` and `Scope` whole-type statements
  were added later, so they exist at 6,009 and 8,499 records only. `pg_cpu_pct` is unreliable (above). My waits for the seeding on `pgrep -f` matched my own wait command, which cost about 10 minutes of idle waiting, not data.
- **Machine load** from other agents was 5 to 11 during the first runs, the first size segments and the reads at every size, and 0.1 to 2 during the interview seeding and the quiet run D. The reads at 999 records ran at 5.8 to 11.2, at 6,009 at 3.1 to 9.5, at 8,499 at 1.5 to 9.1: the
  size comparison of read throughput (351 to 147 per second) is confounded by load in part (the server waited as long as it ran in the 8,499 rows: `server_sched`), though the per-request SQL transactions (34 to 111 per search) do not depend on load.
- **Disk**: free disk fell from 21.1 to 13.9 GB during the first size segment because another agent's build grew `backends/omnigraph/target`; my own files were 114 MB. The harness stopped seeding at 11.5 GB free (the 0112 rule) and I lowered that to 8.5 GB (the spec's 8 GB) for the next segments; it never fired.
- **Profiled rows are perturbed**: the rows with `profile` (`PX8p`, and the four in `results/0122-results-size-diag.jsonl`) were taken with `gdb` stopping the server for each sample (8 writers at 8,574 records: 1.63 per second under profile; the same plan unprofiled: 1.95); use them for the stack samples, not for rates. The stack samples during the S2 seeding were taken by running `prof.py` by hand against my server's pid.
- **Segmented size session**: each segment starts a new server on the kept database (a restart before each segment's reads). The data directory name is the session label, so every segment is labelled `S1`; segments are told apart by `records` and file name.
  The interview-seed rows (`results/0122-results-size-s2-ivseed.jsonl`) were not planned: after the chat path's 4,262 s drain I tried the interview path, found it had no backlog, and used it to finish the size.
- **Rows without a read-back**: the rows in which no write was acknowledged have nothing to read back and no privacy check in the harness (the check is inside the read-back): PW256 in runs A to D and PX256 (nothing acknowledged), the 64-writer row at 8,574 records, and the read and mixed rows of segments S2 and S3 (their writes, if any, were thread creations or uploads
  that the read-back does not cover; the next write read-back of the same session, `seed` of S2 and S3 and the final `verify`, covered the session's data: 5,010 chat saves, 630, 720 and 1,140 interview replies, 34 saves after the restart, all 0 leaks).
- Postgres was up the whole time; no machine restart happened; none of my rows is invalidated by one.

## Files and cleanup

Changed: `scripts/load/run_matrix.py` (kind `pgstore`, ports and database defaults for 0122, `second_server`, `branch_ops`, `sql` levels, database size in snapshots and seed events, seeding guards), `scripts/load/loadgen.py` (wait events, transactions, scheduler counters in the sampler; second server in `World`),
`scripts/load/plans122.py` and `scripts/load/tables122.py` (new), `scripts/load/plan_*122*.json` (the plans run), `scripts/load/README.md` ("Spec 0122 additions"), `scripts/load/results/0122-*` (results, `tables-0122.md`, gzipped logs in `0122-logs/`), this file. Product code: none.
The plans for the size session were written by `plans122.py size ...` (segments), `sql`, `sizediag`, `sizewrites` and the inline plans of the interview seeds (`plan_ivseed122.json`, `plan_ivseed122b.json`, `plan_sizewrites1_122.json`; `plan_size122_S1.json` is the plan as regenerated after the fix of the `EXPLAIN` statements, not the file that ran first).
The old 0095 and 0112 plans need the `KO_LOAD_*` variables set to their old values (README).

Cleanup, checked at 2026-12-07 05:13 after the last run: no `ko-server`, stub, harness, `prof.py` or `gdb` process of mine is running (`ps`), nothing listens on ports 39600 to 39699 (`/proc/net/tcp`); the database `ko_w122` is dropped (`pg_database` lists `ko_e2e ko_test ko_v72 ko_v78 ko_w83 postgres` and the two templates, none mine);
`/var/tmp/ko-load122` (binary, data, vault, logs) is removed; free disk 20 GB. Postgres was not stopped, restarted or reconfigured; `target/release/ko-server` of the root workspace was built, nothing under any `target/` was deleted.
