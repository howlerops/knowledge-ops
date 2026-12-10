# ADR 0016: Scaling a large tenant

- **Status:** accepted by the owner on 2026-12-06 (Decision 1 approved; the proposed sizing target confirmed; an R2 bucket is available for the fencing test)
- **Date:** 2026-12-05

## Context

The owner's target: one tenant with thousands of employees reading and writing in parallel,
and hundreds of thousands of records. Four measurements were made against it:

| spike | what it measured |
|---|---|
| `docs/spikes/0089-read-cost-at-size.md` | reads of the persistent store on a bucket, 500 to 100,000 items, before any fix |
| `docs/spikes/0090-slate-backend.md` | a second store backend on slate-orm (SlateDB) |
| `docs/spikes/0092-after.md` | the same reads after the image cache and compaction (spec 0092) |
| `docs/spikes/0091-large-tenant-load.md`, `0095-large-tenant-load-rerun.md` | the whole server under HTTP load, before and after the write and memory fixes (0093, 0094) |

All ran on one shared 4-core machine against a loopback bucket and a stub model. Request
counts and failure counts carry over; throughputs do not.

## What the measurements say

**Reads are no longer the problem at the store.** On the persistent store a warm read makes
0 bucket requests at every size up to 100,000 items (before: 76 to 1,119 per read past 2,000
items). The cost is memory: 256 MiB budget per open tenant graph by default.

**Reads at the API cost more as the tenant grows.** 610 to 1,290 search/open/list requests
per second on four cores at 1,000 to 5,000 records; CPU per search doubles from 1,000 to
5,000 records. Cause found with stack samples: every read view and every write transaction
loads the scope table by scanning and copying nodes (`load_scopes`), and each ingest scans
all claims several times. This is in the layers above the store, so the persistent server
has it too, to a degree not measured.

**Writes are safe but slow.** After 0093, no acknowledged chat save was lost at 1 to 256
writers (before: 165 of 251 at 8 writers). But the server acknowledges 25 to 50 saves per
second while it stores 2 to 6, so a 20 s burst leaves a backlog that takes 1 to 4 minutes
to clear. One saved fact is about 10 model calls and several commits; a tenant has one
writer; on a bucket a commit costs 215 to 731 requests whatever its size.

**Still broken under concurrency** (found by 0095, not yet fixed):
- interview replies are lost with 4 or more concurrent interviewers (1,829 of 2,110);
- an upload answers 500 after storing the file when the audit commit loses 5 races (55 of 1,141);
- a job running inside a request the client dropped is stranded for 300 s (Postgres queue)
  or for good (in-memory queue);
- 1.4 to 10 percent of asks at 8 or more writers return `head_moved` for the client to retry.

**The in-memory store is a development store.** About 1 MB per record: 8,000 records in
6 GB. 10,000 and 100,000 records were not reached on it.

**Not measured at all:** the persistent server under the HTTP load harness; any size past
5,020 records at the API; several replicas; AWS S3 or R2 (Garage ignores conditional writes,
which the single-writer guarantee depends on); a real model's latency.

## Decision 1: fix the single process first (recommended: yes, next wave)

None of these changes the architecture, and all are needed whatever is decided below.

1. **Correctness under concurrency.** Interview work retries a lost race instead of
   swallowing it; `is_head_moved` looks through ingest's wrapped errors; the audit commit
   retries in the same way as jobs do; the ask retries `head_moved` itself.
2. **Jobs leave the request.** Background work runs in the worker task, not in the handler
   that wrote, so a dropped connection strands nothing. Leases get a heartbeat.
3. **Interactive work is not queued behind background work, nor the reverse.** Separate
   lanes in the model limiter for asks and for jobs.
4. **Group commit.** One writer per tenant and a flat cost per commit mean throughput comes
   from putting more into each commit: the worker takes the queued ingest jobs of a tenant
   together and writes them in one transaction, and the steps of one fact (claim, belief,
   pack, conflict) stop being separate commits.
5. **Typed reads stop scanning.** Scope table cached per commit; by-type index in the
   in-memory store; shared results instead of deep copies.
6. **Honest acknowledgement.** A save answers "accepted" and the client can see when it is
   stored; the admin view shows backlog age and dead letters.

Then rerun the load harness against the **persistent** server on a bucket at 10,000 and
100,000 records. That run decides 2 and 3.

## Decision 2: read replicas (recommended: design now, build after the rerun)

Shape: any number of API processes serve reads of a tenant; exactly one holds its write
lease (the queue already routes a tenant's jobs to the process that holds its graph, spec
0075). A replica reads at a pinned commit from its own image cache and learns of a new head
from Postgres rather than by polling the bucket. Writes arriving at a replica are queued for
the writer.

Costs: the image memory is paid per replica per large tenant; the write lease must be fenced
by conditional writes on the bucket, which is verified on local files and LocalStack only.
**A real S3 or R2 test is a precondition**, and it needs credentials from the owner.

Why not build now: reads already use all cores of one process and the measured limit is CPU
per request, which Decision 1 item 5 reduces. Replicas multiply whatever is left.

## Decision 3: split or move the graph store (recommended: neither, with a stated trigger)

| option | finding |
|---|---|
| Keep one Omnigraph graph per tenant | warm reads solved; writes bounded by one writer and a flat commit cost; cold open still about one request per commit |
| slate-orm / SlateDB as the graph store | rejected by 0090: listing a type costs O(versions), erasure needs orchestration we would own, fencing unproven. Suitable for the control plane only |
| Postgres as the graph store for large tenants | not measured. Removes the commit cost and the single-writer limit; loses bucket-only deployment, and erasure in history and branches would be rebuilt |
| Split one tenant into several graphs (by team or scope) | multiplies writers; every cross-scope read, the ledger and erasure become multi-graph. Largest change of all |

Recommendation: stay on one graph per tenant. Revisit only if, after Decision 1, the
persistent server at 100,000 records cannot store the agreed peak write rate within the
agreed delay. If it cannot, the next option to measure is Postgres as the graph store,
before any split.

## Result of the rerun (spike 0112, 2026-12-06)

Decision 1 is built (specs 0105 to 0111). `docs/spikes/0112-load-on-the-persistent-server.md`
ran the harness against one persistent server on a local Garage bucket with Postgres and a
stub model, on a shared 4-core machine.

