# 0089: Read cost on a bucket at realistic size (measurement)

- **Wave:** 40
- **Crates:** the backend in `backends/omnigraph` (tests and scripts only)
- **Depends on:** 0086

## Goal

Spec 0086 made reads on a bucket fast for a small workspace by keeping each commit's
items in memory, up to 2,000 rows or 4 MiB per commit. Past that the backend falls back
to point queries, and reads of old commits are always cold. Nobody has measured either.
Measure, change nothing.

## Files you own

`backends/omnigraph/tests/read_cost_at_size.rs`, `scripts/real/s3_size*`,
`docs/spikes/0089-read-cost-at-size.md` (the report).

## Behaviour

Against Garage (as `scripts/real/s3.sh` starts it) and on local disk, through the public
`OmnigraphStore` API, for workspaces of 500, 2,000, 5,000, 20,000 and 100,000 items
(nodes with realistic claim-sized properties and edges, written in commits of realistic
size), record time and S3 requests for: get one node by id at head; list nodes of a type;
edges out of a node; the same three at a commit 50 commits back; the first read after a
new commit; opening the tenant cold. Also memory held by the caches. Stop a size early if
it would take more than about fifteen minutes or the disk falls below 8 GB free, and say so.

## Acceptance

The report: a table per operation, where the cache limits bite, what a product request
(`GET /v1/files`, an `ask` retrieval) would cost at each size by multiplying its store
calls, and a plain recommendation: raise limits, add an index path, or leave it.

## Out of scope

Changing `src/**`.
