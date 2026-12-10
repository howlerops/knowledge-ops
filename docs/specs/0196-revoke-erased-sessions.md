# 0196 (fix): an erased person's sessions and tokens stop working

- **Wave:** 108
- **Crates:** `ko-auth`, `ko-api`, `ko-graph` (`person_mark.rs` only)
- **Depends on:** 0189

## Files you own

`crates/auth/**`, `crates/api/src/auth.rs`, `crates/api/src/signin.rs`,
`crates/api/src/session*`, `crates/api/src/erasure*`,
`crates/api/tests/erased_sessions.rs` (new), `crates/graph/src/person_mark.rs`. Other
`crates/api` files are being edited by other workers (`files.rs`, `main.rs`): do not
touch them; describe needed changes exactly.

## Problem

Since 0189 an erased person cannot sign in or save, but a session or token issued before
the erase still reads everything that person could read.

## What to build

1. Every authenticated request by an erased person is refused (403 `person_erased`),
   reads included, on every route family (REST, MCP, streaming, voice if present),
   checked where authentication happens so no route can forget it. Keep the cost low:
   one cheap lookup a request at most, or a cache invalidated by the erase (say how it
   stays correct across two server processes and how long a stale session can live at
   worst; the bound must be seconds, not minutes).
2. Sessions and API tokens of the person are revoked at erase time where the session
   store allows it (list each kind of credential: browser session, personal token, SCIM
   or service tokens that act for a person, the dev token) and say which cannot be
   revoked and are covered only by the check in 1. The dev token's admin identity must
   not be erasable into a lock-out by accident: state what happens and guard it if
   needed.
3. `restore_person` (system only) makes sign-in possible again; old sessions stay dead.
4. Tests for each credential kind and route family, memory and Postgres.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test -p ko-auth -p ko-api -p ko-graph`, with
and without `KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
