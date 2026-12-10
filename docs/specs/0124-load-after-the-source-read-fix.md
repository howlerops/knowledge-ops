# 0124 (spike): the cost of a save at size after 0123

- **Wave:** 60
- **Crates:** none (no product code changes)
- **Depends on:** 0122, 0123
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (section "The whole server on Postgres, measured")

## Files you own

`scripts/load/**` (keep the 0095, 0112 and 0122 plans working),
`docs/spikes/0124-load-after-the-source-read-fix.md`.

## Question

Spike 0122 found that one save cost 0.2 to 0.3 s on an empty graph and about 9 s at
8,617 records, because every write transaction listed every Source. Spec 0123 removed
that listing. What does a save cost at size now, and what is the next thing whose cost
grows with the tenant?

## What to run

`ko-server` release build of the current tree with `KO_STORE=postgres`, local Postgres 16
on port 55432 (your own database `ko_w124`, dropped at the end), the stub model, the 0122
plans and row format so the tables line up. Budget: two hours of machine time.

1. Seed by chat saves, as 0122 did up to 6,009 records, recording the rate per 500
   records and the drain time, next to 0122's figures (13, 5.4, 2.2, 1.7 records per
   second). Go as far as the budget allows; 10,000 is the aim, more if the rate holds.
2. At 1,000, 6,000 and the largest size: one writer's time per save to `stored`; 8 and
   64 writers for 20 s; SQL transactions per ask and per save; search and open p95 at 8
   and 64 clients; server memory and database size.
3. Stack samples at the largest size under 8 writers, and the same for the worker
   draining the queue: name what is on top now, with file and line (the report of 0122
   expects `View::nodes_of_type` in the ask and pack paths; check, do not assume).
4. A table: 0122 against this run, row for row, and which differences are within the
   run-to-run spread that 0122 saw (machine load changed its figures; record the load).

## Report

`docs/spikes/0124-load-after-the-source-read-fix.md`: the answer in plain words first,
then the tables, the next three costs that grow with the tenant in order with evidence
and code, what was not measured, what went wrong, and the cleanup. Mark every
extrapolation as one. Privacy read-backs as in 0122 (leaks and missing must be stated).

## Out of scope

Fixing anything. Restart, two processes, interviews and uploads (0122 covered them).
