# Agent guide

This repository is built by coding agents. Humans approve specs and merges. Read this file
fully before changing anything.

## Orientation

| File | What it is |
|---|---|
| `docs/PLAN.md` | The product and architecture plan. Source of truth for decisions. |
| `docs/ADLC.md` | The agent development lifecycle: roles, stages, gates, hosts. |
| `docs/LEDGER.md` | Build ledger. The Specs table is generated (`scripts/adlc ledger`); only the lead edits the rest. |
| `work/items/`, `work/done/` | One file per work item and per landing. Status is derived from them. |
| `docs/specs/NNNN-*.md` | One spec per work unit. Your task is always "make this spec's acceptance tests pass". |
| `docs/adr/` | Decision records. Add one before deviating from the plan. |
| `crates/<name>/AGENTS.md` | Crate-specific invariants. Update it when you implement the crate. |

## Rules for a worker agent

1. **Stay in your lane.** Edit only the paths your spec lists under "Files you own". Never
   edit another crate, the root `Cargo.toml`, `docs/LEDGER.md`, `docs/PLAN.md` or other specs.
   If you need a change elsewhere, stop and report it; do not make it.
2. **Do not run git commands that change state** (`add`, `commit`, `checkout`, `stash`,
   `reset`). Other agents share this working tree. The lead commits.
3. **The spec's "Public API" section is a contract.** Other agents are coding against it in
   parallel. You may add to it; you may not rename, remove or change signatures. If the
   contract is wrong, say so in your report.
4. **Dependencies.** Prefer `{ workspace = true }` dependencies already declared in the root
   manifest. If you need a new third-party crate, add it to your own crate's `Cargo.toml`
   with an explicit version and list it in your report.
5. **Tests are offline and deterministic.** No network, no wall-clock sleeps, no randomness
   without a fixed seed. Model calls in tests use the recorded/mock provider.
6. **No `unsafe`, no `unwrap()`/`expect()` outside tests,** no `todo!()` or
   `unimplemented!()` left behind. Errors are typed with `thiserror`.
7. **Tenancy invariant.** Any function that reads or writes tenant knowledge takes a
   `&TenantCtx`. Never add an API that reaches tenant data without one.
8. **Verify before you report.** All three must pass for your crate:

       cargo fmt -p <crate>
       cargo clippy -p <crate> --all-targets -- -D warnings
       cargo test -p <crate>

   Cargo builds share one `target/` directory, so a build may wait on a lock held by
   another agent. Wait; do not set a different target directory.
9. **Report honestly.** Your final message must list: files changed, the public API you
   exported, every deviation from the spec and why, new dependencies, and the tail of the
   test output. If something does not work, say so; do not weaken a test to get green.

## Layering

Crates may depend only on crates in a lower layer (enforced by `scripts/check_deps.py`):

    kernel
    store, policy, models, vault
    graph, ontology, control, auth, index, store-pg
    belief, conflict, packs, control-pg
    interview, answer, files
    skills, connectors, chat, voice
    worker
    slack
    api

Closed crates (`control`, `connectors`, `skills`, `control-pg`, `slack`, `store-pg`) must not be dependencies of open crates.

## Working an item

    scripts/adlc ready                 # what can be started now
    scripts/adlc claim <id> --agent <name>
    scripts/adlc brief <id>            # your complete brief
    scripts/adlc verify <id>           # lane check, then fmt, clippy, tests for the item's crates

`scripts/adlc lane <id>` fails if you changed a file outside the item's `owns` paths.

## Whole-repo check

    ./scripts/check.sh        # or: just check
