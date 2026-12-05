# 0091: One large tenant under parallel load (measurement)

- **Wave:** 40
- **Crates:** none (a harness and a report)
- **Depends on:** 0075

## Goal

Plan for a tenant with thousands of employees reading and writing at once. Today a
tenant's graph belongs to one process and its writers are serialised. Nobody has measured
what that gives. Measure the product as it is, through HTTP, and say where it stops.

## Files you own

`scripts/load/**`, `docs/spikes/0091-large-tenant-load.md`. Nothing else.

## Behaviour

1. `scripts/load/` holds a harness (Python standard library or a small Rust binary of its
   own, not in the workspace) and a stub OpenAI-compatible model server with configurable
   latency and scripted, valid answers, so load costs no model money and the model is not
   the variable. Real providers are rate-limited; the report says what that implies.
2. Against `ko-server` (in memory) and `ko-server-omnigraph` on local disk, each also with
   Postgres for the control plane (`KO_DATABASE_URL`; Postgres 16 is on 127.0.0.1:55432,
   user `ko`, create and use only database `ko_w91`), one tenant, many people (create them
   through the product's routes or SCIM; say how), measure at 1, 8, 64, 256 and 1,024
   concurrent clients, with model latency 0 and 1 s:
   - reads: search, list files, open a record, an `ask` (with the stub);
   - writes: chat messages that store knowledge, file uploads, feedback, interview answers;
   - a mix of 90 percent reads and 10 percent writes;
   after seeding the workspace with 1,000, 10,000 and (if time allows) 100,000 records.
   Record throughput, p50, p95, p99, errors by kind (429, 5xx, timeouts), queue depth and
   the server's memory and CPU. Stop a level that the machine cannot drive and say so.
3. Find the limits by evidence, not guess: the per-tenant writer lock, the job queue and
   worker drain, the model concurrency limit, the in-memory index, sessions, quotas, the
   request that is quadratic in records. Name the code location of each.
4. Check correctness under load: no lost write (every acknowledged write is readable
   afterwards), no cross-person leak of private items (labels), ledger intact.

## Acceptance

The report: tables, the first three bottlenecks with code locations, what each would cost
to lift, and what "thousands of employees in parallel" needs in order: within one process,
with read replicas, with the tenant split. Honest about what one machine could not show.

## Out of scope

Changing product code. Multi-node tests.
