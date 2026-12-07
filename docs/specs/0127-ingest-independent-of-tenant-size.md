# 0127: an ingest job does not read the whole tenant

- **Wave:** 61
- **Crates:** `ko-interview`
- **Depends on:** none
- **Plan reference:** `docs/spikes/0124-load-after-the-source-read-fix.md` (cost 1)

## Why

One ingest job takes 9 s at 8,000 records and the worker drains 2 jobs per second
against a need of about 100. Part of it is in `ko-packs` (spec 0125, another worker, in
parallel: do not edit that crate). The rest is in the ingest itself.

## Files you own

`crates/interview/src/ingest.rs`, `crates/interview/tests/**`,
`crates/interview/AGENTS.md`.

## Path

The ingest of one capture or window, as `ko-worker` `run_ingest` calls it
(`crates/interview/src/ingest.rs`; spike 0124 names lines about 980, 1359, 1458, 1572,
1841). List every store read on that path with what it grows with, before and after.

## Rule for this item

The cost of the path named below must not grow with the number of records in the tenant:
no `Store::diff` between snapshots, no whole-type listing (`nodes_by_type`,
`records_of::<T>`, `View::nodes_of_type`) of a type whose count grows with use (Claim,
Source, Pack, Conflict, Entity, Thread, Message and the like), where a read by id, an
edge traversal from a known node (`edges_from`, `edges_to`) or a page will do. The
results must be the same as today for every input: this is a cost change, not a
behaviour change. Public signatures do not change; you may add to them.

Where the `Store` trait (`ko-store`) has no call that would make a step independent of
tenant size, do not change the trait: leave that step, and report it with file and line,
what call is missing, and how the step grows (per scope, per subject, per tenant).

## Acceptance tests (in addition to those named below)

- A store wrapper that counts calls (see `crates/graph/tests/write_reads.rs` for one):
  the path makes the same calls on a tenant with 10 unrelated records as on one with
  2,000 unrelated records, and none is `diff` or a whole-type listing of a growing type,
  except the steps you report as left.
- Every existing test of the crate passes unchanged. If one must change, say which and
  why. Do not weaken a test.
- `cargo fmt -p`, `cargo clippy -p .. --all-targets -- -D warnings`, `cargo test -p` for
  the crate, and `cargo test -p` for each crate that depends on the changed functions
  (list them with results).

## Out of scope

`ko-packs`, `ko-worker`, the model calls, coalescing of jobs.
