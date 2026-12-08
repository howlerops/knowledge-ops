# ko-store-pg

A `ko_store::Store` on Postgres (spec 0118; prototype and numbers: `docs/spikes/0116-postgres-graph-store.md`).
Closed crate, same layer as `graph`. Stage 1 only: the store, no server wiring, no choice of store per tenant.

## Invariants

- **Tenancy.** Every table has `tenant uuid` first in its key; every statement filters on it
  (`sql.rs` has the tenant as `$1` everywhere; writes bind it from `ctx.tenant()`). Every method,
  public or not, that touches tenant rows takes a `&TenantCtx`. `tests/tenancy.rs` runs two tenants with
  the same node, edge and branch ids through every read and write method (and a tenant without a graph).
  Commit ids hash the tenant, so a commit id of another tenant names nothing (`CommitNotFound`).
- **Commit ids** are the same SHA-256 as `MemoryStore`'s (`ident.rs`, tested offline against it).
- **Reading at a commit** is by lineage (`schema.sql` header): one lookup of the commit's `(line, max seq)`
  segments (cached by commit id; only durably written commits are cached) and one query. Cost of a read does
  not depend on how old the commit is.
- **Writing** is one transaction per commit: lock the branch row `FOR UPDATE` (the single writer per branch that
  `HeadMoved` makes part of the contract), integrity check, rows. A caller with a stale expected head learns
  `HeadMoved` before queueing for the lock.
- No `unsafe`, no `unwrap()` outside tests, typed errors (`PgStoreError`; the trait's `StoreError` for `Store`
  methods, `Backend(msg)` for database errors).

## Tables

`graphs` (one row per tenant; `scrub_xid` is set while a scrub is due), `lines`, `commits`, `branches`,
`node_versions` (structure of a version: type, labels, scopes, deleted; **no text**), `node_text` (props and
search words of a live version; **partitioned by tenant, one partition `node_text_<uuid>` per graph, made by
`create_graph`**), `edge_versions`. `ko_seq` is the global commit sequence. Tests run each in its own schema
(`search_path`), dropped afterwards.

## Purge rule (spec point 3)

`purge_history(before, nodes, versions)`: a stored version is rewritten iff the commit that **wrote** it is
neither `before` nor a descendant of `before` (on any branch, so a side branch forked earlier is rewritten even
if later in time). Versions written by `before` and its descendants are never touched. This is the rule of
`backends/omnigraph/src/purge.rs` (`rebuild`: `replay_rows(.., rewrite_it = !keep.contains(id))`, rows of kept
commits replayed unchanged, the rule function `rewrite` shared with `MemoryStore`) and of the trait docs on `Purge`.

Consequence: a read at `before` or later of a node whose newest version was written *earlier* sees the erased
form, because the stored version is what was rewritten (in the persistent store the engine state at a kept commit
is replayed from the rewritten rows, so it is the same). `MemoryStore` rewrites per-commit snapshots and leaves
the snapshots of kept commits alone, so there such a read still shows the old text; the two agree for the flow
`ko-graph` uses (the erasure commit rewrites the node, then the purge names it): `tests/purge.rs`
`purge_after_an_erasure_commit_agrees_with_memory_store`. The first test there pins the rule above. The
conformance kit does not test the difference.

The purge locks the tenant's branch rows (no commit on an existing branch runs during it), reads the commit graph
inside the transaction, rewrites `node_text` rows and marks `commits.redacted`, and records `graphs.scrub_xid`.
A branch created while it runs and written to at once is not seen; run it again (it is idempotent: 0 versions).

## Erasure in the files (spec point 4): what the crate does

1. Text lives only in `node_text`. A purge `UPDATE`s its rows (tokens too), so no row, no GIN entry reachable by
   a query, and no search result holds the text (`tests/erasure_files.rs`).
2. The old tuples stay in the heap, the TOAST table and the GIN/btree index files until the relation is rewritten
   (spike 0116: also after a plain VACUUM). `scrub(&TenantCtx)` runs `VACUUM (FULL)` on **that tenant's
   partition only** (heap, TOAST, indexes rewritten into new files, old files dropped; other tenants' partitions
   and every other table untouched, tested by relation file path). It takes an ACCESS EXCLUSIVE lock on the
   partition (reads and commits of that tenant wait; `lock_timeout` 30 s, then an error and `scrub` is retried),
   and costs the size of the tenant's text, not of the purge.
