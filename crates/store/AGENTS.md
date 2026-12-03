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

## Purging history (spec 0066, ADR 0014)

- `Store::purge_history(ctx, &Purge) -> Purged` and `Store::redacted_commits(ctx)` have default
  bodies returning `StoreError::Unsupported` (a unit variant), so a backend that cannot purge
  compiles and the erasure stays visibly pending. The store does not authorize; `ko-graph` only
  calls it with a system ctx.
- `Purge { before, nodes: BTreeMap<NodeId, Replacement>, versions: Vec<VersionPurge> }` (use
  `Purge::new(before)`). `Replacement::Props(map)` overwrites those props in every older stored
  version of the node that has them (a prop a version lacks is not added); `Replacement::Remove`
  turns every older version into a tombstone (same id, type, labels, scopes; no props). A
  `VersionPurge { node, old, new }` rewrites only versions whose props equal `old` exactly, to
  `new`, so a purge can hit the versions that hold text and leave the node's other versions
  alone. Labels, scopes, type and every edge always stay.
- "Older" = every commit of the tenant's graph, on any branch, that is not `before` and not a
  descendant of it. A side-branch commit made later in time is rewritten if it does not descend
  from `before`.
- `MemoryStore`: rewrites the snapshots (it stores no separate `changes`; a commit's id is a hash
  over its changes at write time and is never recomputed). Commit ids, parents, meta and order do
  not change. `Purged.versions` counts (commit, node) pairs where the commit wrote that version
  (`changed_nodes`) and its stored value changed; `Purged.commits` and `redacted_commits` list
  only commits that wrote a rewritten version. Atomic under the one lock; idempotent (a second
  run reports 0); other tenants never touched; unknown `before` is `CommitNotFound`.
- Conformance kit: `purge_history_rewrites_old_versions`, `purge_history_remove_leaves_tombstones`.
  A backend without purge fails them with a message starting `declared gap`; its known-gaps table
  lists them (a backend must not pass them by doing nothing).
