# 0112: Load on the persistent server after the single-process fixes (measurement)

- **Wave:** 53
- **Crates:** none (measurement; harness and a report)
- **Depends on:** 0095, 0105, 0106, 0107, 0108, 0110, 0111
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (the rerun that decides 2 and 3)

## Files you own

`scripts/load/**`, `docs/spikes/0112-load-on-the-persistent-server.md`. No product code.

## Goal

Spikes 0091 and 0095 loaded the in-memory server. The production path is
`ko-server-omnigraph` on a bucket, with Postgres. It has never been under HTTP load. The
owner's target (ADR 0016): 5,000 people, 500,000 records, a peak of 50 saves per second,
each stored within 60 s of its acknowledgement, search and open under 300 ms at the 95th
percentile. Say how far from that one process on this machine is, and what the first
three limits are now.

## Method

- Server: release build of `ko-server-omnigraph` from the current tree (HEAD at start;
  record the commit), run from a private copy, on a local Garage bucket
  (`scripts/real/s3.sh` shows how; Garage ignores conditional writes, one server process,
  so `KO_S3_ALLOW_UNCONDITIONAL_POINTER=1` is acceptable and must be stated), Postgres on
  port 55432 with your own database, the stub model of `scripts/load/`.
- Same harness, read-back and privacy checks as 0095. Before column: 0095.
- Also run the in-memory server for the write and backlog rows only, so the effect of
  0105 to 0111 is separable from the effect of the store.

## What to measure

1. **Writes and backlog**: 1, 8, 64, 256 writers, 20 s: acknowledged, lost, errors by
   kind (`head_moved`, 404, 500), dead letters, jobs waiting when the load stops, time until
   everything acknowledged is readable, the `work` field's values, model calls by purpose.
   Coalescing on (default) and off (`KO_INGEST_COALESCE=1`).
2. **Concurrent interviews** (4 and 8 interviewers) and **uploads** (8 writers): lost and
   500s. These were the faults of 0095.
3. **Seed rate, memory and bucket size by records**: 1,000, 10,000, and as far toward
   100,000 as a budget of three hours of seeding allows. State the size reached. Server
   memory, bucket objects and bytes, commit count.
4. **Reads and ask by size**: as 0095's table, with p50, p95, p99.
5. **Mixed 90/10** at the largest size, 256 clients, 60 s.
6. **Restart at the largest size**: time to first answer, first search.
7. The first three limits now, each with evidence and the code location, and for each
   whether it is the store, the engines, the queue or the model limiter.

## Rules

Ports 39500 to 39599. Scratch `/var/tmp/ko-load112`, removed at the end; your own
database, dropped at the end. Stop the server if it passes 8 GB resident or free disk
falls under 8 GB for three samples. Kill by pid only. Throughputs on a shared 4-core
machine are not capacity: report load average with every row.

## Report

`docs/spikes/0112-load-on-the-persistent-server.md`: tables, what was not measured and
why, anything that broke with evidence and location, and a plain statement of the gap to
the target.
