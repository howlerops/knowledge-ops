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

## Short leases, heartbeat, take_waiting, abandon (spec 0111)

- `DEFAULT_LEASE` is now 30 s (was 300). A holder renews the lease with
  `JsonJobQueue::heartbeat(id)` every `heartbeat_every()` = lease / 3 (10 s), so three missed beats
  are needed to lose a live job, and a job of a dead process is offered again within 30 s (counting
  one failed attempt, as before). `heartbeat` sets `lease_expires_at = now() + lease` for a
  `leased` row only. `JsonJobQueue::heartbeat_every` defaults to `None`.
- `take_waiting(tenant, max, pick)`: reads the tenant's oldest `TAKE_SCAN` (1000) `queued` rows in
  `position` order (no lock), applies `pick(&Value)` in Rust (once per candidate, no await, stops at
  `max`), then leases the chosen ids in one `UPDATE ... FROM (SELECT ... FOR UPDATE SKIP LOCKED)`
  that re-checks `state = 'queued'`, so a row another process leased or locked meanwhile is just not
  returned. Only `queued` rows are candidates (an expired lease would count a failed attempt and a
  job that failed is never run in a group). Result is in queue order. `pick` takes
  `&(dyn for<'v> Fn(&'v Value) -> bool + Send + Sync)` (`async_trait` needs the `for<'v>`).
- `abandon(id)` is synchronous: it spawns `UPDATE jobs SET state='queued', lease_expires_at=NULL
  WHERE id=$1 AND state='leased'` on the current Tokio runtime (`Handle::try_current`) and keeps the
  `JoinHandle`; the job keeps its `position` and `attempts`. `PgQueue::flush().await` waits for those
  tasks (call it on shutdown; tests use it instead of waiting). With no runtime, or a runtime that
  is shutting down and drops the task, nothing is written and the lease expires on its own (at most
  30 s, then one failed attempt is counted). A late `abandon` after the lease expired and was taken
  by another worker would release that worker's lease (no lease token): the job could run twice
  (at-least-once already holds; handlers are idempotent).
- `Cargo.toml` gained `tokio = { workspace = true }` (for `Handle::try_current` and `spawn`).
- Tests: `tests/lease.rs` (gated by `KO_TEST_DATABASE_URL` like the others; lease aging is done
  with SQL on `lease_expires_at`, no sleeping).

## `has_unfinished` (spec 0136)

- `JsonJobQueue::has_unfinished(tenant)` is one `SELECT EXISTS` on `jobs (tenant_id, state)`
  (`jobs_tenant_state`, migration 3: an index-only scan, no new index needed). The default body
  lists via `unfinished()`; override it in every queue that can answer cheaply.

## Held jobs and `enqueue_once` (spec 0164)

- Migration 6 adds `jobs.not_before` and `jobs.kind` and the index `jobs_tenant_kind_queued`. `enqueue_at` stores them.
  `lease(only, at)` skips a queued row whose `not_before` is after `at` (the caller's clock, else `now()`), and the rows
  behind it are leased. `failed` requeues with the same `not_before`.
- `enqueue_once(tenant, kind, ..)` runs in one transaction under `pg_advisory_xact_lock` on (tenant, kind): if a
  `queued` row of that kind exists it returns its id and `false` and changes nothing; a leased row does not count.
- `has_unfinished_due(tenant, now)` is `has_unfinished` without queued rows held past `now`. Tests: `tests/queue_delay.rs`.

## A due refresh goes first (spec 0168)

- No migration. `lease` locks the oldest leasable job (`first`, as before), then looks for a queued row of the same
  tenant whose `kind` is in `PROMOTED_KINDS` (`pack_refresh`, `pack_refresh_retry`), `not_before <= at`, position after
  `first`, with no available job of that tenant between `first` (included) and it whose payload has a key in
  `ERASURE_PAYLOAD_KEYS` (`Settle`, `PurgeErased`; they are queued without a `kind`, so by payload). That row is leased
  instead (`FOR UPDATE OF .. SKIP LOCKED`; a locked refresh falls back to `first`). The payload lookup runs only when a
  due refresh exists. Both lists must match `ko_worker::Job` (test in `ko-api`). Tests: `tests/queue_due_first.rs`.

## A pack refresh beside the lane (spec 0180)

- `JsonJobQueue::next_refresh_for_at` and `next_lane_for_at` (defaults: none; `next_for_at`)
  carry the refresh rules across every process that shares the table: one refresh (`kind`
  `pack_refresh` or `pack_refresh_retry`) of a tenant leased and alive at a time; refresh and
  erasure job (`Settle`, `PurgeErased`, found by payload key) never leased and alive together,
  either way; a refresh does not pass an erasure job queued before it; an erasure job that
  waits for a refresh holds back the tenant's later jobs. "Alive" is a lease that has not
  expired; an expired one blocks nothing and is taken again with a failed attempt counted.
- The rules read the table, so each of the two leases takes `pg_advisory_xact_lock(LEASE_LOCK)`
  in its own transaction first (one short statement; no schema change, no new index). The old
  `next`, `next_for`, `next_for_at` do not take it and apply no rule: a process that uses only
  those is not protected from another.
- `take_waiting` does not lease an erasure job while a refresh of its tenant is alive.
- `ko-api`'s `PgJobQueue` and `SharedJobQueue` must forward the two methods (decode as `next_for_at`
  does); until they do, a server has only the in-process rules.

## Change requests (specs 0220 to 0223)

- `src/dev.rs`: `PgDevRequests` with plain row types; `ko-api`'s `dev/pg.rs` adapts it to
  `ChangeRequests`, like `PgTicketStore`. Migrations 8 to 11: `dev_change_requests`, `dev_runs`
  (builds counted per calendar month, UTC), `dev_events`, `dev_notifications`, `dev_screenshots`,
  `dev_canaries`, `dev_shape_calls`, `dev_access`, `dev_access_changes`.
- Limits hold across processes: filing counts and inserts under `pg_advisory_xact_lock` keyed by
  the person; choosing the next request to dispatch is one transaction under one advisory lock
  (count dispatched, move the oldest waiting by approval time, then creation). Tests:
  `tests/dev_requests.rs` (two pools), `tests/dev_access.rs` (an access change and its audit row
  commit together or not at all).
- `requester_email` is stored (normalised) for notifications and never returned by a route.
  `erase_person` blanks name, slug and address on a person's requests.

