# Spike 0116: Postgres as the graph store, measured

Spec: `docs/specs/0116-postgres-graph-store-prototype.md`. Measured 2026-12-06 by worker0116. Prototype, driver, scripts and raw results:
`spikes/0116-pg-store/` (a standalone Cargo workspace, not part of the root workspace; `results/*.jsonl` are the raw lines every table below comes from,
`tables.py` turns them into the tables, `results/pass1/` is a first pass with an earlier query form, explained in "What broke"). No product code changed.
Question (ADR 0016, Decision 3): would a `Store` on Postgres reach the target (one tenant, 500,000 records, 50 saves per second stored within 60 s, reads
under 300 ms at the 95th percentile), and what would it cost to build for real?

## Summary, in plain words

**On writes: yes, with room to spare if the store may batch; just about, if it may not.** A save is about 5 engine commits (spike 0112), so 50 saves per second
is about 250 commits per second on one tenant. The prototype did, on a 4-core machine shared with two building agents, with the Postgres server and the
load generator on the same cores:

- **One writer:** 307 to 364 commits per second at 10 nodes per commit (p50 2 ms), 583 to 701 at one node, 64 to 70 at 100 nodes.
- **8 writers, retrying on `HeadMoved` as callers do:** 208 to 254 commits per second at 10 nodes (3 runs per size), p95 107 to 148 ms. That is the target to within
  about 20 percent, not above it. The trait forces this: with an expected head there is one winner per head, so every commit is serial on the branch, and the
  8 or 64 writers spend about 6 or 10 attempts per commit losing races.
- **64 writers, same path:** 95 to 188 commits per second, p95 1.1 to 2.1 s. More writers do not help; they make the tail worse.
- **Callers that do not pass an expected head, with group commit** (commits that queue while a transaction runs are written in the next one, each still its own
  commit): 414 to 522 commits per second at 8 writers, 544 to 712 at 64 writers, at 10 nodes per commit; 1,283 and 2,186 at one node. The target is met 1.6 to 2.8 times.
- **The size of the store did not matter for writes.** 10,000, 100,000 and 500,000 nodes stored are within the run-to-run spread (the spread is as large as any trend).
- **Stored within 60 s:** a commit is durable when the call returns, so there is no backlog between "acknowledged" and "stored" on the store side. The other costs of a
  save (model calls, the worker) are not part of this spike.

**On reads: yes for point and page reads, no for "everything of a type" and for `search_text` as built.** At 500,000 nodes: get a node p50 0.13 ms, p95 0.22 ms; the same
64 readers at once p95 8.6 ms (28,000 per second); a page of 50 of a type p50 0.6 ms; edges, history and reads at an old commit are the same as at the head (old commit
0.12 ms; there is no "first read of an old commit" or cold-handle cost). Listing all 50,000 Docs: 0.6 s for one reader (over 300 ms), 2.2 s p50 with 16 at once.
`search_text` (lexical overlap over every matching node, which is what the trait asks for) is 1.7 s p50 at 500,000 and 78 ms p50 / 1.1 s p95 at 100,000: not
acceptable and not tuned; a real implementation needs a different retrieval path (below).

**Erasure is cheap logically and not free physically.** Rewriting 600 old versions of 100 people's nodes took 0.03 to 0.07 s at 100,000 and at 500,000 nodes; 5,900 versions took 0.3 to 0.4 s.
But the old text stays in Postgres's heap pages after the rewrite, after a plain `VACUUM`, and in the WAL; only `VACUUM FULL` removed it from the data files
(measured by reading the server's files). Backups and replicas hold it for their retention.

**What it costs to build for real: about 18 to 22 engineer-weeks (my estimate, not measured)**, listed piece by piece below, plus the loss of "bucket-only"
for the graph and of the bucket's per-tenant isolation by prefix. The prototype store is 1,770 lines (`src/lib.rs`, as formatted) and passes all 25 conformance cases; the driver is 900 lines.

| | target | Postgres prototype (this spike) | bucket store (0092, 0109, 0112) |
|---|---|---|---|
| commits per second, one tenant | about 250 | 208 to 254 (8 writers, expected head); 414 to 712 (group commit); one writer 307 to 364 | about 1 to 3 per second on a loopback bucket at 500 to 100,000 items, 0.08 per second on R2 (0092, 0109) |
| saves per second, whole server | 50 | not measured (store alone) | 0.25 to 1.3 (0112, whole server) |
| 500,000 records | reached | reached (seeded in 67 to 75 s) | 997 reached; 100,000 not (0112) |
| read p95 under 300 ms | yes | get, page, edges, history, old commit: yes. List all of a type: no at 50,000 rows. Search: no | warm reads from the in-process image: yes at 100,000 (0092) |

## The design, in one page

**Tables** (`spikes/0116-pg-store/src/schema.sql`). Every table has `tenant uuid` first in its key, and every query has `tenant = $1`.

| table | key | what it holds |
|---|---|---|
| `graphs` | tenant | one row per tenant graph |
| `commits` | (tenant, seq), unique (tenant, id) | commit id (the same SHA-256 as `MemoryStore`), parents, meta (jsonb), `at`, depth, **lineage** (see below), changed node ids and edge ids, `redacted` |
| `branches` | (tenant, name) | head commit id, seq, line, depth and lineage of the head (copied here so a write needs one locked read) |
| `lines` | (tenant, line) | tip seq of each first-parent chain |
| `node_versions` | (tenant, node_id, seq) | one row per node per commit that wrote it: line, `deleted`, type, props (jsonb), labels, scopes, `tokens text[]` (search words) |
| `edge_versions` | (tenant, edge_id, seq) | the same for edges, with `from_id`, `to_id` |

Indexes: `node_versions (tenant, ty, node_id, seq) WHERE NOT deleted` (typed listing in id order), a GIN on `tokens` (search), `edge_versions` on (tenant, from_id, edge_id) and
(tenant, to_id, edge_id) (both `WHERE NOT deleted`).

**Reading at a commit.** Every commit gets a global increasing `seq` (a Postgres sequence). A *line* is a first-parent chain of commits; a commit extends its parent's
line if the parent is still the line's tip, else it starts a new line (a branch forked from an old commit, or two branches from one head). A commit stores its lineage:
the list of `(line, max seq)` segments of its first-parent history. A row is visible at a commit when `row.line` is in the lineage and `row.seq <= the max of that line`;
the state of an item at the commit is its newest visible version, and a deletion is a row with `deleted = true` (so a delete or a type change hides older rows of any type).
This is valid because the trait says a merge commit's changes are the diff from the target's old head: the first-parent chain is the whole state, and fast-forward,
forks from old commits and merges all work (seeded differential test against `MemoryStore`, below). A read is one lookup of the commit's lineage (cached by commit id, as
a commit never changes; for a branch ref, one indexed read of the branch row) and one query, e.g. `get_node`:
`WHERE tenant AND node_id AND line = ANY(lines) AND seq <= maxs[position(line)] ORDER BY seq DESC LIMIT 1`. Reading at an old commit therefore costs the same as at the head.
Typed listing, edges and search add `AND v.seq = (SELECT newest visible seq of this node)` to take only the current version of each item.

