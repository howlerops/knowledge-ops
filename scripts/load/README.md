# Load harness (spec 0091)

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
