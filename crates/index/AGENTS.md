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
  (diff from the index's commit; rebuild when it has none, the diff cannot be read, or it is over 100,000 nodes).
  `text_doc_of(node)` turns a node into a `TextDoc` (every string in its props, distinct sorted words).
- Measurement (not in `cargo test`): `cargo run --release -p ko-index --example text_measure -- DIR CORPUS SIZE`.
- `IndexError::Text(String)` is the engine's error and `IndexError::TextPurgeIncomplete { files }` a purge that left
  files with old terms (`purge_incomplete(&e)` is true for it): typed since spec 0143, no longer a store error.
- `TextIndexer::refresh(system ctx, ids)`: re-reads `ids` at the head of `main` and rewrites their documents,
  keeping the recorded commit (used after an erasure's purge removed live derived nodes from the index).
