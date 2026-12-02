# ko-store

Graph storage, ledger (commits), branches and merge behind the Store trait.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-store
    cargo clippy -p ko-store --all-targets -- -D warnings

## Invariants

- Every `Store` method takes `&TenantCtx`; `MemoryStore` keys graphs by `ctx.tenant()` and keeps
  commits per tenant, so ids never resolve across tenants. Only `create_graph`/`graph_exists`
  work without an existing graph (others: `GraphNotFound`).
- Commits are immutable snapshots (`Arc<Snapshot>`); reads at `Ref::Commit` never change.
  Commit id = hex SHA-256 of canonical JSON (sorted keys) of `[tenant, parents, meta, changes]`.
- A write is atomic: integrity (`DanglingEdge`), `EmptyCommit`, `HeadMoved` are all checked
  before anything is stored. One mutex guards the whole store, so concurrent commits with the
  same `expected_head` have exactly one winner. Never hold the lock across an `.await`.
- Merge (`merge.rs`) is pure over snapshots. Merge base = deepest common ancestor (ties by id).
  Per item: one-sided or identical change wins; nodes merge props per key and labels/scopes as
  sets; a different `ty`, edges changed differently, or delete-vs-modify are whole-item
  conflicts. Add/add of the same node id merges field-wise against an empty base. A resolution
  settles the whole item (including field conflicts); resolutions for non-conflicting items are
  ignored; a `Custom` value of the wrong kind or id is `StoreError::Backend`.
- A merge commit's `changes` are the diff from the target's old head to the merged state.
- Lists are sorted by id; search ties break by node id. Nothing here is random or time-based.
