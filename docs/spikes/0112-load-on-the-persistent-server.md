# Spike 0112: load on the persistent server, after the single-process fixes

Measured 2026-12-06 by worker0112, through HTTP, with the stub model (`scripts/load/stub.py`, latency 0). No product
code changed. Harness, plans and raw results: `scripts/load/` (`README.md`, section "Spec 0112 additions";
`results/0112-*.jsonl`). Every table below comes from `python3 -I tables112.py results/0112-*.jsonl`; the full
output is `results/tables-0112.md` (the seed rows of `0112-results-s1-seed-valid-reads-invalid.jsonl` up to its first
`seed` event only; see the last section). Server logs of the sessions quoted below are gzipped in `results/0112-logs/`.
Before column: 0095 (`docs/spikes/0095-large-tenant-load-rerun.md`, in-memory server).

## Summary (the gap to the target, in plain words)

Target (ADR 0016): 5,000 people, 500,000 records, a peak of 50 saves per second, each stored within 60 s of its
acknowledgement, search and open under 300 ms at the 95th percentile.

**One `ko-server-omnigraph` process on this machine, on a local Garage bucket with Postgres, is about 40 to 65 times
short on writes. It was only run up to 997 records, which is 0.2 percent of the target size, and nothing was measured
above that.**

| | target | measured here (persistent server) | gap |
|---|---|---|---|
| saves acknowledged per second | 50 peak | 0.25 to 1.3 (1 to 8 writers), 0.75 at 16, 0 completed in 20 s at 32, 64, 256; 0.3 to 0.6 in a 120 s window at 64 and 256 | 40 to 65 times short |
| stored within 60 s of the acknowledgement | every save | 1,000 saves written in 20 minutes were stored 26 to 28 minutes after the last one; at 64 writers for 120 s the first-readable time was 68 s at the median | not met at any load above about 8 writers |
| records | 500,000 | 997 (seeded three times) | 500 times larger than anything run |
| search, open p95 | under 300 ms | search 52 ms at 8 clients, 418 ms at 64; open 38 ms at 8, 278 ms at 64, 1.2 s at 256; ceiling 230 searches or 320 opens per second | met only at low concurrency, at 997 records |

1. **Writes.** In-memory server on the same machine and harness: 14 to 65 acknowledged per second (`MW` rows), so the
   0105 to 0111 fixes do their job there. The persistent server's cost per saved fact is about **5 engine commits
   (5,018 manifest versions for 997 saves), 80 objects and 1.8 MB** in the bucket, and **about 1,235 S3 requests**
   (8,647 for 7 saves at 1 writer). 997 saves are 79,928 objects and 1.79 GB.
2. **Stored lag.** An acknowledged save is not stored for a long time. With 4 writers seeding 1,000 saves (about 20
   minutes) the queue held **1,954 to 1,960 jobs when the writers stopped, and 475 had been waiting at 250
   saves: almost nothing was worked off while the writers wrote.** Draining took **1,592 to 1,680 s** (three runs).
   The drain rate is 1.2 to 1.8 jobs per second; the target needs about 100 (two jobs per save). At 4 and 8 writers
   for 20 s the first-readable time of sampled saves was 17 to 19 s at the median and 22 to 24 s at the 95th
   percentile after 20 s of load; at 64 writers for 120 s it was **68 s median, 86 s 95th percentile**, 13 of 17
   sampled saves over 60 s. The in-memory server holds 60 s at 20 s of peak load only with coalescing on (at most 44.6,
   37.4 and 33.0 s at 8, 64 and 256 writers); with it off the in-memory server missed 60 s at 8 and 64 writers (207
   and 86 s maximum).
3. **Reads.** At 997 records: search 231 per second, p95 52 ms at 8 clients and 418 ms at 64; open 322 per second,
   p95 37 ms at 8, 278 ms at 64; list-files 570 to 590 per second; ask 12 to 16 per second, p50 0.66 s at 8 clients
   and 21.6 s at 256. The server is at 90 to 110 percent of one core while Garage, on the same machine, takes
   160 to 200 percent (S3 request volume per read). Reads are the fourth limit, not the first.
4. **Faults found, not fixed** (evidence and code below):
   - **A persistent tenant can wedge: `commit not found`, every read and write 404, acknowledged saves unreadable and
     their jobs dead-lettered** in **4 of the 21 persistent sessions that acknowledged at least one chat save** (2 of
     8 at 16 writers, 2 of 3 at 8 writers with coalescing off, 0 of 2 at 8 with it on, none at 1 or 4). Restarting the
     server cleared it (WR1: 14 of 14 saves unreadable, then readable after a restart), but the dead-lettered jobs
     stayed dead.
   - **`head_moved` 409 reaches the client on thread creation, interviews and uploads.** **0 interviews completed in
     20 s at 4 and 8 interviewers**: 73 and 69 `start` calls, every one answered 409; the in-memory server completed 297
     and 312 in the same time.
   - **Mixed 90/10 at 256 clients on 997 records: about 0.4 to 0.5 operations per second in total** (two runs, 60 s
     each), thread creation p50 35 and 44 s, resident memory 3.4 and 3.8 GB (950 MB before), a graceful stop that took
     28 s.
