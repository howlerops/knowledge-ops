# 0171 (spike): live writers after the refresh fix

- **Wave:** 95
- **Crates:** none
- **Depends on:** 0170
- **Plan reference:** ADR 0016, ADR 0018; `docs/spikes/0169-live-writers-and-pack-bound.md`

## Files you own

`docs/spikes/0171-live-writers-after-refresh-fix.md`, `spikes/0171-load/**`, `scripts/load/**`.

## Question

Spike 0169: the pack refresh lost the head race to live saves, started over each time and
held the tenant's lane 90 to 97 s; the worker kept up only to about 1.8 saves a second
and ADR 0018's 60 second bound failed. Spec 0170 changed the refresh (a lost commit
re-plans only packs whose cited claims changed; the server's drains read the clock per
lease). Does the worker keep up now, to what rate, and does the bound hold?

## What to do

Reuse 0169's harness (`spikes/0169-load/`, `scripts/load/*169*`) and its row
definitions so the rows compare one to one; copy what you adapt into
`spikes/0171-load/`. Server defaults (delay 30 s), stub model.

1. The 0169 live rows again (8 save-only writers, 120 s, fresh 10,000-record tenant):
   1.9, 2.6, 3.75, 7.5, 15 and 25 saves a second, one run each, and a second run of
   7.5 and of the highest rate that keeps up. Same columns as 0169's table, plus per
   refresh job: lane time, lost commits (re-pins), re-planned packs, model calls.
   Against 0169 row by row.
2. Plain answers: does the worker keep up and to what rate; does the 60 second bound
   hold and to what rate; how long does one refresh hold the lane.
3. Held backlog (1,260 saves, 30 pairs) at latency 0 and 0.2 s, two runs each, with the
   pack freshness distribution: is the refresh now leased when due at 0.2 s (0169: up
   to 257 s late)? Correctness columns.
4. The mixed row (chat writers with 8 ask clients) at the highest keep-up rate.
5. The next limit: 0169 saw ingest jobs lose the head race from about 13 saves a
   second (490 reruns, jobs giving up after 100). With the refresh out of the way,
   account for it: who moves the head under an ingest job (the other job kind, the
   refresh, the API's own save commit), how much work a rerun repeats, and what would
   remove it, with the time each would save. One short statement-logged row at most.
6. Packs behind: in the live rows, how far behind are packs when written (commits
   between `built_from` and the head they were committed on), and does the next
   refresh always catch them up (count packs still behind 90 s after the writers stop).

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two
hours of machine time; if short, drop from the end (keep 1 to 3). Ports 39900-39999,
scratch `/var/tmp/ko-load171`, database names starting `ko_w171`. Keep kept result
files under 5 MB in total (summaries, not raw logs). Statement logging only for one
short row; turn it off and say how much the shared Postgres log grew. Never write a
database URL, the master key or a token into a kept file. Clean up and verify. Do not
hand back while a run of yours is still going. Say what was not measured and what went
wrong.
