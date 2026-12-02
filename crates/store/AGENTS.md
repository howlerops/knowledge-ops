# ko-store

Graph storage, ledger (commits), branches and merge behind the Store trait.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-store
    cargo clippy -p ko-store --all-targets -- -D warnings
