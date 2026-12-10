# 0066: Purge erased text from stored history

Wave 30. Depends on 0059. Implements ADR 0014 (read it first, with `crates/graph/AGENTS.md`
"erase", `crates/store/AGENTS.md` and spec 0039). The Omnigraph backend is spec 0067; here
it only has to keep compiling (the new trait method has a default).

## Required

### Store (`crates/store`)

1. `Store` gains, with a default body returning a new `StoreError::Unsupported`:

       async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError>;
       async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError>;

   `Purge` lists, per node id, the replacement: either `Props(BTreeMap<String, Value>)`
   (these props are overwritten in every stored version of the node that is older than
   `before: CommitId`; other props, labels, scopes, type and edges stay) or `Remove` (every
   older version becomes a tombstone of the same id and type with no props). `Purged`
   reports node versions rewritten and commits touched.
2. `MemoryStore` implements it: both the commits' `changes` and their snapshots are
   rewritten; commit ids, parents, metadata and order are unchanged; touched commits are
   remembered as redacted. Reads at any `Ref` afterwards never return the old text,
   including `diff`, `log`, `get_commit`, `search_text` at an old commit and merge bases.
   Idempotent. Atomic under the store's one lock. Another tenant's graph is never touched.
3. The conformance kit (`testkit.rs`) gets cases for the above, written so that a backend
   returning `Unsupported` is a declared gap, not a silent pass.

### Graph (`crates/graph`)

4. `Graph::purge_erased(system ctx, now) -> PurgeReport`: finds what erasures have redacted
   or removed and not yet purged, builds the `Purge` (claims: `statement` to
   `ERASED_STATEMENT`, object to null; removed entities: `Remove`), and adds every node
   whose text was derived from them. Enumerate the node types that carry derived text
   (packs, questions, conflicts, anything else you find, including interview transcripts
   and chat turns that quote an erased source) and state for each whether it is purged, and
   how you decided which versions are affected. A type you cannot purge safely is reported,
   not skipped silently.
5. It records that the purge ran (which erasure commits, when, how many versions) in a
   commit of its own, so a second call does nothing, and `Graph` can answer for a source:
   erased at, purge `pending` or `done` at. On `Unsupported` it returns that state as
   `pending` with the reason.
6. Only the system context may purge. Nothing logs text.

### Worker (`crates/worker`) and index (`crates/index`)

7. A `Job::PurgeErased { tenant }` queued when an erasure settles; it runs
   `purge_erased`, then deletes the purged nodes' entries from the retrieval index.
   Idempotent, retried like other jobs.

## Tests

Store: after a purge no stored commit, snapshot, diff, log or search at any ref contains
the text (scan everything the store can return for the string); ids and order unchanged;
redacted commits listed; idempotent; other tenants untouched; unrelated nodes byte-equal
before and after. Graph: erase a source with a claim only it supported and a claim another
source also supports: the first is purged from history, the second untouched; a pack
version that included the first claim no longer holds its text in history; the report and
the per-source state; a second run makes no commit. Worker: the job runs after an erasure
and the index no longer returns the node.

## Files you own

`crates/store/**`, `crates/graph/**`, `crates/index/**`, `crates/worker/**` (another
worker's finished, not yet landed edits are in `crates/worker/src/tenant.rs` and
`runtime.rs`: keep them), `crates/kernel/**` only to add (never change) what the above
needs. Not `crates/api` (another worker is in it; the API field for purge state is a later
item), not `backends/omnigraph`.

## Acceptance

fmt, clippy and tests for your crates and every dependant in the workspace
(`cargo test --workspace`). Report: the public API added, the table of derived-text node
types and what happens to each, every place old text can still be (name them: process
memory, the index, logs, backups, the Omnigraph backend), deviations.
