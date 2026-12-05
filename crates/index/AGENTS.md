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
