# 0133 (spike): the cost of a save at size after 0125 to 0132

- **Wave:** 64
- **Crates:** none (no product code changes)
- **Depends on:** 0124, 0125, 0126, 0127, 0128, 0129, 0130, 0131, 0132
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("After the first fix")

## Files you own

`scripts/load/**` (keep the earlier plans working),
`docs/spikes/0133-load-after-reads-by-property.md`.

## Question

Spike 0124 found, at 7,999 records: a save acknowledged in 0.04 to 0.10 s, but 9.4 s to
`stored`, about 2 ingest jobs per second, and a median of 132 s to readable at 8
writers. Since then the pack staleness check, the scope table, ingest, conflict
detection and belief stopped reading the whole tenant where the store allows it (0125 to
0132, each checked only by counting store calls on the in-memory store). What does a
save cost at size now on Postgres, which of the listings that were left matter, and what
is on top?

## What to run

Exactly the 0124 method (its plans, row format, `ko-server` release build of the current
tree with `KO_STORE=postgres`, local Postgres 16 on port 55432, your own database
`ko_w133`, the stub model), so the tables line up row for row. Budget: two hours of
machine time.

1. Seed by chat saves with the rate per 500 records and the drain time, next to 0124's.
   Aim for 10,000 records; go further if the rate holds.
2. At 1,000, 6,000 and the largest size: one writer's time per save to `stored`; 8 and
   64 writers for 20 s with time to readable (p50, p95, share over 60 s); the worker's
   drain rate in jobs per second; SQL transactions per ask and per save (settled, as
   0124 learned); search and open p95 at 8 and 64 clients; server memory, database size.
3. Stack samples at the largest size: of the worker draining, of 8 writers, and of asks
   (0124 did not sample asks). Name what is on top, with file and line. The listings the
   workers left are named in `work/done/0129.toml` to `0131.toml` and the crates'
   `AGENTS.md`; say which of them show up and which do not.
4. Confirm on the live database that `nodes_by_prop` is answered from its index (the
   statement appears in `pg_stat_statements` if available, or `EXPLAIN` of the store's
   statement through the diagnostic the crate has; do not write new product code).
5. A table: 0122, 0124 and this run, row for row, with machine load per row and which
   differences are inside the run-to-run spread.

## Report

`docs/spikes/0133-load-after-reads-by-property.md`: the answer in plain words first, the
gap to the target (50 saves per second, each stored within 60 s, search and open under
300 ms at p95, 500,000 records), the tables, the next three costs in order with evidence
and code, what was not measured, what went wrong, the cleanup. Mark every extrapolation.
Privacy read-backs as before (leaks and missing must be stated).

## Out of scope

Fixing anything. Restart, two processes, interviews and uploads.
