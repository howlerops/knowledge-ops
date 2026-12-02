# ko-api

HTTP, SSE and MCP surface; authn and tenant resolution. Spec: `docs/specs/0018-api.md`.

Read the root `AGENTS.md` first.

## Commands

    cargo test -p ko-api --no-fail-fast
    cargo clippy -p ko-api --all-targets -- -D warnings
    cargo build -p ko-api --bin ko-server

Dev server (in-memory, refuses to start without a model key; never logs the key or token):

    ANTHROPIC_API_KEY=... KO_DEV_TOKEN=dev-secret cargo run -p ko-api --bin ko-server
    curl -H 'Authorization: Bearer dev-secret' localhost:8080/v1/me

Env: `KO_BIND` (127.0.0.1:8080), `KO_DEV_TENANT` (dev), `KO_DEV_ADMIN_EMAIL`
(admin@dev.example), `KO_DEV_TOKEN` (required), `KO_MODEL` (claude-sonnet-5-5), `RUST_LOG`.

## Invariants

- Thin: handlers authenticate (`auth::Authed`), build the caller's `TenantCtx` and call
  `ko-worker`'s runtime. No engine logic here.
- The tenant comes only from the bearer token (`Authenticator` -> `Identity`). No body, query
  or path field selects a tenant. Unknown person in the tenant is 403.
- Errors are `ApiError` `{error, code}` with fixed messages (`error.rs`); the `Display` of a
  lower error is only logged (5xx). A node the caller may not read is a 404 identical to a
  missing one (reads go through `View`). Someone else's interview is also 404.
- Branches, diffs, merge and the ledger need `Action::Merge` (lead/admin): they show
  cross-person metadata. Diff entries are filtered per node through the caller's view.
- `/v1/ask`: a `StepSink` forwards each `Step` into an mpsc channel feeding the SSE response;
  the engine runs in a spawned task, so `ack` is flushed before the rest of the work. The
  `data:` of an event is the step's inner payload (the event name carries the variant).
- MCP agent writes go to `agent/<agent id>` only (`propose_claim`); main is protected by the
  graph layer. The default agent id is the first 16 bytes of SHA-256(token).
- Inline worker (`worker_inline`) runs queued jobs to idle after successful mutations.
- Bodies are limited to 1 MiB (`ApiJson`, and a `DefaultBodyLimit` layer for `/mcp`).
- Tests drive the router with `oneshot`; no sockets. `tests/common` holds the scripted model
  (`MockChat` keyed on `Purpose`) and the HTTP helpers.
- `m1_demo` keeps all ten spec steps. Assertions blocked by a lower-crate gap go through
  `Gaps` so later steps still run; the test fails at the end listing them. Do not weaken them.
