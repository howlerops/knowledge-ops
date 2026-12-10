# Spike 0090: a `Store` backend on slate-orm (SlateDB on object storage)

Status: DONE. Evidence and an honest report, not a supported backend. Code: `backends/slate/`
(standalone package `ko-store-slate`, own `Cargo.toml`, `Cargo.lock`, `target/`; slate-orm by git at
rev `a5908f9c8aad9967173d761f1bafa7ee583d7bab`, SlateDB 0.17.0). The git fetch worked; the path
fallback was not needed.

## 0. Summary

- The whole `Store` trait is implemented and passes all 25 kit cases on slate-orm's in-memory KV
  and on SlateDB over local files; a randomized differential test against `MemoryStore` agrees.
  Nothing is skipped and the kit was not edited.
- It works, but the shape is wrong for a graph store: all versions live in the indexes, so listing a
  type costs O(versions of that type); every commit of a tenant conflicts with every other (one
  writer per tenant); a commit costs at least one WAL flush (100 ms by default).
- Erasure is the hard one. The marker survived 30 s to 60 s with defaults and with an aggressive
  compactor. It disappeared from every file only after we (1) forced a full merge through
  `Admin::submit_compaction`, (2) shortened the compactor checkpoint lifetime from 15 min to 1 s and
  (3) ran GC with `min_age` 0: 4.5 s after the submit. The purge guarantee is achievable but we would
  own the orchestration and the verification.
- Writer fencing is the other one. On Garage v1.0.1 (ignores conditional writes) a second writer does
  NOT fence the first: both were acknowledged and one write was lost. On local files fencing works
  (with a race on the very first write). Real S3 conditional writes were not tested: not determined.
- Recommendation: do not adopt as the graph store. Adopt for part: the control plane (tenant
  registry, small, transactional, RBAC) and possibly the exact vector index for small tenants.
  Section 8.

## 1. Mapping (written before the code, then corrected)

slate-orm is a record layer: typed tables with a mandatory tenant column that leads every row and
index key, secondary indexes maintained in the same transaction as the row, a cost-based planner,
and RBAC/RLS enforced below the typed API, over an ordered KV store (SlateDB, or its in-memory
stand-in). It has no graph, no history, no branches: those are ours to model.

Fixed internal schema (all tables tenant-scoped, `tenant` is the first primary-key column):

| table | key | columns | role |
|---|---|---|---|
| `ko_meta` | (tenant, k) | n | counters and flags: `graph` (exists), `gseq` (per-tenant commit counter), `line_next` |
| `ko_commit` | (tenant, commit id) | gseq, line, lseq, body (JSON: parents, meta, changed ids, vector clock, depth) | the ledger |
| `ko_ref` | (tenant, branch) | head commit id | branches |
| `ko_line` | (tenant, line) | tip lseq | tip of each line (see below) |
| `ko_item` | (tenant, kind, id, line, lseq, slot) | gseq, ty, from_id?, to_id?, live, body (JSON `Node`/`Edge`), commit | one row per version of a node or edge. Indexes `by_ty(kind, ty)`, `by_from(from_id)`, `by_to(to_id)` |
| `ko_redacted` | (tenant, commit id) | | commits whose stored content a purge rewrote |

| `Store` concept | becomes |
|---|---|
| node / edge | rows of `ko_item`; `kind` 0/1; the whole kernel value is the JSON `body`; `ty`, `from_id`, `to_id` are columns only so the indexes can find it |
| commit | one slate-orm transaction: the version rows, the `ko_commit` row, the counters and the `ko_ref` pointer. Atomic and conflict-checked by SlateDB |
| branch | a row in `ko_ref`; create/delete are single-row writes |
| ledger | `ko_commit` |
| content-hash commit id | `ko_commit` primary key; hash computed in Rust over `[tenant, parents, meta, changes]` exactly as `MemoryStore` does (module copied from `backends/omnigraph/src/commit_id.rs`) |
| read at a past commit | a version row is visible to a commit iff `lseq <= vc[line]`, where `vc` is the commit's vector clock (see below); the current value of an item is the visible row with the highest `gseq` |
| three-way merge | computed in Rust with `ko_store::merge::three_way` over three snapshots loaded from the rows (as the Omnigraph backend does); result written as an ordinary two-parent commit |
| `diff` | `Snapshot::diff` over two loaded snapshots |
| history purge | rewrite the `body` of the version rows written by commits outside `before`'s descendants; record the commit ids in `ko_redacted` |
| tenancy | slate-orm's mandatory tenant restriction: every call builds a `SecurityContext` whose principal carries the tenant of the `TenantCtx`; there is no code path that scans without it |

