# 0067: Purge erased history on the Omnigraph backend

Wave 30. Depends on 0066. Read `docs/adr/0014-erasure-in-raw-storage.md`, spec 0066,
`crates/store/AGENTS.md` (the purge semantics `MemoryStore` implements and the conformance
cases in `crates/store/src/testkit.rs`), `backends/omnigraph/AGENTS.md`,
`docs/adr/0006-omnigraph-store-mapping.md`.

## Task

Implement `Store::purge_history` and `Store::redacted_commits` in
`backends/omnigraph` with the semantics of `MemoryStore`, so that the purge conformance
cases pass and are not listed in `KNOWN_GAPS`.

The hard part is not our mapping but the engine: Omnigraph keeps its own versions of the
data. Before writing code, find out from the pinned engine's source (the revision in
`backends/omnigraph/AGENTS.md`; the checkout is in cargo's git cache) and answer in your
report:

1. Where do the bytes of an old version of a node live on disk after our rewrite, and what
   in the engine removes them (compaction, cleanup of old versions, branch deletion)?
2. Can our commit history survive that removal? Our ledger rows and the `ko:<id>` tags
   are what map our commits to engine commits.
3. Is there any engine API that rewrites a past version in place? (Probably not.)

Then choose, and say why:

- **(a) Rebuild.** Write the purged history into a fresh graph (replaying every commit of
  ours with the purged content, keeping our commit ids, parents, metadata, order, branches
  and the index), swap it in atomically under the tenant's writer lock, delete the old
  graph directory. Simple to reason about; costs a full rewrite per purge.
- **(b) In place**, if the engine really supports it.

Whatever you choose: after a purge, a scan of every file under the tenant's graph
directory for the erased text (as UTF-8 bytes) finds nothing. Write that test: it is the
acceptance test of this spec. A crash in the middle must leave either the old graph or the
new one, never neither (test by failing between the steps). Other tenants' directories are
never touched. Restart after a purge keeps everything (`restart_keeps_knowledge` style).

If neither is possible, do not fake it: leave the default `Unsupported`, add the
conformance cases to `KNOWN_GAPS` with the reason, and report exactly what the engine
lacks.

## Files you own

`backends/omnigraph/**`.

## Constraints

The engine's cold build takes 45 minutes or more: never `cargo clean`, never delete
`backends/omnigraph/target` (you may delete subdirectories of
`backends/omnigraph/target/debug/build/ko-store-omnigraph/` older than an hour). Disk is
tight (about 15 GB).

## Acceptance

In `backends/omnigraph`: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`,
`cargo test`. Report as usual, with the three answers above.
