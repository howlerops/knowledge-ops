# 0013: Packs: pre-built summaries per scope and clearance profile

- **Wave:** 3
- **Crate:** `ko-packs`
- **Depends on:** 0006 (models), 0008 (graph)
- **Plan reference:** `docs/PLAN.md` sections 6 (Packs), 7

## Goal

Answers start from summaries that already exist. A pack is a cited, belief-weighted summary
of what is known about one target (a node, a type, or the whole tenant) inside one scope,
built for one clearance profile so it can never contain a fact its readers may not see.

## Files you own

- `crates/packs/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-policy`, `ko-models`, `ko-graph`, `serde`,
`serde_json`, `thiserror`, `chrono`, `async-trait`, `tokio`, `uuid` (workspace).

## Public API (contract)

```rust
pub struct PackConfig {
    pub max_claims: usize,           // 40 per pack, highest belief first
    pub min_probability: f64,        // 0.2: claims below this are left out
    pub max_profiles: usize,         // 8 clearance profiles per tenant
}
impl Default for PackConfig;

pub struct PackKey { pub scope: ScopeId, pub target: PackTarget, pub profile: LabelSet }
impl PackKey { pub fn pack_id(&self) -> PackId; }   // deterministic (UUID v5)

pub struct PackBuilder { /* Graph, Arc<dyn ChatModel>, PackConfig */ }
impl PackBuilder {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>, config: PackConfig) -> Self;

    /// Clearance profiles to build for: the empty set plus each distinct non-empty
    /// `Role.clearances`, smallest first, capped at `max_profiles`.
    pub async fn profiles(&self, ctx: &TenantCtx, at: &Ref) -> Result<Vec<LabelSet>, PackError>;

    /// The claims a pack for `key` would cite, best first.
    pub async fn select_claims(&self, ctx: &TenantCtx, at: &Ref, key: &PackKey)
        -> Result<Vec<Record<Claim>>, PackError>;

    /// Builds (or rebuilds) one pack and writes it to `main`. `ctx` must be a system ctx.
    /// Returns `None` when there are no claims and no existing pack.
    pub async fn build(&self, ctx: &TenantCtx, key: &PackKey, now: DateTime<Utc>)
        -> Result<Option<Pack>, PackError>;

    /// Keys of every pack that should be rebuilt because of `commit`: for each changed claim
    /// or conflict, the Node pack of its subject, the Type pack of the subject's type and
    /// the Tenant pack, in each of the claim's scopes, for every profile that covers the
    /// claim's labels. Sorted, deduplicated.
    pub async fn stale_after(&self, ctx: &TenantCtx, commit: &Commit) -> Result<Vec<PackKey>, PackError>;

    /// `stale_after` then `build` for each key. Returns the packs written.
    pub async fn refresh(&self, ctx: &TenantCtx, commit: &Commit, now: DateTime<Utc>)
        -> Result<Vec<Pack>, PackError>;
}

/// The best pack for `target` that the view's principal may read: among packs in scopes the
/// principal can read whose profile they are fully cleared for, the one with the largest
/// profile (ties: more citations, then pack id). Reads through the view only.
pub async fn best_pack(view: &View, target: &PackTarget) -> Result<Option<Authorized<Record<Pack>>>, PackError>;

#[derive(Debug, thiserror::Error)]
pub enum PackError { Graph(#[from] GraphError), Store(#[from] StoreError),
                     Model(#[from] ModelError), Kernel(#[from] KernelError),
                     UnknownScope(ScopeId) }
```

## Behaviour

1. **Claim selection** for a key: claims that are `Active`, are `in_scope` the key's scope
   (by the node's `scopes`), have labels that are a subset of `profile`, have probability
   `>= min_probability`, and match the target:
   - `Node(n)`: `subject == n` or `object == Node(n)`;
   - `Type(t)`: the subject node's type is `t`;
   - `Tenant`: every claim in the scope;
   - `Goal(g)`: the subject node has a `serves_goal` edge to `g`, or the subject is `g`.
   Ordered by belief descending, then `asserted_at` descending, then id; cut to `max_claims`.
   Facts and perceptions are both included; perceptions are marked as such in the prompt.
2. **Open conflicts** listed in the pack: `Open`/`InReview` conflicts whose claims include
   any selected claim and whose own labels are a subset of `profile`.
3. **Summary.** One `ChatRequest` with `Purpose::Summary` and a JSON schema for
   `{ summary: string }`. The prompt lists the claims numbered from 1 with probability as a
   percentage and kind, lists the open conflicts, and instructs the model to cite claims as
   `[n]` and to state disagreements instead of choosing a side. The stored summary is the
   model's text. No text other than the selected claims' `statement`s, the target's
   name/type and the conflicts' summaries is sent to the model.
4. **Stored pack.** `Pack { id: key.pack_id(), scope, target, label_set: profile, summary,
   citations: selected claim ids in prompt order, open_conflicts, built_at: now,
   built_from: head of main when read }`, as a node with `labels = profile` and
   `scopes = {scope}`, plus `derived_from` edges to nothing (citations live in the record).
   Written in one commit on `main` with `Cause::System { job: "packs" }`.
5. **Leak safety.** A pack never cites or summarises a claim whose labels are not a subset of
   its profile, or that is outside its scope. A principal can read a pack only if cleared
   for all of `label_set` and able to read its scope (enforced by the graph view because of
   the node's labels and scopes).
6. **No claims.** If selection is empty: when a pack node exists it is deleted (one commit)
   and `None` returned; otherwise nothing is written.
7. **Unchanged input.** If an existing pack has the same `citations` and `open_conflicts`
   and none of the cited claims changed since `built_from`, `build` returns the existing
   pack without calling the model or committing.
8. A commit that only touches Pack nodes yields an empty `stale_after` (no rebuild loops).
9. `best_pack` as documented; it returns `None` rather than a pack the principal is not
   fully cleared for.
10. `build`, `stale_after` and `refresh` need a system ctx (`Graph(NotSystem)` otherwise).

## Acceptance tests

In `crates/packs/tests/` (on `MemoryStore`, `MockChat`):

- `profiles_from_roles`
- `select_claims_by_target_scope_profile_and_threshold` (1)
- `build_writes_pack_with_citations_and_conflicts` (2, 3, 4)
- `prompt_contains_only_selected_claims` (3, 5; a restricted claim's text must not appear
  in any request recorded by `MockChat` for a lower profile)
- `restricted_pack_unreadable_without_clearance` (5, 9)
- `private_scope_pack_owner_only` (5)
- `best_pack_prefers_largest_cleared_profile` (9)
- `empty_selection_deletes_existing_pack` (6)
- `unchanged_input_skips_model_call` (7)
- `stale_after_maps_claims_to_keys`, `pack_only_commit_is_not_stale` (8)
- `refresh_rebuilds_stale_packs`
- `requires_system_ctx` (10)

## Out of scope

Hierarchical roll-ups of packs into packs, embeddings, scheduling, answering questions.
