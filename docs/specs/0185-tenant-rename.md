# 0185 (code): an admin renames the tenant

- **Wave:** 106
- **Crates:** `ko-control`, `ko-control-pg`, `ko-api`
- **Depends on:** 0183
- **Plan reference:** `docs/HANDOFF.md` (Fly deployment: the header says "Dev")

## Files you own

`crates/control/`, `crates/control-pg/`, `crates/api/src/` (not `files.rs`),
`crates/api/tests/tenant_rename.rs` (new), `crates/api/AGENTS.md`.

## Problem

A tenant's display name is set once, when the tenant is created. `KO_DEV_TENANT_NAME` is
read only when the dev tenant is first created, so the deployed app still shows "Dev"
after the setting was changed to "Acme Inc.". There is no route to change the name.

## What to build

1. **Registry**: a way to change a tenant's display name (slug and id never change), on
   the file registry and on the Postgres registry, with the same validation as creation
   (trimmed, non-empty, a sane length limit; reject control characters). Additive API only.
2. **Route**: `PATCH /v1/tenant` with body `{"name": "..."}`; admin role only (403
   otherwise); answers 200 `{"slug": "...", "name": "..."}`; 422 (or the crate's usual
   validation status) for a bad name. `GET /v1/me` shows the new name at once, in every
   server process that shares the registry (no stale cache beyond what the registry
   already has; say what it is). Write an audit record if the crate audits admin actions.
3. **Start-up**: when `KO_DEV_TENANT_NAME` is set and the dev tenant already exists under
   another name, the server renames it at start and logs one line. Unset: no change.
4. Tests (offline): rename by an admin, refused for a non-admin, validation, `/v1/me`
   reflects it, start-up rename of an existing dev tenant, and the Postgres registry
   (run when `KO_TEST_DATABASE_URL` is set, like the crate's other DB tests).

## Acceptance

`cargo fmt`, `cargo clippy -p ko-control -p ko-control-pg -p ko-api --all-targets -- -D warnings`,
`cargo test -p ko-control -p ko-control-pg -p ko-api` pass (with and without
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`).
