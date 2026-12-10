# 0138 (spike): text search that does not read every record for a common word

- **Wave:** 67
- **Crates:** none (no product code changes)
- **Depends on:** 0135
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("With the fixes in
  effect", cost 1)

## Files you own

`spikes/0138-text-search/**` (a standalone crate or scripts, outside the workspace),
`docs/spikes/0138-text-search-at-size.md`.

## Question

`Store::search_text` returns the `limit` nodes that share the most distinct words with
the query, ties by node id (`crates/store/src/store.rs`; Postgres:
`crates/store-pg/src/sql.rs` `SEARCH`, `tokens && $query` on a GIN index, then a count of
shared words for every matching row). Any shared word is a match, so a common word
matches every record. Load run 0135 at 9,998 records: one call from conflict detection
(`crates/conflict/src/detect.rs`, the whole claim statement as the query, limit 8 to a
few dozen) read 255,803 buffers in 153 ms, and it is two thirds of the worker's database
time. The target is one tenant with 500,000 records and search under 300 ms at p95.
That run's text came from a stub model and shares a template; real text does not.

What should the store do instead, and what does it cost and change?

## What to measure

On the local Postgres 16 (127.0.0.1 port 55432, role `ko`, your own database `ko_w138`),
with the store's real schema for `node_text` / `node_versions` (create it with
`PgStore::migrate` or copy the DDL) and the store's tokenizer (`crates/store-pg/src/ident.rs`
`tokens`), at 10,000, 100,000 and 500,000 Claim rows in one tenant.

Two corpora, generated with a fixed seed, no network:
- **template**: statements as the load harness's stub produces them (see
  `scripts/load/`), to line up with 0135;
- **varied**: statements with a realistic word-frequency shape (a Zipf-like draw from a
  vocabulary of at least 20,000 words plus common English function words, 8 to 25 words
  each). Say exactly how it is generated.

Queries: 200 whole statements drawn from the corpus (the conflict-detection use) and 200
short queries of 1 to 3 words (the product's search), limits 8 and 32.

Candidates, each as SQL that could replace `SEARCH` with the lineage/visibility
conditions kept:
1. **Today's statement** (baseline: time, buffers, rows matched).
2. **Exact, same answer, cheaper**: candidates from the rarest words only, widened until
   the answer is provably the same. (A node that shares at least `m` of `T` query words
   contains at least one of any `T - m + 1` of them; so once `limit` nodes with at least
   `m` shared words are known, only nodes containing one of the `T - m + 1` rarest words
   can still enter or tie.) This needs a per-tenant word count; measure what keeping one
   costs on write (a table updated per commit, or `pg_stats`/a sample, or the GIN's own
   estimates) and say how stale counts affect correctness (they must affect only cost).
3. **Changed answer, bounded cost**: ignore words that occur in more than a share of the
   tenant's records when the query has rarer ones (try 5%, 20%), and/or weight words by
   rarity. Report how often the top `limit` differs from today's and how.
4. Anything in Postgres itself you find better (`tsvector` with `ts_rank`, RUM is not
   installed and must not be; `pg_trgm` only if already available). Do not install
   extensions.

For each: p50 and p95 time, buffers, and for 3 and 4 the overlap of results with
today's. Each number with its size, corpus, query kind and limit. Run each timing at
least 3 times and give the spread.

## Report

`docs/spikes/0138-text-search-at-size.md`: a table; a recommendation with what it costs
on write, what it changes in the answer, and what the in-memory and bucket stores would
have to do to give the same answer (they run the same conformance cases); what was not
measured. Plain words.

## Rules

No product code changes and nothing added to the workspace `Cargo.toml`. Never print or
keep a database URL. Stop if free disk goes under 8 GB (500,000 rows of text is small;
watch anyway). Drop your database at the end and verify. Do not restart Postgres. Budget:
ninety minutes.