3. `purge_history` calls `scrub` by default (`with_auto_scrub(false)` to run it yourself). The trait says a purge
   is atomic; here the rows are, the scrub is a second step: if it cannot finish the call returns an error
   (the erasure then stays pending in `ko-graph` and the job retries; the retry rewrites 0 rows and finishes the
   scrub, because `scrub_pending` stays true).
4. `VACUUM FULL` copies a dead tuple that some snapshot could still see. `scrub` therefore looks, before and after,
   for snapshots at or before the purge's transaction: other sessions of the database (`pg_stat_activity`
   `backend_xmin`), prepared transactions, replication slots and replicas with `hot_standby_feedback`. If there
   are any, `ScrubReport.complete` is false and the text may remain; `scrub_pending` stays true. Tested with a
   real open snapshot: the marker stays in the files until it ends. Sessions of other roles are invisible to
   `pg_stat_activity` unless the role has `pg_read_all_stats`; give it that role, or the count can be too low.
5. Statistics on `props` and `tokens` are set to 0 for each partition: the planner's most-common-value lists
   would otherwise copy text into `pg_statistic`.
6. Every write pins `synchronous_commit = on` in its transaction (`lock_branch` / `begin_durable`), whatever
   the session or server default is.

## What the crate cannot do: the operator's part

- **WAL.** The text was written to WAL when it was committed, and so were the rewrite and the scrub. WAL
  segments are recycled, not erased. Keep `max_wal_size`/archiving so segments older than the erasure period
  are gone (checkpoints advance recycling; archived WAL (`archive_command`, PITR) must expire by retention).
  The test prints how many `pg_wal` files still hold the marker after a scrub; it does not assert it.
- **Backups, base backups, snapshots, replicas.** They hold the text until their retention ends: keep it at or
  below `KO_ERASURE_PURGE_DAYS`. A replica replays the rewrite and the scrub (VACUUM FULL is WAL-logged), but its
  own WAL and backups are the operator's. A replica or slot that holds back the xmin makes `scrub` incomplete.
- **Below the filesystem.** `VACUUM FULL` writes new files and unlinks the old; the old blocks are freed, not
  zeroed. Encrypted volumes, TRIM, and secure deletion are the platform's.
- **Server logs and monitoring.** `log_statement = all`, `log_min_duration_statement`, `auto_explain` and
  similar can log bound parameters. Keep them off for this database, or treat the logs like backups.
- **Other text that a purge does not name.** Only node props are rewritten (that is the `Purge` contract).
  Edge props (`edge_versions.props`), commit metadata (`commits.meta`, messages) and labels are not.
