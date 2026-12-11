# Spike 0200: one tenant at 30,000 to 500,000 records

Status: measured, 2026-12-11. Worker w0200. Build: release of `26e41ed` (clean tree, `server_binary_sha 5c5179bed86eed90`), Postgres 16 with default settings, `KO_STORE=postgres`, stub model (0.2 s a call in the save rows, 0 s for the captures made before a row), 128 signed-in people, one tenant.

Every number below was read from a row of this run. A cell says "no request finished" or "-" where a row has no such measure. Nothing is extrapolated.

## Summary

1. **ADR 0016's save target (50 saves a second, each stored within 60 s) is not met at any stage, and it was not even approached.** The highest rate that kept claims stored under 60 s was 1.84 acked saves a second at 30,000 records, 1.40 at 100,000, and none at 250,000 (0.78 acked a second already had a median of 67 s) or 500,000 (0.67 acked a second: median 343 s). I did not run 50 a second at any stage: the rows at 5, 10 and 25 a second at 30,000 and 5 a second at 100,000 had already built a backlog the lane could not drain in the row.
2. **The knee in save rate is already below 3.7 acked saves a second at 30,000 records, and it falls with size** (between 1.4 and 4.3 at 100,000; below 0.78 at 250,000; below 0.67 at 500,000). Its cause is the single lane per tenant: the lane is held 100 to 1,361 ms a save and a third to two thirds of its time goes to pack refresh jobs that grow from 11 s to 76 to 176 s.
3. **Search and open p95 under 300 ms** holds with no saves running at 30,000 (search 18 ms, open 18 ms at one client) and 250,000 (search 34 ms, open 32 ms at one client; 158 and 162 ms at eight clients). At 500,000 I have no clean search measure: the text index was rebuilding for 16 minutes after the start and no search finished. Beside saves at 500,000, search p95 was 474 ms and open p95 246 ms.
4. **What grows without bound is everything that is O(records) in a process:** start-up (45 s, 155 s, 559 s, 2,423 s), the first search after a start (index rebuild: 99 s at 250,000, about 16 minutes at 500,000), the Files list (127 ms, 468 ms, 1.3 s, 2.6 s at one client; 13 s p95 at 500,000), the Files content search (3.6 s, 18.6 s, 39.4 s, 99.9 s) and server memory (0.8 GB, 3.3 GB, 5.8 GB, 10.4 GB).
5. **The erase with the 0193 scrub at 500,000 did not complete.** The request did not return within the harness's timeout (about 9.5 minutes), and the database shows no erase commit and no `scrub_runs` row. I report no scrub wall time because I have none. See "Erase".

## How the stages were made (read this before the tables)

Seeding 500,000 records through the API was not possible in the time: the API seeded about 20 saves a second accepted, and about 12 a second stored once the store held 1,500 records. That is 11 hours or more for 500,000. So:

* **Template through the API.** 2,000 chat saves and 326 file uploads (2,326 records) were saved through the API with the stub model. Records are counted as distinct Turn and FileItem nodes.
* **Growth by bulk copy.** `spikes/0200-load/bulkclone.py` appends replicas of the template's whole commit history to `main`, with the server stopped. Stages: 30,238 (12 replicas), 100,018 (42), about 250,000 and 507,482 records as counted by the harness at the start of each session (the harness' own count includes records saved by earlier rows).
* **What is the same as API-saved data.** The commits, `node_versions`, `node_text` rows (written directly into the tenant's partition with its three GIN indexes in place, tokens recomputed with the store's rule), `edge_versions`, branch head, line tip and `ko_seq` are in the shape the API writes. Every uuid is new and every reference to a copied node is remapped. Dates are shifted one day a replica. The text index is the server's own: it caught up or rebuilt on first use, as it would after any gap.
* **What is different (these matter for how far you can trust the numbers):**
  * No model call, no conflict check and so no Conflict outcomes, and no pack refresh happened for the copies: copied Packs reflect the template.
  * No job rows, no usage events, no sessions for the copies. Commit ids are sha256 of the replica and old id, not the content hash (the server does not re-verify them on read).
  * Text is identical in every replica apart from the marker token and the dates. The vault's file blobs are shared with the template (the file rows are copied, the sealed bytes are not).
  * Only the harness's 128 people exist, so about 1/128 of all sources belong to one person (about 3,900 at 500,000). The brief's spec asked for people in the thousands; I did not make them.
  * Companies (the subjects of claims) and Packs are copied per replica with the name suffixed " xN", so claims per subject stay small. A first variant that shared 200 subjects made every save slower (see "First variant" below); the harness vocabulary has only 200 subjects, which is a harness artifact and is not what a real tenant looks like. The diverse variant is the one reported.
  * Files are about 14% of records (326 of 2,326), and every row used the same people and the same text.
