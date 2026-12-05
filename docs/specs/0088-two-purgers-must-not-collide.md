# 0088: Two purgers must not collide, and a loser must not delete the winner

- **Wave:** 39
- **Crates:** the backend in `backends/omnigraph`
- **Depends on:** 0087
- **Plan reference:** `docs/adr/0006-omnigraph-store-mapping.md` (addendum 2026-12-04)

## Goal

Spec 0087's race test showed that two purgers of one tenant on an object store both
build into the same prefix (`graph.omni.g<N+1>`): the engine fails both before the
conditional pointer write is reached, the purge never succeeds under overlap, and the
clean-up paths (`remove(new_name)` after a failed rebuild, `sweep` of the next
generation at the start) can delete a generation another purger is building or has just
made live.

## Files you own

`backends/omnigraph/src/**`, `backends/omnigraph/tests/**`, `backends/omnigraph/AGENTS.md`,
`docs/adr/0006-omnigraph-store-mapping.md` (append an addendum only), `scripts/real/s3*`.

## Behaviour

1. Each purge attempt builds under a name no other attempt can choose (generation number
   plus a random attempt id). The pointer names the full name. Existing roots whose
   pointer names `graph.omni` or `graph.omni.g<N>` keep working with no migration.
2. An attempt deletes only what it built, or generations that the pointer provably no
   longer names and that are not newer than the live one being replaced by this attempt.
   Nothing deletes a prefix because of its number alone.
3. Abandoned builds (a crashed attempt) are swept by a later purge only when they are
   older than a stated age (default one hour, from the newest object's timestamp in the
   prefix, or a marker object written first), never when they might be in progress.
4. With two purgers started together on an enforcing server: exactly one swap wins; the
   loser ends with the documented lost-race outcome (or finds nothing to do), deletes only
   its own build, and the live generation is complete. On local disk the single-process
   rule is unchanged.
5. The same holds on a server that does not enforce conditions only in the sense that
   nothing is deleted that the pointer names at the time of deletion (re-read the pointer
   before any delete of a generation).

## Acceptance tests

- `tests/real_s3.rs` race test green on the simulated bucket variant you add to
  `tests/purge_objects.rs` (same assertions, many rounds, with yields injected between the
  steps so that every interleaving of build, swap and clean-up is covered deterministically
  through the existing failpoints or new ones).
- `a_loser_never_deletes_the_live_generation`
- `an_abandoned_build_is_swept_only_when_old`
- `an_old_style_pointer_still_opens`
- All existing tests unchanged and green; `scripts/real/s3.sh` exit 0 on Garage.
- The `s3` workflow green against MinIO (run by the lead).

## Out of scope

Several server processes per bucket as a supported deployment.
