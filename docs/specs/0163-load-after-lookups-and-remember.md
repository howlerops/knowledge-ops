# 0163 (spike): the held backlog after 0160 to 0162, with and without model latency

- **Wave:** 88
- **Crates:** none
- **Depends on:** 0160, 0161, 0162
- **Plan reference:** ADR 0016 ("After the four job fixes"); `docs/spikes/0159-load-after-job-reads.md`

## Files you own

`docs/spikes/0163-load-after-lookups-and-remember.md`, `spikes/0163-load/**`,
`scripts/load/**`.

## Question

Since spike 0159: the by-property statement is back to its old cost per call (0160),
conflict detection no longer reads the claims of every linked node (0161), and
Remember jobs run their model calls together (0162). What does the held backlog take
now, at model latency 0 and 0.2 s, and what is the wait at each?

## What to do

Reuse 0159's harness (`spikes/0159-load/`, `scripts/load/*159*`); its accounting
patch needs porting to this code again (port only what you need, restore before
reporting).

1. Held backlog (1,260 saves, 30 planted pairs), latency 0, two runs: time to empty,
   saves a second, statements and commits a save, CPU of server and Postgres, the
   correctness columns. Against 0159 (100.0 and 99.9 s).
2. The same at 0.2 s a model call, two runs. Against 0159 (490.5 s). Report how many
   Remember jobs ran per group and how many model calls were in flight (the stub's
   samples), since the harness's writers decide how many distinct people a group has;
   say how many people the backlog has.
3. The time account at both latencies: ingest group and Remember group, by step; the
   top statements left; the model wall per group; anything waiting on the limiter.
4. Live rows at about 10,000 records, one run each: ask and search latency at 8 and 64
   clients (0159 found ask slower than 0151: is it back?), save-only writers at 8,
   chat writers at 8 with the time for the queue to empty after a 20 s burst.
5. The first group after a start pays conflict detection's cold cost (0161): measure
   the first group against a warm one.
6. Rank what to do next at each latency, with the time each would save by your
   account. Say plainly how far one lane is from 50 saves a second at each latency.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two
hours of machine time; if short, drop from the end (keep 1 to 3). Stub model only.
Ports 39900-39999, scratch `/var/tmp/ko-load163`, database names starting `ko_w163`.
Statement logging only for one short row; say how much the shared Postgres log grew.
Never write a database URL, the master key or a token into a kept file. Clean up and
verify. Say what was not measured and what went wrong.
