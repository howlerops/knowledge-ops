# Spike 0115: the floor of the bucket store's cost per save

Worker: worker0115. Machine: shared 4-core sandbox, simulated bucket (`SimulatedBucket`) that
counts requests. All request, object and byte counts below are from my own runs of
`backends/omnigraph/tests/write_cost.rs` (raw outputs were kept in the scratchpad; the test
prints `ROW`, `AVG`, `LAT`, `GROUP`, `RECORDS` and `RESTART` lines). Anything computed from
those counts is marked **(computed)**; anything not measured is marked **(not measured)**.
**Wall times on this shared 4-core machine do not carry over to a real bucket or a real
server; only request counts and the shape of the cost do.**

## The answer

Without replacing the store, a commit can go from **56 to 25 requests** when it is fresh
(just after a compaction), and from **108 to 78 on average** over a 100-commit compaction
cycle, with three changes (hold the writer epoch, skip the head probe, write the index row
in the next commit instead of in a second engine commit). Changing the compaction cadence
from every 100 commits to every 25 lowers the average further, to **43 with the changes and
73 without them**. That is about 2.5 times fewer requests per commit than the unchanged store
at its default cadence. It is not enough on its own: at 15 ms per request a commit still takes
about 0.65 s serial **(computed)**, and 50 saves per second at about 5 commits per save needs
250 commits per second.

The target (50 saves per second stored within 60 s, one tenant) is reachable **only with group
commit**, and then at every latency I computed. With the reductions and a 25-commit cadence
(43 requests per commit), one commit has to carry about **3 saves at 0.3 ms, about 160 at
15 ms, about 540 at 50 ms** if each group still costs 5 store commits **(computed)**; about 1,
32 and 107 if a group costs one store commit **(computed)**. Group size costs almost nothing
in requests: a commit of 4,000 nodes costs 37 requests against 29 for one node (combined store,
fresh; measured).

Two caveats that matter more than the table: (1) my per-commit numbers do not reproduce spike
0112's 1,235 requests per saved fact (see "Per saved fact"): the commit accounts for about
40% of it by my counts, and I did not measure the rest; (2) I did not run two real processes,
so the risks of the reductions across processes are read from the engine's documentation and
code, not tested.

## Breakdown of one commit (unchanged store)

10 nodes plus one edge, fresh, history 100 (history 1,000 and 5,000: identical except 57 at
5,000). 56 requests, 15 objects written, 434 KB.

| By kind | HEAD | GET | PUT | LIST | CPUT | total |
|---|---|---|---|---|---|---|
| requests | 23 | 15 | 10 | 3 | 5 | 56 |

| By purpose (area) | requests | what they are |
|---|---|---|
| Item table | 7 | table manifest GET, id probe GET, data PUT, txn PUT, version CPUT, 2 verify HEADs |
| Ledger table | 7 | same 7 |
| Index table (on `ko/index`) | 7 | same 7 |
| main manifest | 12 | 6 version-probe HEADs, 1 LIST, 2 PUT, 1 CPUT for the publish; plus 2 reads in the index phase |
| branch ref `ko/index` | 14 | 7 HEAD plus 7 GET of the branch ref, from opening a sibling coordinator per write |
| `ko/index` manifest | 9 | version probes and publish of the index branch |

By phase: the data commit (Item and Ledger on `main`) is 24 requests; the index commit (one
Index row on `ko/index`) is 32. So **57% of a commit's requests are the second engine commit**.

Why two engine commits: the Index row stores `og`, the engine's graph-commit id, which exists
only after the data commit publishes (`write_commit` in `src/lib.rs`: `Graph::write`, then
`Graph::index`), and one engine load targets one branch. The engine allows a one-commit design
only if the index row goes with the next load (my "oneshot" below) or the record lives in a
table of `main` (a schema change, not prototyped).

### Cost over the compaction cycle (10-node commit, history 100 / 1,000 / 5,000)