Why version rows and a vector clock. The history is a DAG (branches, two-parent merges), not a
line, so "the newest row" is not "the row visible at commit C". Every commit belongs to a *line*
(a chain of commits; a new commit extends its first parent's line if that parent is still the
line's tip, otherwise it opens a new line). Within a line the ancestors of a commit are a prefix,
so the set of ancestors of any commit is exactly a map `line -> highest lseq` (a vector clock),
which is stored in the commit record. Visibility of a version row is then an O(1) test, no ancestor
walk. Two rules keep the secondary indexes honest across history: a write that changes where an item
is listed (its type, an edge's endpoints) also writes a tombstone row at the old position, and a
merge writes a version row at the merge commit for every item the source changed since the base,
even when the merged value equals the target's (otherwise the source's concurrent, newer-by-sequence
row would win a read at the merge).

Where the model fits: tenant keyspace and isolation (physical, in the key); atomic multi-row commit
with write-write conflict detection (the head check, the counters and the branch pointer collide);
ordered prefix scans (an item's versions, a type's items, a node's edges); reading at any commit
without copying (versions are immutable rows).

Where it fights: slate-orm has no history or versioning, so every index maintains *all* versions
(listing a type reads every version of every item of that type, then keeps the visible winners);
the per-tenant commit counter and the branch pointer make every commit of a tenant conflict with
every other (one writer per tenant in practice); schemas are Rust values fixed at open time, so
domain types cannot become tables (same decision as ADR 0006: body as one JSON blob); purge
rewrites rows in an LSM, which does not overwrite bytes (section on erasure).

Corrections to the mapping after coding: (a) the planner treats a never-analyzed table as empty and
chose a table scan for every read; every read now passes an explicit `AccessHint::Index`
(`by_ty`, `by_from`, `by_to`). (b) `search_text` does not use slate-orm's text index (AND-only terms,
no ranking, so it cannot satisfy `search_text_ranking`): it loads the visible nodes at the ref and
ranks in Rust, O(nodes). (c) `merge` and `diff` reuse `ko_store::merge::three_way` and
`Snapshot` unchanged, as planned.

## 2. How much of `Store` is implemented

All of it: `create_graph`, `graph_exists`, `branches`, `create_branch`, `delete_branch`, `resolve`,
`commit`, `merge`, `get_commit`, `log`, `commit_at`, `diff`, `get_node`, `get_edge`, `nodes_by_type`,
`edges_from`, `edges_to`, `search_text`, `purge_history`, `redacted_commits`. `purge_blocked` uses the
trait default (None). Not attempted: nothing in the trait. Extras (additive, no contract change):
`GraphReader` (read-only reader over a `SlateReader` replica), `SlateVectorIndex` (same method shapes
as `ko_index::EmbeddingIndex`, takes `TenantId` like the trait; the crate does not depend on
`ko-index`), `SlateGraph::explain`, `with_retry`, `counters`.

Size: `src/` 1,917 lines (store.rs 716, read.rs 295, model.rs 284, write.rs 231, schema.rs 168,
vector.rs 120, commit_id.rs 59 (copied from the Omnigraph backend), error.rs 21, lib.rs 23). Tests
and examples add about 1,500 lines.

## 3. Conformance

| suite | passed | failed | not attempted |
|---|---|---|---|
| kit (`ko_store::testkit::run_all`, 25 cases) on slate-orm in-memory KV | 25 | 0 | 0 |
| kit on SlateDB over `LocalFileSystem` | 25 | 0 | 0 |
| `tests/differential.rs`: 24 seeded random histories of 40 steps each (commits, branches, merges, purges) read back identically from `MemoryStore` and `SlateGraph` | pass | 0 | |
| `tests/vector.rs`: exact k-NN vs brute-force cosine, two tenants, remove | pass | 0 | |

`KNOWN_GAPS` is empty. The differential test was checked by mutation: breaking the tombstone rule
and the merge-row rule each made it fail. Not attempted: the kit on S3 (Garage) and on a real S3 (the
cases need a fresh store per case; the bucket runs were measurements only).

## 4. Measurements

Method. Release build (`cargo build --release`, deps and crate optimized), one process, SlateDB over
`LocalFileSystem` in a tempdir on this VM (no network, same-host disk), default SlateDB settings
(100 ms WAL flush) unless stated, fixed seeds (SplitMix64), `Durability::Durable` commits. Latencies
are p50 / p99 over the repetitions shown in the raw tables. Raw output is in the scratchpad
(`w90/measure_local.txt`, `conc_*.txt`, `erasure_*.txt`, `replica_100.txt`).

Reads and commits (`examples/measure.rs`):

| nodes+edges | operation | at | p50 | p99 | result |
|---|---|---|---|---|---|
| 2,000+2,000 | get_node | head | 38 us | 234 us | 1 |
| 2,000+2,000 | nodes_by_type (1 of 5 types) | head | 5.68 ms | 11.2 ms | 400 |
| 2,000+2,000 | edges_from / edges_to | head | 36 us | 131 / 107 us | 1 |
| 2,000+2,000 | commit of 50 new nodes | main | 101.1 ms | 104.6 ms | 50 |
| 20,000+20,000 | get_node | head | 43 us | 124 us | 1 |
| 20,000+20,000 | nodes_by_type (1 of 5 types) | head | 56.4 ms | 64.3 ms | 4,000 |
| 20,000+20,000 | edges_from / edges_to | head | 52 / 56 us | 169 / 134 us | 2 |
| 20,000+20,000 | get_node at an old commit | old | 94 us | 176 us | 1 |
| 20,000+20,000 | edges_from / edges_to at an old commit | old | 106 / 135 us | 257 / 322 us | 2 |
| 20,000+20,000 | commit of 50 new nodes | main | 101.5 ms | 104.4 ms | 50 |

Point reads are flat. `nodes_by_type` is linear in the number of versions of that type (10x the data,
10x the time). A commit costs one flush interval: with `flush_interval` = 10 ms the 50-node commit is
11.0 ms p50 / 12.9 ms p99 (local) and 13.9 ms / 29.5 ms against Garage on this host (the Garage
default-flush commit is 100.7 ms / 114.1 ms). Nothing was measured above 40,000 items, so behaviour
at millions is not determined; the linear `nodes_by_type` says it would not be good.

Parallel transactions on one tenant (`examples/concurrency.rs`, 15 s runs, retry policy 200 attempts
with 2 to 100 ms backoff, local files):

| writers/readers | layout | flush | durability | commits/s | write p50 / p99 | conflicts retried | attempts per commit | WAL objects / commits |
|---|---|---|---|---|---|---|---|---|
| 1 / 0 | main | 100 ms | durable | 9.9 | 101 / 103 ms | 0 | 1.00 | 99 / 99 |
| 4 / 0 | main | 100 ms | durable | 39.6 | 101 / 106 ms | 114 of 510 | 1.29 | 99 / 396 |
| 32 / 256 | main | 100 ms | durable | 222 | 137 / 307 ms | 1,120 of 4,465 | 1.33 | 106 / 3,345 |
| 32 / 256 | one branch each | 100 ms | durable | 97 | 325 / 742 ms | 214 of 1,681 | 1.15 | 50 / 1,467 |
| 32 / 256 | main | 10 ms | durable | 471 | 56 / 220 ms | 2,365 of 9,457 | 1.33 | 318 / 7,092 |
| 32 / 256 | main | 100 ms | visible | 492 | 13 / 539 ms | 3,079 of 10,515 | 1.41 | 83 / 7,436 |

Reading: group commit works (many commits share a WAL object); conflicts are resolved by retry
(0 gave up, 0 failed); a conflict costs a re-run of the whole transaction. Throughput is bounded by
conflicts on the per-tenant counter and ref rows, not by SlateDB: separate branches did not help
(the `gseq` counter is per tenant). Reads kept 20k to 38k/s with p50 about 50 us and a long p99
(about 200 ms to 900 ms under 256 readers and 32 writers on this VM). Against Garage with 8 writers:
78 commits/s, p50 102 ms, 1.63 attempts per commit.

One database per tenant (`examples/shards.rs`, local files): 200 databases opened, graph created and
one commit each in 29.5 s (148 ms each, mostly the flush wait); resident memory +32 MiB (164 KiB per
database); threads 5 to 17 (shared runtime); a read after all are open: 243 us.

## 5. Answers to the item-5 questions

**5.1 Two server processes on one tenant: one writer, readers elsewhere.**
Yes, with SlateDB's model; measured on local files (`examples/replica.rs`, a writer child process
plus a `GraphReader` over `SlateReader` in `Following` mode):
- What a reader sees and when: a consistent snapshot, never a partial commit. Lag from the writer's
  ack to the reader seeing the new head: poll 10 ms: p50 14 ms, max 20 ms; poll 100 ms: p50 11 ms,
  p90 108 ms, max 113 ms; poll 1000 ms: p50 190 ms, max 313 ms. Caveat: only heads the reader happened
  to observe are timed (at 1000 ms it saw 11 of 40), so large lags are underrepresented; treat the
  figure as "about one poll interval or less", not a bound. Read-your-writes across processes needs a
  `ReadToken`/freshness wait that we did not implement.
