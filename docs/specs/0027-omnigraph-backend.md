# 0027: Store conformance kit and the Omnigraph backend

- **Wave:** 9
- **Crates:** `ko-store` (testkit only), new package `ko-store-omnigraph` in `backends/omnigraph`
- **Depends on:** 0004; ADR 0002, ADR 0003 (accepted)
- **Plan reference:** `docs/PLAN.md` sections 2, 3, 4.4, 7

## Goal

Persistent storage. The engine runs on an in-memory `Store`; this spec adds a second
implementation of the same trait on Omnigraph, embedded as a library and pinned to a git
revision, with one graph per tenant under a storage root. A shared conformance kit defines
what "implements `Store`" means, and both backends must pass it.

This is the hardest item so far and it meets a real impedance mismatch (see Design
constraints). **An honest partial result is the expected good outcome**: a backend that
passes a named subset of the kit, with a decision record explaining exactly what does not
map and why, is far more useful than a green suite obtained by weakening the kit.

## Files you own

- `crates/store/src/testkit.rs`, the `testkit` feature in `crates/store/Cargo.toml`, one
  line in `crates/store/src/lib.rs` to declare it, and `crates/store/tests/conformance.rs`.
  Do not change any other file in `crates/store` (its existing tests stay as they are).
- `backends/omnigraph/**` (a separate Cargo workspace root with its own `Cargo.lock` and
  `target/`; the root manifest already excludes `backends/`)
- `docs/adr/0006-omnigraph-store-mapping.md`
- `backends/omnigraph/AGENTS.md`

## Part 1: conformance kit (`ko-store`, feature `testkit`)

```rust
/// Makes a fresh, empty store for one test.
pub type MakeStore = Arc<dyn Fn() -> BoxFuture<'static, Arc<dyn Store>> + Send + Sync>;
pub struct Case { pub name: &'static str, pub run: fn(MakeStore) -> BoxFuture<'static, Result<(), String>> }
/// Every conformance case, covering the behaviour rules of spec 0004.
pub fn cases() -> Vec<Case>;
/// Runs all cases; returns (name, Ok or failure text) for each. Never panics.
pub async fn run_all(make: MakeStore) -> Vec<(&'static str, Result<(), String>)>;
```

One case per behaviour rule of 0004 at least (tenant isolation, root commit, commit and
read, empty commit, head moved, dangling edge, commit ids deterministic per content and
distinct per tenant, time travel and `commit_at`, branch lifecycle, diff, each merge rule
of rule 9, search, concurrent commits single winner, typed helpers). Cases use only the
`Store` trait. `crates/store/tests/conformance.rs` runs `run_all` against `MemoryStore` and
requires every case to pass. Avoid new dependencies if you can (`BoxFuture` can be a local
type alias over `Pin<Box<dyn Future>>`).

## Part 2: Omnigraph backend

```rust
pub struct OmnigraphStore;
pub struct OmnigraphConfig {
    pub root: String,              // local directory or object-store URI prefix; one graph per tenant beneath it
    pub max_open_graphs: usize,    // LRU cap on open handles (ADR 0003 condition 4); default 64
}
impl OmnigraphStore { pub async fn open(config: OmnigraphConfig) -> Result<Self, StoreError>; }
impl Store for OmnigraphStore { .. }
```

### Design constraints (from ADR 0003; read it first)

- Depend on the Omnigraph engine by **pinned git revision** (record the revision and the
  crate version in the manifest and in `AGENTS.md`). crates.io is stale.
- Omnigraph is schema-typed and mutated through named queries; our `Store` is a generic
  property graph. The backend owns a fixed internal schema (for example a generic node
  type and a generic edge type carrying type name, JSON props, labels and scopes).
- Omnigraph commits carry only an actor. `CommitMeta` (actor, cause, message,
  `derived_from`, `at`) must be stored as graph data written atomically with the change.
- Our `CommitId` is a content hash defined by spec 0004 rule 5; Omnigraph has its own
  commit ids. The mapping between them must be stored and survive restart.
- Our merge is **field-wise** (spec 0004 rule 9); Omnigraph's native merge is entity-level
  and reports divergent updates as conflicts. Decide, and record in the ADR, whether to
  compute the three-way merge in this backend (reading the three snapshots through
  Omnigraph and writing the result) or to use the native merge where it is equivalent.
- Tenant isolation: one graph per tenant at `<root>/<tenant id>/`; no handle, cache or id
  may be shared across tenants. Cap open handles with an LRU.
- Engine policy is fail-open without a checker: authorization stays in `ko-policy`/`ko-graph`
  above the store; say so in `AGENTS.md`.
- A consumer crate needs `#![recursion_limit = "512"]` (ADR 0003).

### Process

1. Write `docs/adr/0006-omnigraph-store-mapping.md` (status proposed) **before** the bulk
   of the code: the internal schema, how each `Store` method maps, how commit ids and
   metadata are stored, how merge works, what cannot be mapped faithfully. Update it at the
   end with what actually happened.
2. Build incrementally. The cold build of the engine took 44 minutes on this machine;
   start it early (a minimal `cargo build` of the backend crate) and keep
   `backends/omnigraph/target` warm. Do not run `cargo clean`.
3. `backends/omnigraph/tests/conformance.rs` runs `ko_store::testkit::run_all` against
   `OmnigraphStore` on a fresh temp directory per case and prints a table of results. Cases
   that the backend cannot satisfy are listed in a `KNOWN_GAPS` constant with a reason
   each; the test fails if a case outside that list fails, **or if a case in the list
   passes** (so the list cannot rot). Never edit the kit to make the backend pass.
4. Add `tests/persistence.rs`: write through one `OmnigraphStore`, drop it, open a new one
   on the same root, and read the same commits, branches and nodes (the property the
   in-memory backend cannot have).
5. Add `tests/tenants.rs`: many tenants under one root, the LRU evicting and reopening
   handles without data loss.

## Acceptance

- `cargo test -p ko-store --features testkit` passes (kit against `MemoryStore`: all cases).
- In `backends/omnigraph`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
  `cargo test` pass, with `KNOWN_GAPS` as short as you can honestly make it.
- The default workspace is unaffected: `cargo build --workspace` at the repository root
  does not compile Omnigraph.
- ADR 0006 states, for every `Store` method, one of: faithful, faithful with a noted cost,
  or gap (with the conformance case that shows it).

## Out of scope

Object storage credentials and KMS, wiring the backend into `ko-worker`/`ko-server`
(a follow-up once the gaps are known), vector search, schema-typed domain nodes.
