# Spike 0092 (after): reads at size, with the image cache and compaction

Spec: `docs/specs/0092-reads-that-do-not-grow-with-the-workspace.md`. Compares with `docs/spikes/0089-read-cost-at-size.md` (the "before").
Same test (`tests/read_cost_at_size.rs`, extended), same script (`scripts/real/s3_size.sh`), same sizes, same data (60% nodes, 40% edges, bulk commits of
200 items, then 50 small ones; 548 commits at 100,000 items), same engine (Omnigraph 0.17.2 at `c87de9c`) and Garage v1.0.1 on loopback.
Debug build of `ko-store-omnigraph` (engine at opt-level 2), shared machine: wall times are noisy, request counts are exact.
Default configuration: `cache_budget_bytes` = 256 MiB per open tenant graph, `compact_every_commits` = 100.

## Answer

1. A warm read makes **0 requests at every size**, up to 100,000 items (before: 76 to 1,119 requests per read past 2,000 items). A point read is 0.2 ms
   (500 to 5,000), 1.5 ms (20,000), 7 ms (100,000, debug build). Nothing cliffs at 2,000 rows any more; the limit is a byte budget.
2. **The first read after a commit makes 0 requests** (before: 56 to 1,126). A write remembers its rows; the next read derives the new commit's image from its
   parent. 0.4 ms (500) to 31 ms (100,000, debug) for a point read; the 10-item copy-and-apply is the cost.
3. `search_text` warm: 0.5 ms (500), 8 ms (20,000), 59 ms (100,000), 0 requests (before 191 ms / 75 requests at 5,000, 4.6 s / 550 at 100,000).
4. Reads at an old commit: first read 12 to 132 requests, once, then 0 (before: the same count on every call past 2,000 items).
5. **What did not improve**: a cold handle (new process, tenant evicted, purge) still reads the table and the commit index once, 142 to 672 requests (before 142 to 1,175),
   and the open alone is unchanged (88 to 593 requests) because the index branch cannot be compacted. A commit costs 215 to 731 requests (before 215 to 1,706): the engine's
   own write cost, flat, which this work does not touch. Compaction helps the writes and the cold read of `main`, not the open.

## What was built

All per `Graph` handle (so per tenant and per purge generation); `src/image.rs`, `src/graph.rs`; details in `backends/omnigraph/AGENTS.md` (section "Reads that do not grow with the workspace").