**Writing a commit** (one transaction, 7 to 9 round trips): (1) if an expected head was given, a plain read of the branch head, so a stale caller gets `HeadMoved` without
waiting for the lock; (2) `BEGIN`; `SELECT ... FROM branches ... FOR UPDATE` plus `nextval` (this row lock is the single writer per branch that `HeadMoved` makes part of the
contract); check expected head, `EmptyCommit`; (3) integrity, only if the commit puts edges or deletes nodes: one query for endpoints that are not in the commit, one for edges
at deleted nodes (reports the lowest edge id first, as `MemoryStore` does); (4) `UPDATE lines SET tip_seq` (if it matches, the commit extends the line); (5) `INSERT commits`;
(6) one `INSERT ... SELECT FROM unnest(...)` for the node rows and one for the edge rows; (7) `UPDATE branches`; `COMMIT`. The commit id is computed in Rust from the same canonical JSON as `MemoryStore`, so ids are equal across backends.

**Group commit** (`PgStore::with_group_commit(n)`, only for commits without an expected head). Callers queue their request per (tenant, branch); one spawned worker takes up to `n`
requests and writes them in one transaction under one branch lock, one after another (each its own commit with its own id and parent, the previous one), then answers each.
A request that fails the integrity check gets its own `DanglingEdge`; the others are written. With an expected head the contract is one winner per head, so those commits
cannot share a head and are not grouped. This is "where the trait allows": it needs no change to the trait.

**Erasure.** `purge_history(before, nodes, versions)`: load the tenant's commit graph, compute the descendants of `before` (kept) and the rest (older); fetch the version rows of
the named nodes; rewrite the props of every row written by an older commit (`Replacement::Props`, `Remove`, or the exact-version `VersionPurge`), recompute `tokens`, mark the
commits `redacted`, in one transaction. Idempotent (a second run reports 0). The cost is proportional to the rows rewritten, not to the graph.

**Other operations.** `merge`, `diff`, `log`, `commit_at`, branches, `graph_exists` as in the trait. `merge` and `diff` load whole snapshots into memory and reuse `ko_store::merge::three_way`
and `Snapshot::diff` (so they are linear in the graph; measured below). Beyond the trait, the prototype adds `nodes_by_type_page` (keyset paging) and `node_history`, which the spec asks to measure.

## Conformance

`cargo test` in `spikes/0116-pg-store` (gated on `KO_TEST_DATABASE_URL`, like `crates/control-pg`; each case gets a private schema, because the kit expects `make()` to return an empty store):

| | result |
|---|---|
| `ko_store::testkit` cases | **25 of 25 pass**, twice: plain, and with group commit on (batch 16). None failed, none not attempted. The memory store passes the same 25 in the same run. |
| Seeded differential test (`tests/differential.rs`) | passes: 400 random operations (commits with puts, deletes, edges, branch creation from branches and from old commits, merges) on `MemoryStore` and `PgStore`; every result equal, and every `get_node`, `edges_from`, `edges_to`, `nodes_by_type`, `search_text`, `log` and `branches` equal at every commit and branch after every 100 operations. Covers the lineage logic more than the kit does. |
| Test run | 3 tests passed (2 conformance, 1 differential); `cargo fmt`, `cargo clippy --all-targets -- -D warnings` clean |

