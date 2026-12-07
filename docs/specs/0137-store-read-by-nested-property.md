# 0137: read by a nested property, and node packs stop listing every claim

- **Wave:** 67
- **Crates:** `ko-store`, `ko-store-pg`, `ko-packs`, `ko-api` (one forward)
- **Depends on:** 0128, 0129, 0134, 0135
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("With the fixes in
  effect", cost 2); `work/done/0129.toml`

## Files you own

`crates/store/src/**`, `crates/store/tests/**`, `crates/store/AGENTS.md`,
`crates/store-pg/src/**` except the `SEARCH` statement and `search_text` (another item
changes those next), `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`,
`crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`,
`crates/api/src/main.rs` (only the `ScrubbingStore` forward for the new method).

## The cost

`PackBuilder::select_with_conflicts` (`crates/packs/src/build.rs`) lists every Claim when
a pack is planned for a node, because a claim can name the node as its object and the
object is stored nested: `{"object": {"node": "<uuid>"}}`. `nodes_by_prop` reads
top-level properties only (0128), so 0129 left this listing. Load run 0135: whole-type
listings were 23% of the worker's active statements at 9,998 records, and this is the one
the stack samples name.

## Change

1. `Store` gains a read by a path into the properties (suggested:
   `nodes_by_prop_path(ctx, at, ty, path: &[&str], value: &serde_json::Value)`), with the
   rules of `nodes_by_prop` (scalar value only, JSON equality, a match when the value at
   the path equals it or is an array containing it, sorted by node id, deleted nodes
   out). A path of one key gives exactly `nodes_by_prop`'s answer; an empty path is
   `StoreError::Unsupported`. Intermediate steps are objects only (no walking through
   arrays). The default body filters `nodes_by_type` in memory; `MemoryStore` and the
   bucket store keep the default.
2. `PgStore` answers it from the existing GIN index (`jsonb_path_ops` supports nested
   containment: `props @> '{"object":{"node":"…"}}'`), re-checking equality on the
   returned props as `nodes_by_prop` does. No new index and no schema change unless the
   plan shows one is needed; show the plan at a size where it matters.
3. A conformance case in the store testkit (as `nodes_by_prop_reads` is), run by every
   backend that runs the testkit, including: nested hit, nested miss, array at the leaf,
   a path through a non-object, one-key path equal to `nodes_by_prop`, a node edited so
   it no longer matches, a deleted node, another tenant.
4. `ScrubbingStore` forwards it (`crates/api/tests/store_wrapper_forwards.rs` fails
   until it does). Search the tree for other `impl Store for` wrappers in product code
   and say what you found.
5. `ko-packs`: the Node-target selection reads claims by subject and by object node
   instead of listing Claim. The selected claims, their order and the cut must be the
   same as today for every input (look at what today's filter really matches before you
   replace it). Say which whole-type listings remain in `ko-packs` after this.

Public signatures do not change; you may add.

## Acceptance tests

- The conformance case passes on `MemoryStore` and `PgStore`.
- `ko-packs`, with a store wrapper that counts calls: planning a pack for a node makes
  the same calls on a tenant with 10 unrelated claims as with 2,000, and none is a
  listing of Claim.
- A test that the selection for a node is identical before and after on a fixture with
  claims about the node, claims naming it as object, both, and neither (compute the
  expected set independently in the test, not with the code under test).
- Existing tests pass unchanged; if one must change, say which and why.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  `ko-store`, `ko-store-pg` (with `KO_TEST_DATABASE_URL`), `ko-packs`, `ko-api`,
  `ko-worker`; in `backends/omnigraph`: `cargo test --test conformance`.

## Out of scope

`search_text`. Tenant and Type packs. `best_pack`.
