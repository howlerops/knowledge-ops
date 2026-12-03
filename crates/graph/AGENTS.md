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

## Sealed sources and erasure (spec 0039)

- `Graph::with_vault(vault)`: with a vault, a Source written through `Tx::put`/`put_node`/`add_source`
  with `Inline` content is held aside (never in the `ChangeSet`) and, at commit, after every check has
  passed, sealed under key id `source:<source id>` and stored as `SourceContent::Sealed`. So the
  plaintext is in no commit. A Source written as `Shredded` destroys its key at commit (this is how
  connector deletions erase for real). Sealing under an erased source's id fails (`Vault(Shredded)`).
- Reads open: `View` (`node`, `record`, `records`, `nodes_of_type`, `out`/`inn`, `search`) and
  `Graph::open_source(system_ctx, at, id)` return `Inline` when the key exists and `Shredded { at }`
  when it does not. Callers above the graph never see `Sealed`. Anything that reads Source nodes from
  `system_store` directly sees `Sealed` and must go through `open_source` for the content. A sealed
  source read on a graph without a vault is `GraphError::VaultMissing`, never ciphertext.
- `erase_source(ctx, id, now)`: allowed for the source's own author (`Actor::Person`), or when policy
  grants `Action::Erase` (admins; scopes do not apply, labels do), or system. Shreds the key first
  (so a failed commit is retried, never left readable), then one commit on `main`: the source becomes
  `Shredded { at: now }` and every non-retracted claim derived from it whose other sources are all
  gone or shredded becomes `Retracted`. Nothing is deleted; DERIVED_FROM edges stay. Returns the
  retracted claim ids for the caller to settle beliefs and packs. Idempotent (`already_erased`, no commit).
- Old commits keep the ciphertext, and without the key it is unreadable: time travel to before an
  erasure returns `Shredded`, not the text. Sources written before a vault was configured stay in the
  clear in old commits; erasing them only tombstones the head.
- `erase_person(ctx, person, now)`: checks every source authored by the person first, then erases each
  (one commit per source). The Person node stays: the directory entry is not knowledge, so erasing a
  person's knowledge does not remove the person from the directory.
- Search never sees source text: the stored node holds only base64 ciphertext.
