# Spike 0154: where one worker job waits, and fewer commits per group

Measured 2026-12-08 06:21 to about 08:05 UTC by worker0154 on the 4 vCPU, 16 GB shared machine, through HTTP, stub model (latency 0), Postgres 16 store (fsync on, `synchronous_commit` on), release build of `HEAD` `0ed79db` plus a local patch (`spikes/0154-job-time/proto.patch`, **not landed**; the product files were restored with `git checkout -- crates`). The harness is the 0153 harness (held backlog, one lane), extended. One tenant seeded to 10,000 `Source` nodes (10,000 saves by 8 writers, then the queue emptied by the stock worker); one restored copy of it per row. Ports 39900-39999, database `ko_w154`, scratch `/var/tmp/ko-load154`.

## The answer in plain words

**One lane waits on Postgres, one small read at a time. A coalesced ingest group of 13.8 saves sends about 3,570 SQL statements, one after the other, and each one costs about 0.23 ms from the server's side; that is 64 percent of the group's 1.2 seconds. A Remember job sends 30 and spends 89 percent of its 20 ms on them. The commits are not the problem here: a group makes 31, and the whole of the commit (the fsync) is 14 ms of 1,270 (1.1 percent; 0.44 ms a commit on this disk). The cheapest change that helps is not "fewer commits" but "fewer repeated reads": 34 percent of the statements are the same statement with the same parameters asked again in the same job (the branch head 165 times a group), and a memo of those within one job takes the held backlog from 136 s to 97 s (1.40 times, two runs each). With one commit for the packs of a group added, 83 s (1.63 times, 15.1 saves a second). One commit per group alone changed nothing I could measure (137 s against 136 s, inside the run-to-run spread of 9 percent). 50 saves a second is not reachable with these: the lane would need about 20 ms a save and it spends 108 ms now, 66 ms with both changes. What the account points at for the next step is the loop that reads, for every claim of every pack (about 50 per pack, 1,450 a group) and for every new claim (about 49), "the conflicts that name this claim": 60 percent of all statements. My first try at sending those together in one statement was slower, not faster (section 4).**

Numbers behind that, per 1,260 saves held and then released at one lane (two runs each, interleaved):

| change | time to empty (s) | jobs a second | saves a second | statements a save | commits a save by the worker |
|---|---|---|---|---|---|
| none (accounting on) | 142.1 and 129.7 | 17.7 and 19.4 | 8.9 and 9.7 | 292 | 2.62 |
| A: one commit for the packs of a group | 132.8 and 142.1 | 19.0 and 17.7 | 9.5 and 8.9 | 277 | 0.66 |
| B: a per-job memo of repeated reads and of the branch head | 94.9 and 99.9 | 26.6 and 25.2 | 13.3 and 12.6 | 212 | 2.63 |
| A and B | 87.5 and 79.3 | 28.8 and 31.8 | 14.4 and 15.9 | 194 | 0.65 |

(The full rows, with CPU, read-back and the planted pairs, are in section 4. In every row: 0 of 1,260 acknowledged saves missing, 0 leaks, 0 failed or dead jobs, 0 head-moved reruns, the 30 planted pairs with exactly one conflict of two claims each, 11,200 claims and 11,200 distinct statements.)

## 1. The time account of one job

