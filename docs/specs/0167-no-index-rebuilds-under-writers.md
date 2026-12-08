# 0167: The text index is not rebuilt whole while writers are active

- **Wave:** 92
- **Crates:** `ko-index`, `ko-worker` (`text_search.rs` only), `ko-store` (additions to `job_reads` only, if needed)
- **Depends on:** 0146, 0155, 0166
- **Plan reference:** ADR 0016 ("After delayed packs and lasting kept sets"), ADR 0017; `docs/spikes/0166-load-after-delayed-packs.md` (the live-row stall; `scripts/load/results/0166/` has the rebuild log lines)

## Goal

Spike 0166: with 8 writers saving at 19.6 a second into a 10,000-record tenant for
60 s, the server logged 28 `text index catch-up ... outcome="rebuilt"` of 55.6k nodes
(946 `applied`, 5,157 `current`), each about 2 s in the tenant's lane; ingest attempts
then lost the head race up to 5 times and 1,221 jobs were queued at the end. A held
backlog (no writers during the drain) shows none. Find why `catch_up` rebuilds and
stop it.

## Files you own

- `crates/index/src/**`, `crates/index/tests/**`, `crates/index/AGENTS.md`
- `crates/worker/src/text_search.rs`, `crates/worker/tests/text_*.rs`
- `crates/store/src/job_reads.rs`, `crates/store/tests/**`, `crates/store/AGENTS.md` (additions only)

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. Reproduce first, in a test without wall-clock sleeps: a tenant, an index at commit
   A, and the interleaving that makes `TextIndexer::catch_up`
   (`crates/index/src/text_indexer.rs`) return `Rebuilt`. The lead's hypothesis, to
   confirm or refute with that test: a catch-up that runs inside a worker job's read
   scope (spec 0155, `ko_store::job_reads`: the branch head is remembered for the job)
   resolves an older head than the commit the index already records (another task, a
   request's search or the background catch-up of spec 0146, advanced the index to the
   real head). The index's commit is then not on the first-parent chain of the stale
   head, `changed_since` gives `None`, the index is rebuilt and its commit set back to
   the stale head, and the next catch-up elsewhere does the same in the other
   direction. Other candidates to rule out: `store.log` failing or timing out under
   load, the window not reaching the commit, more than `CATCH_UP_LIMIT` nodes, a merge.
   Report what it was, with the test that shows it.
2. Fix the cause. Whatever it is, these must hold afterwards:
   - An index that is ahead of the head a caller resolved (the caller's head is an
     ancestor of the index's commit on the first-parent chain) is `Current` for that
     caller: no rebuild, no write, and the index's commit never moves backwards.
   - A catch-up reads the real head of `main`, not a head remembered for a job. If
     `job_reads` needs a way to read outside the scope for this, add it (additive) and
     say so.
   - A rebuild happens only when the index has no commit, the history was rewritten
     (a purge: the recorded commit is on no chain), or the gap is over the limits; each
     rebuild logs why at info level (one of a fixed set of reasons).
   - Two catch-ups of one tenant at once do the work once (the tenant lock in
     `text_search.rs` already serialises them; keep that).
3. Search results are unchanged: a search still sees every commit made before it
   started (spec 0146's promise, `a_commit_by_this_process_is_searchable_at_once`).
   Conflict detection inside a job searches for candidates: say whether it must see
   the claims its own job just wrote, and prove it still does.
4. Erasure: after a purge the index still forgets what was erased (existing tests).

## Acceptance tests

- The reproduction from 1, failing before the fix (say how you checked) and passing
  after: under that interleaving, zero rebuilds.
- An index ahead of the caller's head: `Current`, the recorded commit unchanged.
- A catch-up started inside a `job_reads` scope whose remembered head is old applies
  up to the real head.
- A worker-level test (`crates/worker/tests/text_*.rs`): an ingest job running while
  another task commits and searches; count rebuilds through `TextIndexStats`
  (`rebuilt` stays 0, `applied` grows), and every committed claim is found by search
  afterwards.
- Rebuild reasons: no commit, purge, over the limit: each logged with its reason
  (assert through the returned value, not by parsing logs, if you add one).
- All existing tests of `ko-index`, `ko-store` and `ko-worker` pass unchanged, with
  `KO_TEST_DATABASE_URL` set; also run `cargo test -p ko-api` with it and report.

## Report

The cause, the test that shows it, what changed, deviations. If the hypothesis was
wrong, what the cause was instead; if you could not find it, say so and what you ruled
out.
