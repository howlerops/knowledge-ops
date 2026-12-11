# 0201 (fix): the conflicts list answers quickly

- **Wave:** 110
- **Crates:** `ko-api`
- **Depends on:** 0188
- **Plan reference:** ADR 0016 (open and search under 300 ms p95)

## Files you own

`crates/api/src/routes.rs` (`list_conflicts` only), `crates/api/src/views.rs` (the
conflict views only), `crates/api/src/files.rs` (`conflict_evidence_json` and what it
calls only), `crates/api/tests/conflicts_list_cost.rs` (new), `crates/api/AGENTS.md`
(your section). Another worker (0199) is adding `crates/api/src/recheck*` and route
lines in `lib.rs`/`serve.rs`; do not touch those.

## Problem

On the deployed app (Fly, managed Postgres, 44 open conflicts) `GET /v1/conflicts` takes
9 to 10 seconds, three times in a row. The handler builds the list and then reads
evidence one conflict at a time; the views read each side one at a time. The phone tab
bar shows the open count, so every screen pays for it.

## What to do

1. Measure first: count store round trips for a list of 1, 10 and 50 conflicts with a
   counting store wrapper (there are examples in `crates/api/tests` and
   `crates/store-pg/tests/by_prop_cost.rs`). Write the numbers in your report.
2. Make the number of store round trips independent of the number of conflicts, or at
   worst a small constant per page: batch reads (the store has multi-get and
   `edges_to`/`by_prop` forms; use what exists, do not add store API), and read
   evidence for all listed conflicts together. Keep the response identical, byte for
   byte, for the same data (add a test that compares old and new output on a fixture
   before you delete the old path).
3. Add `?limit=` (default 50, max 200) and `?cursor=` to the list, and a cheap count:
   `GET /v1/conflicts?count=1` → `{ "open": n }` with a constant number of round trips.
   The existing response shape without parameters stays valid (first page; add
   `next_cursor` when there is more).
4. Access rules unchanged: a caller sees exactly the conflicts and evidence they saw
   before. Test with a restricted member.
5. Test `conflicts_list_cost.rs`: round trips for 50 conflicts are under a stated bound
   and do not grow from 10 to 50. Memory and Postgres.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test -p ko-api`, with and without
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