5. **0105 to 0111 did what they were meant to for the in-memory server** (section 1: 0 lost, 0 dead-lettered, 0
   500, queue drain 5.6 times faster than 0095 at 8 writers (257 s to 45.9 s), 8.4 times at 64 (228 s to 27.1 s); at 256
   writers 63 s to 89.6 s but with 2.8 times as many saves acknowledged (465 to 1,307); coalescing cuts the drain 3 to
   5 times). **They do not help the persistent server**: coalescing on or off makes no measurable difference to its
   drain (26.0 s against 28.1, 70.6 and 21.9 s at 8 writers, three runs of different load), because the limit is the
   store (section 1).
6. **Size reached: 997 records** (three seeds, 1,000 saves each, 1,179 to 1,207 s of writing plus 1,592 to 1,680 s of drain).
   10,000 and 100,000 were not reached: 1,000 records took about 47 minutes including the drain (0.8 saves per second written, 0.6 worked off during
   the drain), so three hours of seeding is about 2,500 to 3,000 records at a rate that falls with size. 100,000 would be at
   least 1.5 days of writing and 3 days with the queue even if the rate did not fall, 8 million objects and 180 GB (extrapolations
   from linear per-record costs measured at 997 records, not measurements).
7. **Privacy held**: 0 leaks in every read-back of every row (broad searches by five people, second-person reads).

## Machine and method

- 4 vCPU, 16 GB, no other agent running (confirmed with `ps` at the start and between sessions), **but my own processes
  share the machine**: Garage (Docker, `--network host`) took 80 to 200 percent of a core during reads and writes,
  Postgres about 10 percent, the stub and the generator 1 to 7 percent. **Load average at the start of every level is
  in its row** ("load"); it ranged from 0.4 to 7. These are throughputs of one shared machine, not capacity.
- Source: HEAD `6c628c7` at start (the "Spec 0112" commit). Release builds: `cd backends/omnigraph &&
  CARGO_INCREMENTAL=0 cargo build --release --bin ko-server-omnigraph` (31 min 20 s) and `CARGO_INCREMENTAL=0 cargo build
  --release -p ko-api --bin ko-server` (8 min 46 s), copied to `/var/tmp/ko-load112`, sha256 `2f38cd2b7805bbde...`
  (omnigraph, engine rev `c87de9c`) and `20d517963e04fa52...` (in memory).
- **Persistent server** (rows `O...`): `ko-server-omnigraph` with `KO_GRAPH_ROOT=s3://ko-graphs/graphs` on a fresh
  Garage v1.0.1 (single node, sqlite metadata, replication factor 1, one container per session), Postgres 16 on 55432
  (database `ko_w112`, control plane and job queue), stub model on loopback. **Garage ignores conditional writes** (the
  harness probes it every session: `If-None-Match:*` on an existing key and `If-Match` with a stale ETag both answer 200,
  want 412; probe text in the `garage` event of every result file), so the server runs with
  **`KO_S3_ALLOW_UNCONDITIONAL_POINTER=1`**, one server process per bucket. The pointer's compare-and-swap is therefore
  not protected here; with one process that is acceptable, and it is the only reason that variable is set. No other
  server variable was changed: `KO_INGEST_COALESCE` 20 (on) or 1 (off), `KO_JOB_LEASE_SECS` 30,
  `KO_MODEL_MAX_CONCURRENCY` 8, compaction every 100 commits (`compact_every_commits`, no environment variable).
  Some rows add `RUST_LOG=info` (marked in the row names `r2`, `r3`, `x1` to `x3`, and in the tables' env column);
  that only adds log lines.
- **In-memory server** (rows `M...`): the same harness and Postgres, for the write rows only (sections 1 and 2).
- **Harness** (`scripts/load/README.md`): closed loop, N clients = N requests in flight, 16 to 128 people signed in
  through the stub OIDC provider; fresh empty server and bucket per row; after every write level the harness waits for
  the Postgres job table (nothing queued, nothing leased), reads back every acknowledged write as its author
  (confidential ones as admin), as a second person (non-confidential must be visible, confidential must not), and by
  five people's broad searches (privacy). New: `ack_to_readable` (every 4th acknowledged non-confidential save is
  searched for by its author once a second from its acknowledgement), the `work` field of every save response, errors
  by SSE code, the first body of every failing kind.
- **Guards**: server over 8,192 MB resident, or free disk under 8 GB, stops the session (neither fired; the lowest free
  disk was 26.8 GB; the highest resident size was 3.8 GB).
- Words: "acked" is the 2xx answer to the save. "idle s" is the time from the end of the load until the Postgres job
  table had nothing queued and nothing leased. "lost" is acknowledged and not readable after idle ("missing").

## 1. Writes and backlog (20 s levels, `write_chat`: ask, then save)

Persistent server (`O` rows), coalescing on (default). Errors: none unless stated. Dead = dead-lettered jobs.

