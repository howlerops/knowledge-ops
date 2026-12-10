# Spike 0166: the held backlog after delayed packs (0164) and lasting kept sets (0165)

Measured 2026-12-08 by worker0166 on the 4 vCPU, 16 GB shared machine, through HTTP, stub model, Postgres 16 store (fsync on, `synchronous_commit` on, `shared_buffers` 128 MB), release build of `HEAD` with 0164 and 0165 landed (`CARGO_INCREMENTAL=0`). Method as 0163: worker held by a pause file, 8 writers save 150 captures each plus 30 planted pairs (1,260 saves, 2,520 jobs), then released at one lane, `KO_JOB_POLL_SECS=1`, accounting on. The harness's readable-probe was on in every held row (as 0163's `h1`, `h2`), so statement counts include the probe's reads. The server's default pack delay (30 s) is the "delayed" rows (`d30*`, `l30*`); `KO_PACK_REFRESH_DELAY_SECS=0` is the "in the save" rows (`d0a`, `l0a`).

## The answer in plain words

**The held backlog now has its claims stored in 28 to 31 s at latency 0 (0163: 61.9 and 59.8 s) and in 222 s at 0.2 s a model call (0163: 322.5 and 328.6 s), at the server's default delay of 30 s.** That is 2.0 to 2.2 times faster at 0 and 1.45 times at 0.2 s. Saves a second by claims stored: 45.2 and 40.5 at latency 0 (0163: 20.4, 21.1), 5.67 and 5.67 at 0.2 s (0163: 3.9, 3.8). **Packs are fresh 9 to 10 s later at latency 0 (37.1 and 38.3 s) and 22 s later at 0.2 s (243.8 and 243.7 s)**, because the single refresh job is queued behind the whole backlog. 50 saves a second is not reached: 1.1 to 1.2 times short at latency 0 (40.5 to 45.2 a second by claims), 8.8 times short at 0.2 s.

The delay is what does it: with `KO_PACK_REFRESH_DELAY_SECS=0` the same backlog takes 47.5 s (latency 0) and 311.7 s (0.2 s), so the delay takes 16 to 20 s and 90 s off the time to claims stored, and 10 s and 68 s off the time to packs fresh. Correctness is intact in every held row: 0 of 1,260 missing, 0 leaks, 30 of 30 planted pairs with one conflict, 11,200 claims equal to 11,200 distinct, no failed or dead jobs, no head-moved reruns.

**ADR 0018's 60 s bound is not kept in general, and I could not test the regime it was written for.**

- In the held backlog, the pack freshness (time from the save that made a pack stale to the refresh that rebuilt it) is p50 50.5 and 51.7 s, max 51.7 and 53.0 s at latency 0 (0 percent over 60 s; but the backlog drains in about 28 s). At 0.2 s it is p50 255 s, max 256 s, **100 percent over 60 s**. The refresh job is FIFO behind the backlog, so its freshness is at least the backlog time plus its own run (4 to 18 s). A backlog longer than about 40 s makes the bound fail by construction.
- In the keeping-up live row (8 save-only writers at about half the drain rate, 19.6 saves a second), the worker **did not keep up**: freshness p50 91.2 s, p95 97.8 s, max 97.8 s, 96.8 percent over 60 s. At 7.5 saves a second (an eighth of the drain rate) it still fell behind: p50 75.0 s, p95 88.7 s, 71.2 percent over 60 s. So the bound did not hold in these rows, and I could not measure it in a regime where the queue stays short.

**The most important finding is outside the question: in live rows the worker falls behind at a rate well below the backlog's drain rate, and it does so with the delay on or off.** The cause I can show is repeated full rebuilds of the tenant's text index: in the last live keep-up row the server log has 28 `text index catch-up ... outcome="rebuilt" count=55616..` lines in 63 s (one about every 2 s; 946 `applied`, 5,157 `current`), each over the 10,000-record tenant's whole index, while saves keep moving the head, and ingest attempts lose the head race (`head moved: running the job again`, `lost=1..5`), with gaps of 25 to 40 s between worker log lines. The held backlog never meets it because no one writes while the worker drains. I did not find out why `catch_up` rebuilds instead of applying (the changed-node limit is 100,000 and each rebuild is of 55.6k nodes), nor whether this predates 0164 and 0165 (no test on an earlier build). This is the first thing to look at (section 8).

## 1. Held backlog: two moments, against 0163

