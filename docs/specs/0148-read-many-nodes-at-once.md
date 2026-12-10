# 0148: Read many nodes in one store call

- **Wave:** 77
- **Crates:** `ko-store`, `ko-store-pg`, `ko-graph`, `ko-index`, `ko-api` (wrapper forward only)
- **Depends on:** 0146
- **Plan reference:** ADR 0016; `docs/spikes/0145-load-with-the-text-index.md` (cost 3)

## Goal

A search makes about 107 SQL transactions and an ask about 550 at 8,000 records, because
`View::node` and the text indexer read one node per store call. When this is done a
caller that has a list of ids reads them in one store call, and search and the index
catch-up use it.

## Files you own

- `crates/store/src/**`, `crates/store/tests/**`, `crates/store/AGENTS.md`
- `crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`
- `crates/graph/src/view.rs`, `crates/graph/tests/view_get_nodes.rs`, `crates/graph/AGENTS.md`
- `crates/index/src/text_indexer.rs`, `crates/index/tests/**`, `crates/index/AGENTS.md`
- `crates/api/src/main.rs` (the `ScrubbingStore` forward only)
- `backends/omnigraph/**`, `backends/slate/**` only if the conformance suite needs the
  new case wired; say what you changed.

## Public API (contract)

```rust
// ko-store, on trait Store. Default: calls get_node for each id.
async fn get_nodes(
    &self,
    ctx: &TenantCtx,
    at: &Ref,
    ids: &[NodeId],
) -> Result<Vec<Option<Node>>, StoreError>;   // same length and order as `ids`

// ko-graph
impl View {
    /// One entry per id, in order: `None` where the node does not exist at the view or
    /// the principal may not read it (exactly what `node` returns for each).
    pub async fn nodes(&self, ids: &[NodeId]) -> Result<Vec<Option<Authorized<Node>>>, GraphError>;
}
```

## Behaviour

1. `Store::get_nodes` returns, for each id in order, what `get_node` returns for it at
   the same ref. Duplicate ids are allowed. An empty list makes no store query.
2. `PgStore::get_nodes` answers with one statement per call for any ref (branch, commit),
   with the same visibility rules as its `get_node` (lineage, deletions, purged rows).
   Lists longer than 5,000 ids are read in chunks of 5,000.
3. `ScrubbingStore` forwards it (the guard test `store_wrapper_forwards` must pass).
4. `View::nodes` makes one store call for the ids its memo does not already hold, runs
   the same permission decision per node as `View::node`, and fills the memo the same
   way. Its result for each id equals `View::node(id)`.
5. `View::search` reads its candidates through `View::nodes` (one store call for the
   candidates of a search, not one per hit), with unchanged results and order.
6. `TextIndexer::sync` reads through `get_nodes` in chunks.
7. A conformance case `get_nodes_reads` is added to the store conformance suite and
   passes for the memory store, Postgres and (through the default) the other backends.

## Acceptance tests

- conformance `get_nodes_reads`: order, duplicates, a missing id, a deleted node, an old
  commit, a branch.
- `crates/store-pg/tests/get_nodes.rs`: `one_statement_for_many_ids` (count statements
  with the crate's existing means of doing so, or by `pg_stat_statements`-free means
  such as a transaction counter the tests already use; say which), and
  `agrees_with_get_node_at_every_ref_and_after_a_purge`.
- `crates/graph/tests/view_get_nodes.rs`: `nodes_equals_node_for_each_id` (including a
  confidential node for a member), `one_store_call_for_a_search` (counting store).
- `crates/index/tests/catch_up.rs`: the counting assertions updated from `get_node`
  calls to one `get_nodes` call, with the same node counts.

## Out of scope

- Changing the ask path (`ko-answer`, `ko-chat`, `ko-packs`) to batch reads: report
  which call sites there read node by node in a loop, with file and line, so the next
  item can take them.
- Edges.