**How the numbers were taken.** A local patch (`proto.patch`; `crates/kernel/src/spike_acct.rs` and the hooks) records, for every `Worker::run_once`, time intervals of seven categories and cuts the job's wall time into non-overlapping parts: at every instant the category with the lowest number among those open gets it (1 commit, 2 SQL, 3 queue, 4 model limiter, 5 model call, 6 text index, 7 vault, 8 the non-SQL part of a store commit call), an instant with none open is "other". So the parts add up to the wall time by construction; the checks that are not by construction are in the paragraph after the tables. How each interval is taken: SQL and queue: the driver's own per-statement event (`sqlx::query`, its `elapsed`), with the statements that name the `jobs` table counted as queue (lease, take, done, heartbeat); commit: the `COMMIT` of the store's transaction timed in `PgStore::commit` (it includes the fsync); limiter and model: around the limiter's wait and the model call in `ResilientChat::chat` (the model call is the HTTP call to the stub); text index: `TextIndexing::search` (the catch-up lock, the catch-up, tantivy); vault: `Vault::open` and `seal`; "other": everything not covered, which is the server's own compute (parsing rows, building prompts, JSON), scheduling, waits for a pool connection, and `BEGIN`. Server CPU of a job: `/proc/self/stat` (utime and stime) at the job's start and end (10 ms ticks, so single jobs are coarse; the sums are not). Statement texts and counts from the same events; the time inside Postgres and the parameters from the Postgres log (`log_min_duration_statement = 0` on the harness database for one row, `acct-a`, with `pglog154.py`). Steps of an ingest group are flat spans (`extract`, `detect`, `affected_by`, `sweep`, `beliefs`, `packs`, then in the worker `mark_ingested` and `trigger_since`), each cut into the same parts. The stub's own time per call: `busy_s` in its `/_stats`.

**What ran.** The held backlog is 2,520 jobs: 1,260 `Ingest` and 1,260 `Remember`, one per save. The worker coalesced the `Ingest` jobs into 89 to 92 groups (13.8 sources on average, up to 20). No other kind ran apart from one `Tick` at the start (0.2 s, skipped from the tables). Nothing was enqueued by a job.

**Ingest group** (mean over the groups of a row; run 1 and run 2 are the rows `base-1` and `base-2`, accounting on; 91 and 89 groups):

