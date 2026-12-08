# 0160: The by-property read costs per call what it did before 0157

- **Wave:** 86
- **Crates:** `ko-store-pg`
- **Depends on:** 0157, 0159
- **Plan reference:** ADR 0016 ("After the four job fixes"); `docs/spikes/0159-load-after-job-reads.md` (section 6 point 1, `scripts/load/byprop159.py`, `spikes/0159-load/exp_type_in_path.py`, `scripts/load/results/0159/byprop-variants.txt`)

## Goal

Spec 0157 made the by-property statement probe a typed index
(`node_text_key(ty, props)`, four probes). It fixed the read that many other types name
(`Memory` by `person`: 22.9 to 1.5 ms) and made the common narrow read slower: `Claim`
by `subject` on the 10,000-record load tenant went from 0.64 / 0.44 ms to 1.14 / 0.95 ms
a call with the same buffers, and a worker group makes 728 of them. Get both: the
narrow read at its old cost or better, the wide read still bounded by the type.

## Files you own

`crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`.

## Public API (contract)

No removals or signature changes; results of every read unchanged (conformance decides).

## Behaviour

1. Find the cause first, with measurements on a tenant shaped like the load seed
   (about 10,000 sources, 11,000 claims, few other types naming a claim's subject; build
   it in a test database `ko_w160*` with the store's own API or the load harness) and on
   the 0157 wide shape: planning time against execution time (`EXPLAIN (ANALYZE,
   BUFFERS)`, and whether the statement is prepared once per connection or planned on
   every call, since its text is built per tenant), the cost of the expression in the
   bitmap recheck, the four probes against two, building the probe values in SQL
   against passing them as parameters, generic against custom plans. Write down what
   each costs.
2. Fix what the measurements show. Candidates, yours to choose by the numbers: probe
   values passed as parameters; the two `NULL`-type probes dropped once the partition is
   known to be fully backfilled (a fact recorded at migrate and checked cheaply, never
   assumed); a stored generated key column instead of a function in the index so the
   recheck does not rebuild it; the statement prepared and its plan reused; a plain
   B-tree or the old `props` index for the shapes it serves better, chosen by the
   statement text, not at run time per call unless that is free.
3. No `props @> ANY(array)` and no OR chain over values.
4. If the schema or an index changes, the migration follows 0157's pattern (online, in
   batches, restartable) and you say what it costs on the 110,603-row table (0159
   measured 0157's at 7.2 s and +60% table size).
5. Nothing else gets slower: `get_nodes`, by-path reads, commits (the write path's
   index maintenance per node version must not grow; say if it shrinks).

## Acceptance tests

- A timing or plan test that can run in CI: on the narrow shape the statement's
  buffers and plan nodes are no more than the pre-0157 statement's (keep the old text
  doc-hidden for the comparison, as `statement_text` does), and on the wide shape the
  bound of 0157's tests still holds.
- A written before and after table in the report from at least 200 calls each, same
  session, warm: narrow read (most claimed subject, median subject), wide read,
  `Conflict` by `claims`, `Pack` by `target`: mean and p95 inside Postgres and wall
  from the client.
- Conformance and all existing `ko-store-pg` tests pass unchanged with
  `KO_TEST_DATABASE_URL`; also run `cargo test -p ko-worker` and `-p ko-api` with it
  and report.

## Report

The cause with its numbers, what you changed, the table, migration cost, deviations.
If you cannot get the narrow read back to its old cost, say so plainly with the best
you reached and why.