| | target | persistent server | in-memory server, same harness |
|---|---|---|---|
| saves acknowledged per second | 50 | 0.25 to 1.3 at 1 to 8 writers; none completed in 20 s at 32 or more | 14 to 65, none lost |
| stored within 60 s | every save | no: 1,000 saves took 26 to 28 minutes to drain after the last one | yes at 20 s of peak load, with coalescing on |
| records | 500,000 | 997 reached; 10,000 and 100,000 not reached in the time budget | not rerun (limit about 8,000) |
| search and open p95 | under 300 ms | met at 8 clients (52 ms, 38 ms); search 418 ms at 64 clients | not rerun |

What it shows:

- **The single-process fixes work, and the bucket store is now the limit.** One saved fact
  is about 5 engine commits, 80 objects, 1.8 MB and about 1,235 bucket requests. Coalescing
  makes no measurable difference on the persistent server because the time goes to serial
  bucket round trips, not to the worker.
- **The trigger of Decision 3 has fired.** The persistent server is 40 to 65 times short of
  the write target at 1,000 records on a loopback bucket; a real bucket is slower (spike
  0109: 11.6 to 12.3 s for one commit on R2). 100,000 records could not even be seeded.
- **Two faults on the persistent server, not yet fixed:** a tenant can wedge on
  `commit not found` (4 of 21 sessions at 8 to 16 writers: every read and write answers 404
  until a restart, and the jobs are dead-lettered); and `head_moved` reaches the client as
  409 on thread creation, interview start and upload (no interview completed at 4 or 8
  concurrent interviewers).
- **Not explained:** memory rising from under 1 GB to 3.4 to 3.8 GB in the mixed run.

Next, in this order:

1. Fix the two faults (they are correctness, whatever store is chosen).
2. Measure the two ways out of the write limit side by side: the floor of the bucket
   store's cost per save (fewer engine commits per write, fewer requests per commit), and
   Postgres as the graph store for large tenants. The owner then chooses.
3. Decision 2 (read replicas) waits for that choice: replicas multiply reads, and reads are
   not the limit.

## The two ways past the write limit, measured (spikes 0115 and 0116, 2026-12-06)

Step 1 above is done: the wedge is fixed (spec 0113) and interactive writes retry a lost
race (spec 0114). Step 2 was measured both ways. Neither figure is the whole server: 0115
counts bucket requests of the store on a simulated bucket; 0116 times a prototype store
on a local Postgres.

