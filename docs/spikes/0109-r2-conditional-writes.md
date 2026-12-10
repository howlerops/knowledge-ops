# Spike 0109: the persistent store on Cloudflare R2

Spec: `docs/specs/0109-r2-conditional-writes.md`. Scripts: `scripts/real/r2.sh`, `scripts/real/r2_scan.py`.
Run on 2026-12-06 on a Cloudflare account the owner authorised, in one new bucket (`ko-fencing-test`), which was deleted at the end.
No secrets and no account id appear here. The server binary was built from a **mixed tree**: fixes 0105 to 0107 were being edited by other agents while it compiled.

## Answer

**Does R2 enforce what the single-writer guarantee needs? Yes at the S3 level; not shown end to end through the server.**
R2 enforced `If-None-Match: *` and `If-Match` on every check, including 8-way races (exactly one winner each). That is the primitive the read replicas and the erasure pointer depend on.
Through the server, two processes on one tenant lost no acknowledged write, but 14 of 24 writes were refused with 404 (see point 3), and the purge/pointer step was not exercised on R2 (see gaps).

## What was run

| Step | Result |
|---|---|
| `r2.sh setup`, `probe` | bucket created; probe passed |
| `r2.sh flow` | upload, ask, restart, erase ran; purge deferred (not run) |
| `r2.sh fence` (two writers) | 10 of 10 acknowledged writes present; 14 of 24 writes answered 404 |
| `FENCE_SINGLE=1 r2.sh fence` (control) | 12 of 12 acknowledged and present, no 404 |
| `r2.sh size 500` | ran, 901 s, wall times only |
| `r2.sh size 5000` | **not run** (see gaps) |
| `r2.sh cleanup` | 1,826 objects deleted, bucket deleted, list checked |

## Point 1: conditional writes, directly (`r2_scan.py probe`)

All checks held:

- PUT `If-None-Match: *` on a new key: 200. On an existing key: 412.
- PUT `If-Match` with a stale ETag: 412. With the current ETag: 200. GET afterwards returned the new body. Reusing the ETag just replaced: 412.
- Race 1: 8 parallel PUTs `If-None-Match: *` on one new key: exactly 1 winner (one 200, seven 412).
- Race 2: 8 parallel PUTs `If-Match` with the same current ETag: exactly 1 winner (one 200, seven 412).
- DELETE with a stale `If-Match`: 412. DELETE of an absent key: 204.
- DeleteObjects with an absent key: 200 with no `<Error>` (Garage answered NoSuchKey inside it).

## Point 2: `s3.sh`'s flow, default guard on

- The engine's own S3 client reached R2 through the session proxy and CA bundle with no problem (no proxy failure to report).
- Cold start to first answer: 41 s (includes tenant bootstrap), first `GET /v1/files` 1.13 s. After a restart: ready in 11 s, first read 0.62 s. Warm `GET /v1/files` 0.55 to 0.6 s, `GET /v1/admin/erasures` 0.75 s.
- Upload of one small file (store, extraction, commits): 155 s. Bucket then held 266 objects, 4.1 MB. The marker was found in 10 of 266 objects (so the later scan is meaningful).
- Ask (Z.ai through the session): 11 s, the stream returned.
- After a restart the file text and the file list were read back from R2.
- Erase: 40 s, `erased: true`. The purge state was `pending` with `due_at` 30 days out (`KO_ERASURE_PURGE_DAYS`, default 30), **not** `blocked`. The marker was still in 10 of 316 objects, as expected before a purge.
- Not exercised: the purge itself, the scan after the purge, the second purge (`If-Match` pointer replacement). In this tree the purge is deferred to the periodic check (every 1,800 s) and I found no way to force it; the minimum retention is 1 day.

## Point 3: fencing, two server processes on one tenant prefix

Setup: process A and process B, same tenant (shared registry file, vault and master key), own ports, same `s3://<bucket>/fence`. Each did 12 sequential `POST /v1/memory`, started together. A third, fresh process then read `GET /v1/memory`.

