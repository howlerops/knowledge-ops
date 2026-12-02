# 0002: Spike: Omnigraph as an embedded library

- **Wave:** 0
- **Crate:** none (research)
- **Plan reference:** `docs/PLAN.md` sections 2, 11; ADR 0002

## Goal

Find out, with evidence, whether Omnigraph's engine can be used as a Rust library inside our
services with one graph per tenant, and what a `ko-store` backend on it would look like. The
owner decides what to do with the findings; this spike recommends but does not decide.

## Files you own

- `docs/adr/0003-omnigraph-embedding-spike.md` (status: proposed)
- A throwaway experiment directory outside the repository (your scratch space)

## Questions to answer

1. Are the engine crates published on crates.io or only in the git repository? Which crate
   is the library entry point, and what is its public API for: opening a graph at a storage
   URI, applying a schema, reading and writing nodes and edges, creating and merging
   branches, reading history / time travel?
2. Can one process open many graphs (one per tenant) concurrently? What does each open graph
   cost (memory, background tasks, file handles)?
3. How are merge conflicts reported to a caller?
4. Is Cedar policy enforcement in the engine or only in the server?
5. Build requirements (toolchain, protoc, system libraries), compile time and binary size
   of a minimal program that opens a local graph, writes a node on a branch and merges it.
   Actually build and run this if the environment allows; record exactly what happened.
6. Licence of every crate involved.

## Deliverable

The ADR, with: findings per question (each marked verified-by-running, read-in-source, or
read-in-docs), a recommendation among (a) embed as library, (b) run its server per tenant
pool behind `ko-store`, (c) fork, and the mapping of our needs (commit metadata with actor,
cause and derived sources; per-tenant storage prefix; labels on nodes) onto its model.

## Out of scope

Changing any crate in this repository.