| row | writers | acked | per s | save p50 / p95 s | `work` | queued when load stopped | idle s | ack to readable p50 / p95 / max s (sampled, over 60 s) | lost | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|
| OW1 | 1 | 5 | 0.25 | 3.6 / 4.3 | stored | 0 | 0 | 0.1 (1, 0) | 0 | 0 | 1.7 |
| OW4 | 4 | 26 | 1.3 | 2.2 / 3.0 | accepted | 52 + 1 leased | 27.1 | 18.7 / 23.8 / 23.8 (5, 0) | 0 | 0 | 1.0 |
| OW8 | 8 | 24 | 1.2 | 5.2 / 7.3 | accepted | 46 + 1 | 26.0 | 16.7 / 22.3 / 22.3 (5, 0) | 0 | 0 | 1.5 |
| OW16 | 16 | 15 | 0.75 | 11.8 / 16.1 | accepted | 26 + 1 | 17.7 | none readable; 87.6 s max | **15 of 15** | **54** | 1.3 |
| OW16x1 to x3 (3 repeats) | 16 | 13, 15, 15 | 0.65 to 0.75 | 11.9 to 12.6 / 17.4 to 21.6 | accepted | 24 to 27 + 1 | 17.7 to 17.8 | 9.9 to 11.6 / 12.4 to 13.5 (3, 0) | 0 | 0 | 1.2, 1.3, 0.8 |
| OW32 | 32 | 0 | 0 | none finished in 20 s | - | - | - | - | - | 0 | 0.9 |
| OW64 | 64 | 0 | 0 | none finished in 20 s | - | - | - | - | - | 0 | 1.2 |
| OW256 | 256 | 0 | 0 | none finished in 20 s | - | - | - | - | - | 0 | 1.6 |
| OW64L (120 s) | 64 | 73 | 0.61 | 15.4 / 29.8 | accepted | 139 + 20 | 63.5 | **68.3 / 86.5 / 86.5 (17, 13)** | 0 | 0 | 1.4 |
| OW256L (120 s) | 256 | 37 | 0.31 | 20.9 / 49.6 | accepted | 82 + 1 | 33.3 | 43.9 / 60.8 / 60.8 (9, 1) | 0 | 0 | 2.0 |

OW64L and OW256L also returned 25 and 207 `thread_create` 409 (`head_moved`) errors. Their windows are 120 s because
nothing finishes in 20 s at those writer counts; they are the only rows that ran longer than 20 s here.

Persistent server, coalescing off (`KO_INGEST_COALESCE=1`):

| row | writers | acked | per s | `work` | queued when load stopped | idle s | ack to readable p50 / p95 / max s | lost | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|
| OW1c1 | 1 | 5 | 0.25 | stored | 0 | 0 | 3.5 | 0 | 0 | 1.8 |
| OW8c1 | 8 | 23 | 1.15 | accepted | 44 + 2 | 28.1 | none readable; 105.6 max | **23 of 23** | **92** | 1.6 |
| OW8c1r2 | 8 | 24 | 1.2 | accepted | 47 + 1 | 70.6 | 45.8 / 64.4 / 64.4 | 0 | 0 | 2.0 |
| OW8c1r3 | 8 | 24 | 1.2 | accepted | 44 + 2 | 21.9 | none readable; 98.4 max | **24 of 24** | **92** | 1.5 |
| OW64c1, OW256c1 | 64, 256 | 0 | 0 | - | - | - | - | - | 0 | 0.9, 1.0 |

Coalescing on, one repeat at 8 writers (OW8r2): 25 acked, idle 23.9 s, 0 lost, load 1.9. **At 8 writers the drain was
26.0, 23.9 s (on) and 28.1, 70.6, 21.9 s (off): no effect of coalescing is visible; the spread between repeats is as
large as any difference.**

In-memory server (`M` rows; same harness, same Postgres):

| row | writers | coalesce | acked | per s | save p50 / p95 s | `work` | queued when load stopped | idle s | ack to readable p50 / p95 / max s (sampled, over 60 s) | lost | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| MW1 | 1 | on | 280 | 14.0 | 0.07 / 0.11 | stored | 0 | 0 | 0.5 / 1.0 / 1.0 (76, 0) | 0 | 0 | 1.4 |
| MW8 | 8 | on | 970 | 48.5 | 0.09 / 0.47 | accepted | 2,032 + 11 | 45.9 | 23.8 / 40.2 / 44.6 (100, 0) | 0 | 0 | 1.1 |
| MW64 | 64 | on | 500 | 25.0 | 0.56 / 14.3 | accepted | 1,288 + 1 | 27.1 | 20.5 / 34.7 / 37.4 (81, 0) | 0 | 0 | 1.6 |
| MW256 | 256 | on | 1,307 | 65.4 | 3.4 / 5.0 | accepted | 3,091 + 25 | 89.6 | 28.4 / 32.9 / 33.0 (60, 0) | 0 | 0 | 2.2 |
| MW1c1 | 1 | off | 270 | 13.5 | 0.07 / 0.11 | stored | 0 | 0 | 0.5 / 0.9 / 1.0 (76, 0) | 0 | 0 | 1.4 |
| MW8c1 | 8 | off | 1,067 | 53.4 | 0.08 / 0.47 | accepted | 2,397 + 1 | 215.0 | 32.7 / 173.2 / 206.7 (77, 8) | 0 | 0 | 1.1 |
| MW64c1 | 64 | off | 472 | 23.6 | 0.48 / 12.8 | accepted | 1,458 + 1 | 83.0 | 30.9 / 84.7 / 86.4 (75, 15) | 0 | 0 | 1.0 |
| MW256c1 | 256 | off | 1,341 | 67.1 | 3.3 / 4.8 | accepted | 3,217 + 11 | 286.7 | 36.9 / 49.8 / 50.8 (60, 0) | 0 | 0 | 1.4 |

