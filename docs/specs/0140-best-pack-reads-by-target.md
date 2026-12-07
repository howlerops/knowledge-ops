# 0140: finding a pack does not list every pack

- **Wave:** 69
- **Crates:** `ko-packs`
- **Depends on:** 0137, 0139
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md`; `work/done/0139.toml`,
  `work/done/0129.toml`

## Files you own

`crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`.

## The cost

`best_pack` (`crates/packs/src/build.rs`, about 431 to 462) lists every Pack through
`view.records::<Pack>()` and filters by target in memory. One answered ask calls it once
per pack target (6 listings of every pack in the 0139 counting test), and it is the one
read of an ask that still grows with the tenant. `stale_after` lists every Pack too, in
the worker after each commit.

## Change

A Pack stores its target as `"target": "tenant"`, `{"node": "<uuid>"}`, `{"type": ".."}`
or `{"goal": "<uuid>"}` (look at the stored JSON, not the Rust type, and confirm).
`Store::nodes_by_prop` (0128) and `nodes_by_prop_path` (0137) read by an exact top-level
or nested scalar; `View::nodes_by_prop`, `nodes_by_prop_path` and `records_by_prop`
(0139, `crates/graph/src/view.rs`) do the same with the view's permission check.

1. `best_pack` reads the packs of its target by property instead of listing, for every
   target shape that an exact read can express, through the `View` so the permission
   check and the clearance check on `label_set` stay exactly as now. The pack chosen
   must be the same as today for every input, including ties.
2. `stale_after`: say what it needs from the list (it runs in the worker per commit) and
   move it to reads by target where the changed nodes of the commit name the targets;
   keep and report what cannot be expressed exactly.
3. Report every whole-type listing left in `ko-packs` with what it would need.

Public signatures do not change; you may add.

## Acceptance tests

- With a counting store: `best_pack` for a node, a goal, a type and the tenant makes the
  same calls with 10 unrelated packs as with 2,000, and none is a listing of Pack (except
  shapes you report as left, asserted explicitly).
- The pack chosen equals the one the old listing would choose, on a fixture with several
  packs per target (different scopes, label sets, ages), packs of other targets, and a
  principal who may not read some of them. Compute the expectation independently in the
  test.
- Same two for `stale_after` where you moved it.
- Existing tests pass unchanged; if one must change say which and why.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  `ko-packs`, `ko-answer`, `ko-chat`, `ko-worker`, `ko-api` (with `KO_TEST_DATABASE_URL`).

## Out of scope

Tenant and Type pack selection of claims. Other crates.
