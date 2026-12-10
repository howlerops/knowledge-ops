# 0095: Large-tenant load, rerun after the write and memory fixes

- **Wave:** 43
- **Crates:** none (measurement)
- **Depends on:** 0091, 0093, 0094
- **Plan reference:** `docs/spikes/0091-large-tenant-load.md`

## Goal

Spike 0091 could not seed 1,000 records: writes were lost at 8 writers (fixed by 0093)
and the in-memory server's memory grew with the square of records (fixed by 0094).
Rerun the same harness on the current code and reach the sizes.

## Files you own

`scripts/load/**`, `docs/spikes/0095-large-tenant-load-rerun.md`. No product code.

## What to measure (in-memory `ko-server`, release build, stub model)

1. Lost writes at 1, 8, 64 and 256 concurrent writers: lost of acknowledged, errors
   returned (and which), dead-lettered jobs. Same read-back as 0091.
2. Memory and seed rate at 1,000, 10,000 and, if reachable, 100,000 records. If seeding
   through chat is too slow, add a faster seed path to the harness that still goes
   through the public API (file upload or the ingest route) and say which.
3. At each size reached: search, open, list-files and ask throughput and latency at
   8, 64, 256 and 1,024 clients; process CPU (is it still one core?).
4. Mixed load: 90% reads, 10% writes at 256 clients for 60 s at the largest size.
5. Where the time now goes: the next three bottlenecks with code locations.
6. Privacy read-back as in 0091.

## Report

The same tables as 0091 with a before column from 0091; what is fixed, what is not,
what could not be measured and why; the machine and its load.
