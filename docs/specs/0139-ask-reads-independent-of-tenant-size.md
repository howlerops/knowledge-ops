# 0139: an ask's store reads do not grow with the tenant

- **Wave:** 68
- **Crates:** `ko-graph`, `ko-answer`, `ko-chat`
- **Depends on:** 0128, 0135, 0137
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("With the fixes in
  effect", cost 3); `docs/spikes/0135-load-with-the-forward-in-place.md`

## Files you own

`crates/graph/src/view.rs`, `crates/graph/tests/**` (new files only),
`crates/graph/AGENTS.md`, `crates/answer/src/**`, `crates/answer/tests/**`,
`crates/answer/AGENTS.md`, `crates/chat/src/**`, `crates/chat/tests/**`,
`crates/chat/AGENTS.md`.

Not `ko-store`, `ko-store-pg`, `ko-packs`, `ko-api`.

## The cost

Load run 0135: one ask made 383 SQL transactions at 1,000 records, 1,035 at 3,625 and
about 1,300 to 1,500 at 6,000 to 10,000; ask p50 with 8 clients went from 0.40 s to
1.68 s. 13 of 17 busy stack samples were in `View::node` < `Store::get_node`, one node at
a time. Named callers: `crates/answer/src/engine.rs` (about 525, 948, 965),
`follow_up.rs` 116, `crates/chat/src/ask.rs` (133, 325, 396, and the listings of
`Memory` at 201 and `TopicStats` at 473), and `PackBuilder::best_pack` (lists every Pack;
that one is `ko-packs` and out of your lane: report what it costs, do not change it).

## What to do

1. **Measure first.** With a store wrapper that counts calls by method and type
   (`crates/graph/tests/write_reads.rs` and `crates/packs/tests/tenant_size.rs` have
   one), run the ask path the way the server runs it (`crates/chat/src/ask.rs` through
   `ko-answer`; use the crates' existing test fixtures and the mock model) on a tenant
   with 10 unrelated records and one with 2,000 (claims, sources, threads, messages,
   memories, topics, packs of other subjects). List every store call that differs, with
   the count at each size and the file and line that makes it. Put this table in your
   report: it is the main deliverable even where you cannot fix a line.
2. **Fix what is in your lane, with the same answer for every input:**
   - a read that is repeated for the same node within one ask: read once (a per-ask
     memo is fine; it must be keyed by the view's commit and principal, never shared
     across principals or tenants);
   - a whole-type listing that is then filtered by an exact top-level property: use
     `Store::nodes_by_prop` (0128) or `nodes_by_prop_path` (0137) through a new `View`
     method that applies the same authorisation (`present`) as `nodes_of_type`, so
     nothing unreadable is returned and existence is not leaked;
   - a loop of `View::node` over ids that came from a search or a pack: keep it if the
     number of ids is bounded by a config limit and say what the bound is; fix it if the
     number grows with the tenant.
   Where the match is not an exact stored top-level or nested property (look at the
   node's JSON, not the Rust field), do not approximate: keep it and report it.
3. Authorisation is not weakened anywhere: every node that reaches the caller went
   through the same check as today. Say so explicitly for each changed read.

Public signatures do not change; you may add.

## Acceptance tests

- The counting test from step 1, kept as a test: after the fix the ask makes the same
  store calls at 10 and 2,000 unrelated records, except the lines you report as left
  (assert those explicitly so the test documents them).
- A test that a principal who may not read a node does not get it through the new
  `View` read, and that the result equals `nodes_of_type` filtered the old way on a
  fixture with readable and unreadable nodes.
- Existing tests pass unchanged; if one must change say which and why.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  `ko-graph`, `ko-answer`, `ko-chat`, and for `ko-api` and `ko-worker` (with
  `KO_TEST_DATABASE_URL`).

## Out of scope

`best_pack`. The text search. The model calls.
