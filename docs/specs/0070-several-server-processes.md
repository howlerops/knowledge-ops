# 0070: Several server processes on one database

- **Wave:** 32
- **Crates:** `ko-control-pg`, `ko-api`
- **Depends on:** 0065
- **Plan reference:** `docs/PLAN.md` deployment; `docs/DEPLOY.md`

## Goal

With `KO_DATABASE_URL` set, two `ko-server` processes can serve one deployment. Today the
one-time download ticket (`crates/api/src/download.rs`, spec 0065) lives in one process's
memory, and nothing has ever run two processes against one queue and one session table.

## Files you own

`crates/control-pg/**`, `crates/api/src/download.rs`, `crates/api/src/config.rs` (wiring of
the ticket store only), `crates/api/tests/two_processes.rs` (new), `docs/DEPLOY.md` (the
paragraph on replicas only). `crates/api/src/files.rs` only where it calls the ticket store.

## Behaviour

1. A `TicketStore` trait (in `ko-api`, or lower if layering needs it) with the in-memory
   implementation as today and a Postgres one in `ko-control-pg` (a migration adds the
   table). Take is atomic: a ticket redeems exactly once across processes, expires after
   the same 60 seconds, and only its hash is stored.
2. With `KO_DATABASE_URL` the Postgres store is used; without it, the in-memory one.
3. Two server processes on one database: a cookie session made on one is honoured on the
   other; a ticket issued by one redeems on the other, once; a job queued by one is run
   exactly once whichever process takes it (interview work, purge); a job claimed by a
   process that dies is taken again after its lease.
4. `crates/worker/AGENTS.md` notes that `unfinished()` on the Postgres queue may be empty
   so a purge can be queued twice: make `unfinished()` real on the Postgres queue if it is
   in your lane, otherwise report.

## Acceptance tests

Tests that need Postgres read `KO_TEST_DATABASE_URL` and are skipped (printing that they
were skipped) when it is absent, like the existing `ko-control-pg` tests. A database is
running here: `postgres://ko@127.0.0.1:55432/ko_test` (user `ko`, no password; create your
own database beside it rather than dropping tables others use).

- `a_ticket_redeems_once_across_two_stores_and_expires`
- `only_the_hash_of_a_ticket_is_stored`
- `two_processes_share_sessions_tickets_and_run_each_job_once` (starts two real
  `ko-server` processes on ports you pick above 21000)
- `a_job_whose_worker_died_is_taken_again_after_its_lease`

## Out of scope

Tenant graph storage shared between processes (each tenant's graph is still opened by one
process; say in DEPLOY.md what that means for replicas). Leader election.
