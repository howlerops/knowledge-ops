# 0090: Spike: a store backend on slate-orm (SlateDB on object storage)

- **Wave:** 40
- **Crates:** new, outside the workspace: `backends/slate` (as `backends/omnigraph` is)
- **Depends on:** 0086
- **Plan reference:** `docs/adr/0006-omnigraph-store-mapping.md`, `docs/PLAN.md` section 7

## Goal

Find out whether `howlerops/slate-orm` (a record layer over SlateDB: an LSM on object
storage with one fenced writer and read replicas) could carry the `ko_store::Store`
contract, and what it would give for very large tenants: thousands of people reading and
writing one workspace in parallel, several server processes, graphs on a bucket. This is
a spike: the deliverable is evidence and a report, not a supported backend.

## Files you own

`backends/slate/**`, `docs/spikes/0090-slate-backend.md`. Nothing else. No change to
`crates/**`, the root manifest, `backends/omnigraph` or CI.

## Behaviour

1. Read slate-orm first (a clone is at `/home/user/howlerops/slate-orm`, read-only;
   depend on it by git URL and pinned revision `a5908f9c8aad9967173d761f1bafa7ee583d7bab`):
   its storage traits, transactions and conflict retry, snapshots and pinned views,
   replicas and read tokens, writer fencing and the lease, tenant keyspace and row-level
   security, soft delete and purge, vectors and full text. Read `crates/store` (the
   `Store` trait, `MemoryStore`, the conformance kit, merge and snapshot helpers) and how
   `backends/omnigraph` maps onto it.
2. Write down a mapping before coding: how nodes, edges, commits, branches, the ledger,
   reads at a past commit, three-way merge, content-hash commit ids and the history purge
   become tables and keys. Say where the model fits and where it fights.
3. Implement as much of `Store` as the time allows in `backends/slate` on slate-orm's
   in-memory backend and on SlateDB over local files, and run the store conformance kit
   against it. Unimplemented or failing cases are listed with reasons (as
   `backends/omnigraph/tests/conformance.rs` does with `KNOWN_GAPS`), never hidden.
4. Measure, at least on local files and if possible on a bucket (Garage, as
   `scripts/real/s3.sh` starts it): get a node, list a type, edges of a node, at 2,000 and
   20,000 items, at head and at an old commit; a commit of 50 items; 32 writers and 256
   readers on one tenant at once (throughput, p50, p99, conflicts and retries).
5. Answer in the report, each with evidence or "not determined":
   - Can two server processes serve one tenant (one writer, readers elsewhere)? What does
     a reader see and when? What happens to the writer lease on a crash?
   - Is the single writer per database or could tenants be spread over writers?
   - Does erasing reach the bytes on the bucket (compaction, old SSTs, the WAL, manifests
     and checkpoints), and can that be forced and verified? Our purge must remove erased
     text from every stored object within a bounded time.
   - What would replace the semantic index and the per-tenant directory?
   - What is early or missing in slate-orm for this use, and what would we have to own?
   - Rough size of a real implementation, and a recommendation: adopt, adopt for part
     (for example the control plane or the index), or not.

## Acceptance

The report, the mapping, the conformance result (cases passed, failed, not attempted),
and the measurements. `backends/slate` builds with `cargo build` and its tests run
offline.

## Out of scope

Wiring the backend into a server binary. Replacing Omnigraph (that needs an ADR and the
user's decision).