No errors in any `MW` row; no `head_moved`, 404 or 500 in any `OW` or `MW` 20 s row except as noted above (the
`client:exception:RuntimeError` counts of OW64L and OW256L, 25 and 207, equal their 409 counts). The in-memory server
is above 50 acknowledged per second at 8 and 256 writers, at machine load 1 to 2 (0095 ran at load 0.1 to 3.6).

**Model calls by purpose** (stub counts during the level window; full list in `results/tables-0112.md`):

| row | conflict | extraction | memory | router | summary | interview |
|---|---|---|---|---|---|---|
| OW1 (persistent, 1 writer) | 5 | 6 | 6 | 6 | 36 | - |
| OW8 | 0 | 47 | 8 | 32 | 0 | - |
| OW64L | 0 | 173 | 39 | 131 | 0 | - |
| MW8 (in memory) | 314 | 780 | 173 | 1,201 | 4,913 | - |
| MW256 | 0 | 68 | 5 | 1,607 | 0 | - |
| OI4 / OI8 (persistent) | - | - | - | - | - | 80 / 76 |
| MI4 / MI8 (in memory) | 361 / 374 | 663 / 751 | - | - | 1,476 / 1,838 | 781 / 789 |

On the persistent server, with several writers, the load window sees **no `summary` or `conflict` calls and 47 extraction
calls for 24 saves**: the worker is working through its backlog slowly while the writers are active. At 256 in-memory
writers there are 1,607 router calls and 68 extraction calls: the request path starves the worker there too (0095's
finding 2, still true, but the queue is worked off in 90 s instead of minutes).

## 2. Concurrent interviews and uploads (20 s, 4 and 8 interviewers, 8 uploaders)

| row | server | workload | clients | completed | ok per s | errors | `work` | queued | lost | dead | load |
|---|---|---|---|---|---|---|---|---|---|---|---|
| OI4 | persistent | interview | 4 | **0** | 0 | `iv_create` 144 x 409, `iv_start` 72 x 409 (73 interviews created) | - | 0 | n/a | 0 | 0.7 |
| OI8 | persistent | interview | 8 | **0** | 0 | `iv_create` 414 x 409, `iv_start` 69 x 409 | - | 0 | n/a | 0 | 0.8 |
| MI4 | in memory | interview | 4 | 297 | 14.9 | `iv_create` 23, `iv_start` 54 (409) | - | 0 | 0 | 0 | 1.5 |
| MI8 | in memory | interview | 8 | 312 | 15.6 | `iv_create` 14, `iv_start` 40 (409) | - | 0 | 0 | 0 | 1.2 |
| OU8 | persistent | upload | 8 | 29 | 1.45 | `write_file` 44 x 409 | accepted | 21 | 0 | 0 | 1.0 |
| MU8 | in memory | upload | 8 | 1,696 | 84.8 | `write_file` 42 x 409 | accepted | 951 | 0 | 0 | 1.3 |

The 409 body is `{"error":"the branch changed; retry","code":"head_moved"}` (`results/0112-diag-409-bodies.jsonl`). **Interviews
no longer lose data (0095: 87 percent lost at 4 interviewers) and uploads no longer 500 (no 500 in any row), but on the
persistent server not one interview completed**, because every `start` loses the head race; the harness retried
and kept losing. No 500 anywhere in sections 1 and 2. Uploads (the `write_file` kind) queue a job that is
worked off (0 lost). `results/0112-probe-bulk-upload.jsonl`: 23 bulk uploads of 50 statements each were acknowledged
with `work: stored` and **1,225 of 1,250 statements were not searchable**, 0 model calls (the same as 0095: bulk uploads
do not queue an ingest of their statements), so uploads cannot seed records either.

## 3. Seed rate, memory and bucket size by records

Chat saves, 4 writers, stub model, persistent server, fresh bucket (rows `OS`, `OS2`, `OS3`; three independent runs):

| run | records | writing s | saves per s written | resident MB when writing stopped | resident MB after the queue drained | bucket objects | bucket MB (Garage data dir) | main manifest versions | queue when writing stopped | drain s | lost | load |
|---|---|---|---|---|---|---|---|---|---|---|---|---|
| OS | 1,000 | 1,207 | 0.83 | 599 | 962 | 79,943 | 1,793 | - | leased 18, queued 1,960 | 1,649 | 0 | 2.0 |
| OS2 | 1,000 | 1,199 | 0.83 | 545 | 950 | 79,928 | 1,791 | 5,018 | leased 19, queued 1,957 | 1,592 | 0 | 2.5 |
| OS3 | 1,000 | 1,179 | 0.85 | 505 | 925 | 81,286 | 1,833 | 5,105 | leased 19, queued 1,954 | 1,680 | 0 | 2.1 |

