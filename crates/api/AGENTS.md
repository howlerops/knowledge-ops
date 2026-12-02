# ko-api

HTTP, WebSocket and MCP surface; authn and tenant resolution.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-api
    cargo clippy -p ko-api --all-targets -- -D warnings