| | bucket store, reduced (`docs/spikes/0115-bucket-store-write-floor.md`) | Postgres store (`docs/spikes/0116-postgres-graph-store.md`) |
|---|---|---|
| cost of one commit | 108 requests on average today, 43 with three prototype changes and compaction every 25 commits; at 15 ms per request about 0.65 s (computed) | 3 to 5 ms (208 to 254 commits per second at 8 writers; 414 to 712 with group commit) |
| what 50 saves per second needs | every write of the tenant grouped: 32 to 161 saves in each commit at 15 ms per request, 108 to 538 at 50 ms (computed) | met by the store with group commit; whole server not measured |
| growth with size | requests flat to 5,000 commits; bytes per commit grow | flat to 500,000 nodes |
| reads | warm reads make 0 requests (0092) | one node under 1 ms at 500,000; a whole type of 50,000 0.6 s; text search 1.7 s untuned; diff and merge 10 to 16 s |
| erasure | built and tested | rewrite is fast, but erased text stays in the database files until a full vacuum; needs a design |
| what is lost or added | nothing lost; group commit for every write path (chat turns and interviews included, since each is a commit) has to be built in the layers above the store | large tenants need Postgres for knowledge, not only for the control plane; backup, replication and isolation become database work |
| size of the work | three store changes prototyped (one breaks a recovery test by design); the grouping layer not designed | 18 to 22 engineer-weeks (the worker's estimate, not measured) |

Reading of the two:

- The bucket store has no cheap way to the target. Its commit is 25 requests at best and
  at least 12 of them are sequential, so one tenant makes about 0.5 to 1.5 commits per second on a
  real bucket. The target is then reachable only if all writes of a tenant, interactive
  ones included, are queued and written in groups of dozens to hundreds. That changes what
  "saved" means for every route.
- Postgres removes the limit at the store. What it lacks is known and bounded: search,
  whole-type listing, diff and merge at size, and erasure that reaches the files.
- The three reductions of 0115 are worth taking whatever is chosen (they halve the cost
  for every tenant and close the crash window of spec 0113 on the main branch).

**Recommendation to the owner:** keep the bucket store as the default and take the 0115
reductions; build the Postgres store as the tier for large tenants, behind the same
`Store` trait and conformance kit, starting with the pieces the spike found missing. Do
not build the write-grouping layer for the bucket store. Decision 2 (read replicas) is
then a Postgres question for large tenants and is not needed for small ones.

**Decision (owner, 2026-12-06): the recommendation is taken.** The bucket store stays the
default and gets the 0115 reductions (spec 0117). A Postgres store is built as the tier
for large tenants behind the `Store` trait (spec 0118 first: the crate, conformance and
group commit; then wiring per tenant, search, listing, diff and merge at size, and erasure
that reaches the files). The write-grouping layer for the bucket store is not built.

**Decision changed (owner, 2026-12-06, later the same day): Postgres becomes the default
store, not a tier.** If it is the faster store it should be what every tenant gets. So:

- `ko-store-pg` is an open crate (it was first marked closed as a large-tenant tier).
- The servers default to the Postgres store once it is ready to be the default. Ready
  means, in this order: the crate (spec 0118); the servers choose the store by
  configuration with Postgres selectable (next spec); the whole server measured on it
  with the load harness of 0112 against the sizing target; search, whole-type listing,
  diff and merge fast enough at size; erasure that reaches the database files, with the
  operator's part documented. The default is switched by its own spec after those, not
  before.
- The bucket store stays as the option for deployments that want a bucket and no
  database for knowledge; it keeps its reductions (spec 0117). The in-memory store stays
  for development and tests.
- Not decided: moving an existing tenant from one store to the other.

## The whole server on Postgres, measured (spike 0122, 2026-12-07)

Report: `docs/spikes/0122-load-on-the-postgres-store.md`. One `ko-server` with
`KO_STORE=postgres`, the load harness of 0112, a stub model, Postgres on the same machine.

| | target | in memory (0095) | bucket (0112) | Postgres (0122) |
|---|---|---|---|---|
| saves per second at 1 / 8 / 64 / 256 writers | 50 | 10.8 / 49.3 / 24.3 / 23.3 | 0.25 / 1.2 / 0 / 0 | 3.1 to 4.5 / 12.5 to 15.4 / 6.1 to 7.8 / 0 |
| largest size reached | 500,000 | about 7,800 | 997 | 8,499 |
| search p95 at 8 / 64 clients | under 300 ms | - | 52 / 418 ms | 47 / 285 ms at 1,000 records; 109 / 624 ms at 8,499 |
| mixed 90/10 at 256 clients, operations per second | - | - | 0.4 to 0.5 | 10.2 at 1,000; 3.6 at 8,499 |
| interviews at 4 and 8 at once | all complete | 87 percent lost at 4 | none completed | 95 to 100 percent completed, none lost |

No acknowledged write was lost, nothing leaked across clearances (44 read-backs of 17,167
writes), no wedge, no 500, a restart under load lost nothing.

The server is about three times short of the target on an empty graph and about 25 times
short at 8,499 records. The store is not what limits it. In order:

1. **The cost of a save grows with the number of records.** One save takes 0.2 to 0.3 s
   on an empty graph and about 9 s at 8,617 records. Every write transaction loads every
   Source (`crates/graph/src/tx.rs`, `Tx::start_at`), and an ask-and-save pair makes 490
   to 610 SQL transactions. This is in the engines above the store and applies to every
   store; the bucket store was too slow for it to show.
2. **One branch head per tenant.** Every interactive write takes the same row lock.
   Throughput peaks at 8 writers and is zero at 256 (`503 write_busy`). Group commit does
   not apply to writes that name an expected head. A second server process adds 0 to 40
   percent.
3. **The queue and the worker.** The worker is starved while writers write (2.3 jobs per
   second at 6,009 records), and with a model that takes 1 s it is held to about one job
   per second by the model limiter (about 11 model calls per save, by arithmetic).

Also seen: memory at 0.14 MB per record (1.2 GB at 8,499; the cause is not isolated); diff
at 1.9 to 2.0 s at 8,499 records; an ask that is answered 200 and then ends its stream in
`head_moved`; summaries dropped on a store error with only a log line; a graceful stop
that takes 25 s under load; `open` answering 404 for 2 to 6 percent of collected ids (as
in 0112, not investigated).

**What this changes.** The readiness list for making Postgres the default stands, but the
target is not reached by finishing that list. The next work is on the three limits above,
which sit in `ko-graph`, `ko-api` and the worker, and is the same work whichever store is
the default. Not measured: 10,000 or more records, 5,000 people, several tenants, a tuned
or remote Postgres, a real model at size, erasure at size.

## After the first fix (spike 0124, 2026-12-07)

Report: `docs/spikes/0124-load-after-the-source-read-fix.md`. Spec 0123 removed the Source
listing from write transactions. At 7,999 records: a save is acknowledged in 0.04 to
0.10 s (0.71 s before), 8 writers get 11.2 acknowledgements per second (1.95 before), but
one save still takes 9.4 s to be stored and the median time to readable at 8 writers is
132 s (29.9 s before), because saves are accepted faster than the worker finishes them
(about 2 jobs per second). The costs that grow with the tenant are, in order: the ingest
job (pack planning by whole-graph diff, whole-type listings in ingest, conflict detection
and belief), the scope table reloaded after every commit, and the pack lookup in asks.
Specs 0125 to 0127 remove the parts that the `Store` trait allows; the rest needs a read
by type and property in the trait (next spec). Each row of 0124 was run once.

## The fixes were not reaching the server (spike 0133, 2026-12-07)

The rerun after 0125 to 0132 (`docs/spikes/0133-load-after-reads-by-property.md`) did not
reach its sizes: clean rows at 1,000 and 2,498 records, and rows at 7,066 with 5,333 jobs
still queued after 41 minutes of draining.

- Accepting a save stayed cheap: 0.03 to 0.2 s, 28 to 31 saves per second with 8 writers.
- One writer's time to `stored` on an empty queue: 0.48 s at 1,000 and 0.97 s at 2,498
  (0124: 1.26 s at 1,000). No clean row above that.
- The worker drained 6.6 jobs per second at 1,000 records and 1.4 to 2.6 at 2,498 and
  above. Median time to readable with 8 writers: 50 s at 1,000, 101 s at 2,498.
- Nothing leaked and nothing was lost in 6,405 saves read back.

The cause is a fault, not a limit. The wrapper the server puts around the Postgres store
(`ScrubbingStore`) did not forward `nodes_by_prop`, so the trait default answered: a
whole-type listing filtered in memory, now once per subject. The property index had no
scans from the server; the type index had 216,705. Each of 0129 to 0132 had been checked
by counting calls on the in-memory store, which cannot see this. Fixed in 0134, with a
test that fails when the wrapper leaves a `Store` method to its default.

Two more costs the run named: every save reads and decodes every unfinished job of the
whole deployment to answer "stored or accepted" (0136), and an ask reads and authorises
node by node (390, 765 and 1,430 SQL transactions at 1,000, 2,498 and 7,066 records).

What this changes: the numbers of 0133 say nothing about 0125 to 0132. The rerun with the
forward in place is 0135.

## With the fixes in effect (spike 0135, 2026-12-07)

After 0134 and 0136 (`docs/spikes/0135-load-with-the-forward-in-place.md`; Postgres, stub
model, one process). The property index is now used by the server (693,200 scans).

| Records | 1 writer, time to `stored` | 8 writers, saves accepted per s | Worker, jobs per s | Readable p50 / p95, 8 writers |
|---|---|---|---|---|
| 1,000 | 0.32 s | 29.7 | 13.4 | 38 / 50 s |
| 3,625 | 0.78 s | 29.1 | 6.6 | 61 / 86 s |
| 5,998 | 1.04 s | 27.3 | 4.7 | 74 / 111 s |
| 9,998 | 1.67 s | 28.4 | 3.0 | 105 / 180 s |

Against 0124 at about 8,000 records: time to `stored` 9.4 s then, 1.67 s now at 9,998; the
worker about 2 jobs per second then, 3.0 now at a larger size. 10,796 saves read back:
none lost, none leaked.

Against the target: saves are accepted at 27 to 30 per second (target 50); "stored within
60 s" holds only at 1,000 records; search and open meet 300 ms at 8 clients at every size,
and at 64 clients search is 0.48 to 0.54 s from 3,625 records up. The worker's rate fell
4.5 times for 10 times the records, so the cost of a save still grows with the tenant.
500,000 records was not measured.

What grows now, in order:

1. **The text search inside conflict detection** (two thirds of the active statements at
   9,998 records). The store's search matches any shared word, so a common word matches
   every claim: one call read 255,803 buffers and took 153 ms. The same statement is the
   product's search, which went from 49 ms to 446 ms for a broad query. The stub model's
   text shares a template, which makes this worse than real text would; common words
   still match everything in real text.
2. **Whole-type listings left in the worker** (a quarter): the Claim listing when a pack
   is planned for a node.
3. **An ask reads one node at a time**: about 1,300 transactions per ask, 1.68 s at p50
   with 8 clients at 9,998 records.

## Text search at size (spike 0138, 2026-12-07)

`docs/spikes/0138-text-search-at-size.md`. Postgres alone, one tenant, 10,000 to 500,000
claims, a template corpus (as the load harness writes) and a varied one (generated, not
real English), whole statements as queries (what conflict detection sends) and short
queries (what a person types).

- **Today's search at 500,000 claims takes about 2.6 s** for a whole statement on either
  corpus (4.6 to 5.0 million buffers per call), and 1.2 to 2.4 s for a short query. The
  target is 300 ms. It is 65 ms at 10,000 and 534 ms at 100,000 (varied, p50).
- **The same answer, cheaper** (candidates from the rarest words only, widened until the
  answer is provably the same; needs a per-tenant word count, which may be stale without
  changing the answer): 42 / 55 ms at 500,000 on template text, but 0.7 to 1.3 s p50 on
  varied text. Not enough on its own.
- **A changed answer** (ignore words in more than 5% of records when the query has rarer
  ones): 0.53 s p50 / 0.94 s p95 at 500,000 on varied whole statements, and it changes
  the top 8 for about half of them. Still over the target.
- `tsvector` with `ts_rank` gives the same answer as today at the same cost.
- A query made only of common words costs about the same under every candidate.

So "any shared word is a match, ranked by the number of shared words" cannot meet the
target at 500,000 records in this store, whatever the statement. Two separate things
follow, and they are item 6 below.

## After the ask and pack reads (spike 0141, 2026-12-07)

`docs/spikes/0141-load-after-ask-and-pack-reads.md`, after 0137, 0139 and 0140. Same
method as 0135; every row once.

| Records | 1 writer, time to `stored` | Saves accepted per s (8 writers) | Worker, jobs per s | Readable p50 / p95 | Ask p50 (8 clients) | SQL transactions per ask |
|---|---|---|---|---|---|---|
| 1,069 | 0.30 s | 33.8 | 17.8 | 36 / 44 s | 0.18 s | 272 |
| 2,500 | 0.44 s | 34.4 | 13.1 | 40 / 50 s | 0.26 s | 373 |
| 5,999 | 0.84 s | 32.3 | 7.9 | 47 / 71 s | 0.41 s | 577 |
| 9,999 | 1.31 s | 31.0 | 4.5 | 107 / 145 s | 0.47 s | 600 |

Against 0135 at about 10,000 records: the worker 3.0 then, 4.5 now; ask p50 1.68 s then,
0.47 s now; transactions per ask about 1,300 then, 600 now. "Stored within 60 s" now holds
to about 2,500 records. 11,898 saves read back: none lost, none leaked.

The text search of conflict detection is 59 to 65% of the worker's active statements and
grows in line with the claim count (41 ms at 1,069 records, 451 ms at 9,999). Whole-type
listings fell from 23% to 6%; the one left is the Claim listing in conflict detection's
name match (`ensure_all_claims`). A search still costs 116 transactions and an ask reads
nodes one at a time. A new tenant ran without the property index for its first minute,
until Postgres analysed its tables.

## With the text index (spike 0145, 2026-12-07)

The index (ADR 0017) removed the store's text search from the statement mix: 0 of about
7,000 sampled statements, against 59 to 65% in spike 0141. Search and ask got a little
cheaper (ask p50 0.32 s at 7,999 records; SQL transactions per ask 549).

Saves got worse. Accepted saves fell from 31 a second to 2 to 5, accepting one went from
0.03 s to 0.5 to 2.8 s, and 10,000 records was not reached in the time allowed. Causes,
both in how the index is kept in step, not in the index itself:

1. Catching up called `Store::diff`, which loads every node and edge of the tenant twice
   (41 to 76% of active statements). It ran before every search and whenever a commit's
   announcement arrived out of order.
2. The index was updated inside the save, one index commit per store commit, under one
   lock per tenant.

Spec 0146 fixes both: catch-up reads the log from the index's commit and only the nodes
those commits changed, and a commit only queues a background catch-up. The third cost,
unchanged by the index, is that asks and searches read one node at a time (107 SQL
transactions per search).

## After the index catch-up fix (spike 0147, 2026-12-08)

With 0146, at 1,084 / 2,500 / 6,000 / 10,000 records: accepted saves 31 / 36 / 34 / 27 a
second with 8 writers (0145: 2 to 5); worker 33 / 26 / 19 / 13 jobs a second (0141 at
10,000: 4.5); readable p50 25 / 31 / 33 / 39 s; ask p50 0.16 / 0.24 / 0.32 / 0.37 s;
search p95 at 64 clients 0.12 / 0.22 / 0.48 / 0.41 s. No whole-tenant load and no store
text search in 5,818 sampled statements. A restart at 11,958 records answered its first
search in 0.03 s with the index reopened, not rebuilt.

Still short of the target: 27 to 36 saves a second against 50, the worker at a quarter
of 50 at 10,000, search over 300 ms at 64 clients. Next costs: the worker's reads by
property and whole-type listings (75% of drain statements; the by-property plan reads
every Claim version row); search and ask reading one node at a time (spec 0148); a save
ceiling near 30 a second that is the same at every size and worse with 64 writers.

## After batch reads, the by-property statement and pack updates (spike 0151, 2026-12-08)

At 10,000 records the system numbers did not move: worker 12 jobs a second (0147: 13),
109 SQL transactions per search (114), search p95 at 64 clients 0.44 s. What did move:
a save with its job inline makes 535 SQL transactions (1,238), and the by-property
statement runs in 1.3 to 1.8 ms (7.2 to 7.5).

What the run showed about the limits:

- **The save request alone meets the rate.** Save-only writers were accepted at 98 a
  second with 8 writers at 10,000 records. The earlier ceiling near 30 was the harness's
  chat ask before each save, which is CPU-bound on 4 vCPUs.
- **Over 16 writers the limit is one row lock**, the branch head
  (`PgStore::lock_branch`): 62 to 86% of active statements at 64 writers.
- **The worker is one lane per tenant**, and statements are only half of its wall time.
  A cheaper statement does not move a rate set by one job at a time. A 20 s burst at
  8 writers took 96 s to drain at 10,000, so "stored within 60 s" is lost from about
  6,000 records.
- The readable-time probe in 0147 and 0151 covers only the first 60 sampled saves and
  understates the tail.

Next (lanes were measured in 0153, below, and are not the answer): reads that
resolve the head once per request instead of once per store call, and the commit path
under concurrency (branch lock, index commit, head races).

## More than one worker lane (spike 0153, 2026-12-08)

`docs/spikes/0153-more-than-one-worker-lane.md`. A prototype (kept as a patch, not landed)
ran 1, 2, 4 and 8 jobs of one tenant at once on the same held backlog of 2,520 jobs at
10,000 records, stub model, 4 vCPU.

| Lanes | Time to empty (s) | Jobs per second | Head-moved reruns per group | CPU per job |
|---|---|---|---|---|
| 1 | 125 to 128 | 20 | 0 | 0.065 core-seconds |
| 2 | 98 to 105 | 24 to 26 | 0.7 | +18% |
| 4 | 109 to 111 | 23 | 2.5 | +45% |
| 8 | 137 | 18.5 | 6.0 | +97% |

- Nothing was lost, leaked or failed in any row, and the conflicts found equal the
  one-lane run: every worker commit names the head it read, so the loser reruns.
- Lanes do not scale because every job commits several times to one branch head and a
  lost race reruns the whole job. Lanes also take CPU from requests: accepted saves fell
  from 26 to 21, 17 and 12 a second (chat writers) and 109 to 97, 76 and 32 (save only).
- With one lane the server used 0.62 of a core and Postgres 0.68 of four. The lane is
  not short of CPU or of database: it is one job's round trips, one after another.
- Lanes above 1 are not safe to ship as they stand: settle and purge need every lane,
  the index and trigger windows overlap between lanes, extraction holds its pinned head
  across the model call (a real model would make most commits lose), and a request can
  take a free lane and drain on it.

Decision (lead): no lanes now. One lane stays. The rate is to come from one job doing
less waiting: fewer commits per coalesced group, fewer round trips per job, and a rerun
of the step that lost instead of the whole job. Lanes come back only after that, keyed
by subject if at all, and not before a run with model latency.

## Where one job waits (spike 0154, 2026-12-08)

`docs/spikes/0154-where-one-job-waits.md`. Same held backlog as 0153 (1,260 saves, 2,520
jobs, one lane, stub model). Read "50 saves a second" as saves: a save is two jobs
(Ingest, Remember), so the target is 100 jobs a second; 0153's table is in jobs.

- A coalesced ingest group (13.8 saves, 1.2 s) sends about 3,570 SQL statements one
  after another: 64% of its time. Commits are 1.1% (31 a group, fsync 0.44 ms here).
  30% is server compute and pool waits. Text index 3%.
- 34% of a group's statements are exact repeats within the job (the branch head is read
  165 times). 60% are per-claim "conflicts naming this claim" reads, about 50 per pack.
