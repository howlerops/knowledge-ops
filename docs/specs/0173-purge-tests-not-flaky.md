# 0173 (fix): the store's purge tests do not fail on another test's open snapshot

- **Wave:** 96
- **Crates:** `ko-store-pg`
- **Depends on:** none
- **Plan reference:** `crates/store-pg/AGENTS.md` (purge and the snapshot check)

## Goal

`purge_history` on Postgres reports "purged, but erased text may remain in the data
files: 1 sessions ... hold a snapshot older than the purge" when any session in the
cluster holds an older snapshot. That check is right for production and stays. In the
test suite it makes purge tests fail now and then when another test (in the same
binary, running in parallel, or anything else connected to the test cluster) has a
transaction open: seen in `--test by_prop` (one full run) and in `--test conformance`
(`purge_history_rewrites_old_versions`, `purge_history_remove_leaves_tombstones`, both
variants, one full run on 2026-12-08); each passed alone 3 of 3. Make these tests
reliable without weakening what they assert and without changing the product's check.

## Files you own

`crates/store-pg/tests/**`. If you conclude the product code must change (for example
the check counts sessions it should not, such as sessions of other databases that
cannot see the purged rows), stop and report what and why; do not make it.

## Behaviour

1. Find which sessions trip the check in the test suite (reproduce it: run the purge
   tests while another test holds a transaction; a loop of the affected binaries) and
   say what they are.
2. Fix it in the tests: for example the purge cases wait for older snapshots to go and
   run the purge again as the message says (bounded attempts, no wall-clock sleeps
   beyond a short bounded poll of the database, and the final assertion unchanged: the
   purge must end complete), or the tests that purge are serialised against the tests
   that hold snapshots. A test that asserts the check itself (a held snapshot is
   reported) must keep asserting it.
3. Show it: the affected binaries 20 times in a row with `KO_TEST_DATABASE_URL` set,
   and the whole `cargo test -p ko-store-pg` 5 times, no failure. Report the counts
   and, if it still fails once, say so.

## Report

What tripped the check, what you changed, the run counts, whether you think the
product's check counts too much.
