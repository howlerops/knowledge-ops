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
  per graph; two processes on one root are unsupported.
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
    `raw_items` from memory. A commit never changes, so entries need no invalidation; at most
    2000 rows / 4 MiB per image, 16 images / 16 MiB per handle; a bigger table sets `too_big`
    and those reads go to the engine as before (point queries, still on the branch when hinted).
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

## The purge on a server that enforces conditional writes (spec 0087)

- `tests/real_s3.rs` runs the store against a real S3 API. It does nothing (one line on stderr per
  test, no `#[ignore]`) unless `KO_TEST_S3_URI=s3://bucket/prefix` is set, plus the engine's `AWS_*`
  variables. The `s3` workflow (`.github/workflows/s3.yml`) sets them for a MinIO started on the runner
  and runs `cargo test --locked --test real_s3 -- --nocapture --test-threads=1`. Each test works under its
  own `run-<id>` prefix and deletes it on exit. Stores use the default configuration.
- Tests: a second store on the root reads what the first wrote; `purge_blocked` is `None` (fails on
  Garage, by design); an erased text is in no object under the tenant prefix after one and after a
  second purge (pointer `g1` then `g2`, the replaced generation gone); two stores purge one tenant at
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
- Known failure of that test (found while writing it, on Garage with the unconditional switch): two
  purgers that start together both pick the next generation name from the pointer they read
  (`graph.omni.g1`) and both build into that one prefix, so the engine fails them before the pointer
  write ever happens (`Dataset already exists`, `branch 'ko/index' already exists`, `historical
  published dataset version 1 was reclaimed`, `__manifest/_versions` not found). Neither wins, the
  pointer stays absent, the purge is not done. Each failing purger then removes `new_name`, the prefix
  the other is using, and if the other had already switched to it that is the live generation. This is
  the limit `TenantDir` already documents ("one writer per tenant"), not a server property.