* **Rows were run once.** No repeats, so no variance is known. The numbers are one sample each.
* **Clock.** The whole run took about 4 hours 50 minutes (target was about 4): start-up at 500,000 alone took 40 minutes.

## Tables

All of these come from `scripts/load/table200.py` over the row files (kept only until clean-up, see below).

### Reads, no saves running: p50 / p95 / max ms (requests)

| Stage | search 1 client | search 8 clients | open 1 | open 8 | Files list 1 | Files list 8 | Files content search, s (p50 / p95 / max, n=5) |
|---|---|---|---|---|---|---|---|
| 30k | 12 / 18 / 98 (1487) | 32 / 48 / 134 (4728) | 13 / 18 / 93 (1386) | 35 / 49 / 150 (4336) | 127 / 167 / 206 (153) | 328 / 469 / 613 (471) | 3.64 / 4.30 / 4.30 |
| 100k | no request finished | no request finished | 17 / 22 / 101 (1088) | 60 / 87 / 178 (2490) | 468 / 502 / 535 (43) | 1102 / 1363 / 2156 (144) | 18.63 / 18.88 / 18.88 |
| 250k | 21 / 34 / 129 (841) | 107 / 158 / 240 (1519) | 24 / 32 / 98 (733) | 111 / 162 / 253 (1366) | 1329 / 1407 / 1407 (15) | 3221 / 4113 / 4601 (45) | 39.42 / 40.15 / 40.15 |
| 500k | no request finished | no request finished | 49 / 62 / 204 (375) | 547 / 765 / 817 (300) | 2558 / 13053 / 13053 (5) | 6838 / 8441 / 8672 (22) | 99.87 / 108.06 / 108.06 |

Notes: at 100,000 and 500,000 the first two search levels (20 s each) finished no request because the text index was rebuilding under the first search (the rebuild finished at 06:28:52 at 100,000 and 08:42:53 at 500,000; the reads ran at 06:25 and 08:34). At 500,000 the open and Files list rows in this table also ran while the rebuild and a pack refresh were running, so they are not a quiet-server measure. The 30,000 row ran with a server that was already warm (it ran as its own session after a start row). The open rows include 404s for claims the person cannot see (about 4%, not in the latency).

### First search after a start (one client, 420 s window, searches in a row)

| Stage | requests finished | max ms |
|---|---|---|
| 250k | 11,707 | 98,731 (the first request, behind the index rebuild); p50 26 ms, p95 34 ms |
| 500k | 0 (3 timed out at 120 s each) | 120,002 (client timeout) |

At 30,000 the restart row measured 10.9 s for the first search. At 500,000 the rebuild (1,903,375 nodes) was finished at 08:42:53, 16 minutes after the first search was sent at 08:26:39 (about 2,000 nodes a second; at 250,000 the same rebuild, 1,347,753 nodes, took about 99 s). The 500,000 rebuild ran with the lane working off a save backlog and a 7 to 10 GB server, so the two are not comparable one for one.

### Saves: save to stored (all claims of the save stored), by offered rate

"Offered ~1" is the harness's 0.95 a second (eight paced writers; the harness rounds the captures it creates), "~2" is 1.96, "~5" is 4.98. The 30,000 rows were separate sessions (offered 2, 5, 10, 25).

