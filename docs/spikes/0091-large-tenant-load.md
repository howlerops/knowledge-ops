# Spike 0091: one large tenant under parallel load

Measured 2026-12-05 by worker91, through HTTP, with a stub model. No product code changed.
Harness and raw results: `scripts/load/` (`README.md`, `results/results-2026-12-05.jsonl`,
`results/tables-2026-12-05.md` has every level).

## Summary

1. **Writes do not survive concurrency.** With one writer every acknowledged write is readable
   afterwards (103 of 103, 0 lost). With 8 concurrent writers 165 of 251 acknowledged chat
   writes were never stored; with 64, 318 of 318. The server answered `200 saved` and the job
   was dead-lettered after three `head moved` failures. This is the first thing to fix, and it
   is not a throughput problem: it is lost data at a concurrency of 8.
2. **The in-memory server cannot hold a large tenant.** Its memory grows with the square of the
   number of records written (every commit deep-copies the whole graph). It passed 6 to 7 GB
   after 150 to 250 saved facts, so the 1,000, 10,000 and 100,000-record seeds could not be made
   on it. The persistent server (debug build only) seeded 150 at 0.5 facts per second.
3. **Reads top out at one core.** Search, open and list-files give 500 to 900 requests per second
   from 8 to 1,024 clients, the server process at about 100 to 120 percent CPU on a 4-core
   machine; latency is clients divided by throughput (p50 1.9 s at 1,024 clients). Asking is
   15 to 35 per second. With a model latency of 1 s the model concurrency cap (8) holds an
   ask at roughly 4 per second at best.

Per-person privacy held: 0 true leaks in 2,282 acknowledged writes read back (see Correctness for
a false alarm in my own checker that I traced and fixed).

## Machine and method

- 4 vCPU (Intel Xeon 2.1 GHz), 16 GB RAM, shared with two other agents (load average 5 to 12 during
  the runs, builds in the background). Treat absolute numbers as noisy and low; the shapes are
  what matter. Disk 24 GB free at the end, never below 23 GB.
- **Servers.** `ko-server` **release** build (`CARGO_INCREMENTAL=0 cargo build --release -p ko-api
  --bin ko-server`, a copy run from `/var/tmp`), in memory, with and without Postgres for the
  control plane. `ko-server-omnigraph` only as the existing **debug** copy (instructed: no omnigraph
  build); every number from it is a debug number and good for relative effects only.
- **Postgres: deviation.** Nothing listened on 127.0.0.1:55432 (cluster not running, and I was
  told not to touch it). I started my own throwaway Postgres 16.15 cluster in `/var/tmp/ko-load.pg`
  on port 39450 (user `ko`, trust auth, database `ko_w91` dropped and recreated per session) and
  removed it afterwards. Postgres carried the registry, sessions, usage, job queue.
- **Model.** `scripts/load/stub.py`, an OpenAI-compatible server on loopback set as the platform
  default (`KO_OPENAI_BASE_URL`, `NO_PROXY=127.0.0.1`; no private-host flag needed for the platform
  default). It reads the kind of call off the request's JSON schema (the way the API test suite's
  fake provider does) and returns valid replies for router, answer (cites the numbered
  statements it was given), extraction (one claim per source, one entity per "the X team"), memory,
  summary and pack summary, conflict check, interview, ontology and the connection test. Latency 0
  or 1 s, no jitter. Nothing needed a real model; no kind of work was un-driveable. The tenant
  starts with no domain types and extraction skips unknown types, so the harness proposes and
  merges a one-type ontology first (as the evals do).
- **People.** The only credential that works without OIDC is the dev admin's `KO_DEV_TOKEN`. Other
  people sign in through OpenID Connect against the stub (`stub.py` is a real minimal provider:
  discovery, JWKS, authorize with PKCE, RS256 id token; the server validates everything). First
  sign-in creates a member while the tenant has no SCIM token. Emails must be in the admin's domain
  (`@dev.example`). 32 to 128 people were signed in; each simulated client uses a person's cookie
  session (so session lookup and the CSRF check are on the path). The admin token was used only for
  confidential-claim read-back (members hold no clearance for `confidential`, not even the author).
