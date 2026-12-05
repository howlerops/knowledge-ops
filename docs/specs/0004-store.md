# 0004: Store trait, ledger, branches and merge (in-memory backend)

- **Wave:** 1
- **Crate:** `ko-store`
- **Depends on:** 0001
- **Plan reference:** `docs/PLAN.md` sections 4.4, 7; ADR 0002

## Goal

The storage contract for all tenant knowledge: a versioned property graph per tenant with an
append-only commit ledger, branches, three-way merge and time travel, behind one async trait.
Ships a deterministic in-memory backend used by every other crate's tests. An Omnigraph
backend will implement the same trait later.

## Files you own

- `crates/store/**`

Dependencies: `ko-kernel`, `serde`, `serde_json`, `thiserror`, `chrono`, `async-trait`,
`sha2`, `hex`, `tokio` (workspace). Tests may use `tokio` with `macros`.

## Public API (contract)

```rust
pub enum Ref { Branch(BranchName), Commit(CommitId) }
impl Ref { pub fn main() -> Self; }
impl From<BranchName> for Ref; impl From<CommitId> for Ref;

pub enum Change { PutNode(Node), DeleteNode(NodeId), PutEdge(Edge), DeleteEdge(EdgeId) }
#[derive(Default)] pub struct ChangeSet { pub changes: Vec<Change> }
impl ChangeSet {
    pub fn new() -> Self;
    pub fn put_node(&mut self, node: Node) -> &mut Self;
    pub fn delete_node(&mut self, id: NodeId) -> &mut Self;
    pub fn put_edge(&mut self, edge: Edge) -> &mut Self;
    pub fn delete_edge(&mut self, id: EdgeId) -> &mut Self;
    /// Convenience: `record.to_node()` then `put_node`.
    pub fn put_record<T: KernelType>(&mut self, record: &Record<T>) -> Result<&mut Self, StoreError>;
    pub fn is_empty(&self) -> bool;
}

pub struct Commit {
    pub id: CommitId,
    pub parents: Vec<CommitId>,        // 0 for the root, 1 normal, 2 merge
    pub meta: CommitMeta,
    pub changed_nodes: Vec<NodeId>,    // sorted, deduplicated; includes deletions
    pub changed_edges: Vec<EdgeId>,
}
pub struct BranchInfo { pub name: BranchName, pub head: CommitId }

pub enum Item { Node(NodeId), Edge(EdgeId) }
pub struct DiffEntry { pub item: Item, pub before: Option<ItemValue>, pub after: Option<ItemValue> }
pub enum ItemValue { Node(Node), Edge(Edge) }
pub struct Diff { pub entries: Vec<DiffEntry> }   // sorted by item id

pub struct MergeConflict { pub item: Item, pub base: Option<ItemValue>,
                           pub ours: Option<ItemValue>, pub theirs: Option<ItemValue>,
                           pub fields: Vec<String> }  // conflicting prop keys; empty for whole-item conflicts
pub enum Choice { Ours, Theirs, Custom(Option<ItemValue>) }  // Custom(None) = delete
pub struct MergeResolution { pub item: Item, pub choice: Choice }
pub enum MergeOutcome {
    UpToDate,
    FastForward(CommitId),
    Merged(Commit),
    Conflicts(Vec<MergeConflict>),     // nothing was written
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    GraphNotFound, GraphExists, BranchNotFound(String), BranchExists(String),
    CommitNotFound(String), HeadMoved { expected: String, actual: String },
    DanglingEdge { edge: EdgeId, missing: NodeId }, ProtectedBranch(String),
    EmptyCommit, Kernel(#[from] KernelError), Backend(String),
}

#[async_trait::async_trait]
pub trait Store: Send + Sync {
    // lifecycle
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError>;
    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError>;
    // branches
    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError>;
    async fn create_branch(&self, ctx: &TenantCtx, name: &BranchName, from: &Ref) -> Result<BranchInfo, StoreError>;
    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError>;
    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError>;
    // writes
    async fn commit(&self, ctx: &TenantCtx, branch: &BranchName, expected_head: Option<&CommitId>,
                    changes: ChangeSet, meta: CommitMeta) -> Result<Commit, StoreError>;
    async fn merge(&self, ctx: &TenantCtx, source: &BranchName, target: &BranchName,
                   resolutions: &[MergeResolution], meta: CommitMeta) -> Result<MergeOutcome, StoreError>;
    // history
    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError>;
    async fn log(&self, ctx: &TenantCtx, at: &Ref, limit: usize) -> Result<Vec<Commit>, StoreError>;
    async fn commit_at(&self, ctx: &TenantCtx, branch: &BranchName, at: DateTime<Utc>) -> Result<Option<CommitId>, StoreError>;
    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError>;
    // reads
    async fn get_node(&self, ctx: &TenantCtx, at: &Ref, id: NodeId) -> Result<Option<Node>, StoreError>;
    async fn get_edge(&self, ctx: &TenantCtx, at: &Ref, id: EdgeId) -> Result<Option<Edge>, StoreError>;
    async fn nodes_by_type(&self, ctx: &TenantCtx, at: &Ref, ty: &TypeName) -> Result<Vec<Node>, StoreError>;
    async fn edges_from(&self, ctx: &TenantCtx, at: &Ref, node: NodeId, ty: Option<&str>) -> Result<Vec<Edge>, StoreError>;
    async fn edges_to(&self, ctx: &TenantCtx, at: &Ref, node: NodeId, ty: Option<&str>) -> Result<Vec<Edge>, StoreError>;
    async fn search_text(&self, ctx: &TenantCtx, at: &Ref, query: &str, types: Option<&[TypeName]>,
                         limit: usize) -> Result<Vec<SearchHit>, StoreError>;
}
pub struct SearchHit { pub node: NodeId, pub score: f32 }

/// Typed read helper.
pub async fn get_record<T: KernelType>(store: &dyn Store, ctx: &TenantCtx, at: &Ref, id: NodeId)
    -> Result<Option<Record<T>>, StoreError>;
pub async fn records_of<T: KernelType>(store: &dyn Store, ctx: &TenantCtx, at: &Ref)
    -> Result<Vec<Record<T>>, StoreError>;

pub struct MemoryStore;   // `MemoryStore::new()`, `Default`, `Clone` (shares state via Arc)
impl Store for MemoryStore { .. }
```

