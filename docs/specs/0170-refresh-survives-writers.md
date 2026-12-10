# 0170: A pack refresh that finishes while saves keep arriving

- **Wave:** 94
- **Crates:** `ko-packs`, `ko-worker`, `ko-api`
- **Depends on:** 0168, 0169
- **Plan reference:** ADR 0018; `docs/spikes/0169-live-writers-and-pack-bound.md`

## Goal

Spike 0169: under live writers the `PackRefresh` job plans every stale pack at one head,
summarises them, and commits pinned to that head (`PackBuilder::refresh_keys`, spec
0158). Saves move the head meanwhile, the commit loses, and after
`MAX_COMMIT_ATTEMPTS` the job runs again from nothing (the summaries it kept are
dropped with the call). At 7.5 saves a second it lost 11 times, made 3,126 summary
calls before writing one pack, and held the tenant's lane 90 to 97 s; the worker keeps
up only to about 1.8 saves a second and the 60 second bound fails. Make the refresh
finish in about one planning and summarising pass however fast saves arrive.

Second, smaller: in a held backlog the refresh was leased only after every older ingest
job although due (59 s late at model latency 0.2 s). The spike's untested reading: the
drain pass takes one `now` (`crates/api/src/serve.rs` passes `Utc::now()` to
`Worker::run_until_idle`, which uses it for every lease), so a refresh that becomes due
during a long pass is not seen as due. Confirm or refute, and fix.

## Files you own

- `crates/packs/src/**`, `crates/packs/tests/**`, `crates/packs/AGENTS.md`
- `crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`
- `crates/api/src/serve.rs`, `crates/api/tests/**`

If the right fix needs a change in a store crate (`ko-store`, `ko-store-pg`,
`ko-graph`), stop and report what you need and why; do not make it.

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

1. **The refresh does not start over.** A refresh under a moving head ends after a
   bounded amount of work: each stale pack is summarised at most once per refresh job
   unless another writer changed that pack's own inputs (its cited claims, its listed
   conflicts, its target), and the number of commit attempts lost to writers that did
   not touch the pack's inputs does not grow with the save rate. Choose the mechanism
   and say why; candidates:
   - after `HeadMoved`, read the commits between the planned head and the new head and
     plan again only the keys those commits make stale (`stale_keys`), keeping every
     other built pack as it is, and commit;
   - write in smaller groups so one lost race costs little;
   - keep the built summaries across the job's reruns (in the job's own state, not a
     process-wide cache that outlives an erasure).
   What must stay true: a pack is never written citing a claim that the head it is
   committed on no longer has (erasure and retraction; 0158's reason for the pin), a
   reader sees a whole pack or the old one, and a pack records honestly what it was
   built from so the "behind" marking of spec 0164 (`crates/answer/src/behind.rs`)
   stays right. Packs made stale by the saves that arrived during the refresh are the
   next refresh's work (their ingest schedules it); the refresh need not chase them.
2. **Bounded lane time.** Say how long the tenant's lane is held by one refresh in
   your tests as a function of stale packs, and that it no longer depends on the save
   rate.
3. **Give up cleanly.** If the refresh still cannot commit (a real conflict on the
   pack's own inputs again and again), it stops after a bounded number of attempts,
   leaves the packs as they were and is retried by the existing back-off chain (spec
   0164, `MAX_REFRESH_GENERATION`); it never loops inside one lease.
4. **The clock per lease.** A refresh that becomes due while the worker is draining a
   backlog is leased next for its tenant (spec 0168) without waiting for the pass to
   end. Tests stay deterministic: no wall-clock sleeps; if the worker needs the time to
   advance within a pass, derive it from the `now` it was given plus a monotonic or
   injected clock, and keep `run_until_idle(now)` working for existing callers.
5. The erasure order of spec 0168 and the purge paths of 0165 are unchanged; run their
   tests.

## Acceptance tests

- Packs: a writer commits unrelated claims between plan and commit, N times in a row
  (a hook or a store wrapper in the test, no sleeps): the refresh completes, each pack
  summarised once (count the model calls), and the result equals a refresh with no
  writer.
- Packs: a writer changes one pack's inputs between plan and commit: only that pack is
  summarised again; the others are not.
- Packs: a writer retracts or erases a cited claim between plan and commit: the pack
  written does not cite it.
- Packs: a writer that changes the same pack's inputs every attempt: the refresh gives
  up after the bound, packs are as before, the error is the one the worker retries on.
- Worker: saves keep arriving while a refresh runs (the test interleaves ingest
  commits with the refresh through a gate): the refresh job finishes in one run, model
  calls for packs equal the stale packs, and ingest jobs queued behind it then run.
- Worker: a held backlog longer than the delay with a clock that advances per job: the
  refresh is leased within one job of becoming due, not after the backlog.
- All existing tests of `ko-packs`, `ko-worker`, `ko-api` pass with
  `KO_TEST_DATABASE_URL` set; `ko-answer`'s `behind` tests pass.

## Report

The mechanism and why; what stays pinned and what does not; the bound on attempts and
on lane time; whether the one-`now` reading was right; additions to the API;
deviations; anything you found and did not fix.
