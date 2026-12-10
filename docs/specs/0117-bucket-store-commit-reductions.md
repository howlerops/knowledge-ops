# 0117: The bucket store commits with fewer requests

- **Wave:** 56
- **Crates:** `ko-store-omnigraph` (`backends/omnigraph`)
- **Depends on:** 0113, 0115
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision of 2026-12-06)

## Files you own

`backends/omnigraph/src/**`, `backends/omnigraph/tests/**`, `backends/omnigraph/AGENTS.md`.

## Goal

Spike 0115 (`docs/spikes/0115-bucket-store-write-floor.md`, prototype in
`docs/spikes/0115-prototype.patch`, flags `claim`, `headcache`, `oneshot`) took a fresh
10-node commit from 56 to 25 bucket requests and the average over a compaction cycle from
108 to 78. Build the three for real, always on, without the `KO_PROTO` switch.

## Behaviour

1. **Hold the writer epoch (`claim`) and skip the head re-read (`headcache`)** while this
   process holds the tenant's writer. State exactly what happens when another process
   writes the same tenant: this process must notice (a conditional write fails) and
   recover by re-reading, never by overwriting; it must not serve a stale head for longer
   than one failed write. A handle opened for reading only must not claim.
2. **One engine commit per store commit on `main` (`oneshot`)**: the head's index row
   trails by one commit and readers fall back to the ledger row. Spec 0113's repair and
   its tests still hold (or are replaced by tests of the new invariant; say which).
   Branch commits may keep the two-commit path; say so.
3. `tests/recovery.rs::lost_index_row_is_rebuilt_on_open` tests a window that no longer
   exists on `main`: rewrite it to test the new recovery invariant; do not delete the
   coverage. Purge and merge must carry the pending index row (the prototype's first
   version broke 11 tests there).
4. **Compaction cadence.** The spike found an average of 43 requests at a cadence of 25
   against 78 at 100. Make the default the one your measurement supports, keep it
   configurable as today, and state the storage cost.
5. An existing bucket written by the current code opens, reads and writes. No change to
   the `Store` trait.
6. Update `tests/write_cost.rs` asserts to the new numbers (tight enough to catch a
   regression of 10 requests).

## Acceptance tests

- `write_cost.rs`: fresh 10-node commit at most 30 requests; average over a full cycle at
  history 1,000 at most 50 at the default cadence.
- Two store handles on one simulated bucket writing one tenant alternately: every
  acknowledged commit is in the history, none overwritten, each handle recovers after the
  other wrote. (If the simulated bucket's registry makes this impossible in one process,
  say exactly why and what you tested instead.)
- A bucket fixture written before this change (create it in the test with the old path if
  it is still reachable, or state how you checked) opens and commits.
- The whole suite passes: `cd backends/omnigraph && cargo fmt && cargo clippy
  --all-targets -- -D warnings && cargo test`.

## Out of scope

Group commit across saves; `crates/**`; the engine's own per-table requests.