- **Load.** Closed loop: N clients = N concurrent in-flight requests or open SSE streams in one
  asyncio process (not threads). 20 s per level after 5 s warm-up (8 s level and 1 s warm-up for
  the write-conflict sessions W0 to W8; 40 s for ask at 1 s model latency). Clients beyond the
  number of people share a person's session.
- **Load generator cost.** Generator CPU 0.1 to 17 percent of one core, event-loop lag p99 1 to
  15 ms, so the server, not the generator, was the limit at every level. The generator opened up to
  about 1,100 connections at 1,024 clients; `ulimit -n 20000`.
- **Memory guard.** The session is stopped when the server passes 6 to 7 GB (shared machine). It
  fired in sessions A, C and A2 (below).

### What was not measured (and why)

- **Seed sizes 1,000, 10,000 and 100,000 records**: not reached. Seeding goes only through the
  product's write path (chat then save; there is no bulk import), and the in-memory server needs
  tens of GB for 1,000. Measured at 60 to 150 records (in memory) and 150 (persistent, debug). The
  scan costs below are code-read plus the 150-record behaviour, not measured at size.
- **Persistent server in release**: not built (instruction). Its write levels produced nothing
  usable (see Persistent server).
- **Levels with a 1 s model latency at 64, 256, 1,024 clients**: ran, but nothing completed inside
  the 25 s window (Little: 8 concurrent model calls at 1 s and two calls per ask gives about 4
  asks per second, so 64 clients wait about 16 s and 1,024 about 4 minutes). Reported as "none
  completed"; the stub's peak in-flight was exactly 8, which is the evidence.
- Write levels at 256 and 1,024 clients on a populated server (the guard stopped the sessions);
  W3 at 256 clients on an empty server completed nothing in 8 s.
- Several replicas, read replicas, S3: out of scope or not possible on one machine.

## Results

Columns: ok/s is completions per second of the named operation (`mix`: all main operations).
Full table with p95, CPU, queue and the rest: `results/tables-2026-12-05.md`. "Seed" is the number of
records at the start of the session; sessions A and C 150, A2 60, W0 to W8 empty.

### Reads, in-memory release server with Postgres (session A, seed 150, 64 people)

| workload | clients | model s | ok/s | p50 s | p99 s | errors | server CPU % | RSS MB |
|---|---|---|---|---|---|---|---|---|
| search | 1 | 0 | 203 | 0.004 | 0.015 | - | 42 | 2509 |
| search | 8 | 0 | 457 | 0.016 | 0.054 | - | 89 | 2509 |
| search | 64 | 0 | 566 | 0.110 | 0.167 | - | 105 | 2511 |
| search | 256 | 0 | 418 | 0.620 | 0.804 | - | 72 | 2521 |
| search | 1024 | 0 | 535 | 1.92 | 2.22 | - | 104 | 2552 |
| open | 1 / 8 / 64 / 256 / 1024 | 0 | 284 / 813 / 609 / 519 / 630 | 0.003 / 0.009 / 0.093 / 0.50 / 1.63 | 0.010 / 0.023 / 0.23 / 0.66 / 1.86 | - | 45 / 116 / 91 / 72 / 74 | 2546 |
| list_files | 1 / 8 / 64 / 256 / 1024 | 0 | 161 / 824 / 679 / 908 / 913 | 0.006 / 0.008 / 0.089 / 0.27 / 1.13 | 0.015 / 0.030 / 0.19 / 0.40 / 1.42 | - | 26 / 99 / 79 / 111 / 119 | 2566 |
| ask | 1 | 0 | 14.7 | 0.068 | 0.097 | - | 82 | 2707 |
| ask | 8 | 0 | 30.2 | 0.25 | 0.47 | 1 stream without answer | 122 | 3060 |
| ask | 64 | 0 | 26.6 | 2.31 | 3.20 | 1 stream without answer | 100 | 3410 |
| ask | 256 | 0 | 25.4 | 10.1 | 10.9 | 4 streams without answer | 111 | 3685 |
| ask | 1024 | 0 | 0 completed in 25 s | - | - | none | 103 | 3860 |
| ask | 64 / 256 / 1024 | 1 | 0 completed in 25 s | - | - | none | 26 / 9 / 2.5 | 3864 to 4087 |

