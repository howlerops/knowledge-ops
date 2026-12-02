# ko-models

ModelProvider trait and implementations (Anthropic, OpenAI-compatible, recorded).

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-models
    cargo clippy -p ko-models --all-targets -- -D warnings
