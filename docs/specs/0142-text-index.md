# 0142: a text index in ko-index

- **Wave:** 71
- **Crates:** `ko-index`
- **Depends on:** 0138
- **Plan reference:** `docs/adr/0017-a-search-index-outside-the-graph-store.md` (read it
  fully); `docs/spikes/0138-text-search-at-size.md`

## Files you own

`crates/index/**` (including its `Cargo.toml`).

## What to build

A text index next to the embedding index, as ADR 0017 decides. Nothing outside
`ko-index` calls it yet (that is 0143), so the public API below is the contract the next
worker codes against. You may add to it; say so if it is wrong.

```rust
/// Ranked text search over the nodes of one tenant at the head of `main`.
#[async_trait]
pub trait TextIndex: Send + Sync {
    /// Inserts or replaces the documents of the given nodes.
    async fn upsert(&self, tenant: TenantId, docs: Vec<TextDoc>) -> Result<(), IndexError>;
    /// Removes nodes; unknown ids are ignored.
    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    /// Up to `limit` nodes, best first, ties by node id. `types`: only these node types.
    /// An empty query, or one with no indexable word, returns nothing.
    async fn search(&self, tenant: TenantId, query: &str, types: Option<&[TypeName]>,
                    limit: usize) -> Result<Vec<(NodeId, f32)>, IndexError>;
    /// The commit of `main` the index reflects, if any (set by `set_commit`).
    async fn commit(&self, tenant: TenantId) -> Result<Option<CommitId>, IndexError>;
    /// Makes everything written so far durable and visible to `search`, and records that
    /// the index now reflects `at`.
    async fn set_commit(&self, tenant: TenantId, at: CommitId) -> Result<(), IndexError>;
    /// Removes the nodes and rewrites the index files so that no term that occurred only
    /// in them remains on disk or in memory. Used by erasure.
    async fn purge(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    /// Drops the tenant's whole index (before a rebuild).
    async fn clear(&self, tenant: TenantId) -> Result<(), IndexError>;
    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError>;
}
pub struct TextDoc { pub id: NodeId, pub ty: TypeName, pub text: String }
```

- `TantivyTextIndex`: one tantivy index per tenant; `in_memory()` and
  `open(dir: &Path)` (a subdirectory per tenant id; reopening finds what was written and
  the recorded commit). Look up the current stable `tantivy` on crates.io and its
  documentation rather than relying on memory of its API; pin the version in the crate's
  `Cargo.toml` and report it with its licence. BM25 with tantivy's top-k collector (it
  uses block-max WAND for term unions; confirm in the docs and say what you found). The
  text is indexed, not stored. Tokenisation: lower-cased alphanumeric words, the same
  split as the store uses (`crates/store-pg/src/ident.rs` `tokens`; copy the rule, do
  not depend on that crate), no stemming, no stop-word list. Query: the union (OR) of the
  query's words. Blocking tantivy calls must not run on the async executor
  (`spawn_blocking` or a dedicated thread); no `unwrap`/`expect` outside tests.
- Searches see what was written before the last `set_commit`; say in the docs what a
  search sees between an `upsert` and `set_commit` and keep it deterministic.
- `purge`: after it returns, the terms that occurred only in the purged nodes are not in
  any index file (delete, commit, merge all segments, garbage-collect; verify in a test
  by scanning the directory's bytes for a unique word, and by the term dictionary).
- What to feed it: a function that turns a node into a `TextDoc` covering what
  `Store::search_text` covers today (every string in the node's props, as
  `node_token_text` in `crates/store-pg/src/ident.rs` does; copy the rule), and
  `TextIndexer` with `apply(system ctx, commit)`, `rebuild(system ctx)` and
  `catch_up(system ctx)` (if the index's commit is not the head of `main`: apply the
  store's diff from it to the head, or rebuild when it has none) mirroring the existing
  `Indexer` (needs a system context, reads through the store with the `TenantCtx`).
  Deleted nodes are removed.

## Acceptance tests

- Ranking sanity: a document containing the query's rare word outranks ones sharing
  only common words; type filter; ties by id; empty query; replace and remove; two
  tenants never see each other's documents; reopen from disk keeps documents and commit.
- `purge` as above.
- `TextIndexer`: apply, rebuild and catch_up agree with each other on a store with
  edits and deletions (same search results after each path); `NotSystem` otherwise.
- Tests are offline and deterministic.
- **Measurement, as an ignored test or an example you run once and report** (not part of
  `cargo test`): the two corpora of spike 0138 (`spikes/0138-text-search/gen.py` shows
  how they are generated; regenerate equivalent text in Rust with a fixed seed) at
  10,000, 100,000 and 500,000 documents: build time, index size on disk, resident
  memory, time to apply one commit of 1 and of 20 documents including `set_commit`, and
  search p50 / p95 for 200 whole statements and 200 short queries at limits 8 and 32,
  single-threaded and with 8 concurrent searchers. State the machine. If p95 is over
  300 ms at 500,000 anywhere, say so plainly at the top of your report.
- `cargo fmt -p ko-index`, `cargo clippy -p ko-index --all-targets -- -D warnings`,
  `cargo test -p ko-index`, `python3 scripts/check_deps.py`, and
  `cargo build -p ko-api` (the workspace still builds with the new dependency).

## Out of scope

Calling the index from anywhere (0143). The embedding index. The root `Cargo.toml`.
