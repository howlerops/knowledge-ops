# Load harness (specs 0091 and 0095)

Standard-library Python (asyncio); `PyJWT` and `cryptography` only for the stub's RS256 id token.

| file | what |
|---|---|
| `stub.py` | OpenAI-compatible stub model (valid replies for router, answer, extraction, memory, summary, conflict, interview, ontology; configurable latency) and a minimal OIDC provider on one loopback port. `GET /_stats`, `POST /_config`. |
| `aio.py` | Small asyncio HTTP client (keep-alive, chunked, source address) and server. |
| `people.py` | Signs people in through `/auth/login` and the stub provider (one loopback source address per person, because `/auth/*` is limited to 60 requests a minute per peer). |
| `loadgen.py` | Workloads (`search`, `open`, `list_files`, `ask`, `write_chat`, `write_file`, `write_feedback`, `write_interview`, `mix`), levels, sampling, read-back of every acknowledged write, leak checks. |
| `run_matrix.py` | Runs a plan: server + stub + people + seed + levels; kills only what it started; removes `/var/tmp/ko-load.<label>`. Stops a session when the server passes `max_rss_mb`. |
| `tables.py` | `results.jsonl` to a markdown table. |
| `plan*.json` | The plans run on 2026-12-05 (binary paths are from that machine). |
| `results/` | The raw results and the full table of that run. |

    python3 -I run_matrix.py --plan plan.json --out results.jsonl    # ports 39410 (stub), 39411 (server)

Needs Postgres for `"pg": true` (`PG_PORT` and `PG_URL` at the top of `run_matrix.py`; database `ko_w91`).

## Spec 0095 additions

Ports 39500-39599 (stub 39510, server 39511; `KO_LOAD_API_PORT`, `KO_LOAD_STUB_PORT`, `KO_LOAD_PG_PORT`,
`KO_LOAD_PG_DB`, `KO_LOAD_ROOT` override), Postgres 55432, database `ko_w95`, data in
`/var/tmp/ko-load95/run.<label>`, **logs kept** in `/var/tmp/ko-load95/logs/<label>.{server,stub}.log`.
`server` in a plan is the binary to run: copy the release build somewhere private first.

| what | where |
|---|---|
| seeding stages | a level `{"workload": "seed", "to": N, "concurrency": C, "mode": "chat"\|"interview", "every": R}` grows the workspace to N records, reports RSS, CPU and rate every R records, waits for the queue and reads back everything |
| seed path "interview" | `write_interview_long` (`loadgen.py`): one interview with 30 replies and one `complete`, so one ingest job covers 30 records. Only one writer at a time is safe (see the report) |
| queue wait | after a write level the harness waits for the Postgres job table to have nothing queued (`queued0_s`) and nothing leased (`idle_s`; a job leased by a request the client dropped comes back after the 300 s lease) before reading back; sessions without Postgres wait until the stub has seen no model call for 8 s |
| guards | server RSS over `max_rss_mb` (default 6144) or free disk under 6.2 GB for three samples in a row stops the session and records `rss_limit_exceeded` / `disk_limit_exceeded` |
| per-thread CPU | every level records `top_threads_pct`, `threads_over_10pct`: more than one core, or not |
| profile | `"profile": N` on a level takes N gdb stack samples of the server (`prof.py`) and stores the tally in the record |
| `write_bulk`, `BULK` in `stub.py` | an upload of a document with one statement per line. A negative result: an upload queues no ingest job, so it seeds nothing searchable (`results/0095-probe-bulk-upload.jsonl`) |
| `tables95.py` | `python3 -I tables95.py results.jsonl ...` prints the level and seed tables; `results/tables-0095.md` |
| plans | `plan_w.json` (writers 1, 8, 64, 256), `plan_w_nopg.json` (same without Postgres), `plan_wk.json` (other write kinds), `plan_sizes.json` (sizes, reads, mixed), `plan_memory.json` (memory ceiling), `plan_profile.json` |
| results | `results/0095-*.jsonl`, the server logs gzipped in `results/0095-logs/` (`first-*` are from the first pass with the earlier queue-wait) |