| state | requests | note |
|---|---|---|
| fresh (just compacted) | 56 / 56 / 57 | flat in history and in nodes (10 vs 100 nodes: 56 vs 57) |
| late (about 97 fragments since compaction) | 152 / 152 / 152 | keyed writes probe each uncovered Item fragment, one GET each; grows about 1 per commit |
| the compacting commit (every 100th) | 436 / 462 / 464 | +284 to +312; bytes 1.3 / 2.9 / 8.9 MB (tables are rewritten whole) |

Average over whole cycles, history 1,000, 10-node commits, unchanged store:

| compaction every | requests per commit | max | bytes per commit |
|---|---|---|---|
| 100 (default) | 107.7 | 464 | 743 KB |
| 50 | 83.8 | 314 | 856 KB |
| 25 | 73.5 | 235 | 879 KB |
| 10 | 72.7 | 190 | 1,039 KB |
| 5 | 81.4 | 175 | 933 KB |

The cadence is a configuration lever (`compact_every_commits`), not a code change: 25 is the
best trade I measured (-32% requests, +18% bytes).

## The reductions, one at a time

Prototype in `docs/spikes/0115-prototype.patch` (against commit 3a968f9, the tree I found;
flags are read from `KO_PROTO`, all off by default). Numbers: 10-node commit, history 100.

| store | fresh | late | compacting | objects (fresh) | bytes (fresh) | existing tests |
|---|---|---|---|---|---|---|
| unchanged | 56 | 152 | 436 | 15 | 434 KB | pass |
| `claim` (hold the writer epoch) | 50 | 146 | 422 | 15 | 435 KB | all pass |
| `headcache` alone | 54 | 150 | 434 | 15 | 434 KB | all pass |
| `claim` + `headcache` | 50 | 146 | 422 | 15 | 434 KB | all pass (headcache adds nothing once claim is on) |
| `oneshot` | 32 | 127 | 495 | 12 | 365 KB | two fail, expected (below) |
| `claim` + `headcache` + `oneshot` | **25** | **121** | 481 | 12 | 365 KB | same two |
| plus `onetable` (floor experiment, not a valid store) | 18 | 114 | 360 | 9 | 261 KB | not run as a store |

Across history (combined store): fresh 25 at 100, 1,000 and 5,000; late 121; compacting
481 / 519 / 522; fresh bytes 365 / 407 / 855 KB; compacting bytes 0.8 / 2.8 / 10.3 MB.

### claim: hold the writer epoch (-6 requests)

`Omnigraph::claim_branch_writer_as("main", ..)` in `Graph::create` and `Graph::open`. A
process holding the epoch for its bound branch does not probe the head on reads, on
`resolve_snapshot`, or on a write's open and revalidation (engine docs `docs/dev/writes.md`,
"Writer epoch"). Saves 6 HEADs. It does not cover `ko/index`, a non-bound branch: every write
to it opens a sibling coordinator (`open_sibling`, `graph_coordinator.rs`), which is the 14
branch-ref requests. Only the index commit's removal (oneshot) gets rid of them.
Risk: another process that claims takes over and fences this one (`WriterFenced` on publish;
a safer failure than silent interleaving), and a holder serves reads from its installed
snapshot, so it does not notice another process's commits: a read replica must not claim.
**Real two-process fencing was not measured**: the registry is process-wide, so my in-process
two-store test did not show it.

### headcache: no head re-read when the lock is held (-2, and 0 on top of claim)

`head_held` returns the head from the `heads` hint and the `og_to_ours` cache with no request.
Valid only under the writer lock and an epoch, which is why it is redundant after claim.
Risk: stale head if another process wrote; same exclusion as claim.

### oneshot: one engine commit per store commit on `main` (-25 requests, the big one)

The Index row of commit N is written in the same load as commit N+1's data (`write_with_index`,
`pending_index`), instead of in a second commit on `ko/index`. Lookup falls back to the Ledger
row for the head (`rec_on_main`). Removes the index phase: 32 requests, the 14 branch-ref
reads and the second manifest publish. It changes fresh from 50 to 25 on top of claim.

