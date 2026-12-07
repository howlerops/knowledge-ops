# 0136: a save does not read the whole queue

- **Wave:** 65
- **Crates:** `ko-worker`, `ko-control-pg`, `ko-api`
- **Depends on:** 0133
- **Plan reference:** `docs/spikes/0133-load-after-reads-by-property.md` (cost 2);
  `docs/adr/0016-scaling-a-large-tenant.md`

## Files you own

`crates/worker/src/queue.rs`, `crates/worker/src/tenant.rs`,
`crates/worker/src/tenant/erasures.rs`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`,
`crates/control-pg/src/queue.rs`, `crates/control-pg/src/schema.sql` (and the migration code
next to it, if an index is needed), `crates/control-pg/tests/**`,
`crates/control-pg/AGENTS.md`, `crates/api/src/routes.rs`, `crates/api/src/config.rs`,
`crates/api/src/shared_queue.rs`, `crates/api/src/idle.rs`, `crates/api/src/serve.rs`,
`crates/api/src/admin.rs`, `crates/api/tests/**` (new files only, plus
`tests/common/mod.rs` where a queue wrapper there needs the new method),
`crates/api/AGENTS.md`.

Not `crates/api/src/main.rs` and not `crates/api/tests/store_wrapper_forwards.rs`.

## The fault

`work_state` (`crates/api/src/routes.rs`), called by every chat save (`chat.rs`, two
places) and file save (`files.rs`), asks `JobQueue::unfinished()` for every unfinished job
of every tenant, decodes each payload, and looks for one of this tenant. On Postgres that
is `SELECT id, tenant_id, payload, attempts FROM jobs WHERE state IN ('queued','leased')`
with no tenant filter. Load run 0133 saw it in 4 of 19 non-idle samples of the save path
with 5,100 to 7,700 jobs queued. The cost follows the queue length of the whole
deployment, which is highest exactly when the server is behind.

## Change

1. `JobQueue` gains a method that answers "does this tenant have an unfinished job"
   without listing (suggested: `async fn has_unfinished(&self, tenant: TenantId) -> bool`),
   with a default body over `unfinished()` so other implementations keep working. Every
   implementation and every wrapper in the product code overrides or forwards it:
   the in-memory queues in `ko-worker`, the adapter in `crates/api/src/config.rs`,
   `crates/api/src/shared_queue.rs`. A wrapper that leaves it to the default silently
   keeps the old cost (that is what happened to `Store::nodes_by_prop` in 0133): add a
   test that would catch a missing forward (a counting inner queue is enough here).
2. `PgQueue` answers it with one `SELECT EXISTS (.. WHERE tenant_id = $1 AND state IN
   ('queued','leased'))` that Postgres answers from an index. Check the existing indexes
   in `schema.sql`; add one only if the plan needs it, and then through the crate's
   existing migration path so a database created before still gets it. Show the plan
   (`EXPLAIN`) on a table with 20,000 queued jobs of other tenants in your report.
3. `work_state` uses it. Its answer is the same as today for every input, including a
   queue that cannot answer (reads as stored).
4. Look at the other callers of `unfinished()` in the product code
   (`crates/worker/src/tenant.rs` about 619, `tenant/erasures.rs` about 251,
   `crates/api/src/idle.rs` 465, `serve.rs` 374 and 625, `admin.rs` 426). For each say
   in the report: how often it runs, what it needs from the list, and whether it should
   move to a narrower question. Move the ones that run per request or per job and need
   only a per-tenant or an emptiness answer, if that is a small change with the same
   result; leave and report the rest. Do not change behaviour.

## Acceptance tests

- With a counting queue: a chat save and a file save make no `unfinished()` call.
- `PgQueue` (needs `KO_TEST_DATABASE_URL`; follow how the crate's other tests are
  gated): true for a tenant with a queued job, true with a leased one, false with only
  done/dead ones, false when only another tenant has jobs.
- Every existing test passes unchanged; if one must change say which and why.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  `ko-worker`, `ko-control-pg`, `ko-api` (with and without `KO_TEST_DATABASE_URL`);
  `python3 scripts/check_deps.py`.

## Out of scope

The store. How fast the worker drains. `crates/api/src/main.rs`.