- **Running it.** The crate never schedules anything. The period is stated by the caller (`ko-graph`'s job).
- **Role.** `scrub` needs to own the partition (the role that created the graph, or a member of it).
  `CREATE TABLE`/`ATTACH PARTITION` run in `create_graph`: the role needs CREATE on the schema.
  Partition-per-tenant means one table per graph: fine for the large tenants this store is for, not for tens of
  thousands of small ones.

## Reads by property (spec 0128)

- `nodes_by_prop(ctx, at, ty, key, value)`: candidates come from `node_text_props`, a GIN index
  (`jsonb_path_ops`, `fastupdate = off`) on `node_text.props`, probed with `props @> {key: value} OR props @>
  {key: [value]}`; each candidate (a stored version, of any age) is then joined to `node_versions` on
  `(tenant, node_id, seq)` and kept only if it has the type, is not deleted, is visible in the lineage of the
  ref and is the **newest visible version of its node** (the same two predicates as `BY_TYPE`/`SEARCH`). So it
  is right at a branch, an old commit, after a merge, after the node changed or was deleted, and after a type
  change. A version a purge rewrote is re-indexed by the `UPDATE` (the old entry is dead until the scrub's
  `VACUUM FULL` rewrites the index file), so no ref finds erased text. The rows returned are re-checked with
  `ko_store::prop_matches` (jsonb equality is numeric: `1 = 1.0`; the contract is `serde_json` equality).
- Cost follows the stored versions that match, of any age (history of a matching value counts), not the type
  or the tenant. `fastupdate = off` is deliberate: with the pending list on, every probe reads the whole list
  (up to `gin_pending_list_limit`, 4 MB) and 5,000 to 50,000 nodes cost 140 to 820 buffers; off, 67 to 89.
- Statement shape (spec 0149): `sql::by_prop(tenant)` is a materialised CTE of candidates from the tenant's own
  partition (`node_text_<uuid>`, named from the `Uuid`; the tenant is tested with `IS NOT DISTINCT FROM $1`, a
  filter), then a `LATERAL ... LIMIT 1` probe of `node_versions` by primary key for each candidate, where type,
  deletion, visibility and newest-version are applied. No plan of it starts from the rows of the type. Why not
  `t.tenant = $1`: `props` has no statistics by design and a fresh tenant has none at all, so the planner adds a
  bitmap scan of the partition's primary key on the tenant to the GIN probe: rows and buffers grow with the tenant
  (5,030 rows, 209 buffers at 5,000 claims; 20,030 and 659 at 20,000, custom and generic plan alike). The old
  statement (a join the planner could start from the type) did the same without statistics. There is no planner
  setting in product code any more (`SET LOCAL enable_seqscan = off` is gone; the new shape does not need it).
- Measured (`tests/by_prop_plans.rs`, 10 matches, 5,000 and 20,000 claims, custom and generic plan, with and
  without `ANALYZE`, `object.node` too): 67 to 70 shared buffers, about 30 rows, no Seq Scan, at both sizes.
  `get_nodes` (`GET_NODES`) the same check: 60 buffers, 20 rows, both sizes, all settings.
- `migrate()`: schema.sql makes the parent index `ON ONLY` (instant), then `index_partitions` builds each
  partition's index with `CREATE INDEX CONCURRENTLY` (writers are not blocked; an invalid leftover is dropped
  and rebuilt) and attaches it, under the migrate advisory lock. A partition made later gets its index when it
  is attached. The index holds 32-bit hashes of (path, scalar), not text; it is in the tenant's partition, so
  `scrub` rewrites it. `explain_nodes_by_prop` (doc-hidden) shows the plan.
- Tests: `tests/by_prop.rs` (seeded differential against `MemoryStore` and the type listing at every ref, also
  after a purge; EXPLAIN and timings at 5,000 and 50,000; migration of a database made with
  `tests/fixtures/schema_0118.sql`; commits during a build; an ignored 500,000-node measurement in its own
  database), `tests/erasure_files.rs` (the index finds no erased text; the index file is rewritten by scrub).

## Group commit

`with_group_commit(true)`: commits without an expected head queue per (tenant, branch); one spawned worker writes
up to 64 per transaction (one branch lock, one WAL flush), each its own commit (its own id; parent = the commit
before it in the batch). Commits **with** an expected head are never grouped (one winner per head, `HeadMoved`
for the rest). A caller is answered only after COMMIT returned, with `synchronous_commit = on` pinned, so an
acknowledged commit survives a crash of the process and of the server (given `fsync`, which the operator owns,
and synchronous replication if replicas must not lose it: not set by this crate). A caller whose future is
dropped while waiting may still have its commit written (never a partial one); if COMMIT itself fails or the
connection dies during it, the outcome is unknown to that batch's callers exactly as for a single commit. A
failing batch fails every request in it and stores nothing; a request refused for a dangling edge or as empty
fails alone. Tests: `tests/group_commit.rs`, `tests/durability.rs`.

## What was seen and left for later specs (stage 1 does not do them)

- `search_text` is `tokens && query` on a GIN index, filtered for visibility and newest version, ranked by overlap.
  It is exact (same hits and scores as `MemoryStore` in the differential tests) but its cost grows with the
  matching nodes (spike: 1.7 s p50 at 500,000 nodes); it needs a retrieval path of its own at that size.
