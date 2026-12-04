# 0075: A queued job is only taken by a process that holds the tenant's graph

- **Wave:** 34
- **Crates:** `ko-control-pg`, `ko-worker`, `ko-api`
- **Depends on:** 0070
- **Plan reference:** `docs/DEPLOY.md` "Several server processes"

## Goal

Spec 0070 showed two processes sharing one Postgres queue. It also showed the hazard: a
job leased by a process that does not hold the tenant's graph fails there, and after three
attempts it is dead-lettered, so interview work or a purge can be lost the moment someone
runs a second replica (or during a rolling restart, when two processes overlap). After
this spec that cannot lose work, and queued work is drained without waiting for the next
request.

## Files you own

`crates/control-pg/**`, `crates/worker/src/` files that implement the job queue, leasing
and the tick (not `tenant_models.rs`, not `tenant/interview_work.rs`),
`crates/api/src/serve.rs`, `crates/api/tests/two_processes.rs`, `docs/DEPLOY.md` (the
"Several server processes" paragraph), the AGENTS.md of those crates (your sections).
`crates/api/src/config.rs` belongs to another worker (0076) in this wave: if you need a
line there, report it instead.

## Behaviour

1. A process leases only jobs of tenants it can serve. For `ko-server` (in-memory graphs)
   that is the tenants whose graph it holds; for a persistent host it is every tenant whose
   data directory it has opened. A job it cannot serve is left for another process and its
   attempt count is not increased.
2. A job nobody can serve is not dead-lettered; it stays queued and is visible (a count in
   the admin view or log line at warn, once per tick, with the tenant id and job kind, no
   text).
3. A background drain: the process polls the queue on an interval (configurable, default a
   few seconds; injected clock or explicit tick in tests, no sleeps) so queued work runs
   without a later request.
4. The 300 s lease becomes a setting with the same default.
5. `two_processes_share_sessions_tickets_and_run_each_job_once` still passes, and a new
   test shows a job for a tenant only process A holds is never taken by B and completes on A.

## Acceptance tests

- `a_job_is_not_leased_by_a_process_that_cannot_serve_its_tenant`
- `a_job_nobody_can_serve_stays_queued_and_is_reported`
- `queued_work_is_drained_without_a_request`
- `two_processes_never_dead_letter_each_others_jobs` (needs `KO_TEST_DATABASE_URL`;
  Postgres at 127.0.0.1:55432 user `ko`; make your own database)

## Out of scope

Sharing tenant graphs between processes; leader election; changing `replicas`.
