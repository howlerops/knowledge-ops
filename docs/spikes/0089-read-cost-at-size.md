# Spike 0089: read cost on a bucket at realistic size

Spec: `docs/specs/0089-read-cost-at-size.md`. Measurement only: no product code was changed.
Files: `backends/omnigraph/tests/read_cost_at_size.rs`, `scripts/real/s3_size.sh`, this report.
Pinned engine: Omnigraph 0.17.2 at `c87de9c`; Garage v1.0.1.

## Answer in five lines

1. Up to the cache limit a read is free: at 500 items every repeated read is 0.2 to 1 ms and makes **0 S3 requests**.
2. The limit is **more than 2,000 Item rows (nodes + edges) in one commit**. The workspace crosses it on one more write
   (2,000 items read from memory; 2,010 items: every read goes to the bucket). `too_big` is then permanent for that handle, and it also
   turns off memory reads of small old commits.
3. Past the limit a read costs about **one S3 GET per commit ever made**, not per row: 76 GETs at 73 commits, 151 at 148, 551 at 548, and 276 at
   275 commits when the same 5,000 items were written in 20-item commits. The same read is repeated warm on the same handle and still pays it.
   A point read is ~0.2 s (5,000 items) to ~0.9 s (100,000) on a loopback Garage; the request count is what carries over to a real bucket.
4. At the product level that is a cliff: `GET /v1/files` goes from ~0 requests to ~1,500 at 5,000 items and ~11,000 at 100,000; one `ask`
   retrieval from ~0 to ~19,000 and ~139,000 requests (assumptions below, and a stated upper bound).
5. Recommendation: **do not leave it**. Raise the row limit as a stopgap, and add a compacted or indexed read path in the backend as the fix (details at the end). Neither was tried here.

## What was measured, and how

- **Size** is the item count of the final graph, nodes and edges together: 60% nodes (a Doc and an Entity per ten items, and four Claims; a Claim
  carries ~330 bytes of text and four small fields, about 370 bytes of JSON per item on average) and 40% `contains` edges Doc -> Claim.
  Sizes: 500, 2,000, 5,000, 20,000, 100,000. All five were reached on both backends; no size was stopped early.
- **Writes** through `OmnigraphStore::commit` on `main`: bulk commits of 200 items, then the last 50 commits are small ones (5 items at 500, 10 at the
  others), so "50 commits back" is a real, still-large commit. Loading took 17 s (500), 23 s (2,000), 35 s (5,000), 85 s (20,000), 473 s
  (100,000) on Garage; 3 s to 121 s on local disk. One extra run wrote 5,000 items as 275 commits of 20 (`-c20` logs) to see what commit count does.
- **Operations** (all through the public `Store` API of `OmnigraphStore`, at `Ref::Commit(head)` as a `View` reads, unless noted):
  `get_node` of one claim; `nodes_by_type` Doc (10% of items) and Claim (40%); `edges_from` a Doc (4 edges); `search_text` (3 words, limit 32), added because
  `ask` depends on it; the same at the commit 50 back; the first read after a new commit by the same handle; opening the tenant cold (`resolve(main)` on a fresh `OmnigraphStore`).
- **States.** Each state is a different path in `graph.rs`:
  - *head, first read, cold handle*: a fresh `OmnigraphStore`, so the tenant graph is opened and the commit image built (or not).
  - *head, repeat*: median of 3 on the same handle. 0 requests means served from the commit image in memory; many requests means
    the image was refused (`too_big`) and each call is an engine query on the branch's warm path.
  - *50 back, first read*: same handle after it served the head (an older commit is a separate scan, or an engine query); *50 back, repeat*; *50 back, cold handle*.
  - *after a new commit*: the handle writes 10 items, then reads the new commit (first read, then repeat).
- **S3 requests** are counted from Garage's own request log (`docker logs w89-garage`, lines `<peer> METHOD /bucket...`) before and after each call,
  by method, with a 250 ms settle outside the timed part. The numbers are exact counts of what the engine sent. A fresh Garage per size
  (container `w89-garage`, ports 39060-39063, removed after each size; data removed too). Free disk never fell below 23 GB.
