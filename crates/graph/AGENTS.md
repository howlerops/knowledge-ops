# ko-graph

Authorized access to tenant knowledge. Every engine above this layer reads and writes through it.

Read the root `AGENTS.md` first. Spec: `docs/specs/0008-graph.md`.

## Commands

    cargo test -p ko-graph
    cargo clippy -p ko-graph --all-targets -- -D warnings

## Invariants

- Tenant reads go through `View`; every node returned has passed `Authorizer::authorize_node`
  (Read) at the view's pinned commit. Unreadable == missing. `out`/`inn` return nothing when
  the anchor node is unreadable and drop edges whose far endpoint is unreadable.
- `search` over-fetches from the store and filters before truncating to `limit`.
- Writes: `Tx::put_node`/`put` require `Action::Write` (labels, scopes, type) at put time;
  `delete_node` is authorized at commit against the stored node. `link`/`unlink` are not
  authorized by themselves (endpoints must exist; the store enforces integrity).
- `Tx::commit` on `main`: Agent/Skill actors and ontology (`OntologyType`/`OntologyRelation`)
  puts or deletes are `BranchRequired` unless the principal is system. Empty tx is `EmptyCommit`.
- `assert_claim` is sync: sources are preloaded at `tx()`; `about`/`asserted_by` edges to
  nodes whose existence needs a store read are resolved at commit (missing subject/object
  are skipped, a missing asserting person is `UnknownPerson`).
- `Authorized<T>` is only produced by `Authorizer`; never fabricate one here.
- `system_store` is the only raw store handle and requires `Actor::System`.
- Person nodes carry no scopes (tenant-visible); personal data lives in the person's
  PersonProfile/PersonPrivate scope nodes.
- `tx_at` pins a write to an expected head (`HeadMoved` on commit if it moved). `tx_on_behalf`
  (system ctx only) authorizes as system but records the given actor in `CommitMeta`; the
  main-branch rules (agents/skills, ontology) are evaluated against that actor. Callers must
  have verified the actor is entitled to the write.

## Additions (spec 0032)

- `ScopeKind::People(set)` resolves like any scope; the policy rule (members only, any action,
  no role exception) lives in `ko-policy`. Changing the set means rewriting the Scope node.
  `Tx::ensure_scope` finds a scope by kind, so two `People` scopes with equal members would be
  one: create thread-like scopes with `tx.put(Record::new(Scope { id, .. }))` and a fresh id.
- `Graph::tx_on_behalf_at(system, branch, actor, expected_head)` is `tx_on_behalf` pinned to the
  commit a caller read, so a decision made from a read cannot be written over a newer head.