Without Postgres (session C, same seed): search 64 clients 668/s (p50 0.094 s), 1,024 clients
708/s (p50 1.38 s), ask 64 clients 34.5/s. Postgres (cookie sessions in the table) costs at most
about 15 percent on these reads; it is not the limit.

Persistent server, debug build, Postgres (session D2, seed 150, 32 people), relative only:
search 8 clients 62/s, 64 clients 51/s (p50 1.2 s); open 64 clients 213/s; ask 8 clients 5.4/s,
64 clients 3.9/s (p50 8.3 s); ask 8 clients with 1 s model latency 2.35/s (p50 2.6 s). Server CPU
120 to 175 percent. RSS 334 MB to 520 MB.

### Writes (in-memory release server with Postgres; each row a fresh empty server, 8 s levels)

| workload | clients | model s | ok/s | p50 s | p99 s | errors | dead-lettered jobs | lost / acknowledged |
|---|---|---|---|---|---|---|---|---|
| write_chat (ask, then save) | 1 | 0 | 12.9 | 0.075 | 0.112 | - | 0 | **0 / 120** |
| write_chat | 8 | 0 | 25.3 | 0.28 | 0.70 | 1 `head_moved` event, 1 conflict 409 | 176 | **165 / 251** |
| write_chat | 64 | 0 | 37.5 | 1.39 | 5.14 | 2 `head_moved` events | 326 | **318 / 318** |
| write_chat | 256 | 0 | none completed | - | - | 41 thread-create 409s | - | - |
| write_chat | 8 | 1 | 1.0 | 6.35 | 7.37 | - | 6 | **6 / 8** |
| write_feedback | 8 | 0 | 176 | 0.028 | 0.11 | 17 conflict 409s | 0 | 2 / 94 turns (rating not as last written) |
| write_interview (create, start, reply, complete) | 8 | 0 | 26.5 | 0.23 | 0.41 | 394 conflict 409s (create 265, start 129) | 0 | **259 / 261** (interview work failed 261 times) |
| write_file | 8 | 0 | 38.4 | 0.18 | 0.59 | 3 HTTP 500, 4 conflict 409s | 2 | 0 / 418 |
| mix 90/10 | 64 | 0 | 98 total | - | - | 18 asks without answer, 4 interview 409s | 56 | **60 / 81** |

`lost / acknowledged` is read back as the author (members cannot read their own `confidential`
claims, so those are read as admin). Interview 409s: one open interview per person. A chat write
that loses its race can also fail at the request itself: the SSE stream carries `event: error`
with `{"error":"the branch changed; retry","code":"head_moved"}`.

Seeding with 2 concurrent writers (the lowest the harness used) already lost facts: 9 of 150
(session A), 17 of 150 (C), 1 of 60 (A2), 6 of 150 (persistent debug, D2). One writer lost none.

Persistent server write levels (D2) are not usable: write_file with 1 client gave 9 uploads in 20 s
(0.45/s, p50 2.4 s) and then every later request for the session, including the admin's
`GET /v1/ledger` and every person's reads, returned **404** (and so all later write levels failed
with 404). A fresh persistent server with 8 concurrent uploads and writes did not do that, and I
did not find the cause in the time. The server log was removed with the session; this needs a
rerun with the log kept.

### Memory

| records written | in-memory release server RSS |
|---|---|
| 0 | 20 to 30 MB |
| 50 / 100 / 150 / 200 (1 writer, Postgres) | 382 / 1,095 / 2,129 / 3,528 MB |
| 103 writes from empty (W0) | 1,615 MB |
| 150 records plus 60 asks and uploads (A) | 2.5 GB, then 5 GB at 61 uploads, 7 GB stop |

