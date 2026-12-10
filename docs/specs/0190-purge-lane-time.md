# 0190 (fix): the purge after an erase does not hold the lane for a minute

- **Wave:** 107
- **Crates:** `ko-worker`, and `ko-store`, `ko-store-pg`, `ko-index` as the evidence requires
- **Depends on:** 0187
- **Plan reference:** `docs/spikes/0181-refresh-beside-lane-measured.md` (`PurgeErased`
  holds the lane 80 to 93 s), ADR 0016, ADR 0019

## Files you own

`crates/worker/**`, `crates/store/**`, `crates/store-pg/**`, `crates/index/**`,
`crates/control-pg/src/queue*`, `docs/spikes/0190-purge-lane-time.md` (new),
`scripts/load/**` (additive), `spikes/0190-load/**` (new). `crates/graph` and `crates/api`
are owned by another worker in this wave: describe any change needed there in your
report (additive graph functions can be requested).

## Problem

Spike 0181 measured the `PurgeErased` job holding the tenant's lane for 80 to 93 s on
Postgres with about 6,000 records. While it holds the lane no save in that tenant is
ingested, so every save made in that time misses ADR 0016's 60 s target. It will grow
with the tenant (target: 500,000 records).

## What to do

1. **Measure where the time goes** (reads, deletes, index rewrites, commits, object
   store calls) on Postgres with a tenant of a few thousand records, in one session,
   with the numbers in the spike note. The machine's speed varies between sessions by up
   to 2.2 times: compare only within your session.
2. **Fix it.** The target: the lane is never held longer than about 2 s at a time by a
   purge, and the purge's total work is proportional to what the erased source touched,
   not to the size of the tenant. Likely shapes: purge only the ids the erase recorded
   instead of scanning; do the work in bounded steps that release the lane between them
   (the job re-queues itself, erasure-kind exclusion rules from ADR 0019 kept); move work
   that does not need the lane beside it. The erased text must still be gone from every
   place it is gone from today (list them and show each with a test), and a crash between
   steps must leave a state the next run completes.
3. **Measure again**, same session, same data, and report lane hold times (longest
   single hold, total) before and after, and the delay seen by saves made during a
   purge.
4. Tests offline and deterministic for correctness (memory and Postgres backends).
   Remove any temporary timing patch before you report; the measurement tooling you keep
   goes under `scripts/load` or `spikes/0190-load`. Empty the Postgres log when done
   (`: > /var/tmp/ko-pg/log`) and drop databases you created.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test` for each crate changed, also with
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres`.
