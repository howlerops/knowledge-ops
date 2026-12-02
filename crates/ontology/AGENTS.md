# ko-ontology

Per-tenant domain ontology: generation, validation, diff, migration.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-ontology
    cargo clippy -p ko-ontology --all-targets -- -D warnings
