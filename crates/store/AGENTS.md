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
- Commits are immutable snapshots; reads at `Ref::Commit` never change. `MemoryStore` stores each as
  an `Arc<State>` (see "In-memory store" below); `snapshot::Snapshot` is the plain-map form used
  by `merge.rs` and other backends.
  Commit id = hex SHA-256 of canonical JSON (sorted keys) of `[tenant, parents, meta, changes]`.
- A write is atomic: integrity (`DanglingEdge`), `EmptyCommit`, `HeadMoved` are all checked
  before anything is stored. One mutex guards a tenant's graph, so concurrent commits with the
  same `expected_head` have exactly one winner (`MemoryStore` has one mutex per tenant, see below).
  Never hold a lock across an `.await`.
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

## In-memory store (spec 0094)

- `memory/state.rs` holds `State`: `im::OrdMap`s of `Arc<Node>`, `Arc<Edge>`, an `incident` map
  (node to its edge ids) and an inverted token `index` (token to node ids). Cloning is O(1); an
  edit copies only the path to the changed entry, so a commit costs O(changes), not O(graph), in
  time and memory, and an unchanged node is the same allocation in every commit. `im` was chosen
  over hand-rolled `Arc` copy-on-write because every map level shares structure, not only the top.
- Locking: `RwLock<HashMap<TenantId, Arc<Mutex<Graph>>>>`. The map lock is held to find a tenant;
  each tenant has its own mutex, so tenants never block each other. A read takes the tenant mutex
  only to resolve the ref and clone an `Arc<State>`, then scans with no lock. A commit holds it for
  the head check, the edit, the integrity check and the hash. `merge` and `purge_history` are
  linear in the graph (merge builds `Snapshot`s for `three_way`) and hold the tenant mutex only.
- Integrity is checked incrementally (edges the commit wrote, plus edges at nodes it deleted, via
  `incident`), reporting the lowest edge id as a full scan did. A merge still runs the full check.
- `search_text` reads the index (no node is tokenised per query). The index is updated by the
  difference between a node's old and new token sets, derived from the stored node, so there is no
  per-node token cache. Results and ranking are as before (overlap/len, ties by node id).
- Purge visits only the nodes the purge names, in each non-kept commit, rewrites each distinct old
  allocation once (shared by every commit that held it) and re-indexes through `put_node_arc`, so
  erased tokens leave each rewritten commit's index. After purge the old allocations are dropped
  unless a kept commit (`before` and descendants) or an in-flight reader's handle still holds them.
- Tests: `memory/reference.rs` is the pre-0094 store kept verbatim (test-only); `memory/tests.rs`
  runs a seeded differential against it (commits, refused commits, branches, merges with
  resolutions, purges; every read at every commit), an erasure test (index and `Weak` handles),
  sharing and locking tests. `tests/memory_scale.rs` includes `state.rs` by path (keep it free of
  `crate::` paths) and counts shared versus copied entries at commit 100 and 2,000.

## Typed reads without scans (spec 0107)

- `State` also holds `by_type: OrdMap<TypeName, OrdSet<NodeId>>`, kept in step with `nodes` in the two
  places a node is put or removed (`put_node_arc` moves a node between postings when its type changes,
  `remove_node` drops it; an emptied posting is removed). Like the token index it is derived from the
  stored node, so purge (which re-puts through `put_node_arc`) cannot leave it stale; types never change in
  a purge anyway. `nodes_by_type` visits only the nodes of the asked type (id order, as before) and clones
  only those; it is O(k log n) for k matches.
- `MemoryStore::typed_visits()` (doc-hidden test hook) counts the node entries `nodes_by_type` walked;
  `memory/tests.rs` asserts 250 for one of 20 types over 5,000 nodes, and the posting sizes. The seeded
  differential against `reference.rs` already reads `nodes_by_type` for every type at every commit and
  mixes type-changing puts, so the index is covered by it.
- The trait is unchanged. `nodes_by_type` still returns owned `Vec<Node>` (a deep copy of each match). A
  shared-result method would help both backends (see the 0107 report): `nodes_by_type_shared(ctx, at, ty)
  -> Vec<Arc<Node>>` with a default body that wraps `nodes_by_type`.

## Reads by property (spec 0128)