## Behaviour

1. **Tenant isolation.** Graphs are keyed by `ctx.tenant()`. Every method except
   `create_graph`/`graph_exists` returns `GraphNotFound` for a tenant with no graph. Nothing
   written under one tenant is ever returned under another, including by id lookup, search,
   log and commit id.
2. `create_graph` creates branch `main` with a root commit (no parents, no changes);
   a second call is `GraphExists`.
3. **Commits.** `commit` applies the changes in order to the branch head and appends a commit
   with one parent. An empty change set is `EmptyCommit`. If `expected_head` is `Some` and
   differs from the head, `HeadMoved` and nothing is written. A missing branch is
   `BranchNotFound`.
4. **Referential integrity.** After applying a change set, every edge must have both
   endpoints present, otherwise `DanglingEdge` and nothing is written. (Deleting a node
   requires deleting its edges in the same change set.) Deleting a missing item is a no-op.
5. **Commit ids** are the lowercase hex SHA-256 of a canonical JSON encoding of
   `(tenant id, parents, meta, changes)`. Same inputs give the same id; ids differ across
   tenants.
6. **Immutability.** A commit's snapshot never changes. Reads at `Ref::Commit` return the
   state as of that commit forever (time travel). `commit_at` returns the newest commit on
   the branch's first-parent history whose `meta.at <= at`.
7. **Branches.** `create_branch` on an existing name is `BranchExists`. `main` cannot be
   deleted (`ProtectedBranch`). `log` walks first-parent history newest first.
8. **Diff** lists every node and edge whose value differs between two refs.
9. **Merge** of `source` into `target`, with merge base = nearest common ancestor:
   - source head is an ancestor of target head: `UpToDate`;
   - target head is the merge base: move target to source head, `FastForward`;
   - otherwise three-way merge per item:
     - changed on one side only: take that side;
     - changed identically on both: take it;
     - **nodes** changed on both sides merge field-wise: each key of `props` is merged
       three-way independently, `labels` and `scopes` merge as sets (adds and removes from
       both sides apply); a key changed to different values on both sides is a conflict
       listing that key in `fields`; a different `ty` is a whole-item conflict;
     - **edges** changed differently on both sides are a whole-item conflict;
     - deleted on one side and modified on the other is a whole-item conflict.
   - Unresolved conflicts: return `Conflicts` (sorted by item id) and write nothing.
     A `MergeResolution` for an item settles it (`Ours` = target's value, `Theirs` =
     source's). Resolutions for items that are not in conflict are ignored.
   - A successful merge writes a commit on `target` with parents `[target head, source head]`
     and must satisfy rule 4 (else `DanglingEdge`).
10. `search_text` is a simple deterministic lexical ranking over all string values in a
    node's `props` (case-insensitive token overlap, ties broken by node id), filtered by
    `types` when given. Score > 0 only. It is a stand-in for hybrid search.
11. `MemoryStore` is safe under concurrent use from many tasks; concurrent commits to one
    branch with the same `expected_head` result in exactly one success.
12. Results that are lists are returned in a deterministic order (sorted by id unless stated).

## Acceptance tests

In `crates/store/tests/`:

- `tenant_isolation` (rule 1; two tenants, same node ids, no leakage on any read method)
- `create_graph_and_root` (rule 2)
- `commit_and_read`, `empty_commit_rejected`, `head_moved_rejected` (rule 3)
- `dangling_edge_rejected` (rule 4)
- `commit_ids_deterministic_and_tenant_scoped` (rule 5)
- `time_travel_and_commit_at` (rule 6)
- `branch_lifecycle` (rule 7)
- `diff_between_refs` (rule 8)
- `merge_up_to_date_and_fast_forward`, `merge_disjoint_changes`,
  `merge_fieldwise_props_and_label_sets`, `merge_conflict_reports_fields_and_writes_nothing`,
  `merge_with_resolutions`, `merge_delete_vs_modify_conflict` (rule 9)
- `search_text_ranking` (rule 10)
- `concurrent_commits_single_winner` (rule 11)
- `typed_record_helpers` (`put_record`, `get_record`, `records_of`)

## Out of scope

Authorization (callers pass already-authorized data), persistence to disk or object storage,
vector search, Omnigraph, schema validation of domain types.
