# ADR 0017: A search index outside the graph store

- **Status:** accepted 2026-12-07 by the owner ("the most performant option regardless of the refactor required"); the design below is the lead's and is open to change
- **Date:** 2026-12-07

## Context

Text search is a method of the graph store (`Store::search_text`): the `limit` nodes that
share the most distinct words with the query. Any shared word is a match. Spike 0138
measured it on Postgres: about 2.6 s per query at 500,000 claims, and no variant that
keeps that meaning gets under 300 ms on varied text. It is also two thirds of the
worker's database time at 10,000 records, because conflict detection sends each new
claim's whole statement to it (spike 0135). ADR 0016 item 6 asked the owner what search
should mean at size. The answer: the fastest design, whatever it costs to refactor.

## Decision

1. **Search moves out of the graph store into an index built for it.** `ko-index` gains
   a text index next to the embedding index: an inverted index with BM25 ranking and
   top-k retrieval that skips documents that cannot reach the top (block-max WAND), so a
   common word no longer costs a visit to every record. Implementation: the `tantivy`
   crate, embedded in the server and the worker (no extra service to run).
2. **The index is derived data.** It is built from the graph at the head of `main`, one
   index per tenant, and can always be rebuilt from the store. It holds node ids, the
   node type, and the indexed terms; it does not store the text. A hit is a candidate id
   and nothing more: the caller reads it through the asker's view, exactly as with the
   embedding index, so permissions are decided where they are today.
3. **What is indexed** is what the store's search covers today (the text properties of
   every node type), so the product's search loses nothing. The type filter is applied
   inside the index.
4. **Keeping it current.** A commit made by this process is applied to the index before
   the commit call returns to its caller. A commit made by another process is picked up
   before a search: the index records the commit it is at, and when the head of `main`
   has moved it applies the difference. On start an index that is missing, or behind
   further than the diff is worth, is rebuilt.
5. **The ranking changes.** BM25 weights rare words above common ones and takes length
   into account; today's ranking counts shared words. The top results will differ. The
   answer and conflict evals are the check that quality did not fall.
6. **Other refs.** A search at a branch other than `main`, or at an old commit, keeps
   using the store's `search_text` (rare, and small where it is used: review of a
   branch). `Store::search_text` stays in the trait for that and for the bucket store.
7. **Erasure.** A purge removes the erased nodes from the index and forces the index
   files to be rewritten, so no term of the erased text remains on disk; an index that
   cannot prove that is rebuilt. Same rule as the vectors (spec 0066).
8. **Where it lives.** In memory for tests; on local disk in the server and worker (a
   directory per tenant under a configured path), rebuilt when absent. Each process has
   its own copy.

## What this costs

- A second copy of the words of every record per process, on disk and partly in memory.
- A rebuild on first start and after an erasure that cannot be applied in place.
- Results change (item 5), and a search right after another process's commit pays for
  the catch-up.
- One more large dependency (`tantivy`).

## Alternatives not taken

- Keep the store's search and make it cheaper: measured in 0138, not enough.
- A search extension inside Postgres: not available on managed Postgres in general, and
  the bucket store would still need its own.
- A separate search service: fastest to scale out, but one more thing to run, secure and
  erase from for every installation. Revisit if one process per tenant stops being
  enough.

## Order of work

1. The index itself in `ko-index`, with its speed measured at 500,000 records on the two
   corpora of 0138 (spec 0142). If it does not meet 300 ms at p95 there, stop and say so.
2. Wire it in: the view's search, conflict detection, the search route, the worker and
   the server keeping it current, erasure (spec 0143).
3. Evals and a load rerun.
