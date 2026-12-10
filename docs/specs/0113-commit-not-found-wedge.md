# 0113: A persistent tenant never wedges on `commit not found`

- **Wave:** 54
- **Crates:** `ko-store-omnigraph` (`backends/omnigraph`)
- **Depends on:** 0112
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Result of the rerun, step 1)

## Files you own

`backends/omnigraph/src/**`, `backends/omnigraph/tests/**`, `backends/omnigraph/AGENTS.md`
(create it if missing). Nothing else. `backends/omnigraph/Cargo.lock` only if a dependency
you add requires it (say so).

## Goal

Spike 0112 (`docs/spikes/0112-load-on-the-persistent-server.md`, limit 3, and the logs in
`scripts/load/results/0112-logs/`) found that under 8 to 16 concurrent writers a tenant on
the persistent store can stop answering: every read and write fails with `commit not found`
for one single commit id until the process restarts. Spike 0109 saw the same error with two
writing processes. The suspected mechanism is unproven: `write_commit` (`src/lib.rs`) makes
two engine commits (`g.write`, then `g.index` in `src/graph.rs`); if the future is dropped
between them, the head has no index row and `Graph::rec` fails for it.

## Behaviour

1. **Reproduce first, in a test, offline.** Write a test on the simulated bucket that
   produces the wedge deterministically (for example: drop the commit future between the
   two engine commits, with an injected hook or a wrapper, and then read and write). If
   the suspected mechanism does not reproduce it, find the one that does; read the logs.
   Report which mechanism you proved and how. Do not fix what you did not reproduce.
2. **Fix.** After the fix, no interleaving of dropped, failed or concurrent commits within
   one process leaves the tenant unreadable or unwritable. Acceptable shapes: the head's
   record is recovered (re-indexed) when it is missing; or the two steps become one; or the
   commit runs to completion in a task that the caller's drop cannot cancel. Prefer the
   one that also survives a process killed between the two steps (state whether yours
   does, with a test that reopens the store on the same bucket).
3. **A commit that is acknowledged is readable; a commit that failed is not half there.**
   State exactly what a caller sees when its commit future is dropped: either the commit
   happened in full or not at all, as observed by the next reader.
4. No change to the `Store` trait. No change to the bucket layout that an existing bucket
   could not be opened with; if recovery writes a missing row, say so.
5. Do not lower the number of engine commits per write for speed here; that is spike 0115.

## Acceptance tests

- The reproduction test fails before the fix (say how you checked) and passes after.
- 16 tasks committing concurrently to one tenant, with a fraction of the commit futures
  dropped at random points under a fixed seed: afterwards every acknowledged commit is
  readable, the head resolves, and a further commit succeeds.
- Reopen after a simulated kill between the two steps: the tenant opens, reads and writes.
- All existing tests of `backends/omnigraph` pass unchanged (`cd backends/omnigraph &&
  cargo fmt && cargo clippy --all-targets -- -D warnings && cargo test`).

## Out of scope

Two processes writing one tenant (a later spec); the cost per commit; `crates/**`.
