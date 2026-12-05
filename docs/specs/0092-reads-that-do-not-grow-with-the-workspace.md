# 0092: Reads that do not grow with the workspace

- **Wave:** 41
- **Crates:** the backend in `backends/omnigraph`
- **Depends on:** 0086, 0089
- **Plan reference:** `docs/spikes/0089-read-cost-at-size.md`

## Goal

Spike 0089 measured the persistent backend at size. Inside 2,000 items a repeated read
costs nothing. One commit past that and every read costs 62 to 551 object requests on a
bucket (about one per commit ever made), `search_text` rebuilds a full snapshot per call,
and the first read after every commit rescans the table. On local disk the same shape
costs seconds: an estimated 9.5 s for one `ask` retrieval at 5,000 items and 117 s at
100,000 (debug build). A large tenant cannot work like this on either storage.

## Files you own

`backends/omnigraph/src/**`, `backends/omnigraph/tests/**` (not `tests/real_s3.rs`),
`backends/omnigraph/AGENTS.md`, `backends/omnigraph/Cargo.toml` and its lock file,
`scripts/real/s3_size*`, `docs/spikes/0092-after.md` (the after-measurements).

## Behaviour

1. **No cliff.** The in-memory image of a commit is not all-or-nothing at 2,000 rows.
   Choose and justify the design from the measurements; candidates: a larger bounded
   image; an image built from the previous commit's image plus the commit's changes
   instead of a rescan; per-item lookup maps kept across commits; indexes by type and by
   edge endpoint held in memory. Memory is bounded per tenant handle by a configurable
   budget (state the default and what happens past it: what is evicted, and what a read
   then costs). Tenants never share an entry; a purge drops everything.
2. **The first read after a commit does not rescan.** A commit made through this handle
   updates what is cached from its own changes.
3. **Cost does not grow with the number of commits.** Find out by experiment whether
   table compaction (the engine's or Lance's `compact_files` / optimize) removes the
   one-request-per-commit growth, whether it is safe with our commit tagging, snapshot
   reads at old commits and the purge, and when to run it (after N commits, on open, by a
   maintenance tick). Implement it if it is safe; if not, say exactly why and what stops it.
4. **`search_text` does not rebuild a snapshot per call.** Serve it from what is cached or
   from an index kept with the image; same results and ranking as now (the conformance
   kit decides).
5. **Reads at old commits** may stay slower but must not be catastrophic: state the cost.
6. Correctness is unchanged: no stale read; a write by this process is visible to its
   next read; the conformance kit, the purge tests, the race tests and `read_cost.rs`
   pass unchanged.

## Acceptance tests

- `tests/read_cost.rs` additions on the simulated bucket: at 5,000 and 20,000 items, a
  repeated point read, type listing, edge read and text search each cost a constant
  number of requests (state it; a handful), including right after a commit, and do not
  grow after 300 further small commits.
- A memory-budget test: past the budget, reads still return correct results.
- `scripts/real/s3_size.sh` at 500 to 100,000 items on Garage and local disk, before
  (from the 0089 report) and after, in `docs/spikes/0092-after.md`, with the product
  estimates recomputed the same way.

## Out of scope

Changing callers in `crates/graph`, `crates/answer` or `crates/api` (report what they
should batch). Concurrency (spec 0091 measures it).