`claims stored` is the first moment nothing but the pack refresh is queued or leased (every Ingest and Remember job done). `packs fresh` is the moment the last job is done. CPU is the server / Postgres CPU seconds over the drain to the claims moment. Statements are the process's, with the probe's reads in (0163's too).

| row | claims stored (s) | packs fresh (s) | saves/s (claims) | saves/s (packs) | server / PG cores to claims | server / PG CPU s to claims | statements a save | commits a save | refresh jobs |
|---|---|---|---|---|---|---|---|---|---|
| 0163 h1, h2 (latency 0, delay 0 in the save) | 61.9, 59.8 | same | 20.4, 21.1 | same | 0.78 / 0.53 | 48.2 / 33.0 | 124.5 | 0.65 | 0 |
| **d30a** (latency 0, delay 30) | **27.9** | **37.1** | **45.2** | 34.0 | 0.83 / 0.52 | 23.2 / 14.5 | 73.8 | 0.59 | 1 |
| **d30b** | **31.1** | **38.3** | **40.5** | 32.9 | 0.80 / 0.49 | 24.9 / 15.2 | 72.5 | 0.58 | 1 |
| d0a (latency 0, delay 0) | 47.5 | 47.5 | 26.5 | 26.5 | 0.86 / 0.48 | 40.7 / 23.0 | 80.9 | 0.66 | 0 |
| 0163 lat1, lat2 (0.2 s, delay 0 in the save) | 322.5, 328.6 | same | 3.9, 3.8 | same | 0.20 / 0.17 | 63.4 / 55.3 | 0 (not counted) | | 0 |
| **l30a** (0.2 s, delay 30) | **222.1** | **243.8** | **5.67** | 5.17 | 0.17 / 0.16 | 38.4 / 35.8 | 160.7 | 0.57 | 1 |
| **l30b** | **222.1** | **243.7** | **5.67** | 5.17 | 0.17 / 0.17 | 38.5 / 36.8 | 158.9 | 0.58 | 1 |
| l0a (0.2 s, delay 0) | 311.7 | 311.7 | 4.04 | 4.04 | 0.19 / 0.16 | 58.9 / 48.8 | 169.3 | 0.64 | 0 |

Model calls a save (stub's count over the level; extraction, conflict check, summary, memory): delay 30: 0.07, 1.00, **0.37**, 1.00; delay 0: 0.07, 1.00, **1.95**, 1.00. The summary calls (the pack summaries) fall from 1.95 a save to 0.37 because one refresh job builds each pack once, not once a group. The two latency-0 delay-30 runs differ by 11 percent (45.2 against 40.5); the two 0.2 s runs are within 0.1 s. The statement column is not comparable to 0163's at 0.2 s (0163 did not count them). CPU: at latency 0 the work to claims is about half 0163's (23 against 48 server CPU s, 14.5 against 33 Postgres CPU s) since the pack work left the group.

Whole-level CPU (including the refresh and the tail): d30a 26.7 / 18.2 s, d30b 28.8 / 19.0, l30a 43.0 / 41.9, l30b 42.9 / 42.7, d0a 40.7 / 23.0, l0a 58.9 / 48.8.

Distance from 50 saves a second by claims stored: latency 0: 45.2 and 40.5 (1.11 and 1.23 times short; by packs fresh 34.0 and 32.9, 1.5 times short); 0.2 s: 5.67 (8.8 times short; by packs 5.17, 9.7 times). Latency 0 is close; 0.2 s is a different problem (section 6).

## 2. Pack freshness

For every pack a refresh rebuilt: (the time the refresh wrote the pack) minus (the earliest save time of a commit that made it stale), from the patch's probe (`acct-*.jsonl.fresh`, `freshness-0166.txt`). The saves of the held row are made before the release; that time counts.

| row | packs | p50 (s) | p95 (s) | max (s) | share over 60 s |
|---|---|---|---|---|---|
| d30a (backlog, latency 0) | 462 | 50.5 | 51.7 | 51.7 | 0 % |
| d30b | 462 | 51.7 | 53.0 | 53.0 | 0 % |
| l30a (backlog, 0.2 s) | 462 | 255.2 | 256.2 | 256.2 | 100 % |
| l30b | 462 | 255.6 | 256.6 | 256.6 | 100 % |
| keepup (8 save-only writers, 19.6 saves/s, 60 s, delay 30) | 404 | 91.2 | 97.8 | 97.8 | 96.8 % |
| keepup8 (the same at 7.5 saves/s) | 354 | 75.0 | 88.7 | 88.7 | 71.2 % |
| keepup-np (the keepup row, probe off) | 402 | 89.5 | 96.0 | 96.4 | 97.8 % |

Whether ADR 0018's bound held: **no, except in the latency-0 backlog, and that is a short backlog.** I could not run a keeping-up row that keeps up (section 7), so the regime the ADR's bound is for stays untested. One thing the rows show regardless: the refresh job is one job for the tenant, queued FIFO; in a live row that has a queue of 1,200 jobs at the end of the load it waits for all of them. Its freshness cannot be shorter than the queue's length.

## 3. Model calls and refresh jobs

One tenant, so one `PackRefresh` job a row at the default delay (every save's `enqueue_once` found it queued; 0 jobs at delay 0, the packs are rebuilt inside the group). In the backlog the one job covered 284 to 296 commits and 462 packs. The refresh job at latency 0: 6.3 and 6.6 s a job (about 4.2 to 4.5 s the refresh's own, the rest the probe's reads), 7,567 statements a job, 1,224 ms inside Postgres; at 0.2 s: 22.0 and 20.9 s (17.8 to 18.1 the refresh's own). Model calls (stub, whole level, summary): 0.37 a save at delay 30, 1.95 at delay 0; so the delay saves 1.6 model calls a save, 2,000 calls over the backlog (about 400 s of model wait at 0.2 s if serial, 90 s of it on the critical path by the account below).

## 4. Kept-set reads (0165)

By-property reads in the ingest group, from the one logged row per delay (`hlog30`, `hlog0`: 340 saves, 24 ingest groups; `kept-hlog*.txt`, `pglog-hlog*.txt`). Reads a group:

| read | 0163 (a group) | hlog30 first group | hlog30 later groups | hlog0 first group | hlog0 later groups |
|---|---|---|---|---|---|
| `Claim` by `subject` | 729 | 929 | 313 (2 to 795) | 925 | 328 |
| `Conflict` by `claims` | | 20 | 14.3 | | |
| `Conflict` by status | | 2 | 0 | 4 | 0 |
| `Pack` by `target` | | 0 | 0 | 36 | 26.7 |
| `Claim` by `object` | | 0 | 0 | | |

The kept set works: by-subject reads fall from 729 a group (0163) to 313 to 328 in the later groups (first group 929: it has to fill the set), and the conflict-status reads are nil after the first group. The by-subject read costs 0.19 ms in Postgres (0163: 0.15; 0159: 0.65). The pack-by-target reads (1,300 in the one refresh job: 650 distinct, 650 repeats) are in the refresh job now and are out of the group at delay 30. Statements a job in the logged row: Ingest 867 (delay 30) and 1,084 (delay 0), Remember 53 to 54, tick 1,710 and 198, PackRefresh 7,567.

## 5. Time accounts

Per ingest group (all rows, `accounts-0166.txt`), mean wall ms, with SQL, model waits, other:

| step | d30a | d0a | l30a | l0a |
|---|---|---|---|---|
| groups, wall a group | 91, 270 | 89, 490 | 88, 1,004 | 87, 2,075 |
| extract | 41 | 41 | 251 (model 200) | 251 |
| detect (conflict check) | 128 (SQL 57 of 255 statements) | 126 (SQL 55) | 630 (model 472, 14.3 calls) | 624 (model 478) |
| affected_by, sweep, beliefs | 44 | 45 | 58 | 55 |
| packs (in the group) | 0 | **214** (SQL 102, 28 calls) | 0 | **1,075** (model 791, 28 calls) |
| mark_ingested, trigger_since | 23 | 20 | 28 | 22 |

Whole-drain accounts:

- latency 0, delay 30 (d30a): Ingest 24.6 s (91 groups, 270 ms), Remember 2.4 s (158 groups, 15 ms), the refresh job 6.3 s, the tick 0.1 s: 27.9 s to claims, the rest the poll and the refresh.
- latency 0.2 s, delay 30 (l30a): Ingest 88.3 s (1,004 ms a group, 672 ms of it waiting for the model: extraction 200 ms, conflict check 14.3 calls in 472 ms), **Remember 132.4 s** (158 groups, 838 ms, with 3.25 distinct people a group on average; the backlog has 8 people), the refresh 22.0 s.
- l0a: Ingest 180.5 s (2,075 ms a group; packs 1,075 ms of it), Remember 129.5 s.

Limiter waits: 0.0 ms a group in every row (raw sum under 0.1 ms): the limiter never queued a call. Top statements left per job (logged rows, runs a job and ms each): in an ingest group `Claim` by `subject` 353 runs at 0.19 ms (hlog0), the node-version read 193 runs at 0.46 ms, the edge read `from_id` 116 runs at 0.04 ms, usage meter inserts 85 runs at 0.06 ms; in the refresh job the `from_id` edge read 2,600 runs, the node read 1,302 runs and `Pack` by `target` 1,300 runs. Nothing is slow per statement: the group is the count of statements (73 to 81 a save) times 0.03 to 0.5 ms plus the server's own compute (other ms: about 30 of 128 for detect).

## 6. What is left, by latency

Latency 0 (delay 30): 27.9 to 31.1 s. The ingest group is 24.6 to 27.5 s of it; within a group detect is 128 to 155 ms (about half), the server's own compute and Postgres each about 30 to 60 ms. 50 a second means 25.2 s: 2.7 to 5.9 s to find. At 0.2 s: 222 s of which the Remember groups are 132 s (60 percent) and the ingest groups 88 s; they run one after the other in one lane, each waiting on the model in waves.

## 7. Live rows (10,000-record tenant, one run each)

Tenant restored from the snapshot of 0163's recipe (10,000 records, 26,716 commits); release build, stock (no patch) for the live rows except the keep-up probe rows.

| row | clients | ok a second | p50 / p95 s | 0163 |
|---|---|---|---|---|
| search | 8 | 158.5 | 0.056 / 0.073 | 155.7; 0.057 / 0.075 |
| search | 64 | 207.8 | 0.358 / 0.428 | 200.3; 0.371 / 0.456 |
| ask | 8 | 29.6 | 0.267 / 0.323 | 24.4; 0.325 / 0.394 |
| ask | 64 | 31.6 | 2.02 / 2.49 | 24.3; 2.52 / 3.18 |
| chat writers 8 | 8 | 29.75 saves a second (p50 / p95 0.032 / 0.055 s); chat ask half 0.119 / 0.665 s | | 28.6; 0.035 / 0.070 |
| save-only writers 8 | 8 | 97.1 a second (0.047 / 0.118 s) | | |

Queue after the 20 s burst (the 8 chat writers): claims stored **20.7 s** after the burst, packs fresh 47.4 s (1,358 jobs queued at the end of the burst); 0163: 39.2 s (1,307 queued, no delayed refresh). Save-only 8 writers (12 s): claims stored 31.0 s, packs fresh 39.2 s (1,434 queued); 0163: 80.4 s. Read-back: 0 missing, 0 leaks in both. Server log: save-only 8 had 204 head-moved reruns and 2 `head moved again and again`; chat 8 had 130 and 1.

**The ask during the delay** (three scripted cases, `ask-delay-0166.json`): a save is acknowledged (`stored`), and the first ask, at 0.0 s after the save (0.17 to 0.20 s to answer), already answers with the new claim (`has_claim` true, answered, not "unanswered"), with `PackRefresh` queued (1) and no other job queued. The pack was fresh 33.2 to 35.3 s later and the same ask then also answered with the claim (0.20 to 0.23 s). So: a fact stored is asked at once without the pack; the delay costs the pack's summary of it, not the fact. The claim's probability in the answer is 0.55.

**The keep-up rows did not keep up.** The spec's row (8 save-only writers at about half the drain rate) ran at 19.6 saves a second for 60 s: 1,178 saves accepted, 1,221 jobs queued at the end of the load, claims stored 24.8 s after the load and packs fresh 41.3 s after. The same at delay 0: 58.8 s after (1,210 queued). At 7.5 saves a second (keepup8; 448 saves): 429 jobs queued at the end of the load, claims 22.7 s after. With the freshness probe off (`np`), the same as with it on (26.9 s, 39.3 s), so the probe is not the cause. The worker's job rate in these rows is 19 to 49 jobs a second; the held backlog's was 90. The cause I can show is the text-index rebuild (head section). I did not run the extra 2.6 saves a second row (time).

## 8. Ranked next steps

By what I measured; the times are my estimates, not measurements.

1. **Find why `catch_up` rebuilds the text index in a live tenant and stop it** (live rows only). 28 rebuilds of 55.6k nodes in 63 s, each taking 2 s of the worker's lane and moving the head under the next group; ingest attempts then run again up to 5 times. Until it is fixed, no live row can show whether the 60 s bound holds, and a tenant of 10,000 records under 7 saves a second backs up its queue. Not a held-backlog item.
2. **Latency 0.2 s: run the Remember groups and the ingest groups at the same time** (0153's lanes spike): 132 s of Remember and 88 s of Ingest are serial now; with two lanes the claims time could fall toward the longer of the two (about 135 to 150 s, 70 to 85 s saved). Needs the tenancy ordering 0153 looked at.
3. **Latency 0.2 s: the conflict check's 14.3 calls take 472 ms in waves** (one call is 204 ms, so about 2.3 waves): issue all of a group's calls at once, up to 270 ms a group, 23 s of 222.
4. **Refresh job to the front of the queue when it is due** (not behind the backlog): packs fresh would be near the 30 s delay plus the job's own 4 to 18 s whatever the backlog, and the 60 s bound would hold at 0.2 s too. The cost is that a refresh in the middle of a backlog builds packs for the claims stored so far and is queued again after. This is a design change to ADR 0018 (it says FIFO, the job's `due` only holds it back).
5. **Latency 0: the ingest group's compute** (detect 128 ms of 270; 313 by-subject reads a group still): the 313 by-subject reads a group cost about 0.19 ms each, 60 ms a group, 5 s over 91 groups, if all were answered from the kept set; the usage meter inserts (85 a group) another 0.5 s or so. Together about 5 s, which is what 50 saves a second needs (2.7 s short in the best run, 5.9 s in the worse).
6. **The refresh job's own cost** (4.2 s at 0, 18 s at 0.2 s: 2,600 edge reads and 1,300 pack-by-target reads at 0, 462 packs of model calls at 0.2): its model calls in parallel would take most of the 18 s at 0.2 s; at latency 0 it is not on the critical path for claims.

## What I did not measure

- Whether the text-index rebuild predates 0164 and 0165 (no build of an earlier `HEAD` was run).
- The reason `catch_up` rebuilds (one live log, not a diagnostic build).
- A keep-up row that keeps up, so ADR 0018's bound in the regime it was written for.
- The 2.6 saves a second keep-up row (optional; time), the 32-writer save-only row, restart and migration rows (not asked).
- The delay-0 rows are one run each (as asked); no delay other than 0 and 30 s.

## What went wrong

- The first patched build failed (`sort_key` is `pub(crate)`); the port now uses a Debug format of scope, target and profile as the pack's key.
- Two statement-logged rows were run (`hlog30` and `hlog0`), not one: both short (340 saves). The Postgres log grew by 459 MB over the two (not truncated; `log_min_duration_statement` set back to -1).
- The accounting patch's job record is a global, not safe under concurrent `run_once` calls; the held rows run one lane so it holds. The accounting file leaves out jobs that did not finish (head-moved attempts), so the live rows' accounting cannot show the stalls; the server log does.
- The first held-table run read the accounting from the wrong directory (zero statements, zero model calls); fixed by running the table against the unzipped files.
- The first keep-up rows were used to look for the stall (five variants: probe on, off, with timestamps, profile); that took the time the extra row would have.

## Deviations from the spec

- Extra rows: two logged rows, three keep-up rows (delay 0, probe off, 7.5 saves a second) and two diagnostic keep-up rows with timestamps and a profile (`live-keepup-prof`, `live-keepup-ts`; their files are in `results/0166/`).
- The harness's `wait_idle` counted a held refresh as a queued job; I added `claims_s` (only the refresh left) beside `idle_s`.
- The "keeping-up" row did not keep up (section 7); I report it as measured and with the reason I found.
- Step order: nothing dropped except the optional 2.6 saves a second row, which I said above.

## Files kept

`docs/spikes/0166-load-after-delayed-packs.md` (this file). `spikes/0166-load/`: `port.py` (the accounting and pause-file port to `HEAD` plus the pack-freshness probe), `spike_acct.rs`, `proto.patch` (the applied patch as a diff, 401 lines), `restore.sh`, `dbsnap.sh`, `prewarm.sql`, `run_row.sh`, `run_all.sh` (rows `d30a d30b l30a l30b d0a l0a hlog30 hlog0`), `run_live.sh`. `scripts/load/`: `run_matrix.py` (additions: `claims_s`, the `ask_delay` level), `loadgen.py` (`KO_LOAD_SAVE_GAP`), `plans166.py`, `plan_seed166.json`, `plan_fixed166.json`, `plan_live166_{reads,chat8,save8,keepup,askdelay}.json`, `heldtable166.py`, `fresh166.py`, `kept166.py`, `table166.py`, `pglog166.py`, `xgroup166.py`, `summ166.py`. Results `scripts/load/results/0166/`: every row's level record, commits, transactions, server log gzipped, accounting and freshness files gzipped, `tables-held-0166.md`, `tables-live-0166.md`, `freshness-0166.txt`, `accounts-0166.txt`, `kept-hlog30.txt`, `kept-hlog0.txt`, `pglog-hlog30.txt`, `pglog-hlog0.txt`, `ask-delay-0166.json`, `text-index-rebuilds-last-live-row.txt`.