| cached | keyed by | bounded by | invalidated by |
|---|---|---|---|
| `Image`: every Item row of one commit + maps (nodes by type, edges by source, edges by target) | Omnigraph commit id (a commit never changes) | byte budget (estimate runs high), at most 16 images, LRU keeping branch heads last | nothing needs to; a purge makes a new `Graph`, so every cache is dropped. Tenants have their own handle: no entry is shared |
| text index (token -> sorted live node ids), inside the image | the image | counted in the budget; if it does not fit, `search_scan` over the image's nodes | carried forward edit by edit into derived images |
| deltas (rows replaced by each write, with the engine's parent commit) | Omnigraph commit id | 4,096 commits and budget/8 bytes | dropped when used up or evicted; a missing delta means a scan |
| commit records (`recs`, `og_to_ours`) | our commit id | not budgeted (about 1 KiB per commit), loaded by one index scan limited to budget/4 bytes and 100,000 records | append-only |

A single image over the budget is not held: `too_big` is sticky for the handle and reads go to the engine as in 0086 (no worse than before).

**Freshness rule (kept from 0086).** A read at a *branch* asks the engine for the head: two HEAD requests (`get_node @main`: 2 requests at every size above). A commit another process
made is unknown to the handle, so it is scanned, never answered from an older image. A read pinned to a commit id (what `View` does) asks nothing and is exact because the commit is immutable.
A write through a handle is visible to that handle's next read (pinned read after commit: 0 requests, 4 new rows found; tests in `tests/image_cache.rs`, `tests/read_cost.rs`).

**Compaction (experiment first, then shipped on `main` only).** The engine's `optimize_as` merges the fragments of `Item` and `Ledger`. Checked in `tests/compaction.rs`:
- Old snapshots read exactly as before (every commit of a 150-commit history compared before and after).
- The compaction commit is tagged `ko:<id of the commit it follows>`, so `head()` still maps to our id, the log shows no extra entry, branches and merge behave as before.
- The `ko/index` record of that commit is re-pointed to the compacted snapshot (`compacted: true`); reads at the head use the compacted tables.
- The purge afterwards finds and rewrites every version; no object under the tenant holds the erased text (the same scan as `purge_objects.rs`).
- Effect (150 commits, compaction every 50, simulated bucket): writes 512 -> 214 requests, cold first read 343 -> 196.
- Costs, none hidden: nothing is deleted (`cleanup` would destroy the old snapshots and the purge's reach), so the bucket gains one table copy per run until a purge deletes the generation; the table is
  rewritten whole each run (at 100,000 items, 5 runs during the load); `optimize` cannot compact `ko/index` or other branches, so a cold open still costs about one request per commit.
  It runs in the commit that crosses the line, under the writer lock; a failure is logged and the next commit retries. Erased text does not survive longer: the purge deletes the whole generation.
  `compact_every_commits = 0` turns it off.

## Before and after, Garage (wall time / S3 requests)

"Before" is 0089 (same sizes). "After" is this run. 0 requests means served from memory.

### get_node, head, warm (repeat on the same handle)

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| before | 0.2 ms / 0 | 0.2 ms / 0 | 203 ms / 76 | 374 ms / 151 | 916 ms / 551 |
| after | 0.2 ms / 0 | 0.2 ms / 0 | 0.2 ms / 0 | 1.7 ms / 0 | 7.1 ms / 0 |

### nodes_by_type(Doc) (10% of items), warm

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| before | 0.7 ms / 0 | 1.8 ms / 0 | 342 ms / 149 | 561 ms / 302 | 2546 ms / 1119 |
| after | 0.4 ms / 0 | 1.0 ms / 0 | 2.3 ms / 0 | 12 ms / 0 | 74 ms / 0 |

### edges_from(doc), warm

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| before | 0.2 ms / 0 | 0.7 ms / 0 | 228 ms / 76 | 248 ms / 151 | 795 ms / 551 |
| after | 0.2 ms / 0 | 0.3 ms / 0 | 0.2 ms / 0 | 1.4 ms / 0 | 6.2 ms / 0 |

### search_text(3 words, limit 32), warm

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| before | 15 ms / 0 | 61 ms / 0 | 373 ms / 75 | 808 ms / 150 | 4610 ms / 550 |
| after | 0.5 ms / 0 | 0.9 ms / 0 | 1.9 ms / 0 | 8.1 ms / 0 | 59 ms / 0 |

### First read after a commit (the handle wrote 10 items, then reads the new commit)

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| get_node, before | 130 ms / 56 | 322 ms / 124 | 254 ms / 78 | 358 ms / 153 | 930 ms / 553 |
| get_node, after (pinned to the commit) | 0.4 ms / 0 | 0.7 ms / 0 | 1.6 ms / 0 | 6.4 ms / 0 | 31 ms / 0 |
| get_node, after (branch ref: freshness probe) | 3.0 ms / 2 | 3.1 ms / 2 | 3.6 ms / 2 | 7.8 ms / 2 | 30 ms / 2 |
| search_text, before | 178 ms / 62 | 227 ms / 68 | 380 ms / 83 | 1132 ms / 158 | 4731 ms / 558 |
| search_text, after (pinned) | 1.3 ms / 0 | 2.3 ms / 0 | 4.7 ms / 0 | 17 ms / 0 | 244 ms / 0 |

### Reads at an old commit (50 commits back)

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| first read, same handle, before | 240 ms / 12 | 272 ms / 18 | 347 ms / 36 | 492 ms / 111 | 1356 ms / 517 |
| first read, same handle, after | 236 ms / 12 | 247 ms / 18 | 288 ms / 33 | 470 ms / 108 | 1340 ms / 132 |
| repeat, before | 0.2 ms / 0 | 0.2 ms / 0 | 360 ms / 36 | 469 ms / 111 | 1090 ms / 515 |
| repeat, after | 0.3 ms / 0 | 0.2 ms / 0 | 0.2 ms / 0 | 1.7 ms / 0 | 10 ms / 0 |
| search_text first read, after | 241 ms / 12 | 302 ms / 18 | 419 ms / 33 | 1171 ms / 108 | 5313 ms / 132 |
| cold handle, before | 590 ms / 98 | 737 ms / 110 | 1126 ms / 166 | 1642 ms / 331 | 2975 ms / 1149 |
| cold handle, after | 531 ms / 98 | 627 ms / 110 | 665 ms / 142 | 1089 ms / 295 | 2409 ms / 723 |

An old commit a handle did not derive is still one scan of that snapshot (its fragments), once; after that it is held. The 132 requests at 100,000 (before 517) are the compacted tables.

### Cold open, first read of a cold handle, writes

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| open tenant cold (resolve main), before | 307 ms / 88 | 388 ms / 94 | 574 ms / 111 | 654 ms / 187 | 1113 ms / 595 |
| open tenant cold, after | 320 ms / 88 | 314 ms / 94 | 423 ms / 111 | 565 ms / 189 | 960 ms / 593 |
| first read of a cold handle (get_node), before | 446 ms / 142 | 634 ms / 154 | 1045 ms / 200 | 1498 ms / 363 | 3086 ms / 1175 |
| first read of a cold handle, after | 393 ms / 142 | 458 ms / 154 | 558 ms / 186 | 1009 ms / 246 | 2168 ms / 672 |
| first search_text of a cold handle, after (builds the text index) | 456 ms / 142 | 545 ms / 154 | 782 ms / 186 | 1688 ms / 246 | 6263 ms / 672 |
| commit of 10 items (warm handle), before | 367 ms / 215 | 602 ms / 233 | 731 ms / 280 | 973 ms / 506 | 2403 ms / 1706 |
| commit of 10 items (warm handle), after | 334 ms / 215 | 361 ms / 233 | 503 ms / 280 | 579 ms / 313 | 1010 ms / 713 |
| load (all commits), before / after | | | | | 473 s / 245 s |

Opening is the one row that did not move: 88 to 593 requests are the index branch read, one per commit, and `optimize` does not reach that branch.
Commit cost is an engine cost that grows with the history; it fell from 1,706 to 713 requests at 100,000 (548 commits; compaction and a write that no longer rescans both contribute, I did not separate them), and it is still not flat. A cold `search_text` at 100,000 is mostly CPU
(debug build): 4 s more than the plain cold read.

## Local disk (wall time only; page cache warm)

| | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| get_node warm, before | 0.0 ms | 0.0 ms | 28 ms | 64 ms | 366 ms |
| get_node warm, after | 0.0 ms | 0.0 ms | 0.0 ms | 0.0 ms | 0.0 ms |
| nodes_by_type(Doc) warm, before | 0.3 ms | 1.0 ms | 66 ms | 133 ms | 804 ms |
| nodes_by_type(Doc) warm, after | 0.3 ms | 1.3 ms | 2.0 ms | 14 ms | 102 ms |
| search_text warm, before | 13 ms | 48 ms | 191 ms | 684 ms | 3747 ms |
| search_text warm, after | 0.3 ms | 0.8 ms | 1.8 ms | 6.0 ms | 45 ms |
| first read of a cold handle (get_node), before | 88 ms | 191 ms | 132 ms | 288 ms | 900 ms |
| first read of a cold handle, after | 87 ms | 88 ms | 131 ms | 284 ms | 1469 ms |
| first search_text of a cold handle, after | 118 ms | 155 ms | 353 ms | 978 ms | 4932 ms |
| open tenant cold, before / after | 48 / 41 ms | 44 / 49 ms | 61 / 48 ms | 110 / 88 ms | 382 / 354 ms |

The cold read on local disk at 100,000 is not better (the 0089 run was 900 ms; this one 1.5 s, on a loaded machine): there the cost is parsing the table, not requests. Do not read it as a regression
or an improvement without a quiet rerun.

## Memory

- Estimate of one image (`est_mb` in the logs, a deliberately high estimate), budget 256 MiB: 0 (500), 1 (2,000), 4 (5,000), 15 (20,000), 73 (100,000) MiB; with the text index 1, 2, 5, 21, 103 MiB.
  Two images (head and an old commit) at 100,000 with the index: 205 MiB, under the budget; a third would evict the old one. 16 images at most.
- Measured RSS (`VmRSS` of the test process, coarse): the first read of a fresh handle adds 0 (500) to 7 (5,000), 37 (20,000), 204 MB (100,000, about 2.8x the image estimate: the figure includes the
  engine's scan buffers and the allocator not returning pages, I did not separate them). Further reads add 0 to 13 MB; an old image adds 61 MB (20,000) and about 70 MB (100,000, with the text index).
  The process peaked at 992 MB at 100,000 items (baseline 520 MB with the loader's data in the process, so about 470 MB over baseline for two images, a text index and the engine). Local disk: the same.
- The worst case is the budget times `max_open_graphs` (64) = 16 GiB if every tenant holds a full budget; the default is meant for a handful of big tenants. Lower `cache_budget_bytes` for more tenants.
  The estimate is not the process's real use (see 2.8x above): size the budget from the RSS column, not from `est_mb`.

## Product estimates (recomputed, same method as 0089)

`GET /v1/files` = 1 listing of Docs + 18 point reads. One `ask` = 3 `search_text` + 250 point reads (typical; 0089 gave 600 if the walk uses all expansions). Warm medians from above, point read = mean of
`get_node` and `edges_from`. A View reads pinned to a commit, so warm calls ask nothing. Estimates by multiplication, not measured end to end.

Warm (handle already read the head):

| size | `GET /v1/files`, before | `GET /v1/files`, after | one `ask`, before | one `ask`, after |
|---|---|---|---|---|
| 500 | ~0 s / 0 req | 5 ms / 0 req | ~0.1 s / 0 | 64 ms / 0 |
| 2,000 | ~0 s / 0 | 6 ms / 0 | ~0.3 s / 0 | 65 ms / 0 |
| 5,000 | 4.2 s / ~1,520 req | 6 ms / 0 | ~55 s / ~19,200 | 56 ms / 0 |
| 20,000 | 6.2 s / ~3,020 | 40 ms / 0 | ~80 s / ~38,200 | 0.41 s / 0 |
| 100,000 | 18 s / ~11,040 | 0.19 s / 0 | ~228 s / ~139,000 | 1.8 s / 0 |

(The `ask` figure at small sizes is dominated by 250 point reads at 0.2 ms; unchanged in kind from before.) With branch-ref reads each store call adds the 2-HEAD freshness probe: `GET /v1/files` 19 calls = 38 requests,
an `ask` ~750 requests, the cost the 0086 freshness rule has always had; the product's `View` pins a commit, so one probe per request, not per call.

One-offs that remain (paid once per handle, not per call), Garage:

| size | cold handle, first read | + first `search_text` (text index) | open of a cold tenant | after a write: first read |
|---|---|---|---|---|
| 5,000 | 0.56 s / 186 req | 0.78 s / 186 | 0.42 s / 111 | 0 req |
| 20,000 | 1.0 s / 246 | 1.7 s / 246 | 0.57 s / 189 | 0 req |
| 100,000 | 2.2 s / 672 | 6.3 s / 672 | 0.96 s / 593 | 0 req |

At 90 ms per request (the figure in `AGENTS.md`), the 672 requests of a cold 100,000-item handle are up to a minute if they were serial; the engine overlaps them (2.2 s on loopback), so a real bucket falls between.
A server that evicts or restarts handles often pays that cost often.

## What is still slow, and whose it is

| what | size 100,000 | whose |
|---|---|---|
| Cold handle: table scan + index scan | 672 requests, 2.2 s (6 s with `search_text`) | **this crate**. The table part shrinks with compaction; the index part is one request per commit (`ko/index` has a fragment per commit and `optimize` does not reach it). Fix: have the engine compact non-main branches, or keep our commit index in a single object we rewrite (a design change, needs its own spec and a purge check) |
| Open of a cold tenant (resolve main) | 593 requests | same: `ko/index` |
| A commit | 215 to 731 requests (flat engine cost, grows with commits) | **the engine** (manifest and fragment bookkeeping per write); compaction halves it at 548 commits |
| Old commit on a handle that did not derive it | one scan: 12 to 132 requests, up to 1.4 s | this crate: acceptable (once per commit per handle); could derive from a held descendant |
| The purge at size | not measured here; `raw_items` of a big tenant uses point queries per commit when the image is over the budget | this crate (0086/0087 purge); unchanged |
| Cold `search_text` CPU at 100,000 | 4 s over the plain cold read (debug build) | this crate: the text index is built on first use; a release build is expected to be much faster, not measured |
| Parsing a bucket listing / manifest CPU | visible in the local-disk cold read (1.5 s) | the engine |
| Memory: `recs` not budgeted; budget x `max_open_graphs` can be large | about 1 KiB per commit | this crate; stated above |
| Another process's commit is a scan, not a delta | by design (it is unknown to this handle) | accepted: freshness first |

Callers: nothing in `crates/**` has to change; the store's public API and its semantics are unchanged (`tests/conformance.rs` untouched). A caller that wants a bound on cache memory sets
`OmnigraphConfig::cache_budget_bytes`; a server could call `OmnigraphStore::compact` from a job instead of relying on the 100-commit rule.

## Reproducing

    scripts/real/s3_size.sh 500 2000 5000 20000 100000      # Garage in Docker (GARAGE_CONTAINER, S3_BASE_PORT choose name and ports), logs in $OUT
    LOCAL=1 scripts/real/s3_size.sh 500 2000                # local disk
    KO_READ_COST_COMPACT_EVERY=0 scripts/real/s3_size.sh 5000   # same run without compaction

## Not measured

Release-build timings; real S3/R2 latency; concurrent readers or writers; many tenants at once on one process; `ask` and `GET /v1/files` end to end; a history of more than 5,000 commits (the index scan limit);
the purge at 100,000 items; a quiet-machine rerun of the local-disk cold rows.