- `Store::nodes_by_prop(ctx, at, ty, key, value) -> Vec<Node>` (sorted by id): nodes of the type whose
  top-level property equals `value` (`serde_json::Value ==`, no coercion; `1` and `1.0` differ) or is an
  array holding it. `node.props` is `BTreeMap<String, serde_json::Value>`. `value` must be a string, number
  or bool; null, array and object are `StoreError::Unsupported` (checked before the graph is looked up).
- The default body is `nodes_by_type` filtered by `prop_matches`; `check_prop_value` and `prop_matches`
  are exported so an indexed backend gives the same answer. `MemoryStore` keeps the default (a test store).
- Conformance case `nodes_by_prop_reads`: kinds of value, array, no match, changed out, deleted, old
  commit, other branch, type change, merge, other tenant, refused values, tenant without a graph.

## Reads by a nested property (spec 0137)

- `Store::nodes_by_prop_path(ctx, at, ty, path: &[&str], value)`: the rules of `nodes_by_prop` for the value at a
  path of object keys (`["object", "node"]` is `props.object.node`): equals `value` or is an array holding it.
  Intermediate steps must be objects (never walked through an array or a string); a one-key path is exactly
  `nodes_by_prop`; an empty path and a non-scalar value are `StoreError::Unsupported`, before the graph is looked up.
- The default body is `nodes_by_type` filtered by `prop_path_matches` (exported with `check_prop_path`).
  `MemoryStore` and the bucket store keep it. Backends that wrap or implement `Store` in product code
  (`ScrubbingStore` in `ko-api`, `OmnigraphStore`, `SlateGraph`) must forward or accept the default; the
  wrapper test `crates/api/tests/store_wrapper_forwards.rs` guards `ScrubbingStore`.
- Conformance case `nodes_by_prop_path_reads`: nested hit and miss, array at the leaf, a path through a non-object
  or array, `object.value.node` not matching `object.node`, one key equal to `nodes_by_prop`, edited out of
  matching, deleted, old commit, other tenant, refused inputs.

## Reading many nodes at once (spec 0148)

- `Store::get_nodes(ctx, at, ids) -> Vec<Option<Node>>`: for each id, in order, what `get_node` returns at the same
  ref; same length as `ids`, duplicates answered each time, an empty list makes no query. The default loops over
  `get_node`; `MemoryStore` and the other backends keep it. `PgStore` overrides it (one statement per call), and
  wrappers (`ScrubbingStore`) must forward it (`crates/api/tests/store_wrapper_forwards.rs`).
- Conformance case `get_nodes_reads`: order, duplicates, a missing id, a deleted node, an old commit, a branch, the
  empty list, another tenant's id; each answer is checked against `get_node` and against the expected values.

## The job read scope (spec 0155)

- `ko_store::job_reads`: a `tokio::task_local!` memory entered with `scope(fut)` (or `scope_with(Limits, fut)`). A backend
  that finds one active (`is_active`) answers a read it already answered in it: `memo` for one read, `recall` and `remember`
  (with a `ticket` taken before the read) where it answers in parts, `head_memo` for a branch head, `head_guard` (forgets the
  head when dropped), `PurgeMark`/`note_purge(tenant)` after a history rewrite. `MemoryStore` does not use it (it has no
  statements to save). Keys are strings the backend builds; values are `Any + Clone`; the tenant is kept apart by the scope.
- Not shared: a task-local does not follow `tokio::spawn`, so a spawned task reads without a scope; two scopes never see each
  other's entries; outside a scope every function is a no-op or a plain read. A scope inside a scope is a new, empty one.
- Bounded: `MAX_ENTRIES` (20,000) entries and `MAX_BYTES` (64 MiB, an estimate the backend gives with each value). Past either
  the scope stops remembering; nothing is evicted; reads still answer. Freed when the scope's future ends or is dropped.
- A head read, a commit attempt or a purge that overlaps a read keeps the answer out of the memory (tickets and a per-branch
  count), so a read that began before a commit returned is never stored as current.
- Purge: `note_purge(tenant)` bumps a per-tenant count; every scope drops that tenant's entries at its next access. A purge by
  another process is not seen (see `crates/store-pg/AGENTS.md`).
- `outside_scope(fut)` (spec 0167): runs `fut` as if the task had no scope (`is_active()` false, no memo, no head memo,
  guards do nothing); a `scope` inside it is a scope again. For work that is not the job's own and must see what is
  committed now (the text index's catch-up). A second task-local (`BYPASS`) does it; `with_scope` honours it.
- Tests: unit tests in `job_reads.rs` (offline, no database).
