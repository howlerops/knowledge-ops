# ADR 0006: Mapping the `Store` trait onto Omnigraph

- **Status:** proposed (spec 0027). Section "What happened" is filled in at the end of the work.
- **Date:** 2026-12-02
- **Depends on:** ADR 0002 (store trait), ADR 0003 (embedding spike, accepted)

## Context
Spec 0027 adds `ko-store-omnigraph`, a second `Store` implementation on the Omnigraph engine
(pinned git revision `c87de9c29b5fd99b714d0911c0aab8865ed6e4d2`, workspace version 0.17.2),
embedded as a library, one graph per tenant. Omnigraph is schema-typed, mutated through named
queries or JSONL loads, versioned per graph commit with native branches, and merges at entity
level. Our `Store` is a generic property graph with content-hash commit ids, field-wise merge
and `meta` on every commit. This ADR records how the two are reconciled.

## Decisions

### D1. One Omnigraph graph per tenant, fixed internal schema
Graph URI: `<root>/<tenant uuid>/graph.omni`. The schema is fixed in the backend and never
derived from domain types (out of scope: schema-typed domain nodes):

| Type | Key | Properties | Role |
|---|---|---|---|
| `Item` | `key` = `n:<uuid>` or `e:<uuid>` | `kind` (`n`/`e`), `ty`, `from_id?`, `to_id?`, `live`, `body` | One row per node or edge. `body` is the canonical JSON of the kernel `Node`/`Edge`. `live=false` is a tombstone. |
| `Ledger` | `key` = our commit id | `body` | The commit record (parents, meta, changed ids, depth), written in the same Omnigraph commit as the items it describes. |
| `Index` | `key` = our commit id | `og`, `body` | Global commit index (commit id to Omnigraph commit id, plus a copy of the record). Lives on the Omnigraph branch `ko/index`, which is never deleted or rewound. |

Edges are rows, not Omnigraph edges: referential integrity (spec 0004 rule 4) is checked by
the backend with the semantics the kit requires (a node delete must name its edges in the same
change set), and Omnigraph's native edge constraints would reject the intermediate states we
accept. Props are stored as one JSON string, so no domain type reaches the Omnigraph schema.

### D2. Branches
Our branch `main` is Omnigraph `main`; any other branch `x` is the Omnigraph branch `b/x`
(user names cannot collide with `ko/index`). `create_branch` from a branch or a commit uses
`branch_create_from_as` (from a branch head or from a published graph commit). `delete_branch`
deletes the Omnigraph branch; the commit records survive in the `Index` branch.

### D3. Commits and the commit-id mapping
One `Store::commit` is one `load_as(.., Merge, actor)` call: the changed `Item` rows and the
`Ledger` row go into one JSONL batch, so they publish as one Omnigraph graph commit (atomic).
The Omnigraph commit's `actor_id` is the string `ko:<our commit id>`. Our id is the SHA-256
content hash of spec 0004 rule 5, reproduced byte for byte (a test compares it with
`MemoryStore`). The mapping is therefore stored in three places that survive restart: the actor
tag of the Omnigraph commit (authoritative, written atomically), the `Ledger` row and the
`Index` row (a convenience written right after; if the process dies between them, the next
open re-indexes from the actor tags of each branch head).
`CommitMeta` (actor, cause, message, `derived_from`, `at`) is inside the `Ledger` row, so it is
graph data written atomically with the change, as ADR 0003 condition 2 requires.
Our branch head is read as: the head Omnigraph commit of the branch, its actor tag.

### D4. Reads at a commit
`Ref::Commit(id)` resolves through `Index` to an Omnigraph commit id and reads with
`ReadTarget::Snapshot`. `Ref::Branch` reads `ReadTarget::Branch`.

### D5. Merge: computed in the backend, not native
Omnigraph's merge is entity-level and reports a divergent update of the same node as a
conflict; spec 0004 rule 9 merges props field-wise and labels/scopes as sets. The backend
therefore reads base, ours and theirs through Omnigraph, runs the three-way algorithm (a copy
of `ko-store`'s pure `merge.rs`, which is crate-private there), and writes the result as an
ordinary commit on the target with two parents in the `Ledger` row. The Omnigraph lineage of
that commit has one parent (the target's previous head); the second parent exists only in our
ledger. A fast-forward re-points the target branch (delete and re-create from the source head
commit); no commit is written. Cost: native merge is not used at all, and the merge reads three
full snapshots.

### D6. Concurrency
One async mutex per tenant handle serialises writers; `expected_head` is checked under it.
Omnigraph's own contract is a single writer process per graph, which we inherit: running two
processes on one root is unsupported.

### D7. Tenants and handles
`OmnigraphStore` keeps an LRU of open tenant handles (default 64) keyed by tenant id; the
Omnigraph URI contains the tenant id and no handle, cache entry or id is shared between
tenants. The commit-record cache is per handle. Authorization stays above the store: the engine
policy is fail-open without a checker and none is installed (ADR 0003 condition 3).

## Method-by-method status
Filled in with the conformance results at the end of the work (see "What happened").

## What happened
(to be completed)