- **Wall time** is `Instant` around the call. Read it with these caveats:
  - Loopback Garage on the same machine: a request is a few milliseconds here (76 GETs took ~200 ms, so the engine overlaps them). A real bucket
    has tens of milliseconds per request; use the request counts, not the wall times, to scale. `AGENTS.md` (spec 0086) quotes ~90 ms per request on Garage; that figure is used below only for an upper bound.
  - **Debug build**. The engine dependencies are compiled at opt-level 2 (the manifest says so), but `ko-store-omnigraph` itself is opt-level 0:
    JSON decoding, the image build and the `search_text` loop are slower than in release by an amount I did not measure. A release build was not made
    (a second many-GB target directory). Request counts do not depend on the build mode; CPU-bound times (the local-disk column, `search_text`) are pessimistic.
  - The machine was shared: other agents were compiling for much of the run (load average 5 to 12 on 4 cores). Individual wall times
    can be inflated by contention (the 100,000 `log` took 7.8 s, for instance); medians of 3 reduce but do not remove that.
- **Memory** is `VmRSS` of the test process before and after the reads of each handle (`RSS` lines in the logs). It is coarse: the process baseline is
  180 to 310 MB (engine, test data), and freed memory is not always returned to the OS (some deltas are negative). It is a rough upper-level signal, not a heap profile.

## Results on a bucket (Garage): wall time / S3 requests

Every cell: wall time of one call / requests Garage logged for it. `0` requests = served from memory.

### get_node

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 446 ms / 142 | 634 ms / 154 | 1045 ms / 200 | 1498 ms / 363 | 3086 ms / 1175 |
| head, repeat (warm) | 0.2 ms / 0 | 0.2 ms / 0 | 203 ms / 76 | 374 ms / 151 | 916 ms / 551 |
| 50 back, first read (handle warm at head) | 240 ms / 12 | 272 ms / 18 | 347 ms / 36 | 492 ms / 111 | 1356 ms / 517 |
| 50 back, repeat | 0.2 ms / 0 | 0.2 ms / 0 | 360 ms / 36 | 469 ms / 111 | 1090 ms / 515 |
| 50 back, cold handle | 590 ms / 98 | 737 ms / 110 | 1126 ms / 166 | 1642 ms / 331 | 2975 ms / 1149 |
| after a new commit, first read | 130 ms / 56 | 322 ms / 124 | 254 ms / 78 | 358 ms / 153 | 930 ms / 553 |
| after a new commit, repeat | 0.2 ms / 0 | 176 ms / 62 | 209 ms / 77 | 344 ms / 152 | 885 ms / 552 |

### nodes_by_type(Doc)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 445 ms / 142 | 619 ms / 154 | 937 ms / 273 | 1779 ms / 514 | 4084 ms / 1743 |
| head, repeat (warm) | 0.7 ms / 0 | 1.8 ms / 0 | 342 ms / 149 | 561 ms / 302 | 2546 ms / 1119 |
| 50 back, first read (handle warm at head) | 235 ms / 12 | 273 ms / 18 | 442 ms / 59 | 612 ms / 212 | 2519 ms / 1035 |
| 50 back, repeat | 0.4 ms / 0 | 1.0 ms / 0 | 401 ms / 59 | 651 ms / 212 | 2216 ms / 1033 |
| 50 back, cold handle | 586 ms / 98 | 738 ms / 110 | 1082 ms / 189 | 1766 ms / 432 | 5316 ms / 1671 |
| after a new commit, first read | 159 ms / 58 | 248 ms / 125 | 331 ms / 156 | 592 ms / 309 | 2068 ms / 1126 |
| after a new commit, repeat | 0.6 ms / 0 | 234 ms / 124 | 304 ms / 155 | 570 ms / 308 | 1934 ms / 1125 |

### nodes_by_type(Claim)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 446 ms / 142 | 555 ms / 154 | 1047 ms / 272 | 1684 ms / 510 | 4912 ms / 1722 |
| head, repeat (warm) | 1.1 ms / 0 | 4.5 ms / 0 | 388 ms / 148 | 695 ms / 298 | 3131 ms / 1098 |
| 50 back, first read (handle warm at head) | 240 ms / 12 | 272 ms / 18 | 446 ms / 58 | 789 ms / 208 | 2914 ms / 1012 |
| 50 back, repeat | 1.0 ms / 0 | 7.2 ms / 0 | 449 ms / 58 | 880 ms / 208 | 3072 ms / 1012 |
| 50 back, cold handle | 555 ms / 98 | 758 ms / 110 | 1246 ms / 188 | 1770 ms / 428 | 4682 ms / 1648 |
| after a new commit, first read | - | - | - | - | - |
| after a new commit, repeat | - | - | - | - | - |

