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
