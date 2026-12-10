# 0053: Erasure that leaves nothing readable

Wave 22. Depends on 0039, 0041, 0048. Found by the agent of 0048.

Erasing a source destroys its text and key and retracts the claims that rested only on it.
Two gaps remain:

1. **The retracted claim keeps its statement.** A statement is a paraphrase of the erased
   text. `GET /v1/nodes/{id}` still returns it to anyone who knows the id, and every older
   commit holds it.
2. **Erase, then fail to queue the settle.** `erase_source` erases first; if the queue is
   down the caller gets 503, and a retry answers `already_erased` without queuing a settle,
   so beliefs and packs keep stale numbers until something else settles.

## Files you own

- `crates/graph/**`
- `crates/worker/src/tenant.rs` (erasure functions only; another agent is adding file upload
  functions to the same file: touch only `erase_source` / `erase_person` and helpers you add)
- `crates/worker/tests/erasure.rs` (new)

## What to build

1. In `Graph::erase_source` / `erase_person`: every claim retracted because its last living
   source was erased has its `statement` replaced by the fixed text `[erased]`, its object
   value cleared, and a prop `erased_at` set, in the same commit. Entities that are left
   with no living claim and no other reference, and that were created from the erased
   sources only, are deleted in that commit.
2. **History.** Reads at an older commit (`View` at any ref, ledger diffs, `nodes` lookups)
   must not return the old statement either: when a view hands out a Claim at any commit and
   that claim is erased at head (`erased_at` present), it hands out the redacted form.
   Ledger entries for such claims show `[erased]` for before and after values. State in
   `crates/graph/AGENTS.md`, plainly, the remaining limit: the old statement bytes still
   exist in the store's history until a store-level compaction; sealing claim statements
   under per-source keys (so shredding covers them) is the complete fix and is not in this
   spec. Do not claim more than this anywhere.
3. Packs and index entries that contain an erased statement are already rebuilt by settle;
   add a test that after settle no pack text and no index entry contains it.
4. **Ordering.** `TenantRuntime::erase_source`: if queuing the settle fails, the error is
   returned as today, and a later call that finds the source already erased queues the
   settle again when the erasure commit has not been settled (mark settled erasure commits;
   use the smallest marker that works). Idempotent.

## Acceptance tests

`crates/graph/tests/`: `erased_claim_statement_is_redacted_at_head_and_at_every_older_commit`,
`ledger_diff_of_an_erased_claim_shows_no_text`, `claim_with_another_living_source_is_untouched`,
`orphaned_entity_from_erased_sources_is_deleted_but_shared_entity_stays`.
`crates/worker/tests/erasure.rs`: `no_pack_or_index_entry_keeps_an_erased_statement`,
`retry_after_queue_failure_still_settles`.
