# ko-kernel

Kernel ontology types, ids, TenantCtx. The shared contract; depends on nothing internal.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-kernel
    cargo clippy -p ko-kernel --all-targets -- -D warnings
