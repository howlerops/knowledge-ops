# 0151 (spike): load after batch reads, the by-property statement and pack updates

- **Wave:** 79
- **Crates:** none (no product code changes)
- **Depends on:** 0147, 0148, 0149, 0150
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` ("The fixes were not
  reaching the server"); `docs/spikes/0133-load-after-reads-by-property.md`

## Files you own

`scripts/load/**` (keep the earlier plans working),
`docs/spikes/0151-load-after-worker-reads.md`.

## Question

**Newest framing; it overrides everything below where they differ.** Spike 0147
(`docs/spikes/0147-load-after-the-index-catch-up-fix.md`) is the run to repeat and to
put beside every number (copy its plans to `*151*`). Since then: search and the index
read many nodes in one store call (0148), the by-property statement takes candidates
from the property index first (0149), and an existing Tenant or Type pack is updated
from what changed rather than by listing every claim (0150). Report in addition:

- the worker's drain rate at each size against 0147's 33 / 26 / 19 / 13 jobs a second,
  and the statement mix of the drain (by-property, whole-type listing and which type,
  node by id, many nodes at once);
- EXPLAIN (ANALYZE, BUFFERS) of the by-property statement as the server runs it now
  (`ko_store_pg::statement_text` gives the text; or copy it from `pg_stat_activity`),
  at each size, for the most-claimed subject;
- SQL transactions per search (0147: 114 at 10,000);
- where the save ceiling near 30 a second comes from: offer more than 30 a second
  (16 and 32 writers as well as 8 and 64), sample stacks of the busy threads during
  those rows, and report what the writers wait on (a lock, the commit, the pool, CPU).
  Check the Postgres pool size the server uses and whether connections wait.

Older framing follows.

**Read this first; it replaces the framing below where they differ.** Spike 0145
(`docs/spikes/0145-load-with-the-text-index.md`) found saves accepted at 2 to 5 a second
(31 in 0141) because the index caught up through `Store::diff` and was updated inside
each save. Spec 0146 changed both: catch-up reads the log and only changed nodes, and a
commit queues one background catch-up. Repeat 0145's rows with 0145's plans (copy them
to `*151*`), so every number has a 0145 and a 0141 number beside it. In addition report:

- the share of active statements that are whole-snapshot loads (`ALL_NODES`,
  `ALL_EDGES`): expected none; if any, name the caller from a stack sample;
- how many catch-ups were current, applied and rebuilt, and nodes read, from the
  server's debug log lines "text index catch-up" (run the server with the log level
  that shows them only if that does not flood the disk; otherwise sample);
- whether 10,000 records is reached, and the accepted saves per second at each size;
- the first search after a restart, with index file listings before and after at
  every restart.

The earlier framing follows.

0141 measured, at 9,999 records: 1.31 s to `stored`, the worker at 4.5 jobs per second,
readable p50 107 s with 8 writers, ask p50 0.47 s, 116 SQL transactions per search, and
the store's text search as 59 to 65% of the worker's active statements. Since then search
and conflict detection take candidates from a text index in the server process (0142,
0143; `KO_INDEX_DIR`), and conflict detection no longer lists every claim. What do a
save, an ask and a search cost at size now, and what is on top?

Run the server with `KO_INDEX_DIR` set to a directory in your scratch space (the on-disk
index, as a deployment would), and report the index's size on disk at each size, the
server's memory, and how long the first search after a server restart takes at the
largest size (the index is reopened, or rebuilt if it is behind: say which happened).
The store's `search_text` should now be rare in `pg_stat_activity`: report its share, and
if it is not near zero find which caller still uses it (file and line).

## What to run

The 0141 method and plans (`scripts/load/plans141.py`, `tables141.py`, `pgclassify141.py`, the 0141 README
section; read 0141's "what went wrong"), a `ko-server` release build of the current tree with `KO_STORE=postgres`, the
local Postgres 16 on port 55432, your own database `ko_w151`, the stub model. Budget:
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

`docs/spikes/0151-load-after-worker-reads.md`: the table next to 0141, 0135, 0133, 0124 and
0122 with the machine load on every row; the gap to the target (50 saves per second
stored within 60 s, search and open under 300 ms at p95, one tenant of 500,000 records);
the next three costs that grow with the tenant, with evidence; what was not measured.
Plain words; every number with its unit and what it was measured on.

## Rules

No product code changes: if you find a fault, report it with file and line. Never print
or keep a database URL, password or token. Ports 39800 to 39899 only; scratch directory
`/var/tmp/ko-load151`; drop your database and remove the scratch directory at the end and
verify. Do not restart Postgres. Stop if free disk falls under 8 GB.