Progress every 250 records (writing phase, same runs):

| records | seconds | resident MB (OS / OS2 / OS3) | queue (OS2) |
|---|---|---|---|
| 250 | 248 / 248 / 255 | 270 / 268 / 245 | leased 20, queued 475 |
| 500 | 519 / 538 / 529 | 357 / 357 / 323 | leased 20, queued 975 |
| 750 | 839 / 853 / 843 | 457 / 438 / 405 | leased 20, queued 1,476 |
| 1,000 | 1,207 / 1,199 / 1,179 | 599 / 545 / 505 | leased 19, queued 1,957 |

Reading: **the rate falls from 1.0 saves per second at the start to 0.72 per second between 750 and 1,000 records**
(OS2: 250 records in 248 s, then 291 s, 314 s, 346 s). The read rows report 997 records for the 1,000 saves. The queue grows by 2 jobs per save with nothing worked off: at 250
saves 475 + 20 leased are waiting, at 1,000 saves 1,957 + 19, so about 25 of 2,000 jobs ran in 20 minutes. The worker
does its work after the writers stop (drain 1,592 to 1,680 s, 1.2 jobs per second). Resident memory is 250 to 600 MB
while writing and **925 to 962 MB after the drain** (about 0.75 MB per fact above the 150 to 200 MB empty-server size).
**Bucket per size**: empty tenant 323 objects and 8 MB; 5 saves 2,100 objects, 27 MB (end of the OW1 session, jobs run);
24 saves 3,214 objects, 43 MB; **997 saves 79,928 objects, 1,791 MB, 5,018 main manifest versions** (about 80 objects,
1.8 MB and 5 commits per save). The 3 hour budget would have allowed about 2,500 to 3,000 records at best; I did not run past 1,000
because the same three-hour budget was needed for the rows in sections 1, 2, 4 to 6, and the seeding rate falls with size.

**S3 requests per save** (`results/0112-diag-s3-requests.jsonl`, Garage request log): at 1 writer 8,647 requests for
7 saves and 7 asks (3,289 HEAD, 4,012 GET, 1,346 PUT; the top kinds are `GET` of table data files 2,928, `HEAD` of
`__manifest/_versions/N.manifest` 1,778, `HEAD`+`GET` of the `ko/index` branch ref 611 each); at 8 writers 21,048
requests, `HEAD __manifest/_versions` 6,790. About 1,235 requests per save at 1 writer, mostly manifest version probes and table
file reads. The server is not CPU bound while writing (31 to 45 percent of a core in the `DG` and `OW16x1` rows): the
time is spent waiting for S3 round trips one after another.

## 4. Reads and ask by size (only one size: 997 records)

Persistent server, `OS2` (997 records, on the server that had done the seed, resident 950 MB, so warm), closed loop, stub model; load average at the start of
each row is in the last column; CPU is the server process.

| op | clients | per s | p50 s | p95 s | p99 s | errors | server CPU % | RSS MB | load |
|---|---|---|---|---|---|---|---|---|---|
| search | 8 | 230.8 | 0.034 | 0.052 | 0.067 | - | 89 | 950 | 2.4 |
| search | 64 | 231.8 | 0.270 | 0.418 | 0.476 | - | 91 | 950 | 3.6 |
| search | 256 | 235.2 | 1.06 | 1.67 | 1.89 | - | 91 | 950 | 4.4 |
| search | 1,024 | 209.3 | 4.78 | 8.24 | 10.09 | - | 87 | 958 | 5.2 |
| open | 8 | 321.8 | 0.023 | 0.038 | 0.051 | 103 x 404 | 105 | 958 | 5.5 |
| open | 64 | 352.2 | 0.170 | 0.278 | 0.385 | 116 x 404 | 111 | 958 | 6.3 |
| open | 256 | 320.9 | 0.751 | 1.24 | 1.68 | 104 x 404 | 110 | 958 | 6.5 |
| open | 1,024 | 321.0 | 2.99 | 5.99 | 8.24 | 90 x 404 | 102 | 958 | 7.1 |
| list files | 8 | 569.9 | 0.014 | 0.019 | 0.026 | - | 90 | 958 | 6.6 |
| list files | 64 | 593.8 | 0.107 | 0.145 | 0.164 | - | 96 | 958 | 6.7 |
| list files | 256 | 592.6 | 0.427 | 0.608 | 0.689 | - | 94 | 958 | 6.7 |
| list files | 1,024 | 556.9 | 1.74 | 3.12 | 5.32 | - | 90 | 958 | 6.6 |
| ask | 8 | 12.1 | 0.664 | 0.950 | 1.046 | - | 185 | 959 | 7.0 |
| ask (after a restart, below) | 16 | 15.7 | 1.00 | 1.48 | 1.67 | - | 173 | 311 | 7.1 |
| ask | 64 | 12.5 | 5.37 | 8.10 | 9.25 | - | 144 | 265 | 5.5 |
| ask | 256 | 5.3 | 21.6 | 24.2 | 24.9 | - | 129 | 295 | 5.2 |

