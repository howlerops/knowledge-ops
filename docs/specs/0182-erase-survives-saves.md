# 0182 (fix): an erase lands while saves keep landing

- **Wave:** 104
- **Crates:** `ko-graph`
- **Depends on:** 0172
- **Plan reference:** PLAN erasure; `docs/spikes/0181-refresh-beside-lane-measured.md` ("Bug found")

## Files you own

`crates/graph/src/sources.rs`, `crates/graph/src/erase_repin.rs` (new, optional),
`crates/graph/src/lib.rs`, `crates/graph/src/error.rs`,
`crates/graph/tests/erase_survives_saves.rs` (new), `crates/graph/AGENTS.md`.

## Problem

`Graph::erase_source_for` resolves the head, shreds the source's key, reads the source's
claims, orphaned entities and their packs at that head, and commits pinned to it. If any
other commit landed in between, the commit fails with `HeadMoved` and the call returns the
error (the API answers 409). Nothing tries again. Spike 0181: at 10 saves a second, 40 of
40 person-erase attempts over 34 s were refused, on the builds before and after 0180. After
each refused attempt the key is gone (by design: the text is unreadable at once) but the
claims taken from the source are still active and cited by packs, for as long as saves
keep landing. `Graph::erase_person` (the loop over a person's sources) stops at the first
such error. The same function serves file erasure (`ko-files`) and connector sync.

An erase is a person's legal request. It must not lose to ordinary traffic.

## What to build

1. **The erase is committed again at the new head when it loses it**, inside
   `erase_source_for`, until it lands. Keep "key first". Two cases after `HeadMoved`:
   - *The commits in between touched nothing the erase read or writes*: commit the same
     change set pinned to the new head, with no re-read. What the erase read: the source
     node; `derived_from` edges into the source; each claim on those edges and the other
     sources of each such claim (`has_living_source`); the entities and edges
     `orphaned_entities` looked at; pack nodes when entities are deleted; the principal's
     permission inputs (`authorize_erase`). Decide this from the store's log between the
     two heads (`Store::log`, and the per-commit change listing the store offers:
     `ko_conflict::repin` shows how it is read, but `ko-graph` is a lower layer and must
     not depend on it; write what you need here). When the log cannot say (a merge, a gap
     longer than the scan, too many changes), it is the second case.
   - *Otherwise*: read again at the new head and build the change set again (the body of
     the function as it is, without shredding again and without failing on a source whose
     key is already shredded but whose node is still sealed).
   Bound the loop generously (an erase should out-wait saves: at least 64 commits) and make
   each attempt cheap enough that it wins: the first case is one log read and one commit.
   If the bound is reached, return a typed error that says the erase is not complete and
   is safe to repeat (keep the 409 mapping in the API working: do not rename existing
   error variants; you may add one).
2. **`erase_person` finishes what it can.** It still authorises every source before the
   first erase. If one source's erase fails after others succeeded, the error must not
   lose the ones that were erased: say in the report how the caller learns what was done
   (the existing `PersonErasure` on a repeated call reporting `already_erased` may be
   enough; show it with a test).
3. **A repeated call after a failed attempt completes the erase**: the source's key is
   shredded, its node is still sealed, its claims are active. The call writes the
   tombstone and retracts the claims (the code's comment says so; test it).
4. Do not change what a landed erase writes (same nodes, marks and metadata as now), the
   authorisation rules, or any public signature.

## Tests (offline, deterministic, in-memory store; `crates/graph/tests/erase_survives_saves.rs`)

- A store wrapper that lands one unrelated commit (a new `Source` with a claim of its own)
  just before each of the first N commits of the erase, N = 1, 5 and 40: the erase lands,
  one erase commit in the log, the unrelated commits are intact, the erased source's
  claims are retracted and redacted, and for the harmless case no node was read again
  between attempts (count reads in the wrapper).
- The intervening commit adds a new claim derived from the source being erased (an ingest
  finishing late): the erase reads again and that claim is retracted too.
- The intervening commit gives a claim of the erased source a second living source: the
  claim is kept, as a fresh read would keep it.
- The intervening commit erases the same source: the call returns `already_erased`.
- The bound: a wrapper that always wins makes the call return the typed error after the
  bound, with the key shredded; a later call with no interference completes it.
- `erase_person` with three sources where the head moves during each: all three erased.
- The existing `erasure.rs`, `erase_marks.rs`, `purge.rs` and `vault.rs` tests pass
  unchanged.

## Acceptance

`scripts/adlc verify 0182` passes. Also run `CARGO_INCREMENTAL=0 cargo test -p ko-api -p
ko-files -p ko-worker` (with `KO_TEST_DATABASE_URL` set for the first) and report the tail:
those crates call the function. Report: the rule you used for "touched nothing", every
public addition, deviations, and anything you found about erasure that is still wrong
(for example a window where a late ingest adds a claim from an erased source after the
erase landed: say whether existing code covers it, do not fix it here).
