# 0107: Typed reads and the scope table stop scanning every node

- **Wave:** 50
- **Crates:** `ko-store`, `ko-graph`, `ko-ontology`
- **Depends on:** 0094, 0095
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 1)

## Files you own

`crates/store/src/memory.rs`, `crates/store/src/memory/**`, `crates/store/tests/**`, `crates/store/AGENTS.md`, `crates/graph/src/**`, `crates/graph/tests/**`, `crates/graph/AGENTS.md`, `crates/ontology/src/storage.rs`, `crates/ontology/tests/**`, `crates/ontology/AGENTS.md`

## Goal

Spike 0095 (`docs/spikes/0095-large-tenant-load-rerun.md`, bottleneck 1): CPU per read
request and per saved fact grows with the number of records. Stack samples point at
`MemoryStore::nodes_by_type` (`crates/store/src/memory.rs` about line 630: a scan of every
node and a deep copy of every match), reached through `records_of` from `load_scopes`
(`crates/graph/src/graph.rs`), which every read view (`view_as`) and every write
transaction (`tx.rs`) runs, and from the ontology load per search and ask
(`crates/ontology/src/storage.rs`).

## Behaviour

1. `MemoryStore` keeps a by-type index in its persistent state (as the token index of
   0094), so `nodes_by_type` visits only nodes of that type. The differential test against
   `memory/reference.rs` covers it.
2. `ko-graph` caches the loaded scope table per tenant and commit id (a commit is
   immutable), bounded in entries, never shared across tenants, keyed so that a purge that
   rewrites a commit cannot serve stale scopes (say how). A view or transaction at a commit
   already seen does not ask the store for scopes again.
3. The ontology load is cached the same way, in `storage.rs` only.
4. The `Store` trait is a contract: add nothing that changes an existing signature. If a
   shared-result method would help the persistent backend too, propose it in the report.
5. Results are identical to today's for every caller.

## Acceptance tests

Deterministic, counted, not timed:

- A counting `Store` wrapper: 100 views and 10 transactions at one commit make one scope
  load; a new commit makes one more; two tenants never see each other's entry.
- `nodes_by_type` at 5,000 nodes of 20 types touches only the matching type's nodes
  (assert through an internal counter or the index's own structure).
- Ontology: repeated loads at one commit read the store once.
- All existing tests of the three crates pass unchanged.

## Out of scope

`backends/omnigraph`, callers in `ko-packs`, `ko-conflict` and `ko-interview` (report what
they would need), the `Store` trait's existing methods.
