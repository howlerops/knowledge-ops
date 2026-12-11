# ko-index

Embedding index and hybrid (lexical plus vector) retrieval.

Read the root `AGENTS.md` first. The spec is listed in `work/items/`.

## Invariants (spec 0042 part A)

- The index stores node ids and vectors only, never text. A hit is a candidate id: the caller
  must read it through the asker's view and drop it if unreadable (ko-answer does).
- `MemoryIndex` is exact cosine, one table per tenant; ties break by node id.
- `Indexer::apply` / `rebuild` need a system ctx (`IndexError::NotSystem` otherwise). They index
  Active `Claim` statements and domain entities (name plus up to 6 short string props); kernel
  types other than Claim and conversation types (`NOT_KNOWLEDGE`) are never indexed. Missing,
  retracted, superseded or non-indexable nodes are removed. `apply` reads nodes at the commit,
  so only feed it commits of the branch being indexed (main). `rebuild` re-reads every node the
  ledger of `main` ever touched.
- `rrf(lists, limit)`: k = 60, rank from 1, repeats in a list count once, ties by id.

## Forgetting purged nodes (spec 0066)

- `Indexer::forget(system ctx, ids)` removes the vectors of the given nodes whatever the graph says
  (the redacted claims and removed entities of an erasure's purge). Idempotent, unknown ids ignored,
  `NotSystem` otherwise. Vectors are derived from erased text, so they go with it.

## Text index (spec 0142, ADR 0017)

- `TextIndex` / `TantivyTextIndex` (tantivy 0.27, one index per tenant, `in_memory()` or `open(dir)` with a
  subdirectory per tenant id). The index holds node ids, node types and terms, never text (not stored).
- Words: the store's rule (lower-cased alphanumeric, cut before lower-casing), cut by the crate itself
  before the text reaches tantivy (whitespace tokenizer), no stemming, no stop words. Query: OR of the distinct
  words, BM25, top-k with the scorer's own pruning (block-max WAND) through a custom collector that also
  applies the type filter inside the callback.
- A search sees exactly the state of the last `set_commit` (`purge` also commits, keeping the recorded commit).
  The recorded commit is tantivy's commit payload, so it is atomic with the data.
- Ties: results are ordered by score then node id, but which of several nodes with exactly the kth score
  makes the cut depends on index order. Scores can differ slightly between histories (deleted documents count
  in BM25 statistics until merged); compare ranks, not scores.
- `purge` = delete, commit, wait for background merges, merge every segment, garbage-collect; `purge_incomplete(&err)`
  is true if a file could not be removed (caller clears and rebuilds). Engine errors are `IndexError::Store(StoreError::Backend)`
  because `IndexError` is matched exhaustively in ko-worker. Blocking tantivy work runs in `spawn_blocking`.
- `TextIndexer` (system ctx, `NotSystem` otherwise): `apply` (nodes at the commit, then `set_commit`),
  `rebuild` (clear, read every node the log of the head of `main` touched, `set_commit(head)`), `catch_up`
  (spec 0146, below).
  `text_doc_of(node)` turns a node into a `TextDoc` (every string in its props, distinct sorted words).
- Measurement (not in `cargo test`): `cargo run --release -p ko-index --example text_measure -- DIR CORPUS SIZE`.
- `IndexError::Text(String)` is the engine's error and `IndexError::TextPurgeIncomplete { files }` a purge that left
  files with old terms (`purge_incomplete(&e)` is true for it): typed since spec 0143, no longer a store error.
- `TextIndexer::refresh(system ctx, ids)`: re-reads `ids` at the head of `main` and rewrites their documents,
  keeping the recorded commit (used after an erasure's purge removed live derived nodes from the index).

## Catching up from the log (spec 0146)

- `TextIndexer::catch_up` never calls `Store::diff` (it loaded the whole tenant twice on Postgres). It resolves the
  head; no index commit -> rebuild; at head -> `Current`. Otherwise it reads `Store::log` at the head in windows of
  64, 512, 4,096 and 32,768 commits, walks the first-parent chain from the head to the index's commit by commit id,
  unites their `changed_nodes`, reads those nodes at the head (`get_node`, one by one, in `sync`) and writes them
  (gone or wordless -> removed), then records the head. `Applied(n)` is the number of distinct nodes read.
- Why the first-parent chain and not "every commit newer than the index's": a commit's `changed_nodes` is relative to
  its first parent (a merge commit's is what the merge brought into the target, deletions included: both stores build
  it from `ours.diff(merged)`). The union along that chain is exactly the difference. `MemoryStore::log` follows first
  parents only; `PgStore::log` lists every ancestor ordered by commit sequence, including side-branch commits made
  before the index's commit that a later fast-forward brought in, so "everything after the index's commit in the log"
  can miss them. The chain walk cannot. If the index's commit is not on the chain (a fast-forward from a branch that
  had merged `main` in), not in the largest window or the union is over `CATCH_UP_LIMIT` -> rebuild (spec 0167 narrows this: see below; a failing log is now an error).
- Spec 0167 (spike 0166): an index *ahead* of the head the caller resolved (that head is on the first-parent chain of the
  index's commit) is `Current` and is not touched: the recorded commit never moves backwards. Cause of the spike's
  28 rebuilds: a catch-up inside a worker job's read scope (`ko_store::job_reads`) resolved the head the scope had
  remembered; the index, advanced by another task, was not on that stale head's chain, so it was rebuilt and its commit
  set back, and the next catch-up elsewhere did the same the other way. Rebuilds happen for three `RebuildReason`s only:
  `NoCommit`, `Purged` (the recorded commit is on no chain: unknown to the store or the whole log read without it, and
  the head is not behind it either) and `OverLimit` (over `CATCH_UP_LIMIT` nodes, or further back than the widest
  window). `catch_up_with_reason` returns the reason (`as_str`: `no_commit`, `purged`, `over_limit`); `catch_up` is the
  same without it. A log that cannot be read (anything but `CommitNotFound`) is an `IndexError`, not a rebuild (the
  rebuild reads the same log). `TextIndexing` (ko-worker) runs the catch-up in `job_reads::outside_scope`, so it
  reads the real head of `main`. Tests: `tests/catch_up_ahead.rs`.
- `rebuild` unites every `changed_nodes` of the log of the head (capped at 1,000,000 commits). With a first-parent log
  that is complete for the same reason; with Postgres's log it is a superset. A history over 1,000,000 commits would be
  cut: not handled here.
- tantivy's `couldn't find segment in SegmentManager` (warn, `segment_manager.rs` `end_merge`): a background merge
  finished after the segments it merged had left the manager. Our upsert is delete-then-add, so small segments whose
  documents are all deleted are dropped by a later commit (`remove_empty_segments`) while a merge over them runs; the
  merge's result is then discarded and the live segments are untouched. It does not change what a search sees. Read
  from the tantivy 0.27 source, not reproduced here. Not removed: stopping it means waiting for merges around every
  commit (the search path) or replacing tantivy's merge policy; the level was not lowered.

## Text index sync (spec 0148)

- `TextIndexer::sync` reads the nodes of a catch-up with `Store::get_nodes`, in chunks of 5,000 ids, and writes once per
  chunk. `tests/catch_up.rs` counts one `get_nodes` call (4 and 150 ids) and no `get_node`. The embedding `Indexer`
  (`indexer.rs`) still reads node by node.

## Changes since a commit; every-word search (spec 0194)

- `changes_since(store, ctx, from) -> Delta` (`changes.rs`) is the log walk of spec 0146, pulled out of
  `TextIndexer` so other derived indexes use it (the file catalog of `ko-files`): `Current`, `Changed { head, ids }`
  or `Rebuild { head, why }`. `TextIndexer::catch_up` is a client of it; behaviour and tests are unchanged.
- `TextIndex::search_all(tenant, query, types, limit)`: only nodes holding every distinct word (AND). The trait's
  default refuses (`IndexError::Text`), so the two test doubles in `ko-worker` still compile; `TantivyTextIndex`
  implements it. Tests: `tests/text.rs` (`search_all_*`, `changes_since_*`).
