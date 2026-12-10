# Spike 0193: the scrub after an erase in bounded steps

Spec 0193. After an erase the erased text is removed from Postgres data files by `VACUUM FULL` of
the tenant's text partition (`PgStore::scrub`, called by the API's `ScrubbingStore`). It held
`ACCESS EXCLUSIVE` on the partition for the whole rewrite, about 26 ms a MB, so the tenant's reads
and commits waited for as long as the rewrite took (spike 0190, "Still unbounded").

## What was chosen, and what was not

| Option | Verdict |
|---|---|
| Hash sub-partitions by node id, `VACUUM FULL` of the ones that held erased rows | Blocking is still size / N, so it still grows with the tenant. Every by-property probe would hit N indexes (the buffer tests of specs 0149 to 0160 would regress), and the existing tenant partitions would have to be split (a data move). Not chosen. |
| Overwrite in place, then let vacuum reclaim | Postgres updates never overwrite; plain vacuum moves tuples and leaves the bytes in the free space (spike 0116). No SQL way to zero a tuple. Not possible. |
| Segment partitions of bounded size | Bounded, but reads by id probe every segment: read cost grows with the tenant. Not chosen. |
| **Copy the live rows to a new table while the old one serves, swap in milliseconds, drop the old files** | Chosen. Reads and commits are unaffected except inside the swap. Work is O(tenant) per scrub, as `VACUUM FULL` was, but it blocks nothing. |

## How it works (`crates/store-pg/src/rebuild.rs`, module docs)

State is one row in the new table `scrub_runs` (at most one per tenant) plus the shadow table.

1. **begin**: `node_text_<uuid>_next` (same columns, primary key, three GIN indexes, storage settings,
   statistics off, CHECK equal to the partition bound), not attached. Watermark: the sequence value
   read between two lockings of the tenant's branch rows, so every commit at or below it has finished.
2. **copy**: key-ordered batches of 1,000 rows, each its own transaction, up to the watermark.
3. **catch up**: rows written since are found through `commits.changed_nodes` and copied by primary-key
   probes, 200 commits a chunk, each to a fresh safe watermark.
4. **swap**: when 300 commits or fewer are left, one transaction: branch locks, snapshot check,
   `DETACH PARTITION`, the last commits, renames, `ATTACH PARTITION` (no scan: the CHECK implies the
   bound), run set to phase `drop`. `lock_timeout` 400 ms, retried after 25 ms.
5. **drop**: `DROP TABLE` of the detached old table (heap, TOAST, indexes) and
   `graphs.scrub_xid = NULL`, one transaction. Only now is `scrub_pending` false.

A purge that rewrites rows while a run is copying deletes the run and drops the shadow in its own
transaction (what was copied holds the text it is about to rewrite). The next step begins again.

## What "gone from the data files" guarantees

Before (`VACUUM FULL`) and after, the same statement: when the scrub reports complete, no file of the
tenant's text relation (heap, TOAST table, indexes) holds an erased tuple, because those relations
were rewritten or dropped. Same rules for what it cannot reach: WAL, backups, replicas, freed
filesystem blocks (not zeroed), server logs. The existing `erasure_files.rs` tests pass unchanged
(marker in heap, TOAST and index files before; absent after; another tenant's relation untouched; an
older snapshot keeps the text and is reported). The new tests check the files of the old table
directly: they are gone after the drop.

The shadow never holds erased text: a run starts after the purge committed (the scrub is due only
then) and only inserts, so it has no dead tuples.

Not the same, stated plainly:

- **Row transaction ids.** `VACUUM FULL` keeps them; the copy writes new ones. A REPEATABLE READ or
  SERIALIZABLE transaction that started before the swap and had not yet read `node_text` sees none of
  the copied rows afterwards (its snapshot is older than their inserts). A transaction that already
  read `node_text` (or `pg_dump`, which locks every table first) holds a lock the swap waits for, so it
  is safe. The app uses no such transactions; an operator's long snapshot reading `node_text` for the
  first time across a swap would see an empty tenant until it ends.