- Writer crash: SIGKILL of the writer; a new writer opened the database 17 ms later and committed
  117 ms after the kill; its head equalled the last acknowledged commit (no acknowledged commit lost;
  history length 42 as expected). Plain SlateDB has no lease wait: opening bumps the epoch and fences
  the old writer. slate-server adds a lease (`DEFAULT_TERM` 15 s, read in its source; leadership
  change is a restart; the local filesystem has no conditional update so it uses a file lock). We did
  not run slate-server: failover time through it is not determined.
- Zombie writer (SIGSTOP the writer, open a new one, SIGCONT): the zombie's next commit failed with
  `WriterFenced` ("fenced by a newer one and must stop"); history was intact (46 commits). A fenced
  writer cannot even read, so a server must restart rather than retry. On local files only: the raw
  `examples/fencing.rs` shows the first write after a new writer opened was acknowledged in 2 of 6
  runs (race; whether that write survives is not determined, the later write masked it) and the
  second was always fenced.
- On Garage v1.0.1 fencing does not work. Garage accepted a put-if-absent on an existing key and a
  put-if-match with a wrong etag. Two SlateDB writers on one path: the older writer's writes were
  acknowledged 500 ms and more after the newer opened (3 of 3 runs), and its `k2` write is absent
  when a third process opens the database, so an acknowledged write was lost. This matches ADR 0006
  (Garage ignores If-Match/If-None-Match). A bucket with enforced conditional writes is a hard
  requirement; real S3 and MinIO were not tested here: not determined.

