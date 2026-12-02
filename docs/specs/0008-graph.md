# 0008: Authorized graph access

- **Wave:** 2
- **Crate:** `ko-graph`
- **Depends on:** 0001, 0004 (store), 0005 (policy)
- **Plan reference:** `docs/PLAN.md` sections 4.3, 4.4, 7 ("enforcement is at the knowledge layer")

## Goal

The only door to tenant knowledge for everything above it. It turns a `TenantCtx` into a
`Principal` by reading the graph, serves reads as `Authorized<..>` values, applies the
governance rules to writes, propagates sensitivity labels onto derived claims, and bootstraps
a new tenant's graph. Interview, conflict, packs, answer, skills and the API never touch
`ko-store` directly for tenant-facing reads.

## Files you own

- `crates/graph/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-policy`, `serde`, `serde_json`, `thiserror`,
`chrono`, `async-trait`, `tokio` (workspace). Tests use `MemoryStore`.

## Public API (contract)

```rust
pub const ROLE_MEMBER: &str = "member";
pub const ROLE_LEAD: &str = "lead";
pub const ROLE_ADMIN: &str = "admin";
pub const LABEL_CONFIDENTIAL: &str = "confidential";

#[derive(Clone)]
pub struct Graph { /* Arc<dyn Store>, Arc<Authorizer> */ }
impl Graph {
    pub fn new(store: Arc<dyn Store>, authorizer: Arc<Authorizer>) -> Self;

    /// Creates the tenant's graph with: the Tenant scope, roles member/lead/admin (admin and
    /// lead cleared for "confidential"), and `admin` as a Person with role admin plus their
    /// PersonProfile and PersonPrivate scopes. Fails with `Store(GraphExists)` if present.
    pub async fn bootstrap(&self, ctx: &TenantCtx, admin: Person) -> Result<Bootstrap, GraphError>;

    /// Adds a person with roles (by name), teams, optional manager, and their two personal
    /// scopes. Requires `Action::Admin`. Role names that do not exist are `UnknownRole`.
    pub async fn add_person(&self, ctx: &TenantCtx, person: Person, roles: &[&str], teams: &[TeamId])
        -> Result<Commit, GraphError>;

    /// Builds the principal for `ctx.actor()` from the graph at `at`.
    pub async fn principal(&self, ctx: &TenantCtx, at: &Ref) -> Result<Principal, GraphError>;

    /// A read view for `ctx`'s principal, pinned to the commit `at` resolves to now.
    pub async fn view(&self, ctx: &TenantCtx, at: &Ref) -> Result<View, GraphError>;
    /// A read view for an explicit principal (packs, skills acting for an audience).
    pub async fn view_as(&self, ctx: &TenantCtx, at: &Ref, principal: Principal) -> Result<View, GraphError>;

    /// Starts a governed write on `branch`.
    pub async fn tx(&self, ctx: &TenantCtx, branch: &BranchName) -> Result<Tx, GraphError>;

    pub async fn create_branch(&self, ctx: &TenantCtx, name: &BranchName, from: &Ref) -> Result<BranchInfo, GraphError>;
    /// Requires `Action::Merge` (system principals pass).
    pub async fn merge(&self, ctx: &TenantCtx, source: &BranchName, target: &BranchName,
                       resolutions: &[MergeResolution], message: &str) -> Result<MergeOutcome, GraphError>;

    /// Escape hatch for engines that run as the system (belief recomputation, pack builds).
    /// Callers must hold a ctx whose actor is `Actor::System`; otherwise `NotSystem`.
    pub fn system_store(&self, ctx: &TenantCtx) -> Result<Arc<dyn Store>, GraphError>;
    pub fn authorizer(&self) -> &Arc<Authorizer>;
}

pub struct Bootstrap { pub commit: Commit, pub tenant_scope: ScopeId, pub admin: PersonId,
                       pub admin_profile_scope: ScopeId, pub admin_private_scope: ScopeId }

pub struct View { /* graph, ctx, commit id, principal, scope kinds */ }
impl View {
    pub fn principal(&self) -> &Principal;
    pub fn commit(&self) -> &CommitId;
    /// `None` when the node does not exist OR the principal may not read it (no existence leak).
    pub async fn node(&self, id: NodeId) -> Result<Option<Authorized<Node>>, GraphError>;
    pub async fn record<T: KernelType>(&self, id: NodeId) -> Result<Option<Authorized<Record<T>>>, GraphError>;
    pub async fn records<T: KernelType>(&self) -> Result<Vec<Authorized<Record<T>>>, GraphError>;
    pub async fn nodes_of_type(&self, ty: &TypeName) -> Result<Vec<Authorized<Node>>, GraphError>;
    /// Outgoing edges whose target is readable, with the target.
    pub async fn out(&self, id: NodeId, edge_ty: Option<&str>) -> Result<Vec<(Edge, Authorized<Node>)>, GraphError>;
    /// Incoming edges whose source is readable, with the source.
    pub async fn inn(&self, id: NodeId, edge_ty: Option<&str>) -> Result<Vec<(Edge, Authorized<Node>)>, GraphError>;
    pub async fn search(&self, query: &str, types: Option<&[TypeName]>, limit: usize)
        -> Result<Vec<(Authorized<Node>, f32)>, GraphError>;
    pub fn scope_kind(&self, scope: ScopeId) -> Option<ScopeKind>;
    /// Scope id for a kind, if it exists in this view's commit.
    pub fn scope_for(&self, kind: &ScopeKind) -> Option<ScopeId>;
}

pub struct Tx { /* accumulates a ChangeSet against the branch head read at creation */ }
impl Tx {
    /// Puts a kernel record. Requires `Action::Write` on it for the tx's principal.
    pub fn put<T: KernelType>(&mut self, record: Record<T>) -> Result<&mut Self, GraphError>;
    /// Puts a raw node (domain types). Same check.
    pub fn put_node(&mut self, node: Node) -> Result<&mut Self, GraphError>;
    pub fn link(&mut self, edge_ty: &str, from: NodeId, to: NodeId) -> &mut Self;
    pub fn unlink(&mut self, edge: EdgeId) -> &mut Self;
    pub fn delete_node(&mut self, id: NodeId) -> &mut Self;
    /// Creates a scope of this kind if the branch does not have one yet; returns its id.
    pub fn ensure_scope(&mut self, kind: ScopeKind, name: &str) -> Result<ScopeId, GraphError>;
    /// Stores a Source. Labels and scopes come from the record.
    pub fn add_source(&mut self, source: Record<Source>) -> Result<SourceId, GraphError>;
    /// Stores a Claim derived from `sources` (see Behaviour 6).
    pub fn assert_claim(&mut self, claim: Claim, sources: &[SourceId], asserted_by: Option<PersonId>,
                        scopes: &[ScopeId]) -> Result<ClaimId, GraphError>;
    pub fn is_empty(&self) -> bool;
    /// Commits with optimistic concurrency against the head read at `tx()` time.
    pub async fn commit(self, cause: Cause, message: &str, derived_from: Vec<SourceId>)
        -> Result<Commit, GraphError>;
}

#[derive(Debug, thiserror::Error)]
pub enum GraphError {
    Store(#[from] StoreError), Policy(#[from] PolicyError), Kernel(#[from] KernelError),
    UnknownPerson(PersonId), UnknownRole(String), UnknownSource(SourceId),
    BranchRequired(String), NotSystem,
}
```

