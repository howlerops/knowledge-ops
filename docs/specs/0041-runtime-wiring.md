# 0041: Wire the vault, the index and a fallible queue into the runtime

Wave 20. Depends on 0039 (vault), 0042 (index), 0044 (Postgres queue), 0047 part A.

Specs 0039 and 0042 built libraries that nothing uses yet. This spec makes the runtime use
them. Spec 0048 then exposes them over HTTP; do not add HTTP routes here.

## Files you own

- `crates/worker/**`
- `crates/connectors/src/sync.rs`, `crates/connectors/tests/sync.rs`

Mechanical edits elsewhere are allowed only where a signature you change breaks a caller
(expected: `enqueue` call sites in `crates/api`, `crates/chat`, `backends/omnigraph`). List
each one in your report.

## What to build

1. **Vault in the runtime.** `RuntimeParts` gains `vault: Option<Arc<ko_vault::Vault>>`.
   When present, every `Graph` the runtime builds is built `with_vault`, so new sources are
   sealed and `erase_source` / `erase_person` work. `Runtime::in_memory*` constructors use
   `Vault::in_memory()` so tests exercise the sealed path by default. `Runtime::vault()`
   returns the handle.
2. **Provider keys that survive a restart.** `VaultSecrets`: an implementation of
   `ko_control::SecretStore` over `Vault::{put_secret,get_secret,delete_secret,has_secret}`.
   Export it. Tenant model settings must work unchanged on top of it.
3. **Erasure through the runtime.** `TenantRuntime::erase_source(ctx, id)` and
   `erase_person(ctx, person)`: call the graph, then enqueue the job that already settles
   beliefs, conflicts and packs after a change (find it; add `Job::Settle` only if none fits),
   write a ledger entry naming who erased what (ids only, never text), and remove the erased
   sources' claims from the index (item 4).
4. **Index.** `RuntimeParts` gains `index: Option<(Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>)>`.
   When present: after every ingest commit and every other commit the worker makes that
   changes claims, run `Indexer::apply`; pass the index to `AnswerEngine::with_index` and
   `ConflictEngine::with_index`. Add `Job::Reindex { tenant }` calling `Indexer::rebuild`.
   A failing index or embedder is logged and never fails ingest or an answer. Embedding calls
   are metered like other model calls. Without an index everything behaves as today.
5. **A queue that can fail.** `JobQueue::enqueue` returns `Result<u64, QueueError>` (typed,
   `thiserror`). The in-memory queue never fails. Callers propagate the error; an API caller
   must answer 503 rather than report success for work that was not queued.
6. **Connector sync reads through the vault.** `load_existing` in `sync.rs` compares against
   opened source text (`Graph::open_source` or a `View`), not the raw stored node, so sealed
   sources are not rewritten on every sync and deleted items are still shredded.
7. **Crash repair.** On `Runtime::tenant(id)` first use after start, or as `Job::Repair`:
   find sources that were committed but never ingested (no claims and no ingest marker; use
   whatever marker ingest already writes, add one if there is none) and enqueue their ingest.
   Idempotent.

## Acceptance tests (in `crates/worker/tests/`, offline)

- `sources_are_sealed_by_default_and_readable_through_views`
- `provider_key_survives_a_new_runtime_over_the_same_vault` (DirBlobs in a temp dir)
- `erase_source_retracts_settles_and_logs_without_text`
- `erase_person_erases_every_source_they_authored`
- `ingest_updates_the_index_and_answers_find_a_paraphrase` (mock embedder; a question sharing
  no word with the claim still cites it)
- `index_failure_does_not_fail_ingest`
- `enqueue_failure_is_an_error_not_a_success`
- `resync_of_unchanged_sealed_sources_writes_nothing` and
  `deleted_item_is_shredded_with_a_vault` (connectors)
- `repair_enqueues_ingest_for_an_uningested_source_once`

All existing tests keep passing. `backends/omnigraph` still builds
(`cd backends/omnigraph && cargo clippy --all-targets -- -D warnings`); never `cargo clean` it.