**5.2 One writer per database, or tenants spread over writers?**
One writer per SlateDB database (epoch fencing). Within one database two writers cannot run, and even
if they could, the per-tenant `gseq` counter makes every commit of a tenant conflict (measured above:
no speed-up from branches). So per tenant it is one writer. Tenants can be spread: one database
(path prefix) per tenant is cheap (164 KiB and one `open` each, 200 open in one process) and different
tenants on different writer processes is just an assignment. What we would own: the tenant to writer
assignment, the lease or fencing discipline (needs conditional-write storage), restarts on fencing,
and cost of many small databases (each has its own flush, compactor and GC tasks: the 17 threads
were shared, but 10,000 open databases was not tried: not determined).

**5.3 Does erasing reach the bytes on the bucket?**
Read first (SlateDB 0.17 source): a delete or an overwrite is a new version with a higher sequence
number; the older version stays in its SST. It is dropped only when a compaction sees both versions
in its inputs and no snapshot, transaction or checkpoint needs the older one (`retention_iterator`:
newest version always kept; older ones kept while newer than the minimum snapshot sequence; a
tombstone is dropped only when compacting into the last run). Replaced SSTs and manifests stay until
the garbage collector (`min_age`, default 300 s, run every 600 s) deletes them, and not while a
checkpoint references them. The compactor itself creates a checkpoint for every compaction
(`CompactorOptions::checkpoint_lifetime`, default 15 min). A WAL SST lives until GC.

Tried (`examples/erasure.rs`; marker `ZEBRAFISH-0090-ERASE-ME` in one node, 30 filler commits, text
replaced by a commit, `purge_history`, memtable flushed to L0, then every file under the database
directory scanned for the marker bytes; SSTs are uncompressed by default so a byte scan is valid; with
a compression codec it would not be and the check would need to decompress):

