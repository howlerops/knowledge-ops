# Handoff: state of the build and what the next session should do first

Rewritten by the lead on 2026-12-03, after spec 0055; brought up to date after spec 0068. Read `AGENTS.md`, `docs/PLAN.md`,
`docs/ADLC.md` and `docs/LEDGER.md` for the rest.

## First task: evaluate the product's default model

The default model is Claude `claude-fable-5-2` (ADR 0009) and **it has never been run**. No
Anthropic key can be used from the session that built this: the platform never attaches a
saved secret to requests to Anthropic's hosts. Every real-model result so far is on OpenAI
and Z.ai models.

In a session whose environment has `ANTHROPIC_API_KEY` set as an environment variable:

    cargo build -p ko-api --bin ko-server
    python3 evals/bench.py --server-bin target/debug/ko-server --label anthropic \
        --model claude-fable-5-2 --runs 3 -- KO_PROVIDER=anthropic
    python3 evals/compare.py          # rewrites evals/MODELS.md and evals/summary.json

A full run is 12 scenarios and 163 checks in one tenant; it takes about 7 minutes on a small
model and 22 to 28 on a large one (three runs of a large model fit one two-hour background
task). Copy the server binary out of `target/` first if agents are building.

Then read the failures in `evals/MODELS.md`. A check that fails in one run and passes in
another is a weakness to fix, not noise. Before trusting any failure, read its `detail` in
the result file, and before changing code, capture the model requests: three times a
scripted test passed while real models failed, because the scripted model did not have the
shape of the real one (`evals/results/superseded/README.md`).

## What works, and how it was verified