- A Remember job is 20 ms, 15 of them one by-property read of memories by person,
  asked twice.

| Prototype (not landed) | Time to empty (s), two runs | Saves per second |
|---|---|---|
| Baseline | 142, 130 | 8.9, 9.7 |
| One commit for a group's packs | 133, 142 | no change |
| Repeats within a job remembered | 95, 100 | 13.3, 12.6 |
| Both | 88, 79 | 14.4, 15.9 |
| Conflict reads as one `@> ANY` statement | 203, 202 (paired baseline 149) | slower |

Nothing lost, leaked or failed in any row; 30 of 30 planted pairs found once.

Decision (lead), in order: (1) reads repeated within a job are answered once, and the
head is resolved once per job; (2) open conflicts are read once per head and matched in
memory, instead of once per claim; (3) Remember's by-person read; (4) one commit for a
group's packs. Estimated together: 22 to 25 saves a second on one lane, not measured.
50 needs pack refresh off the group's path, which changes how fresh a pack is and
needs the owner; and a run with model latency, where the model limiter is expected to
become the wait (44 model calls a group).

## After the four job fixes (spike 0159, 2026-12-08)

`docs/spikes/0159-load-after-job-reads.md`. Specs 0155 to 0158 landed; same held backlog
(1,260 saves, one lane, stub model).