What it costs and risks:
- The head's index row trails by one commit; covered by the Ledger-row fallback. After a
  restart the first commit writes the head's row (first commit 146 vs 187 baseline, second 55
  vs 86, but opening the tenant costs more: 97 vs 67 requests, because the Index table on
  `main` is read **(measured, 30-commit tenant)**).
- It removes spec 0113's crash window between the two engine commits by construction (there
  is only one). The repair code stays needed for branches, which keep the old two-commit path.
- The compacting commit is dearer (481 vs 436 at history 100; 522 vs 464 at 5,000, 10.3 vs 8.9
  MB) because the Index table now lives on `main` and is compacted with the rest. Average over
  a cycle still falls (77.6 vs 107.7).
- **What broke:** under oneshot, `tests/recovery.rs::lost_index_row_is_rebuilt_on_open` fails.
  It asserts the head's row exists on `ko/index`; under oneshot the crash it simulates cannot
  happen, so the premise has to change, not the store. My own
  `table_numbers_are_as_assumed` also asserts two phases and fails by design. A first version
  broke 11 more tests (`purge.rs` 6, `purge_objects.rs` 4, `restart`) with `CommitNotFound`,
  because a merge fast-forward did not carry the previous head's pending row; fixed in the
  prototype (`write_with_index` in the fast-forward path). Purge and `all_recs` had to read
  the main Index table (`recs_on_main`).

### What the engine prevents

- **Per-table cost of 7** (GET manifest, GET exact-id probe, PUT data, PUT txn, CPUT version,
  HEAD version, HEAD data). The last two HEADs are the engine verifying its own writes
  (`verify_committed_objects`, `table_store.rs` near line 1397, calling
  `collector::verify_staged_objects`). Cannot be removed without editing the engine, which I
  did not do.
- **The publish** to the graph `__manifest` costs 4 (LIST, PUT data, PUT txn, CPUT).
- **Item fragment probes** (the late-cycle growth): keyed writes probe every fragment not
  covered by an id BTREE. An id index would flatten this; I did not prototype it (the engine's
  `optimize` already includes index links), so the lever I can show is the compaction cadence.
- **Fewer tables per commit** needs the commit record to be an Item row (schema change). The
  `onetable` experiment (Item only, no Ledger row, no Index row, so it keeps no record of the
  commit) measures what that would be worth: **18 requests fresh** (9 objects, 261 KB), 114
  late, 69 average at cycle 100, **31 at cycle 10**. It is a floor, not a design.

## The floor

Combined store (claim + headcache + oneshot), 10-node commits, history 1,000, averaged over
two whole cycles:

| compaction every | requests per commit | max | objects | bytes per commit |
|---|---|---|---|---|
| 100 | 77.6 | 521 | 12.3 | 494 KB |
| 50 | 53.6 | 321 | 12.7 | 525 KB |
| 25 | **43.1** | 217 | 13.3 | 551 KB |
| 10 | 41.7 | 157 | 15.3 | 723 KB |
| 5 | 49.2 | 137 | 18.6 | 829 KB |

`onetable` floor (not a valid store): 69.3 / 45.0 / 33.9 / 30.7 / 35.4 at the same cadences.
Fresh commit: 25 (combined), 18 (onetable). The structure of the 25: 3 tables x 7 + manifest
publish 4.

### Size: does it grow with history or records?

- **Requests: no**, after the reductions and before. Flat from 100 to 5,000 commits (fresh 25 at
  all three; baseline 56 / 56 / 57). 100 commits of 50 nodes (5,000 nodes) gave the same
  request counts as 100 commits of 1 node.
- **Bytes: yes.** Bytes per fresh commit grow with history (combined 365 KB to 855 KB from 100
  to 5,000 commits; baseline 434 KB to 1.57 MB), mostly Index table and manifest rewrites, and
  the compacting commit rewrites tables whole (10.3 MB at 5,000). I did not measure beyond
  5,000; **extrapolating, bytes grow about linearly with history (not measured)**. The first
  1-node commit in each run costs more (31 / 33 / 53 requests combined at 100 / 1,000 /
  5,000, baseline 60 / 62 / 75): not understood, not investigated.
