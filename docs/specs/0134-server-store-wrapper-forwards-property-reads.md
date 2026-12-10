# 0134: the server's store wrapper forwards reads by property

- **Wave:** 65
- **Crates:** `ko-api`
- **Depends on:** 0128, 0133
- **Plan reference:** `docs/spikes/0133-load-after-reads-by-property.md` (cost 1);
  `docs/adr/0016-scaling-a-large-tenant.md`

## Files you own

`crates/api/src/main.rs`, `crates/api/tests/store_wrapper_forwards.rs`,
`crates/api/AGENTS.md`.

## The fault

`ScrubbingStore` (`crates/api/src/main.rs`), the wrapper the server puts around `PgStore`,
implements `Store` method by method and has no `nodes_by_prop`. The trait default answers
instead: it lists the whole type and filters in memory. So in the running server none of
the callers moved in 0129 to 0132 reaches the Postgres index, and each call costs a
whole-type listing. Load run 0133: the property index had no scans from the server, the
type index had 216,705, and the worker drained no faster than in 0124.

## Change

- `ScrubbingStore::nodes_by_prop` forwards to the inner store.
- A test that fails when `Store` has a method `ScrubbingStore` does not name. The wrapper
  holds a concrete `PgStore`, so the test compares the two sources.

## Acceptance tests

- `cargo test -p ko-api --test store_wrapper_forwards`.
- With the forward removed, the first test fails and names `nodes_by_prop`.
- `./scripts/check.sh`; `ko-api`, `ko-store-pg`, `ko-worker` with `KO_TEST_DATABASE_URL`.

## Out of scope

The effect under load (0135). The other wrappers in tests.
