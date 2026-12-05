# ADR 0006: Mapping the `Store` trait onto Omnigraph

- **Status:** proposed (spec 0027); implemented and verified, awaiting owner acceptance.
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
therefore reads base, ours and theirs through Omnigraph, runs the three-way algorithm (the
reference implementation `ko_store::merge`, exported by spec 0030; this crate no longer has a copy), and writes the result as an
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
"Faithful" means every conformance case that exercises the method passes unchanged on both
backends. No method is a gap: `KNOWN_GAPS` in `backends/omnigraph/tests/conformance.rs` is empty.

| `Store` method | Status | Note |
|---|---|---|
| `create_graph`, `graph_exists` | faithful | A half-created graph (engine init done, root commit not written) reads as absent and `create_graph` completes it. All creates serialise on one store-wide lock. |
| `branches`, `create_branch`, `resolve` | faithful with a noted cost | Each call lists Omnigraph branches and resolves heads (one query plus one `get_commit` per head, cached by id). |
| `delete_branch` | faithful | Commits that lived only on the deleted branch stay readable by id (tested in `persistence.rs`): the commit index and the engine's commit graph outlive the branch. Engine cleanup is never run by this crate; if an operator runs it, time travel to unreferenced commits can fail. |
| `commit` | faithful with a noted cost | One atomic Omnigraph commit (items plus ledger row), then a second one on `ko/index`. Integrity is checked incrementally: one keyed query for endpoints, one pair of queries per deleted node. |
| `merge` | faithful with a noted cost | Computed in the backend (D5). Reads three full snapshots. The native entity-level merge is not used at all: it reports a divergent update of one node as a conflict, which rule 9 forbids. |
| `merge` fast-forward | faithful, different mechanism | Writes the source's state as one Omnigraph commit on the target, tagged with the source head's id. No commit of ours is created, as rule 9 requires; the target's engine history gains one commit. |
| `get_commit`, `log`, `commit_at` | faithful with a noted cost | One index query per cold commit, then cached per handle; `log` and `commit_at` walk first parents one commit at a time. |
| `diff` | faithful with a noted cost | Loads both snapshots completely. |
| `get_node`, `get_edge`, `nodes_by_type`, `edges_from`, `edges_to` | faithful | Keyed or filtered queries at an Omnigraph snapshot. |
| `search_text` | faithful with a noted cost | Loads every live item at the ref and ranks in Rust with the same rule as `MemoryStore`. It is a stand-in until hybrid search exists; Omnigraph's full-text index is not used (out of scope). |

## What happened
- Pinned revision `c87de9c29b5fd99b714d0911c0aab8865ed6e4d2` (0.17.2) built with the container's
  default stable (1.100.1); the engine's pinned 1.97.1 toolchain was not needed.