| | 0154 baseline | Now |
|---|---|---|
| Time to empty (s), two runs | 142, 130 | 100.0, 99.9 |
| Saves stored per second | 8.9, 9.7 | 12.6 |
| SQL statements per save | 292 | 134 |
| Worker commits per save | 2.62 | 0.66 |
| Packs step per group | 808 ms | 283 ms |
| Remember job | 20.3 ms | 4.7 ms |

- 1.36 times, not the 1.63 the prototypes showed. The gap is a regression from 0157: the
  by-property statement costs about 1.9 times as much per call for the common narrow
  read (`Claim` by `subject`: 0.64 to 1.14 ms in psql on this tenant), and a group makes
  728 of those. `ask` p50 rose from 0.32 to 0.41 s at 8 clients, probably the same.
  The cause inside the statement is not found.
- Saves did not get slower (98.8 a second save-only at 8 writers, 52.7 at 32). Search
  p95 at 64 clients 0.48 s. The queue empties in 61 s after a 20 s burst at 8 chat
  writers (96 s before).
- The 0157 migration on a 110,603-row tenant took 7.2 s at first start; the text table
  grew 60% (every row rewritten) until vacuumed.
- With a model of 0.2 s a call the backlog takes 490 s (2.6 saves a second). The model
  limiter is not the wait. Remember jobs, each one model call run alone in the lane,
  are 53%; the groups' conflict checks and pack summaries the rest.
- Nothing lost, leaked or failed in any row.

