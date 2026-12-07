# 0122 (spike): load on the server with the Postgres store

- **Wave:** 58
- **Crates:** none (no product code changes)
- **Depends on:** 0112, 0121
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision changed: step 3 of the list before Postgres becomes the default)

## Files you own

`scripts/load/**` (extend the harness; keep the 0095 and 0112 plans working),
`docs/spikes/0122-load-on-the-postgres-store.md`.

## Question

Spike 0112 measured the persistent server on a bucket at about one save per second
against the target (one tenant: 5,000 people, 500,000 records, a peak of 50 saves per
second each stored within 60 s of its acknowledgement, search and open under 300 ms at
p95). Spike 0116 measured the Postgres store alone. What does the whole server do on it?

## What to run

`ko-server` release build with `KO_STORE=postgres` (spec 0121; read `docs/DEPLOY.md`),
local Postgres 16 on port 55432 (your own database `ko_w122`, dropped at the end), the
stub model of the harness, the same plans and row format as 0112 so the tables line up.

1. Writes and backlog: 1, 8, 64, 256 writers for 20 s (and 120 s at 64 and 256):
   acknowledged per second, `work` stored or accepted, time from acknowledgement to
   readable (p50, p95, max), queue drain time, lost, dead-lettered, 409/503/5xx counts.
2. Concurrent interviews (4, 8, 16 interviewers) and uploads (8 uploaders).
3. Size: seed toward 1,000, 10,000 and 100,000 records within a three-hour budget (use
   the fastest honest seed path: real saves through the API so that claims, beliefs and
   packs exist; say what rate you got and what size you reached). At each size reached:
   search, open, list, ask (p50, p95, p99 at 8, 64, 256 clients); mixed 90/10 at 256
   clients for 60 s; memory of the server and size of the database.
4. Restart at the largest size: time to healthy, first search, first ask; restart under
   load.
5. Two server processes on the one database at 64 writers: the same write rows.
6. The first three limits now, each with evidence and the code involved (the store, the
   engines above it, the queue, the model limiter), including what `search_text`,
   whole-type listing, diff and merge cost at the sizes reached.
7. One table: 0095 (in memory), 0112 (bucket), this run, against the target.

## Rules

Privacy read-back in every row as 0112 did (leaks must be 0; a leak stops the run and is
the first line of the report). Record load average with each row; other agents share the
machine. Numbers only from your runs; label extrapolations; list what was not measured.
Keep raw results under `scripts/load/results/0122-*` (small files; gzip logs).
