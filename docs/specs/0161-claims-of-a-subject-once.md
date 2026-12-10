# 0161: Conflict detection does not read a subject's claims again for every group

- **Wave:** 86
- **Crates:** `ko-conflict`
- **Depends on:** 0156, 0159
- **Plan reference:** ADR 0016 ("After the four job fixes"); `docs/spikes/0159-load-after-job-reads.md` (section 2 "The statements that remain", section 6 point 2)

## Goal

After 0155 to 0158 a worker group of 14 saves still makes 728 `Claim` by `subject`
reads (`crates/conflict/src/detect.rs`, the `by_subject` map and its one
`nodes_by_prop` per subject): 69% of the group's time inside Postgres. None repeats
within a job, so the per-job memory (0155) does not help; they are per subject touched
by a candidate. Cut them, with the same conflicts found.

## Files you own

`crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`.

## Public API (contract)

No removals or signature changes. Additions allowed; list them. No change to `Store`,
`ko-store-pg` (another agent, 0160, is changing it now) or the worker.

## Behaviour

1. First find out why a group of 14 saves reads 728 subjects: which step asks (the
   candidates of a new claim, neighbours, the sweep), how many subjects are distinct
   per new claim, and how many of the reads return claims that are then used for
   anything. Report the numbers from a test tenant shaped like the load seed (many
   sources, each new claim about its own or a shared subject).
2. Then remove the reads that are not needed, in this order of preference: (a) a read
   whose result cannot change the outcome is not made (for example the claims of a
   subject are only needed once two claims are already known to be about one matter;
   or the claim records already in hand carry the subject); (b) what is needed for
   many subjects is read in one pass where the store has a call for it today
   (`get_nodes`, a type listing only if bounded); (c) a set carried from job to job in
   the engine and advanced from the log, as `crates/packs/src/conflicts.rs` does (ids
   only, per tenant, dropped by a `forget_tenant` the worker's purge can call, a cap
   with the per-subject read as fallback).
3. The conflicts found, their claims, edges and the model calls made are identical to
   today's for every input. Keep today's path callable (doc-hidden) for the test.
4. No `props @> ANY(array)`, no OR chain over values. Tenancy and erasure as in 0156:
   nothing erasable kept in memory beyond a job, nothing shared between tenants.

## Acceptance tests

- Equivalence on generated tenants with fixed seeds (shared subjects, linked
  subjects, statements naming another subject, corrections): detect then sweep, old
  path against new: same conflicts, edges, model requests.
- With a counting store: detection for 14 new claims on a tenant where candidates span
  many subjects makes a number of `Claim` by `subject` reads bounded by a constant or
  by the new claims, not by the candidates' subjects (assert the bound; say what it
  was before).
- If you carry a set: a claim added, retracted or superseded by a commit between two
  runs is seen by the second; a head the log cannot connect forces a fresh read;
  `forget_tenant` drops it.
- All existing tests of the crate pass unchanged; also run
  `KO_TEST_DATABASE_URL=... cargo test -p ko-worker` and report (do not edit it; if you
  added a `forget_tenant`, say that the worker's purge should call it, the lead wires
  it).

## Report

The numbers from 1, what you removed and how, reads before and after, deviations.
