# 0126: the scope table is not reloaded on every head move

- **Wave:** 61
- **Crates:** `ko-graph`
- **Depends on:** 0123
- **Plan reference:** `docs/spikes/0124-load-after-the-source-read-fix.md` (cost 2)

## Why

The scope cache (`crates/graph/src/cache.rs`, spec 0107) is keyed by commit. Every
commit moves the head, so the next transaction or view at the new head lists every Scope
again (`load_scopes`, `crates/graph/src/graph.rs` 49 to 59 and 129 to 142). Spike 0124
saw 7 of 22 busy samples there under 8 writers, and the acknowledge rate fall with size
(21.9, 13.4, 11.2 per second at 1,000, 6,006, 7,999 records). The spike inferred the
misses from the code; first confirm them with a counting test.

## Files you own

`crates/graph/src/**`, `crates/graph/tests/**`, `crates/graph/AGENTS.md`.

## Behaviour

1. When a transaction of this process commits, the table for the new commit is derived
   from the table of its parent and the Scope nodes the transaction put or deleted, and
   is cached under the new commit without a listing.
2. A commit made elsewhere (another process, a merge, a purge rewrite) may still cost one
   listing. Say what it costs and whether a cheaper correct check exists with the
   current `Store` trait; do not change the trait.
3. The table for a commit is exactly what `load_scopes` returns at that commit, always.
   A wrong scope table is an access-control fault: where you cannot prove the derived
   table equal, load it.
4. The tenant-forgotten epoch rule of 0107 still holds.

## Acceptance tests

- Counting store wrapper: 50 commits in a row by one process that put no Scope cause no
  Scope listing after the first; a commit that adds, changes or deletes a Scope gives a
  table equal to a fresh `load_scopes` at that commit (assert equality in the test for
  each case, including a personal scope created by `add_person` and a scope added by
  `Tx::add_scope`).
- After a commit by a second `Graph` on the same store, the first one's table at the new
  head equals a fresh load.
- A failed commit (`head_moved`) leaves nothing cached for a commit that does not exist.
- All existing `ko-graph` tests pass unchanged.
- `cargo fmt -p ko-graph`, `cargo clippy -p ko-graph --all-targets -- -D warnings`,
  `cargo test -p ko-graph`, `cargo test -p ko-api` (without `KO_TEST_DATABASE_URL`).

## Out of scope

The single branch head; the principal lookup; read paths other than the scope table.
