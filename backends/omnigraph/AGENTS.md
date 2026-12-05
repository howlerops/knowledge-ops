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
- Reads on S3 cost seconds each (the engine loads the `Item` table many times per query): a
  slow listing is not caused by a purge. See `scripts/real/s3.sh` timings.