| run | settings | result |
|---|---|---|
| defaults (30 s) | SlateDB defaults | marker still in a WAL SST and in a compacted SST; the final manifest held a 15 min compactor checkpoint |
| aggressive auto | compactor poll 200 ms, `min_compaction_sources` 1, GC 300 ms `min_age` 0, default checkpoint | still present after 60 s, and copied into 3 SSTs; 140 files at close |
| forced merge | as above plus `Admin::submit_compaction` of every L0 view and sorted run into SR 0 | still present after 40 s: the 15 min checkpoint pinned the inputs |
| forced merge, short checkpoint | as forced merge plus `checkpoint_lifetime` 1 s | marker absent from every file 4.5 s after the submit (6.7 s into the run); 5 SSTs and 11 manifests left, none containing it |

So: the purge makes reads show `[erased]` at once, but the old bytes stay on the bucket. With defaults
they would stay at least about 15 min (checkpoint) plus up to a GC interval (10 min) with `min_age`
5 min; computed from the options, not waited out. It can be forced and verified, with these costs:
a full merge rewrites the whole tenant database (cost proportional to tenant size, not to the erased
text); the compactor and GC options must be set for every database; `slatedb::compactor::CompactionSpec`
and `Admin::submit_compaction` are public in 0.17 (I first believed they were private) but slate-orm
exposes nothing for it, and the scan to verify is ours. Any open `Following` replica holds a managed
checkpoint that pins the old SSTs for as long as it runs (read from source, not measured), so replicas
extend the erasure time. Per-tenant databases make the work bounded per tenant and let a deleted
tenant be removed outright (`Admin::delete_db`, not run). Not tried: erasure on the bucket (same logic,
but object deletion is a GC `DELETE`), and crypto-erasure through the vault, which would avoid the
rewrite (not evaluated).

**5.4 What replaces the semantic index and the per-tenant directory?**
- Semantic index (`ko_index::EmbeddingIndex`): `SlateVectorIndex`, a tenant-led table with a vector
  column and exact k-NN by cosine distance, computed by the planner over every vector of the tenant.
  Tested for correctness against brute force. Latency and recall at size were not measured (not
  determined); it is O(vectors) per query, no approximate index exists in slate-orm.
- Per-tenant directory (`ko_control::TenantRegistry`: tenants by id, slug, email domain): a
  `tenants` table with unique secondary indexes (slate-orm supports them, in-transaction) and
  grants per role. Not implemented here (not attempted); the mapping is direct. If "per-tenant
  directory" means the Omnigraph per-tenant graph directory: it becomes a database path prefix
  per tenant, as in 5.2.

**5.5 What is early or missing in slate-orm, and what would we own?** See section 6.

**5.6 Rough size and recommendation.** See section 8.

## 6. Early or missing in slate-orm for this use

- No history or versioning: our versions are rows, so every index carries every version and nothing
  prunes them; compaction of history is ours.
- Planner: a table never analyzed counts as empty, so the default plan is a table scan. We pass
  explicit index hints on every read; an `ANALYZE` strategy is missing.
- Full text: AND-only terms, no ranking, no phrase; ranking stays in our code (scan).
- Vectors: exact k-NN only, no approximate index.
- Schemas are Rust values at open time; no migrations seen. Domain types as tables would be a
  schema-change problem; we use one JSON body (same as ADR 0006).
- No forced compaction or erase-and-verify at the record layer; only SlateDB admin calls, and only
  for an `Admin` built outside slate-orm. `max_wal_flushes_before_l0_flush` has a minimum of 4096, so
  `l0_sst_size_bytes` is the only practical lever to flush to L0.
- Commit latency floor equals `flush_interval` (100 ms default) under durable writes.
- One writer per database; `WriterFenced` is terminal and a fenced writer cannot read.
- Fencing depends on conditional writes. Garage ignores them (silent split brain). The local
  filesystem store lacks `PutMode::Update` (slate-server falls back to a flock lease).
- Conflict handling is optimistic whole-transaction retry; hot rows (our counter, ref) collapse
  throughput to the retry rate. Retry policy default is 5 attempts, which fails under 32 writers (we
  used 200).
- SlateDB hangs when the object store refuses writes (documented by slate-orm; `with_commit_timeout`).
- Read-your-writes across processes needs freshness tokens that we did not implement.

What we would own: version-row model and its visibility rule, history pruning, per-tenant counters and
conflict avoidance, purge orchestration (merge, checkpoint lifetimes, GC, scan), writer assignment
and failover, replica freshness, analyze/hints, search ranking, vector scaling.