- Writer A: 5 answered 201, 7 answered 404 `{"error":"not found"}`. Writer B: 5 answered 201, 7 answered 404.
- Afterwards the fresh process listed 11 memories: the seed and the 10 acknowledged writes. Every acknowledged write was present (A 5 of 5, B 5 of 5). No acknowledged write was lost.
- Neither writer got a conflict or precondition error. The server logs held no error, warning or conflict lines.
- Control (one writer, the other process up and idle): 12 of 12 answered 201, none 404, all 12 present. So the 404s come only from two processes writing the same tenant graph, not from the harness, the person or the route.
- The 404 runs follow the other process's commits and then clear.
- Likely source, found in code, not confirmed by a log line: `Graph::rec()` (`backends/omnigraph/src/graph.rs`) returns `StoreError::CommitNotFound` when a commit is not in the handle's cached index and the fallback query finds no row; `crates/api/src/error.rs` maps `CommitNotFound` (and `BranchNotFound`) to `not_found`. A commit made by another process is unknown to that handle (the freshness rule in `backends/omnigraph/AGENTS.md`).
- So: the engine did not silently overwrite; one writer's request failed rather than clobber the other's. Whether "one writer refused" is by design or a side effect is not established. The sample is small (5 acknowledged per writer, 24 requests).
- Each write took 10 to 22 s on R2, so the two writers genuinely interleaved.

## Point 4: read cost on R2

`tests/read_cost_at_size.rs` at 500 items (300 nodes, 200 edges; 52 commits), debug build, against R2. **Wall times are real network times. Request counts were not obtained**: the test counts requests from a Garage container's log and R2 has none (the output says `n/a`). Totals per operation were not measured; the Garage counts in `0092-after.md` are the only request counts that exist.

| Operation (500 items) | Wall time on R2 |
|---|---|
| Load, 52 commits (bulk 200, then 5-item commits) | 647 s |
| Cold open of a tenant (resolve main) | 6.8 to 7.4 s |
| First read of a cold handle (get_node / nodes_by_type / edges_from / search_text) | 7.4 to 8.3 s (8.9 s for the slowest) |
| Warm read, same handle, pinned | 0.0 to 1.0 ms |
| Read at a branch ref (freshness probe) | 140 to 314 ms |
| First read of a commit 50 back | 1.9 to 2.1 s |
| One commit of 10 items, warm handle | 11.6 to 12.3 s (4 samples) |
| First read after a commit, pinned to it | 0.5 to 1.8 ms |
| First read after a commit, branch ref | 148 to 228 ms |

Same test on Garage (0092, 500 items): cold open 320 ms, cold first read 393 ms, commit 334 ms. R2 is about 20 to 35 times slower per cold open and commit because every request is a real round trip through the session proxy, so the count matters more than on Garage (88 to 142 requests for a cold open or first read, 215 for a commit, per 0092).

## Not run, and why

- **5,000 items**: 500 items took 901 s (load 647 s, 10 commits at 12 s each); 5,000 would have run far past the 20-minute cap, so it was not started.
- **Request counts on R2**: no request log; not obtainable without changing the test (outside this item's files).
- **Purge and `If-Match` pointer swap through the server on R2**: the purge is deferred 30 days in this tree and could not be forced. Only the S3 primitive was shown.
- **Fencing at more than 5 writes per writer**, concurrent erase against write, and a compare-and-swap race on the real `graph.current`.
- **Mixed tree**: the server binary was built while 0105 to 0107 were being edited. Re-run `flow` and `fence` on a settled tree before relying on points 2 and 3.

## Cleanup (verified)

- `r2.sh cleanup` deleted 1,826 objects; 0 left. `DELETE` of the bucket returned 204. The account lists 5 buckets (6 while mine existed) and `ko-fencing-test` is not among them.
- No server of mine runs (`pgrep` empty). `/var/tmp/ko-r2` removed.
- Other buckets were never listed, read, written or deleted (only the bucket count was read).

## Files changed

- `scripts/real/r2.sh` (new): stages `setup`, `probe`, `flow`, `fence`, `size`, `cleanup`; `FENCE_SINGLE=1` for the control.
- `scripts/real/r2_scan.py` (new): SigV4 helper over HTTPS with the proxy and CA bundle.
- `docs/spikes/0109-r2-conditional-writes.md` (this file).
