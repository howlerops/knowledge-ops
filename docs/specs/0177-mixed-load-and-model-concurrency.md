# 0177 (spike): mixed chat load and model concurrency after 0176

- **Wave:** 99
- **Crates:** none
- **Depends on:** 0175, 0176
- **Plan reference:** ADR 0016, ADR 0018; `docs/spikes/0174-live-after-ingest-repin.md`

## Files you own

`docs/spikes/0177-mixed-load-and-model-concurrency.md`, `spikes/0177-load/**`, `scripts/load/**`.

## Question

Spec 0176 let thread summaries, topic stats and new chat-thread scopes through the
re-pin rule and raised detection's fan-out cap from 8 to 32 (still bounded by the model
limiter, `KO_MODEL_MAX_CONCURRENCY`, default 8). Spike 0174 left open: why the pack
bound failed at 5 and 7.5 saves a second at 0.2 s, and mixed rows at 0.2 s. Answer
those, and say what the limiter setting buys.

## What to do

Reuse 0174's harness (`spikes/0174-load/`, `scripts/load/*174*`); copy what you adapt
into `spikes/0177-load/`. Stub model, server defaults unless a row says otherwise.

1. Mixed rows (8 chat writers and 8 ask clients, 120 s, fresh 10,000-record tenant) at
   latency 0: 7.5, 10, 15 saves a second; at 0.2 s: 2, 3.75, 5, 7.5. 0174's columns,
   plus reruns by cause (the commit message and node type that was not harmless).
   Against 0174's mixed rows. What still forces reruns (unanswered questions, a
   person's first private scope, others) and what share of lane time they cost.
2. Save-only rows at 0.2 s with `KO_MODEL_MAX_CONCURRENCY` 8, 16 and 32: 7.5, 10 and
   15 saves a second each (nine rows), with detection's rounds per job, job wall time,
   the limiter's queue wait, and ask latency from a light ask client (2 clients) to
   show what background fan-out does to foreground asks. Say what the setting buys
   and what it costs. Note in the report that a real provider's rate limit decides
   how high it can go; do not recommend a default.
3. The pack bound at 0.2 s, 5 and 7.5 saves a second (two runs each, limiter 8): the
   time line of each refresh (enqueued, due, leased, done; what the lane was doing
   between due and leased; how many jobs it passed). Find why it was leased 45 to 62 s
   after enqueue in 0174 and say what would fix it.
4. Held backlog (1,260 saves, 30 pairs) at latency 0, three runs: 0174 had 32.0 s
   against 0171's 25.7 and 26.8. Is it slower, and if so where.
5. Start-up on the migrated database: time `migrate` on a current schema with 8
   writers committing (spec 0175 says no table lock is taken); any error on either
   side.
6. Rank what to do next for one lane at 0.2 s and for mixed load, with the time each
   would save, and say how far one lane is from 50 saves a second at each latency.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two and
a half hours of machine time; if short, drop from the end (keep 1 to 3). Ports
39900-39999, scratch `/var/tmp/ko-load177`, database names starting `ko_w177`. Kept
result files under 5 MB in total. Statement logging only for one short row; turn it
off and say how much the shared Postgres log grew. Never write a database URL, the
master key or a token into a kept file. Clean up and verify. Do not hand back while a
run of yours is still going. Say what was not measured and what went wrong.
