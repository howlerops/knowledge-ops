# 0175 (fix): `migrate` does not deadlock with a commit

- **Wave:** 98
- **Crates:** `ko-store-pg`
- **Depends on:** 0173
- **Plan reference:** `crates/store-pg/AGENTS.md` (migrations; spec 0160's index migration)

## Goal

Found by 0173: `crates/store-pg/tests/by_prop.rs`
`commits_are_not_blocked_while_migrate_builds_the_index` fails about 3 times in 40 with
Postgres `deadlock detected` (40P01): a commit holding RowExclusiveLock on a
`node_text` partition (or its index) against `migrate`'s index attach waiting for
AccessExclusiveLock. In production this is a server starting (or a second process
starting) on a live database: either the commit or the migration is the victim. Make
`migrate` and concurrent commits unable to deadlock, and make each side's failure mode
safe.

## Files you own

`crates/store-pg/src/**`, `crates/store-pg/tests/**`, `crates/store-pg/migrations/**`
if there is such a directory, `crates/store-pg/AGENTS.md`.

## Behaviour

1. Reproduce first (a loop of the test; say the rate) and name the two lock orders.
2. Fix the order, not the symptom: for example `migrate` takes its locks in the order a
   commit takes them, or takes the strongest lock it will need first with a short
   `lock_timeout` and retries, or does the attach in steps that never hold one lock
   while waiting for a stronger one on a relation a commit touches. Say which and why
   it cannot deadlock (not only "was not seen").
3. A commit is never the victim of a migration: if Postgres can still pick a commit
   as the deadlock victim in a case you cannot remove, the commit path retries that
   error (bounded) where it is safe to (nothing was committed), and you say where.
4. `migrate` stays safe to run from two processes at once (the advisory lock it has)
   and safe to interrupt and run again; the 0160 migration's operator notes in
   `AGENTS.md` stay true or are corrected.
5. Do not weaken the test that found it. Add a test that drives the two lock orders
   deterministically if it can be done (two sessions and a gate); otherwise the loop.

## Acceptance

- The `by_prop` binary 60 times in a row and the test alone 200 times, with
  `KO_TEST_DATABASE_URL` set: no deadlock, no failure.
- `cargo test -p ko-store-pg` 3 times: no failure (a failure of
  `by_prop_cost::the_narrow_statement_has_the_plan_of_the_statement_before_0157` on a
  buffer count off by a few under load is known; say if you see it, and if you can
  make that assertion robust without weakening what it shows, do).
- fmt, clippy `-D warnings`.

## Report

The two lock orders, the fix and why it holds, what a commit and a migration each see
when they meet, run counts, deviations.