Each step costs more than the last (increments 0.7, 1.0, 1.4 GB per 50 writes): quadratic.
Persistent server (debug): 174 MB at start, 334 MB after 150 facts, disk 889 MB for 150 facts
(about 6 MB of disk per saved fact; one tenant, one machine).

### Other

- Sign-in: 5 to 8 ms per person in memory (release), 94 to 104 ms on the persistent debug server,
  64 to 128 people, no growth visible in that range.
- Model calls per saved fact: about 10 (stub counts for 150 facts: router 150, memory 145,
  extraction 371, summary 538, conflict 293). Per ask: router and answer, plus memory and
  summaries.
- Ledger: `GET /v1/ledger?limit=500` answered 200 with 500 distinct commit ids in every session
  except D2 (404, above). Hash chains were not recomputed.

## The first three bottlenecks

### 1. Concurrent writers collide on the branch head and the loser is dropped (data loss)

Evidence: table above; server log `job failed ... head moved` and `attempts=2` lines (counted as
dead-lettered), 0 lost with one writer, 165 of 251 lost with 8.

Mechanism and code:
- A write is a job whose commit is pinned to the head it read (`crates/graph/src/graph.rs`, around
  lines 318 and 364, `Store(HeadMoved)`; in memory `crates/store/src/memory.rs` around line 380).
  Every saved fact also triggers pack, belief and conflict work that commits on the same `main`
  (about 10 model calls and a number of commits per fact), so jobs for one tenant constantly
  invalidate each other.
- `crates/worker/src/worker.rs` `run_once` puts a failed job at the back of the queue at once
  (`crates/worker/src/queue.rs` `failed`), with no delay, and after `MAX_ATTEMPTS = 3`
  (`queue.rs` line 22) it is dead and nothing retries it (the in-memory queue keeps it only in a
  list; the Postgres queue has state `dead`). The `200 saved` answer was already sent.
- Every write request starts its own drain: `crates/api/src/routes.rs` `settle` (line 42) and
  `spawn_worker` (line 52) run `Worker::run_until_idle` per request, so 64 clients mean 64
  drainers racing on one tenant. The periodic drain (`serve.rs` `spawn_drain`) is a second.
- The persistent server has a per-tenant writer mutex (`backends/omnigraph/src/lib.rs` lines 99 and
  229) but still lost 6 of 150 at 2 writers: the mutex covers the commit, not the read-modify-write.

Cost to lift: small to medium. One drainer per tenant (or a per-tenant job lane), retry with
backoff and jitter, `MAX_ATTEMPTS` much higher or unlimited for `head moved`, a dead-letter
that is visible and requeueable; and fewer commits per fact (batch pack and belief work). A test
that fails today: 8 writers, read back everything acknowledged.

### 2. The in-memory store copies the whole graph on every commit, under one global lock

Evidence: RSS above (quadratic), 3.5 GB at 200 facts, process killed by the machine's memory limit
twice at 150 to 250 facts while seeding, and search/read CPU capped near one core.

Code: `crates/store/src/memory.rs` line 275 (`inner: Arc<Mutex<HashMap<TenantId, Graph>>>`, one
mutex for every tenant) and line 387 (`let mut snap = (*g.rec(&head)?.snap).clone();` then
`apply`), with one `Arc<Snapshot>` kept per commit (`CommitRec.snap`, line 24). A fact is many
commits, so memory is commits times graph size. `search_text` (line 572) tokenises every node on
every query inside that lock. This is the development store (`ko-server`), but it is the only
server a deployment without the Omnigraph backend can run, and HANDOFF treats the persistent
server as the product: the persistent server's `search_text`
(`backends/omnigraph/src/lib.rs` line 990) also loads a snapshot and scans every node per query
(`load_snapshot`), the same O(records) cost per search; its debug-build search was 51 to 62/s.