### edges_from(doc)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 454 ms / 142 | 662 ms / 154 | 837 ms / 200 | 1264 ms / 363 | 2970 ms / 1175 |
| head, repeat (warm) | 0.2 ms / 0 | 0.7 ms / 0 | 228 ms / 76 | 248 ms / 151 | 795 ms / 551 |
| 50 back, first read (handle warm at head) | 243 ms / 12 | 248 ms / 18 | 369 ms / 36 | 439 ms / 111 | 900 ms / 517 |
| 50 back, repeat | 0.2 ms / 0 | 0.4 ms / 0 | 338 ms / 36 | 434 ms / 111 | 883 ms / 517 |
| 50 back, cold handle | 552 ms / 98 | 752 ms / 110 | 1041 ms / 166 | 1446 ms / 331 | 3218 ms / 1151 |
| after a new commit, first read | 170 ms / 60 | 231 ms / 67 | 259 ms / 82 | 394 ms / 157 | 848 ms / 557 |
| after a new commit, repeat | 0.3 ms / 0 | 166 ms / 66 | 229 ms / 81 | 345 ms / 156 | 812 ms / 556 |

### search_text(3 words, limit 32)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 443 ms / 142 | 617 ms / 154 | 875 ms / 199 | 1864 ms / 362 | 6016 ms / 1174 |
| head, repeat (warm) | 15 ms / 0 | 61 ms / 0 | 373 ms / 75 | 808 ms / 150 | 4610 ms / 550 |
| 50 back, first read (handle warm at head) | 244 ms / 12 | 288 ms / 18 | 531 ms / 33 | 968 ms / 108 | 4202 ms / 514 |
| 50 back, repeat | 7.2 ms / 0 | 44 ms / 0 | 423 ms / 33 | 874 ms / 108 | 3767 ms / 514 |
| 50 back, cold handle | 621 ms / 98 | 693 ms / 110 | 1181 ms / 163 | 2334 ms / 328 | 6546 ms / 1150 |
| after a new commit, first read | 178 ms / 62 | 227 ms / 68 | 380 ms / 83 | 1132 ms / 158 | 4731 ms / 558 |
| after a new commit, repeat | 21 ms / 0 | 269 ms / 67 | 402 ms / 82 | 935 ms / 157 | 4134 ms / 557 |

### Opening, log and writes (first row of each: cold handle / same handle)

| open tenant cold: resolve(main) | 307 ms / 88 | 388 ms / 94 | 574 ms / 111 | 654 ms / 187 | 1113 ms / 595 |
| log(main, 60) | 870 ms / 88 | 1104 ms / 94 | 1345 ms / 111 | 1793 ms / 187 | 7782 ms / 595 |
| commit of 10 items | 367 ms / 215 | 602 ms / 233 | 731 ms / 280 | 973 ms / 506 | 2403 ms / 1706 |

## Results on local disk: wall time (no request counts)

Same code, a temp directory instead of a bucket (page cache warm). The same cliff shows as time: with no network the point read is 28 ms at 5,000
and 366 ms at 100,000 (debug build), versus 0.0 ms below the limit.

### get_node

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 88 ms | 191 ms | 132 ms | 288 ms | 900 ms |
| head, repeat (warm) | 0.0 ms | 0.0 ms | 28 ms | 64 ms | 366 ms |
| 50 back, first read (handle warm at head) | 12 ms | 40 ms | 22 ms | 50 ms | 371 ms |
| 50 back, repeat | 0.0 ms | 0.0 ms | 21 ms | 56 ms | 401 ms |
| 50 back, cold handle | 65 ms | 103 ms | 136 ms | 275 ms | 1002 ms |
| after a new commit, first read | 51 ms | 60 ms | 40 ms | 69 ms | 360 ms |
| after a new commit, repeat | 0.0 ms | 17 ms | 35 ms | 68 ms | 344 ms |

### nodes_by_type(Doc)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 96 ms | 145 ms | 157 ms | 364 ms | 1370 ms |
| head, repeat (warm) | 0.3 ms | 1.0 ms | 66 ms | 133 ms | 804 ms |
| 50 back, first read (handle warm at head) | 10 ms | 39 ms | 46 ms | 118 ms | 564 ms |
| 50 back, repeat | 0.2 ms | 1.1 ms | 36 ms | 124 ms | 747 ms |
| 50 back, cold handle | 57 ms | 88 ms | 141 ms | 372 ms | 1267 ms |
| after a new commit, first read | 58 ms | 49 ms | 74 ms | 173 ms | 738 ms |
| after a new commit, repeat | 0.4 ms | 35 ms | 71 ms | 155 ms | 768 ms |