`Tx::commit` takes the timestamp from `chrono::Utc::now()`; add
`Tx::commit_at(self, cause, message, derived_from, at: DateTime<Utc>)` for deterministic tests.

## Behaviour

1. **Principal resolution** (`principal`):
   - `Actor::System`, `Actor::Connector`: `Principal::system()`.
   - `Actor::Person(p)` and `Actor::Agent { on_behalf_of: p, .. }`: read Person `p` (missing
     is `UnknownPerson`); roles = names of Role nodes reached by `has_role` edges; teams =
     targets of `member_of`; clearances = union of those roles' `clearances`; reports =
     everyone who reaches `p` by following `reports_to` edges transitively (person
     `reports_to` manager), cycle-safe.
   - `Actor::Skill(_)`: a principal with no roles (callers use `view_as` with the audience).
2. **Reads.** Every `View` method reads at the pinned commit through
   `Authorizer::authorize_node`/`filter_nodes` with a `ScopeResolver` built from the Scope
   nodes at that commit. Unreadable nodes are indistinguishable from missing ones. Edges are
   returned only when the far endpoint is readable. `search` filters before applying `limit`
   so results are not short because of hidden hits.
3. **Tenant isolation** is inherited from the store: a view for tenant A never returns
   tenant B's data. Covered by a test here as well.
