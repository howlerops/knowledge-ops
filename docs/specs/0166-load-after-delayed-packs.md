# 0166 (spike): the held backlog after delayed packs and lasting kept sets

- **Wave:** 91
- **Crates:** none
- **Depends on:** 0164, 0165
- **Plan reference:** ADR 0016, ADR 0018; `docs/spikes/0163-load-after-lookups-and-remember.md`

## Files you own

`docs/spikes/0166-load-after-delayed-packs.md`, `spikes/0166-load/**`, `scripts/load/**`.

## Question

Since spike 0163: the kept sets outlive a job (0165) and packs are refreshed by a
delayed job instead of inside the save's group (0164, ADR 0018; the server's default
delay is 30 s). What does the held backlog take now at model latency 0 and 0.2 s, is
the 60 second bound for packs kept, and what is the wait at each latency?

## What to do

Reuse 0163's harness (`spikes/0163-load/`, `scripts/load/*163*`); copy what you adapt
into `spikes/0166-load/`; the accounting patch needs porting again (port only what
you need, restore before reporting).

1. Held backlog (1,260 saves, 30 planted pairs) at the server default delay (30 s),
   latency 0 and 0.2 s, two runs each. Report two times per row: until every save's
   claims are stored (ingest and Remember jobs done), and until every pack is fresh
   (the last refresh done). Saves a second by the first; statements, commits and model
   calls a save; CPU; the correctness columns. Against 0163 (61.9 / 59.8 s and 322.5 /
   328.6 s).
2. The same with `KO_PACK_REFRESH_DELAY_SECS=0`, one run each latency: this must look
   like 0163 plus 0165's gain; it separates the two changes.
3. Pack freshness under load: for the delayed rows, the distribution of (time a pack
   became fresh) minus (time of the save that made it stale): p50, p95, max, and the
   share over 60 s. A held backlog is the worst case (the worker is behind by design);
   also take it from a live row at a rate the worker keeps up with (8 save-only
   writers throttled to about half the measured drain rate, 60 s), where ADR 0018's
   bound is supposed to hold. Say plainly whether it held.
4. Model calls: packs built per save before and after, and how many refresh jobs ran.
5. The kept sets: by-subject reads and conflict status reads per group, first group
   and later groups (0165's test numbers were from an in-memory store).
6. The time account at both latencies for the ingest group, the Remember group and
   the refresh job; the top statements left; anything waiting on the limiter.
7. Live rows at about 10,000 records, one run each: ask and search at 8 and 64
   clients; chat writers at 8 with the time for the queue to empty after a 20 s burst;
   check that an ask during the delay answers from the new claim (one scripted case:
   save a fact, ask for it at once, look at the answer's citations).
8. Rank what to do next at each latency with the time each would save, and say how
   far one lane is from 50 saves a second at each.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two
and a half hours of machine time; if short, drop from the end (keep 1 to 5). Stub
model only. Ports 39900-39999, scratch `/var/tmp/ko-load166`, database names starting
`ko_w166`. Statement logging only for one short row; say how much the shared Postgres
log grew. Never write a database URL, the master key or a token into a kept file.
Clean up and verify. Say what was not measured and what went wrong.