- **Group size: almost free.** Fresh requests, baseline / combined, for one commit of N nodes:
  1: 60/29; 10: 62/31; 100: 64/33; 1,000: 66/35; 4,000: 68/37 (4,000 nodes = 931 KB
  baseline, 749 KB combined). The engine limits keyed input to 8,192 rows per table per load.

## Time and parallelism

Serial time of one commit = requests x latency **(computed)**. For the combined store at
cadence 25 (43 requests average), baseline at cadence 100 (108), and the combined fresh
commit (25):

| per request | baseline avg 108 | combined avg 43 | combined fresh 25 |
|---|---|---|---|
| 0.3 ms | 32 ms | 13 ms | 7.5 ms |
| 15 ms | 1.6 s | 0.65 s | 0.38 s |
| 50 ms | 5.4 s | 2.2 s | 1.25 s |

Spike 0109's 11.6 to 12.3 s for 10 items on R2 matches about 215 requests at about 55 ms each
**(computed, an estimate)**, so the 50 ms column is the R2-like one.

Which requests could run in parallel: the 7 requests of each table's write are mostly a chain
(GET manifest, GET probe, PUT data, PUT txn, CPUT, then 2 HEADs; the two HEADs can overlap),
but the three tables' chains are independent, and the 6 version-probe HEADs of a publish can
overlap. A blocking-sleep probe (`how_many_requests_wait_for_each_other`: each request
blocks its thread for 2 and 5 ms; tasks polled together by one task still wait in turn, so
this is a bound, not the engine's best case; fresh-ish 10-node commits at history 4):

| store | requests in the commit | requests waiting in sequence (slope) |
|---|---|---|
| unchanged | 69 | 59.1 |
| combined | 38 | 23.1 |

So the engine already overlaps few requests (the unchanged store is about 86% serial), and the
combined store waits for about 23 of 38. Structurally at least 12 sequential hops remain
**(computed from the chain above)**. If parallelism helps on a real bucket, the combined
fresh commit costs 23 request latencies, not 25; the saving is small and I do not count on it.

## Commits per second and group size for 50 saves per second

One tenant has one writer lock, so commits are serial: capacity = 1 / (requests x latency)
**(computed)**. A save costs c store commits if it is alone; a group of G saves costs c commits
in total if group commit coalesces fully (spike 0110 measured 18 commits for 40 coalesced saves,
and 9 commits per fact alone, so c between about 0.5 and 9 per save depending on how well
packs coalesce; I use c = 5 from 0112 and c = 1 as the best case). Needed: G >= 50 x c x R x L,
with R requests per commit.

Commits per second one tenant can reach:

| per request | baseline R=108 | combined R=78 (cadence 100) | combined R=43 (cadence 25) | floor R=25 (fresh only) |
|---|---|---|---|---|
| 0.3 ms | 31 | 43 | 78 | 133 |
| 15 ms | 0.62 | 0.86 | 1.55 | 2.7 |
| 50 ms | 0.19 | 0.26 | 0.47 | 0.8 |

Saves per group commit G needed for 50 saves per second (c = 5 commits per group / c = 1):

| per request | baseline R=108 | combined R=78 | combined R=43 | floor R=25 |
|---|---|---|---|---|
| 0.3 ms | 8 / 2 | 6 / 2 | 3 / 1 | 2 / 1 |
| 15 ms | 404 / 81 | 292 / 58 | 161 / 32 | 94 / 19 |
| 50 ms | 1,346 / 269 | 975 / 195 | 538 / 108 | 313 / 63 |

Without group commit (G = 1, c = 5) the target needs 250 commits per second: out of reach at 15
and 50 ms even at the floor (2.7 and 0.8 per second). At 0.3 ms the reduced store can do 78 per
second, which is below 250, so even local latency needs group commit of about 3.

"Within 60 s": a group of 540 saves fills in 11 s at 50 saves per second and commits in 2.2 s,
so stored in about 13 s, inside 60 s, if the queue never backs up (that is, if G above is met).
How many nodes a save carries (items per save) is not something I measured: with the engine's
8,192-row limit per table per load, G x items per save must stay below that, which at 540 saves
allows about 15 items per save **(computed from the limit; the items per save is not measured)**.

## Per saved fact

Spike 0112: 5 commits and 1,235 requests per saved fact (about 247 per commit). My commits of
10 nodes cost 56 fresh, 108 on average at cadence 100, so 5 commits are **about 540 requests,
44% of 1,235 (computed)**. With the reductions: 5 x 78 = 390 at cadence 100, 5 x 43 = 215 at
cadence 25 **(computed)**. The rest of 0112's figure (reads of the server's save path, more
tables than Item, Ledger and Index, the real schema, Garage rather than my simulated bucket)
is not reproduced by `write_cost.rs`, and **I did not run the API's save sequence**
(not measured). So read the per-fact conversion as proportional: the reductions cut the commit
part by 2.5x (cadence 25) or 1.4x (cadence 100 only), and the rest of a saved fact's cost is
unchanged unless it also is commits.