## 7. Dependency weight

- Crates added over the repository's root `Cargo.lock` (443 packages): the spike's own lock has 342
  packages; 105 names do not appear in the root lock, among them slate-kernel, slate-schema,
  slate-slatedb, slate-tuple, slatedb, slatedb-common, slatedb-txn-obj, object_store, foyer (cache),
  zstd, lz4, rust_decimal, io-uring, aws-lc-rs/aws-lc-sys (needs cmake), serde_yaml, figment, plus
  Windows/JNI targets not built on Linux.
- Build time, this VM, `CARGO_INCREMENTAL=0`: cold build of the dev profile about 608 s (measured
  earlier in this task, log not kept); release 4 m 44 s (284 s, log kept).
- `target/` size: dev 1.0 GB, release 0.86 GB, total 1.9 GB (root workspace `target/`: 5.7 GB).
- Disk free stayed above 23 GB; the 8 GB stop line was never near.

## 8. Recommendation

Adopt for part; do not adopt as the graph store.

Reasons against the graph store: (1) commits serialize per tenant (222/s at 32 writers, 25% retried
work, no gain from branches); (2) indexes carry all versions, so `nodes_by_type` is linear in history;
(3) erasure within a bound needs forced full-database merges, shortened checkpoints and a verified
scan, per database, and slate-orm gives no help; (4) fencing needs a bucket with conditional writes
and silently loses writes without one, which is our current Garage setup; (5) commit latency is the
flush interval. None of these is fatal alone; together a real backend is mostly our own machinery
on top of a KV store.

Reasons for the parts: the control plane (tenant registry and similar small, relational,
transactional tables with unique indexes and RBAC) is what slate-orm is built for and has none of the
history or erasure problems; the exact vector index is correct and simple for small tenants (its
scaling is not determined).

Rough size of a real graph backend, by extrapolation from this spike (an estimate, not measured):
about 4,000 to 6,000 lines of Rust and 8 to 12 engineer-weeks: the 1,900 lines here, plus history
pruning, a purge orchestrator with verification, writer assignment/lease and failover, replica
freshness tokens, schema versioning, a cost model for large tenants, an S3 conformance run on a
store with conditional writes, and operations tooling. The control-plane table set would be about
500 to 800 lines.

Open questions we could not answer: behaviour with real S3 conditional writes; slate-server failover
time; size effects above 40,000 items; cost of 10,000 open databases; erasure with a replica open;
vector search latency at scale.

## 9. Report format (AGENTS.md)

Files changed (all new): `backends/slate/Cargo.toml`, `Cargo.lock`, `src/{lib,schema,error,model,read,write,store,vector,commit_id}.rs`,
`tests/{conformance,differential,vector}.rs`, `examples/{common/mod,measure,erasure,concurrency,replica,shards,fencing}.rs`,
`docs/spikes/0090-slate-backend.md`. `scripts/adlc lane 0090 --owned-only` lists every file of mine as ok;
it fails only on `docs/LEDGER.md`, `docs/specs/0090-*.md`, `docs/specs/0091-*.md`, `work/items/0090.toml`,
`work/items/0091.toml`, which I did not touch. `scripts/adlc verify 0090 --no-cargo` fails for the same
reason (and a file of item 0089 under `backends/omnigraph/tests`).

Public API: `SlateGraph<S>` implementing `ko_store::Store` (`new`, `with_retry`, `counters`, `backend`,
`explain`), `GraphReader<K>` (read-only), `SlateVectorIndex<S>` (`new`, `upsert`, `remove`, `nearest`,
`len`), `SlateError`, `Counters`, re-exports `slate_kernel`, `slate_slatedb`.

Deviations from the spec: none known. New dependencies (own package only): slate-kernel, slate-slatedb,
slate-schema, slate-tuple (git, pinned), slatedb 0.17 (default features off), async-trait, bytes,
chrono, serde, serde_json, sha2, hex, thiserror 2, uuid, tokio; dev: ko-store (testkit), tempfile,
futures.

Test output tail (`cargo test --release`, in `backends/slate`): conformance 2 passed (25 cases each),
differential 1 passed, vector 1 passed; 4 tests passed, 0 failed. `cargo clippy --all-targets -- -D warnings`
and `cargo fmt` are clean.
