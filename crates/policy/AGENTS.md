# ko-policy

Cedar authorization, sensitivity labels, Authorized<T>.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-policy
    cargo clippy -p ko-policy --all-targets -- -D warnings