Next, in order: the by-property statement back to its old cost per call (0160); the
claims about a subject not read again for every claim of every group (0161); then,
because a real model changes what the wait is, Remember jobs and a group's model calls
run several at once under the model limiter; the usage meter written once per job.
50 saves a second still needs pack refresh off the group's path (owner decision).

## After the lookup fixes and grouped Remember jobs (spike 0163, 2026-12-08)

`docs/spikes/0163-load-after-lookups-and-remember.md`. Specs 0160 to 0162 landed; same
held backlog (1,260 saves, one lane).

| | 0159 | Now |
|---|---|---|
| Time to empty, model latency 0 (s) | 100.0, 99.9 | 61.9, 59.8 |
| Saves stored per second, latency 0 | 12.6 | 20.4, 21.1 |
| Time to empty, 0.2 s a model call (s) | 490.5 | 322.5, 328.6 |
| Saves stored per second, 0.2 s | 2.6 | 3.9, 3.8 |
| Postgres CPU over the drain, latency 0 (s) | 68.2 | 32.0 |
| Ask p50 at 8 clients (s) | 0.414 | 0.325 |
| Queue empty after a 20 s burst, 8 chat writers (s) | 61 | 39 |

- Nothing lost, leaked or failed; 30 of 30 pairs found once. Ask is back to 0151's at
  8 clients; at 64 it is 18% above 0151 (one run).
- **The kept sets of 0156 and 0161 do not outlive a job.** `Runtime::tenant` builds a
  new `TenantRuntime`, with a new `PackBuilder` and `ConflictEngine`, for every job, so
  the by-subject reads did not fall (729 a group); half of them ask for a subject an
  earlier group read. The gain in this run is 0160's cheaper statement. Spec 0165.
- At 0.2 s a group waits 1.45 s of 2.19 s on the model, in three waves (1 extraction,
  14 conflict calls, 28 pack calls); the limiter never waited. Remember groups ran one
  call chain per person and the backlog has 8 people, so a group of 8 jobs held 3.4
  people: with 60 people a group took 357 ms instead of 840.
- Remember wrote nothing in these rows (the stub adds no memory): 0162's write side is
  covered by its tests only.
- The first six groups after a start run 1.3 to 1.7 times slower inside Postgres with
  the same statements; cause unknown, not the buffer cache.
- One lane is 2.4 times from 50 saves a second at latency 0 and 13 times at 0.2 s.
  Packs off the save's path (ADR 0018) is the largest step at both; at 0.2 s it is not
  enough, and bigger groups or more lanes come back into question.

## After delayed packs and lasting kept sets (spike 0166, 2026-12-08)

`docs/spikes/0166-load-after-delayed-packs.md`. Specs 0164 and 0165 landed; same held
backlog (1,260 saves, one lane), server default delay 30 s.

| | 0163 | Delay 0 | Delay 30: claims stored | Delay 30: packs fresh |
|---|---|---|---|---|
| Latency 0, time (s) | 61.9, 59.8 | 47.5 | 27.9, 31.1 | 37.1, 38.3 |
| Latency 0, saves a second | 20.4, 21.1 | 26.5 | 45.2, 40.5 | 34.0, 32.9 |
| 0.2 s a call, time (s) | 322.5, 328.6 | 311.7 | 222.1, 222.1 | 243.8, 243.7 |
| 0.2 s a call, saves a second | 3.9, 3.8 | 4.0 | 5.67 | 5.17 |

- Nothing lost, leaked or failed; 30 of 30 pairs found once. The delay removes 1.6
  summary calls a save. By-subject reads per later group 313 (729 in 0163).
- An ask right after a save answers from the new claim in 0.17 to 0.20 s while the
  pack is still pending. Ask p50 at 8 clients 0.27 s, at 64 clients 2.02 s.
- **ADR 0018's 60 second bound is not kept.** The refresh job waits its turn behind
  every job queued before it, so a pack is as late as the backlog is long: 256 s in the
  0.2 s backlog, 75 to 98 s in live rows at 7.5 and 19.6 saves a second. Spec 0168.
- **Live writers stall the worker.** In a 60 s row at 19.6 saves a second the text
  index was rebuilt whole 28 times (55.6k nodes each, about 2 s of the lane each),
  ingest attempts lost the head race up to 5 times, and 1,221 jobs were queued at the
  end. The held backlog does not show it (nobody writes while it drains). Whether it
  predates 0164 and 0165 is not known. Spec 0167. Until it is fixed no live row can
  test the bound.
- At 0.2 s Remember groups are 132 s of 222 (the backlog has 8 people; turns of one
  person run in order) and ingest 88 s; they run one after the other in the lane.

Pack freshness was put to the owner on 2026-12-08 and answered: packs are refreshed on
a delay with a 60 second bound (ADR 0018, spec 0164).

## Live writers after the index and refresh-order fixes (spike 0169, 2026-12-08)

`docs/spikes/0169-live-writers-and-pack-bound.md`. 8 save-only writers for 120 s on a
tenant of 10,000 records, stub model, server defaults (pack delay 30 s).

- **Whole index rebuilds are gone** (0167): 0 in 20 rows; 0166 had 28 in 63 s.
- **The worker still does not keep up, and the pack refresh is now why.** It keeps up
  at about 1.8 saves a second and falls behind from 2.3 up (queue 595 at the end of
  7.5 a second, five runs alike). The refresh is leased on time but loses the head
  race to the saves 11 to 20 times; each rerun plans and summarises every stale pack
  again (3,126 summary calls before one pack was written), and the tenant's lane is
  held for 90 to 97 s. With the refresh held back the worker keeps up at 7.5 a second
  (queue 1 at the end) and falls behind at 13.2, where ingest jobs lose the head race
  (490 reruns, four jobs gave up after 100).
- **ADR 0018's 60 second bound is not kept**: 73 to 100 % of packs over 60 s from 2.3
  saves a second up; held at 1.8 in one run of two. In the held backlog it holds at
  model latency 0 (max 52 s) and not at 0.2 s (up to 257 s): the refresh is leased only
  after the older ingest jobs; the worker's reading is one clock value per drain pass
  (untested).
- Held backlog unchanged from 0166: 27.9 to 29.9 s claims at latency 0, 222 s at 0.2 s.
- Next: a refresh that survives the head race and a clock read per lease (spec 0170);
  then the ingest head race above about 13 saves a second.

## Live writers after the refresh fix (spike 0171, 2026-12-08)

