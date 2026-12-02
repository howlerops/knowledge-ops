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