| Stage | row | acked saves/s | claims stored p50 / p95 / max s | over 60 s % | backlog at end of load | lane ms a save (extract + settle) | group size | pack refresh share of lane % | server RSS max MB | missing / leaks |
|---|---|---|---|---|---|---|---|---|---|---|
| 30k | offered 2 | 1.84 | 1.5 / 3.0 / 3.4 | 0.0 | 1 | 347.3 (272.9 + 74.4) | 1.3 | 30.5 | 827 | 0 / 0 |
| 30k | offered 5 | 3.70 | 133.9 / 140.1 / 142.3 | 92.0 | 376 | 317.9 (291.5 + 26.3) | 11.6 | 24.4 | 821 | 0 / 0 |
| 30k | offered 10 | 7.45 | 144.8 / 165.5 / 168.6 | 99.3 | 885 | 196.6 (172.0 + 24.7) | 13.4 | 38.8 | 805 | 0 / 0 |
| 30k | offered 25 | 17.80 | 209.8 / 297.7 / 314.1 | 100.0 | 2132 | 108.3 (95.0 + 13.2) | 14.3 | 49.9 | 852 | 0 / 0 |
| 100k | offered ~1 | 0.83 | 2.9 / 41.5 / 42.4 | 0.0 | 2 | 481.7 (347.6 + 134.0) | 1.7 | 38.6 | 3251 | 0 / 0 |
| 100k | offered ~2 | 1.40 | 3.3 / 5.4 / 6.6 | 0.0 | 2 | 575.4 (421.1 + 154.2) | 1.9 | 50.9 | 3251 | 0 / 0 |
| 100k | offered ~5 | 4.28 | 122.7 / 125.8 / 127.4 | 98.7 | 498 | 320.3 (286.6 + 29.8) | 12.7 | 37.2 | 2793 | 0 / 0 |
| 250k | offered ~1 | 0.78 | 67.1 / 100.1 / 103.3 | 59.4 | 73 | 1361.3 (1288.2 + 73.1) | 6.3 | 31.6 | 5592 | 0 / 0 |
| 250k | offered ~2 | 1.35 | 96.2 / 121.7 / 125.6 | 95.9 | 155 | 986.4 (937.8 + 48.6) | 10.6 | 45.3 | 5697 | 0 / 0 |
| 500k | offered ~1 | 0.67 | 342.9 / 364.1 / 366.3 | 100.0 | 81 | not computed | - | 66.3 | 10442 | 0 / 0 |
| 500k | offered ~2 | 1.21 | 220.0 / 262.3 / 268.7 | 94.7 | 128 | not computed | - | 70.0 | 9893 | 0 / 0 |

* Every acknowledged save was stored (missing 0) and none leaked (leaks 0) in every row; there were 0 server error lines in every row.
* The lane time at 500,000 was not computed: the lane log lines the analysis reads were not complete for those two rows.
* Rows at 10, 25 and 50 saves a second were run only at 30,000 (10 and 25; 50 was not run). At the later stages I ran rates of 1, 2 and (at 100,000) 5 because the 30,000 rows had shown that the lane drained about 5 saves a second at best; running 10, 25 and 50 for two minutes at 250,000 and 500,000 would have left backlogs of tens of thousands that the row could not have drained, and each would have cost an extra start-up of 10 to 40 minutes on restart (the start-up repair re-queues them).
* "Acked" is below "offered": the paced writers fall behind when a save takes long, so the offered rate is an upper bound. The row's own number is the acked one.
* Pack refresh jobs (the pack refresh share above is the share of the lane window they took): 11.4 to 12.0 s each at 30,000 (offered 2), 11.5 to 21.6 s at 100,000, 43.2 to 58.4 s at 250,000 and 76.3 to 176.2 s at 500,000.
* The time from ack to readable in search (sampled saves) was at 250,000 p50 57.0 s and p95 93.4 s (offered ~1), and at 500,000 p50 302.9 s and p95 346.5 s (offered ~1), 180.5 s and 238.1 s (offered ~2).

Rate rows at 30,000 in the first, concentrated variant (200 shared subjects) were slower still: offered 10 stored claims at p50 452 s, p95 474 s, 99.3% over 60 s, backlog 869 (lane 194 ms a save). They are kept out of the tables because the 200-subject vocabulary is a harness artifact. The cause I found there is in `crates/conflict/src/detect.rs`: `gather_candidates` calls `claims_about(subject)` per new claim, which reads every claim about the subject, so it costs records divided by subjects.

### Reads beside the saves: p50 / p95 ms (2 read clients at the same time)