Cases that pass: tenant_isolation, create_graph_and_root, commit_and_read, empty_commit_rejected, head_moved_rejected, dangling_edge_rejected,
commit_ids_deterministic_and_tenant_scoped, time_travel_and_commit_at, branch_lifecycle, diff_between_refs, merge_up_to_date_and_fast_forward, merge_disjoint_changes,
merge_fieldwise_props_and_label_sets, merge_conflict_reports_fields_and_writes_nothing, merge_with_resolutions, merge_delete_vs_modify_conflict,
merge_rejects_dangling_edge_and_writes_nothing, merge_base_is_nearest_common_ancestor, search_text_ranking, concurrent_commits_single_winner, typed_record_helpers,
commit_meta_roundtrip, props_and_fields_roundtrip, purge_history_rewrites_old_versions, purge_history_remove_leaves_tombstones.

One deliberate difference from `MemoryStore` that the kit does not test: `MemoryStore` rewrites only the snapshots of commits that are not `before` or its descendants, so a node whose
newest version predates `before` keeps its old text at `before` and at the head. The prototype rewrites the stored version row, so that text is gone at every commit, kept ones too.
That is probably what an erasure wants, but it is not what the contract text says; a real implementation has to decide and add a case.

## How it was measured

- **Machine.** 4 cores, 16 GB, Postgres 16.15 on 127.0.0.1:55432 with the server's settings as found (shared_buffers 128 MB, fsync on, synchronous_commit on, max_wal_size 1 GB, wal_level replica),
  database `ko_w116`. The load generator (release build, `spikes/0116-pg-store/target/release/bench`) runs on the same cores. Two other agents were building on the machine: the load average at
  the start of every row is in `results/*.jsonl` (`load_start`) and ranged from 1.1 to 24 (the high ones follow my own 64-connection runs). **Throughputs are relative; the repeats show the spread.**
- **Data.** Deterministic. Per block of ten nodes: one Doc, one Entity, eight Claims (a Claim has a 50-word statement, about 370 bytes of props, as in 0089), and the Doc `contains` four Claims
  (edges are 40 percent of the node count). Words come from a skewed vocabulary of 8,000. Seeded by the store's own `commit` in commits of 200 nodes (as 0089), one writer, with the GIN index in place.
  A clean wipe and seed before each size (so sizes are not inflated by earlier deletes); `ANALYZE` after.
- **Writes.** Each writer loops: build a commit of S nodes (`update`: new versions of S random existing nodes; `new`: S new Claims), commit with an expected head, and on `HeadMoved`
  retry at once with the `actual` head the error carries. "Time per commit" is from the first attempt to the success, retries included. 10 s per cell. Between cells the graph is reset to the seeded
  state (later commits and versions deleted, `VACUUM ANALYZE`), so every cell starts from the same data. The 8 and 64 writer cells with 10 nodes were run three times (ranges below).
- **Reads.** Closed loop for 8 s per op and reader count, random ids, pinned to the head commit unless the name says otherwise (`get_branch` reads at the branch ref, which adds a lookup);
  `list_all` is a fixed number of iterations (5 for one reader, 2 for 64; at 500,000 nodes 16 readers instead of 64, because each result holds 50,000 nodes in memory).
  `old` is the commit 50 commits before the seeded head, `older` the commit at 10 percent of the history.

## Seeding (bulk through `commit`, 200 nodes and 80 edges per commit)

| nodes | edges | commits | seconds | nodes per second | commit p50 / p95 ms |
|---|---|---|---|---|---|
| 10,000 | 4,000 | 50 | 1.0 | 9,727 | 14.1 / 19.5 |
| 100,000 | 40,000 | 500 | 12.5 | 8,005 | 14.5 / 36.7 |
| 500,000 | 200,000 | 2,500 | 66.8 (a second run: 64.7, 75.2) | 7,484 | 14.8 / 54.1 |

## Writes: commits per second, and time per commit p50 / p95 ms

Path "expected head + retry": what callers do today. 10 s cells.

| writers | nodes per commit | 10,000 nodes stored | 100,000 | 500,000 |
|---|---|---|---|---|
| 1 | 1 | 701 (1 / 2) | 581 (2 / 2) | 583 (2 / 2) |
| 1 | 10 | 364 (2 / 3) | 334 (2 / 3) | 307 (2 / 3) |
| 1 | 100 | 69 (9 / 11) | 70 (8 / 11) | 64 (9 / 12) |
| 8 | 1 | 372 (11 / 73) | 394 (9 / 74) | 261 (14 / 112) |
| 8 | 10 | 254 (15 / 110) | 254 (13 / 112) | 224 (15 / 136) |
| 8 | 100 | 67 (56 / 437) | 60 (34 / 601) | 39 (40 / 873) |
| 64 | 1 | 214 (186 / 977) | 247 (159 / 832) | 138 (287 / 1,475) |
| 64 | 10 | 156 (274 / 1,279) | 182 (220 / 1,145) | 95 (408 / 2,136) |
| 64 | 100 | 49 (888 / 3,766) | 42 (1,026 / 4,374) | 38 (1,139 / 4,671) |