- **Cost.** Every scrub writes the whole live partition again, as `VACUUM FULL` did, plus index
  maintenance row by row (the shadow's indexes exist before the copy so that a step has bounded time).
  WAL volume is about the partition's size or more. The copy sleeps about as long as it works, so that
  the write-ahead log does not bring checkpoints every few seconds (without the pause the 30,000-record
  run saw commits wait up to 6.7 s behind them).
- **Branches** created and committed to inside the milliseconds of a watermark read are covered by the
  double locking; a purge, as before, does not see a branch created while it runs.
- **`migrate`'s `ty` backfill** (an `UPDATE` of old rows) that runs during a copy is not carried over;
  those rows keep `ty = NULL`, which reads already handle (spec 0157).

## Schema change and migration

`scrub_runs` (schema.sql, `CREATE TABLE IF NOT EXISTS`, listed in `SCHEMA_OBJECTS`). Nothing else:
no column added, no data moved, partitions keep their names (`node_text_<uuid>`); the swap makes the
new partition under the same name. `schema_is_current` sees the table is missing on an old database,
so `migrate` runs the schema file once. Tested from the previous schema
(`tests/fixtures/schema_pre0193.sql`, the file as of the commit this item started from): a tenant
with data is created on it, `migrate` run twice, rows identical, an erasure scrubbed to the end
(`a_database_from_before_the_table_of_runs_is_migrated_and_scrubbed`). The run can go back to the old
code: it only leaves an unused table.

## Blocking time, same session, same machine

Harness: `crates/store-pg/tests/scrub_load.rs` (ignored test, see `spikes/0193-load/README.md`). A
record is a commit of a claim of about 11 KB; one erased node; while the scrub runs one task commits
every 10 ms and one reads every 2 ms. "Longest wait" is the longest read or commit of those probes.
Debug build, Postgres 16 on the same machine, other workers building at the same time (the numbers
vary by run; only the shape matters).

| Records | Partition | Scrub | Scrub wall time | Longest read | Longest commit | Swap lock time |
|---|---|---|---|---|---|---|
| 3,000 | 65 MB | `VACUUM FULL` (before) | 7.2 s | 7.2 s | 7.2 s | whole scrub |
| 3,000 | 62 MB | steps (after) | 10.6 s | 9 ms | 102 ms | 12 ms |
| 30,000 | 455 MB | `VACUUM FULL` (before) | 56.6 s | 56.6 s | 56.6 s | whole scrub |
| 30,000 | 452 MB | steps (after) | 117 s | 17 ms | 524 ms | 22 ms |

The first measurement of the steps at 30,000 found two things, both fixed and kept in the table
above as the later run: the tail copy joined the partition with `IN (subquery)` and the planner chose
a scan of the whole partition (the swap took 70 s; now a lateral primary-key probe with `LIMIT 1`,
swap 22 ms), and the unthrottled copy made checkpoints come every 4 to 5 seconds (commits waited up to
6.7 s; now the copy pauses as long as each unit took, up to 0.5 s). Intermediate runs: 3,000 records
steps 16 / 213 ms (read / commit), 28 ms swap; 30,000 records steps before the fixes 429 / 600 ms, then
2,012 / 6,740 ms with the swap at 22 ms. The remaining 100 to 500 ms commit waits are the probe's
worst case during the copy (write-ahead-log and checkpoint pressure, not a lock; the swap's locks are
the 12 and 22 ms above) and are not proportional to the tenant between the two sizes.

The swap's 22 ms: 4 ms for branch locks and `DETACH`, 5 ms for the last 154 rows, 7 ms for renames
and `ATTACH`. It does not depend on the tenant's size; it depends on the commits made since the last
catch-up chunk (at most 300, then it goes back to catching up).

## In the API (`crates/api/src/main.rs` `ScrubbingStore`, `crates/api/src/scrub.rs`)

`purge_history` steps the scrub for up to 3 s (the purge job holds the tenant's job lane that long,
not database locks). Done in time: returns normally, the erasure is recorded in the same job as before.
Not done (a tenant of a few hundred MB or more): a background task of the process goes on stepping,
and the purge answers `StoreError::Unsupported` (pending, the answer the old wrapper gave when a
snapshot blocked the scrub); the purge check queues the purge again when the erasure is more than an
hour old (every tick after that), the retry rewrites nothing and finishes at once. So for a big
tenant the erasure is recorded up to about an hour after the scrub finishes, where it used to be
recorded when the (blocking) scrub finished. Shortening that needs the worker's retry rule
(`RETRY_AFTER_HOURS`, `crates/worker/src/tenant/erasures.rs`), which is not in this lane and not
needed for correctness; no patch is given.

## Crash between steps

Tested (`scrub_steps.rs`): a new `PgStore` for every step; a crash after the swap and before the drop
(old table still there with the text, `scrub_pending` still true, the next step from another process
drops it and the files are gone); a purge between steps; a snapshot holder (nothing begun, nothing
swapped, text kept until it ends, as before). A crash inside a step loses that step only. Leftovers
(`_next`, `_old` with no run row) are dropped at the next begin.
