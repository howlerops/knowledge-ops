# 0044: Postgres control plane: registry, durable job queue, meter

- **Wave:** 19
- **Crate:** new `ko-control-pg` (closed)
- **Depends on:** 0010, 0017, 0038
- **Plan reference:** `docs/PLAN.md` section 3 ("control plane state lives in Postgres")

## Goal

Tenants, model settings, queued jobs and usage are in memory or a JSON file. A restart
loses queued work and usage. Provide Postgres implementations of the existing traits so a
real deployment loses nothing.

**Decision recorded here (write `docs/adr/0011-postgres-job-queue.md`, accepted):** the job
queue is a Postgres table using `SELECT ... FOR UPDATE SKIP LOCKED`, not NATS JetStream as
the plan sketched. One fewer system to run, transactional with the registry, and ample for
the expected volume; revisit if queue throughput becomes the bottleneck.

## Files you own

- `crates/control-pg/**`, `docs/adr/0011-postgres-job-queue.md`

Depend on `ko-control`, `ko-kernel`, and `sqlx` (postgres, runtime-tokio, rustls; use
runtime-checked queries so no database is needed at compile time). The job queue trait
lives in `ko-worker`, which is a higher layer: define the queue here against a small local
trait mirroring `ko_worker::JobQueue`'s methods with jobs as `serde_json::Value`, and say in
your report what adapter `ko-worker` needs (spec 0041 writes it).

## Deliverables

- `migrations/` (plain SQL, numbered, idempotent runner `migrate(pool)` with a
  `schema_migrations` table and an advisory lock so two starting servers do not race).
- `PgRegistry: TenantRegistry` including model settings; same rules and errors as
  `MemoryRegistry` (reuse the shared validation; unique indexes back the slug and domain
  rules so they hold under concurrency).
- `PgMeter: Meter` (append-only `usage_events`, `totals` by interval, an index for it).
- `PgQueue`: enqueue, lease with a visibility timeout (a crashed worker's job becomes
  available again), done, failed with attempt count and dead-letter after 3, `dead`,
  `pending`; FIFO per tenant; at-least-once delivery, documented.
- `PgSessions` implementing `ko-auth`'s `SessionStore` **if** `crates/auth` has landed when
  you get there (check; another agent is writing it now). If its trait is not there or not
  stable, skip this and say so.
- Tenant isolation: every query is keyed by tenant id; a test proves one tenant's rows are
  never returned for another.

## Verification

Postgres 16 is installed in the build environment but its cluster is stopped. Start a
**private** instance for tests (`initdb` into a temp directory under your scratch space,
`pg_ctl` on a random local port or a Unix socket directory you own, as an unprivileged
user if root is refused: `su postgres -c` or `runuser`), never the system cluster. Tests
read `KO_TEST_DATABASE_URL` and are skipped with a clear message when it is unset, so
`scripts/check.sh` stays offline. Run the full suite against your private instance and
report the results; stop the instance and remove its directory when done.

Tests: migrations idempotent and safe when run twice concurrently; registry rules and
concurrency (two creates of one slug: one wins); settings round trip; meter totals and
isolation; queue FIFO, lease timeout redelivery, two workers never get the same job
(concurrent leasing), retry then dead-letter, survives reconnect; the same behavioural
tests the in-memory implementations pass, where they exist, run against these.

Workspace fmt, clippy, tests green (with the PG tests skipped by default).

## Out of scope

Wiring into the server binaries (spec 0041), connection pool tuning, read replicas.