About 90 to 116 `open` requests per level answered 404 (not investigated; none answered 500).
The ask rows 16 to 256 ran after the mixed run and a restart (section 6), so they are on a cold server (resident 265 to 311 MB) and
their figures are not comparable with the 8-client row. A fresh
single run, `OS3`: search at 8 clients 214 per second, p50 36 ms, p95 57 ms, p99 71 ms (load 2.1).

Against the target (p95 under 300 ms): **search is inside it at 8 clients (52 ms), outside at 64 (418 ms)**; the ceiling
is about 230 per second, so with more people in flight the latency is N divided by 230. **Open is inside it at 8 and 64
clients (38 and 278 ms) and outside at 256 (1.24 s).** The load was 2.4 to 7.1 because Garage and the generator share
the machine; the server alone uses about one core (4 threads at over 10 percent). Sizes other than 997 were not
run (section "What was not measured"), so the dependence on size is **not measured**; the reads do not get cheaper at a
larger size.

## 5. Mixed 90/10, 256 clients, 60 s, at 997 records

Operations: search, open, list files, thread creation, ask, interview create and start, feedback turn, file upload.

| run | operations per second (all) | search ok | open ok | list files ok | thread create | ask | errors | server CPU % | RSS MB before, after | load |
|---|---|---|---|---|---|---|---|---|---|---|
| OS2 | **0.5** | 9 (p50 0.24 s, p95 0.35) | 7 (p50 0.13, p95 0.25) | 4 (p50 0.12) | 6 (p50 43.7 s, p95 54.9) | 1 (35.4 s) | 4 `iv_create` + 1 `iv_start` + 5 `write_interview` 409, 2 `feedback_turn` bad body | 290 | 244 (cold, after a restart) to 3,398 | 5.6 |
| OS3 | **0.4** | 10 (p50 0.23, p95 0.36) | 4 (p50 0.20, p95 0.40) | 4 (p50 0.12) | 10 (p50 34.8 s, p95 59.7) | 0 | 6 `iv_create` + 6 `write_interview` 409 | 359 | 925 (warm, no restart) to 3,782 | 3.0 |

Across the two runs only 24 to 30 operations completed in 60 s with 256 clients, and the thread-creation and ask
operations (which write: an ask writes its turns) took 35 to 60 s. That is consistent with the one-writer limit of
section 1 (not isolated): 256 clients wait on requests that need the tenant writer, and only the operations that do not
write get through. One run was on a cold server and one on a warm one, with the same result. The memory rose to **3.4 and 3.8 GB**
in 60 s, and the **graceful stop that followed took 28 s**. **This
is the finding I do not explain**: it reproduced in two clean single-harness runs. (`results/0112-diag-os3-after-mix.jsonl`: after the OS3 mix the
server was restarted and worked normally: seed of 3 saves, search at 4 clients, 2-writer chat level, 0 missing.)

A third attempt (`size4-mixwarm`, renamed `...-invalid-wrong-master-key`) gave 237 failed asks and 219 `open` 500s: the
re-attached server had a new random vault master key and could not decrypt anything. That is a harness mistake, the run is
not used, and the key is now kept in `master.key` under the session directory.

## 6. Restart at the largest size (997 records)

| restart | stop s (graceful) | RSS before MB | healthz after s | first search s | first ask s | seconds from start to first answer | RSS after MB | load |
|---|---|---|---|---|---|---|---|---|
| after the reads, idle (OS2) | 0.6 | 959 | 4.28 | 0.08 | 0.23 | **4.61** | 244 | 6.0 |
| after the mixed run (OS2) | **28.0** | 3,415 | 7.31 | 0.10 | 0.24 | **7.66** | 310 | 7.1 |
| after ask at 16 clients (OS2) | 0.1 | 311 | 4.03 | 0.10 | 0.26 | 4.41 | 253 | 5.5 |
| after ask at 64 clients (OS2) | 0.1 | 265 | 4.28 | 0.10 | 0.25 | 4.66 | 248 | 5.2 |

The server answers its first search 4.4 to 4.7 s after the process starts (7.7 s after the mixed run, when it also took 28 s to stop),
and then answers at 10 to 100 ms. Resident memory after a restart is 244 to 310 MB, against 950 at the end of the seed:
the difference is the cache the server had built while serving. **For comparison, empty tenants restart in 0.77 to 1.0 s
(WR2 to WR4, RU1 to RU3); the 997-record tenant takes 4.0 to 4.3 s: two points, no extrapolation to 100,000 records.**

**Restart under load** (RU1 to RU3: 4 writers for 12 s, then `SIGTERM`, restart, queue idle, read-back; empty tenant,
not the 997-record one): the graceful stop took 16.9 to 20.8 s (in-flight requests and jobs finish), 20 to 21 saves
were acknowledged in each, **0 missing and 0 leaks after restart**, 0 dead, ledger of 137 to 150 distinct commits,
first answer 0.82 to 0.84 s after the start. No wedge in these three runs.

**Restart after a wedge** (WR1 to WR4, 16 writers for 20 s, read-back, restart, read-back): WR1 wedged (14 of 14 acked
saves missing and the ledger answered 404, 27 jobs dead-lettered); after the restart all 14 were readable and the ledger
answered 200 with 164 distinct commits, **but the 27 dead jobs stayed dead**, so their derived work (extraction of those
facts) is never done. WR2 to WR4 did not wedge (15, 16, 14 acked; 0 missing before and after).