| row | search | open | Files list |
|---|---|---|---|
| 30k offered 2 | 18 / 85 | 20 / 64 | 148 / 206 |
| 30k offered 5 | 21 / 51 | 25 / 49 | 142 / 191 |
| 30k offered 10 | 25 / 75 | 25 / 43 | 146 / 194 |
| 30k offered 25 | 60 / 159 | 30 / 59 | 170 / 229 |
| 100k offered ~1 | 14 / 100 | 22 / 111 | 489 / 734 |
| 100k offered ~2 | 27 / 144 | 29 / 100 | 553 / 786 |
| 100k offered ~5 | 28 / 63 | 37 / 69 | 523 / 681 |
| 250k offered ~1 | 29 / 242 | 32 / 79 | 1287 / 1678 |
| 250k offered ~2 | 21 / 45 | 33 / 120 | 1368 / 1755 |
| 500k offered ~1 | no request finished | not measured (index rebuilding) | 11879 / 11879 (1 request) |
| 500k offered ~2 | 63 / 474 | 75 / 246 | 5231 / 7336 |

### Sizes (before the stage's rows; MB)

| Stage | database | node_text partition (heap and indexes) | commits | node_versions | edge_versions | node_text GIN indexes (tokens / props / typed) | text index dir (tantivy), after the stage |
|---|---|---|---|---|---|---|---|
| 30k | 542 | 322 | 69 | 85 | 52 | 40 / 20 / 21 | 32 |
| 100k | 1,840 | 1,103 | 241 | 291 | 180 | 122 / 71 / 72 | 101 |
| 250k | 4,438 | 2,673 | 589 | 712 | 438 | 278 / 170 / 172 | 226 |
| 500k | 8,697 | 5,249 | 1,161 | 1,398 | 863 | 540 / 333 / 337 | 313 |

At 500,000 the store held 1,399,086 commits, 4,490,136 node versions and 2,248,451 edge versions. Disk free fell from about 29 GB to 20 GB; the floor of 6 GB was never reached, so disk did not stop any stage. The Postgres WAL stayed at its 1 GB `max_wal_size`.

### Server memory (peak RSS in the stage, MB)

30k: 852 (rows). 100k: 3,251. 250k: 5,827. 500k: 10,442. Postgres used the default 128 MB of shared buffers throughout, so at 8.7 GB the database was read mostly from the page cache and disk: the activity samples show `DataFileRead` as the usual wait on the slow statements.

### Start-up (from the start of the row to the first answer from the server, which includes the repair of sources that the worker runs on the first use of a tenant)

| Stage | seconds |
|---|---|
| 30k (restart row) | 44.5 |
| 100k | 155 |
| 250k | 559 |
| 500k | 2,423 |

Transactions in Postgres during a start row: 62,212 at 7,000 records, 302,201 at 30,000; the whole 250,000 stage row (start-up and everything after it) used 2,278,728. The start-up cost comes from `Runtime::tenant`, which calls `rt.repair()` on the first use of a tenant in a process; `repair()` (`crates/worker/src/tenant.rs`) loads every Source node and runs about three queries per source. I did not profile it; the code reading and the transaction counts agree with the times, but I have not proven that the whole time is that scan. At 500,000 the log also shows 288 statements of the commit-log read (`SELECT id, parents, meta, changed_nodes, changed_edges FROM commits ... ORDER BY c.seq DESC LIMIT`) each taking over 2 s and returning 0 rows, and three that returned 1,398,114 rows, during the start.

## Erase at 500,000 (the 0193 stepwise scrub): not completed