Repeats of the key cells (commits per second, three runs; load at start in the raw rows, 2 to 11): 8 writers, 10 nodes: 208 to 254 at 10,000; 248 to 255 at 100,000; 224 to 250 at 500,000 (p95 107 to 148 ms).
64 writers, 10 nodes: 131 to 156; 180 to 188; 95 to 176 (p95 1.1 to 2.1 s; the 95 ran at load 7, the other two at 3 to 4). Attempts per commit over all such cells: 5.8 to 6.4 at 8 writers, 9.4 to 18.5 at 64.

Without an expected head, with group commit (`unconditional` in the raw rows). Time per commit includes waiting for the batch.

| writers | nodes per commit | 10,000 nodes stored | 100,000 | 500,000 |
|---|---|---|---|---|
| 8 | 1 | 1,212 (6 / 12) | 1,283 (6 / 8) | 784 (10 / 16) |
| 8 | 10 | 517 (12 / 17) | 522 (11 / 15) | 414 (16 / 24) |
| 8 | 100 | 85 (60 / 265) | 86 (53 / 273) | 75 (66 / 290) |
| 64 | 1 | 2,155 (28 / 41) | 2,186 (26 / 34) | 1,756 (30 / 59) |
| 64 | 10 | 647 (78 / 266) | 634 (79 / 295) | 544 (84 / 329) |
| 64 | 100 | 94 (676 / 1,032) | 84 (736 / 1,087) | 78 (859 / 1,019) |

Other cells, 10 nodes per commit (commits per second (p50 / p95 ms)):

| cell | 10,000 | 100,000 | 500,000 |
|---|---|---|---|
| 8 writers, no expected head, no group commit (row lock queue) | 374 (18 / 27) | 336 (18 / 24) | 331 (17 / 40) |
| 64 writers, no expected head, no group commit | 360 (120 / 523) | 349 (124 / 525) | 328 (123 / 593) |
| 8 writers, new nodes instead of updates, expected head + retry | 271 (14 / 106) | 258 (13 / 106) | 257 (15 / 106) |
| 64 writers, new nodes, group commit | 683 (65 / 260) | 640 (73 / 287) | 680 (66 / 269) |
| 8 writers, expected head, random wait up to 2 ms after a lost race | 148 (4 / 127) | 277 (3 / 5) | 251 (3 / 5) |
| 64 writers, same wait | 78 (473 / 2,689) | 169 (229 / 1,269) | 143 (261 / 1,489) |
| 1 writer, `synchronous_commit=off` (diagnostic: what the WAL flush costs) | 462 (2 / 2) | 457 (2 / 2) | 440 (2 / 2) |
| 8 writers, group commit, `synchronous_commit=off` (diagnostic) | 644 (9 / 13) | 592 (10 / 14) | 585 (9 / 13) |

What the writes show:

- A commit is about 2 ms with one writer here, of which about 0.6 ms is the WAL flush (on, 364 per second at 10,000 nodes; off, 462). A managed Postgres with a network disk or a synchronous replica pays more per commit, and the serial rate per branch is then about 1 / that
  (this is a guess about other setups, not a measurement). That is the reason group commit matters.
- The serial limit is the branch row lock held until the flush; a tenant with one `main` branch is one serial stream. Group commit raises it by sharing the flush, not by parallel writes to one branch.
- The random wait helps the tail at 8 writers (p95 3 to 5 ms in two of three sizes) without helping throughput; at 64 it is worse. The raw 10,000 row at 8 writers (p95 127 ms) was run at load 5; I did not find out why it differs from the other two.
- 100 nodes per commit is bound by the commit itself (about 15 ms, 6,000 to 9,000 node rows per second): JSON and token work in the client plus the GIN index. Not profiled.
- Node rows per second reach 3,800 to 9,400 at 100 nodes per commit and 5,200 to 7,100 at 10 with group commit, the same range as seeding (7,500 to 9,700): at that size the node-row cost, not the commit count, is what limits.

## Reads: p50 / p95 ms, "1 reader; 64 readers (rate)"

All pinned to a commit unless noted. Rows returned per op: 1 for gets, 50 for pages, 4 for edges.

