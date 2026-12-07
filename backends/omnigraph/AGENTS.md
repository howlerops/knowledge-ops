# ko-store-omnigraph

Omnigraph-backed implementation of `ko_store::Store`, one graph per tenant. A separate Cargo
workspace (own `Cargo.lock` and `target/`); the root manifest excludes `backends/`, so
`cargo build --workspace` at the repository root never compiles the engine.

Read the root `AGENTS.md`, `docs/adr/0003-omnigraph-embedding-spike.md` and
`docs/adr/0006-omnigraph-store-mapping.md` first. The spec is `docs/specs/0027-omnigraph-backend.md`.

## Pinned engine

- Repository: `https://github.com/ModernRelay/omnigraph`, revision
  `c87de9c29b5fd99b714d0911c0aab8865ed6e4d2` (main on 2026-12-02), workspace version **0.17.2**
  (packages `omnigraph-engine`, library name `omnigraph`, and `omnigraph-compiler`).
- crates.io is stale (0.8.0): never switch to it. Upgrade deliberately (the API is pre-1.0 and
  breaks often), re-run the conformance test, and record the new revision here and in the ADR.
- The crate needs `#![recursion_limit = "512"]` (in `src/lib.rs`, and in every test file that
  spawns Session futures).

## Commands (run in this directory)

    cargo fmt --check
    cargo clippy --all-targets -- -D warnings
    cargo test

The cold build of the engine takes 45 minutes or more and `target/` is several GB: do not
`cargo clean`, and cache `target/` in CI. Incremental builds of this crate take about a minute.

## Invariants

- Authorization is not done here. The engine's policy is fail-open when no `PolicyChecker` is
  installed and none is; label, scope and role checks stay in `ko-policy`/`ko-graph` above the
  store. Every call still carries a `&TenantCtx`, and a tenant's graph lives at
  `<root>/<tenant uuid>/graph.omni`: no handle, cache entry or id is shared between tenants.
- Our commit id is the SHA-256 content hash of spec 0004 rule 5 (`src/commit_id.rs` mirrors
  `MemoryStore`; a test compares the two). Every Omnigraph commit we write is tagged with the
  actor string `ko:<our commit id>`; that tag is the authoritative mapping and survives restart.
  A commit's `CommitMeta` is inside the `Ledger` row written in the same Omnigraph commit as the
  change. The global `Index` branch `ko/index` maps commit ids to Omnigraph commit ids.
- Writers are serialised by one async mutex per tenant. Omnigraph supports one writer process
  per graph; two processes on one root are unsupported as a deployment, but since spec 0117 a
  second writer is *detected*, not silently interleaved: see "A commit costs fewer requests".
- The three-way merge and `Snapshot` are not copied here any more: they are `ko_store::merge` and
  `ko_store::snapshot` (spec 0030), the reference implementation of spec 0004 rule 9. Change the
  merge rules there and let the conformance kit judge both backends.
- `src/bin/ko-server-omnigraph.rs` is the persistent dev server (spec 0030): `KO_DATA_DIR`
  (graphs in `<dir>/graphs`, registry in `<dir>/tenants.json`) plus the variables of `ko-server`.
  `tests/restart.rs` (`restart_keeps_knowledge`) is its proof: it drops the runtime and store and
  rebuilds them over the same directory. One server process per data directory.
- The conformance kit is never edited to make this backend pass: a case it cannot satisfy goes
  in `KNOWN_GAPS` in `tests/conformance.rs` with a reason, and the test fails if a listed case
  starts passing.
- Object-store roots (`s3://...`) purge by the same rebuild-and-switch, with the pointer object
  `graph.current` written conditionally (ADR 0006 addendum 2026-12-04). `tests/purge_objects.rs` runs the
  engine on its in-memory simulated bucket: test builds enable the engine's `dst` feature for that (see
  `Cargo.toml`); it is not a real S3 or R2.
