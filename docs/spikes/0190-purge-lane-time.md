# Spike 0190: the purge after an erase and the tenant lane

Spec 0190. `PurgeErased` held the tenant lane 80-93 s at 6-10k records (spike 0181).
Target: no hold longer than about 2 s, and work proportional to what the erased source touched.

## Method

One session, one machine (speed varies up to 2.2x between sessions, so only same-session
numbers are compared). Postgres 16, stub model, 3000-record tenant (8091 commits, `node_text`
about 34.6 MB). Each row restores the same snapshot, runs 8 save-only writers at 2 saves/s
for 90 s, and erases one source of one person at +12 s. Lane holds come from the
`spike_joblog` trigger table (lease, done, requeue per job). Harness: `spikes/0190-load/`
(`run_seed.sh`, `run_live.sh`, `purge190.py`), plans in `scripts/load/plans190.py`.
Statement shapes from the Postgres log with `scripts/load/pglog181.py`.

## Where the time went (baseline, 21.9 s hold)

| Step | Time |
|---|---|
| `Graph::read_history` (walks every commit, `get_commit` plus `get_node`/`get_edge` per changed id; about 62k round trips) | about 19.5-20.4 s |
| plan (log read, diff) | about 1 s |
| `VACUUM FULL` of the tenant text partition (scrub) | about 0.96 s |
| `purge_rows` | about 0.1 s |
| record commit, text index | under 0.5 s |

Only 3.4 s of the 21.9 s was inside Postgres: the cost is round trips and decoding, O(commits).

## What changed

In this tree (my lane):

- `ko-store`: three additive `Store` methods, default `Unsupported`: `node_versions`,
  `node_versions_mentioning`, `edges_to_ever`; `NodeVersion`, `props_mention`; memory impl and a
  conformance case `history_reads_find_versions`.
- `ko-store-pg`: the three reads (GIN probe on `node_text.tokens` with the id's interior hex
  groups, verified with `props_mention`); `diff` between a commit and its single child reads only
  the changed ids instead of two snapshots; `purge_rows` loads only commits from the boundary on.
- `ko-index`: tantivy `purge` merges only segments that hold deletes, not all segments.
- Tests: `store-pg/tests/purge_reads.rs`, `index/tests/text.rs`, `worker/tests/purge_steps.rs`
  (crash between steps), extended `Refusing` store in `worker/tests/common`.

Needed outside my lane (not applied): `spikes/0190-load/graph-api-0190.patch` (`patch -p1`).
`ko-graph`: `Graph::read_history_probed` is called first by `apply_purge` and falls back to the
old walk on `StoreError::Unsupported`; it reads versions that mention the erased claims, removed
entities, entities and source ids, then follows conflicts to questions, capture proposals to
turns, and thread summaries. `ko-api`: `ScrubbingStore` must forward the three new methods.
With the patch, `cargo test -p ko-graph` passes in full on MemoryStore. Without it the graph
still walks every commit and the big win is not realised in the tree.

## Result (same session, 3000 records)

| Row | Binary | PurgeErased hold (longest lane hold) | Ingest wait, jobs queued during purge |
|---|---|---|---|
| base1 | old | 21.93 s | n=38, median 12.0 s, p95 20.1 s, max 21.6 s |
| new1 | store, index, graph patch, no diff fast path | 2.675 s | n=6, median 1.69 s, max 2.43 s |
| new2 | plus PG diff fast path | 1.615 s | n=3, median 0.33 s, max 1.37 s |
| base2 | old, re-run | 17.699 s | n=32, median 9.25 s, p95 16.6 s, max 17.4 s |

The purge is a single hold (total hold equals longest hold). Ingest wait otherwise: median
0.14-0.38 s. In new2, 1.6 s is: `VACUUM FULL` 0.89 s, diff, probe and `purge_rows` 0.35 s,
text-index purge 0.3 s.

## What is still not bounded

- The scrub (`VACUUM FULL` of the whole tenant partition, exclusive lock, called by api's
  `ScrubbingStore`) is O(tenant text size), about 26 ms/MB: minutes at 500k records, and it
  blocks that tenant's reads and commits. Not proportional to the erased source. Fixing it needs
  sub-partitioning or an incremental scrub (schema decision, ADR) and splitting the phase into a
  re-queued step. Not done.
- `plan_purge`'s `erasure_states` reads the whole main log (one query, O(commits)); legacy
  message-only erasures prevent replacing it with marks.
- Store wrappers elsewhere that do not forward the new methods fall back to the slow walk (safe).

The 2 s target is met at 3000 records only with the graph patch applied; not shown at scale.

## Where erased text is removed, and the test for each

| Place | Test |
|---|---|
| claim versions, removed entity versions, derived nodes by content (packs, conflicts, questions, sources, answers, capture proposals, turns, thread summaries, blanked file nodes) | `crates/graph/tests/purge.rs` |
| live head nodes (`scrub_live`) | `crates/graph/tests/purge.rs` |
| vector index | `crates/worker/tests/purge.rs` |
| text index (term dictionary and disk) | `crates/index/tests/text.rs` (incl. `purge_rewrites_only_the_segments_that_held_the_erased_nodes`) |
| Postgres data files (scrub) | `crates/store-pg/tests/erasure_files.rs`, `purge.rs` |
| each erasure kind (ADR 0019 exclusions) | `crates/worker/tests/purge_paths.rs` |
| history reads equal the full walk | `crates/store-pg/tests/purge_reads.rs`, store conformance |

## Crash between steps

The record commit is written last and `apply_purge` is idempotent. `purge_steps.rs`: a failure
before the rewrite leaves the erasure Pending with the text in history, and the retry finishes it
(Done, no dead jobs, no text); a failure at the record commit leaves history rewritten and the
erasure Pending, and the retry records it, and a further purge job writes nothing; the result is
the same with and without the history reads.
