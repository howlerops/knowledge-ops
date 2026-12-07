# 0128: the store reads nodes of a type by a property value

- **Wave:** 62
- **Crates:** `ko-store`, `ko-store-pg`
- **Depends on:** 0118
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (section "After the first fix"); reports of 0125 and 0127 in `work/done/`

## Why

The engines above the store list every node of a type and filter in memory, because the
`Store` trait has no narrower read: claims of one subject, packs of one target,
conflicts that name one claim, a person or entity by name, an open question by text.
With 500,000 records these listings are what a save and an ask cost.

## Files you own

`crates/store/src/**`, `crates/store/tests/**`, `crates/store/AGENTS.md`,
`crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`,
`crates/store-pg/migrations/**` if the crate keeps migrations there.

## Public API (a contract: other workers will code against it next)

Added to `ko_store::Store`, with a default implementation so every other store compiles
and behaves correctly without change:

    /// Nodes of type `ty` at `at` whose top-level property `key` equals `value`, or, when
    /// the property is an array, contains `value`. Sorted by node id. Deleted nodes and
    /// nodes without the property are not returned.
    async fn nodes_by_prop(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError>;

The default is `nodes_by_type` filtered in memory with exactly that rule. Equality is
JSON equality (a string equals the same string, case and all; a number equals the same
number; no coercion). `value` is a scalar (string, number, bool); for an object, array or
null `value` return `StoreError::Unsupported` or the crate's nearest existing error, and
say which.

If the property type in `ko-kernel`'s `Node` is not `serde_json::Value`, use the type the
node's `props` map really holds and say so in the report; do not change `ko-kernel`.

## Behaviour

1. `MemoryStore`: keep the default, or override it if that is simple; it is a test store.
2. `PgStore`: one indexed query. Time to answer and bytes read depend on the number of
   matching nodes, not on the number of nodes of the type or in the tenant. It must be
   right at every `Ref`: a branch head, an old commit, a branch other than `main`, after
   a merge, after a node was changed so that it no longer matches, after it was deleted,
   after a purge rewrote old versions. Use the same visibility rule as `BY_TYPE`
   (`crates/store-pg/src/sql.rs`).
3. The index is created by `migrate()` on an existing database without rewriting data in
   a way that blocks writers for long; say what it does on a 500,000-node tenant (measure
   if you can, say so if you extrapolate) and what it adds to the size of the database
   and the cost of a commit.
4. Purge and scrub still work and still remove erased text from the index as well as the
   tables (extend the existing erasure tests to look in the index).
5. Tenancy: the call takes `&TenantCtx`; another tenant's nodes are never returned.

## Acceptance tests

- Conformance kit (`crates/store/src/testkit.rs`): a new case that every store must pass
  (it runs against `MemoryStore`, `PgStore` and the bucket store, which keeps the
  default): string, number and bool values; array property containing the value; no
  match; a node changed out of matching; deleted; an old commit still answers as it was;
  another branch; after a merge; another tenant; unsupported `value`. The lead will
  update `backends/omnigraph` to run the new case; do not edit it.
- `PgStore` (gated on `KO_TEST_DATABASE_URL` like the crate's other tests, each in its
  own database, dropped at the end): `EXPLAIN` of the query on a tenant with 50,000 nodes
  of the type and 10 matches shows an index is used and no sequential scan of the
  versions; the same query takes about the same time with 5,000 and with 50,000
  non-matching nodes (state the two times).
- `migrate()` on a database made by the previous version, with data, adds the index and
  the call answers correctly for nodes written before.
- The erasure test of item 4.
- `cargo fmt`, `cargo clippy --all-targets -- -D warnings`, `cargo test` for `ko-store`
  and `ko-store-pg` (the latter with and without `KO_TEST_DATABASE_URL`), and
  `cargo test -p ko-graph -p ko-api` to show nothing else broke.

## Out of scope

Callers (packs, ingest, conflict, belief, answer: next specs). Range queries, prefix or
case-insensitive match, several properties at once, paging. The bucket store's own index.
