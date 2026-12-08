# 0156: Conflicts naming a claim are not read one claim at a time

- **Wave:** 83
- **Crates:** `ko-packs`, `ko-conflict`
- **Depends on:** 0154
- **Plan reference:** ADR 0016 ("Where one job waits"); `docs/spikes/0154-where-one-job-waits.md` (sections 2 to 5)

## Goal

Spike 0154: 60% of the statements of an ingest group (2,140 of 3,574) are "conflicts
naming this claim" reads, one `nodes_by_prop` on `claims` per claim: about 50 per pack
(`crates/packs/src/build.rs` `candidates_of_subject` and what it calls,
`crates/packs/src/incremental.rs`) and 49 per new claim
(`crates/conflict/src/detect.rs` `ensure_conflicts_of`, `sweep.rs`). Make the number of
these reads independent of the number of claims, with the same results.

## Files you own

- `crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`
- `crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`

## Public API (contract)

No removals or signature changes. Additions allowed; list them. No change to `Store`,
`ko-store-pg` or the worker (another agent, 0155, is changing those now; do not edit
them and do not depend on its work).

## Behaviour

1. Every pack built and every conflict found is the same as before, for every input:
   same claims chosen, same rank, same contested set, same conflicts created, none
   doubled. Whatever statuses today's per-claim read returns (it has no status filter,
   so resolved conflicts too), your replacement returns for that claim.
2. The reads: one read (or a small constant number) of the tenant's conflicts at a
   head, matched to claims in memory. Decide between the conflict type listing and the
   status reads `ensure_open_conflicts` already makes, by what result 1 requires. If
   resolved conflicts are needed and can be many, say what it costs at 1,000 and
   10,000 conflicts (a test or bench with numbers) and keep the per-claim path as the
   fallback above a constant you choose and justify.
3. Within one job the set is carried from one pack or one claim to the next instead
   of being read again, and brought up to date from what the job's own commits and the
   log say changed (the pattern of spec 0150, `KEPT_PROFILES` and the incremental pack
   update): never a stale set at a new head. If the log cannot say (a merge, a gap),
   read again.
4. Do not batch with `props @> ANY(array)` or an OR chain: measured slower in 0154.
5. Tenancy and erasure: the set is per tenant, holds nothing after a purge of that
   tenant in this process, and is never used for another tenant.

## Acceptance tests

- Equivalence: for generated tenants (fixed seeds; claims with subjects and objects,
  conflicts open, in review and resolved, several naming the same claim, claims with
  none), the old per-claim path and the new path give identical pack contents and
  identical detection results. Keep the old path callable for the test.
- Read counts with a counting store: building the packs of one subject with 50 claims,
  and detecting for 20 new claims, makes a number of conflict reads that does not grow
  with the claims (assert the bound).
- A conflict created or resolved by a commit between two packs of one job is seen by
  the second pack.
- A head the log cannot connect to forces a fresh read.
- All existing tests of both crates pass unchanged, including with
  `KO_TEST_DATABASE_URL` set where they use it.

## Report

Conflict reads per pack and per new claim before and after (your test numbers), the
choice made in 2 and its cost, deviations.
