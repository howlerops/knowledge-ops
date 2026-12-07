# 0125: building a pack does not read the whole tenant

- **Wave:** 61
- **Crates:** `ko-packs`
- **Depends on:** none
- **Plan reference:** `docs/spikes/0124-load-after-the-source-read-fix.md` (cost 1 and cost 3); `docs/adr/0016-scaling-a-large-tenant.md`

## Why

After 0123 a save is acknowledged in under 0.1 s at 8,000 records, but its ingest job
takes 9 s, and the worker drains 2 jobs per second. Stack samples put 9 of 11 busy
samples in `PackBuilder::plan`. Asks list every Pack per target (1,405 SQL transactions
per ask at 7,999 records).

## Files you own

`crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`.

## Path

`PackBuilder::plan` and what it calls (`crates/packs/src/build.rs`): the staleness check
that diffs the pack's `built_from` commit against the head (about line 153; the watched
set is small, so compare the watched nodes at the two commits instead), the candidate
claims (about 498), the conflicts (about 478 and 591); and the lookup of existing packs
for a key or target (about 429 to 445), which the ask path calls.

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

- A pack that is current is still found current, and one whose cited claim, conflict or
  target changed is still found stale: pin each case.

## Out of scope

Callers in `ko-interview`, `ko-answer`, `ko-chat` (report what they would need).