## 7. The first three limits now

Each: what limits, the evidence, the code, and which of the store, the engines, the queue or the model limiter it is. The model
limiter (`KO_MODEL_MAX_CONCURRENCY` 8) was **not shown to limit anything**: the stub answers at once. A model with real
latency was not measured.

### Limit 1. The store's write path: one tenant writes about 1 save per second (the store, and the engine under it)

- Evidence: acknowledged per second is flat at 1.15 to 1.3 from 4 to 8 writers, falls to 0.75 at 16, and nothing completes in 20 s
  at 32 or more (section 1). A save at 1 writer takes 3.6 s (p50 of the ask + save pair; the `capture_save` alone 2.7 s),
  with the server at 31 to 45 percent of a core. Per save: about 5 engine commits (5,018 manifest versions for 997
  saves), about 80 objects and 1.8 MB in the bucket (section 3), about 1,235 S3 requests (section 3), and a
  compaction every 100 commits (about 11 s each when it runs).
- Code: `backends/omnigraph/src/lib.rs` `commit` (line 827) takes the tenant writer (`self.writer(ctx)`), reads the head
  (`graph.rs` `head` 585), reads the head's index row (`g.rec(&head)`, `graph.rs` 615), then `write_commit` (lib.rs 553) does **two
  engine commits per commit**: `g.write` (`graph.rs` 718: main branch plus ledger row) and `g.index` (`graph.rs`
  766: the `ko/index` branch); then `compact_if_due` (lib.rs 606, `compact_main` `graph.rs` 809). A save is
  at least one `commit`, and the worker's jobs add more (limit 2). All of it is sequential S3 round trips per tenant.
- Not isolated: how much of the 1,235 requests are the version probes that a manifest cache could avoid (the request kinds
  say most of them are `HEAD __manifest/_versions` and data-file `GET`s), and what the time is on a real R2 or S3 bucket
  (about 0.3 ms per request here, so the figure is a lower bound there).
- Needed: 50 saves per second is about 40 to 65 times what one tenant does here. Fewer requests per commit (a cached manifest
  version, one engine commit instead of two) and writes batched into one commit are the changes that reach it.

### Limit 2. The queue: acknowledged is not stored, and the worker is starved while writers write (the queue, bounded by the store)

- Evidence: every save queues about 2 jobs (kinds `remember` and `ingest` in the server log). During the seed, 475 + 20 jobs waited at 250 saves
  and 1,957 + 19 at 1,000: about 25 of 2,000 ran in 20 minutes. After the writers stopped, the drain was 1.2 jobs per
  second (1,592 to 1,680 s for about 1,960 jobs); at 8 writers 26 s for 46. The `work` field is `accepted` for every
  save above 1 writer (`stored` only at 1 writer), and `ack_to_readable` reaches 68 s median at 64 writers for 120
  s (13 of 17 sampled over 60 s). **Coalescing, the fix of 0108, does nothing here**: 26.0 s on against 28.1, 70.6 and 21.9 s
  off at 8 writers, because each job still costs store commits; in memory it cuts the drain 3 to 5 times.
- Code: `crates/api/src/routes.rs` `settle` (line 55, the detached drain after a save), `work_state` (line 75) calls
  `JobQueue::unfinished` (`crates/control-pg/src/queue.rs` 439), which fetches every unfinished job of the process for every save
  response (not isolated here: its cost grows with the queue, 2,000 rows at the end of the seed, and the in-memory
  server shows no effect at 3,000); `crates/worker/src/worker.rs` 512 (`Job::Settle` calls `get_commit`) and the ingest
  job commit through the same tenant writer as the saves, so while writers write, jobs queue behind them.
- Needed: 50 saves per second needs about 100 jobs per second worked off, against 1.2 to 1.8 here. Jobs must stop
  costing 3 to 5 commits each; the queue was not the thing to fix first, the store is.

### Limit 3. Faults under concurrency: `head_moved` on interactive writes, and the `commit not found` wedge (the store and the engine)

- Evidence (1): the **wedge**. In 4 of 21 persistent sessions with acked saves, the tenant stopped being readable:
  every acked save of the session missing (23, 24, 15 and 14 of 23, 24, 15 and 14), the ledger 404, 54 to 92 dead jobs. In every wedged
  session the server log has **one single missing commit id** in all 82 to 138 `commit not found` lines
  (`results/0112-logs/OW16.server.log.gz`: `58dbb0ec...`, 82 times; `WR1`: `7fb5dac2...`, 82 times; `OW8c1`: `dd0855ea...`, 138
  times; `OW8c1r3`: `8488dfe2...`, 138). The sessions I checked without a wedge (OW1, OW8, WR2) have 0 such lines. A restart cleared it (WR1).
  The sessions that wedged had 8 to 16 writers; none at 1 or 4 (sections 1 and 6).
