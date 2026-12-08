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

## Claims of a subject are read once, not per group (spec 0161)

- Why a group read 728 times: the conflict check of a new claim reads `Claim` by `subject` for the claim's own
  subject (needed: those records are the same-subject candidates) and for every node linked to it by any edge
  (`linked_nodes`). The nodes linked to a subject are mostly not subjects of anything: the sources and the claims
  made about it (edges from them) and the other entities. On the 0161 test tenant (60 subjects, 40 links each, 14 new
  claims) the 14 claims have 728 linked nodes between them, 622 of them subjects with claims (the rest are the claim
  nodes, which have none), 166 distinct; a run caches per subject, but each group is its own run (`detect`), so
  nothing was shared between groups. Of what such a read returns, only the first ids of the sorted eligible ones can
  be picked: `neighbours` (12) candidates in all, shared with the other sources.
- `carry.rs`: the engine keeps, per tenant, ids only: subject to its claims with one flag (eligible: active fact),
  and the set of nodes known to be the subject of no claim. A run takes it out (`Run::attach`), brings it to its head
  from the log (`Kept::advance`: the nodes the commits since changed, one `get_nodes` at the head and one at the old
  head; a claim is taken out and put under its subject; a node absent at the old head and present now is a new node,
  so a subject without claims), uses it for the linked subjects, and puts it back before `finish` (`Run::release`; a
  failed run drops it). A head the log cannot connect (a merge, a gap over 64 commits, over 256 nodes, a claim that does
  not decode) starts the memory again. A subject not known is read by `subject` and then known.
- Only the first `2 * neighbours` ids of the linked claims (sorted, eligible, not the new claim, not later new claims)
  are read as records, in one `get_nodes`: the round robin passes at most `neighbours` positions that pick and as many
  that are already picked. The same-subject read of the new claim's own subject stays (one per distinct subject).
- Caps per tenant: 50,000 subjects with claims, 200,000 claims, 500,000 known-empty nodes; past them the rest is read
  per subject as before. `ConflictEngine::forget_tenant(tenant)` drops it: the worker's purge must call it next to
  `packs.forget_tenant` (a purge rewrites history under unchanged commit ids, so the log cannot see it).
- Assumption: no claim names a node that did not exist at the time a claim naming it was committed (a dangling
  subject). A node created later than the memory's head is taken as a subject without claims.
- `ConflictEngine::with_per_subject_claim_reads()` (doc(hidden)) keeps the old path (every linked subject read in every
  run). Test: `tests/claims_of_subject_once.rs` (equivalence on 8 seeds x 4 runs with retracted, superseded and moved
  claims, then sweep; read counts of a warm group; log gap; `forget_tenant`).

## The memory is a handle the owner shares (spec 0165)

- 0161's memory lived in the engine, which the worker builds for every job. `ConflictKept` (`lib.rs`, `Clone`, `Arc` inside)
  is the same memory as a handle: `ConflictEngine::with_kept(kept)` makes the engine use it, so every engine given it shares
  one memory per tenant. An engine made without one has its own (as before). `ConflictKept::new()`, `with_max_tenants(n)`
  (default `DEFAULT_MAX_TENANTS` = 32; the least recently used tenant is dropped when a memory is given back), `forget_tenant`,
  `tenants()`, `sizes(tenant)`, `max_tenants()`, `holds_claim(tenant, claim)` (doc(hidden), for tests).
- `ConflictKept::scope(future)` (a `tokio::task_local!`): an engine made without `with_kept` uses the scope's handle inside it
  (the ingest pipeline builds its own engine). Order: `with_kept`, else the scope, else the engine's own.
  `ConflictEngine::forget_tenant` drops all three (its own, the given one, the scope's).
- `Carry::take` returns the tenant's epoch; `forget_tenant` bumps it; `put` drops a memory taken in an older epoch (a purge
  while a run holds it). A failed or cancelled run drops what it took: nothing half advanced is ever given back.
