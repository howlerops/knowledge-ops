# 0174 (spike): live writers after the ingest re-pin, at model latency 0 and 0.2 s

- **Wave:** 97
- **Crates:** none
- **Depends on:** 0172
- **Plan reference:** ADR 0016, ADR 0018; `docs/spikes/0171-live-writers-after-refresh-fix.md`

## Files you own

`docs/spikes/0174-live-after-ingest-repin.md`, `spikes/0174-load/**`, `scripts/load/**`.

## Question

Spike 0171: the worker keeps up to 10 saves a second live with an instant stub; above
that ingest jobs lost the head to the API's save commits and redid their work (636
reruns at 15 a second). Spec 0172 writes a lost ingest, detection or belief commit
again at the new head without a model call when the commits in between only added new
sources, capture proposals, threads or turns. What does the worker keep up with now,
and, for the first time, what does it keep up with when the model takes 0.2 s?

## What to do

Reuse 0171's harness (`spikes/0171-load/`, `scripts/load/*171*`) and row definitions;
copy what you adapt into `spikes/0174-load/`. Server defaults, stub model.

1. Live rows at latency 0 (8 save-only writers, 120 s, fresh 10,000-record tenant):
   7.5, 10, 12.5, 15, 20 and 25 saves a second, and a second run of the highest rate
   that keeps up and of the first that does not. 0171's columns, plus per row: re-pins
   (extraction, detection, beliefs), worker reruns and their cause (which kind of
   commit in between was not harmless), jobs that gave up. Against 0171 row by row.
2. Live rows at latency 0.2 s: 1, 2, 3.75, 5 and 7.5 saves a second, and a second run
   of the highest that keeps up. Same columns. 0171 computed a ceiling near 5 a second
   from held rows: say what it is measured.
3. Plain answers at each latency: the highest rate the worker keeps up with; whether
   ADR 0018's 60 second bound holds and to what rate; lost-attempt time as a share of
   busy lane time (0171: at least 77 s of 140 s at 15 a second).
4. The mixed row (chat writers with 8 ask clients) at latency 0, at 7.5 and 10 saves a
   second: there the movers include chat turns, thread summaries and thread creation.
   Do re-pins cover them, and what still forces a rerun (Remember's memories, a claim
   from another job)?
5. Held backlog (1,260 saves, 30 pairs) at latency 0 and 0.2 s, one run each, with the
   correctness columns: nothing should change; say if it did.
6. The time account of one job at 0.2 s in a live row that keeps up and in one that
   does not: model time, statements, re-pin cost (reads repeated by writing the
   window again), waiting. Then rank what to do next at 0.2 s with the time each would
   save: running ingest and Remember groups at once, conflict-check calls issued
   together, fewer refreshes ahead of a backlog (0171: three to four refreshes of 13 s
   each), a re-pin that does not read again.
7. If time is left: why a due refresh was not promoted at 25 a second in 0171.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two and
a half hours of machine time; if short, drop from the end (keep 1 to 3). Ports
39900-39999, scratch `/var/tmp/ko-load174`, database names starting `ko_w174`. Kept
result files under 5 MB in total. Statement logging only for one short row; turn it
off, and when you have read what you need from it, say how much the shared Postgres
log grew. Never write a database URL, the master key or a token into a kept file.
Clean up and verify. Do not hand back while a run of yours is still going. Say what
was not measured and what went wrong.
