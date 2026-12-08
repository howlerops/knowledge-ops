# 0169 (spike): live writers and the pack bound after 0167 and 0168

- **Wave:** 93
- **Crates:** none
- **Depends on:** 0167, 0168
- **Plan reference:** ADR 0016, ADR 0018; `docs/spikes/0166-load-after-delayed-packs.md`

## Files you own

`docs/spikes/0169-live-writers-and-pack-bound.md`, `spikes/0169-load/**`, `scripts/load/**`.

## Question

Spike 0166 found two things under live writers: the text index was rebuilt whole again
and again (28 rebuilds of 55.6k nodes in 63 s) so the worker fell behind even at 7.5
saves a second, and a pack refresh waited its turn behind the whole queue so ADR 0018's
60 second bound was not kept. 0167 (index catch-up reads outside the job's read scope)
and 0168 (a due refresh is the tenant's next job) are meant to fix them. Did they?

## What to do

Reuse 0166's harness (`spikes/0166-load/`, `scripts/load/*166*`); copy what you adapt
into `spikes/0169-load/`; port only the accounting you need and restore before reporting.
The server default delay (30 s) throughout unless a row says otherwise.

1. Live keep-up rows at about 10,000 records already stored, 8 save-only writers,
   120 s each, throttled to about 7.5, 15 and 25 saves a second (one run each, a second
   run of the highest rate the worker keeps up with). Per row: saves acknowledged a
   second; queue length every 5 s and at the end; time for the queue to empty after the
   writers stop; whole text-index rebuilds and their reason (`RebuildReason`), and
   incremental catch-ups; head-moved reruns (count and the worst per job); for each
   save, (time its claims were stored) minus (time acknowledged): p50, p95, max, share
   over 60 s. Against 0166's live rows. Say plainly whether the worker keeps up at
   each rate and what the highest sustained rate is.
2. Pack freshness in the same rows: (time a pack became fresh) minus (time of the save
   that made it stale): p50, p95, max, share over 60 s. Say plainly whether ADR 0018's
   60 second bound held at each rate. Where it did not, say what the refresh waited on.
3. Held backlog (1,260 saves, 30 planted pairs), latency 0 and 0.2 s, two runs each:
   time until claims are stored, time until packs are fresh, the pack freshness
   distribution, the correctness columns. Against 0166 (27.9 / 31.1 s claims and
   37.1 / 38.3 s packs at 0; 222.1 / 222.1 s and 243.8 s at 0.2 s; refresh up to 256 s
   late at 0.2 s).
4. The share of lane time refresh jobs took in each row, and how many refreshes ran
   ahead of older jobs.
5. One mixed live row: 8 chat writers (save and Remember) with 8 ask clients, 60 s, at
   the highest keep-up rate from step 1: ask p50 and p95, queue at the end, rebuilds.
6. Anything left that stalls the worker under live writers: the time account of the
   slowest row, the top statements, and what you would do next with the time each
   would save.

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes other than `git checkout -- crates` to restore your own edits.
`CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under `target/`. About two
hours of machine time; if short, drop from the end (keep 1 to 3). Stub model only.
Ports 39900-39999, scratch `/var/tmp/ko-load169`, database names starting `ko_w169`.
Statement logging only for one short row; say how much the shared Postgres log grew.
Never write a database URL, the master key or a token into a kept file. Clean up and
verify (no processes of yours left, your databases dropped). Do not hand back while a
run of yours is still going. Say what was not measured and what went wrong.
