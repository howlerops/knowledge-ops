# 0181 (spike): what running the refresh beside the lane buys

- **Wave:** 103
- **Crates:** none
- **Depends on:** 0179, 0180
- **Plan reference:** ADR 0016, ADR 0018, ADR 0019; `docs/spikes/0177-mixed-load-and-model-concurrency.md`, `docs/spikes/0178-slowdown-control.md`

## Files you own

`docs/spikes/0181-refresh-beside-lane-measured.md`, `spikes/0181-load/**`, `scripts/load/**`.

## Question

Spec 0179 gave the request-time drains the pass clock; spec 0180 took the pack refresh out
of the tenant's lane. What do they buy in saves a second and in ADR 0018's 60 second
bound, what do they cost (the model limiter is now shared between a refresh and ingest),
and is anything wrong under load?

## Rule for every comparison (spike 0178)

This machine's speed changes between sessions by up to 2.2 times. Compare only inside this
session: build **old** from `528dbcc` (`git archive 528dbcc | tar -x -C /var/tmp/ko-load181/old`,
its own target directory there, 0177's accounting patch) and **new** from the working tree
(patch ported). Run old and new rows alternately, never while a build runs. Give earlier
spikes' numbers only as context.

## What to do

Reuse 0177's and 0178's harness; copy what you adapt into `spikes/0181-load/`. Stub model,
server defaults (limiter 8, refresh delay 30 s, one process), fresh 10,000-record tenant
restored from one snapshot before every row.

1. Save-only, 0.2 s, 120 s: 7.5, 10 and 15 saves a second, old and new (six rows; repeat
   the 10 row once more each). 0177's columns, plus per refresh: enqueued, due, leased,
   done, packs built, summary calls, re-plans and re-pins, and whether it ran while a lane
   job ran; lane ms a save by job kind; ingest job wall and limiter wait (does the refresh
   slow ingest through the limiter); ingest re-pins caused by pack commits and any rerun
   by cause; pack freshness p50, p95, max and share over 60 s.
2. Mixed (8 chat writers, 8 ask clients), 120 s: latency 0 at 7.5, and 0.2 s at target 3.75,
   old and new. Same columns, and ask latency p50/p95.
3. Held backlog (1,260 saves, 30 pairs), latency 0 and 0.2 s, old and new once each (twice
   at latency 0): time to claims stored, time to packs fresh, correctness (missing, leaks,
   pairs with one conflict), failed or dead jobs.
4. Correctness under the new concurrency, new binary only: after each new row, every
   acknowledged save is readable, no leak across the second tenant, no failed or dead job,
   no refresh that ended in back-off without a successor, and packs are fresh (built from
   the final head) within the bound after the writers stop. One row with an erasure in
   it: erase a person's source while saves and a refresh run (use the existing erase
   endpoint the harness or the API tests use), then check no pack cites the erased text
   and the purge finished.
5. With the new binary only, 0.2 s save-only at 10 a second: limiter 8, 16, 32. Does a
   higher limit now matter more, since two things share it?
6. Say where the lane's time goes now (ms a save by kind and by step: extraction call,
   detection, belief, commits, re-pin rewrites), how far one lane is from 50 saves a
   second at each latency, and rank the next steps with an estimate each: extraction's
   model call outside the lane, Remember beside the lane, re-pin without rewriting the
   window, a second ingest lane. Mark every estimate as an estimate.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end. No
git state changes other than `git checkout -- crates` to restore your own edits
(`git archive` is allowed). `CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under
the repository's `target/`. Delete `/var/tmp/ko-load181` at the end; stop and report if
free disk falls under 8 GB. About two and a half hours of machine time; if short, keep
steps 1, 3 and 4 and drop from the end. Ports 39900-39999, database names starting
`ko_w181`. Kept result files under 4 MB. No statement logging. Never write a database URL,
the master key or a token into a kept file. Kill only your own processes; leave none.
Rebuild nothing into `target/release` that you leave patched: after restoring `crates/`,
say that `target/release/ko-server` is a patched build. Do not hand back while a run of
yours is going. Say what was not measured and what went wrong.