Cost to lift: for the in-memory store, structural sharing (persistent maps) or deltas per commit
instead of a snapshot per commit: medium. For both stores, a real text index (the semantic index
exists but is not used for `/v1/search`): medium.

### 3. Reads and asks serialise on one core, and the model path has a hard concurrency cap

Evidence: search, open and list-files saturate at 500 to 900 per second from 8 clients on, CPU
about 100 to 120 percent of 4 cores, latency linear in clients; ask 15 to 35 per second;
with 1 s model latency the stub's peak in-flight was exactly 8 and no ask completed in 25 s at 64
or more clients.

Code: the global store mutex above (every read takes it; `with` in `memory.rs`); per-ask work is
heavy (router, retrieval, answer, conflict check, pack load); the model limiter
`crates/models/src/resilient.rs` `shared_limiter` (line 349), default 8 (`ResiliencePolicy`,
line 50), and `KO_MODEL_MAX_CONCURRENCY` is capped at 32 (DEPLOY.md section 6). One shared limiter
per provider and model serves all tenants' interactive asks and all background jobs (extraction,
summaries, conflicts), so a burst of writes starves asks and the reverse.

Cost to lift: reads, same as 2 (a lock-free snapshot read path would let 4 cores serve reads,
medium); model, separate queues for interactive and background work, a raised cap (small), and
the provider's own limits, see below.

### Also seen (named, not ranked)

- **`/auth/*` is limited to 60 requests per minute per peer address** (`crates/api/src/signin.rs`
  lines 51 and 296; proxies are not trusted). Behind one ingress every employee shares that
  address: a morning sign-in rush of a few hundred people is refused with 429 for minutes. My
  harness signed people in from separate loopback source addresses to avoid it. Cheap to fix
  (trusted forwarded-for, per-person key).
- **Concurrent first sign-ins fail** (`token_unknown_key`) until the first JWKS fetch has
  happened: 16 simultaneous first sign-ins on a cold server were refused; one sign-in first fixes
  it.
- **Upload scans every file for the storage quota**: `crates/api/src/files.rs` `stored_bytes` (line
  211) lists all items on every upload, O(files). Read from code; not isolated in a measurement
  (418 uploads in 8 s on a near-empty server, so no growth was visible).
- **Sessions** are one Postgres lookup per cookie request: invisible next to the store limits
  (about 15 percent at most, session A against C).
- **One open interview per person** (409), so 8 clients on 8 people lose 394 attempts in 8 s: a
  property of the model, not a bug.
- Request that is quadratic in records: `search` and `ask` retrieval (full scan per query, above);
  the same scan sits under `/v1/files` listing and the node open path only through the store lock.

## Correctness under load

- **Lost writes**: yes, see bottleneck 1. Counts are of acknowledged writes not readable after
  the queue went idle (waiting up to 30 to 60 s, plus a second try). My matcher uses substring
  matching on an unterminated token for broad results, and the first runs used tokens that were
  prefixes of each other; the search lookup itself is by whole word, so the lost counts are, if
  anything, slightly low.
- **Private items**: no cross-person leak. For every acknowledged chat write: a second person
  could read the non-confidential ones and could not find the confidential ones by token; broad
  searches by five people for common words showed none of the confidential tokens; another
  person's personal file and private thread were 404. Checked on 2,282 acknowledged writes. The
  tool first reported 15 "leaks" in session W0: a false alarm from token prefixes (`...x0x8` inside
  `...x0x80`); fixed (tokens now end in `z`) and re-run with 60 writes, 10 of them confidential:
  none. Under load the per-person view held; what was not tested is the label path for people
  with `lead` clearance, and nobody except the author and the admin could be created without
  SCIM or sign-in.
- **Ledger**: readable and distinct after every in-memory session; chain hashes not recomputed;
  the persistent server's ledger became unreadable (404) in D2.
- **Other**: interview answers: 259 of 261 acknowledged interviews never stored their claim
  (extraction work failed 261 times under 8 writers); ratings: 2 of 94 turns do not show the last
  rating written (409 conflicts on the same turn, 17).

