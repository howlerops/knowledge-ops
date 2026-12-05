# 0024: ADLC, repo side: work items, claims, lane checks, generated ledger

- **Wave:** A1 (agent development lifecycle)
- **Kind:** tooling (no Rust crate)
- **Depends on:** nothing
- **Plan reference:** `docs/PLAN.md` section 9; owner decisions of 2026-12-02 (work and claims
  live in the repo with git as the lock; harness chosen per task from admin-defined profiles)

## Goal

Make the shared set of work machine-readable and safely claimable by many agents running on
different machines, with no service other than the git remote. Today the lead hand-writes
prompts, hand-edits `docs/LEDGER.md`, and enforces "stay in your lane" by instruction. After
this spec those are commands: any agent host can ask what is ready, claim it atomically,
get its brief, prove it stayed in its lane, verify, and record the landing.

## Files you own

- `scripts/adlc` (executable, Python 3.11+, standard library only) and `scripts/adlc_lib/**`
- `scripts/tests/**` (Python `unittest`)
- `work/**`
- `.github/workflows/adlc.yml`
- `scripts/check.sh` (add the `doctor` and Python test steps only)
- `docs/LEDGER.md`: only to insert the generated block between markers (see `ledger`)

Do not edit any `crates/**`, `docs/specs/**`, `docs/PLAN.md`, or `AGENTS.md`.

## Data model

All files are TOML (read with `tomllib`; write with a small serializer of your own for the
flat shapes below). One file per record so concurrent work never conflicts.

`work/config.toml` (admin-owned):
```toml
claims_ref = "refs/heads/adlc/claims"   # where claims live; never the default branch
remote = "origin"
lease_minutes = 240
shared_paths = ["Cargo.lock"]            # paths any item may touch

[harness.claude-code-standard]           # profiles defined by the admin; no secrets here
command = "claude"
model_tier = "standard"
[harness.claude-code-economy]
command = "claude"
model_tier = "economy"
```

`work/items/<id>.toml`:
```toml
id = "0012"
title = "Epistemic conflicts"
spec = "docs/specs/0012-conflict.md"
wave = "3"
kind = "code"                 # code | spike | fix | docs | tooling
depends_on = ["0006", "0008"]
owns = ["crates/conflict/**"]
crates = ["ko-conflict"]      # packages to verify; may be empty
harness = "claude-code-standard"
```

`work/done/<id>.toml` (written when an item lands, on the default branch, with the work):
```toml
id = "0012"
commit = "b86de0d"
landed_at = "2026-12-02T00:00:00Z"
agent = "sonnet"
tests_passed = 16
notes = "..."
```

Claims live only on `claims_ref`, as `claims/<id>.toml`:
```toml
id = "0012"
agent = "host-3/pane-w1:p2"
claimed_at = "2026-12-02T10:00:00Z"
expires_at = "2026-12-02T14:00:00Z"
base = "<commit id of the default branch when claimed>"
```

**Status is derived, never stored:** `landed` if a done record exists; else `claimed` if an
unexpired claim exists; else `ready` if every dependency is landed; else `blocked`.

## Commands (`scripts/adlc <command>`)

