# ko-conflict

Epistemic conflict detection and resolution workflow.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-conflict
    cargo clippy -p ko-conflict --all-targets -- -D warnings

## Invariants

- Spec: `docs/specs/0012-conflict.md`. Only active `Fact` claims take part; perceptions never conflict.
- `detect` requires a system ctx (`Graph::system_store`), reads at the branch head, builds all
  changes in memory and writes ONE commit (`Cause::System { job: "conflict-detect" }`) with
  `expected_head`; a model error aborts before any write. No changes => no commit.
- Idempotence comes from edge checks: `contradicts` is checked in either direction, `supports`
  directionally, against the store and against edges pending in the same call.
- A new claim is compared with every other eligible claim except new claims LATER in the call
  list, so a pair of new claims is handled once (earlier claim is "E", later is "N").
- Conflict `claims` = `[E, N, ...]`; labels/scopes are the union over claims (widened when a
  conflict is extended); owner and question target come from E's subject at creation only.
- With `use_model` and `neighbours > 0` the structural rule only nominates candidates: the model's
  `contradicts` is the verdict (`use_model == false` or `neighbours == 0`: structural verdict as before).
  Candidates (cap `neighbours`, default 12): structural matches, then round-robin over same subject,
  linked subjects (any edge), statements naming the subject, lexical neighbours, and
  `with_index` nearest-by-meaning claims (best effort). A truncated or schema-violating check is "no findings".
- A new contradiction between claims in two open conflicts merges the newer into the older (claims,
  labels, scopes unioned; newer conflict, its spawn edge and open question deleted).
- Model prompt numbers candidates 0-based (`[0] statement`); out-of-range indexes are ignored.
- `resolve`/`open` act as a person through `Graph::view`/`Graph::tx`: unreadable conflict =
  `UnknownConflict`; check order is permission (`ResolveConflict`), owner/admin, already
  resolved, winner membership. Non-person principals get `NotOwner`.

## Withdrawn sides (spec 0050)

- `ConflictEngine::close_withdrawn(sys_ctx, branch, now)`: for open conflicts with a `Retracted`
  claim. Fewer than two living claims: status `Dismissed`, no `resolution` (nobody decided), node
  prop `closed_reason` = `WITHDRAWN_REASON` ("a side was withdrawn"), its open/asked question
  `Dropped`. Two or more: stays open, `claims` without the retracted one. One commit
  (`conflict-withdraw`), none when nothing changed; idempotent. `ConflictStatus` is a kernel enum
  with no `Withdrawn`, hence the prop; `Record<Conflict>` drops it, so read the node to see it.

## Concurrent checks (spec 0057)

- `detect` works in three phases: candidates and prompts for every new claim (serial, reads only
  the stored head), the model calls (concurrent, at most `MAX_CONCURRENT_CHECKS` = 8 in flight,
  `futures` `buffered`, so replies come back in claim order), then the verdicts are applied and
  committed serially in the original claim order. The result equals the sequential one.
- A schema-violating or truncated reply is "no findings" for its own claim only. Any other model
  error aborts the whole detection before anything is written (the first one in claim order).
- The futures are boxed (`.boxed()`) and collected into a `Vec` before `buffered`: a lazy
  `iter().map(..)` stream makes the caller's `tokio::spawn` fail with "Send is not general enough".
