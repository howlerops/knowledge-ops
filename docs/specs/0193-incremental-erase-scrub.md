# 0193 (fix): the scrub after an erase works in bounded steps

- **Wave:** 108
- **Crates:** `ko-store-pg`, `ko-api`
- **Depends on:** 0190
- **Plan reference:** `docs/spikes/0190-purge-lane-time.md` ("Still unbounded")

## Files you own

`crates/store-pg/**`, `crates/api/src/main.rs` (the `ScrubbingStore` part only),
`crates/api/src/scrub*` (new files allowed), `crates/api/tests/scrub_steps.rs` (new),
`docs/spikes/0193-incremental-scrub.md` (new), `spikes/0193-load/**`. `crates/worker` is
owned by another worker this wave: if the purge job must change (for example to re-queue
a scrub step), give an exact patch file under `spikes/0193-load/` and a design that works
without it meanwhile.

## Problem

After an erase, the erased text is removed from Postgres data files by `VACUUM FULL` of
the tenant's text partition, called through the API's `ScrubbingStore`. It takes about
26 ms a MB of tenant text and locks that tenant's reads and commits while it runs: 0.9 s
at 3,000 records, minutes at 500,000.

## What to do

1. Find a way to make erased bytes unrecoverable from the data files whose blocking time
   does not grow with the tenant: for example rewrite only the pages or the
   sub-partition that held the erased rows (hash sub-partitions by id), or overwrite the
   row in place before deleting it and let ordinary vacuum reclaim space, or a stepwise
   scrub. Check what "gone from the data files" must mean here (read
   `crates/store-pg/tests/erasure_files.rs` and the ADRs on erasure) and keep that
   guarantee, including WAL and TOAST considerations already documented; state plainly
   anything the old approach guaranteed that the new one does not.
2. Any schema change needs a migration that works on an existing database (the deployed
   app has data) and is tested from the old schema.
3. Measure before and after in one session: blocking time of a scrub at two tenant
   sizes (for example 3,000 and 30,000 records), to show it no longer grows.
4. Tests: the existing erasure-file tests still pass unweakened; new tests for the steps
   and for a crash between steps.

Disk is limited: keep data modest, drop your databases, empty `/var/tmp/ko-pg/log`.

## Acceptance

`cargo fmt`, clippy `-D warnings`, `cargo test -p ko-store-pg -p ko-api` with
`KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres` and without.