### nodes_by_type(Claim)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 78 ms | 146 ms | 171 ms | 411 ms | 1675 ms |
| head, repeat (warm) | 1.3 ms | 5.7 ms | 66 ms | 183 ms | 937 ms |
| 50 back, first read (handle warm at head) | 11 ms | 37 ms | 54 ms | 192 ms | 1156 ms |
| 50 back, repeat | 0.6 ms | 4.2 ms | 50 ms | 196 ms | 1098 ms |
| 50 back, cold handle | 50 ms | 104 ms | 138 ms | 410 ms | 1526 ms |
| after a new commit, first read | - | - | - | - | - |
| after a new commit, repeat | - | - | - | - | - |

### edges_from(doc)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 75 ms | 133 ms | 146 ms | 330 ms | 1080 ms |
| head, repeat (warm) | 0.0 ms | 0.2 ms | 43 ms | 78 ms | 483 ms |
| 50 back, first read (handle warm at head) | 9.5 ms | 28 ms | 29 ms | 88 ms | 528 ms |
| 50 back, repeat | 0.0 ms | 0.1 ms | 34 ms | 78 ms | 484 ms |
| 50 back, cold handle | 53 ms | 69 ms | 120 ms | 328 ms | 946 ms |
| after a new commit, first read | 45 ms | 29 ms | 57 ms | 110 ms | 403 ms |
| after a new commit, repeat | 0.0 ms | 23 ms | 54 ms | 88 ms | 456 ms |

### search_text(3 words, limit 32)

| case | 500 | 2000 | 5000 | 20000 | 100000 |
|---|---|---|---|---|---|
| head, first read, cold handle | 97 ms | 142 ms | 287 ms | 1348 ms | 4046 ms |
| head, repeat (warm) | 13 ms | 48 ms | 191 ms | 684 ms | 3747 ms |
| 50 back, first read (handle warm at head) | 16 ms | 75 ms | 176 ms | 748 ms | 3486 ms |
| 50 back, repeat | 5.8 ms | 34 ms | 164 ms | 712 ms | 3446 ms |
| 50 back, cold handle | 57 ms | 116 ms | 243 ms | 864 ms | 4114 ms |
| after a new commit, first read | 54 ms | 87 ms | 249 ms | 675 ms | 3628 ms |
| after a new commit, repeat | 20 ms | 88 ms | 198 ms | 643 ms | 3617 ms |

### Opening, log and writes (first row of each: cold handle / same handle)

| open tenant cold: resolve(main) | 48 ms | 44 ms | 61 ms | 110 ms | 382 ms |
| log(main, 60) | 49 ms | 44 ms | 64 ms | 109 ms | 357 ms |
| commit of 10 items | 82 ms | 71 ms | 106 ms | 150 ms | 604 ms |

## Where the cache limits bite

Limits in `src/graph.rs`: 2,000 Item rows or 4 MiB of body text per commit image; 16 images / 16 MiB per handle; 5,000 commit records / 16 MiB per index scan.

| size (items) | rows vs 2,000 | body bytes (measured JSON) vs 4 MiB | what the repeated head read does |
|---|---|---|---|
| 500 | 500, fits | 185 KB | memory: 0 requests, 0.2 to 1.1 ms |
| 2,000 | 2,000, fits (the test is `> 2000`) | 741 KB | memory: 0 requests, until the next write |
| 2,010 (after one 10-item commit) | over | | `too_big`: 62 to 124 requests per call, 170 to 270 ms, and it stays so for the handle |
| 5,000 | over | 1.85 MB | every call 75 to 149 requests, 0.2 to 0.4 s |
| 20,000 | over | 7.4 MB | 150 to 300 requests, 0.25 to 0.8 s |
| 100,000 | over | 37 MB | 550 to 1,100 requests, 0.8 to 4.6 s |

- The **row limit binds first**. At ~370 bytes per item the 4 MiB limit would allow ~11,000 items; it would only bind earlier if nodes carry long text (a Doc holding its extracted file text).
- The **cliff is a single write**: the 2,000-item run reads from memory, a 10-item commit later the same handle pays 62 to 124 requests per call. `too_big` is per handle and
  permanent; it also sends reads of small old commits to the engine (the 50-back rows at 5,000 and up).
