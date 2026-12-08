# 0158: The packs of one refresh are written in one commit

- **Wave:** 84
- **Crates:** `ko-packs`
- **Depends on:** 0155, 0156
- **Plan reference:** ADR 0016 ("Where one job waits"); `docs/spikes/0154-where-one-job-waits.md` (ranked change 5, prototype A in `spikes/0154-job-time/proto.patch`, section 5 "What could go wrong")

## Goal

An ingest group refreshes about 28 packs and commits each one: 28 of the group's 31
commits. Each commit moves the head, so everything the job remembered about the old
head (spec 0155) and the open-conflict set (spec 0156) has to be read or advanced
again 28 times, and a reader can see half of a group's new packs. Write the packs of
one refresh in one commit.

## Files you own

`crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`.

## Public API (contract)

No removals or signature changes. Additions allowed; list them. The worker calls
`refresh_many` (or what it calls today) unchanged.

## Behaviour

1. All packs of one refresh call are planned and built against one head and written
   in one transaction and one commit. The content of every pack equals what the
   one-commit-each path wrote for the same input, except where a later pack of the same
   refresh used to see an earlier pack's commit; if any pack reads another pack, find
   out, say so, and keep the result the same.
2. The freshness promise is unchanged: after the refresh returns, the same packs are
   fresh as before. A pack that fails to build (model error) does not stop the others
   from being written; say how the failures are reported, as today.
3. The commit names the head it read. If the head moved, the refresh does not redo the
   model calls it already made when the claims its packs cite did not change: it
   re-plans against the new head and reuses a built pack whose inputs (cited claims,
   contested set, prompt) are identical, rebuilding only the others. Bound the retries
   as today's path does.
4. Erasure: a pack is never written with text from a claim that the head it commits on
   no longer has. The re-plan in 3 is what guarantees it; test it.
5. A crash before the commit leaves no partial packs; the next run finds the packs
   stale and builds them.
6. Keep the one-commit-each path callable (doc-hidden) for the equivalence test only.

## Acceptance tests

- Equivalence on generated tenants (fixed seeds): same packs, same model prompts, as
  the one-commit-each path.
- One refresh of K packs makes one commit (count commits through the log).
- A reader at any commit sees either none or all of a refresh's new packs.
- Head moved between plan and commit by another writer that did not touch the cited
  claims: one more commit attempt, no further model calls (count them). By a writer
  that changed a cited claim: only the affected packs are rebuilt.
- A claim erased (or superseded) between plan and commit does not appear in the
  written pack.
- One pack's model failure: the others are committed, the failure is reported as today.
- All existing tests of the crate pass unchanged; also run
  `KO_TEST_DATABASE_URL=... cargo test -p ko-worker` and report (do not edit it).

## Report

Commits per refresh before and after, what 3 reuses, deviations.