Files named `...-invalid`, `...-aborted`, `...-disk-stop`, `...attempt1` are runs that were stopped or found unusable; the report says why.

## Spec 0112 additions (the persistent server)

Ports 39500-39599 (Garage S3 39501, RPC 39502, admin 39503, stub 39510, server 39511), database `ko_w112`,
scratch `/var/tmp/ko-load112` (binaries, data, logs; removed at the end), Garage container `w112-garage`.
Server logs of the report are gzipped in `results/0112-logs/`.

| what | where |
|---|---|
| `"storage": "s3"` (kind `omni`) | `run_matrix.py` `Garage`: starts a fresh Garage (dxflrs/garage:v1.0.1, `--network host`) per session, makes bucket and key, probes conditional writes (`conditional_write_probe` in the `garage` event: Garage does not enforce them, so the server gets `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1`, one server process) and runs `ko-server-omnigraph` on `KO_GRAPH_ROOT=s3://...`; removes the container and its data at the end |
| `"env"` in a session | extra server variables, e.g. `{"KO_INGEST_COALESCE": "1"}` (coalescing off) or `{"RUST_LOG": "info"}` |
| level kinds | `snapshot` (RSS, load, free disk, Garage's object and byte count; `"deep": true` also counts engine commits: objects under `__manifest/_versions/`), `restart` (SIGTERM, start on the same data; time to healthz, first search, first ask), `s3mark` / `s3since` (with `"garage_log": "info"`: S3 requests by method and object kind between two marks) |
| seed level | `"budget_s"` stops a seed stage after that many seconds; a stage also stops when free disk is under 11.5 GB or RSS over 90 percent of `max_rss_mb` |
| per-level record | `work_values` (the `work` field of save responses: `stored` or `accepted`), `ack_to_readable` (every 4th acknowledged chat save polled by its author once a second: p50, p95, max seconds from acknowledgement to readable, count over 60 s), `queue_wait`, errors by kind (`sse_error:<code>` for an ask stream that carries `event: error`), the first body of every failing kind and status in `bad_body_samples` |
| guards | free disk under 8 GB or server RSS over 8,192 MB stops the session |
| `plans112.py` | writes `plan_w112.json` (writers 1, 8, 64, 256; coalescing on and off; persistent and in memory), `plan_iv112.json` (interviews 4 and 8, uploads 8), `plan_size112.json` (sizes, reads, mixed, restart) |
| `tables112.py` | `python3 -I tables112.py results/0112-*.jsonl` prints every table of the report |
| results | `results/0112-*.jsonl`, `results/tables-0112.md` |

## Spec 0122 additions (`ko-server` on the Postgres store)

Ports 39600-39699 (stub 39610, server 39611, second server 39612), database `ko_w122` (control plane and graphs in
the one database), scratch `/var/tmp/ko-load122` (binary, data, vault, logs; removed at the end). The defaults of
`run_matrix.py` are now these; the 0095 and 0112 plans need `KO_LOAD_API_PORT`, `KO_LOAD_STUB_PORT`, `KO_LOAD_PG_DB`,
`KO_LOAD_ROOT` and `KO_LOAD_GARAGE_BASE` set to their old values.

| what | where |
|---|---|
| `"kind": "pgstore"` | `ko-server` with `KO_STORE=postgres`, `KO_DATABASE_URL` (the harness' database; `KO_STORE_DATABASE_URL` unset, so the same one), `KO_VAULT_DIR` and `KO_MASTER_KEY` (the key is generated once and kept in `master.key` under the session directory, mode 0600, so a restart or an `attach` reads the same vault) |
| `attach` without `server_pid` | a new server and stub on the kept database and vault (`keep_data`); `already` is the number of records stored. The size session is run as segments this way (`plans122.py size ...`) |
| `second_server` level | `{"workload": "second_server", "on": true}` starts a second process on the same database (port 39612, own `KO_PUBLIC_URL`); a workload level with `"split": true` sends every second person to it (cookie sessions are in Postgres); `"on": false` stops it. The level record has `cpu_s_delta` for both processes |
| `branch_ops` level | an ontology proposal (makes a branch), the branch list, the diff and the merge, timed as admin |
| `sql` level | statements through `psql` with `{tenant}` replaced (EXPLAIN ANALYZE of the store's own queries at the size reached); output kept to a size limit |
| `snapshot` | also `db_mb`, the biggest relations (table + TOAST + indexes; partitions of `node_text` summed), `deep` adds exact row counts; seed events and seed progress carry `db_mb` |
| guards | the seeding stage stops when the database passes `KO_LOAD_MAX_DB_GB` (8) as well as on the disk and memory guards of 0112 |
| `plans122.py` | `plan_w122.json` (writers 1, 8, 64, 256 for 20 s, 64 and 256 for 120 s), `plan_iv122.json` (interviews 4, 8, 16; uploads 8), `plan_two122.json` (two processes, 64 writers), and `size ...` for the segments of the size session |
| `tables122.py` | `python3 -I tables122.py results/0122-*.jsonl` prints every table of the report; `results/tables-0122.md` |
| results | `results/0122-*.jsonl`, server logs gzipped in `results/0122-logs/` |

## Spec 0124 additions (the 0122 size rows again, after spec 0123)

Same harness as 0122 (kind `pgstore`), run with `KO_LOAD_API_PORT=39711 KO_LOAD_API2_PORT=39712 KO_LOAD_STUB_PORT=39710
KO_LOAD_PG_DB=ko_w124 KO_LOAD_ROOT=/var/tmp/ko-load124` (ports 39700-39799; the defaults of `run_matrix.py` stay 0122's).
The binary is a private copy: `KO_LOAD_BIN`, default `/var/tmp/ko-load124/ko-server`.

| what | where |
|---|---|
| `plans124.py` | `seed LABEL ALREADY TO BUDGET_S` (chat saves only, a progress record every 500 records, then drain and read-back), `measure LABEL ALREADY [profile]` (SQL probes, branch operations, search, open and ask at 8 and 64 clients, then 1, 8 and 64 writers with a `settle` level before each; `profile` adds an 8-writer row with stack samples), `profile LABEL ALREADY`. Every segment's session is `S1` (its data directory is kept and attached); `ALREADY` is the number of `Source` nodes in the database |
| `settle` level | `{"workload": "settle", "secs": 40}`: waits, then reports `idle_xacts_per_s` (the database's transaction rate when nothing is asked). Without it the `pg_xacts` of a write level include requests that the previous level's clients dropped but the server still serves (the 64-client ask level leaves about 100,000 transactions behind) |
| `profile_drain` | on a write level: N stack samples (`prof.py`) while the queue drains after the load; record field `profile_drain` |
| `prof.py` | prints two more tallies after the old ones: innermost frame of any crate, and the first five `ko_` frames in full |
| `tables124.py` | `python3 -I tables124.py` prints 0122 against 0124 row for row from `results/0122-results-*.jsonl` and `results/0124-*.jsonl`, with the run-to-run spread 0122 itself showed; `results/tables-0124-against-0122.md`. `python3 -I tables122.py results/0124-*.jsonl` prints the 0124 rows alone (`results/tables-0124.md`) |
| results | `results/0124-seed-{A,B,C}.jsonl`, `results/0124-measure-{1000,6000,8000}.jsonl`, `results/0124-profile-drain-during-seed-C.txt` (stack samples by hand during the drain after seeding), server log gzipped in `results/0124-logs/` |

## Spec 0133 additions (the 0124 rows again, after specs 0125 to 0132)

Ports 39800-39899 (`KO_LOAD_API_PORT=39811 KO_LOAD_API2_PORT=39812 KO_LOAD_STUB_PORT=39810 KO_LOAD_PG_DB=ko_w133 KO_LOAD_ROOT=/var/tmp/ko-load133
KO_LOAD_BIN=/var/tmp/ko-load133/ko-server`). Same harness as 0124 (kind `pgstore`); the server log of a session is overwritten by the next session's
(`logs/S1.server.log`), copy it before the next segment.

| what | where |
|---|---|
| `plans133.py` | `seed LABEL ALREADY TO BUDGET_S` and `measure LABEL ALREADY [profile]` as `plans124.py`, plus: a settle after each ask level, an 8-client ask level with stack samples (`"profile": 6` works on any level, not only writes), and three `nodes_by_prop` probes in the `sql` level (index definition and validity; `EXPLAIN (ANALYZE, BUFFERS)` of the store's statement with `enable_seqscan` off for a Claim `subject`, an arbitrary one and the most claimed one) and `IDX_SNAP` (`pg_stat_user_indexes`: scans of the `node_text` `props` index and of `node_versions_ty`, the index of whole-type listings) |
| `sql` level placeholders | `{subject}` and `{subject_top}` (run_matrix.py `sql_level`): a Claim's `subject` value, picked before the timing |
| write level with `"no_wait": true` | used for a database whose queue cannot be drained in the budget: the level ends when the load ends (acknowledged rate and reads are valid, readable time, drain and read-back are not) |
| `tables133.py` | `python3 -I tables133.py` prints 0122, 0124 and 0133 row for row from `results/0122-*`, `results/0124-*`, `results/0133-*` (`results/tables-0133-against-0124-0122.md`); `python3 -I tables122.py results/0133-*.jsonl` prints the 0133 rows alone (`results/tables-0133.md`) |
| results | `results/0133-seed-{A,B}.jsonl`, `0133-measure-1000.jsonl`, `0133-mid-2500.jsonl` (seed to 2,498 and the measure rows in one session), `0133-measure-7000-backlog.jsonl` (7,066 records, queue not drained), `0133-notes-seed-B-drain-polls.txt` (polls by hand), `0133-profile-drain-during-seed-B*.txt` (stack samples by hand during the drain), `0133-logs/` |

## Spec 0135 additions (the 0133 rows again, with the forward and 0136 in the tree)

Ports 39900-39999 (`KO_LOAD_API_PORT=39911 KO_LOAD_API2_PORT=39912 KO_LOAD_STUB_PORT=39910 KO_LOAD_PG_DB=ko_w135 KO_LOAD_ROOT=/var/tmp/ko-load135
KO_LOAD_BIN=/var/tmp/ko-load135/ko-server`). Same harness as 0133. `plans135.py`: `seed`, `measure` as `plans133.py`; `check LABEL ALREADY TO BUDGET_S` (seed, then
the `pg_stat_user_indexes` counters and the SQL probes: step 1 of the spec); `reduced LABEL ALREADY` (reads, 1 writer, 8 writers with stack samples; for the largest size when the
budget is short). `tables135.py` prints every row of `results/0135-*.jsonl` (`results/tables-0135.md`). The `ALREADY` argument must be the real number of `Source` nodes: the measure
rows add saves that the harness does not count (0135 gave 1,000 when 2,032 were stored, so its "2,500" segment is 3,625 records; the tables say the real count). Server logs: `results/0135-logs/`.

## Spec 0141 additions (the 0135 rows again, after specs 0137, 0139 and 0140)

Ports 39700-39799 (`KO_LOAD_API_PORT=39711 KO_LOAD_API2_PORT=39712 KO_LOAD_STUB_PORT=39710 KO_LOAD_PG_DB=ko_w141 KO_LOAD_ROOT=/var/tmp/ko-load141 KO_LOAD_BIN=/var/tmp/ko-load141/ko-server`).
`plans141.py` is `plans135.py` with these names (`seed`, `measure`, `check`, `reduced`); `tables141.py` prints `results/0141-*.jsonl` (`results/tables-0141.md`). Run `plans141.py`
with `sys.path` pointing at this directory when using `python3 -I` from another one. `ALREADY` is the real number of `Source` nodes: `select count(distinct node_id) from node_versions where ty='Source'`
(the measure rows add saves). `pgclassify141.py FILE...` sorts a `pg_stat_activity` sample (`time|age|statement` lines) into statement kinds. Results: `results/0141-*.jsonl`, `results/0141-notes-pg-activity-*.txt`,
`results/0141-profile-drain-during-seed-10000.txt`, server logs gzipped in `results/0141-logs/`.

## Spec 0145 additions (the 0141 rows again, with the on-disk text index of ADR 0017)

Ports 39500-39599 (`KO_LOAD_API_PORT=39511 KO_LOAD_API2_PORT=39512 KO_LOAD_STUB_PORT=39510 KO_LOAD_PG_DB=ko_w145 KO_LOAD_ROOT=/var/tmp/ko-load145 KO_LOAD_BIN=/var/tmp/ko-load145/ko-server`).
`plans145.py` is `plans141.py` with `KO_INDEX_DIR=/var/tmp/ko-load145/index` in every session's environment and the kinds `seed`, `measure`, `check` (seed, wait for the analyse, 8 writers, property-index counters),
`restart` (stop, start, time the first search and ask), `reduced` (reads, 1 writer, 8 writers sampled, one restart: a larger size when the budget is short) and `diag LABEL ALREADY disk|memory`
(8 writers with stack samples, with or without `KO_INDEX_DIR`). `sampler145.sh FILE STOPFILE DB PORT` samples `pg_stat_activity` every 0.3 s for the whole run (600 characters per statement);
`pgclassify145.py FILE [FROM TO]` sorts a window of it (HH:MM:SS) into kinds, including the two full-snapshot loads of `PgStore::diff`; `tables145.py` prints `results/0145-*.jsonl` (`results/tables-0145.md`).

## Spec 0147 additions (the 0145 rows again, after the index catch-up fix of spec 0146)

Ports 39700-39799 (`KO_LOAD_API_PORT=39711 KO_LOAD_API2_PORT=39712 KO_LOAD_STUB_PORT=39710 KO_LOAD_PG_DB=ko_w147 KO_LOAD_ROOT=/var/tmp/ko-load147 KO_LOAD_BIN=/var/tmp/ko-load147/ko-server`).
`plans147.py`, `tables147.py`, `pgclassify147.py`, `sampler147.sh` are the 0145 files with these names; every session also gets `RUST_LOG=warn,ko_worker::text_search=debug`, which logs one
"text index catch-up" line (`outcome` current / applied / rebuilt, `count` nodes) per catch-up (about 12 MB per 8 minutes under load). The server log is appended across segments, not overwritten:
tally it with differences. Results: `results/0147-*.jsonl`, `results/tables-0147.md`, `results/0147-notes-*`, `results/0147-logs/`.

## Spec 0151 additions (the 0147 rows again, after specs 0148 to 0150: batch node reads, the by-property statement, pack updates)

Ports 39800-39899 (`KO_LOAD_API_PORT=39811 KO_LOAD_API2_PORT=39812 KO_LOAD_STUB_PORT=39810 KO_LOAD_PG_DB=ko_w151 KO_LOAD_ROOT=/var/tmp/ko-load151 KO_LOAD_BIN=/var/tmp/ko-load151/ko-server`).
`plans151.py`, `tables151.py`, `pgclassify151.py`, `sampler151.sh` are the 0147 files with these names, and every session still gets `RUST_LOG=warn,ko_worker::text_search=debug` and `KO_INDEX_DIR`.

| what | where |
|---|---|
| `plans151.py measure LABEL ALREADY [saves\|profile]` | the 0147 measure rows plus 16 and 32 writers (`write_chat`), the by-property statement as the server runs it now (`byprop_now`, a `PREPARE` with the server's parameter types and `EXECUTE`, custom plan and forced generic plan; the text is a copy of `ko_store_pg::sql::by_prop` and must be checked against `pg_stat_activity`), a snapshot of the database's connections by state and wait event; `saves` adds save-only rows, `profile` adds stack samples of 32 writers (chat and save, and save only) and of 8 writers |
| `plans151.py extra LABEL ALREADY` | stack samples of 8 search clients and 8 ask clients, then two restarts |
| `write_save` workload (`loadgen.py`) | `{"workload": "write_save", "clients": N, "pre": K}`: before the timed window each of N clients makes K captures (a chat ask each, not timed, `precreate` in the level record), then saves them as fast as the server accepts. Times the save request alone; when a client runs out it idles and `work` counts `save_only:exhausted` (the rate is then a lower bound) |
| `sql` level placeholders | `{tenant_simple}` (tenant id without dashes: the partition name), `{lines}` and `{maxs}` (the lineage of `main`, as `bigint[]` literals: the server's `$3` and `$4`) |
| wall-clock marks | level records carry `t_load_end`; `queue_wait` and the seed's `queue_idle` carry `t_from`, `t_queued0`, `t_idle` (HH:MM:SS, the clock of the sampler) |
| `sampler151.sh FILE STOPFILE DB PORT` | every 0.3 s one psql call: active statements with their wait event (`A`), the last statement of connections idle in transaction (`T`), and the count of connections by state and wait event (`C`) |
| `pgclassify151.py FILE [FROM TO]`, `windows151.py SAMPLES RESULTS...` | the first sorts a window into statement kinds, wait events and connection counts; the second cuts the sampler file by the marks above and prints one row per read level, write load, drain and seed drain |
| results | `results/0151-*.jsonl`, `results/tables-0151.md`, `results/windows-0151.md`, `results/0151-notes-*`, `results/0151-logs/` |

## Spec 0171 additions (live writers after the refresh fix)

Ports 39900-39999, database `ko_w171`, scratch `/var/tmp/ko-load171` (removed at the end). Harness as 0169 (`spikes/0171-load/`: `port.py` patch with the refresh lines, `run_seed.sh`, `run_row.sh`, `run_live.sh`, `run_all.sh`, `batch.sh`).

| file | what |
|---|---|
| `plans171.py`, `plan_*171*.json` | the 0169 plans; `KO_TAIL_S=90` adds a `settle` level that waits until 90 s after the writers stop (`after_load_s`, `run_matrix.py`) |
| `live171.py`, `table171.py` | one live row from its files; the keep-up and freshness tables |
| `refresh171.py`, `table171b.py` | per pack-refresh job: lane time (lease to requeue or done of the queue trigger log), lost commits, re-planned packs, summary calls (from `acct-NAME.jsonl.refresh`) |
| `behind171.py`, `behind171_end.sql` | packs behind when written (commits between `built_from` and the head they were committed on) and behind at the end of a row |
| `race171.py`, `attempts171.py` | the ingest head race from the server log; one statement-logged stretch (statements and commits by message) |
| `heldtable171.py` | the held table, with the model-call column read from the stub's samples cut at the harness's reset |
| `summ171.sh` | every table and the small per-row files into `results/0171/` |

## Spec 0174 additions (live writers after the ingest re-pin, at model latency 0 and 0.2 s)

Ports 39900-39999, database `ko_w174`, scratch `/var/tmp/ko-load174` (removed at the end). Harness as 0171 (`spikes/0174-load/`: `port.py` patch = 0171's plus the re-pin lines, `batch.sh`, `summ_row.sh`, `run_*.sh`). Row names: `z*` live at latency 0, `s*` live at 0.2 s, `m*` mixed (latency 0), `d30a` / `l30a` held backlog at 0 / 0.2 s.

| file | what |
|---|---|
| `loadgen.py` (`KO_LOAD_LATENCY_LIVE`) | a live row at model latency L: the captures are made with the stub at 0 s, the harness waits for the queue (other than pack refreshes) to empty, then the stub answers in L s for the window; `batch.sh "name:rate:latency[:mixed]"` |
| `repin174.py` | re-pins by kind (`extract`, `detect`, `beliefs`), what stopped one (reason, message of the commit between, node type), the worker's reruns with their cause and the length of each lost attempt, the cost of writing again; from `acct-NAME.jsonl.repin` (local patch) |
| `table174c.py` | the live table of the report, one line a row, from the per-row JSON in `results/0174/`; `--causes` lists causes |
| `acct174.py` | the time account of one job (parts of the wall, statements, steps, re-pin cost, wait before the lease) from `acct-NAME.jsonl` |
| `plans174.py`, `live174.py`, `table174.py`, `table174b.py`, `refresh174.py`, `race174.py`, `heldtable174.py`, `behind174*.{py,sql}`, `fresh174.py`, `attempts174.py`, `pglog174.py` | the 0171 scripts with the names changed |
| `summ174.sh` | every table and the small per-row files into `results/0174/` |

## Spec 0177 additions (mixed load and the model limiter after specs 0175 and 0176)

Ports 39900-39999, database `ko_w177`, scratch `/var/tmp/ko-load177` (removed at the end). Harness as 0174 (`spikes/0177-load/`: `port.py` = 0174's accounting patch ported to `528dbcc` plus a `detect_calls` line (calls and wall of detection's model phase) and the time `migrate` took at start-up (`SPIKE migrate_ms=` on stderr), `run_study.sh` / `chain.sh` / `chain2.sh` (rows one after the other; a row whose `$R/done/NAME` exists is skipped, so a restart of the container costs only the row that was running), `run_row.sh`, `run_live.sh`, `summ_row.sh`). Row names: `mx*` mixed at latency 0, `my*` mixed at 0.2 s, `q<limit>_<rate>` save-only writers plus 2 ask clients at 0.2 s with `KO_MODEL_MAX_CONCURRENCY=<limit>`, `r*` save-only at 0.2 s (the refresh rows), `d30*` held backlog, `mig*` migrate beside writers.

| file | what |
|---|---|
| `loadgen.py` | `save_and_ask` workload (clients below `KO_LOAD_MIX_WRITERS` save, paced by `KO_LOAD_SAVE_RATE`; the others, `KO_LOAD_ASK_N`, ask); the mixed row also takes `KO_LOAD_LATENCY_LIVE` (the stub's latency from the start of the window) |
| `plans177.py` | rows `saveask`, `migrate` (8 unpaced writers and a second server process started `KO_MIGRATE_AT` seconds in; `second_at` on a level in `run_matrix.py`), `migrate_idle` (the control); the mixed row is `KO_MIX_SECS` (default 120) long |
| `limiter177.py` | one limiter row: detection's calls and rounds a job (from the `detect_calls` lines), job wall, limiter wait, stub peak in flight, the ask client's latency |
| `refresh2_177.py` | the time line of each pack refresh from the lease log (`jobtrig.sql` now records `not_before`): enqueued, due, leased, done, what the lane did between due and lease |
| `table177d.py` | the report's tables from `results/0177/` (`mixed`, `limiter`, `rows`, `refresh`) |
| `acct177.py`, `repin177.py`, `refresh177.py`, `live177.py`, `race177.py`, `plans177.py`, ... | the 0174 scripts with the names changed |

## Spec 0178 additions (slowdown control: old and new binaries in one session)

Ports 39900-39999, database `ko_w178`, scratch `/var/tmp/ko-load178` (removed at the end). `spikes/0178-load/` is 0177's harness with the names changed; `chain.sh "held:old:1 held:new:1 live:old:1 ..."` runs rows (kind:binary:n) one after the other with `BIN`/`BINNAME` = `ko-server-old` (`09d37e7` with 0174's `port.py`, own target directory) or `ko-server-new` (the working tree with 0177's `port.py`); a row whose `$R/done/NAME` exists is skipped. `scripts/load/*178*` are the `*177*` scripts renamed (`plans178.py`, `live178.py`, `heldtable178.py`, `table178c.py`, ...). Results in `results/0178/`; note `heldtable178.py` wants the stub samples in its directory (link them in).
