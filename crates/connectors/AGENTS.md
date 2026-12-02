# ko-connectors

Connector trait and Slack/Drive/Notion/Jira/Linear/GitHub. CLOSED.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-connectors
    cargo clippy -p ko-connectors --all-targets -- -D warnings