- **What a read costs past the limit** (warm handle, repeated, loopback): 76 requests at 5,000 (73 commits), 151 at 20,000 (148 commits), 551 at 100,000 (548 commits)
  for `get_node` and `edges_from`; about twice that for a type listing; `search_text` the same as a point read plus O(N) CPU. 20-item bulk commits at 5,000
  items (275 commits) cost 276 requests per point read, against 76 for the same data in 200-item commits. **The cost follows the number of commits, not the number of rows.**
  My reading, not verified in the engine: each commit appends a data fragment, the backend never compacts (`grep compact src` finds nothing), and a query
  opens every fragment (one GET each), even a lookup by `@key`. `edges_from` filters on `from_id`, which has no index in `SCHEMA`.
- **A cold handle** (new process, or a purge) is worse: the first read costs about 2x to 2.6x the warm one (200 requests at 5,000; 363 at 20,000; 1,175 at 100,000, 3 s), and
  opening the tenant alone is 88, 94, 111, 187 and 595 requests (0.3 to 1.1 s); `log(main, 60)` costs the same requests but 0.9 s to 7.8 s.
- **Writes also get dearer with commit count**: a 10-item commit costs 215, 233, 280, 506 and 1,706 requests at the five sizes (0.4 s to 2.4 s).
- **First read after a commit, with the image working** (500 and 2,000 items): 56 to 124 requests and 130 to 320 ms, because the new commit's image is a full table scan again.
  So even below the limit every write is followed by one scan on the next read, and a tenant that is written continuously never sees the 0-request path.
- Not reached in these runs: the 5,000-record index scan limit (at most 548 commits here). Loading 100,000 items in 20-item commits would give 5,000 commits, right at it. Not run.

## What the product would pay (estimates by multiplication, not measured end to end)

Per-call costs are the warm medians above (point read = mean of `get_node` and `edges_from` at the head; list = `nodes_by_type(Doc)`; search = `search_text`), on a handle that has served the head already.
"after growth" repeats it for a handle that has already crossed the limit; it only differs at 2,000 items.

