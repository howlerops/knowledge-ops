# 0153 (spike): more than one worker lane per tenant

- **Wave:** 81
- **Crates:** none landed (a prototype on a scratch copy of the worker is allowed; see below)
- **Depends on:** 0151
- **Plan reference:** ADR 0016 (limit 3, "After batch reads ..."), `docs/spikes/0151-load-after-worker-reads.md`

## Files you own

`docs/spikes/0153-more-than-one-worker-lane.md`, `spikes/0153-worker-lanes/**`,
`scripts/load/**`.

## Question

The worker runs one job at a time per tenant (`crates/worker/src/worker.rs` `run_once`,
`lanes.is_free`; the drain loop in `crates/api/src/serve.rs`). At 10,000 records it
drains 12 jobs a second against a target of 50 saves a second, and SQL statements are
only half of its wall time. What has to be true for N jobs of one tenant to run at
once, and what rate does that give?

## What to do

1. Read why there is one lane: the code, its comments, `crates/worker/AGENTS.md`, the
   specs that introduced lanes (search `docs/specs` for "lane"), ADR 0016. List every
   reason found, each with its source.
2. List what two concurrent jobs of one tenant would contend on or break, each with
   file and line and a judgement (safe, needs a retry, needs a change): the branch
   head (commits with an expected head and `head moved` retries; group commit),
   conflict detection reading claims another job is writing (missed or duplicate
   conflicts), the same subject in two jobs, pack refresh, belief settling, the text
   index catch-up lock, the vault, the job queue's leases, erasure and purge running
   at the same time, ordering promises (does anything assume a source's jobs finish
   before the next source's?).
3. Prototype, without landing: copy what you need under `spikes/0153-worker-lanes/`
   or apply a local patch to the worker that you revert before reporting (keep the
   patch as a file under `spikes/0153-worker-lanes/`). Run a tenant at about 10,000
   records with the 0151 harness (stub model, Postgres store, ports 39900-39999,
   scratch `/var/tmp/ko-load153`, database `ko_w153`) with 1, 2, 4 and 8 lanes and
   report: jobs a second, time to empty the queue after a 20 s burst at 8 writers,
   head-moved retries and failed jobs, CPU of the server and of Postgres, whether
   every acknowledged save was read back, and whether the set of conflicts found
   equals the one-lane run on the same input (if you can make the input the same;
   say if not).
4. Say what the smallest safe change is, what it would give, and what must be
   decided by the lead (for example: lanes keyed by subject, a per-tenant cap, a
   merge step for conflict detection).

## Limits

No product code is left changed: `git status` shows only your owned paths at the end.
No git state changes. `CARGO_INCREMENTAL=0`; no `cargo clean`; nothing deleted under
`target/`. About two hours of machine time. Stub model only. Never write a database
URL, the master key or a token into a kept file. Clean up the database, scratch
directory and processes and verify.
