# 0176: Chat load does not rerun ingest, and a group's conflict checks go out together

- **Wave:** 98
- **Crates:** `ko-conflict`, `ko-interview`, `ko-worker`
- **Depends on:** 0172, 0174
- **Plan reference:** ADR 0016; `docs/spikes/0174-live-after-ingest-repin.md`

## Goal

Two findings of spike 0174.

**A. Mixed chat load still reruns ingest.** With chat writers, every worker rerun was a
commit the re-pin rule (`ko_conflict::repin::only_adds_unread`, spec 0172) does not let
through: `summarise chat thread` (adds or changes a `ThreadSummary` node; 20 of 21 and
33 of 41 reruns) and `create chat thread` (adds a `Scope` node; 1 and 8). The worker
keeps up at 6.7 saves a second and not at 8.8. Decide for each whether it is harmless
to an ingest, detection or belief result, and let it through if and only if it is.

**B. Detection takes about three rounds of model calls for a group.** At 0.2 s model
latency and 13 sources a job, detection is 638 ms of a 981 ms job. Issue the
conflict-check calls of a group together (under the model limiter), so a group costs
about one round.

## Files you own

- `crates/conflict/src/**`, `crates/conflict/tests/**`, `crates/conflict/AGENTS.md`
- `crates/interview/src/**`, `crates/interview/tests/**`, `crates/interview/AGENTS.md`
- `crates/worker/src/**`, `crates/worker/tests/**`, `crates/worker/AGENTS.md`

`ko-chat` is read only (to see exactly what its commits write). If a change is needed
there or in a store crate, stop and report it.

## Public API (contract)

No removals or signature changes. Additions allowed; list them.

## Behaviour

### A. The re-pin rule

1. Read what `ko-chat` writes in `summarise chat thread`, `create chat thread` and its
   other commits (thread rename, memory writes by `Remember`, anything else), node
   types and edges, and list them in `crates/conflict/AGENTS.md` with a verdict each.
2. `ThreadSummary`: harmless only if nothing on the ingest, detection or belief path
   reads it (check: text search candidates in detection, "statements naming the
   subject", nearest by meaning; if the text or embedding index can return a
   `ThreadSummary` to detection, it is not unread; say what you found).
3. A new `Scope`: 0172 treats any Scope change as not harmless because ingest reads
   scopes. A scope node that did not exist at the commit's parent, that no source of
   the job's group is in, and that no node the job wrote or read refers to cannot
   change the result. Let that through, and only that: a changed existing scope, or a
   new scope one of the job's sources or written nodes is in, is not harmless. If
   ingest lists scopes as a whole type anywhere (a listing whose result would differ
   with the new scope present), say where and whether the result can differ; if it
   can, do not let it through, and report.
4. The rule stays an allowlist; the "domain type of the same name" guard of 0172
   applies to every name on it.
5. `MAX_REPINS` (32) was reached at 35 saves a second. Say whether a higher bound or
   checking several moved heads in one log read would help and what it costs; change
   it only with a test.

### B. Detection rounds

6. Find why a group's detection is several rounds (per new claim in turn? per
   candidate batch? a second pass after the first verdicts?) and say which rounds
   depend on the results of earlier ones.
7. Issue every call that does not depend on another call's result at once, bounded by
   the model limiter and a stated cap; keep results, their order, the logging, the
   unusable-reply counters and the one commit exactly as now (compare with the
   sequential path in a test: same conflicts, same questions, same verdicts, same
   number of calls).
8. A failed or unusable call among them behaves as it did in sequence (the others are
   not lost; the error surfaced is the one the sequential path would surface).

## Acceptance tests

- A: racers that are real `ko-chat` commits where your crate layering lets a test make
  them (ko-worker tests can use ko-chat), otherwise hand-built with the same shape:
  thread summary written and rewritten, thread created, 1, 6 and 25 times before an
  ingest commit: one run, same model calls and same whole result as a quiet run.
- A: a new scope that one of the group's sources is in, a changed existing scope, and
  (if you found a reader) a ThreadSummary the reader would see: planned again.
- A: worker level: a chat exchange (turns, thread creation, a thread summary) landing
  while an ingest job runs: leased once, handled once.
- B: K conflict checks of one group are in flight together (a gate the test opens),
  up to the cap; results equal the sequential path's; one failing call.
- All existing tests of the three crates and `ko-api` pass with
  `KO_TEST_DATABASE_URL` set.

## Report

The table of chat commits and verdicts; what reads ThreadSummary and Scope; the rounds
you found and what is now concurrent; bounds; API additions; deviations; found and not
fixed.