| op | 10,000 nodes | 100,000 | 500,000 |
|---|---|---|---|
| get_node, head | 0.10 / 0.15; 0.7 / 7.3 (33,133 per s) | 0.13 / 0.20; 1.6 / 5.2 (30,480) | 0.13 / 0.22; 0.8 / 8.6 (28,390) |
| get_node, read at the branch ref | 0.20 / 0.31; 1.9 / 10.0 | 0.23 / 0.34; 3.4 / 8.9 | 0.22 / 0.35; 2.1 / 11.1 |
| get_node at an old commit (50 back) | 0.10 / 0.17; 0.7 / 7.5 | 0.12 / 0.20; 0.6 / 6.8 | 0.12 / 0.19; 0.8 / 7.9 |
| get_node at an older commit (10 percent of history) | 0.10 / 0.15; 0.7 / 7.6 | 0.12 / 0.19; 0.5 / 6.4 | 0.11 / 0.19; 0.7 / 7.6 |
| first page of a type (50 of the Docs) | 0.37 / 0.55; 4.4 / 30.9 (6,289) | 0.61 / 0.85; 5.6 / 24.5 (4,273) | 0.60 / 0.83; 4.6 / 29.4 (5,654) |
| page in the middle (after a random id) | 0.44 / 0.73; 5.4 / 34.5 | 0.71 / 0.93; 5.9 / 26.9 | 0.76 / 1.05; 10.9 / 30.7 |
| first page at the old commit | 0.68 / 1.19; 13.9 / 24.7 | 0.61 / 0.80; 4.6 / 27.7 | 0.56 / 0.79; 4.7 / 30.3 |
| **all** of a type (Docs: 1,000, 10,000, 50,000 rows) | 7.9 / 10.9; 184 / 416 | 94 / 103; 1,357 / 2,194 | 585 / 727; 2,248 / 3,610 (**16** readers) |
| all of a type at the old commit | 1.4 / 3.3; 41 / 139 | 90 / 92; 975 / 2,356 | 578 / 597; 2,508 / 3,586 (16 readers) |
| history of a node (50 versions max) | 0.11 / 0.18; 0.8 / 8.1 | 0.14 / 0.23; 0.7 / 7.6 | 0.13 / 0.21; 1.0 / 8.9 |
| edges_from a Doc | 0.12 / 0.19; 1.0 / 9.8 | 0.15 / 0.24; 0.8 / 8.1 | 0.14 / 0.23; 1.0 / 9.1 |
| log, 50 commits | 1.98 / 2.60; 14.7 / 131 | 2.62 / 3.17; 10.2 / 115 | 2.29 / 2.94; 13.5 / 127 |
| **search_text**, 3 words, limit 10 | 8.0 / 93; 164 / 1,895 | 78 / 1,121; 1,453 / 15,939 | **1,662 / 4,849; 8,991 / 38,209** |

What the reads show:

- Point reads, pages, edges and history do not grow with the size (10,000 to 500,000) and do not depend on how far back the commit is: the old-commit rows equal the head rows. Under 64 concurrent readers p95 is 5 to 11 ms (point) and 25 to 35 ms (pages). The 64 readers share 4 cores with the server.
- **Listing everything of a type is linear in the rows and is paid in decoding and transfer**: 0.0117 ms per row at 50,000 rows. The trait returns the whole `Vec<Node>`, so a large type cannot be under 300 ms; a paged method (added here as `nodes_by_type_page`, 0.6 ms for 50) is the fix, and it is a trait change.
- **`search_text` fails the target.** The trait ranks by word overlap over every matching node. With this skewed data a three-word query such as `w3 w40 w900` matches 34 percent of the nodes at 500,000 (170,000 rows; `EXPLAIN` showed a bitmap scan of 56,000 heap blocks, then one probe per row for "is this the newest version"), so the time is the candidate count, not the index. A smaller vocabulary skew would make it faster, real text is Zipf-like, and I did not try a stop-word cutoff, a top-k plan or Postgres full-text ranking. Treat the 100,000 and 500,000 numbers as "the naive version", not as what Postgres can do.
- A hot node (1,000 updates of one node, then reads): `get_node` p50 0.19 ms, history 0.5 to 0.6 ms, and a page of Claims that includes that node 12 to 14 ms p50 (against 0.8 ms normally). Reads of the head do cost more with a long history (versions are all kept); a real implementation wants a "current" table (below).
- `diff` of the commit 50 back against the head loads two whole snapshots: **2.3 s at 100,000 nodes and 10.4 s at 500,000** (14,000 entries); a merge of a side branch forked 50 commits back (one node changed) took **3.6 s and 16.1 s**. Linear in the graph, as `MemoryStore`'s is, but this is a network and decode cost, not memory. Not usable at size; both can be written in SQL from the commits' changed-node lists (below).

## Size on disk (clean load, MiB; the database also holds its own catalogs)

| nodes (edges) | node_versions heap | tokens GIN | primary key | type index | edge_versions + 3 indexes | commits + indexes | total of our relations | per 100,000 nodes |
|---|---|---|---|---|---|---|---|---|
| 10,000 (4,000) | 9.0 | 5.4 | 0.6 | 1.1 | 1.3 | 0.1 | 17.6 | 176 |
| 100,000 (40,000) | 90.4 | 22.5 | 5.6 | 11.1 | 12.3 | 0.9 | 143.0 | 143 |
| 500,000 (200,000) | 453.7 | 132.9 | 28.1 | 55.6 | 61.5 | 4.4 | 736.3 | 147 |

About **1.5 KB per node including its edges and all indexes** (at 500,000: 62 percent is the node heap, 18 percent the search index, 11 percent the other node indexes, 8 percent edges). The heap is 0.95 KB per node: 370 bytes of props, the `tokens` array and tuple overhead. Whole database 748 MiB at 500,000.
Each further version of a node costs about 0.9 KB more in the heap plus its index entries. For comparison, spike 0112 measured 1.8 MB of bucket per saved fact (80 objects) on the persistent store; those are not the same unit
(a saved fact there is about 5 engine commits and their manifests), so the ratio is not a measurement.

## Erasure and purge (100,000 and 500,000 nodes stored)

Setup: N target Claims each get 5 versions that hold a marker text, one commit then replaces the text (the erasure, at the boundary), one more commit follows, and `purge_history(before = boundary)` rewrites every older version
(the seeded version is rewritten too, so 6 per target). Then a second purge (idempotence), `VACUUM node_versions`. WAL is the WAL position difference across the purge, after a `CHECKPOINT`.