4. **Writes need `Action::Write`** on each node put, evaluated for the tx's principal against
   the node's type, labels and resolved scopes. So nobody but the owner can write into a
   `PersonPrivate` scope, and a writer must be cleared for the labels they attach.
5. **Governance on `main`** (plan section 4.4). `Tx::commit` on branch `main`:
   - is refused with `BranchRequired` when the actor is `Actor::Agent` or `Actor::Skill`
     (they must write to a branch and have it merged);
   - is refused with `BranchRequired` when the change set puts or deletes a node of type
     `OntologyType` or `OntologyRelation` (structure changes go through a branch), unless
     the principal is system;
   - is otherwise allowed. On any other branch these two rules do not apply.
6. **`assert_claim`**:
   - each source id must exist on the branch or earlier in this tx, else `UnknownSource`;
   - claim labels = `propagate_labels` over the sources' labels, plus `confidential` when
     `claim.confidential` is true;
   - claim scopes = `scopes`; if empty, the union of the sources' scopes;
   - adds edges: claim `derived_from` each source; claim `asserted_by` the person when
     given; claim `about` its `subject` when that node exists; claim `in_scope` each scope;
   - a `ClaimObject::Node` target that exists also gets an `about` edge.
7. **`bootstrap` and `add_person`** create, per person: the Person node, `has_role` and
   `member_of` edges, a `reports_to` edge when `manager` is set, and `PersonProfile` and
   `PersonPrivate` Scope nodes. `add_person` requires `Action::Admin`.
8. **`merge`** requires `Action::Merge` for the ctx's principal on a resource of type
   `"Branch"`, then delegates to the store with a `CommitMeta` whose cause is `Cause::Human`
   for person actors and `Cause::System { job: "merge" }` otherwise.
9. `Tx::commit` on an empty tx returns `Store(EmptyCommit)`. A branch head that moved since
   `tx()` gives `Store(HeadMoved)`; the caller retries.
10. Commit metadata records `ctx.actor()` as the actor.

## Acceptance tests

In `crates/graph/tests/` (all on `MemoryStore`, default policies):

- `bootstrap_creates_roles_scopes_admin` (7)
- `principal_from_graph_roles_teams_clearances_reports` (1; three-level reporting chain)
- `principal_for_agent_uses_on_behalf_of`, `principal_unknown_person` (1)
- `view_hides_uncleared_labels_as_missing` (2)
- `view_private_scope_owner_only_profile_visible_to_manager` (2)
- `view_edges_hide_unreadable_endpoints`, `search_filters_before_limit` (2)
- `view_is_pinned_to_commit` (later writes are not seen by an existing view)
- `tenant_isolation_through_graph` (3)
- `write_requires_permission_and_clearance` (4)
- `agents_and_skills_must_use_branch_on_main`, `ontology_changes_require_branch` (5)
- `assert_claim_propagates_labels_scopes_and_edges`, `assert_claim_confidential_label`,
  `assert_claim_unknown_source` (6)
- `add_person_requires_admin` (7)
- `merge_requires_merge_permission` (8)
- `tx_head_moved` (9)

## Out of scope

Ontology validation of domain nodes, belief computation, conflict detection, caching,
audit export.
