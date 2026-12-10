# 0143: search goes through the text index

- **Wave:** 72
- **Crates:** `ko-graph`, `ko-index`, `ko-conflict`, `ko-worker`, `ko-api`
- **Depends on:** 0142
- **Plan reference:** `docs/adr/0017-a-search-index-outside-the-graph-store.md` (read it
  fully); `crates/index/AGENTS.md` (the text index section)

## Files you own

`crates/graph/src/**`, `crates/graph/tests/**` (new files, and existing ones only where
a constructor changed), `crates/graph/AGENTS.md`, `crates/index/**`,
`crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`,
`crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`,
`crates/api/src/**`, `crates/api/tests/**`, `crates/api/AGENTS.md`,
`deploy/helm/**` and `docs/DEPLOY.md` where they list the server's
environment variables (only to add the new one).

## What to build

Layering: `ko-graph` and `ko-index` are in the same layer and may not depend on each
other (`scripts/check_deps.py`). So the seam is a trait in `ko-graph`, implemented above.

1. **`ko-graph`: a search seam.**
   ```rust
   #[async_trait]
   pub trait TextSearch: Send + Sync {
       /// Candidate node ids for `query` at the head of `main`, best first. Candidates
       /// only: the caller reads each through its view.
       async fn search(&self, ctx: &TenantCtx, query: &str, types: Option<&[TypeName]>,
                       limit: usize) -> Result<Vec<(NodeId, f32)>, GraphError>;
       /// A commit to `main` this process just made. Called before the commit call
       /// returns to its caller. An error here must not fail the commit (the index is
       /// derived and catches up); it is logged without content.
       async fn committed(&self, ctx: &TenantCtx, commit: &Commit);
   }
   ```
   (Adjust names and error types to the crate; keep the meaning.) `Graph` takes an
   optional `Arc<dyn TextSearch>` (builder method; none by default, so every existing
   constructor and test keeps working). With one set:
   - `View::search` uses it when the view was opened at `main` (not another branch, not
     a pinned old commit), keeping its present loop: ask for candidates, read each
     through `self.node` (the permission check), widen until `limit` readable hits or
     the candidates are exhausted. A candidate missing at the view's commit is dropped.
   - Any other view, and a graph without a `TextSearch`, uses `Store::search_text` as
     today.
   - Every place that commits to `main` and already calls `note_commit` calls
     `committed` (find them all; say which).
2. **`ko-worker` (or wherever both crates are visible; say where and why):** the
   implementation over `ko_index::TextIndexer` + `TextIndex`. `search` first makes sure
   the index reflects the head of `main` (`catch_up`: one `resolve`, nothing more when
   current; applies the diff after another process's commit; rebuilds when the index is
   empty), then searches. Concurrent searches of one tenant must not rebuild twice (one
   catch-up at a time per tenant; the others wait for it). `committed` applies the
   commit. System context for the indexer, the caller's tenant for the key.
3. **`ko-conflict`:** the lexical step in `detect.rs` (about 773) asks the same seam
   instead of `Store::search_text` when the graph has one. Detection runs right after
   the ingest commit of the same process, so the new claims are in the index (item 1's
   `committed`); add a test for exactly that order. Also remove the Claim listing in
   `ensure_all_claims` (253 to 261, called at 759: every Claim, for a substring match of
   the subject's name over statements) by asking the index for the subject's name
   (types `Claim`, a bounded limit that you state) and then applying today's substring
   test to the candidates. That narrows a full scan to ranked candidates and can miss
   matches a full scan found: say so plainly in the report with the limit, and keep the
   old path when the graph has no `TextSearch`.
4. **Erasure:** where the worker forgets vectors after a purge
   (`crates/worker/src/tenant.rs`, `indexer.forget`), it also calls `TextIndex::purge`
   for the same nodes plus the purged nodes of every other type (the text index covers
   every node type; look at what the purge plan lists and say if anything erased is not
   covered). A purge that reports incomplete clears the tenant's index so it is rebuilt.
   Replace the `StoreError::Backend("text index: ..")` carrier from 0142 with typed
   `IndexError` variants and extend the match in `crates/worker/src/error.rs`.
5. **`ko-api`:** the server and worker build the index from configuration: a directory
   from `KO_INDEX_DIR` (one subdirectory per tenant; created if missing), or in memory
   when it is unset. Wire it into the `Graph` the runtime builds, for every store kind.
   `/healthz` or the existing status output says whether a text index is configured (no
   paths). Add the variable where the others are documented.
6. **Tenancy and permissions.** One index per tenant, keyed by the `TenantCtx`'s tenant.
   Nothing reaches a caller without going through its view. Tests: a member does not get
   a confidential node through search with the index on; two tenants with the same words
   never see each other's hits.

## Acceptance tests

- `View::search` with the seam: same permission behaviour as the store path on a fixture
  with readable and unreadable nodes; a view on another branch uses the store; a commit
  by this process is searchable immediately; a commit made through a second `Graph` on
  the same store (another process) is found by the next search; an empty index is
  rebuilt on first search, once, under 8 concurrent searches.
- Conflict detection finds the conflicts of the crate's existing tests with the index
  on (run the existing detection tests both ways where the fixture allows).
- Erasure: after the worker's purge, a unique word of the erased text is not found by
  search and not in the index directory.
- API: a save followed by a search through the HTTP routes finds it, with the index on
  disk and in memory; the existing API tests pass with the index on by default in the
  test world, or say why not.
- **Evals.** `./scripts/check.sh` runs the answer and conflict evals against recorded
  model output. The ranking changed, so prompts built from search results may differ and
  a recording may miss. If so: do not edit recordings by hand and do not weaken an
  eval. Report exactly which scenarios changed and how (same answer with different
  citations, a different answer, a missing recording). If the repository documents a
  re-record procedure that calls `api.openai.com` or `api.z.ai`, you may run it (the
  session's proxy authenticates those hosts; pass a dummy key where a tool insists on
  one; never print a key), and then report the before and after scores.
- Existing tests pass unchanged; if one must change say which and why.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test` for the five
  crates and for `ko-answer`, `ko-chat`, `ko-skills`, `ko-interview` (with
  `KO_TEST_DATABASE_URL` for `ko-api`, `ko-worker`); `python3 scripts/check_deps.py`;
  `./scripts/check.sh`.

## Out of scope

Removing `Store::search_text`. The embedding index. Filtering by scope or label inside
the index.
