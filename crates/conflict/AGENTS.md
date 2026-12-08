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

## No side left out (spec 0063)

- `ConflictEngine::sweep(sys_ctx, branch, now)` (also run at the end of `close_withdrawn`, which the
  worker's settle already calls; best effort there, errors are logged at warn): for every open
  conflict, active `Fact` claims with the same subject as any of its claims, not in it, with
  `asserted_at >= ` the conflict's oldest claim, are compared once against the conflict's eligible
  claims (cap `neighbours`), one model call per claim and conflict, concurrency `MAX_CONCURRENT_CHECKS`.
  A contradiction goes through `record_contradiction`, so the claim joins that conflict (or merges
  two), never opens a second one. Supports are ignored. `use_model == false`: structural rule.
- "Already swept" is the internal node `ConflictSweepMarker` (id = uuid v5 of the claim id, label
  `internal`, prop `swept` = conflict ids), written in the sweep's own commit (`conflict-sweep`).
  Only a usable reply marks it; a pass with nothing new makes no call and no commit.
- An unusable pairwise reply (truncated, schema violation) is remembered IN MEMORY in the engine
  (`Retries`): the next `sweep` runs `detect` for that claim again, at most `MAX_RECHECKS` (3)
  passes, then a warn line. Sweep checks with unusable replies stop after 3 attempts too. A restart
  forgets both counters (the pairwise reply is not stored: `detect` stays commit-free then).
- `resolve` also supersedes active facts about the winner's subject linked to the winner by a
  `contradicts` edge that are not sides of the conflict (and links `supersedes`).
- One info line per check (`purpose=conflict_check`, `phase` pairwise|sweep, claim, conflict,
  candidate count, `verdicts` = `claimid=relation,..`, `unusable`): ids only, no statement text.

## Erasing a person's notes (spec 0072)

- `ConflictEngine::erase_person_notes(ctx, person, now)` (`Action::Erase` or system) sets
  `resolution.note` to `[erased]` on every conflict whose `resolution.resolved_by` is the person,
  in one commit with `ErasureMark::text`. Winner, status, resolver and time stay. `Question` has
  no typed note (its text is generated), so nothing there is blanked. Idempotent.

## Reads by property (spec 0131)

- `detect` and `sweep` no longer list the Claim and Conflict types. `Run` (detect.rs) reads lazily and caches:
  claims by id (`ensure_claims`, one `get_node` each, a non-Claim node counts as absent), claims by
  subject (`claims_about`: `nodes_by_prop(Claim, "subject", <id string>)`), conflicts naming a claim
  (`ensure_conflicts_of`: `nodes_by_prop(Conflict, "claims", <id string>)`, element match on the array) and
  open conflicts (`ensure_open_conflicts`: `status` = `"open"` and `"in_review"`). Stored shapes are the serde
  JSON of the kernel types (ids are UUID strings, `ConflictStatus` is snake_case), so nodes written before
  this change are found as they are; no prop was added. Pinned by `stored_shape_is_what_the_reads_query`.
- Predicates are NOT matched by property: `norm(predicate)` (trim, lowercase) is a filter over the claims
  of the subject, never an index lookup.
- A conflict merged away in a run is remembered (`merged_away`) so a later read cannot bring it back; a
  read never overwrites a conflict already edited in the run.
- The one step that still lists a type: "statements naming the subject" in `gather_candidates` is a
  case-folded substring test over every statement (`ensure_all_claims`, one `nodes_by_type(Claim)`, only
  when the subject has a name/title/display_name of 3+ chars). It is not an equality on a stored property,
  so nothing indexes it. Needs: a store text-contains read, or dropping the source (a behaviour change).
- `sweep` is by design a pass over every open conflict (called after each ingest window by
  `ko-interview` settle and by the worker's settle through `close_withdrawn`): its cost grows with the open
  conflicts and the claims about their subjects, not with the tenant. `close_withdrawn` and `open` still list
  Conflict through `View::records` (graph crate; authorized reads): left, see the 0131 report.
- Test: `tests/reads_by_prop.rs` (call log on a 10 vs 2,000 record tenant).

## Text index candidates (spec 0143)

- A run on `main` of a graph with a `TextSearch` (`Graph::text_search()`) asks it for the lexical neighbours
  (types `Claim`, limit `4 * neighbours`, at least 8) instead of `Store::search_text`. Another branch, or a graph
  without one, uses the store.
- The "statements naming the subject" step no longer lists every claim when a `TextSearch` is there: it asks
  for the subject's name (types `Claim`, limit `max(8 * neighbours, 64)`, sorted by id) and applies the same
  case-folded substring test to those candidates. It can miss what the scan found: a claim that holds the
  name only inside a longer word (`Ann` in `Anna`), or, when more claims than the limit share a word with the
  name, those ranked below it. Without a `TextSearch` the old full listing (`ensure_all_claims`) runs.
- Tests run both ways: the shared world uses an index unless `KO_TEST_NO_TEXT` is set;
  `tests/text_index.rs` runs both explicitly.

## Conflicts naming a claim are read once (spec 0156)

- `Run::ensure_conflicts_of` reads the first `PER_CLAIM_READS` (2) claims of a run one at a time
  (one `nodes_by_prop(Conflict, "claims", ..)` each, no dearer than the alternative); the third
  claim makes it read the open and in-review conflicts once (`ensure_open_conflicts`, two `status`
  reads), and from then on no claim needs a read. Why that is the same: `open_conflict_of` only looks at
  open and in-review conflicts, so the resolved and dismissed ones the per-claim read also returned were
  never looked at; all reads are at the run's one head; `adopt_conflict` never overwrites an edited conflict
  and `merged_away` still keeps a merged-away one out. `sweep` reads the open conflicts first, so its
  `ensure_conflicts_of` calls cost nothing.
- Before: one read per distinct claim touched (51 for 20 new claims, 71 for 40 in `tests/conflicts_read_once.rs`);
  after: 4 (2 per-claim, 2 status) for any number of new claims. Not carried between `detect` and `sweep`
  (different heads, 2 reads each).
- `ConflictEngine::with_per_claim_conflict_reads()` (doc(hidden)) keeps the old path callable; `tests/conflicts_read_once.rs`
  compares both on generated tenants (8 seeds: conflicts of all four statuses, several naming one claim) and counts.
  `tests/common/logging.rs` is the logging store.
- Cost: with many open conflicts the one status read returns all of them (it grows with the open conflicts, not with
  the claims); `sweep` already does that by design.
