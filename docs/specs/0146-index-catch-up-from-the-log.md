# 0146: The text index catches up from the log, off the save path

- **Wave:** 75
- **Crate:** `ko-index`, `ko-worker`
- **Depends on:** 0143, spike 0145
- **Plan reference:** ADR 0016, ADR 0017, `docs/spikes/0145-load-with-the-text-index.md`

## Goal

Spike 0145 showed that the text index made saves slower. Two causes:

1. `TextIndexer::catch_up` calls `Store::diff`, which on Postgres loads every node and edge
   of the tenant twice. It ran before every index search and whenever a commit's
   announcement arrived out of order (41 to 76% of active statements).
2. `TextIndexing::committed` updates the index inside the save, one tantivy commit per
   store commit, under the tenant's lock (accepting a save went from 0.03 s to 0.5 to 2.8 s).

When this is done, catching up costs in proportion to what changed since the index's
commit, never to the size of the tenant, and a commit's caller does no index work.

## Files you own

- `crates/index/src/**`, `crates/index/tests/**`, `crates/index/AGENTS.md`
- `crates/worker/src/text_search.rs`, `crates/worker/src/runtime.rs`,
  `crates/worker/tests/text_search.rs`, `crates/worker/tests/text_catch_up.rs`,
  `crates/worker/AGENTS.md`

## Public API (contract)

Existing signatures stay. Additions:

```rust
// ko-index
impl TextIndexer {
    /// As before, but never calls `Store::diff`.
    pub async fn catch_up(&self, ctx: &TenantCtx) -> Result<CatchUp, IndexError>;
}

// ko-worker
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct TextIndexStats {
    pub current: u64,   // catch-ups that found the index at head
    pub applied: u64,   // catch-ups that applied changes
    pub rebuilt: u64,   // catch-ups that rebuilt
    pub nodes: u64,     // nodes read by applied catch-ups
}
impl TextIndexing {
    pub fn stats(&self) -> TextIndexStats;
    /// Waits until no background catch-up is queued or running.
    pub async fn settle(&self);
}
```

## Behaviour

1. `TextIndexer::catch_up` resolves the head of `main`. With no index commit it rebuilds;
   at head it returns `Current`. Otherwise it reads `Store::log` at the head in growing
   windows (start at 64 commits, multiply by 8, stop at 32,768) until a window holds the
   index's commit. The changed nodes of every commit newer than the index's commit are
   united, read at the head, and written (a node that is gone or has no words is removed).
   Then the head is recorded. Result `Applied(n)` with n the number of distinct nodes read.
2. If the index's commit is not in the largest window, or the united set is over
   `CATCH_UP_LIMIT`, it rebuilds. `Store::diff` is not called anywhere in `ko-index`.
3. `TextIndexer::apply` stays for callers that have the commit in hand, unchanged.
4. `TextIndexing::committed` does no store read and no index write, and does not take the
   tenant's lock. It marks the tenant as needing a catch-up; if no background catch-up is
   queued for that tenant it spawns one task on the current tokio runtime. The task clears
   the mark, then runs `catch_up` under the tenant's lock. So any number of commits
   arriving while one catch-up runs produce at most one more. With no tokio runtime at
   hand it does nothing (the next search catches up).
5. A tenant whose index has no recorded commit is not built by `committed` (the first
   search builds it), as today. The background task checks this before doing work.
6. `TextIndexing::search` still catches up under the lock before it searches, so a search
   sees every commit that returned before it started.
7. Every catch-up outcome is counted in `stats()` and logged at debug level with tenant,
   outcome and count; a rebuild is logged at info level. No text and no query in any log.
8. `settle()` returns when nothing is queued or running. The runtime's shutdown path
   awaits it (look at how `Runtime` shuts down today; if there is no hook, say so in the
   report and add the smallest one inside `runtime.rs`). No task outlives `settle()`.
9. Erasure is unchanged in effect: `exclusive`, `clear` and the purge calls still hold the
   tenant's lock, and a background catch-up that runs after a purge must not bring back a
   purged node's words (it reads nodes at head, where the erased node is gone). Keep the
   existing erasure tests passing unchanged.
10. Look at the tantivy warning "couldn't find segment in SegmentManager" that 0145 saw
    249 times. If it comes from committing while a merge is running and is harmless, say
    why in `crates/index/AGENTS.md`; if it can be removed without waiting on merges in
    the search path, remove it. Do not silence it by lowering log levels globally.

## Acceptance tests

`crates/index/tests/text.rs` (or a new file beside it), with a store wrapper that counts
calls and fails the test if `diff` is called:

- `catch_up_reads_only_what_changed`: 200 nodes indexed, then 3 commits touching 4 nodes;
  catch-up returns `Applied(4)`, `get_node` was called 4 times, `diff` never.
- `catch_up_removes_a_deleted_node`.
- `catch_up_over_many_commits_widens_the_window`: more than 64 commits behind still
  applies and does not rebuild.
- `catch_up_rebuilds_when_its_commit_is_not_in_the_log` (an index commit id the store
  does not have).

`crates/worker/tests/text_catch_up.rs`:

- `committed_does_no_index_work_in_the_caller`: with an index whose writes block until
  released, a commit through the graph returns before the release.
- `many_commits_while_one_catch_up_runs_make_at_most_one_more`: stats show at most 2
  catch-ups that did work for N commits announced during one blocked catch-up.
- `commits_announced_out_of_order_do_not_read_the_tenant`: call `committed` with commits
  in reverse order; the counting store saw no `diff` and no whole-type listing.
- `a_search_sees_a_commit_that_returned_before_it`: no settle between commit and search.
- `settle_leaves_nothing_running`.

Tests use no sleeps: block and release with channels or `Notify`.

## Out of scope

- A batch node read on `Store` (report whether node-by-node reads in `sync` look like
  the next cost).
- Changing ranking, the schema, or what is indexed.
- `ko-graph`, `ko-api`, `ko-conflict`.