| Command | Behaviour |
|---|---|
| `doctor` | Validates every item: required keys, spec file exists, dependencies exist, no cycles, harness is defined, `owns` globs are well-formed, done records refer to items. Exit 1 with one line per problem. |
| `list [--status S] [--json]` | All items with derived status. Fetches the claims ref unless `--offline`. |
| `ready [--json]` | Items that are `ready`, oldest wave then id. |
| `claim <id> --agent NAME` | Atomically claims. Exit 0 and prints the claim on success; exit 3 if already claimed (or landed, or not ready); exit 4 on other git failure. |
| `heartbeat <id> --agent NAME` | Extends `expires_at` by `lease_minutes`; only the holder may. |
| `release <id> --agent NAME` | Removes the claim; only the holder may (or anyone with `--force`). |
| `reap` | Removes expired claims; prints what it removed. |
| `brief <id>` | Prints the worker prompt for the item: the rules from `AGENTS.md` by reference, the spec path, the owned paths, the verify commands, the report format. Deterministic text. |
| `lane <id> [--base REF]` | Lists files changed between REF (default: the claim's `base`, else the merge-base with the default branch) and the working tree, including untracked files. Exit 1 listing each file outside `owns` + `shared_paths` + `work/done/<id>.toml`. |
| `verify <id>` | Runs `lane`, then for each crate: `cargo fmt -p C -- --check`, `cargo clippy -p C --all-targets -- -D warnings`, `cargo test -p C`. Prints a summary with tests passed; exit 1 on any failure. `--no-cargo` runs only the lane check. |
| `land <id> --commit SHA --agent NAME [--tests N] [--notes TEXT]` | Writes `work/done/<id>.toml` (does not commit) and releases the claim. |
| `ledger [--check]` | Regenerates the table between `<!-- adlc:begin -->` and `<!-- adlc:end -->` in `docs/LEDGER.md` from items and done records (columns: id, title, wave, kind, harness, status, commit). `--check` exits 1 if the file is out of date. |

## Behaviour

1. **Atomic claim without touching the default branch.** `claim` fetches `claims_ref` (it
   may not exist yet), builds a commit on top of it that adds `claims/<id>.toml` using git
   plumbing (`hash-object`, `mktree`/`read-tree` with a temporary index, `commit-tree`), and
   pushes that commit to `claims_ref` as a fast-forward only. If the push is rejected
   because the ref moved, it refetches and retries up to 5 times; if the claim file now
   exists and is unexpired, it exits 3. It never changes the working tree, the current
   branch or the user's index. An expired claim may be replaced.
2. The same mechanism serves `heartbeat`, `release` and `reap`.
3. Two agents racing to claim the same item: exactly one exits 0.
4. `lane` uses glob semantics where `**` matches any number of path segments and `*` does
   not cross `/`. Deleted and renamed files count as changes at both paths.
5. No command prints or stores credentials; `brief` never includes environment values.
6. Every command works from any directory inside the repository and fails clearly outside one.
7. Times are UTC, RFC 3339. `--now` (hidden flag) overrides the clock for tests.

## Backfill

Create items for every existing spec (0001 to 0024; spikes are `kind = "spike"`, 0019 and
0023 are `kind = "fix"`), with `owns`, `crates` and `depends_on` taken from each spec's
header and "Files you own" section, and done records for those listed as landed in
`docs/LEDGER.md` (use the commit ids there; where the ledger has none, find the landing
commit with `git log --oneline --grep "Land spec <id>"`). Then run `ledger` so the generated
block exists, leaving the hand-written sections of `docs/LEDGER.md` (Waves, Log) untouched.

## Acceptance tests

`python3 -m unittest discover -s scripts/tests` (each test builds throwaway git repositories
in a temp directory: a bare "remote" and one or more clones; no network):

- `test_doctor_reports_each_problem_kind`
- `test_status_derivation` (blocked, ready, claimed, expired claim is ready again, landed)
- `test_claim_is_atomic_across_two_clones` (3)
- `test_claim_does_not_touch_worktree_index_or_branch` (1)
- `test_claim_retries_when_ref_moves_for_another_item` (1)
- `test_heartbeat_release_reap_holder_rules` (2)
- `test_lane_globs_untracked_deleted_renamed_and_shared_paths` (4)
- `test_brief_is_deterministic_and_has_no_env`
- `test_land_writes_done_and_releases_claim`
- `test_ledger_generation_and_check`
- `test_doctor_passes_on_this_repository` (runs `doctor` on the real repo)

`scripts/check.sh` runs `scripts/adlc doctor`, `scripts/adlc ledger --check` and the unit
tests. `.github/workflows/adlc.yml` runs, on pull requests whose head branch is named
`work/<id>-*`, `scripts/adlc verify <id> --no-cargo --base origin/<base branch>`.

## Out of scope

Starting agents, containers, Herdr, any cloud service, opening pull requests (a later spec
builds the runner on top of these commands).
