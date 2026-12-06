# 0115 (spike): the floor of the bucket store's cost per save

- **Wave:** 55
- **Crates:** none changed for good (`backends/omnigraph` is prototyped on and restored)
- **Depends on:** 0112, 0113
- **Plan reference:** `docs/adr/0016-scaling-a-large-tenant.md` (Decision 3 and Result of the rerun, step 2)

## Files you own

`docs/spikes/0115-bucket-store-write-floor.md`, `docs/spikes/0115-prototype.patch`,
`backends/omnigraph/tests/write_cost.rs` (a measuring test that stays, if it passes
on the unchanged store). During the spike you may edit `backends/omnigraph/src/**` to
prototype; at the end those files must be byte-identical to how you found them, with your
prototype saved as the patch file.

## Question

Spike 0112: one saved fact on the persistent store is about 5 engine commits, 80 objects,
1.8 MB and 1,235 bucket requests, and a tenant stores about one save per second. Spike
0109: one commit of 10 items takes 11.6 to 12.3 s on R2. How low can the bucket store go
without replacing it, and is that enough for 50 saves per second stored within 60 s for one
tenant?

## What to measure (simulated bucket with request counting, as `tests/read_cost.rs` does)

1. **Where the requests go.** For one `Store::commit` of 1, 10 and 100 nodes on a tenant
   with 100, 1,000 and 5,000 commits of history: bucket requests by kind (HEAD, GET, PUT,
   LIST, conditional PUT) and by purpose (manifest version probe, data file, ledger row,
   index branch, compaction), objects written and bytes. Then the same for what the server
   does per saved fact (the sequence of store commits the API and worker make; read
   `docs/spikes/0112-*.md` section 3 and spec 0110's measured 9 commits per fact).
2. **Prototype the reductions, one at a time, and measure each:** one engine commit per
   store commit instead of two (data and index together, if the engine allows it; say if
   it does not and why); a cached manifest version so a commit does not probe; no head
   re-read when the writer lock is held and the last head is known; anything else the
   breakdown points at. For each: requests, objects and bytes per commit before and after,
   whether all existing tests still pass, and what it risks (two processes, crash
   recovery, spec 0113's repair).
3. **The floor.** With all reductions that keep the tests green: requests per commit and
   per saved fact. Convert to time at 0.3 ms (local), 15 ms and 50 ms per request, serial,
   and state which requests could run in parallel. State the commits per second one
   tenant can reach, and how many saved facts one commit must carry (group commit) to
   reach 50 per second at each latency.
4. **Size.** Does the cost per commit grow with history or records after the reductions?

## Report

`docs/spikes/0115-bucket-store-write-floor.md`: the answer first in plain words (can the
bucket store reach the target, with which changes, at which bucket latency); the
breakdown table; each reduction with its numbers and risk; the floor; what a real
implementation needs; what was not measured. Numbers only from your runs; label
extrapolations.

## Rules

Offline, deterministic. Restore `backends/omnigraph/src/**` at the end (check with
`git diff --stat -- backends/omnigraph/src` printing nothing) and save the prototype as
`docs/spikes/0115-prototype.patch` (`git diff -- backends/omnigraph/src > ...` before
restoring; restore with `git apply -R` of that patch, the only tree-changing git command
you may run).
