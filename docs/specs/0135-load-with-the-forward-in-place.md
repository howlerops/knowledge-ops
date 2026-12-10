# 0135 (spike): the cost of a save at size with reads by property in effect

- **Wave:** 66
- **Crates:** none (no product code changes)
- **Depends on:** 0133, 0134, 0136
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("The fixes were not
  reaching the server"); `docs/spikes/0133-load-after-reads-by-property.md`

## Files you own

`scripts/load/**` (keep the earlier plans working),
`docs/spikes/0135-load-with-the-forward-in-place.md`.

## Question

0133 measured a server in which `nodes_by_prop` never reached Postgres. That is fixed
(0134), and a save no longer reads the whole job queue (0136). What does a save cost at
size now, how fast does the worker drain, and what is on top?

## What to run

The 0133 method and plans (`scripts/load/plans133.py`, `tables133.py`, the 0133 README
section), a `ko-server` release build of the current tree with `KO_STORE=postgres`, the
local Postgres 16 on port 55432, your own database `ko_w135`, the stub model. Budget:
two hours of machine time, and plan it so the sizes are reached:

1. **First, before any seeding at size (10 minutes):** seed 300 records, then read
   `pg_stat_user_indexes` for the property index (`node_text_props` and its partition
   index) and the type index. The property index must show scans from the server. If it
   shows none, stop and report: do not spend the budget. Also run the crate's own
   `PgStore::explain_nodes_by_prop` (or the statement as the crate binds it) once and
   say whether the plan hashes every Claim version row, as 0133's psql reproduction did
   (232 buffers at 1,000 records, 1,121 at 7,066): that would be the next thing that
   grows.
2. Seed by chat saves to 1,000, 2,500, 6,000 and 10,000, with the rate per 500 records
   and the drain time and drain rate (jobs per second) at each step. If the drain rate
   at a size says the next size cannot be reached inside the budget, stop seeding there,
   say so, and measure at the size you have with an empty queue. A row measured with a
   queue behind it must be marked.
3. At each size reached: one writer's time per save to `stored`; 8 and 64 writers for
   20 s with time to readable (p50, p95, share over 60 s); the worker's drain rate; SQL
   transactions per ask and per save (settled); search and open p95 at 8 and 64 clients;
   server memory, database size.
4. Stack samples at the largest size: worker draining, 8 writers, asks. Name what is on
   top with file and line. Say which of these show up: the Claim listing for Node packs,
   `best_pack`'s Pack listing, the Person/entity/Topic/Question listings in ingest, the
   lexical step of conflict detection, `View::node` one read at a time in asks.
5. Read back what was saved for leaks and losses, as 0133 did.

## Report

`docs/spikes/0135-load-with-the-forward-in-place.md`: the table next to 0133, 0124 and
0122 with the machine load on every row; the gap to the target (50 saves per second
stored within 60 s, search and open under 300 ms at p95, one tenant of 500,000 records);
the next three costs that grow with the tenant, with evidence; what was not measured.
Plain words; every number with its unit and what it was measured on.

## Rules

No product code changes: if you find a fault, report it with file and line. Never print
or keep a database URL, password or token. Ports 39900 to 39999 only; scratch directory
`/var/tmp/ko-load135`; drop your database and remove the scratch directory at the end and
verify. Do not restart Postgres. Stop if free disk falls under 8 GB.
