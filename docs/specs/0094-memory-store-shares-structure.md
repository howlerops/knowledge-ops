# 0094: The in-memory store does not copy the graph on every commit

- **Wave:** 42
- **Crates:** `ko-store`
- **Depends on:** 0091
- **Plan reference:** `docs/spikes/0091-large-tenant-load.md` (bottleneck 2)

## Goal

`MemoryStore::commit` deep-copies the whole snapshot for every commit and keeps every
copy, under one mutex for all tenants. Memory grows with the square of the records
written (382 MB at 50 saved facts, 3.5 GB at 200), so the default server cannot hold
even 1,000 records, and search tokenises every node per query inside the lock.

## Files you own

`crates/store/src/memory.rs` (and new private modules under `crates/store/src/memory/`),
`crates/store/tests/memory_scale.rs` (new), `crates/store/Cargo.toml`,
`crates/store/AGENTS.md`. The `Store` trait, public types and the conformance kit are
not edited.

## Behaviour

1. **Snapshots share structure.** A commit costs memory and time in proportion to its
   changes, not to the graph (persistent maps, for example the `im` crate, or `Arc`'d
   entries with copy-on-write; choose and justify). Reads at any old commit still work
   and return exactly what they return today.
2. **Tenants do not block each other,** and a read does not hold a lock while it scans:
   take a cheap handle on the snapshot under the lock, release it, then work.
3. **`search_text` does not tokenise every node per query.** Keep tokens (or an inverted
   index) with the snapshot, shared the same way; results and ranking identical.
4. Erasure and purge still remove the bytes: after `purge`, no erased value is
   reachable from any retained snapshot or index (the existing purge tests decide; add
   one that checks the index).

## Acceptance tests

- The conformance kit and every existing test of `ko-store` pass unchanged.
- `tests/memory_scale.rs`: 20,000 nodes written in 2,000 commits completes in the test
  budget (state the time; it does not finish today) and an allocation count or
  size estimate shows per-commit cost flat between commit 100 and commit 2,000
  (deterministic: count shared versus copied entries, not wall time).
- A differential test: random change sequences (fixed seed) against the old
  implementation kept as a test-only reference, comparing every read at every commit.

## Out of scope

The persistent backend (spec 0092), callers.