* The row (`scrub_probe` workload, 10 clients: one creating a chat thread every 0.1 s (a commit), one opening records, eight searching) ran 600 s at 500,000 records and 20 GB free disk. `POST /v1/people/{id}/erase` for one person (index 3, about 3,900 sources) was sent 32 s into the window by the admin token.
* The request did not return. The harness reported `TimeoutError` for the level at 09:18:35, and the level record (with the erase's wall time and counts) was lost with it. After the row there is no commit with an erase, scrub or purge message in the commit log (2,870 commits were made in the whole 500,000 session, all chat, save and ingest commits by their messages), and `scrub_runs` is empty. So the call did not reach even its first commit in about 9.5 minutes (or it did and the commit was lost with the session; the commit log says it did not).
* The server was stopped at the end of the session, so I do not know whether the call would have finished later. I did not repeat the row: a start-up at 500,000 costs 40 minutes.
* What I can say about reads and commits while the request was waiting (the per-request log of the row, 600 s; these are not scrub numbers, because no scrub ran): thread-create commits p50 183 ms, p95 329 ms, max 11.6 s (1,895 commits); search p50 228 ms, p95 915 ms, max 2.9 s (10,909); open p50 888 ms, p95 1,177 ms, max 1.4 s (620). Only the 11.6 s commit was a long wait, in minute 7.
* Disk would have allowed a scrub: the shadow partition needs about the partition size (5.2 GB) and 20 GB were free.
* The first thing to find out is where the erase call spends its first nine minutes. I suspect, without having measured it, a scan of all Sources for the person (the slow `node_versions ... ty = $2` statements seen in every stage have that shape), but a profile is needed.

## ADR 0016's targets

| Target | 30k | 100k | 250k | 500k |
|---|---|---|---|---|
| 50 saves a second, each stored within 60 s | not met: best row stored in time was 1.84 acked a second (offered 2); 3.70 acked failed | not met: 1.40 acked in time; 4.28 failed | not met: 0.78 acked already failed (59% over 60 s) | not met: 0.67 acked failed (100% over 60 s) |
| Search p95 under 300 ms | met with no saves (18 ms at 1 client, 48 ms at 8) and beside saves at every rate (p95 51 to 159 ms) | met beside saves (63 to 144 ms); no clean read-only search measure | met with no saves (34 ms at 1, 158 ms at 8); beside saves p95 45 and 242 ms | not met beside saves (offered ~2: p95 474 ms); no search could finish for the first 16 minutes after a start |
| Open p95 under 300 ms | met (18 and 49 ms; 43 to 64 ms beside saves) | met (22 and 87 ms; 69 to 111 ms beside saves) | met (32 and 162 ms; 79 to 120 ms beside saves) | met beside saves (246 ms), not met with no saves at 8 clients (765 ms, during the index rebuild) |

Files list and Files content search have no ADR target in this spike's brief; they are in the tables. Files list p95 passes 300 ms between 30,000 (167 ms) and 100,000 (502 ms) records.

## Where the knee is

* **Save-to-stored:** between 1.84 and 3.70 acked saves a second at 30,000 records, between 1.40 and 4.28 at 100,000, below 0.78 at 250,000, below 0.67 at 500,000. Below the knee the save is stored in 1.5 to 6.6 s (30,000 and 100,000); above it the backlog grows and the stored time is the length of the backlog (120 to 370 s). At 30,000 the lane drained 5 saves a second at best in the rows that built a backlog, and the lane time per save fell as groups grew (347 ms at group size 1.3, 108 ms at 14.3), so the sustained rate is above the knee rate by the effect of grouping.
* **Reads:** for search and open the knee is not in the size of the tenant (p95 stays under 300 ms to 250,000 records), but in what the process does at the same time: the first search after a start at 500,000 waited 16 minutes, and at 500,000 under saves search p95 was 474 ms.
* **Files screen:** the Files list passes 300 ms between 30,000 and 100,000 records and the content search passes 10 s before 250,000 (39 s there); its cost is proportional to the number of files in all four stages (3.6 s, 18.6 s, 39.4 s, 99.9 s files: 4.4 thousand counted at 30,000 and 35,208 at 250,000 in the log; about 14% of records at the other stages, not counted).
* **Start-up:** 45 s, 155 s, 559 s, 2,423 s: from 30,000 to 500,000 the records grow 17x and the time 54x, and between 250,000 and 500,000 the records double and the time grows 4.3x, so it is worse than linear.

## The three changes that would move it most

1. **Take pack refresh off the lane's critical path, or make it incremental.** At 30,000 a refresh job takes 11 to 12 s; at 100,000 11 to 22 s; at 250,000 43 to 58 s; at 500,000 76 to 176 s, and it takes 25 to 50% of the lane's time up to 250,000 and 66 to 70% at 500,000 (the lane was 98 and 75% busy). Each refresh runs beside the lane and re-queues the saves around it (requeues in the rows: 6 at 30,000 offered 2; 7 at 100,000 offered ~2; 32 and 66 at 250,000; 118 and 78 at 500,000). In the activity samples at 250,000, 220,000-row type scans come in bursts of four, about every 7 s, at the times the refreshes ran; I did not attribute them with a profile, but their timing fits a refresh that reads all claims. Moving the knee needs the refresh's cost to depend on what changed, not on how many claims exist.
2. **Make start-up and the first search not depend on the number of records.** `repair()` on first use of a tenant (about 3 queries per Source) and the index rebuild on the first search (the catch-up falls back to a full rebuild when the gap is over its limit) are what a restart costs: 2,423 s of start-up and 16 more minutes with no search at 500,000. Keep the text index across restarts with a stored head, record what `repair()` has already checked, and look at the commit-log read that took over 2 s for zero rows at 500,000 (its predicate `c.seq <= (array)[array_position(...)]` looks like a plan that cannot use the `(tenant, seq)` order; I did not run `EXPLAIN` on it). Evidence: the four start-up times above, 2.28 million transactions in the 250,000 stage row and the rebuild log lines.
3. **Make the Files list and content search index-backed.** Each request scans all file items in memory (the catalog is per process) and the content search runs a scan per request: 127 ms to 2.6 s for the list at one client, 3.6 s to 99.9 s for the content search, and at eight clients the list is 328 ms p50 at 30,000 and 6.8 s at 500,000. It also grows the server's memory (0.8 to 10.4 GB RSS across the stages; I have not split how much of that is the catalog). The cost is the number of files in the tenant, and a page of results needs neither.

Not on the list because I could not attribute it: the lane time per save at the low rates rose from 347 ms (30,000) to 576 ms (100,000), 986 and 1,361 ms (250,000), almost all in the "ingest extract" hold (273 ms to 938 and 1,288 ms), and that rise decides the knee at 250,000. I know from the slow statements that the lane waits on `node_versions` type scans and commit-log reads of 2 to 6 s at 250,000 and 500,000, but I did not profile inside a save. A profile of one save at 250,000 would be the first thing to do next.

## What the shared build container does and does not let us conclude

* It does let us conclude: the direction and rough size of every growth above (start-up, rebuild, Files, memory, pack refresh time), because they are 3x to 50x changes between stages and appear in several independent measures (log lines, Postgres transactions, relation sizes); that the save target in ADR 0016 is out of reach by one to two orders of magnitude on this store at this size, not by a few percent; and that no data was lost or leaked at any stage (missing 0 and leaks 0 in 11 rows, 0 server errors).
* It does not let us conclude: absolute latencies for a production host. The machine had 4 vCPUs and 15 GB shared with other agents' builds; the load average was up to 10.1 in the 500,000 stage, the server and Postgres and the load generator shared the cores, Postgres ran with default settings (128 MB of shared buffers, 1 GB of WAL) on a 250 GB disk with shared IO, and at 500,000 the server's memory (10.4 GB) was close to the machine's. A real host with tuned Postgres, separate hosts for the database and the server, and a real model would move every number, perhaps a lot; a few of the slow numbers at 500,000 (the 16-minute rebuild, the 13 s Files list p95) may be partly memory pressure, and I cannot separate that.
* It does not let us conclude anything finer than a factor of two between rows: each row was run once, with no repeats, and the rates were paced by eight writers that fall behind when saves are slow (acked is below offered in every row).
* It does not let us conclude anything about a tenant with many people, real conflicts, real model latency (0.2 s a call here), or text that differs from record to record, because the data is copies of one template (see "How the stages were made").
* The 30,000-stage rows were separate sessions on a warm server; the later stages were one session each (with a cold start, the first search blocked by the rebuild, then the rate rows in order), so rows at different stages are not run under the same conditions. In particular at 500,000 the first rate row ran while the text index was still rebuilding.

## Where the files are

* `spikes/0200-load/`: `bulkclone.py`, `chain200.sh`, `run_row200.sh`, `post200.sh` (the stage chain, one row and what is kept after a row).
* `scripts/load/`: `plans200.py`, `run_matrix200.py` (a wrapper that patches `run_matrix` at run time: it raises the wait for the server's first answer, adds the Files content search workloads, a per-kind maximum latency and the scrub probe), `summ200.py`, `split200.py` (split a multi-rate session into rows), `table200.py` (the tables above).
* No existing file was changed. The row files (jsonl, logs, job logs) lived under `/var/tmp/ko-load200` and were deleted at the end of the spike with the databases; the tables above are what is kept.