## What a real implementation needs

1. `claim` and `headcache` as a supported mode, with a decision that a tenant has one
   writer process, and a read replica that never claims. A test with two real processes
   (not done).
2. `oneshot` on `main`: a changed spec 0113 (the repair applies to branches only), a
   rewritten `lost_index_row_is_rebuilt_on_open`, purge and `all_recs` reading the main
   Index table, the first-commit-after-restart row, the Ledger-row fallback, and the
   fast-forward path. The patch is a prototype: it keeps branch commits on the old path.
3. A compaction cadence of about 25 as a setting, plus a test that bytes per commit stay
   inside a budget.
4. Group commit in the worker/API layer (G above), with a bound on rows per load.
5. Optional, to go lower: an id BTREE on Item (flattens the late-cycle growth), and, if the
   engine can be changed, a commit without the two verification HEADs per table, or a
   schema where the commit record is an Item row (floor 18 fresh).

## What was not measured

- Real R2 or S3 latency, and whether the engine's parallelism helps there: times above are
  computed from request counts.
- Two real processes (fencing, `WriterFenced`, a replica reading while one claims).
- The server's save sequence, so 0112's 1,235 requests per fact are not reproduced.
- Histories above 5,000 commits; cold-open cost at scale (97 requests for opening a 30-commit
  tenant on the combined store, 67 unchanged; no larger case).
- An id BTREE on Item; a schema-change single-table design (only the `onetable` floor).
- Items per save, and how well packs coalesce (c).
- The first 1-node commit being dearer than a 10-node one (31 vs 25 combined).

## The test and the restore

`backends/omnigraph/tests/write_cost.rs` runs against the unchanged store (no flags). Its
assertions are wide on purpose (fresh 20 to 100 requests, late 60 to 200, compacting 200 to
600, flat in nodes and history, two phases present, 4,000 nodes within +20 of 1 node).
Result on the unchanged store (src restored, `KO_PROTO` unset): `cargo fmt --check` clean, `cargo clippy -p ko-store-omnigraph --all-targets -- -D warnings` clean, `cargo test -p ko-store-omnigraph --test write_cost`: **7 passed, 0 failed** (67 s). The whole `ko-store-omnigraph` suite was run with the prototype in the tree per flag (see above); it was not rerun in full after the restore.

Restore: `docs/spikes/0115-prototype.patch` was made with `git diff 3a968f9 -- backends/omnigraph/src`
(the lead's checkpoint 082d622 had already committed my prototype, so the base is its parent
3a968f9), then reverted with `git apply -R`. `git diff --stat 3a968f9 -- backends/omnigraph/src`
prints nothing. `git diff --stat -- backends/omnigraph/src` against HEAD (the checkpoint) is not
empty: it is the revert itself, and the lead's commit of it brings HEAD to the original.