- `KO_GRAPH_ROOT` (spec 0078, `src/root.rs`): `s3://bucket/prefix` puts the graphs in a bucket; endpoint, region and keys come from
  the engine's `AWS_*` variables (`AWS_ENDPOINT_URL`, `AWS_REGION`, `AWS_ACCESS_KEY_ID`, `AWS_SECRET_ACCESS_KEY`, `AWS_ALLOW_HTTP=true`
  for a plain-http endpoint). `scripts/real/s3.sh` runs the server on Garage v1.0.1. What that found: Garage ignores `If-None-Match`
  and `If-Match` on PutObject, so a purge refuses to run there unless `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1`
  (`OmnigraphConfig::allow_unconditional_pointer`; probe in `TenantDir::require_conditional_writes`); and Garage answers
  `NoSuchKey` inside a DeleteObjects for an absent key, which the engine's `delete_prefix` surfaces as an error (handled in
  `TenantDir::remove`).

## Purge refused on unsafe storage (spec 0082)

- `Store::purge_blocked` answers `Some(PurgeBlock::StorageCannotPurgeSafely)` when the object
  store does not enforce `If-None-Match`/`If-Match` (Garage v1.0.1) and
  `allow_unconditional_pointer` is off. It takes no tenant lock and no gate, so it never waits
  for a purge. The probe result is kept for the life of the store (a failed probe is not).
- `purge_history` then returns `StoreError::Unsupported`, which `ko-graph` records as a purge
  that stays pending (no failing job). The typed reason is `purge_blocked`, not an error variant.
- A slow listing is not caused by a purge: see the next section for what a read costs.

## What a read costs on object storage (spec 0086)

- Cause: every read went through `ReadTarget::Snapshot(<graph commit>)`, which the engine
  deliberately serves without its handle cache ("snapshot-id reads are deliberately NOT cached",
  `Omnigraph::resolve_target_after_schema_validation`), so each query opened every table it
  touched cold (HEAD and GET of the table manifest, then the data files: about 90 ms each on
  Garage). A `View` pins a commit, so each of the ~20 store calls of `GET /v1/files` paid that,
  plus a branch listing and a `ping` query per head lookup and one index-branch query per
  commit record: 442 S3 requests, 5 s. On local disk the same reads are milliseconds.
