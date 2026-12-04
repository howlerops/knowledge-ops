# 0074: The Omnigraph backend purges erased history on object storage

- **Wave:** 34
- **Crate:** `ko-store-omnigraph` (`backends/omnigraph`)
- **Depends on:** 0067
- **Plan reference:** `docs/adr/0014-erasure-in-raw-storage.md`; `docs/adr/0006-omnigraph-store-mapping.md`

## Goal

The plan's production storage is S3 or R2. Spec 0067 purges erased history only for a
local-disk root (rebuild into `graph.omni.gN`, switch the pointer file `graph.current`,
delete the old directory); an object-store root answers `Unsupported`, so on the storage
the product is meant to run on, an erasure stays "pending" for ever. After this spec the
same rebuild-and-switch works on an object-store root.

## Files you own

`backends/omnigraph/**`, `docs/adr/0006-omnigraph-store-mapping.md` (a dated addendum only).

## Behaviour

1. On an object-store root, `purge_history` rebuilds the tenant's graph without the erased
   text under a new generation prefix, writes the pointer object, then deletes every object
   under the old prefix. The pointer write is the commit point.
2. Stopping at any step recovers on the next open (`recover()`): before the pointer write
   the half-built generation is deleted; after it the old generation is deleted. Use the
   existing `fail_purge_after(PurgeStep)` hook to show each.
3. After a purge, a listing of every object under the tenant's prefix, read in full, holds
   none of the erased text (the byte scan of spec 0067, over objects).
4. The pointer write must not lose a race silently: use a conditional put (if-none-match /
   version precondition) where the store offers it; where it does not, say so and document
   the one-writer rule it rests on.
5. Local-disk behaviour and its tests are unchanged.

## Acceptance tests

Run against an object store that needs no network: the `object_store` crate's in-memory
store or local-filesystem store if the engine can be opened on one, otherwise an S3
emulator started by the test on loopback. Say exactly which was used and what that does and
does not show about real S3 and R2 (listing consistency, conditional puts, delete limits).

- `purge_on_an_object_store_root_leaves_none_of_the_text_in_any_object`
- `a_purge_stopped_at_each_step_recovers_on_an_object_store_root`
- `the_pointer_switch_is_conditional_or_documented`
- the existing 11 tests pass.

## Out of scope

Running against real S3 or R2 (no credentials here). Several writers.