- Open conflicts carried too: `Kept` also keeps the node ids of the open and in-review conflicts once a run has read them by
  status (the sweep reads them in every run, `ensure_open_conflicts`); `advance` keeps them current from the changed nodes it
  already reads (a Conflict is read at the head and put in or taken out by its status). A later run reads those nodes with one
  `get_nodes` instead of the two `status` reads. More than `MAX_OPEN` (5,000): not kept, read by status as before. A conflict
  that does not decode makes `advance` fail, so the memory starts again. Results are the same: the nodes are read at the run's
  head, so no text is held.
- Not changed (spec 0165, Behaviour 7): `Retries` (`sweep.rs`, the unusable-reply counters of 0063) is still per engine, so with
  an engine per job "at most 3 passes" holds only inside one job.

## A detection that survives a save (spec 0172)

- `repin` (`pub mod`, `repin.rs`): `only_adds_unread(store, ctx, since, head, watched)` answers whether every commit after
  `since`, up to `head`, only adds what no job on the ingest path reads, and `commits_between` is the log read it rests on (the
  pattern of `moved_keys` in `ko-packs`, spec 0170). It is an allowlist: a commit is harmless when each node it changes is a
  `Source` that did not exist at the commit's parent, or of a type in `UNREAD_TYPES` (`CaptureProposal`, `Thread`, `Turn`: the
  API's save and chat writes; names, because `ko-chat` is a higher layer), and each edge it changes starts at such a node and
  ends at one or at a `Scope`. A deletion, a changed existing Source (an erasure, a marker), a claim, entity, conflict,
  question, ontology node, person, role, scope, a merge commit, more than 4,096 changed items, a head the log (64, then 2,048
  commits) does not connect, and anything not named make it `false`, and `false` is always safe (the caller plans again).
  `watched` are node ids that must not change at all. `MAX_REPINS` = 32. `UNREAD_TYPES` names a type only when the tenant's
  ontology (read at the new head) does not define a domain type of that name (`Turn`, `Thread` are valid domain type names).
  `since == head` is `false`: a head error without a moved head is the caller's, not something to write again onto.
- `detect` with a model: phase 3 now reads the verdicts into `(new claim, candidate, relation)` first (accounting, `log_check`
  and the unusable-reply counters happen once), applies them to the run, and commits. On `HeadMoved` at the commit, if
  `only_adds_unread(head planned at, new head, new claims)` holds, a fresh `Run` at the new head applies the same findings
  (it reads the claims and conflicts at the new head, so ids of conflicts and questions are new) and commits pinned to it:
  no candidate gathering and no model call again. At most `MAX_REPINS` times; past it, or for any other commit in between, the
  `HeadMoved` error is returned and the caller plans again (the worker runs the job again). Without a model
  (`use_model == false` or `neighbours == 0`) the structural verdicts are recorded while planning and nothing is repeated:
  a lost race is the caller's rerun as before.
- What a detection result depends on, and how each is checked against the commits in between: the new claims (watched ids and
  the Claim type), the candidates (claims by subject, linked subjects, statements naming the subject, the text index,
  nearest-by-meaning: Claim nodes, edges of subjects), the conflicts and edges read (`contradicts`, `supports`, conflicts naming
  a claim, open conflicts), the subject's title and owner (subject nodes, `owned_by`): every one is a node or edge of a type
  `only_adds_unread` does not allow to change, so a commit that touches any of them is not harmless. The carried memory
  (`Carry`) is released before the commit as before and brought forward from the log by the next run.
- Not done: `sweep` (settle) has the same shape (model checks, then one commit) but its errors are swallowed ("left for the
  next pass"), it makes model calls only for an open conflict with a claim about its subject not yet swept, and its apply step
  also writes markers; it was not given a re-pin. Tests: `tests/detect_survives_saves.rs`.
