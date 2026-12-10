# 0149: The by-property read costs what it matches, under any plan

- **Wave:** 78
- **Crate:** `ko-store-pg`
- **Depends on:** 0137, 0148
- **Plan reference:** ADR 0016; `docs/spikes/0147-load-after-the-index-catch-up-fix.md`

## Goal

Spike 0147 found reads by property are 51% of the worker's statements at 10,000 records,
and a hand-run plan of the statement read every Claim version row (heap rows 2,168 at
1,084 records, 20,000 at 10,000). The crate's own test
(`the_query_uses_the_index_and_its_cost_follows_the_matches`) passes, so the server is
probably running a different plan from the test: the server's statements are prepared
and reused (a generic plan after a few executions), and a fresh tenant has no table
statistics for its first minute (spike 0141). When this is done the cost of
`nodes_by_prop` and `nodes_by_prop_path` follows the number of matching rows whatever
plan mode the server is in and whether or not the tables were analysed.

## Files you own

`crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`.

## Public API (contract)

No change.

## Behaviour

1. First reproduce. In a test, load a tenant with at least 20,000 Claim versions where
   the probed value matches about 10, and measure buffers and rows read by the
   by-property statement (EXPLAIN (ANALYZE, BUFFERS) of the exact statement text the
   store runs, with the store's parameter types) in four settings: custom plan and
   `plan_cache_mode = force_generic_plan`, each with and without `ANALYZE` having run.
   Report the four numbers before any change. If none of them grows with the tenant,
   say so plainly, do not change the statement, and report what else could explain
   0147's finding (look at `scripts/load/pgclassify147.py` and the 0147 notes for the
   exact statement text sampled).
2. If any does, reshape the statement so the candidates come from the property index
   first and the version rows are probed by key for those candidates only, in a form
   the planner cannot reorder into a scan of the type (for example a materialised
   candidate set, then a lateral probe). Same results as today in every case the
   existing tests and the conformance suite cover.
3. After the change, rows and buffers read in all four settings stay within a small
   constant factor of the matches when the tenant grows fourfold.
4. Do the same check for `GET_NODES`, `SEARCH` is out of scope.
5. No session-level planner settings in product code (no `SET enable_*`), no hints
   extension.

## Acceptance tests

`crates/store-pg/tests/by_prop_plans.rs`:

- `cost_follows_the_matches_under_a_generic_plan`
- `cost_follows_the_matches_without_statistics`
- `cost_follows_the_matches_for_a_nested_path` (the `nodes_by_prop_path` probe)
- existing `by_prop.rs`, `by_prop_path.rs`, conformance: unchanged and passing.

## Out of scope

Other crates; the store's text search; whole-type listings.
