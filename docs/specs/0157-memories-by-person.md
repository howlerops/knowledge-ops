# 0157: Reading a person's memories does not read every version that names them

- **Wave:** 84
- **Crates:** `ko-store-pg`, `ko-chat`
- **Depends on:** 0155
- **Plan reference:** ADR 0016 ("Where one job waits"); `docs/spikes/0154-where-one-job-waits.md` (Remember job, ranked change 3)

## Goal

Spike 0154: 15.4 of a `Remember` job's 20 ms is one by-property read asked twice:
`Memory` nodes by `person`. The index returns the 3,250 versions that carry the
person's id and the type is tested afterwards (7.7 ms each at that size, and it grows
with the person's history). Make that read cost in proportion to the person's
memories, and ask it once.

## Files you own

- `crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/AGENTS.md`,
  `crates/store-pg/migrations/**` if a migration is needed
- `crates/chat/src/**`, `crates/chat/tests/**`, `crates/chat/AGENTS.md`

## Public API (contract)

No removals or signature changes. Additions allowed; list them. Results of
`nodes_by_prop` and `nodes_by_prop_path` are unchanged for every input (the store
conformance suite decides).

## Behaviour

1. Find why the by-property statement (`crates/store-pg/src/sql.rs` `by_prop`, spec
   0149) reads versions of other types for this question, with `EXPLAIN (ANALYZE,
   BUFFERS)` on a tenant shaped like the spike's (one person named by thousands of node
   versions of several types, a few dozen `Memory` nodes). Fix it in the statement or
   its index so the type narrows the scan. Do not use `props @> ANY(array)` or an OR
   chain over values (measured slower in 0154). If an index or migration changes, it
   must apply to existing tenants' tables as the other migrations do, and say what it
   costs on a large table.
2. Other by-property reads must not get slower: show plans and timings for the
   `Claim` by `subject` read and the `Conflict` by `claims` read before and after.
3. In `ko-chat`, the `Remember` path asks for the person's memories once per job (pass
   the result along instead of reading again). Same memories written, same order.
4. If memory is off for the tenant or the person and the read is not needed, do not
   make it; only if today's behaviour already allows that without changing results.

## Acceptance tests

- `ko-store-pg` (needs `KO_TEST_DATABASE_URL`): a plan test in the style of
  `crates/store-pg/tests/by_prop_plans.rs`: with N versions of other types naming the
  value and M `Memory` nodes, the rows the scan reads are bounded by a small multiple of
  M's versions, not by N (assert on the plan's row or buffer counts at two values of N).
- The conformance suite and all existing tests pass unchanged.
- `ko-chat`: a counting store shows one memories-by-person read per `Remember` run, and
  the memories written equal those of the old path on fixed inputs.

## Report

The cause, the plans before and after, timings at the spike's size, any migration and
its cost, deviations.