Assumptions about store calls (I read `crates/graph/src/view.rs`, `crates/answer/src/engine.rs` and `walk.rs`, and did not run `ask`):
- `GET /v1/files`: ~19 store calls (given). Modelled as 1 listing of Docs + 18 point or edge reads.
- One `ask` retrieval: `Engine::seeds` calls `view.search` per query (the question's queries plus its capitalised runs: **assumed 3**), each one `search_text` plus a `get_node` for every
  hit (up to `max_seeds * 4 = 32`). The walker then reads `edges_to(ABOUT)` for each non-claim seed and up to `max_expansions = 60` expansions, each five edge reads for a claim
  plus a `get_node` per neighbour. **Assumed 3 `search_text` + 250 point reads** (typical); the same arithmetic gives ~600 point reads if the walk uses all 60 expansions.
  Policy and scope reads, and the model call, are not counted. Calls are sequential in the code (`.await?` in a loop), so times add.

On the bucket (loopback Garage, debug build; requests are the portable figure):

| size | point read | `GET /v1/files` | one `ask` retrieval |
|---|---|---|---|
| 500 | 0.2 ms / 0 req | ~0 s / 0 req | ~0.1 s / 0 req |
| 2,000 | 0.4 ms / 0 req | ~0 s / 0 req | ~0.3 s / 0 req |
| 2,010 (crossed) | 171 ms / 64 req | 3.3 s / ~1,280 req | ~44 s / ~16,200 req |
| 5,000 | 215 ms / 76 req | 4.2 s / ~1,520 req | ~55 s / ~19,200 req |
| 20,000 | 311 ms / 151 req | 6.2 s / ~3,020 req | ~80 s / ~38,200 req |
| 100,000 | 856 ms / 551 req | 18 s / ~11,040 req | ~228 s / ~139,000 req |

On local disk (same arithmetic, no requests): `GET /v1/files` 0.0 s (500, 2,000), 0.7 s (5,000), 1.4 s (20,000), 8.4 s (100,000); one `ask` 0.0 to 0.2 s, 9.5 s, 19.8 s, 117 s. Most of the `ask` time there is
`search_text` and the debug build; both would shrink in release by an unmeasured factor.

For a real bucket the wall time lies between the loopback figure (the engine overlaps its GETs) and requests x RTT if they were serial: at 90 ms (the figure `AGENTS.md` gives), 1,520 requests is up to ~2 minutes for one file listing at 5,000 items.

## Memory held

- **By design** the caches are bounded: images at most 16 MiB of body text per handle (4 MiB each) plus map overhead of unknown size, the index scan at most 16 MiB, per tenant handle (up to `max_open_graphs` = 64 handles). Body text of the whole graph: 185 KB (500), 741 KB (2,000). Above 2,000 rows no image is held.
- **Measured RSS** (coarse, see caveats): handle opening and point reads add 0 to 15 MB up to 20,000 items (+10 MB at 100,000). A listing adds with its result: +55 MB for 10,000 Docs, +112 MB for 40,000 Claims (100,000 items).
  **`search_text` at 100,000 items added ~200 MB** (and +16 MB at 20,000): it builds a full `Snapshot` of every node on each call and keeps nothing; concurrent asks multiply it. RSS at 100,000 items reached 744 MB, from a ~310 MB baseline.
- Not measured: the engine's own caches (Lance session, Arrow buffers), which the backend does not bound.

## Recommendation

Do not leave it alone, unless tenants are certain to stay under ~2,000 items. The measurements show an abrupt cliff on the write that passes 2,000 rows, after which a page of files costs 1,300 to 11,000 requests and an `ask` 16,000 to 140,000.

1. **Short term, raise the limits.** `IMAGE_MAX_ROWS` to about 20,000 and the image and handle byte budgets with it. Evidence: the 20,000-item graph is 7.4 MB of body text, which fits the existing 16 MiB handle budget (one image per handle at that size), and an image removes the 0 to 4 s per call entirely.
   Costs to expect, from the runs: the first read after every commit rescans the table (363 requests, 1.5 s at 20,000 on loopback; ~1,700 requests, 5 s at 100,000, which is why 100,000 should stay out of reach of an image), and `search_text` stays O(N) per call. I did not run a raised limit; this is an inference.
2. **Fix, in the backend: stop the cost from following commit count and stop rescanning.** (a) Build the new commit's image from the previous one plus the commit's changed nodes and edges (`Commit.changed_nodes/changed_edges`), so a write costs a delta, not a scan. (b) Compact the tables (engine compaction, not used today) or find out why a lookup by `@key` opens every fragment; then
   point reads should stop growing with commits. (c) Give `search_text` an in-memory token index per image instead of rebuilding a `Snapshot` per call. None of these was tried: (b) in particular rests on my reading of a request count that is linear in commits, and a compaction run is the experiment to do next (rerun this test and compare GETs).
3. If only one thing is done: (1) is a constant change and moves the cliff 10x; (2a) removes the per-write rescan that makes even the cached path slow for a tenant that is being written to.

## Not measured, or not reliable

- Release-build timings; real S3 or R2 latency (Garage is on loopback); concurrent readers or writers; more than one tenant on a store.
- `ask` end to end, and `GET /v1/files` end to end: both are estimates from per-call numbers and my reading of the call sites.
- `edges_to`, `get_edge`, `diff`, `log(usize::MAX)` (used by sources and purge code), and a 5,000-plus commit history.
- Nodes that carry file text (would trip the 4 MiB limit first); labels and scopes; deletes and updates (only inserts here).
- Memory beyond RSS deltas; whether compaction would help (hypothesis only).
- The 2,000-item run sits exactly on the limit by construction; a real workspace also has system items (ontology, people, ledger-adjacent nodes) that move its crossing point below "2,000 of my items".

## Reproducing

    scripts/real/s3_size.sh 500 2000 5000 20000 100000      # Garage in Docker, one fresh container per size, logs in $OUT (default /tmp/w89/out)
    LOCAL=1 scripts/real/s3_size.sh 500 2000                # local disk
    TAG=-c20 KO_READ_COST_COMMIT_ITEMS=20 scripts/real/s3_size.sh 5000   # 20-item commits
    KO_READ_COST_SIZES=500 cargo test --test read_cost_at_size -- --nocapture   # by hand; without the variable the test prints one skip line

The script needs the image `dxflrs/garage:v1.0.1` only. Without `KO_READ_COST_SIZES` the test returns at once (one stderr line), so plain `cargo test` is unaffected.
