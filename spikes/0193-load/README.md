# Spike 0193 harness

The measurement is an ignored test of `ko-store-pg`, `crates/store-pg/tests/scrub_load.rs`:

    KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/postgres \
    KO_SCRUB_SIZES=3000,30000 KO_SCRUB_MODES=vacuum_full,steps \
      cargo test -p ko-store-pg --test scrub_load -- --ignored --nocapture

It seeds a tenant (a record is one commit of a claim of about 11 KB of text), erases one node with a
purge, then scrubs while one task commits every 10 ms and one reads every 2 ms, and prints one
`RESULT` line per size and mode: partition size, scrub wall time, the longest read and commit wait,
and `swap_ms` (the time the swap held its locks, from `ko_store_pg::last_swap_millis()`).
`vacuum_full` is `PgStore::scrub_blocking` (the scrub before spec 0193), `steps` is `PgStore::scrub`.
No change to `crates/worker` is needed: `patch` files are not part of this item.
