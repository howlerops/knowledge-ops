# ko-belief

Claim belief scoring: deterministic log-odds updates from evidence.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-belief
    cargo clippy -p ko-belief --all-targets -- -D warnings
