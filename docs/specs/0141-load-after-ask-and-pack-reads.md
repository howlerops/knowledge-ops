# 0141 (spike): the cost of a save and an ask at size after 0137, 0139 and 0140

- **Wave:** 70
- **Crates:** none (no product code changes)
- **Depends on:** 0135, 0137, 0139, 0140
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("The fixes were not
  reaching the server"); `docs/spikes/0133-load-after-reads-by-property.md`

## Files you own

`scripts/load/**` (keep the earlier plans working),
`docs/spikes/0141-load-after-ask-and-pack-reads.md`.

## Question

0135 measured, at 9,998 records: 1.67 s to `stored`, the worker at 3.0 jobs per second,
readable p50 105 s with 8 writers, about 1,300 SQL transactions per ask and ask p50
1.68 s with 8 clients. Since then: a pack for a node no longer lists every claim (0137),
an ask no longer lists conflicts, memories or questions and reads each node once (0139),
and finding a pack reads by target (0140). The text search inside conflict detection is
unchanged (spike 0138; a decision is open), so it is expected to be on top. What do a
save and an ask cost at size now, and what is on top?

## What to run

The 0135 method and plans (`scripts/load/plans135.py`, `tables135.py`, the 0135 README
section; read 0135's "what went wrong", in particular the `ALREADY` argument), a `ko-server` release build of the current tree with `KO_STORE=postgres`, the
local Postgres 16 on port 55432, your own database `ko_w141`, the stub model. Budget:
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

`docs/spikes/0141-load-after-ask-and-pack-reads.md`: the table next to 0135, 0133, 0124 and
0122 with the machine load on every row; the gap to the target (50 saves per second
stored within 60 s, search and open under 300 ms at p95, one tenant of 500,000 records);
the next three costs that grow with the tenant, with evidence; what was not measured.
Plain words; every number with its unit and what it was measured on.

## Rules

No product code changes: if you find a fault, report it with file and line. Never print
or keep a database URL, password or token. Ports 39700 to 39799 only; scratch directory
`/var/tmp/ko-load141`; drop your database and remove the scratch directory at the end and
verify. Do not restart Postgres. Stop if free disk falls under 8 GB.