| nodes stored | targets | versions rewritten | commits redacted | purge | second purge | WAL | dead tuples until VACUUM | VACUUM |
|---|---|---|---|---|---|---|---|---|
| 100,000 | 100, `Props` | 600 | 105 | 0.055 s | 0.007 s (0 rewritten) | 11.0 MiB | 600 | 0.24 s |
| 100,000 | 100, `Remove` | 600 | 105 | 0.033 s | 0.007 s | 5.8 MiB | 6,601 (includes the earlier cells' deletes) | 0.23 s |
| 100,000 | 1,000, `Props` | 5,900 | 505 | 0.31 s | 0.044 s | 55.7 MiB | 6,501 | 0.57 s |
| 500,000 | 100, `Props` | 600 | 105 | 0.073 s | 0.016 s | 11.1 MiB | 600 | 0.085 s |
| 500,000 | 100, `Remove` | 600 | 105 | 0.057 s | 0.014 s | 7.4 MiB | 6,601 (as above) | 0.085 s |
| 500,000 | 1,000, `Props` | 5,900 | 905 | 0.40 s | 0.049 s | 104 MiB | 6,501 | 2.5 s |

The cost follows the rows rewritten (plus loading every commit of the tenant to find descendants: 2,500 at 500,000), not the size of the graph. The runs rewrite the seeded version of their targets too (up to 1,000 nodes), which the later cells do not read. After each purge the marker was in 0 rows when queried through SQL.
**Physically** (`erase_physical.sh`, `results/erase-physical.txt`, which reads the server's own files read-only, at 10,000 nodes, 20 targets):

| step | marker still in the data files? |
|---|---|
| after the purge, before `VACUUM` | yes: in the heap of `node_versions` (the old tuples are dead, not gone) and in the GIN index file (the token); also in a WAL segment |
| after `VACUUM node_versions` | still in the heap and in the GIN file (VACUUM frees the space for reuse; it does not overwrite it) |
| after `VACUUM FULL node_versions` | gone from every relation file of the database (0 files) |
| WAL after that | still in one WAL segment; segments are recycled, not erased, and `pg_wal`, archives, base backups and replicas keep it for their retention |

So the ADR 0014 promise ("the text is gone from storage by a stated period") needs, on Postgres, a `VACUUM FULL` or `pg_repack` of the version tables after the purge, a WAL and backup retention at or below the period, and a verification scan like `tests/purge_objects.rs` does for the bucket. The logical purge is much faster than the bucket's generation rewrite; the physical guarantee is
a new piece of operations work.

## Comparison with the bucket store (spikes 0089, 0092-after, 0109, 0112)

**What is and is not comparable.** This spike measures the store alone, over loopback TCP to a Postgres server, with a release-build client, synthetic commits and no model, policy, scope table or HTTP. 0092 is the store alone too (in-process, loopback Garage, debug
build of the store crate, engine at opt-level 2; items are nodes plus edges). 0109 is 500 items on R2 through the persistent store. **0112 is the whole server** (HTTP, jobs, a stub model, about 5 engine commits per saved fact), so its saves-per-second figure includes work this spike does not
do; the comparable number from 0112 is the commit cost it implies. All runs were on the same shared 4-core machine at loads of 1 to 24, so only large ratios mean anything. A network between the API and Postgres would add the round trips (7 to 9 per commit; 0.2 to 1 ms each is a guess, not a measurement).

| | bucket store | Postgres prototype |
|---|---|---|
| one commit of 10 items, warm handle | 334 ms (500 items), 361 (2,000), 503 (5,000), 579 (20,000), 1,010 (100,000), 215 to 713 requests; on R2 11.6 to 12.3 s at 500 items (0092, 0109) | 2 to 3 ms at 10,000, 100,000 and 500,000 nodes, one writer (p50 / p95) |
| commits per second on one tenant, one writer | about 1 to 3 on loopback, 0.08 on R2 (the inverse of the above) | 307 to 364 (10 nodes) |
| saves per second acknowledged, whole server | 0.25 to 1.3 at 1 to 8 writers, nothing in 20 s at 32 or more (0112) | not measured |
| backlog | 1,000 saves took 26 to 28 min to drain (0112) | none at the store: durable at return |
| time to load 100,000 items | 245 s after the 0092 fixes, 473 s before (0092, Garage) | 12.5 s for 100,000 nodes plus 40,000 edges; 66.8 s for 500,000 plus 200,000 |
| get_node, warm | 0.2 ms to 5,000 items, 1.7 ms at 20,000, 7.1 ms at 100,000 (0092, memory image, debug build) | 0.13 ms p50 at 100,000 and 500,000, p95 0.20 to 0.22 ms |
| first read after a commit, pinned | 0.4 ms to 31 ms (500 to 100,000 items) (0092) | same as any read |
| nodes_by_type(Doc) all, warm | 74 ms at 100,000 items (0092) | 94 ms p50 at 100,000 nodes (10,000 Docs) |
| edges_from, warm | 6.2 ms at 100,000 items (0092) | 0.15 ms |
| search_text, 3 words, warm | 59 ms at 100,000 items (0092) | 78 ms p50, 1.1 s p95 at 100,000; 1.7 s p50 at 500,000 |
| read at an old commit | first read 1.34 s once per handle, then 10 ms (100,000 items) (0092) | 0.12 ms, always |
| cold handle (new process, tenant evicted) | open 0.96 s, first read 2.2 s at 100,000 items (0092); 6.8 to 8.9 s on R2 at 500 items (0109) | none: no per-process state beyond the lineage cache |
| memory per open tenant | 256 MiB budget per tenant graph; 3.4 to 3.8 GB resident in one mixed 0112 run, cause not explained | none in the API process; Postgres cache is shared |
| disk | 1.8 MB and 80 objects per saved fact (0112) | 1.5 KB per node with edges and indexes |
| purge | rewrite and delete a bucket generation; fencing by conditional writes (unproven on Garage, proven on R2 at the S3 level in 0109) | rewrite rows in place (0.03 to 0.4 s); physical removal needs `VACUUM FULL` and WAL retention |
| merge / diff at size | the engine's | linear, loads whole snapshots: 3.6 s / 2.3 s at 100,000, 16.1 s / 10.4 s at 500,000 |

## What was lost, against the bucket store

- **Bucket-only deployment for the graph.** The persistent server in 0112 already runs Postgres for the control plane and the job queue, so a deployment that has the bucket also has Postgres; with this store the graph no longer needs the bucket. A deployment without Postgres is not possible for either. The bucket is still wanted for files (`ko-files`).
- **Per-tenant isolation by prefix.** A bucket prefix can carry its own IAM policy, key, region, lifecycle and delete (delete the prefix). Here a tenant is a value in a column of shared tables: a bug that forgets `tenant = $1` leaks across tenants (every query in the prototype has it; row-level security would be the second lock and was not built), a large tenant shares the buffer cache, WAL and vacuum with the rest,
  backing up or moving or deleting one tenant means filtering rows, and data residency is one database per region. Partitioning by tenant (below) restores deletion and per-tenant indexes but not per-tenant keys.
- **One serial stream per branch, hard.** In the bucket store this is also true; here it is a documented row lock, and group commit shares the flush. A tenant that needs parallel writers to one branch needs branches or a different model.
- **Append-only immutability.** Bucket objects are not rewritten except the pointer; a purge here updates rows in place and leaves dead tuples, WAL and index entries (see Erasure).
- **The engine's own features** (Lance tables, anything Omnigraph offers beyond the `Store` trait) are not used by the trait and are not reproduced; the prototype stores props as jsonb.
- **Gained, not measured:** no cold handle, no image cache to size, no per-process view of the head (which should remove the "commit not found" wedge of 0112, a handle that missed a commit; not tested), and no need for conditional writes to fence writers: the row lock is the fence. Decision 2 (read replicas) becomes "any process reads any commit".

## What a real implementation still needs (rough sizes: my estimates in engineer-weeks, not measured)

| piece | why | size |
|---|---|---|
| Production schema, migrations, tenant provisioning; **partition the version tables by tenant** (list or hash) | the GIN index here has no tenant column, so a search touches every tenant's rows; per-tenant indexes and `DROP PARTITION` for tenant deletion | 2 |
| A "current" table per branch head (id, type, props, newest seq) maintained by the commit | head reads and typed lists then do not depend on history length (a hot node cost 12 to 14 ms in a page); the version tables become history only | 2 |
| A retrieval path for `search_text`: ranked full text (tsvector, top-k, stop-word cutoff) or leave search to `ko-index` | the naive overlap plan is 1.7 s p50 at 500,000 | 2 to 3 |
| `merge`, `diff` and `purge` in SQL (recursive CTE for ancestors and descendants; diff from the commits' changed-node lists) | they load whole snapshots now: 16 s merge at 500,000 | 2 |
| Group commit hardened: worker lifecycle, back-pressure, fairness between tenants, metrics, a decision on whether callers with an expected head can share a batch (they cannot share a head) | 1.8 to 7 times the retry path's rate here | 1 |
| Trait additions: paged typed listing, node history, shared results, scope filtering pushed into the query (scopes are jsonb here, unindexed) | listing 50,000 rows through `Vec<Node>` cannot be under 300 ms; the API's `load_scopes` scan (ADR 0016) would become an index | 2 (touches `ko-graph` and callers) |
| Physical erasure: `VACUUM FULL` or `pg_repack` after a purge, WAL and backup retention policy tied to `KO_ERASURE_PURGE_DAYS`, a verification scan, the decision on kept commits (see Conformance) | the text survives in dead tuples and WAL | 2, plus operations |
| Operations: pool sizing and a pooler (64 writers used 70 of the server's 100 connections), read replicas, backup and point-in-time restore, HA and failover, residency by region (`TenantCtx` carries a region), statement timeouts, monitoring | none of it exists in the prototype | 3 to 4 |
| Wiring and tests: a server option, conformance in CI against a Postgres service, the differential test, a soak and crash test (kill during a commit, retry after success) | | 1 |
| Bulk import and export (`COPY`), history compaction policy | seeding through `commit` was 7,500 nodes per second | 1 |
| Row-level security as a second lock on `tenant` | defence in depth for the isolation lost above | 0.5 |

Total about 18 to 22 engineer-weeks, dominated by operations, search and the trait changes, not by the commit path (which is the prototype).

## What broke

- **Join plus `FOR UPDATE` lost the branch row under concurrency.** The first lock query joined `branches` to `commits`; under READ COMMITTED, a writer that waited for the lock saw the updated branch row but not the newly committed commit row, so it found nothing and answered `BranchNotFound` (conformance case `concurrent_commits_single_winner`). Fixed by keeping the head's lineage in the branch row itself (one locked read).
- **The kit expects a fresh store per `make()`** (one case reuses a tenant id across stores), so the conformance test creates a schema per case.
- **A quadratic query plan.** The first form of "newest visible version" was `NOT EXISTS (a newer visible row)`. For a page that contained a node with 1,000 versions the planner chose a merge anti-join and took 251 ms (500,000 filtered rows) against 33 ms for the form used in the final run (a correlated "newest visible row by seq desc limit 1" probe on the primary key). A first full pass of all measurements (`results/pass1/`, run at load 5 to 24) used the old form; I changed the query, re-ran the whole matrix and report only the second pass. Pass 1 numbers for writes and ordinary reads were close to the final ones; its hot-node page was 200 to 234 ms (final: 12 to 14 ms).
- **Machine noise.** Load average 1 to 24 from other agents and from my own 64-connection runs; the 1-writer cells ran at load 14 to 20 in the final pass (the loadavg lags behind the end of the 64-reader reads), so 1-writer rates may be understated. Repeat runs of the same cell differ by 10 to 40 percent (64 writers, 500,000 nodes: 95 and 165 to 176).
- A group commit worker is a spawned task per branch; a caller that drops its future after enqueuing is still written (acknowledged to nobody). Fine for a prototype; the real one needs an idempotency story for a client that retries a commit it did not see acknowledged (with an expected head the retry fails with `HeadMoved` and the caller must look at the log; without it the commit is written twice).

## What was not measured

- A real network between the client and Postgres, a managed Postgres, replication, failover, backup or restore, a second process writing (one bench process only), more than one tenant at a time (so no noisy-neighbour or cross-tenant leak test beyond the kit's `tenant_isolation`), the tenant-less GIN's cost with other tenants' rows.
- Reads and writes at the same time (every cell is reads or writes alone); readers under the 64-writer load; the write rate over minutes or hours (cells are 10 s; autovacuum, GIN pending-list flushes and WAL checkpoints over a long run are not seen: the GIN `fastupdate` list is the likely source of the p99 spikes of 200 to 400 ms in the group-commit rows, not confirmed).
- More than 500,000 nodes; history deeper than 2,500 commits on the seeded graph (a hot node was tried to 1,000 versions); many branches (the lineage arrays grow with each fork); merge or purge with many branches.
- The whole server on this store (no `ko-graph`, no API, no model, no scope table), so **no saves-per-second figure and no "stored within 60 s of the acknowledgement" figure for the product**: only commits per second and the fact that a commit is durable when it returns.
- Memory use of the client and of the server; WAL volume per commit (only per purge); disk behaviour other than fsync on this machine's virtual disk.
- `search_text` beyond the naive plan; an `old_list_all` at 64 readers at 500,000 (16 readers were used for both list-all rows there, because 64 results of 50,000 nodes would not fit in memory next to the other agents).
- Extrapolations in this report: the engineer-week sizes, the cost of a network round trip, the cost of other storage setups, and "the ratio" of disk per saved fact; each is marked where it appears.

## Files

- `spikes/0116-pg-store/` (standalone workspace; own `Cargo.lock`, committed; `target/` removed at the end): `src/lib.rs` (`PgStore`), `src/schema.sql`, `src/bin/bench.rs` (driver), `tests/conformance.rs`, `tests/differential.rs`,
  `run_stage.sh`, `run_all.sh`, `erase_physical.sh`, `tables.py`, `results/` (raw JSON lines; `pass1/` is the first pass).
- Rerun: create a database, `export KO_TEST_DATABASE_URL=postgres://ko@127.0.0.1:55432/<db>`, `cargo test` for the conformance and differential tests; `KO_BENCH_URL=<url> ./target/release/bench init`, `seed --to N`, then `./run_stage.sh N`.
- `docs/spikes/0116-postgres-graph-store.md` (this file).

## Cleanup (verified)

- Database `ko_w116` dropped (`DROP DATABASE`); the server's database list afterwards is `ko_e2e ko_test ko_v72 ko_v78 ko_w83 postgres template0 template1`, none of them touched. No `ko_t_*` test schemas were left (the tests drop theirs).
- `spikes/0116-pg-store/target` removed (that literal path only); the directory is 440 KB (sources, `Cargo.lock`, raw results). The root `Cargo.toml` and every other crate and `target/` are untouched.
- No process of mine is running (no `bench`, no test binary, no script, no connection to `ko_w116`). The server was never stopped, restarted or reconfigured (`CHECKPOINT`, `VACUUM`, `ANALYZE` and per-session `synchronous_commit` were the only server-level commands; the settings were read, not changed).
- Free disk at the end 26 GB (lowest seen during the run 20 GB, from other agents' use; the database peaked below 1 GB).
