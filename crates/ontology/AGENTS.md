# ko-ontology

Per-tenant domain ontology: generation, validation, diff, migration.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-ontology
    cargo clippy -p ko-ontology --all-targets -- -D warnings

## Invariants

- One node per def (`OntologyType`, `OntologyRelation`); the def's fields are the node's top-level
  props (including `name`) so branch merges are field-wise. Node ids are UUID v5 over a fixed
  namespace and `type:<name>` / `relation:<name>`. Never change the namespace.
- Nothing here writes to `main`. `propose*` check the ontology and parse the reply before
  creating `ontology/<slug>`; invalid output writes nothing. Slug is validated before any model call.
- `check` is the single source of structural rules; the system prompt in `propose.rs` restates
  them. Keep both in step.
- `describe` and `OntologyDiff::render` are deterministic (sorted by name); prompts depend on it.
- `PropKind` serialises snake_case (`"text"`, `{"enum": [...]}`, `{"ref": "T"}`); PascalCase is
  accepted on input.
- `validate_node` passes kernel types and the two ontology storage types unconditionally.

- (0034) `name` is a built-in text prop of every domain entity: `validate_node` accepts it,
  `describe` states it, `check` flags a type that defines `name` with a non-text kind. `Topic`
  (`TOPIC_TYPE`) is a built-in domain type with only `name`; it cannot be defined by a proposal.
  Relations may join domain types or `Person` only (`KernelRelationEnd`). Dates accept RFC 3339
  and `YYYY-MM-DD`. `value_matches_kind` is exported for per-prop tolerance in ingest.

- (0060) `PropKind` is read leniently (`PropKind::from_json`): any case, `string`/`boolean`/
  `datetime`/`integer`, a one-key object naming a plain kind with a stray value
  (`{"date": "RFC 3339"}`, the shape glm-5.4 sent), `{"type": "date"}`, `enum(a|b)`, `ref(T)`.
  It still serialises canonically. `propose*` asks the model again (at most three requests in
  all) when a reply does not parse (`SchemaViolation`), with the reason, before failing.

## Cached load (spec 0107)

- `load(store, ctx, at)` caches in `storage.rs` (process-wide, mutex held only for one lookup or insert,
  never across an await). Key: (address of the store value, tenant, commit id); a branch ref is resolved
  to its commit first (one `resolve`), a `Ref::Commit` is used as is. Bounded at `CACHE_CAPACITY` (256)
  entries, least recently used first. `changes_to` is not cached (it reads the branch head to write).
- Tenants: the tenant is in the key. Two stores never share an entry (the store address is in the key); a
  reused address with the same tenant and commit id names the same content, because a commit id hashes
  the whole history.
- Purge: ontology nodes are never named by a purge (they hold no derived text), so the cached value is the
  same before and after one. `storage::forget_cached(ctx)` drops a tenant's entries and refuses inserts
  from loads that began earlier (unit-tested in `storage.rs`), but it is NOT exported: `lib.rs` was
  outside the 0107 lane. Export it (add it to the `pub use storage::{..}` line) and have the worker call
  it after a purge so correctness does not rest on the sentence above.
- Callers get a clone of the cached `Ontology` (small), so mutation by a caller cannot reach the cache.