| Area | Verified by |
|---|---|
| Engine (ledger, branches, merge, policy, beliefs, conflicts, packs, ingest, interviews, answering, chat with memory, uploaded files, erasure, hybrid retrieval) | `./scripts/check.sh`: 1,039 Rust tests with scripted models, three end-to-end demos over HTTP |
| Real models through the whole pipeline | `evals/`: 163 checks in 12 scenarios; see `evals/MODELS.md`. glm-5.4 (thinking off) on the build after 0081: 163, 160 and 163 of 163 (the three misses were the model's: one claim stored under the wrong company, one claim not extracted from a German message); on the 0073 build: 163 of 163 three times. On the 0059 build: gpt-5.4-mini 162 of 164, 162 of 163, 163; gpt-6.2-astra one run, 163 of 163, before the OpenAI account ran out of credit (all three of its runs were green on the 0058 build) |
| Persistent storage | `backends/omnigraph`: store conformance cases; `restart_keeps_knowledge` |
| Web UI | `node apps/ui/tests/run.mjs` (97 tests, mock API) and `run-real.mjs` (27 tests, real server, scripted model); screenshots in `apps/ui/docs/` |
| Real UI + real server + real model in a browser | Done once by hand on 2026-12-02 (`apps/ui/docs/live-flagship-*.png`), before most of the current screens existed |
| Agent lifecycle tooling | `scripts/adlc`, 65 Python tests; Herdr adapter verified against a real Herdr 0.9.5 |

## Not verified: do not describe these as working

- **Claude**, as above.
- **Several replicas.** Two real `ko-server` processes on one Postgres share cookie
  sessions, one-time download links and the job queue (spec 0070). A process only takes
  jobs of tenants whose graph it holds, so a second process or a rolling restart cannot
  dead-letter another's work, and queued work drains on a timer (spec 0075). Tenant graphs
  are still **not** shared: each tenant's graph, files and index belong to one process.
  Keep `replicas: 1`.
- **The persistent image and the Kubernetes manifests.** `Dockerfile.server` was built and
  run once (2026-12-03, 33 of 33 core checks from the container). Both images are now built by CI
  from the pinned base images on every pull request that touches them
  (`.github/workflows/images.yml`), started read-only as the non-root user and seen
  healthy; the persistent one also after a restart on its volume. Neither CI-built image
  has been through the evals (that needs the `KO_EVAL_API_KEY` secret and a manual run),
  and the chart is installed on a kind cluster in the same CI job (spec 0081): default pod
  security, NetworkPolicy, Ingress object and PodDisruptionBudget, vault on; the pod answers,
  refuses a request without the token, and a deleted pod comes back with a write made before.
  The job then upgrades the release to a second image tag and moves the control plane to
  a Postgres inside the cluster behind the chart's NetworkPolicy (spec 0084). That is one
  node on a CI runner: no ingress controller or certificate, no cloud volume class, no
  managed Postgres, no sign-in and no bucket inside the cluster. `dockerd`
  starts in the build container with `--iptables=false --bridge=none --storage-driver=vfs`;
  builds need `--network host` and base images that trust the build proxy.
- **OIDC sign-in against other providers, and SCIM against any.** Sign-in now passes against
  a real Dex (local password connector) through the built UI in Chromium
  (`scripts/real/oidc.sh`, spec 0079): sign in, authenticated call, reload, sign out, wrong
  password, refused email domain; and since spec 0083 over https with a private CA
  (`SSL_CERT_FILE`), a first sign-in that creates a member, deactivation through SCIM
  refusing the next sign-in, a rotated signing key, and a session across a server restart
  with and without Postgres. Not run: Keycloak, Okta, Entra, Google; a real SCIM client
  (the script calls the SCIM routes itself); the server itself behind TLS.
- **Tenant models through a proxy, in part.** `scripts/real/egress.sh` (spec 0080) passes
  through the build machine's real forward proxy: proxy mode end to end, direct mode
  skipping the proxy, `NO_PROXY` hosts dialled directly. Not run: a proxy whose log can be
  read (to see the `CONNECT` line) and a proxy that refuses private destinations.
- **Slack surface against Slack.** Signature checks, events and file handling are tested
  with recorded shapes. One bot token serves all tenants.
- **Speech providers through the voice endpoint.** Voice is file upload only (the UI
  framework has no microphone); playback is limited to five seconds.
- **Embeddings provider at scale.** Hybrid retrieval is tested with a deterministic index.
- **Connectors against live services** (Slack, Notion, Google Drive, Jira, Linear, GitHub):
  in-process mocks only.
- **PDF extraction on real-world files**; images and scanned PDFs give no text (no OCR).
- **The agent-host runner on a real host.**
- **`ko-server-omnigraph` on AWS S3 or Cloudflare R2.** It now runs on a bucket
  (`KO_GRAPH_ROOT=s3://bucket/prefix`, spec 0078) and `scripts/real/s3.sh` passes against a
  real S3 server, Garage v1.0.1: store, restart, erase, purge, and a byte scan of every
  object in the bucket that finds none of the erased text. Garage does not enforce
  `If-None-Match` or `If-Match`, so the purge's pointer swap is unprotected there: the
  purge refuses to run on such a server unless `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1` (one
  server process per bucket). The purge is also run in CI (`.github/workflows/s3.yml`,
  spec 0087) against a server that does enforce both conditions: LocalStack 4, an S3
  emulator, because the MinIO images could not be pulled. That run found that two purgers
  of one tenant collided and that a loser's clean-up could delete the winner's generation;
  spec 0088 gives every attempt its own name and one guarded delete. AWS S3 and R2
  themselves were not used (no account). Several server processes on one bucket remain
  unsupported.
  Reads on the bucket took four to six seconds each until spec 0086 (about 15 ms now, by
  caching inside the backend; 33 of 33 core eval checks pass on the persistent server
  with that cache). Not measured: a workspace large enough to exceed the cache limits.

## Known gaps (none are hidden behind passing tests)

- **The OpenAI account used for evaluation has no credit left** (2026-12-03 15:40 UTC).
  OpenAI runs fail until credit is added; Z.ai still works.
- **glm-5.4 is slow when it reasons.** Its reasoning tokens count against the output limit,
  which is what cut extraction output at 8,000 tokens. Interview replies are now queued
  work (ADR 0013, spec 0062) and a cut extraction is split and retried (spec 0060), so
  neither loses data. `KO_MODEL_THINKING=off` makes a run about 15 minutes instead of 25;
  on that setting the build with spec 0073 scored 163 of 163 in three runs (the build with
  0063 had scored 161, 159 and 163; those failures did not recur). The build after
  0081 scored 163, 160 and 163: in the middle run a claim about one company was stored
  under another's name and a German claim was missed.
- **Open eval faults after 0059**: on gpt-5.4-mini three of fifteen customers were once
  missing after one long reply; on gpt-5.4-mini the third side of a three-way
  disagreement was once left out of the conflict and could not be reproduced in 30 runs;
  an opinion is sometimes recorded as a fact; a follow-up question is sometimes rewritten
  without its subject. A message that mixes a fact about the person with a question is not
  remembered. A question asking for a definition is always "not answerable from the
  records", which is safe and blunt.
- **Erasure in raw storage (ADR 0014).** Erased text is unreadable at once and is purged
  from stored history by a job after the erasure (in-memory store: spec 0066; Omnigraph on
  local disk: spec 0067, by rebuilding the tenant's graph, so a purge costs a full rewrite
  and a second copy on disk for a moment; Omnigraph on object storage: spec 0074, the same rebuild under a new prefix with a
  conditional pointer write, tested on the engine's in-memory bucket and, since spec 0078,
  on a real S3 server (Garage) that does not enforce the condition; never on AWS S3 or R2). Since spec 0068 every
  erase path is purged (source, person, file, and an item deleted at a connector's source,
  which is now a real erasure; since specs 0069 and 0072 erasing a person also blanks their own chat
  turns, memories, Slack turns, capture proposals, feedback, skill runs, typed resolution
  notes and the interviewer's side of their interviews), the worker retries a purge left pending over an hour, and
  admins see each erasure's state under Settings and at `GET /v1/admin/erasures`. Text can
  still remain in: backups (operators must keep retention within `KO_ERASURE_PURGE_DAYS`;
  nothing enforces it); chat answers that quoted an attached file that was later erased on its own;
  other people's text that quotes the person; Slack turns kept before spec 0069 (no asker recorded; they age out in
  14 days) the bot's replies posted before spec 0077 and the person's own Slack messages (later
  replies are deleted in Slack on erasure, and a refusal is reported and retried); the title and address of a connector document deleted
  at its source; claims from connector chunks replaced by an update; and a merge made between an erasure and
  its purge. A rewritten commit keeps its id but the id no longer verifies as a hash.
- **Large tenants (ADR 0016, accepted; Postgres is to become the default store).** The
  owner decided Postgres becomes the default store, not a tier, once it is ready (the
  ordered list is in ADR 0016). Built: `ko-store-pg` (0118, open crate), and `ko-server`
  chooses it with `KO_STORE=postgres` (0121; the default is still `memory`). The bucket
  store keeps its fixes (0113 wedge) and reductions (0117: a fresh commit is 25 requests,
  was 56; reads on a handle that has written refresh the manifest, except while a write
  of the same process is in flight). Interactive writes retry `head_moved` (0114).
  Measured on Postgres (spike 0122): 12 to 15 saves per second at 8 writers on an empty
  graph (target 50), 0 at 256 writers, about 2 per second at 8,499 records; nothing lost,
  nothing leaked. The limits are above the store: every write transaction loads every
  Source (`ko-graph` `Tx::start_at`), one branch head per tenant, and the worker starved
  under write load and held by the model limiter. The first is fixed in `ko-graph` (0123:
  a write transaction reads a cited source by id at commit, so `UnknownSource` now comes
  from `commit`); it was checked by counting store calls, not rerun under load, and read
  paths still list whole types (`View::nodes_of_type`). Rerun after it (spike 0124, 7,999
  records): a save is acknowledged in 0.04 to 0.10 s (was 0.71 s) and 8 writers get 11
  acknowledgements per second (was 2), but a save still takes 9 s to be stored and the
  median time to readable is 132 s at 8 writers, because the worker drains about 2 jobs
  per second. Built since, checked by counted store calls and not rerun under load: the
  pack staleness check without a whole-graph diff (0125), the scope table carried over a
  commit of the same process (0126), ingest reading claims by subject and scopes by id
  (0127), `Store::nodes_by_prop` with a GIN index on Postgres (0128; the bucket store
  filters a listing), and its callers: packs for a node or goal (0129), claims by subject
  in the ingest (0130), conflict detection and the sweep (0131), belief evidence (0132).
- **0133 (load rerun) found those fixes were not in effect in the server**: `ScrubbingStore`
  (`crates/api/src/main.rs`) left `Store::nodes_by_prop` to the trait default, so every
  call listed a whole type. Fixed in 0134 (`tests/store_wrapper_forwards.rs` guards it).
  0133's worker rates (1.4 to 2.6 jobs/s at 2,498 records) therefore do not measure 0125
  to 0132. Also found: `work_state` reads the whole job queue on every save (0136), and an
  ask makes 1,430 SQL transactions at 7,066 records (node-by-node reads and
  authorisation; `best_pack` lists every Pack). The rerun is 0135.
- **0135 (rerun with 0134 and 0136 in place):** time to `stored` 0.32 / 0.78 / 1.04 /
  1.67 s and worker 13.4 / 6.6 / 4.7 / 3.0 jobs per second at 1,000 / 3,625 / 5,998 /
  9,998 records; 27 to 30 saves accepted per second; readable p50 105 s at 9,998. Still
  growing with the tenant. On top: `search_text` in conflict detection (any shared word
  matches, `crates/store-pg/src/sql.rs` `SEARCH`), the Claim listing in
  `PackBuilder::select_with_conflicts`, and asks reading node by node.
- **0137:** `Store::nodes_by_prop_path` (nested property, same Postgres index); a pack
  for a node no longer lists Claim. Next: text search options measured (spike 0138),
  ask reads (0139), then a load rerun.
- **0138 (spike):** today's text search takes about 2.6 s per whole-statement query at
  500,000 claims; no candidate that keeps "any shared word matches" meets 300 ms on
  varied text. ADR 0016 item 6 is open (what conflict detection sends to search; a
  bounded cost for the product's search). Nothing is built for it yet.
- **0139, 0140:** an ask no longer lists conflicts, memories, questions or packs
  (`View::nodes_by_prop*`, a per-view memo); `best_pack` and `stale_after` read packs by
  target. `crates/chat/tests/ask_reads.rs` asserts an ask makes the same store calls at
  20 and 2,000 unrelated records. Left: Tenant and Type packs list Claim and Conflict;
  `View::search` reads each hit before the permission check. Load rerun: 0141.
- **Search index (ADR 0017, 0142, 0143):** the owner chose the most performant search
  whatever the refactor. `ko-index` has a tantivy text index (BM25 top-k, one per tenant,
  derived from the graph, terms only); 500,000 claims: p95 18 ms for a whole-statement
  query (the store's search: about 2.6 s). `ko_graph::TextSearch` is the seam,
  `ko_worker::TextIndexing` the implementation; `View::search` and conflict detection use
  it for views opened at `main`; erasure purges it; `KO_INDEX_DIR` puts it on disk.
  `Store::search_text` remains for branches and pinned commits. Open: the real-model evals
  after the ranking change (0144), the load rerun (0145), conflict detection's name match
  now sees only the top 96 whole-word candidates, the clear-and-rebuild path after an
  incomplete purge has no test, one API test runs with the index off.
- **0141:** at 9,999 records the worker did 4.5 jobs per second and an ask took 0.47 s;
  a new tenant has no table statistics for its first minute, so Postgres does not use the
  property index until autovacuum analyses (not fixed).
- **Lesson for specs:** a trait method with a default body is silently skipped by any
  wrapper that does not forward it. Check the wrappers (`grep "impl Store for"`,
  `"impl JobQueue for"`) when adding one, and measure on the real server, not only by
  counting calls on the in-memory store.
  Still listing a whole type: every Claim for a node pack (the object is nested) and for
  tenant and type packs; every Pack in `best_pack` (each ask) and `stale_after`; people,
  entities, topics and questions in the ingest (matches fold case and compare all
  names); every Claim in conflict detection when the subject has a name (substring over
  statements). Not
  built: the single branch head and the worker's model limiter;
  fast search, whole-type listing, diff and merge at size on Postgres; Helm values for
  `KO_STORE`; one tick or repair across several processes (it can queue twice); a store
  field on `/healthz`; moving a tenant between stores. Open questions: one partition per
  tenant does not suit tens of thousands of small tenants; MemoryStore and the bucket
  store disagree on purge at kept commits; erased text stays in WAL, backups and replicas
  until the operator removes it. Not fixed: 409 after retries on conflict resolution,
  ontology proposals, file share, labels and erase, MCP, Slack and admin erasure routes;
  an ask can answer 200 and end its stream in `head_moved`; summaries are dropped on a
  store error; an interview start that loses races repeats its model call; memory grows
  0.14 MB per record, unexplained. Never measured: 10,000 or more records at the API,
  5,000 people, a real model at size, purge on a real bucket.
- **Local code mods (ADR 0015 decisions of 2026-12-06).** Built: the tenant switch and
  the loaded-mods record in `ko-api` (0119), the mod contract and capability gate in
  `apps/ui/src/mods` (0120; 38 tests pass). Not run: the TSX screens and
  `tests/mods/ui.test.mjs` (the nsh CLI is not on the build machine), so
  `STUB_EXAMPLE_MODS` is off. Not built: the client's report of loaded mods, the network
  relay, the native engine, app home and data mods.
- **Dev access, customisation, Fly (ADR 0015; specs 0097 to 0104).** Built and tested
  offline: the dev flag and change requests, the CI workflow and its scripts, the signed
  result callback and the canary cookie, customisation items with scopes, the Customise
  screen, graceful shutdown and exit when idle, the scheduled tick. Never run: the
  `dev-request` workflow on GitHub (it needs the owner's agent command and key, and to be
  on the default branch); a canary bundle built by CI (the workflow neither signs the
  callback nor uploads a bundle yet); anything on Fly (`deploy/fly/` is unverified, and
  lacks the newer variables); the UI's real-server suite for these screens. Change requests
  are kept in memory and are lost on restart. Shared code mods and local code mods
  (spike 0102) are designed, not built.
- **Pause** is a flag, not a kernel status.
- **A label the uploader is not cleared for is refused at upload** (the policy has no
  exception for authorship).
- **A tenant-supplied model URL is dialled at the address that was checked** (spec 0071), so
  the DNS rebinding gap is closed for chat models. Those calls do not use `HTTPS_PROXY`
  (a proxy would look the name up again). Where a proxy is the only way out, the operator
  sets `KO_TENANT_MODEL_EGRESS=proxy` (spec 0076): the address check still runs, but the
  proxy resolves the name again, so the proxy itself must refuse private and link-local
  destinations. No call has been made end to end through a real proxy. Redirects are refused. Embeddings and speech URLs
  are platform settings and are not guarded this way.
- **Merge, diff and search on the Omnigraph backend load whole snapshots.**
- **Memory content rules** are a keyword filter and a prompt; deliberately blunt.
- **`scripts/adlc lane`** compares against the default branch, so on this long-lived branch
  pass `--base <commit>` or `--owned-only`.
- **UI toolchain**: nsh was built from source into scratch space. A new session must
  rebuild it following `docs/adr/0008-ui-build-notes.md` before it can change the UI.
  No drag and drop, no save-file dialog, no microphone.
- **Disk**: build with `CARGO_INCREMENTAL=0`; see the ledger log for what to delete.
- **0145:** with the index on disk the store's text search is gone from Postgres, but
  saves were accepted at 2 to 5 a second (31 before): the index caught up through
  `Store::diff` (two whole-tenant loads) and was updated inside each save. Fix: 0146.
  Lesson: a derived index must be brought up to date from what changed, and off the
  write path; measure the write path after adding anything to it.
- **0146, 0147:** the index catches up from the log and off the save path. At 10,000
  records: 27 to 32 saves a second accepted, worker 13 jobs a second (4.5 before the
  index), ask 0.37 s. Next: by-property plan and type listings in the worker, batch node
  reads (0148), the 30 a second save ceiling.
- **0148 to 0151:** batch node reads, the by-property statement and pack updates halved
  the SQL per save but did not move the worker (12 jobs a second at 10,000): it runs one
  job at a time per tenant. Save-only writers reach 98 a second; past 16 writers the
  branch-head row lock is the limit. Lesson: find what sets the rate before making
  statements cheaper.
- **0153:** more lanes per tenant measured and turned down. 2 lanes give 1.24 times, 4
  give 1.15, 8 lose; reruns after a lost head race eat the gain, and four correctness
  changes would be needed first (ADR 0016). One lane uses 0.6 of a core and 0.7 of a
  database core: the next gain is inside one job (commits per group, round trips,
  rerun of the lost step only), not beside it. The prototype is
  `spikes/0153-worker-lanes/lanes.patch`.
- **0154:** one job waits on about 3,570 small statements a group, a third of them exact
  repeats and 60% per-claim conflict reads; commits are 1%. Remembering repeats within
  a job gave 1.4 times, with one pack commit 1.63 times (prototype,
  `spikes/0154-job-time/proto.patch`). Batching the conflict reads as `@> ANY` was
  slower: do not retry that shape. The target is saves, two jobs each.
- **0155 to 0159:** per-job read memory, conflicts read once, typed by-property index,
  one commit per pack refresh. Held backlog 136 s to 100 s; statements per save 292 to
  134. 0157 made the common by-property read about 1.9 times dearer per call (cause not
  found; 0160). With a 0.2 s model the same backlog takes 490 s and the wait is model
  calls made one at a time, not the database: measure with latency before tuning SQL
  further.
- **0160 to 0163:** backlog 100 s to 61 s at latency 0, 490 s to 325 s at 0.2 s. A cache
  that "lives in the builder" lives for one job: `Runtime::tenant` builds the tenant's
  engines per job (found by measuring, not by the unit tests, which use one engine).
  Check lifetimes against the worker, not against the crate's own tests.
- **0164 to 0166:** packs on a delay and kept sets that last: backlog 61 s to 28 to 31 s
  (claims stored) at latency 0, 325 s to 222 s at 0.2 s. Two things only a live row
  showed: the pack refresh waits behind the whole queue, so the 60 s bound fails when
  the worker is behind (0168), and the text index is rebuilt whole again and again
  while writers are active (0167). A held backlog is a clean number and hides what
  concurrent writers do; run a live keep-up row with every change.
- **0167 to 0169:** the text index is no longer rebuilt whole under writers (0167) and a
  due pack refresh is the tenant's next job (0168). Spike 0169: the worker keeps up only to
  about 1.8 saves a second live, because the refresh loses the head race to the saves and
  holds the lane 90 to 97 s; the 60 second pack bound is not kept. Spec 0170 is the fix.
- **0170, 0171:** a pack refresh no longer starts over when saves land during it (0170).
  Spike 0171: the worker keeps up to 10 saves a second live (was 1.8) and the 60 second pack
  bound holds to that rate, with an instant stub model. Next limit: ingest jobs lose the head
  to the API's save commits and redo their work (spec 0172). No live row at 0.2 s yet.
- **0172 to 0174:** an ingest job keeps its work when a save lands during it (0172); the
  purge tests are no longer flaky (0173). Spike 0174: the worker keeps up to 25 saves a second
  live with an instant model and about 10 at 0.2 s; in mixed chat load thread summaries and
  new threads still force reruns (spec 0176). Found by 0173, spec 0175: `migrate` can deadlock
  with a concurrent commit.
- **0175 to 0177:** `migrate` takes no table lock on a complete schema and commits retry a
  deadlock (0175); thread summaries and new thread scopes no longer force ingest reruns, and
  a group's conflict checks go out together (0176). Spike 0177: the reruns are gone in mixed
  load; the 60 second pack bound fails at 0.2 s because the request-time drains lack the pass
  clock (spec 0178); raising `KO_MODEL_MAX_CONCURRENCY` cuts detection rounds but does not
  make one lane keep up. Every timing in 0177 was about twice 0174's; spike 0178 showed that
  is the container (old and new binaries are equal in one session, 59.9 and 60.4 ms a save),
  so **timings from different sessions differ by up to 2.2 times: always run a control row on
  a known binary.** Two processes cannot share a text-index directory.
- **0179:** every worker the server builds has the pass clock (one constructor,
  `routes::server_worker`), so a pack refresh that falls due during a request-started pass is
  leased next. Measured only as a local patch in spike 0177 (bound held at 7.5 saves a second,
  one run); not re-measured after landing.
- **0180 (ADR 0019, proposed):** a pack refresh no longer takes the tenant's lane: it is
  leased and run while ingest and Remember jobs run, one refresh a tenant at a time; `Settle`
  and `PurgeErased` exclude it both ways (in SQL on Postgres, so across processes); a
  pack-only commit is harmless to the re-pin rule. Not measured yet (spike 0181). A connector
  `Sync` erases inside its run and is not on the erasure list (its `Settle` is).
- **0181 (spike):** with 0179 and 0180 the worker keeps up at 7.5 saves a second with a
  0.2 s model where the build before did not, and the 60 second pack bound holds there; 10 a
  second is the knee. **Bug found (both builds): an erase is refused with 409 for as long as
  saves keep landing, after its key is already shredded, so claims from the erased source
  stay active and cited (spec 0182).** `PurgeErased` holds the lane 80 to 93 s.
- **0182:** an erase commits again at the new head until it lands (bound 256), without
  reading again when the commits in between touched nothing it read; a repeated call finishes
  a half-done erase. Not yet measured under live load. Still open: a late ingest can add an
  active claim from an already erased source; a source saved during a person's erase survives
  until the next call; `record_principal_reads` in `ko-graph` mirrors `Graph::principal` by
  hand and must be kept in step.
- **Deployed on Fly (2026-12-09):** `https://knowledge-ops.fly.dev`, app `knowledge-ops`, one
  Machine in `iad`, Postgres store, web UI built in the `deploy-fly` workflow with nsh 0.8.0.
  A deploy is a commit that changes `deploy/fly/deploy-request`. See `docs/DEPLOY-FLY.md`.
- **0183:** the Files screen's filters (search as you type; Where, Type, Added, Status, Sort
  pills; count and chips; filters in the URL) and `GET /v1/files` `type`, `since`, `until`,
  `status`, `sort`, `total`. Filtering is in memory over every file the caller can read. On a
  phone the upload card still pushes the filters below the first screen. nsh for local UI
  builds is at `/var/tmp/nsh-0.8.0/src/target/release/nsh` (tag `v0.8.0` is commit `9a8afff`;
  ADR 0008 says `01948fb`, unchecked). One UI mock test fails before and after
  (`ui_customise_edit_previews_before_saving_and_reverts_to_the_last_saved`).
- **0184:** `scripts/seed/seed.py` and `scripts/seed/acme/` seed a demo company, Acme Inc.
  (`docs/SEED.md`). Found on a real-model sample: the planted SLA contradiction (99.9 against
  99.95 percent) was not detected and an ask about uptime gave one figure without the other.
- **0185:** `PATCH /v1/tenant` `{"name"}` (admin; 422 `invalid_name`; audit entry
  `tenant_rename`) and `TenantRegistry::set_name` on the memory, file and Postgres registries.
  With `KO_DEV_TENANT_NAME` set, the server renames an existing dev tenant at start. Creation
  still does not validate names.
- **0186:** Files on a phone: the upload card is one row, Sort stays visible, the bar fades
  where it scrolls; a file with no readable text says so on its row (it matches no Status
  value); a "Workspace name" field in the admin settings.
- **0187:** a commit that derives from an erased source (tombstoned, or key shredded) is
  refused at the pinned head, and the ingest job finishes as done; `erase_person` lists again
  until nothing is left (16 rounds); one function yields the principal and its read set.
- **0188:** contradictions between differently named subjects were judged by the model and
  then dropped by the same-matter gate (25 of 37 verdicts in a partial real seed); they now
  get a second model check instead, and candidate selection reserves places for other
  subjects. An answer shows both values when the walk reached two sides of a conflict.
  Fixture of the 8 missed Acme pairs plus one: 8 of 9 with the real model (C13, expense
  approval $500 against $1,000, still missed in full runs). Not re-measured on a full seed.
  `docs/evals/0188-missed-contradictions.md`.
- **0189:** `erase_person` writes a `PersonErased` marker before erasing; a save by that
  person is refused in the graph (pinned on main) and by the API (403 `person_erased`); a
  write whose source was erased answers 409 `source_erased`; sign-in is refused. Existing
  sessions can still read and are not revoked. `Graph::restore_person` exists, no route calls
  it. Sources with no author, branches and raw store commits are not checked in the graph.
  The refusal is a `StoreError::Backend` with a fixed prefix, not a `GraphError` variant
  (`ko-worker` lists the variants exhaustively).
- **0190:** the purge after an erase read history by walking every commit; it now asks the
  store for the versions (`node_versions`, `node_versions_mentioning`, `edges_to_ever`;
  Postgres implements them, Omnigraph and Slate declare the gap and fall back to the walk).
  One session, 3,000 records: lane hold 17.7 to 21.9 s before, 1.6 to 2.7 s after. Still
  growing with the tenant: the `VACUUM FULL` scrub (about 26 ms a MB, blocks the tenant) and
  one whole-log query in `plan_purge`. Not shown at 500,000 records.
  `docs/spikes/0190-purge-lane-time.md`.
- **0191:** the web UI's default look is Glass (light and dark; "Classic" and "Less
  transparency" are per device): glass sidebar with search, breadcrumb header, phone tab bar
  and collapsing title, command palette (Ctrl/Cmd+K), nsh Sheet, Menu, Tabs, Tree, DiffView,
  Plot, Toast, Progress, Avatar. Not used: SplitView/NavStack, DataTable. Files list and
  detail are not side by side. Blur is drawn on web, Windows, iOS, macOS and Android; Linux
  desktop gets the opaque tint. The old failing mock test was an app bug (Edit on a
  just-saved theme overwrote typing) and is fixed.
- 0192 to 0198 (2026-12-10 and 11), verified together (repo check, 1,354 database tests,
  Omnigraph conformance; UI mock 174, real 30):
  - 0192 contradiction checks run beside the lane (ADR 0020). One tenant's knee moved from
    13 to 17 acknowledged saves a second to 17 to 20 (stub model, one row a setting):
    `docs/spikes/0192-model-calls-off-the-lane.md`. Extraction's model call still holds the
    lane; that is the next step and needs extraction restructured.
  - 0193 the scrub after an erase copies the tenant's text beside the live partition and
    blocks only for the swap (12 to 28 ms at 3,000 and 30,000 records). A tenant too large
    to scrub in 3 s is recorded done only when the purge is re-queued (after an hour).
  - 0194 `GET /v1/files?q=&in=name|content|all`, filters answered from a catalog. The
    catalog and the content index are per process and in memory.
  - 0195 Files: two panes from 1,100 px, link to a file, names or contents search.
  - 0196 an erased person is refused on every request (403 `person_erased`); the erase
    revokes sessions and tokens (401 afterwards); the operator's dev identity cannot be
    erased through the API.
  - 0197 phone polish from the owner's screenshots: floating tab bar, the wash under
    Safari's toolbar (`apps/ui/host.js`), chips, top bar, language picker. Checked in
    Chromium only; needs the owner's iPhone.
  - 0198 Markdown is rendered wherever stored text is shown; block editor (nsh RichEditor)
    for memories, corrections, feedback, a person's view of a file, ontology transcripts.
    File text, capture text and ontology descriptions are read-only: no route saves them.
- 0199, 0201, 0202 (2026-12-11), verified together (repo check, 1,397 database tests with
  the two `by_prop_cost` flakes passing alone, Omnigraph conformance, UI mock 184):
  - 0199 admins can re-check saved statements for contradictions
    (`POST`/`GET /v1/conflicts/recheck`): batches of 8 as queue jobs, a ceiling on model
    calls (default 500), incremental after the first pass, `full` to repeat everything.
    Offline eval: 9 of 9 found in 439 calls (`docs/evals/0199-recheck.md`). It runs on the
    lane; an incremental pass does not see statements edited in place.
  - 0201 `GET /v1/conflicts` costs 21 store round trips at any size (1,929 before at 50),
    takes `limit`/`cursor`, and `?count=1` gives the open count. Conflicts with files
    attached still cost about 43 round trips each.
  - 0202 the Conflicts screen uses the count for the badge, pages the list, and has the
    re-check action for admins.
- 0200 (2026-12-11), measurement only, one run a row, stub model, stages grown by bulk copy
  of a 2,326-record template (`docs/spikes/0200-measure-at-500k.md`):
  - ADR 0016's save target is not met at any size. Saves stored within 60 s held only up to
    1.84 acked saves a second at 30,000 records and 1.40 at 100,000; not at 250,000 or
    500,000. Pack refresh takes 66 to 70% of lane time at 500,000.
  - Search and open p95 stay under 300 ms with no saves up to 250,000; beside saves at
    500,000 search p95 was 474 ms. No clean search measure at 500,000.
  - Start-up takes 40 minutes at 500,000, the text index rebuild 16 minutes, server memory
    10.4 GB, Files list 2.6 s, Files content search 100 s.
  - The erase at 500,000 did not return in 9.5 minutes and left no commit; not repeated.
  - Next, by effect: pack refresh incremental or off the lane; persisted text index and
    repair progress; index-backed Files list and content search.
- Not done from the open list: extraction's model call off the lane, a second ingest lane,
  routes to save file text, capture text and ontology descriptions, a persisted file
  catalog, the Postgres-default readiness list. ADR 0019 was accepted by the owner on
  2026-12-10.
- Known flake: `ko-store-pg` `by_prop_cost` buffer count (785 against 782), passes alone.
- 0203 to 0212 and 0210 (2026-12-11), verified together by a new lead session: repo check
  (`check.sh` steps, workspace tests 1,918 with no database), database tests on 13 crates
  (1,525 pass; the two `ko-store-pg` `by_prop_plans` cost tests fail under load when
  autovacuum has analysed `node_versions`, and pass alone), Omnigraph conformance, UI mock 255
  and real 34 on GitHub Actions (workflow `ui`, see below). Chromium only: nothing here was
  seen on an iPhone.
  - 0203 text measured as the DOM draws it (`host.js`), overflow check on every screen.
  - 0204 the answer's voice in the compose prompt, `check_voice`.
  - 0205 documents in the Vault with numbered versions, compare and restore (ADR 0021). A
    crash mid-save and metering of document saves are not handled.
  - 0206 and 0207 answer blocks (`ko:` fences, `sanitize_blocks`) drawn natively; save a
    block to the Vault; `ko_answer::without_blocks` keeps Slack and MCP plain. Blocks are on
    by default: do not deploy this server with an older UI.
  - 0208 and 0209 sign-in by emailed link (Resend), `/?magic=` landing, Settings, Members for
    admins (ADR 0022). `KO_BOOTSTRAP_ADMIN_EMAIL` makes the first admin. Not tested against
    Resend from the build. `/auth/config` has no workspace name, `GET /v1/members` does not
    mark SCIM or break-glass admins (two refusals show only after the server's 409), the
    phone row menu sits partly over the tab bar.
  - 0211 `GET /v1/files?origin_thread=`, `kind`/`version`/`editable`/`origin` on file rows,
    seven scripted Northwind block questions in `ko-server-scripted`. The erasure test
    (`postgres_store.rs:782`) did not fail in this verification either; cause of the earlier
    failure unknown.
  - 0212 a document opened from a chat opens in a panel beside it (from 1,000 points wide;
    a sheet on a phone), `/t/<thread>?doc=<id>`, the divider width kept per person, ask for a
    change in the same thread with a compare before saving; saved chips come from the server;
    a saved chart keeps `cite` and `sources`, a table a Sources column (labels only), Markdown
    a Sources list; edits are marked "edited, not from a source". The lead removed a doubled
    chart legend in the document view.
  - 0210 Iron Rain is the default look (Glass and Classic selectable), with a contrast test.
    Light gold text is `#70570F`, darker than the spec's `#9A7A18` (3.9:1). Warnings are
    orange-red. Fonts unchanged: DM Sans, Instrument Serif and Fira Code were not available
    to bundle (`apps/ui/README.md` has the steps). `node apps/ui/tests/mods/run.mjs` fails one
    test (`token_classes_are_the_themes_tokens`) before and after: the mods class list lacks
    the glass, wash, chart and `accent-fill` tokens.
- The browser suites now run on GitHub Actions (`.github/workflows/ui.yml`): a push that
  changes `apps/ui/tests/ui-request`, or a pull request touching `apps/ui`. A green run from a
  push commits the rewritten screenshots back to the branch. The lead's build machine could
  not download Chromium or the nsh release (nsh was built from source, tag `v0.8.0`).

## Suggested order

1. The Claude eval above, then the open eval faults below.
2. Merge pull request #1 (CI is green on it: `check` and both image jobs).
3. Run the `images` workflow with `run_eval`; apply `deploy/` to a cluster with object storage.
4. One real identity provider, one real Slack workspace, one connector with a read-only
   token.
5. Seal claim statements under per-claim keys if erasure must be immediate in raw storage
   (ADR 0014 option 1); the purge within a stated period is built.
6. One real agent host (ADR 0005, ADR 0007).

## How this was built

Seventy-seven specs, each implemented by a cheaper worker agent against acceptance tests and
verified by the lead before landing. The lesson that held throughout: nothing was known to
work until it ran for real, and every time something first ran for real it found faults
that green tests had missed. The eval history in `evals/results/superseded/README.md` is the
record of that.
