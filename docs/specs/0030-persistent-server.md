# 0030: A server that survives restart (Omnigraph store, file registry)

- **Wave:** 10
- **Crates:** `ko-store`, `ko-control`, `ko-api`, `backends/omnigraph`
- **Depends on:** 0018, 0026, 0027; ADR 0003, ADR 0006
- **Plan reference:** `docs/PLAN.md` sections 3, 7

## Goal

Everything so far runs in memory. After this spec there is a server binary whose knowledge
and tenants survive a restart on local disk: the Omnigraph store for tenant graphs and a
file-backed tenant registry. It is the dev and single-node path; Postgres for the control
plane and object storage for graphs remain later work.

## Files you own

- `crates/store/src/**` and `crates/store/Cargo.toml` (only to make the merge logic public;
  no behaviour change; all existing tests and the conformance kit keep passing)
- `crates/control/src/**`, `crates/control/tests/**`, `crates/control/AGENTS.md`
- `crates/api/src/lib.rs`, `crates/api/src/main.rs`, `crates/api/src/serve.rs` (new),
  `crates/api/AGENTS.md`
- `backends/omnigraph/**`, `docs/adr/0006-omnigraph-store-mapping.md` (to update)

## Changes

1. **`ko-store`: export the merge.** Make the three-way merge and the snapshot type it
   works on public (`ko_store::merge`), documented as the reference implementation of spec
   0004 rule 9, so other backends reuse it. `backends/omnigraph` then deletes its copies
   (`merge.rs`, `snapshot.rs`) and uses the exported ones. No change in behaviour: the
   conformance kit must still pass 23/23 on both backends.
2. **`ko-control`: `FileRegistry`.** A `TenantRegistry` persisted as one JSON file.
   ```rust
   pub struct FileRegistry;
   impl FileRegistry { pub async fn open(path: impl Into<PathBuf>) -> Result<Self, ControlError>; }
   ```
   Same rules as `MemoryRegistry` (slug, domain, status). Every mutation rewrites the file
   atomically (write a temp file in the same directory, fsync, rename). A missing file is
   an empty registry; an unreadable or malformed file is `ControlError::Backend` and nothing
   is overwritten. Safe under concurrent use within one process.
3. **`ko-api`: reusable serving and bootstrap.**
   ```rust
   /// Serves `router(state)` on `addr` until ctrl-c; logs the bound address only.
   pub async fn serve(state: ApiState, addr: SocketAddr) -> std::io::Result<()>;
   pub struct DevBootstrap { pub tenant_slug: String, pub admin_email: String, pub token: String }
   /// Ensures the dev tenant and admin exist and returns the authenticator for the token.
   /// Idempotent: if the tenant slug already exists (a restart), it is reused, not
   /// re-provisioned, and the admin person is found by email.
   pub async fn dev_bootstrap(runtime: &Runtime, cfg: &DevBootstrap, now: DateTime<Utc>)
       -> Result<DevTokens, ApiError>;
   ```
   `ko-server` (`main.rs`) becomes a thin use of these with the in-memory runtime, behaviour
   unchanged.
4. **`backends/omnigraph`: binary `ko-server-omnigraph`.** Reads `KO_DATA_DIR` (required;
   graphs under `<dir>/graphs`, registry at `<dir>/tenants.json`), plus the same variables
   as `ko-server`. Builds `RuntimeParts` with `OmnigraphStore` and `FileRegistry` (meter and
   queue stay in memory) and calls `ko_api::serve`. Refuses to start without
   `ANTHROPIC_API_KEY` and `KO_DEV_TOKEN`, like `ko-server`. Never logs the token or key.

## Acceptance tests

- `ko-store`: existing tests and `--features testkit` pass unchanged.
- `ko-control`: `file_registry_roundtrip_and_rules`, `file_registry_survives_reopen`,
  `file_registry_malformed_file_is_error_and_untouched`,
  `file_registry_concurrent_creates_single_winner_per_slug`.
- `ko-api`: existing tests pass; `dev_bootstrap_is_idempotent` (second call reuses tenant
  and admin; `/v1/me` works with the token both times).
- `backends/omnigraph`: conformance still 23/23; and **`restart_keeps_knowledge`**
  (`tests/restart.rs`), driving the router in-process with a scripted model: on a temp data
  directory, bootstrap, do an interview over HTTP, complete it (inline worker ingests),
  ask and get a cited answer, read the ledger; then drop the runtime and store entirely,
  build new ones on the same directory, bootstrap again, and assert: `/v1/me` is the same
  person, the same question returns an answer citing the same claim, the ledger contains
  the earlier commits with the same ids and actors, and a new interview reply still commits.
  If a step fails because of a real gap, keep the assertion and report it with evidence.
- Root workspace: `cargo clippy --workspace --all-targets -- -D warnings` clean,
  `cargo test --workspace --no-fail-fast` no failures, and it still does not compile
  Omnigraph. In `backends/omnigraph`: fmt, clippy, tests clean.

## Out of scope

Postgres, object storage, a durable job queue or meter, multi-process writers, production
auth, deployment manifests.
