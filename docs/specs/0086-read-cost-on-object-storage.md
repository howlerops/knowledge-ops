# 0086: What a read costs on object storage

- **Wave:** 37
- **Crates:** the backend in `backends/omnigraph`
- **Depends on:** 0078

## Goal

On Garage every read took four to six seconds (`GET /v1/files`, `GET /v1/admin/erasures`)
with almost no data: the engine reloaded the same tables over S3 about 1,900 times in one
script run. On local disk the same reads are milliseconds. Find out why and make reads on
a bucket usable, or say exactly what stops that.

## Files you own

`backends/omnigraph/src/**`, `backends/omnigraph/tests/**` except `tests/real_s3.rs`,
`backends/omnigraph/AGENTS.md`, `backends/omnigraph/Cargo.toml`, `scripts/real/s3*`.

## Behaviour

1. Measure first: for one `GET /v1/files` on Garage, count the S3 requests by kind and
   object (Garage's log or a counting wrapper) and say which of our calls cause them
   (handle reopened per call? snapshot resolved per node? one query per item?).
2. Fix what is ours: reuse open handles and snapshots within a request and across requests
   where the engine allows it, batch per-item lookups. No stale reads: a write by this
   process must be visible to its next read, and the conformance kit and every existing
   test must pass unchanged.
3. `scripts/real/s3.sh` prints the request count and time of a plain read before and after
   (the before figures from this spec's first measurement go in the report), and fails if a
   plain read of the small test workspace takes more than one second.
4. If the remaining cost is inside the engine, say which engine call and what option or
   upstream change would remove it.

## Acceptance tests

- Existing backend tests and conformance unchanged and green.
- A test that counts store opens or object reads for repeated reads on the engine's
  in-memory bucket and fails if they grow with the number of reads.
- `scripts/real/s3.sh` exit 0 with the timing check.

## Out of scope

Write cost. Caching across processes.