- What is cached now (all in `src/graph.rs`, per `Graph` handle, so per tenant and per purge
  generation; a purge builds a new handle with empty caches, and tenants never share one):
  - `heads` (branch -> last seen graph commit): a hint only. `query_at(og, ...)` reads the branch
    when `og` is the head the handle last saw (writes by this handle update the hint), so the
    engine's warm table handles are used, and checks the head the engine reports for that same
    pinned snapshot against `og`; on a mismatch or error it discards the answer and reads the
    snapshot cold. A write is therefore visible to the next read, and an older commit still
    reads as it was.
  - `images` (graph commit -> every `Item` row): one scan (`items_scan`) per commit serves
    `get_node`, `get_edge`, `live_nodes`, `nodes_of_type`, `edges_at`, `load_snapshot` and
    `raw_items` from memory. A commit never changes, so entries need no invalidation. (Spec 0092
    replaced the 2000-row / 16 MiB limits by a byte budget and derives the image of a commit this
    handle wrote from its parent's: see the next section.)
  - `recs`/`og_to_ours` (as before) are now filled by one index scan (`index_scan`, at most
    5000 records / 16 MiB) on the first miss instead of one index-branch query per commit.
- `head()` asks the engine's `resolve_snapshot` (one freshness probe) instead of
  `branch_list` + a `ping` query; `branch_list` is read only after a failure, to tell a missing
  branch from an error.
- What stays: each store call that resolves a branch head or reads a branch makes the engine's
  freshness probe (two HEADs of the next `__manifest` version). That is the engine's cross-process
  check and costs about 6 requests (8 ms on Garage) for `GET /v1/files`. A cold handle, the first
  read after a commit and reads of tables over the limits above still pay table opens.
- `tests/read_cost.rs` counts the requests the engine makes on its simulated bucket:
  repeated reads touch no table data, never grow, and a write, an older commit, tenants and a
  purge are all checked for stale reads.

## Reads that do not grow with the workspace (spec 0092)

Spec 0089 measured the 0086 design at size: one row past 2,000 items every read cost about one
request per commit ever made, `search_text` rebuilt a snapshot per call, and the first read after
every write scanned the table. What replaced it (all per `Graph` handle, so per tenant and per purge
generation; `src/image.rs` and `src/graph.rs`). Numbers: `docs/spikes/0092-after.md`.

- **Images, by Omnigraph commit id, no row limit.** An `Image` holds every `Item` row of one commit
  (tombstones included, exactly as stored) and three id-ordered maps over the live rows: nodes by
  type, edges by source, edges by target. `get_node`, `get_edge`, `live_nodes`, `nodes_by_type`,
  `edges_from/to`, `load_snapshot`, `search_text` and `raw_items` are answered from it. A commit never
  changes, so nothing is ever invalidated; a purge builds a new `Graph` with empty caches.
- **A write does not cause a scan.** `Graph::write` remembers the rows it replaced and the engine's
  parent of the commit it made (`receipt.commit.parent_commit_id`, so the chain is the engine's own
  lineage, not an assumption). The first read of that commit derives its image from the nearest held
  ancestor (`Graph::derive`: apply the merged edits on a copy; the inner maps are shared, `Arc::make_mut`
  copies only what changed). Edits are remembered for at most 4,096 commits and a budget/8 of bytes;
  a handle that only wrote (a bulk load) has no ancestor, so its first read scans once, and so does
  the first read of a commit made by another process.
- **Budget** `OmnigraphConfig::cache_budget_bytes` (default 256 MiB per open tenant graph, so at most
  that times `max_open_graphs`). An estimate that runs high on purpose (`ItemRow::cost`: 320 bytes of
  overhead per row plus its strings, text index postings and tokens counted too; images that share rows
  are each charged in full). At most 16 images; past the budget the least recently used go first and a
  branch head's image last. A single image over the budget is not held, `too_big` is set for the handle
  and every read goes to the engine as before 0086 (a point query on the branch's warm path). Scans are
  limited to `budget/1024` rows (at least 1,000). Not counted: the commit records (`recs`, about 1 KiB per
  commit, loaded by one scan limited to budget/4 bytes and 100,000 records, then added to one by one), and
  the engine's own caches.
- **`search_text`** keeps the ranking of `MemoryStore` (share of the query's distinct tokens a node
  contains, best first, ties by node id): `Image::search_indexed` counts postings of an inverted index
  (token -> sorted live node ids) built on the first search of an image (`spawn_blocking`) and carried
  forward, edit by edit, into the images derived from it. If the index does not fit the budget the image's
  nodes are scanned (`search_scan`); if there is no image, the engine's snapshot is (as before).
  `tests/image_cache.rs` compares every answer with `MemoryStore` over random histories.
- **Freshness is unchanged:** a read at a branch still asks the engine for the head (two HEAD
  requests; `Graph::head`), so a commit made by another process is noticed and, being unknown, is
  scanned. A read pinned to a commit id (what a `View` does) asks nothing: 0 requests.
- **Compaction** (`OmnigraphStore::compact`, and every `compact_every_commits` commits on `main` (default 25 since spec 0117, 100 before),
  0 = never; `Graph::compact_main`): the engine's `optimize` merges the fragments of `Item` and `Ledger`
  (300 fragments after 300 commits become 1). It publishes one more graph commit on `main`, which we tag
  with the actor `ko:<id of the commit it follows>`, so `head()` still maps to our id and the log is
  unchanged; then the record of that commit in `ko/index` is moved to the compacted snapshot (`og`,
  `compacted: true`), so reads pinned to the head commit use the compacted tables. Nothing is deleted
  (`cleanup` would destroy the history snapshots and the purge need), so the bucket holds one more copy
  of the table per run until a purge, which deletes the whole generation; the table is rewritten whole
  each time. Old snapshots read exactly as before. `optimize` works on `main` only: other branches and
  `ko/index` keep one fragment per commit, which is why a cold open (the first read of a handle, or of a
  tenant evicted from the handle cache) still costs about one request per commit (the index scan).
  It runs inside the commit that crosses the line, under the writer lock; a failure is logged and the
  next commit retries. The engine tags nothing itself: if `optimize` finds the head moved (another
  process writing) the compaction is reported as an error after the fact.
  `tests/compaction.rs`: tags, `ko/index`, old commits, log, branches, merge, and a purge afterwards that
  leaves the text in no object.
- **What is still slow:** a cold handle (scan of the table: requests grow with the fragments of `main`,
  fewer after compaction; the index scan grows with the commits); reads at an old commit of a handle that
  did not derive it (a scan of that snapshot: its fragments); the purge at size (`raw_items` of a big tenant
  falls back to point queries per commit, as before). `docs/spikes/0092-after.md` has the numbers.

## The purge on a server that enforces conditional writes (spec 0087)

- `tests/real_s3.rs` runs the store against a real S3 API. It does nothing (one line on stderr per
  test, no `#[ignore]`) unless `KO_TEST_S3_URI=s3://bucket/prefix` is set, plus the engine's `AWS_*`
  variables. The `s3` workflow (`.github/workflows/s3.yml`) sets them for a MinIO started on the runner
  and runs `cargo test --locked --test real_s3 -- --nocapture --test-threads=1`. Each test works under its
  own `run-<id>` prefix and deletes it on exit. Stores use the default configuration.
- Tests: a second store on the root reads what the first wrote; `purge_blocked` is `None` (fails on
  Garage, by design); an erased text is in no object under the tenant prefix after one and after a
  second purge (pointer `g1.<id>` then `g2.<id>`, the replaced generation gone); two stores purge one tenant at
  the same moment for four rounds; repeated reads at one commit do not slow down (timed: the request
  counter of `tests/read_cost.rs` exists only in the engine's simulated bucket).
- The objects are listed and read through `object_store::aws::AmazonS3Builder` built from the same
  variables (the engine enables its `aws` feature, so the dev-dependency needs none). The storage
  adapter lists one level only, so it cannot walk a tenant's tree.
- `KO_TEST_S3_UNCONDITIONAL=1` (local only, CI never sets it) builds the stores with
  `allow_unconditional_pointer` and skips what needs an enforcing server, saying so on stderr. Use it
  with Garage (`scripts/real/s3.sh` shows how to start one) to exercise the rest of the test code.
- The race test accepts, per purger, exactly: `Ok` with rewritten versions (the winner; exactly one per
  round when conditions are enforced), `Ok` with zero versions (it read the pointer after the winner
  and had nothing left to rewrite), or `Backend("... another writer won")` (it lost the pointer write,
  deletes nothing). Anything else is a failure, and so is a pointer that names a missing generation,
  a leftover generation, erased text in any object, or a reader (third store, either purger) that
  cannot read the survivor.
- The failure that test found (two purgers both building `graph.omni.g1`) is fixed by spec 0088, next section.

## Two purgers on one tenant (spec 0088)

Out of scope still: several server processes per bucket as a supported deployment. What is made safe
is overlapping purges of one tenant on an object store (two stores or two processes), by naming and
by what may be deleted. `scripts/real/s3.sh` and MinIO in CI run the single-writer and race paths.

- **Names.** On an object store a purge builds under `graph.omni.g<N+1>.<attempt id>` (`N` = the number of
  the generation the pointer names, id = a fresh uuid: `purge::attempt_name`), so no two attempts share a
  prefix. On local disk the name is `graph.omni.g<N+1>` as before (one process, the tenant's writer lock,
  and a sweep that deletes every other generation). Reading: `purge::valid_name` accepts `graph.omni`,
  `graph.omni.g<N>` and `graph.omni.g<N>.<id>` (id = letters, digits, `-`) and nothing else; the generation number is
  `purge::generation`. A root whose pointer names `graph.omni` or `graph.omni.g<N>`, or has no pointer,
  opens and purges with no migration; its next purge moves to `g<N+1>.<id>`.
- **Pointer body** (store only): line 1 the generation, line 2 a fresh id (the adapter's read-back after a
  lost answer must not see equal bytes), line 3 `retired <generation it replaced>`. Older pointers have
  one or two lines; a missing `retired` is fine.
- **Marker.** Before it builds, an attempt writes `<tenant>/graph.attempts/<name>` holding the time (epoch
  milliseconds, the writer's clock). `Heartbeat` rewrites it while the rebuild runs, at most every
  `abandoned_after / 4`. The attempt deletes it when it ends, wins or loses. A marker is old when
  `now - time >= OmnigraphConfig::abandoned_after` (default one hour; tests inject
  `Duration::ZERO`, which makes every other build abandoned and is only for single-purger tests). Clock
  skew between server processes must be far below the limit. A build is taken for abandoned only by its marker,
  never by its number, and a build without a marker (left by a purge of before spec 0088) is never swept: it
  stays until someone deletes it by hand (one prefix per crashed old-style purge).
- **Every delete of a generation** goes through `TenantDir::delete_generation(name)`: it re-reads the pointer and
  does nothing if the pointer names `name`, else deletes the prefix, then the marker. Callers, each of which
  knows nobody builds into that name:
  1. the loser, its own build: after a lost pointer write (`Switch::Lost`: nothing was written), or after its
     build, its verification or a hook failed (`abandon`). A failed pointer write whose answer is unknown
     (an `Err`, not `Lost`) deletes nothing: the write may have landed, and the pointer decides at the next open.
  2. the winner after its switch (`finish_switch`): the generation it replaced (`seen.name`) and the one the
     pointer it replaced had retired (`seen.retired`), then its own marker. Both are names the pointer has
     moved past for good.
  3. `TenantDir::sweep`, at the start of every purge and at every open (`recover`): the generation the
     current pointer retired, and every build whose marker is old. A marker whose name is the live
     generation is only a leftover marker and is deleted without touching the generation.
  Nothing else deletes a generation. The pointer object is never deleted. On local disk `sweep`/`finish_switch`
  delete every `graph.omni*` directory except the one the pointer file names, read just before.
  The check and the delete are two requests: that is safe because the names they apply to can never become
  the pointer's value (an attempt writes only its own fresh name; a retired or old-marker name has no writer).
  A live build whose process stalls for longer than `abandoned_after` between heartbeats is the one case
  that is not covered; it then fails (lost race) and deletes nothing it does not own.
- **The handle.** `purge_impl` reads the pointer once the writer lock is held and compares it with the
  handle's URI (`Graph::uri`). A handle of a generation the pointer no longer names (another store switched
  after this one opened it) is dropped and the live generation opened, so the rebuild starts from what is
  live (the purger then finds nothing to rewrite, `Ok` with zero versions).
- **What the loser does.** Lost at the switch: deletes its own build and marker, `mark_stale`, returns
  `Backend("graph pointer changed during the purge; another writer won")`. Build breaks after the winner switched
  (the winner deletes the generation the loser reads): `abandon` deletes its own build and, because the pointer is no
  longer the one it read, returns the same lost-race error. Build breaks with the pointer unchanged: its own
  error, own build gone. Reads the pointer after the winner: nothing to rewrite, `Ok` with zero versions.
- **Tests.** `tests/purge_objects.rs` (the engine's simulated bucket, which enforces conditions): all 252
  interleavings of the five segments of two purgers (`Duel`, driven through the hidden
  `OmnigraphStore::set_purge_hook`, which a test makes wait at `PurgeHookPoint::{Chosen, Built, Switched, Cleaned}`
  or fail), the named bad interleavings (`a_loser_never_deletes_the_live_generation`, a loser whose build breaks
  after the winner switched, a lone failure), 16 rounds of two purgers released together, the abandoned build
  swept only when old (young left alone through a purge and an open; old swept by a store with
  `abandoned_after = 0`), and an old-style root made by `use_legacy_generation_names` (hidden test hook).
  Every end state is checked the same way: one winner, the pointer names the winner's own build, the only
  generation left, no marker, the text in no object, a third store reads it and writes to it, and no delete
  request touched the live generation or the pointer after the switch.
- **Not covered, still unsafe.** A server that does not enforce conditions (Garage, `allow_unconditional_pointer`):
  two purgers can both "win" the pointer write; the later write wins, and the generation the first switched to is
  then named by nothing and is left (the last pointer's `retired` names only `graph.omni`/the old one). Nothing
  deletes it by number; it is leaked until it has a marker (it has none after its switch). Reads, commits and
  graph creation by two processes at once remain unsupported (the engine's one-writer rule), and a reader that
  has the retired generation open loses it when the winner deletes it. Clocks: see the marker.

## A dropped commit does not wedge the tenant (spec 0113)

- A commit is two engine commits: the data and ledger row on the branch (`Graph::write`), then
  the index row on `ko/index` (`Graph::index`). A caller that drops its commit future between
  them (a client that disconnects) left `main` on a head with no index row, and `Graph::rec` of
  that head failed with `CommitNotFound` for every later commit and every read of the head until
  a restart (spike 0112, limit 3; reproduced in `tests/commit_wedge.rs`).
- Fix: `Graph::unindexed` is set just before the data write and cleared after the index write.
  If it is still set, the head is re-indexed from its ledger row (`Graph::heal`, the same
  repair `handle` runs on open): by the next `writer()` after taking the lock, and by `reader()`
  when no writer holds the lock. No bucket layout change; the repair writes the missing `Index`
  row, as the open-time repair already did.
- What a caller sees: a dropped commit future leaves the commit either absent (dropped before the
  data write landed) or present in full (dropped after); the next reader sees one or the other,
  never a head it cannot read. A commit that returns `Err` from the index step may nonetheless
  appear later (the data commit cannot be rolled back); a commit that returned `Ok` is readable.
  Both survive a kill between the steps: the open-time repair covers it.
- Test hook: `OmnigraphStore::set_commit_hook` (doc-hidden) runs between the two steps.
- Since spec 0117 this window exists only for commits on branches (and the root commit): see the
  next section. On `main` the same hook runs after the one engine commit.

## A commit costs fewer requests (spec 0117)

Spike 0115 (`docs/spikes/0115-bucket-store-write-floor.md`, prototype `docs/spikes/0115-prototype.patch`)
found the floor of a commit without changing the store's shape. Three changes are built, always on:

- **Hold the writer epoch (`claim`).** The first write of a handle (`writer()` -> `Graph::ensure_claim`)
  calls the engine's `claim_branch_writer_as("main")`. While held, the engine does not probe `main`'s head
  before reads, head lookups or writes (6 requests a commit) and refuses any other process's publish on
  `main`. What another process does to a tenant this process holds:
  - it **claims** (a second server): every claim is a takeover. This process's next publish is refused
    `WriterFenced` before anything is written (`Graph::write_carrying` sees it, `Graph::lost_claim` forgets
    the head hints and the claim); `Store::commit` and `Store::merge` then claim again, which reloads
    `main`, and make the commit once more against the head that is there (`expected_head` is judged
    against it, so a caller whose head moved gets `HeadMoved`). The first write of the other process
    is refused likewise in turn. Nothing is ever overwritten: the refused publish wrote no table
    version. `OmnigraphStore::fence_retries` counts the retries (test hook).
  - it **never claimed** (the code before this change, a script): the engine refuses its publish, because
    the rows are at an epoch it does not hold. It cannot slip a commit past the holder.
  - **reads stay fresh.** The engine does not probe a held branch, so a claiming handle would serve the
    snapshot it holds while another process commits (the first version of this change did: a test showed
    a handle's `log` missing the other process's last commit). Before spec 0117 every read probed the
    branch (two HEADs of the next manifest version, spikes 0109 and 0112), so a save made through one
    server process was visible to a read through another. That is kept: a read that resolves a branch
    head (`locate` of `Ref::Branch`, `branches`, `commit_at`, `redacted_commits`) or misses a commit
    record (`Graph::rec`) calls `Graph::refresh_if_idle` (the engine's `Omnigraph::refresh`) on a handle
    that holds the claim, under the writer lock when it is free (skipped while a write of this process
    is in flight). Reads pinned to a commit the handle knows still cost 0 requests. A read at a branch
    costs 2 requests when nothing moved (one GET of the graph manifest and one LIST), the same count as
    the 2 HEADs of the probe a never-writing handle makes (`tests/read_cost.rs` counts the manifest GET
    as `manifest get`, not table data) (`tests/write_cost.rs::a_read_costs_what_it_did_before`);
    the first read after another process's commit reloads the manifest. The write path keeps the
    reductions. `tests/commit_reductions.rs::a_claiming_handle_reads_what_another_process_committed`
    pins it: both handles have claimed, one commits, the other sees the head, the node, the type, the
    commit and the log.
  - if the engine cannot claim (an old storage format) the handle logs it and writes unclaimed, as
    before: the other two changes do not depend on the claim. `write_carrying` also checks that the
    commit it made sits on the head it was made for (`parent_commit_id`), and says so when it does not.
- **No head cache of our own (`headcache`).** The spike's `head_held` cache bought nothing on top of the
  claim (50 and 50 requests) and cannot be made as safe as the engine's own: two stores of one process
  share the engine's holder record and its recorded version, so a handle that did not run the last
  publication reloads, with no probe. `Graph::head` is unchanged; under a claim it makes no request.
- **One engine commit per commit on `main` (`oneshot`).** `write_commit` on `main` writes the data rows,
  the ledger row and the *first parent's* `Index` row into `main`'s own `Index` table in one engine
  load (`Graph::write_carrying`; the parent's record comes from the handle's cache, no request). The
  commit's own row is written by the next commit on `main`; until then `Graph::rec` takes it from the
  head's `Ledger` row (`head_rec_from_ledger`, only for the head of `main`). `load_index`/`all_recs`
  read `main`'s table, then `ko/index`, then the head's ledger row (first wins; a record in both
  places is a carried copy of the same record). The fast-forward merge onto `main` carries the old
  head's row; a three-way merge is a `write_commit`. **Branch commits, the root commit,
  compaction records and the purge's rebuilt graph keep the old two-commit path** (data and ledger
  row, then the row on `ko/index`), so the repair of spec 0113 (`unindexed`, `heal`, `reindex`)
  still exists and still covers them. A commit on `main` that is dropped after its engine commit
  leaves the head with no row anywhere: that is the normal state, not a wedge. A bucket written
  before this change has every record on `ko/index` and none on `main`: it opens, reads and writes
  (its next commit writes the old head's row to `main`'s table, a redundant copy).
  Costs: the first open of a tenant reads two tables of records (97 requests against 67 for a
  30-commit tenant, spike); the compacting commit is dearer (the `Index` table is compacted now).
- **Compaction cadence.** `compact_every_commits` defaults to **25** (was 100). Measured with all three
  changes, 10-node commits, history 1,000, two cycles (`tests/write_cost.rs`, `KO_WRITE_COST_COMPACT=<n>`):
  100: 77.9 requests a commit; 50: 54.2; 25: 44.4 (max 249); 10: 44.9 (max 189). 25 is the first that
  meets the spec's 50, and 10 is no cheaper. **Storage:** compaction rewrites the tables whole and
  deletes nothing, so each run adds a copy; measured bytes in the (simulated) bucket after 1,000
  commits of 10 nodes: 412 MB at a cadence of 100, 437 MB at 25 (+6%), 511 MB at 10 (+24%); bytes
  written per commit 495 KB at 100, 555 KB at 25, 741 KB at 10. Most of the stored bytes are the
  per-commit manifests and fragments, not the compactions. A purge deletes all of it.
- **Numbers** (`tests/write_cost.rs`, requests per 10-node commit on the engine's simulated bucket):

  | | before | after |
  |---|---|---|
  | fresh (just compacted) | 56 | **25** (31 for the first 1-node commit of a run) |
  | late in the cycle (3 before the next compaction) | 152 (cadence 100) | 46 (cadence 25) |
  | the compacting commit | 436 to 464 | 238 at history 100 (cadence 25; 513 at cadence 100: the `Index` table is compacted too and the record is also written to `ko/index`) |
  | average over a cycle, history 1,000 | 107.7 (cadence 100) | 77.9 at cadence 100, **44.4 at 25** |

  The structure of the 25: three tables (`Item`, `Ledger`, `Index`) at 7 requests each plus the
  graph manifest publish (4). The engine's own per-table cost (two verify HEADs a table) is not ours
  to remove.
- **Not done, left out on purpose:** a head cache of our own (above); carrying the compaction record in
  the next commit instead of writing it on `ko/index` (it would lose the record when the process stops
  between the two and costs a restart a second compaction; 0092's compaction tests read it from
  `ko/index`); group commit (out of scope).
- Tests: `tests/commit_reductions.rs` (two "processes" on one simulated bucket under different names,
  the claim and the fence, a reader that does not claim, a bucket in the old layout, records after
  merges and a restart), `tests/recovery.rs` (the new invariant, and the branch window),
  `tests/commit_wedge.rs` (main and branch), `tests/write_cost.rs` (the numbers).