`docs/spikes/0171-live-writers-after-refresh-fix.md`. The 0169 rows again after spec 0170
(a lost refresh commit re-plans only packs whose cited claims changed; the clock is read
per lease). Stub model at latency 0 in every live row.

- **The worker keeps up to 10 saves a second** (9.5 and 9.7 acknowledged, two runs),
  against about 1.8. 12.5 kept up in one run of two; 15 and 25 do not.
- **ADR 0018's 60 second bound holds to 10 saves a second** (pack freshness max 41 s);
  it fails from 15 up and in the second 12.5 run.
- One refresh holds the lane 1.6 to 8.8 s (was 90 to 97 s), makes one planning pass,
  re-plans no pack, loses 0 to 3 commits. Packs written behind were caught up by the
  next refresh in all 14 rows read.
- Held backlog: 25.7 to 26.8 s claims at latency 0. At 0.2 s the refresh is now leased
  when due (30 to 31 s), and the row is slower for it (244 and 263 s claims against
  222): three to four refreshes of about 13 s each run ahead of the backlog. The lane
  costs about 190 ms a save at 0.2 s, a ceiling near 5 saves a second (computed).
- Mixed row (chat writers with 8 ask clients): keeps up at 6.7 saves a second, not at
  10.9; ask p50 0.35 s, p95 0.50 s.
- **Next limit: the ingest job loses the head to the API's own save commits.** Only
  those commits move the head under it. Reruns: 211 at 7.5 a second, 636 at 15 (jobs
  giving up after 100). Lost attempts are at least 77 s of 140 s of busy lane at 15 a
  second, and 7,500 of 9,150 conflict-check calls are repeats. Spec 0172.
- Not measured: any live row at 0.2 s or with a real model; why a due refresh was not
  promoted at 25 a second; why acknowledged rate is under target from 10 up.

## Live writers after the ingest re-pin (spike 0174, 2026-12-09)

`docs/spikes/0174-live-after-ingest-repin.md`. After spec 0172 (a lost ingest or belief
commit is written again at the new head with no model call when the commits in between
only added sources, capture proposals, threads or turns). 8 save-only writers, 120 s,
10,000-record tenant, stub model.

- **Latency 0: the worker keeps up to 25 saves a second** (22.4 to 22.6 acknowledged,
  two runs; 0171: 10), with 0 reruns where 0171 had 205 to 636. 35 does not keep up
  (the 32 re-pin bound is reached). ADR 0018's 60 second bound holds to 25.
- **Latency 0.2 s, measured live for the first time: about 10 saves a second target**
  (8.7 and 8.8 acknowledged, lane 100 % busy, worst lag 17 to 18 s); 15 does not keep
  up. The pack bound holds to 3.75 and at 10, and fails at 5 and 7.5 (max 65 to 89 s):
  the refresh was leased 45 to 62 s after enqueue there; cause not found.
- A job at 0.2 s is mostly model time (401 of 492 ms at 3.75 a second); at 15 a second a
  job takes 13 sources and detection is about three rounds of calls (638 of 981 ms).
- Mixed row (chat writers and 8 ask clients, latency 0): keeps up at 6.7 saves a
  second, not at 8.8. Every rerun there is a thread summary (a `ThreadSummary` node) or
  a new thread (a `Scope` node) landing in between, which the re-pin rule does not let
  through.
- Held backlog: correctness unchanged; 32.0 s at latency 0 (one run; 0171 had 25.7 and
  26.8, not explained), 264 s at 0.2 s.
- Next (spec 0176): thread summaries and new thread scopes in the re-pin rule, and a
  group's conflict-check calls issued together. Then cheaper refreshes.
- Not measured: detection re-pins, mixed rows at 0.2 s, a second worker process, the
  limit between 25 and 35.

## Mixed load, the model-call limit and the late refresh (spike 0177, 2026-12-09)

`docs/spikes/0177-mixed-load-and-model-concurrency.md`. After specs 0175 and 0176. Same
tenant and stub model as 0174.

**Every timing in this spike is slower than 0174 by about a factor of two** (held backlog
54 to 58 ms a save against 25 ms; every job kind slower by the same factor; server and
Postgres CPU both doubled for the same commits). The spike did not run 0174's binary in
the same session. **Spike 0178 settled it: it is the machine, not the code**
(`docs/spikes/0178-slowdown-control.md`). The 0174 binary and the current one, timed
alternately in one session, took 59.9 and 60.4 ms a save (three runs each, spread about
10 ms), against 25.4 ms for the same old binary in 0174's session; SQL statements and
commits a save are the same on both. Why the container is up to 2.2 times slower was not
found (fsync is fast, CPU steal is low). So timings across spikes 0171, 0174 and 0177
are not comparable to better than a factor of two: compare binaries only inside one
session, with a control row on a known binary. Read the rates below as "in this
session".

- **Mixed load (8 chat writers, 8 ask clients).** The two rerun causes of 0174 (thread
  summaries, new thread scopes) are gone after 0176: 0 reruns at 7.5 a second (0174: 21).
  What is left is the 32 re-pin bound, from 10 a second (1 rerun at 10, 7 at 15). The
  lane did not keep up at any rate run at latency 0 (lowest run: 7.5 target, 6.6
  acknowledged, queue 602 at the end). At 0.2 s it keeps up at 1.7 saves a second and not
  at 2.8, which is all 8 chat writers can push; a save costs 409 to 423 ms of lane there.
- **Model-call limit (`KO_MODEL_MAX_CONCURRENCY` 8, 16, 32; save-only, 0.2 s).** Detection
  rounds a job fall from 1.7 to 2.4 at 8, to 1.0 at 32; a job is 760 to 920 ms at 32
  against 1,170 to 1,270 at 8. It shortens the backlog at 7.5 a second and does not make
  the lane keep up at 10 or 15. Ask latency did not get worse (p95 0.79 to 0.98 s at 32,
  0.86 to 1.02 at 8). The cost is calls in flight at the provider (peak 8, 16, 22);
  behaviour at a real rate limit was not measured. No default is changed.
- **The late refresh lease is explained.** The drains a write request starts (`settle` and
  `spawn_worker` in `crates/api/src/routes.rs`, the reindex in `crates/api/src/config.rs`)
  are built without the pass clock of spec 0170, so a long pass judges every lease at the
  time it started and never sees a refresh become due. ADR 0018's bound held in 1 of 4
  runs at 5 and 7.5 a second (max 51 to 78 s). With the clock at those three sites
  (a local test build, not landed) refreshes were leased 0.5 to 4.1 s after due and the
  bound held at 7.5 (max 58.0 s, one run). Spec 0178 lands it.