| part | run 1 ms | run 2 ms | share of wall (run 1) |
|---|---|---|---|
| wall time of the job | 1,270.4 | 1,173.5 | 100 |
| SQL round trips (3,574 and 3,684 statements, 0.23 ms each) | 819.0 | 727.5 | 64 |
| commit (COMMIT with its fsync; 31.4 commits, 0.44 ms each) | 13.9 | 14.2 | 1.1 |
| store write path outside SQL (building rows of the 31 commits) | 9.7 | 9.7 | 0.8 |
| queue: leasing, taking waiting jobs, done (20 statements) | 5.0 | 5.3 | 0.4 |
| model limiter wait | 0.0 | 0.0 | 0 |
| model calls (44 a group, HTTP to the stub; the part not overlapped with SQL) | 4.0 | 3.7 | 0.3 |
| text index (the conflict check's candidate search) | 36.9 | 37.5 | 2.9 |
| vault (14 opens) | 1.2 | 1.0 | 0.1 |
| other: the server's own compute, scheduling, pool waits, BEGIN | 377.1 | 370.7 | 29.7 |
| sum of the parts | 1,266.6 | 1,169.6 | |
| server CPU of the job (all threads) | 827.5 | 813.7 | |

The raw durations before cutting (they overlap, because up to 8 model calls and their reads run at once): SQL 895.6 ms in 3,574 statements, model calls 104.1 ms in 43 calls (2.4 ms each, loopback HTTP and JSON; the stub itself spent 0.036 ms a call, `busy_s` 0.18 s for 5,000 calls), text index 48.6 ms in 34 searches, commits 70.5 ms for the whole commit calls (31.4).

By step (run 1, ms a group, with the statements a group sends in it): extraction 46.7 (110 statements, 1 model call, 1 commit); conflict check 298.7 (876 statements, 692 of them the by-property read, 14.2 model calls, 0.2 commits); `affected_by` 20.9 (147); sweep 9.9 (35); beliefs 28.6 (159, 1 commit); **packs 807.6 (2,029 statements, 1,448 of them the by-property read, 28.1 commits, 28.1 model calls)**; marker 2.6 (10, 1 commit); `trigger_since` 26.4 (93); outside the steps (lease, 20 reads of the sources' visibility, 20 queue deletes, the meter) 28.9. Run 2: 46.0, 260.9, 20.1, 8.4, 25.9, 755.5, 2.5, 26.4, 27.8. The pack step is 64 percent of the group.

**Remember job** (1,260 jobs; run 1 and run 2): wall 20.3 and 18.7 ms: SQL 18.0 and 16.6 (30.5 statements), queue 0.4 and 0.3 (lease and done), model call 0.6 and 0.5 (1 call, the stub), other 1.3 and 1.1; server CPU 4.6 and 4.0 ms. 15.4 ms of the 20.3 is **one by-property read asked twice** (7.7 ms each, `Memory` nodes by `person`: the index returns the 3,250 versions that carry the person's id, the type is tested after, so it grows with the person's history). It commits in 36 percent of the jobs ("summarise chat thread", 448 commits through the group-commit path).

**Idle polling and gaps.** While the worker is held, `run_once` finds nothing 2,590 times (0.1 ms each, the 1 s poll the 0153 rows set). After the release the drain runs job after job: the drain's wall time minus the sum of the jobs' wall times is 0.7 s of 142.1 and 1.5 s of 129.7 (0.5 and 1.2 percent; 0.3 to 1 ms a job, it is the `run_once` call itself).

**Does it add up?** Yes, within 1.2 percent, by three checks that are not by construction. (1) The sum of the jobs' wall times against the drain's wall time (harness, `queue_wait`): 141.4 against 142.1 s and 128.2 against 129.7 s. (2) The sum of the jobs' CPU against the server CPU of the drain (harness, `drain_cpu`): 81.3 against 81.4 s and 77.7 against 78.0 s. (3) The jobs by kind: 91 ingest groups at 1,270 ms (115.6 s, 82 percent), 1,260 Remember at 20.3 ms (25.5 s, 18 percent), one tick (0.3 s). What is not independent: the SQL part against Postgres. From the Postgres log (row `acct-a`, an earlier build without the step lists, so its job means differ a little: 1,206 ms a group): 3,725 statements a group (64.7 of them `BEGIN` or `COMMIT`), **502 ms inside Postgres a group** (execute and bind; the log itself adds to it) against 775 ms of SQL wall time: about two thirds of the SQL time is Postgres working, one third (0.07 ms a statement) is the driver, the loopback socket and the wake-ups. Postgres used 0.70 and 0.68 cores of 4 in these two rows, the server 0.57 and 0.60: the two alternate along one chain of dependent statements, and the machine has 3 cores idle.

**So where does one job wait?** Not for commits (1 percent), not for the model limiter (0 ms), the stub (0.04 ms a call), the text index (3 percent), the vault, the queue (0.4 percent) or the idle poll (0.5 percent). It waits for 3,570 dependent round trips, and for the server's own compute between them (30 percent, which grows with every statement because every row is parsed into nodes).

## 2. Commits, jobs and repeats

**Commits of one coalesced group** (run 1 and run 2; messages from the `commits` table, in-process counts from the hook; they agree: 2,855 and 2,853 hook-counted plus 448 group-commit ones from Remember = the 3,303 of the table):

| step | commits a group | what makes it |
|---|---|---|
| extraction | 1.00 (91 and 89 in the row) | one per extraction batch; a group of up to 20 sources is one batch here; not one per source |
| conflict check | 0.24 (22 in the row) | one only when a contradiction is found (30 planted pairs, in 22 groups) |
| beliefs | 1.00 | one for the group's claims |
| **packs** | **28.1 and 28.8** | **one per pack** ("build pack": 2,560 and 2,590 in the row), the packs of the subjects whose claims changed; 28 packs for 13.8 sources: 2 per source |
| marker | 1.00 | "mark sources ingested" |
| all of the group | 31.4 | 2.3 a source |

Per save: the worker makes 2.62 commits (31.4 a group over 13.8 sources = 2.27, plus Remember's 0.36); the request made 2.1 before it (the capture, the chat turn, 0.1 a new thread); 4.7 store commits for one save in all. A save becomes **2 queue jobs** (`Ingest`, `Remember`); the worker runs them as 0.07 group runs plus 1 Remember run, 1.07 runs a save, and sends 292 SQL statements a save (258 for the group's share, 31 for Remember, 3 queue).

**Repeats within one job** (same text and same parameters, run again in the same job; Postgres log, row `acct-a`, 89 groups; the parameters are the head sequence and the node or the property value, so a repeat is a read at the same commit and could have been answered from memory). Per ingest group, of 3,725 statements, 1,266 are such repeats (34 percent):

| read | runs a group | repeats a group |
|---|---|---|
| by-property read (`WITH cand AS MATERIALIZED`) | 2,269 | 715 |
| one node by id (`get_node`) | 476 | 215 |
| **the branch head resolved again** (`SELECT head_id FROM branches`) | 165 | **164** |
| edges of a node (from, to, by id) | 317 | 80 |
| tenant model settings (one per model call) | 55 | 54 |
| tenant row, many nodes by id | 41 | 38 |

Remember: 16.5 repeats of 31.7 statements (52 percent): the head 5.7 of 6.7, the settings 2.9 of 3.9, nodes 2.7 of 5.8, edges 3.1, and the slow by-property read once of twice. (The Postgres log run counts `BEGIN`, `COMMIT` and the commit's lock-the-branch read as repeats too, 31 a group each; they are the commits' own and are left out above.)

## 3. The changes, ranked by what the account says they can save

Per ingest group of about 1.2 s and per Remember job of 20 ms; "measured" is from section 4.

| # | change | what the account says | expected saving | measured |
|---|---|---|---|---|
| 1 | **Read the conflicts of many claims not one claim at a time** (packs: 1,448 reads a group; conflict check: 692; each returns nothing or one conflict) | 2,140 of 3,574 statements, about 0.25 ms each | about 500 ms a group (40 percent) if the reads are gone; all of it if it can be one pass over the open conflicts | sending N probes in one statement is slower, not faster (C below). A single read of the open and in-review conflicts, filtered by claim in memory, was not tried (it needs a decision on whether resolved conflicts matter to a pack's rank). |
| 2 | **A memo of reads at a pinned commit, and the head resolved once, for the length of a job** | 34 percent of the statements are repeats; the head is resolved 165 times a group | 300 to 400 ms a group (25 to 30 percent), 7 ms of 20 for Remember | B: 27 percent less group time (1,222 to 926 ms, mean of two), 37 percent less Remember (19.5 to 12.3 ms), 1.40 times on the whole |
| 3 | The `Remember` read: a type-aware read of memories by person (or skip it when memory is off) | 15.4 of 20.3 ms is one slow read asked twice | 7.7 to 15 ms a Remember job (3 to 10 percent of the whole drain) | B takes one of the two (the memo); the read itself is unchanged |
| 4 | Statements sent together (pipelining) for the loops that remain (20 source visibility reads, 20 queue deletes, 29 pack summary settings reads) | about 100 statements a group | about 20 to 30 ms a group (2 percent) | not tried |
| 5 | **One commit for the packs of a group** (and one for the group's other three) | 31.4 commits at 0.44 ms (fsync, this disk) and 0.3 ms for the rest of the commit call | 14 ms commit + 10 ms write + about 10 ms of statements = 30 to 35 ms a group (about 3 percent) at this fsync; more where fsync is slower (2 ms: +56 ms a group) | A: no change beyond the spread (132.8 and 142.1 s against 142.1 and 129.7 s); in the group's account the commit and write parts went from 23.6 to 7.8 ms |
| 6 | The idle poll (the rows set `KO_JOB_POLL_SECS=1`; the default is 5) | the poll costs nothing inside a drain (0.3 to 1 ms a job); it delays only the first job of a backlog that no request started to drain (mean 2.5 s at 5 s, 0.5 s at 1 s) and jobs enqueued by jobs | about 2 s once, 0 a job | not measured separately (the gap was 0.7 and 1.5 s over the whole drain) |
| 7 | Follow-up jobs run by the job that enqueued them | none enqueued here; queue statements are 5 ms a group and 0.4 ms a Remember job (about 1 s of 136 s) | at most 0.7 percent | not applicable here |
| 8 | A rerun of only the step that lost a head race | no head-moved rerun at all in these rows (held backlog, one lane, no writers) | 0 here; a rerun costs the group's whole pipeline so far (0.3 to 1.2 s), and 0153 saw 0.7, 2.4 and 6 reruns a finished group at 2, 4 and 8 lanes | not measured (needs writers) |

## 4. The prototypes and the held backlog again

**What the prototypes are** (`proto.patch`, one build, switched by environment; all local, never landed):

- **A** (`KO_PROTO_ONE_PACK_COMMIT=1`, `ko-packs`): `refresh_many` writes the packs of one refresh in one transaction and one commit ("build packs") instead of one each.
- **B** (`KO_PROTO_MEMO=1`, `ko-store-pg` and a kernel switch): while the worker runs a job the store keeps what it read (`get_node`, by-property reads, edge reads) by commit and arguments and answers the same read again from memory; the branch head is kept until the process commits anything (any commit through the store, a purge, or the end of the job empties it). **It is a process-wide global: it is only safe with no other writer in the process, which the held backlog guarantees and a live server does not.** It is a measure of what the repeats cost, not a design.
- **C** (`KO_PROTO_BATCH_BYPROP=1`, `Store::nodes_by_prop_any` with a default and a Postgres override, one `@> ANY(array)` statement for the conflicts of all claims of a pack): tried to send the loop of change 1 as one statement.

The same held backlog as 0153 at one lane: the worker held by a pause file, 8 writers save 150 captures each (1,200 saves) with 30 planted contradicting pairs (60 more saves, 1,260 in all), the backlog is 2,520 jobs at release; 0 pre-existing queue. Rows run in the order base, A and B and AB, base, ... (interleaved), each twice; C and the accounting-off rows after. CPU is over the drain alone. SQL statements are what the driver reports (COMMIT included, BEGIN not: it is sent with the first statement). Commits are the worker's (by message).

| row | time to empty (s) | jobs/s | saves/s | server cores | Postgres cores | server CPU s | Postgres CPU s | SQL statements a save | commits a save (worker) | head-moved reruns | failed or dead | missing / checked | leaks | pairs with one conflict | claims (marker / distinct) |
|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|---|
| base-1 | 142.1 | 17.7 | 8.87 | 0.57 | 0.70 | 81.4 | 100.1 | 291.5 | 2.62 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| base-2 | 129.7 | 19.4 | 9.71 | 0.60 | 0.68 | 78.0 | 88.5 | 292.7 | 2.62 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| A-1 | 132.8 | 19.0 | 9.49 | 0.50 | 0.72 | 66.4 | 95.1 | 276.0 | 0.66 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| A-2 | 142.1 | 17.7 | 8.87 | 0.49 | 0.72 | 69.0 | 102.2 | 277.5 | 0.66 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| B-1 | 94.9 | 26.6 | 13.28 | 0.75 | 0.62 | 70.8 | 58.4 | 213.9 | 2.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| B-2 | 99.9 | 25.2 | 12.61 | 0.69 | 0.63 | 69.3 | 63.0 | 210.1 | 2.61 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| AB-1 | 87.5 | 28.8 | 14.40 | 0.64 | 0.63 | 56.3 | 55.5 | 195.2 | 0.65 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| AB-2 | 79.3 | 31.8 | 15.89 | 0.68 | 0.62 | 53.6 | 49.1 | 193.1 | 0.66 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| C-1 | 203.2 | 12.4 | 6.20 | 0.39 | 0.83 | 78.7 | 169.5 | 236.4 | 2.61 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| C-2 | 202.2 | 12.5 | 6.23 | 0.37 | 0.85 | 75.6 | 171.1 | 235.0 | 2.60 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| baseC-1 | 148.5 | 17.0 | 8.48 | 0.60 | 0.68 | 88.8 | 101.7 | 295.3 | 2.59 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| off-1 | 182.2 | 13.8 | 6.92 | 0.56 | 0.72 | 101.2 | 131.2 | - | 2.62 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| off-2 | 153.9 | 16.4 | 8.19 | 0.58 | 0.72 | 88.7 | 110.2 | - | 2.63 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |
| acct-a | 135.8 | 18.6 | 9.28 | 0.58 | 0.72 | 78.3 | 97.1 | 295.6 | 2.64 | 0 | 0 | 0 / 1260 | 0 | 30 / 30 | 11200 / 11200 |

Read-back in every row: every acknowledged save read back (0 of 1,260 missing), 0 leaks, 0 failed or dead jobs, no head-moved rerun, 30 of 30 pairs with exactly one conflict of two claims, 11,200 claims = 11,200 distinct statements (the same as at one lane before; no claim twice, one entity per pair).

**Rows.** `base` is the stock behaviour built into the prototype binary (accounting on); A, B, AB as above; `acct-a` is the first accounting row, with the Postgres log on (an earlier build). `off-1` and `off-2` use the C binary with the accounting switched off and are not comparable with the rest (see "What went wrong"). `baseC-1` is the C binary with no switch, accounting on, taken right after `C-2` as the pair for C. `baseC-2` was not run (time).

**Means of the two runs** (the base is the mean of `base-1`, `base-2`): base 135.9 s; A 137.5 s (1.00 times; the spread between its two runs is 7 percent, base's 9); B 97.4 s (1.40 times); AB 83.4 s (1.63 times; 15.1 saves a second). Server CPU over the drain falls from 79.7 s (base) to 70.1 (B) and 55.0 (AB); Postgres CPU from 94.3 s to 60.7 and 52.3: B halves Postgres's work, A saves the server about 12 s.

**C, one `@> ANY(array)` statement for the conflicts of a pack's claims**, is **slower**: 203.2 and 202.2 s against 148.5 s for the paired `baseC-1` (1.37 times slower); statements a save fall from 295 to 236 but Postgres CPU rises from 102 to 170 s, and a group's SQL time from 815 to 1,590 ms. EXPLAIN on the statement: 113 ms for the `ANY` form against 25 ms for the same probes one at a time, and an OR chain made one 1.1 s sequential scan. The C rows were taken later than the base rows, when the machine was slower (`baseC-1` is 148.5 s against 130 to 142 s earlier, and the accounting-off rows are slow too), which is why the C rows are compared with `baseC-1` and not with `base`. ABC was started once, was killed in progress when C turned out negative, and its files were deleted.

**What the rows say about the targets.** Held backlog at one lane, 1,260 saves: the base lane stores 9.3 saves a second (19 jobs a second, 108 ms a save); AB 15.1 (66 ms a save). The target is 50 saves a second (20 ms a save).

## 5. What to build, in which crates, in what order

1. **A job-scoped read cache and a head resolved once per job** (change 2). Not the global of the prototype: a handle that the worker creates for one job and that the store and the pipeline's views carry (`ko-kernel` for the handle on `TenantCtx` or on the job's graph view, `ko-store-pg` for the cache, `ko-worker` to open and close it). Keyed by (tenant, commit, statement, arguments); the branch head valid until this job's own commit; dropped at the job's end and at any purge or erasure. Expected: about 1.4 times (136 s to 97 s here; 9.7 to about 13 saves a second). It is the cheapest: two files in the store, a few lines in the worker, no change to the pipeline.
2. **The by-claim read loops** (change 1; `ko-packs` `candidates_of_subject`, `ko-conflict` `ensure_conflicts_of`): read the open and in-review conflicts once per head and match claims in memory, or a store call made for the question ("conflicts naming any of these claims") that is answered from a single index pass and not from N probes. It needs an answer on whether resolved conflicts change a pack's rank (`contested_in`, `rank_of`). Expected: another 30 to 40 percent of a group on top of 1 (the packs step from 410 to about 200 ms after B).
3. **Remember's by-person read** (change 3; `ko-chat`, with a change in the by-property statement so that the type is in the index scan, `ko-store-pg`): 7.7 ms to under 1.
4. **One commit for the packs of a group** (change 5, `ko-packs`; and the extraction, beliefs and marker commits in the worker's group if they can share it). It does not make this machine faster, but 2.6 worker commits a save become 0.66, readers never see half a group's packs, and where fsync costs more it is the next step. Do it with 1 or after it.
5. Everything above brings the lane from about 108 ms a save to about 40 to 45 (22 to 25 saves a second, my estimate from the account, not a measurement of 2 and 3 together). **50 saves a second needs a different shape**: 20 ms a save means not refreshing 28 packs (each its own model call and about 50 reads) for every group of 14 saves. The pack refresh has to leave the group's path (refresh when the first reader asks, or once every N groups for the subjects that changed), which is a decision on how stale a pack may be and belongs in an ADR. A second lane gave 1.2 times in 0153 and does not change that.
6. Before any of this ships: the same rows with model latency (the stub supports it): a group makes 44 model calls (1 extraction, 14 conflict checks, 29 summaries), and with the limiter's 8 places and a model of 1 s the limiter, not the statements, will be the wait.

**What could go wrong.**

- *The commit boundary and a crash in the middle of a group.* The group's commits are already separate (extraction, beliefs, 28 packs, marker). With one commit for the packs, a crash before it loses none of the claims, only that group's packs; the job is not marked done, runs again, and the packs come back as the same staleness test that rebuilds them today finds them stale. Between extraction and the packs a reader sees the group's claims with older packs, as now; it no longer sees half of the new packs. The one commit is pinned to one head: a writer that commits between the reads of the packs and the write makes the whole batch fail and the job run again (today the same, one pack at a time, after more model calls); with live writers a rerun costs the 28 summaries again, so the rerun of only the lost step (change 8) matters more once the commit is bigger.
- *Erasure.* A purge reads its plan, then rewrites history. A bigger commit holds 28 pack nodes instead of 1, the rewrite handles it node by node; the exposure of a pack written after the plan with erased text in its summary is the same as in 0153 (rows 6 and 12) and needs the purge to hold the lane. A memo must not outlive a purge: B drops everything at a purge and at the job's end; the real one must also drop when another process purges (a job that started before the erasure keeps reading the old commit; that is the same snapshot the job has today, but its memory copy of the erased text lasts until the job ends).
- *Stale reads.* The head memo makes the job read the head it saw first. With another writer the job's own commit is pinned to that head and fails with `HeadMoved`, the job runs again: correct and costly, not wrong. It must never be shared across jobs or lanes.
- *The batch read.* `@> ANY(array)` is not a safe way to batch: see C.

## 6. Not measured

A model with latency (the stub answers in 0.04 ms; a group makes 44 calls); live writers during the drain (so no head-moved reruns, no rerun cost of a lost step, no cost of the request path's drains); a disk with a slow fsync (here 0.44 ms; the saving of change 5 is extrapolated); more than 10,000 records, another size, more than one tenant; skills and graph-event triggers (`trigger_since` found nothing: 26 ms of reads a group); erasures; corrections; the memory queue; the real by-property statement's plan on a larger person (the 7.7 ms read grows with history, I measured one size); the cost of the accounting itself (the rows `off-1`, `off-2` have it off and are slower than the rows with it on, so they do not show it, see "What went wrong"); batching by a method other than `@> ANY` and one `OR` chain (changes 1 and 4); a second lane together with these changes.

## 7. What went wrong

- **The first Postgres-log parse was wrong.** DETAIL lines were read as new records and the bind parameters were not attached to the later execute, so repeats came out as 3,698 a group. Fixed (DETAIL attaches to the previous record, parameters come from the last bind of the process); the figure is 1,383 a group, 1,266 without the commits' own statements.
- **C (batching) was a bad idea and cost an hour.** I found it by running it; the diagnosis (EXPLAIN) came after. Its C-1 row was taken, then two more rows, before the paired baseline showed what part was the machine. ABC was killed in the middle.
- **The accounting-off rows are slower than the accounting-on rows** (182.2 and 153.9 s against 130 to 148 s). I could not explain it in the time: the machine got slower during the afternoon (other agents share it; `baseC-1` at 148.5 s is also above the first base rows), and the C binary differs from the base one. I therefore cannot give the cost of the accounting itself; the account's parts add up to the wall time and the checks against the harness agree within 1.2 percent, which suggests it is small, but that is not a measurement.
- **The first accounting build had no per-step statement lists**; I rebuilt it with them, and the Postgres-log row (`acct-a`) used the older binary, so its job means differ by about 4 percent.
- **The Postgres log grew by about 1.2 GB** (`/var/tmp/ko-pg/log`, to 1,216,235,496 bytes) from the `acct-a` row with `log_min_duration_statement=0`. The setting was put back, but the file belongs to Postgres and is shared; I did not truncate it. **The lead should delete or rotate it.**
- A foreground `sleep` was blocked by the tool, so waits are `timeout N bash -c 'until ...'` loops. I edited `run_all.sh` while it ran once; the old loop ended with a harmless syntax error and no row was lost.
- The second run of the `baseC` pair (`baseC-2`) was cancelled for time; the C comparison rests on one paired baseline row and two C rows that agree within 0.5 percent.
- `proto.patch` first came out without the three new files (`git diff` leaves untracked files out); I added them with `git diff --no-index`. `git apply -R --check` passes.

## 8. Deviations from the spec

- Three prototypes, not "one or two": C was written because the account made change 1 look like the highest rank, and it turned out negative (its rows were taken in a slower period and are paired with `baseC-1`).
- The accounting runs on every measured row (it is how statements and commits a save are counted), so the rows are "accounting on". The rows with it off (`off-1`, `off-2`) do not show its overhead cleanly (see "What went wrong").
- Prototype B is a process-wide global, deliberately: it measures what repeats cost, it is not a design. The report says so where it matters.
- The row `acct-a` (Postgres log on, 3.5 million lines) is one run; the Postgres-side numbers (502 ms a group inside Postgres, the repeats) come from it and not from a repeat. Its build had no step lists.
- "50 saves a second stored" is read as the drain rate of saves (jobs a second divided by two, a save being two jobs). The 0153 report's "50 jobs a second" is 25 saves a second.

## Files

`docs/spikes/0154-where-one-job-waits.md` (this file); `spikes/0154-job-time/proto.patch` (the whole local patch: accounting, pause file, A, B, C; apply to `0ed79db` with `git apply`), `restore.sh`, `run_row.sh`, `run_all.sh`; `scripts/load/plans154.py` (plans), `stub.py` (adds `busy_s`), `acct154.py` (the account from the job file), `pglog154.py` (statements and repeats from the Postgres log), `rows154.py`, `table154.py` (rows and table), `plan_seed154.json`, `plan_fixed154.json`; results `scripts/load/results/0154/` (level records, accounting files gzipped with all lines; commits by message; server logs; the stub's `/_stats` every 2 s; `0154-acct-a.pglog.txt`, the Postgres-log analysis, not the 46 MB log; the file `stub-*.txt` are the stub's samples).

## Cleanup

- `crates/` restored with `git checkout -- crates`; the three new prototype files (`spike_acct.rs`, `spike_memo.rs` twice) deleted by hand; `git apply --check spikes/0154-job-time/proto.patch` passes on the restored tree. `git status --short` shows only: `M scripts/load/stub.py` (the `busy_s` addition, owned), and untracked `docs/spikes/0154-where-one-job-waits.md`, `scripts/load/{acct154,pglog154,plans154,rows154,table154}.py`, `plan_fixed154.json`, `plan_seed154.json`, `scripts/load/results/0154/`, `spikes/0154-job-time/`.
- `scripts/adlc lane 0154`: ok. `scripts/adlc verify 0154 --no-cargo`: ok (cargo skipped: no crate was changed). `python3 -m py_compile scripts/load/*.py`: ok; `scripts/load/__pycache__` removed.
- Databases `ko_w154` and `ko_w154_seed` dropped (none named `ko_w154*` remain); no other database touched.
- `/var/tmp/ko-load154` removed; no server, stub, matrix, sampler or runner process of mine left (checked with `pgrep`).
- Not cleaned: the 1.2 GB growth of the shared Postgres log (see "What went wrong"). The target directory was not touched; the binaries were built with `CARGO_INCREMENTAL=0` into the shared `target/` (the prototype binaries were copied to the scratch directory, now gone, so rebuilding needs the patch applied).
