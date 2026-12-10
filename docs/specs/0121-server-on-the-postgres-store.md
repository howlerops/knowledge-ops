# 0121: `ko-server` can run on the Postgres store

- **Wave:** 57
- **Crates:** `ko-api`
- **Depends on:** 0118
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision changed, 2026-12-06: Postgres becomes the default store; this is step 2 of its list)

## Files you own

`crates/api/src/main.rs`, `crates/api/src/config.rs`, `crates/api/src/serve.rs`,
`crates/api/Cargo.toml` (add `ko-store-pg = { workspace = true }`), `crates/api/tests/**`,
`crates/api/AGENTS.md`, `docs/DEPLOY.md` (the variables table and the paragraph on what
survives a restart), `deploy/.env.example`. If `crates/store-pg` needs a change, stop and
report it. The lead updates `backends/omnigraph/Cargo.lock` and the Helm chart afterwards.

## Behaviour

1. `KO_STORE`: `memory` (today's behaviour, and for now what an unset variable means) or
   `postgres`. Any other value is a start-up error that names the accepted values.
2. With `postgres`: the store is `ko_store_pg::PgStore` on `KO_STORE_DATABASE_URL`, or on
   `KO_DATABASE_URL` when that is unset; neither set is a start-up error. Migrations run
   at start (`migrate` is idempotent and safe with several processes starting together).
   Group commit is on. The URL is never logged.
3. Everything that today assumes the graph dies with the process must be right for a
   store that survives: bootstrap of the dev tenant on a second start (no duplicate
   tenant, admin or seed data), `serve.rs` around the comment "the tenant outlives the
   process, its graph does not", idle exit, and the worker's queue (jobs queued before a
   restart run after it). List every such place you found and what you did.
4. Erasure: the purge path calls the store as before; with this store `purge_history`
   also scrubs the tenant's partition and can fail with "sessions holding old snapshots".
   Make sure that error reaches the erasure job as retryable (it must not be reported as
   done, and not dead-lettered at once), and say how.
5. `GET /healthz` or the start-up log states which store is in use (not the URL).
6. Two server processes on one database and one tenant, both writing: no acknowledged
   write lost, no 404 (the fault spike 0109 found with the bucket store). Use the pattern
   of `tests/two_processes.rs`.

## Acceptance tests (gated on `KO_TEST_DATABASE_URL` like the other Postgres tests; each in its own database or schema, dropped at the end)

- Start, write through the API (chat save, interview, upload), stop, start again on the
  same database: everything is readable, nothing duplicated, a job queued before the stop
  ran.
- 6 as stated, 16 writers across two processes.
- An erasure through the API on this store: the text is gone from search and reads, and
  the purge retried when a scrub could not finish (simulate with an open snapshot).
- `KO_STORE` unset or `memory`: all existing tests pass unchanged.
- `cargo fmt -p ko-api`, `cargo clippy -p ko-api --all-targets -- -D warnings`,
  `cargo test -p ko-api` with and without `KO_TEST_DATABASE_URL`.

## Out of scope

Making `postgres` the default; `ko-server-omnigraph`; search, listing, diff and merge
speed; the load run (next spec); moving a tenant between stores.