- **Held backlog, latency 0, three runs:** 61.6, 66.8, 64.8 s (0174: 32.0). Correctness
  unchanged: 0 missing, 0 leaks, 30 of 30 pairs with one conflict.
- **`migrate` on a current schema beside 8 writers:** 7.5 to 12.3 ms, no error on either
  side, longest gap between acknowledged saves 0.18 s. The second process started during
  the writers' capture phase, not during the timed saves.
- **Two server processes cannot share one text-index directory**: the second gets
  `LockBusy` and "text index unavailable". A second process needs its own directory, or
  the index needs one writer and many readers.
- Ranked next (estimates): pack refresh that rebuilds only changed packs (25 to 33 ms a
  save, 90 to 100 ms in mixed load at 0.2 s); Remember jobs beside ingest (about 100 ms
  a save in mixed load at 0.2 s); re-pin without writing the window again (27 to 35 ms at
  latency 0, and removes the re-pin-bound reruns). With all of them one lane is still
  about 6.5 times short of 50 saves a second at 0.2 s: more lanes are needed as well.
- Not measured: provider rate limits, the `queue unanswered question` and private-scope
  rerun causes, mixed rows below 7.5 at latency 0, the pass-clock fix at other rates.

## The refresh beside the lane, measured (spike 0181, 2026-12-09)

`docs/spikes/0181-refresh-beside-lane-measured.md`. The build before specs 0179 and 0180
(`528dbcc`, "old") against the one after ("new"), alternated in one session (the rule of
spike 0178). 0.2 s stub model unless said, one lane, 8 writers, 120 s.

- **Save-only at 7.5 a second: old does not keep up, new does.** Old: 295 jobs queued at
  the end, 58 % of packs older than 60 s. New: 1 job queued, claims stored 1.1 s after the
  writers stop, 0 % over 60 s. One pair of rows.
- **10 a second is the knee of one lane.** New is ahead in every pairing (claims stored
  54, 21, 5 s after the writers stop against 107 and 61), but the spread between identical
  rows is as large as the difference: direction only. 15 a second: neither keeps up.
- **Mixed at 3.75 a second:** packs over 60 s 46 % old, 0 % new; claims lag p95 47.6 against
  21.7 s. Ask latency unchanged (p95 1.28 against 1.39 s).
- **A due refresh is leased 0.2 to 1.1 s after due on average** (old: 6 to 16 s, up to 40).
- **Cost:** lane jobs take 4 to 33 % longer a save while a refresh runs beside them
  (CPU and Postgres contention is the likely cause, not measured; the limiter wait did not
  rise). Raising the model limit to 16 or 32 showed no effect outside the spread.
- **Correctness, new build:** about 25,700 acknowledged saves, 0 missing, 0 leaks, 0 failed
  or dead jobs, no refresh left in back-off.
- **Bug found, in both builds: an erase starves under sustained saves** (spec 0182). The
  erase commit is pinned to the head it read and is not tried again; at 10 saves a second
  40 of 40 person-erase attempts were refused with 409 over 34 s. Each refused attempt has
  already shredded the source's key, so the text is unreadable, while the claims taken
  from it stay active and cited by packs until an attempt lands. Once an erase lands it is
  correct. Also seen: `PurgeErased` holds the lane 80 to 93 s on this tenant and keeps the
  refresh out meanwhile (pack freshness p95 161.7 s in that row).
- **Where one lane's time goes at 0.2 s, 10 a second (167 ms a save):** detection 82.5,
  extraction 35, beliefs 10, re-pin rewrites 19.4 inside those, other 40. One lane is 3 to
  4 times short of 50 saves a second at latency 0 and 8 to 13 times short at 0.2 s.
- Ranked next (estimates): the model calls of detection and extraction outside the lane
  (lane to 40 to 60 ms a save at 0.2 s, 17 to 25 saves a second: the only step that gets
  near 50); a second ingest lane (at most 2 times at 0.2 s; no CPU room at latency 0 on
  this 4-core machine); Remember beside the lane; re-pin without rewriting the window.
- Not measured: 0179 alone; server logs for error lines; per-thread CPU.

## What the owner is asked to decide

1. Approve Decision 1 as the next wave of work.
2. Confirm or change the sizing target the rerun is judged against. Proposed: 5,000 people,
   500,000 records, a peak of 50 saves per second, each stored within 60 s of its
   acknowledgement, search and open under 300 ms at the 95th percentile.
3. Provide an AWS S3 or R2 bucket for the fencing test, or accept that replicas wait for it.
4. (New, after 0115 and 0116.) Choose the way past the write limit: the recommendation
   above, the bucket store with a write-grouping layer, or a lower target.
   Answered 2026-12-06: Postgres, as the default store.
5. (New, after 0122.) The order of the next work. Proposed: the three limits above the
   store first (the Source load in every write transaction, then the single branch head,
   then the worker), and the rest of the readiness list for the Postgres default after.

6. **What search means at size** (new, from 0138). Proposed, in two parts:
   - *Conflict detection stops sending whole statements to the text search.* It already
     reads claims by subject and has the embedding index for near meanings; the lexical
     step would be limited to the statement's few rarest words, or dropped where the
     index is on. This changes which neighbours are compared and needs its own check
     that conflicts are still found (the conflict evals).
   - *The product's search gets a bounded cost*: the exact method above for the ranking
     it has today, plus a cap on how many candidates one query may read, with the answer
     marked partial when the cap is hit. The alternative is a separate search index
     (outside the graph store), which is a larger decision.
   Until this is decided, the work continues on what does not depend on it (ask reads,
   0139).
   Answered 2026-12-07: the most performant option regardless of the refactor. That is
   the separate search index: ADR 0017.

## Consequences

- Until Decision 1 lands, a tenant with more than a few concurrent writers sees minutes of
  delay between "saved" and searchable, and concurrent interviews lose replies.
- The in-memory server stays a development and test server; its limit (about 8,000 records
  in 6 GB) is documented, not lifted.
- Storage on the bucket grows with every compaction until a purge (0092); a cleanup rule
  that respects erasure is still unspecified.
