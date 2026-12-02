# 0019: Hardening: commit attribution, pinned writes, entity labels

- **Wave:** 4b (fixes found while landing waves 3 and 4)
- **Crates:** `ko-graph`, `ko-interview`, `ko-conflict`
- **Depends on:** 0008, 0012, 0014, 0015
- **Plan reference:** `docs/PLAN.md` sections 4.4 (ledger records the actor), 7 (labels, audit)

## Goal

Close three gaps the implementing agents reported:

1. **Audit attribution.** Interview sessions fall back to writing as the system when a member
   is not cleared for a label on their own content (for example their own confidential
   reply). The ledger then records `Actor::System` instead of the person.
2. **Race in conflict resolution.** `ConflictEngine::resolve` reads through a `View` and
   writes through a `Tx` that reads its own head, so a commit landing in between is missed.
3. **Entity names can leak.** Extraction creates domain entity nodes with no labels, so the
   name of something mentioned only in a confidential source is visible to everyone.

## Files you own

- `crates/graph/src/**`, `crates/graph/tests/**`, `crates/graph/AGENTS.md`
- `crates/interview/src/session.rs`, `crates/interview/src/ingest.rs` (and tests
  `crates/interview/tests/session_*.rs`, `ingest_*.rs`, `tests/common/mod.rs`)
- `crates/conflict/src/resolve.rs`, `crates/conflict/tests/resolve.rs`

Existing public signatures must keep working: this spec only adds API and changes behaviour
as stated. All existing tests must still pass (update a test only where this spec changes
the asserted behaviour, and say which in your report).

## Public API (additions to `ko-graph`)

```rust
impl Graph {
    /// A governed write pinned to a known commit: `commit` fails with `Store(HeadMoved)`
    /// unless the branch head still equals `expected_head`.
    pub async fn tx_at(&self, ctx: &TenantCtx, branch: &BranchName, expected_head: &CommitId)
        -> Result<Tx, GraphError>;

    /// A write performed by the system on behalf of `actor`, after the caller has verified
    /// that `actor` is entitled to it. Authorization is evaluated as the system; the commit's
    /// `CommitMeta.actor` is `actor`. `system_ctx` must be a system ctx (`NotSystem` otherwise).
    /// The main-branch governance rules of 0008 rule 5 are evaluated against `actor`
    /// (so an agent or skill still cannot reach `main` this way).
    pub async fn tx_on_behalf(&self, system_ctx: &TenantCtx, branch: &BranchName, actor: Actor)
        -> Result<Tx, GraphError>;
}
```

## Behaviour

1. `tx_at`: same checks as `tx`, with optimistic concurrency against `expected_head` instead
   of the head read at creation. `View::commit()` is the intended source of the id.
2. `tx_on_behalf`: as specified above. The commit message and cause are whatever the caller
   passes to `commit`; the ledger shows the real person.
3. **Sessions** (`ko-interview`): every place that currently writes as the system after
   checking the caller's identity (`reply`, `mark_confidential`, `decline`, `start`,
   `complete`, `approve`, `reject`, and the question-status commit) uses `tx_on_behalf` with
   the caller's actor, so `CommitMeta.actor` is the person who acted. Places that already
   write as the caller are unchanged.
4. **Conflict resolve** (`ko-conflict`): the write uses `tx_at` pinned to the commit of the
   view the checks were made against. `HeadMoved` is returned to the caller as
   `ConflictError::Graph(Store(HeadMoved))`.
5. **Entity labels** (`ko-interview` ingest):
   - **labels**: a newly created entity gets the intersection of the label sets of every
     source in this extraction whose claims refer to it (as subject or object); an entity
     referred to by no claim gets the intersection over all sources in the batch. A reused
     entity's labels become the intersection of its current labels and that set (labels
     only ever shrink);
   - **scopes**: personal scopes (`PersonPrivate`, `PersonProfile`) restrict, organisational
     ones (`Tenant`, `Team`, `Entity`) do not, so they are handled apart. A new entity whose
     mentioning sources are all personally scoped gets the union of those personal scopes;
     otherwise it gets the union of the organisational scopes only. A reused entity never
     gains a personal scope; if it has only personal scopes and is now mentioned by an
     unscoped or organisational source, its scopes are replaced by the organisational union
     (it becomes visible); otherwise the organisational scopes are added;
   - the node is rewritten only if something changed;
   - Person nodes are never relabelled.
   So an entity mentioned only in confidential or private sources is hidden, becomes visible
   once an ordinary source mentions it, and a private mention never hides a visible entity.

## Acceptance tests

- `ko-graph`: `tx_at_detects_moved_head`, `tx_on_behalf_records_actor_and_requires_system`,
  `tx_on_behalf_still_blocks_agents_on_main`
- `ko-interview`: `session_commits_are_attributed_to_the_person` (reply with
  `confidential: true` by a member with no clearances: the commit's actor is that person),
  `session_approve_attributed_to_approver`,
  `ingest_entity_from_confidential_source_is_hidden_until_public_mention`
- `ko-conflict`: `resolve_detects_concurrent_commit`

## Out of scope

Changing default policies, changing what members are cleared for, anything in other crates.