- `nodes_by_type` returns every node of the type; use `nodes_by_type_page` (extra, takes a `TenantCtx`).
- `diff` and `merge` load whole snapshots (linear: spike 2.3 s / 3.6 s at 100,000 nodes). Merge now reads on the
  transaction's own connection (the prototype took a second pool connection while holding the branch lock, which
  can deadlock a small pool). Both need a SQL formulation (recursive CTE for ancestors, diff from the commits'
  `changed_nodes`) in a later spec.
- Migration of a tenant between stores and per-tenant store choice are out of scope.

## Tests

`cargo test -p ko-store-pg`: offline unit tests always run; everything else needs
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres` and is skipped with a message otherwise (as in
`crates/control-pg`). Each test makes a schema and drops it. The file-level erasure checks also need the test
process to read the server's data directory (true for the local test server) and `CHECKPOINT` rights; when
either is missing they print `SKIPPED the file checks` and the SQL-level checks still run.

## Reads by a nested property (spec 0137)

- `nodes_by_prop_path` is the one implementation; `nodes_by_prop` calls it with a one-key path. Same statement
  (`BY_PROP`), same index: the two probes are the nested objects `{"a":{"b":v}}` and `{"a":{"b":[v]}}` (`nested_probes`
  in `lib.rs`), because `jsonb_path_ops` hashes whole paths, so a nested containment is as selective as a top-level
  one. Rows are re-checked with `ko_store::prop_path_matches`. No new index, no migration.
- Plan at 50,000 Claim nodes with 10 matching `object.node` (`tests/by_prop_path.rs`): Bitmap Heap Scan on the
  tenant's partition through a BitmapOr of two Bitmap Index Scans on `node_text_<uuid>_props_idx`, then a nested loop
  into `node_versions` by primary key; no Seq Scan, in the custom and the generic plan. Shared buffers 67 at 5,000
  and 89 at 50,000 non-matching nodes; medians about 0.9 ms and 1.4 ms. `explain_nodes_by_prop_path` (doc-hidden)
  shows the plan.

## Reading many nodes at once (spec 0148)

- `get_nodes` runs one statement (`GET_NODES`) per chunk of 5,000 distinct ids: `unnest($2::uuid[])` joined `LATERAL`
  to the newest visible `node_versions` row of each id (`ORDER BY seq DESC LIMIT 1`, the same visibility predicate and
  primary-key probe as `GET_NODE`), then `node_text`. A deleted newest version, or no visible version, is `None`; so it
  is right at a branch, an old commit, after a merge and after a purge, as `get_node` is. Ids are deduplicated before
  the query and the answer is rebuilt in the caller's order. The ref is resolved first, as for `get_node` (cached for a
  commit; a branch costs its lineage lookup, whatever the number of ids).
- Test `tests/get_nodes.rs` counts statements at the wire: the store's pool connects through a TCP relay that counts the
  client's `Execute` and simple `Query` messages. Exactly 1 per call at a commit (lineage cached), lookup + 1 at a
  branch, for 1 or 1,000 ids. It also compares with `get_node` at every ref, before and after a purge, and reads 5,101
  ids (two chunks).

## The job read scope (spec 0155)

- Inside a `ko_store::job_reads` scope `PgStore` answers from memory a read it already answered in that scope, keyed by the
  statement's name, the commit id the read is addressed by and its arguments (`scoped.rs` builds keys and sizes):
  `get_node`, `get_nodes` (per id: shares its entries with `get_node`, reads only the ids not yet read, remembers absent
  ids too), `get_edge`, `nodes_by_type`, `nodes_by_prop` and `nodes_by_prop_path` (one key: path and value), `edges_from`,
  `edges_to` (direction, node, type filter). A result is what the store returned; an error is never remembered.
- Not remembered: `search_text`, `log`, `diff`, `get_commit`, `commit_at`, `branches`, `graph_exists`, `merge`/`commit`
  themselves, `nodes_by_type_page`, `node_history`, the `explain_*` diagnostics, and anything outside the graph tables.
  The lineage of a commit has its own process-wide cache already (commits never change).
- The branch head (`lineage` at `Ref::Branch`, and `resolve`, which inside a scope goes through it) is read once per scope
  and branch. It is forgotten when a commit attempt made in the scope returns (`commit` of any kind including group commit,
  `merge` for the target, `create_branch`, `delete_branch`), whether it succeeded, failed with `HeadMoved` or was cancelled
  (a drop guard). Writes that name a branch read it fresh (`lineage_fresh`: `merge`'s source, `create_branch`'s `from`).
  A commit made by another task (a `tokio::spawn`, another process) is not seen by a scope that has the head: its own commit
  with that head loses with `HeadMoved`, which forgets the head; the job's rerun is a new scope and reads the new one.
- `purge_history` calls `note_purge(tenant)` when it returns (or fails): every scope in this process drops that tenant's
  entries at its next access, and a read in flight across the purge is not stored. What stays: a job that began before another
  process's purge keeps what it read until the job ends, as its snapshot does today (this process cannot see that purge). `scrub` does not change what reads return.
- Cap: 20,000 entries and 64 MiB estimated (`node_bytes`: 160 + type + properties' text; edges 200 +). Past it the scope
  stops remembering; reads answer from the database as before.
- Tests: `tests/job_reads.rs` (statements counted at the wire with the relay now in `tests/common`): one statement for a
  repeated read of each kind, the head read once across N reads, a commit and a `HeadMoved` each forgetting the head and the
  rerun seeing the new head, two concurrent scopes sharing nothing, a spawned task reading without the scope, a purge
  dropping the memory, the cap (entries and bytes), a cancelled scope freeing its memory.

## The type is in the by-property index (spec 0157)

- Cause: the candidates of `by_prop` came from `node_text_props` (GIN over `props` only), so a read of `Memory` by `person`
  fetched every stored version that names the person, of any type (Turn, Claim, Thread ... 3,250 in the spike), and tested
  the type afterwards in the `LATERAL` probe of `node_versions`. Cost grew with the person's history in other types
  (`tests/by_prop_plans.rs`: 2,571 buffers at 1,000 other versions, 48,885 at 16,000, for 30 memories).
- `node_text.ty` (copy of `node_versions.ty`, written by `INSERT_NODES`) and a second GIN index `node_text_typed` over
  `node_text_key(ty, props)` = `{"t": type, "p": props}` (an IMMUTABLE SQL function in `schema.sql`; `btree_gin` would need an
  extension and, with a schema per test, a search path that finds it). The statement probes `{"t": $2, "p": {k: v}}` and the
  array form, built in SQL from `$2`, `$5`, `$6` (the six parameters and their types are unchanged). Two more probes with
  `"t": null` find a version whose `ty` is NULL (written by a build from before the column, or not reached by the backfill),
  so nothing is lost while a rolling upgrade or the backfill runs; they find nothing otherwise (about 16 buffers).
- `migrate()`: `ALTER TABLE node_text ADD COLUMN ty` (instant), the function, the parent index `ON ONLY`; then, per partition
  with no valid typed index, `backfill_ty` (10,000 rows to a statement, each its own transaction, walking the primary key; rows
  already right are not written) and `CREATE INDEX CONCURRENTLY` + attach, under the migrate lock. Cost on a large table: one
  UPDATE of every live text row (a new heap tuple, and new entries in the `tokens` and `props` GIN indexes, since the update
  is not HOT on full pages; WAL about the size of the table) and one index build over the partition. Expect minutes per
  million rows; commits and reads go on during it. A partition that has its typed index is skipped (no scan at startup).
  `node_text_props` is kept (existing tests and old builds use it): it is no longer read by `by_prop` and can be dropped
  in a later spec, which also saves one GIN write per node version.
- A store that has not seen the column (started before `migrate`) writes with `INSERT_NODES_UNTYPED`
  (`PgStore::has_ty_column`, asked until true, then never); `migrate` sets it.
- Plans (`tests/by_prop_plans.rs`): `Memory` by `person`, 30 memories with 3 versions each: 564-572 buffers, 270 rows at 1,000
  and at 16,000 versions of other types (before: 2,571 / 1,180 and 48,885 / 32,270), no Seq Scan, custom and generic plan,
  with and without statistics. `Claim` by `subject` and `Conflict` by `claims` with other types naming the same values:
  87-93 and 27-31 buffers, flat from 2,000 to 20,000. The by-property read of the earlier tests: 83-86 buffers (was 67-70).
  `tests/by_prop_typed.rs`: migrating a database from before the column, a NULL `ty` still found.