- Mechanism that fits (not proven; no instrumented build was allowed): `write_commit` does two separate engine commits, `g.write` and
  then `g.index`. If the request is dropped between them (a client that disconnects, or a level that ends with requests in flight; at 8 to 16
  writers a save takes 5 to 12 s, so some always are), `main` has moved to a commit that has no index row.
  From then on `commit` reads `g.rec(&head)` (lib.rs 827 to 850), which fails with `CommitNotFound` (`graph.rs` 636), mapped to 404
  (`crates/api/src/error.rs` 132), for every read and every write. The head is that one commit id. A restart rebuilds the
  writer from the bucket, which is why it recovers. Fix direction: make the two commits one, or make `rec` of the head
  fall back to re-indexing it; run the commit in a task that a dropped request cannot cancel.
- Evidence (2): **`head_moved`** (409, `{"error":"the branch changed; retry","code":"head_moved"}`): on interview create and start, thread creation
  and uploads on the persistent server, because a commit takes 1 to 5 s and an expected head read before it goes stale at 4 or
  more writers (OI4, OI8: 0 interviews completed; OW64L 25 thread-create 409s; OU8 44 upload 409s). `crates/api/src/error.rs` 135.
- Evidence (3): the mixed run (section 5): 0.4 to 0.5 operations per second and 3.4 to 3.8 GB resident.
- Reads are the next limit (search about 230 per second, one core of the server and two of Garage, S3 requests per read), well
  below the first three.

## What was not measured, and why

- **10,000 and 100,000 records** (section 3): the seeding budget gives about 3,000 records at best; the largest size
  reached with reads is 997. The target of 500,000 is 500 times the largest size run. Reads, ask, mixed and restart were
  each measured at that one size.
- **A faster seed path.** Uploads queue no ingest of their statements (`0112-probe-bulk-upload.jsonl`), and interviews do not
  complete on this server (section 2). Chat saves are the only seed path.
- **Reads and ask at sizes other than 997**, and mixed load at any other size.
- **The real S3 latency of R2 or AWS.** Garage is on the same machine with about 0.3 ms per request and shares its CPU; a
  remote bucket adds round trips to the 900 to 1,200 requests per save and the two HEAD requests per read.
- **A model with latency**, several replicas, Postgres on another machine, several tenants (everything here is one tenant).
- **Which line of the engine or backend causes the `commit not found` wedge.** The evidence and the mechanism that fits
  it are above; no instrumented build was allowed.
- **Cost of `JobQueue::unfinished` and of compaction in isolation.** Both are in the code path; neither was measured
  alone.
- **Memory at larger sizes**, and the 3.4 to 3.8 GB under the mixed load (not explained).
- **The in-memory server's reads** (the spec asked it for the write rows only).

## What happened to the first sizes run (and why its read rows are not used)

The first sizes session (`OS`) was started alone and its seeding rows are valid (section 3,
`results/0112-results-s1-seed-valid-reads-invalid.jsonl`, rows up to its first `seed` event).
When I then "attached" a second harness process to the same server to change the plan, **the first harness was still
running** (I killed its shell wrapper, not the Python process). For about 40 minutes two harnesses ran levels against
one server, the second one restarted it, and the server reached 7.4 and then 10.2 GB resident and was killed by the
guard. **Every row of those files after the first `seed` event is invalid**
(`0112-results-s1b-...`, `s1c-...`, `s1d-...`, and the reads in `s1-...`), and I did not use any of them. I found the
stray process because a zombie server had a live parent, killed it by pid, and redid the session alone (`OS2`, `OS3`).
**The 7 to 10 GB of resident memory was not reproduced** by any single-harness run: the largest was 3.4 and 3.8 GB under
the mixed run (section 5). I make no claim about the 7 to 10 GB.

A second harness mistake cost one dataset (see the end of section 5): the re-attached server had a new vault master key.
The harness keeps the key in a file (0600) under the session's data directory since.

## Files and cleanup

Changed: `scripts/load/run_matrix.py` (Garage and persistent-server sessions, attach and restart levels, snapshots with
bucket and commit counts, guards), `scripts/load/loadgen.py` (`LagProbe`, `work` values, SSE error codes, error body
samples, seed budget), `scripts/load/plans112.py` and `scripts/load/tables112.py` (new), `scripts/load/README.md`
("Spec 0112 additions"), `scripts/load/results/0112-*` (results, `tables-0112.md`, gzipped logs in `0112-logs/`), this
file. Product code: none.

Cleanup, checked at 2026-12-06 after the last run: no `ko-server`, `ko-server-omnigraph`, stub, generator or
harness process of mine is running (`ps`), no zombie, nothing listening on ports 39500 to 39599; the container
`w112-garage` is removed (`docker ps -a` lists no container); the database `ko_w112` is dropped (`ko_w83` is not mine and
was left); `/var/tmp/ko-load112` (binaries, scratch data, logs) is removed, after the logs quoted here were gzipped into
`scripts/load/results/0112-logs/`. Free disk is 28 GB. The Docker daemon (`dockerd`, pid 10443, data root
`/var/tmp/dockerd`) was left running: it holds images that are not mine (`dxflrs/garage:v1.0.1`, `dexidp/dex`, others).
Invalid result files are kept and named as such (`...-invalid-...`, `...-s1-seed-valid-reads-invalid`) so nobody
reads them as measurements.
