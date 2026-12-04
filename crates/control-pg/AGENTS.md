# ko-control-pg

Postgres implementations of the control plane: registry, job queue, meter. CLOSED.

Read the root `AGENTS.md` first. The spec is listed in `work/items/`.

## Commands

    cargo test -p ko-control-pg                      # PG tests skip when KO_TEST_DATABASE_URL is unset
    KO_TEST_DATABASE_URL=postgres://user@127.0.0.1:PORT/db cargo test -p ko-control-pg
    cargo clippy -p ko-control-pg --all-targets -- -D warnings

Tests create one schema each (`search_path` set per connection) and drop it, so they run in
parallel against any database. Never point `KO_TEST_DATABASE_URL` at production.

## Invariants (spec 0044, ADR 0011)

- Queries are runtime-checked (`sqlx::query`, no `query!`); SQL strings are `&'static str`.
- `migrate(pool)` applies `migrations/NNNN_*.sql` (embedded in `MIGRATIONS`) in one
  transaction under `pg_advisory_xact_lock`; append new files, never edit shipped ones.
- `PgRegistry` mirrors `MemoryRegistry`; the slug rule is duplicated from `ko-control` (its
  `TenantTable` is private), backed by CHECK and UNIQUE constraints. Change both together.
- `PgMeter::record` cannot fail by trait, so it logs and drops; use `try_record` to see errors.
- `PgQueue` is at-least-once: leases expire on the database clock, an expired lease counts as a
  failed attempt, dead-letter after `MAX_ATTEMPTS` (3). `JsonJobQueue` mirrors
  `ko_worker::JobQueue` with `serde_json::Value` jobs and explicit tenant; the adapter lives
  in `ko-worker`.
- `PgSessions` implements `ko_auth::SessionStore` (migration 0004): only the SHA-256 of the id is stored; time comes from an injected `ko_auth::Clock`.
- `PgTickets` (migration 0005, spec 0070): one-time download tickets for several server processes.
  The key is the SHA-256 of the ticket (the store hashes; callers pass the ticket). `take` is one
  `DELETE ... RETURNING`, so a ticket redeems once across processes; a take for another file or after
  expiry still spends it. Time is an injected `ko_auth::Clock`. The file is a bare `Uuid` (`ko-files`
  is a higher layer); the `TicketStore` adapter is in `ko-api`.
- `JsonJobQueue::unfinished` (default: none) lists queued and leased jobs; `PgQueue` implements it.
  Tests: `tests/tickets.rs`, `tests/processes.rs` (a lease taken again after its worker died, each
  job leased by one of two pools, `unfinished`).
- `JsonJobQueue::next_for(tenants)` (spec 0075) leases only jobs of those tenants (default: ignores
  the filter; an empty list leases nothing); `waiting_outside(tenants)` lists jobs waiting for
  others (default: none). A job outside the list is not touched: no lease, no attempt, no dead-letter.
  Test: `tests/processes.rs::a_lease_is_limited_to_the_tenants_the_caller_serves`.
