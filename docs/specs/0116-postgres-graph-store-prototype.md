# 0116 (spike): Postgres as the graph store, measured

- **Wave:** 54
- **Crates:** none of the workspace (a standalone prototype)
- **Depends on:** 0112
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 3 and Result of the rerun, step 2)

## Files you own

`spikes/0116-pg-store/**` (a standalone Cargo workspace with path dependencies on
`crates/store` and `crates/kernel`, like `backends/omnigraph`; its own `target/`, which you
remove at the end), `docs/spikes/0116-postgres-graph-store.md`. No product code changes.

## Question

ADR 0016 Decision 3: the bucket store writes about one save per second for a tenant
(spike 0112: about 5 engine commits and 1,235 bucket requests per save). Would a `Store`
on Postgres reach the target (one tenant, 500,000 records, 50 saves per second stored
within 60 s, reads under 300 ms at p95), and what would it cost to build for real?

## What to build

A prototype `ko_store::Store` implementation on Postgres, enough to measure, not to ship.
Read `crates/store` (the trait, `MemoryStore`, the conformance tests and
`crates/store/AGENTS.md`) and `backends/omnigraph/src/lib.rs` for what a store must do:
commits with an expected head, branches, history, reads at a commit, typed listing,
erasure and purge. Design it for many concurrent writers on one tenant where the trait
allows (say where the trait forces one writer: `HeadMoved` on an expected head is part of
the contract). Every table carries the tenant id; every query filters on it.

## What to measure

Local Postgres 16 on port 55432 (role `ko`, trust auth; create and drop your own database
`ko_w116`; do not touch other databases; do not stop the server).

1. Which of the store conformance tests pass, which fail, which you did not attempt.
2. Commits per second for one tenant at 1, 8, 64 writers, commit sizes of 1, 10 and 100
   nodes, with the retry on `HeadMoved` that callers do; time per commit p50/p95.
3. The same at 10,000, 100,000 and 500,000 nodes already stored (seed with bulk inserts;
   say how long seeding took), plus: get a node, list a type (first page and all), read
   at an old commit, history of a node. p50/p95, 1 and 64 readers.
4. Table and index size per 100,000 nodes; the cost of an erasure (rewrite of history)
   and of a purge at 100,000 nodes.
5. Compare with the bucket store's figures in spikes 0089, 0092-after, 0109 and 0112
   in one table, stating what is and is not comparable (this is the store alone; 0112 is
   the whole server).

## Report

`docs/spikes/0116-postgres-graph-store.md`: summary in plain words first; the design in
one page (schema, how a commit is written, how reads at a commit work, how erasure
works); the tables; what a real implementation would still need (list each piece and a
rough size); what is lost against the bucket store (bucket-only deployment, per-tenant
isolation by prefix, anything else you find); what was not measured.

## Rules

Standalone workspace: do not add it to the root `Cargo.toml`. Run the three checks inside
`spikes/0116-pg-store`. Tests that need Postgres are gated on `KO_TEST_DATABASE_URL` as
`crates/control-pg` does. No network other than crates.io.
