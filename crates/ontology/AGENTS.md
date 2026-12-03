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