- All 23 conformance cases pass on `MemoryStore` and on `OmnigraphStore`, with no known gaps.
  `persistence.rs` (restart, branches, merge commit, a commit on a deleted branch, ids equal to
  `MemoryStore`'s), `recovery.rs` (the lost-index-row crash window, healed on open) and
  `tenants.rs` (8 tenants through an LRU of 3) pass. A test in `ko-store` shows the kit flags a
  deliberately broken store.
- The two assumptions that carried the design were verified by running them: reading at
  `ReadTarget::Snapshot(<graph commit id>)` returns the state at that commit, including for a
  commit that is no branch's head, and `branch_create_from_as` accepts a graph commit as the
  start of a new branch.
- Cold build of the engine and this crate, dev profile with dependencies at opt-level 2 and no
  debug info: 37 min 19 s wall (94 min CPU). Rebuild after editing this crate: 9 s to 1 min 40 s.
  `target/` is 6.4 GB after building tests and clippy. The 245 MiB binary figure of ADR 0003 was
  not re-measured.
- A full suite run (`cargo test`, warm) takes about 50 s; the conformance run alone about 5 s.

## Limits, not covered by the kit
- Cost scales with graph size for `merge`, `diff` and `search_text` (full snapshot loads). A
  per-branch materialised view or pushing the ranking into the engine is the follow-up.
- Every store commit is two engine commits (data, then the index branch), so engine history is
  twice as long as ours. The crash window between them is healed on open for the newest commit
  of each branch only; that is sufficient under the per-tenant writer lock.
- One writer process per graph (engine contract). Behaviour on S3/Azure/GCS, per-tenant
  credentials, memory per open handle under real data, and concurrent multi-process writers were
  not tested. Omnigraph's own per-handle caches (ADR 0003) are why the LRU cap exists.
- Resolved by spec 0030: `ko_store::merge` and `ko_store::snapshot` are public and this crate
  uses them; the copies are deleted. The conformance kit still passes 23/23.
- Spec 0030 adds the binary `ko-server-omnigraph` and `tests/restart.rs`: a server whose tenant
  graphs (this store) and tenant registry (`ko_control::FileRegistry`) survive a restart.
- Branch names map to engine refs `b/<name>`; names the engine refuses (an "incarnation-shaped"
  segment) surface as `StoreError::Backend`.

## Addendum 2026-12-04 (spec 0074): purging erased history on an object-store root
Spec 0067's rebuild-and-switch now also runs on an `s3://` (or other object-store) root.
- **Same three steps.** Rebuild the tenant graph into `<root>/<tenant>/graph.omni.g<N+1>`, write
  the pointer object `<root>/<tenant>/graph.current`, delete every object under the old prefix
  (`StorageAdapter::delete_prefix`). The pointer write is the commit point. `recover()` on the next
  open reads the pointer and deletes the generations next to the live one (the one a stopped purge
  left half built, or the old one): before the pointer write the old graph wins, after it the new
  one. The same `fail_purge_after(PurgeStep)` hook shows each stop.
- **Conditional pointer.** The pointer is read with its ETag when the purge starts and written with
  `If-Match` on that ETag (`write_text_if_match`), or create-if-absent when there was none. A lost
  race is an error, and the writer that lost deletes nothing. The pointer body is the generation name
  plus a second line unique to the attempt: the engine's create-if-absent reads the key back after a
  lost answer and treats equal bytes as its own, so two purgers naming the same generation must not
  write equal bytes. Stores without conditional puts are not supported by the engine's S3 client
  either (Lance's manifest commits need them).
- **Still one writer per tenant** (D6). The condition protects the pointer, not the data: two
  processes purging the same tenant at once would both build into the same generation prefix.
- **Listing and deleting.** The engine's adapter cannot list sub-prefixes, so the sweep tries the two
  neighbouring generation names (`g<live-1>`, `g<live+1>`; `graph.omni` is generation 0). That is
  sufficient because every purge and every open sweeps first, so at most those two exist.
  `delete_prefix` lists then deletes: not atomic, idempotent, retried by the next sweep.
- **What the tests used.** The engine, built with its `dst` feature in test builds only, resolves
  `s3://<name>` to an in-memory bucket (`omnigraph_storage::simulated_bucket`, `object_store`'s
  `InMemory` behind the engine's real S3 URI mapping, Lance object-store layer and conditional manifest
  commits). It shows: the engine runs a whole tenant graph on an object store; our generation, pointer,
  recovery and byte-scan logic; ETag-conditional create and replace. It does not show: real S3 or R2
  HTTP behaviour, listing consistency (the fake is immediately consistent, as S3 and R2 are today),
  `DeleteObjects` batching and its 1000-key limit, latency or partial failures mid-delete, credentials,
  or R2's treatment of `If-Match`. Not run against a real bucket.
- **Cost on a store.** A purge rewrites the whole tenant graph as PUTs and then deletes the old
  one; there is no rename, so no step is cheaper than on disk.

## Addendum 2026-12-05 (spec 0088): two purgers of one tenant must not collide
Spec 0087's race test showed that the addendum of 2026-12-04 left a hole: two purgers that read one pointer
chose the same build prefix `graph.omni.g<N+1>`, the engine failed both before the conditional pointer write, and
the clean-up (`remove(new_name)` after a failed build, the start-of-purge sweep of `g<live+1>` and `g<live-1>`)
could delete a generation another purger was building or had just made live. This addendum replaces the naming
and the clean-up on object stores; the earlier text above is left as written (the three steps, the conditional
pointer and its probe stand). Local disk is unchanged: one process, one writer lock, `graph.omni.g<N+1>`, a sweep
of every other generation.
- **Names.** An attempt builds under `graph.omni.g<N+1>.<attempt id>` (`N` from the pointer it read, id a fresh
  uuid), so no two attempts share a prefix. The pointer names the whole name. A name is read as `graph.omni`,
  `graph.omni.g<N>` or `graph.omni.g<N>.<id>` (anything else is refused); roots made earlier (pointer naming
  `graph.omni` or `graph.omni.g<N>`, or no pointer) open and purge with no migration, and their next purge writes a
  name of the new kind. The pointer body is now: generation, a fresh id, and `retired <generation it replaced>`.
- **Marker.** Before building, an attempt writes `<tenant>/graph.attempts/<name>` holding its clock in epoch
  milliseconds, refreshes it while it replays (at most every quarter of the limit), and deletes it when it ends.
  Replaces the "listing" paragraph of 2026-12-04: the adapter still cannot list sub-prefixes, so builds are
  found by listing the one marker directory (`list_dir`), not by guessing neighbouring numbers.
  `OmnigraphConfig::abandoned_after` (default one hour) is the age at which a marker's build counts as
  abandoned; it assumes clock skew between server processes far below it.
- **Deletes.** Exactly one function deletes a generation, `TenantDir::delete_generation(name)`: it re-reads the
  pointer, does nothing if the pointer names `name`, and otherwise deletes the prefix and then the marker. Its
  callers: (1) a loser deletes its own build, after a lost conditional write (nothing was written) or after its
  build, verification or a hook failed; a pointer write that fails with an unknown outcome deletes nothing;
  (2) the winner, after its switch, deletes the generation it replaced and the one the pointer it replaced had
  retired, then its marker; (3) the sweep (start of every purge, every open) deletes the generation the current
  pointer retired and every build whose marker is older than the limit, and removes the leftover marker of the
  live generation. No delete is decided by a generation number. A build with no marker (left by a purge of before
  this change) is never swept. The pointer object is never deleted.
- **A loser's outcome.** Lost at the write: own build and marker deleted, `Backend("graph pointer changed during
  the purge; another writer won")`. Build broken after the winner switched (the winner deletes the generation the
  loser reads): own build deleted and, since the pointer is no longer the one read, the same error. A purge that
  starts after the winner's switch drops its stale handle (the handle's URI is compared with the pointer), opens
  the live generation and finds nothing to rewrite: `Ok` with zero versions. Build broken with the pointer
  unchanged: its own error, own build deleted.
- **What it shows and does not.** Tested on the engine's simulated bucket, which enforces conditions: all 252
  interleavings of the five segments of two purgers (driven through test hooks), the named bad interleavings
  (loser at the swap after the winner; loser's build broken after the winner switched; a third purge with a young
  abandoned build, which it leaves alone, and an old one, which a later open sweeps), many rounds of two purgers
  released together, and roots made with the old names. Not shown: real S3/MinIO timing (the `s3` workflow runs the
  race test there), a stalled live build older than the limit, clock skew. On a server that does not enforce the
  conditions (Garage v1.0.1, `allow_unconditional_pointer`) both purgers can win the pointer write; the later
  write stands, and the generation the first switched to is left unnamed and, having no marker, is never swept:
  a leak, never a deletion of a named generation. Garage also answers `NoSuchKey` to the delete of an absent
  marker, which is treated as success. Several server processes per bucket stay unsupported.