## What one machine could not show

- Sizes: 1,000, 10,000, 100,000 records, and the O(records) costs in numbers. Release persistent
  server, the 404 state, object storage, several processes, a real provider's latency and
  limits, a real identity provider's rate, browsers (SSE streams were read in full by the
  generator, not by a UI), the effect of 1,024 distinct people (128 at most were signed in).
- Absolute numbers: four shared cores, other builds running. The ratios and the failure counts are
  the result; do not quote the throughputs as capacity.

## What "thousands of employees reading and writing one workspace in parallel" needs, in order

1. **Within one process** (no new infrastructure).
   a. Fix lost writes (bottleneck 1): single drainer per tenant, backoff, no silent death,
   dead-letter visible, fewer commits per fact. Nothing else matters until acknowledged means
   stored. Add the 8-writer read-back as a CI test.
   b. Make commits cheap and reads lock-free: structural sharing in the in-memory store; for the
   persistent store keep a loaded snapshot per head instead of loading it per query; an inverted
   index for `/v1/search`, the semantic index for `ask`. Target: reads that use all cores.
   c. Queue and model: separate interactive and background lanes; raise the cap past 32 where the
   provider allows; fair share per person; per-person rate limits.
   d. Sign-in: per-person rate key, warm the key cache.
   e. Batch the write pipeline: one pack and belief refresh per batch of facts, not per fact
   (about 10 model calls per fact today).
2. **Read replicas.** The graph, files and index belong to one process (HANDOFF). A reader needs
   the tenant's graph from shared storage (the Omnigraph backend on S3 with read-only handles, or a
   follower of the commit log), a head pointer to refresh from, and a rule that jobs run only on
   the writer (spec 0075 already lets a process take jobs only for tenants whose graph it holds).
   Reads (search, open, ask retrieval) are about 90 percent of traffic and scale out; sessions,
   tickets and the queue are already in Postgres. Staleness is bounded by the head refresh interval
   and has to be shown to users ("your save is visible in N seconds").
3. **Splitting or sharding a tenant.** One tenant has one linear commit history on `main` with a
   hash chain, one ledger and one writer. Beyond what one writer commits per second (tens of
   facts per second at best here, before the fixes), split writes by area: separate graphs per
   scope or team with their own ledgers and a federated read (search and ask across shards, a
   routing key in the write), or branches merged on a schedule. The cost is cross-shard
   conflicts, cross-shard erasure (ADR 0014 purges by rebuilding a tenant's graph, which is
   already a full rewrite), and the ledger's meaning. Do it only after 1 and 2 show a writer, not
   the store, is the limit.
4. **Model provider limits, whatever the storage.** One saved fact is about 10 model calls and an
   ask at least 2 plus summaries. Thousands of people each asking once every 5 minutes is about 10
   asks per second, 20 to 40 calls per second; at 3 to 10 s per call that is 60 to 400 in flight,
   against a cap of 32 per provider and model and a provider allowance in requests and tokens per
   minute that is a per-account limit (the limiter halves its concurrency on "rate limit reached"
   and recovers, which under sustained load means it stays low). A burst of writes (an import, a
   Monday morning of chat saves) competes with asks in the same limiter. So: several provider keys
   or deployments behind the limiter, caching of router and answer for repeated questions, fewer
   calls per fact (batching), smaller prompts, a priority for interactive asks, and a published
   expectation of asks per second per workspace. With the 1 s stub the same system tops out at
   about 4 asks per second at the default cap; with a real 5 s model about 1.6 calls per second
   per 8 slots, under one ask per second, per provider key.

## Files

`scripts/load/` (harness, stub, plans, raw results). Not committed by me. Removed after the runs:
`/var/tmp/ko-load.*` (data, binaries, my Postgres cluster on 39450). Nothing of mine is left
running or on disk outside `scripts/load/` and this file. The release `ko-server` remains in the
shared `target/release/`.
