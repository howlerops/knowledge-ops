# 0118: `ko-store-pg`, a `Store` on Postgres (stage 1: the crate)

- **Wave:** 56
- **Crates:** `ko-store-pg` (new, `crates/store-pg`)
- **Depends on:** 0116
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision of 2026-12-06)

## Files you own

`crates/store-pg/**`. The lead has already added the workspace dependency line and the
layer entry (`store-pg` in the layer of `graph`, closed). Keep `crates/store-pg/Cargo.toml`
valid at every moment: other agents build this workspace while you work.

## Goal

Turn the prototype of spike 0116 (`spikes/0116-pg-store/`, report
`docs/spikes/0116-postgres-graph-store.md`) into a workspace crate that meets the repo's
rules. This stage is the store alone; no server wiring.

## Public API (contract)

    pub struct PgStore;                       // implements ko_store::Store
    impl PgStore {
        pub async fn connect(url: &str) -> Result<Self, PgStoreError>;
        pub fn from_pool(pool: sqlx::PgPool) -> Self;
        pub async fn migrate(&self) -> Result<(), PgStoreError>;   // idempotent
        pub fn with_group_commit(self, on: bool) -> Self;
    }
    #[derive(thiserror::Error)] pub enum PgStoreError { .. }

Dependencies: `ko-kernel`, `ko-store`, `sqlx` (same version and features as
`crates/control-pg`), workspace crates already declared.

## Behaviour

1. Every table carries the tenant id, every statement filters on it, and every trait
   method takes its `&TenantCtx` as the trait says. Add a test that two tenants with the
   same ids never see each other's rows, on every read method.
2. All of `ko_store::testkit` passes, plain and with group commit; the differential test
   against `MemoryStore` from the spike is kept.
3. **Purge semantics.** The spike's purge also removed erased text at commits kept by
   `before`; `MemoryStore` does not. Read what the persistent bucket store does
   (`backends/omnigraph/src/purge.rs`, `docs/adr/0014-erasure-in-raw-storage.md`) and
   match the product's rule; state it.
4. **Erasure reaches the files.** The spike showed erased text survives in the heap, the
   index and the WAL until `VACUUM FULL`. Design and build what the crate can do itself
   (for example: payloads in a table that purge rewrites and vacuums, or a per-tenant
   partition that is rewritten), expose `pub async fn scrub(&self, ctx: &TenantCtx)` if a
   separate step is needed, and document what remains the operator's (WAL retention,
   backups, replicas) in `crates/store-pg/AGENTS.md`. Test what is testable through SQL.
5. Group commit: callers without an expected head are batched; callers with one keep
   `HeadMoved`. No acknowledged commit is lost if the process dies after the call
   returned.
6. No `unwrap`/`expect` outside tests, typed errors, no `unsafe`. Tests that need
   Postgres are gated on `KO_TEST_DATABASE_URL` exactly as `crates/control-pg` does, each
   in its own schema or database that it drops.

## Acceptance tests

- 2, 1, and the tests of 3, 4 and 5.
- `cargo fmt -p ko-store-pg`, `cargo clippy -p ko-store-pg --all-targets -- -D warnings`,
  `cargo test -p ko-store-pg` with and without `KO_TEST_DATABASE_URL`
  (`postgres://ko@127.0.0.1:55432/postgres`).
- `python3 scripts/check_deps.py` passes.

## Out of scope

Choosing the store per tenant in the servers; `search_text`, whole-type listing, diff and
merge at size (later specs; say what you saw); migration of a tenant between stores.
