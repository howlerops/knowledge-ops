# 0046: ADLC fixes found in use

- **Wave:** 19
- **Kind:** tooling
- **Depends on:** 0024, 0028

## Files you own

- `scripts/adlc`, `scripts/adlc_lib/**`, `scripts/adlc_runner/**`, `scripts/tests/**`,
  `docs/ADLC.md` (the commands section only)

## Changes

1. **`lane` and `verify` are unusable on a long-lived branch.** They diff against the
   merge-base with the default branch, so every earlier item's files show as out of lane
   (worker agents reported hundreds of false "OUTSIDE" lines on every item since 0026).
   Record the item's base when work starts and use it: `adlc start <id> --agent NAME`
   writes `work/started/<id>.toml` with the current HEAD commit (and is what `claim` calls
   after a successful claim); `lane`/`verify` use, in order: `--base`, the started record,
   the claim's base, then the merge-base. `adlc land` removes the started record.
2. **Shared working tree.** Several agents work in one tree here, so `lane` also flags
   other agents' in-progress files. Add `--mine <path>...` / `--owned-only`: report only
   changed files that fall inside *some other item's* lane as "another item's file" (a
   note, not a failure, when that item is currently started or claimed) and fail only on
   changed files that are in no started item's lane. Explain the rule in `docs/ADLC.md`.
3. **`verify` for items spanning crates and non-Rust work**: an optional `verify` list in
   the item file (extra commands, for example `node apps/ui/tests/run.mjs`), run after the
   cargo steps, each reported pass or fail.
4. **`adlc status`**: one screen: counts by status, what is started and by whom and for how
   long, what is ready, what is blocked and on which items.
5. **`brief`** mentions the started base and the `--owned-only` rule so workers stop
   reporting the false failures.

Tests for each (throwaway git repositories as in the existing tests). `./scripts/check.sh`
passes. Do not create `work/started` records in the real repository or change any work item.
