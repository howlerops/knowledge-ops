# ko-interview

Interview agenda, sessions, extraction, autonomy policy.

Read the root `AGENTS.md` first. The spec for this crate is in `docs/specs/` (see `docs/LEDGER.md`
for which one). Invariants and commands specific to this crate are added below by the agent that
implements it.

## Commands

    cargo test -p ko-interview
    cargo clippy -p ko-interview --all-targets -- -D warnings

## Invariants (modules agenda, autonomy, session; spec 0015)

- `autonomy::decide` is pure. Rate limit wins; `SensitiveTopic` is never waived by trust;
  trust waives only `SeniorInterviewee` and doubles the campaign limit.
- Question ids are UUIDv5 of the question text, so `find_gaps` is idempotent and returns only
  the ids it created in this call.
- Interview state lives on the Interview node. Extra props: `transcript` (array of
  `{speaker:"interviewer", text}` and `{speaker:"interviewee", source}`). Interviewee text is
  never copied into the node, only the source id (the source may be more confidential).
  `Interview.topic` is stored normalised (trimmed, lowercase).
- Topic trust counters are an internal node (type `TopicTrust`, label `internal`, id UUIDv5 of
  the normalised topic); only the system reads or writes them.
- Identity is checked on the system's view of the interview (so a stranger gets
  `NotInterviewee`, not `UnknownInterview`). Writes then go through `Graph::tx` as the caller,
  except when the caller is not cleared for the labels being written (e.g. a confidential
  reply, a confidential topic); then the system writes on their behalf after the identity check.
- `approve`/`reject` check `Action::ApproveInterview` as the caller, then write as the system,
  because the interview sits in the interviewee's PersonProfile scope which a lead cannot write.
- `reply` commits the Source before calling the model; `start` calls the model before
  committing (a failed start leaves the interview `Scheduled`).
- Tests share `tests/common/mod.rs`.
- Scopes (spec 0023): the Interview node stays in the interviewee's PersonProfile scope. Each
  reply Source is scoped to the Tenant scope plus the Team scope of every team the interviewee
  is `member_of` (when that scope exists), never the profile scope, so derived claims are
  company knowledge and conflicts between people are resolvable. Only labels (topic,
  `confidential`) restrict them. A missing Tenant scope fails the reply with a `Graph` error.

## Pause and index (spec 0050)

- `Sessions::pause`/`resume`/`is_paused`: a pause is the `paused` prop on an `Active` Interview
  node (`InterviewStatus` is a kernel enum and has no `Paused`), interviewee only, idempotent,
  `WrongStatus` unless `Active`. `reply` on a paused session is refused with
  `WrongStatus { expected: "Active and not paused", .. }` before anything is stored or any model
  is called (no new `InterviewError` variant: `ko-api` matches it exhaustively). `complete` still works.
- `Pipeline::with_index(index, embedder)` gives the ingest conflict check the same
  nearest-by-meaning candidates as `Detect` jobs. `embedder` must be the one the index uses.

## Ingest rules from the eval passes (specs 0054, 0055)

- A claim whose object would be its own subject (a derived entity folded into its base node) is
  kept as a value claim: `object_value`, else the derived entity's `value` prop, else the
  statement. Before this, every later statement of the same shape was discarded as a duplicate
  and the second side of a disagreement was lost.
- A derived-entity claim that restates a plain value claim of the same source and subject is
  skipped. Local refs such as `e2` never appear in a stored statement (`fill_refs`).
- `supersedes` is honoured only when the new source has the same author as every source of the
  old claim and the same "according to X" attribution (`same_voice`). Another person's statement
  is never a correction; it is its own claim and conflict detection decides the rest.
- A `subject` or `object_ref` that is not a known ref is resolved by entity name (`name_refs`),
  so claims attach to the entity and not to a new Topic of the same name.
- Statements that only say something is absent from the source are not stored
  (`is_absence_statement`).
- Tests: `tests/ingest_second_side.rs`.
- Spec 0057: a claim may carry `corrects`, the exact statement of an earlier claim of the same
  reply. It is honoured only for the same author, entity and attribution
  (`in_reply_corrections`); nothing is guessed from wording. A corrected claim is handled
  after the others and written superseded only when its correction was actually stored.
  `ingest` refreshes packs once for all its commits (`PackBuilder::refresh_many`).
- **0059.** A declared entity whose name is another entity's name of the same type plus or
  minus only the type's name or a generic noun (`GENERIC_NAME_WORDS`) is that entity, in
  either order, when exactly one matches. A claim from a non-English source that still has
  a word of the source (`translate.rs`) is sent back once for rewording; the result is
  stored whatever it is.

## Extraction that loses nothing (spec 0060)

- A cut reply (`ModelError::Truncated`; on glm-5.4 the reasoning tokens use the 8,000-token
  budget, the content is not long) splits the window: by source, then at a sentence boundary,
  then (one sentence of 160 characters or more) at a clause. Depth is bounded by
  `MAX_SPLIT_DEPTH`; after a cut, windows over three quarters of the cut one are split before
  they are sent. What cannot be split is in `skipped` ("too long ... skipped").
- `resolve_entity` finds the entity a name in a claim means: an exact name, else the 0056
  extension rule and the 0059 twin rule, among the entities of the reply and the stored domain
  entities. Subjects and objects both use it, so a claim in a later part that names an entity
  of an earlier part (not declared again) does not make a Topic. An object that still does not
  resolve keeps the claim as a value claim with the name (reported in `skipped`).
- Every item of a reply is stored or has a line in `skipped`: also a claim that only
  corroborates an existing one ("already recorded") and an entity reference used twice.
- Tests: `tests/ingest_loses_nothing.rs` (the fifteen customers, the Redwood names).

## Erasing an interviewee's sessions (spec 0072)

- `erase.rs`: `erase_person_interviews(&Graph, ctx, person, now)` (`Action::Erase` or system) blanks
  the `text` of every `interviewer` entry of the `transcript` prop of interviews whose
  `interviewee` is the person (and any `summary`/`summaries` prop; none is written today). An
  `interviewee` entry holds only a source id (the words are in the source, shredded by the person's
  erasure) and stays. One commit with `ErasureMark::text`. Idempotent.

## Reply halves (spec 0073)

- `Sessions::reply` = `store_reply` (checks, Source and transcript entry, no model call; returns the
  `SourceId`) then `next_message(ctx, interview, upto, now) -> Option<Turn>`. `ask_model` is the one
  place the interviewer prompt is built; `start` uses it too.
- `next_message` shows the model the transcript up to and including reply `upto`, writes the
  interviewer entry (`{speaker, text, done}`) right after it pinned to the head it checked
  (`tx_on_behalf_at`, retried on `HeadMoved`), and returns `None` without a model call when the reply
  is gone, already answered, or the interview is not `Active`. It does not check `paused`: a reply
  stored before a pause is still answered. A failed call stores nothing, so it can be retried.
- The worker (`interview_work.rs`) calls both halves and carries no prompt. Tests:
  `tests/session_reply_halves.rs`.

## Ingest cost does not grow with the tenant (spec 0127)

`Extractor::extract_batch` reads, per window, at the pinned head:

- Claims by subject, not by type: `claims_about` = `edges_to(subject, about)` then `get_node` per
  claim (it keeps only `Claim` nodes whose `subject` is that node). Used by `listed_claims`
  (the known entities of the request) and by `KnownClaims` (the subjects a claim of the reply
  lands on, read when first needed, never for an entity this window creates). Cost grows with
  the claims about those subjects, not with the tenant. A claim has an `about` edge to its
  subject whenever the subject exists when it is written (`Tx::assert_claim`); a claim written
  some other way without that edge would not be seen as a duplicate.
- Scopes by id (only those of the window's sources and the entities it touches), not `records_of::<Scope>`.
- Open questions are listed only when the window has a question to store.
- Whole-type listings are read once per type per window (`TypeListings`), also by `resolve_entity`.

Left, because `Store` has no read that would make them independent of tenant size (do not add
one from here): `nodes_by_type` of `Person` (declared person), of each declared entity's type, of
every domain type (derived-entity base search), of `Topic`, and of every ontology type in
`resolve_entity`: all grow with the entities per type; `records_of::<Question>` (open-question
text comparison; grows with the questions per tenant). A read of nodes by type and name (or a
name index) would remove the first group; questions need a read by text or an edge from the
question's target. The steps after extraction (`ConflictEngine::detect` and `sweep`,
`BeliefEngine`, `PackBuilder`) are in other crates.
Test: `tests/ingest_independent_of_tenant_size.rs` (counting store, 10 against 2,000 unrelated records).

## Reads by property (spec 0130)

- `claims_about` is now `Store::nodes_by_prop(Claim, "subject", "<node uuid>")`, kept to claims whose
  decoded `subject` is the node, sorted by claim id. A `Claim` node is a flat JSON object (`{"subject":
  "<uuid string>", "predicate", "object", "statement", "kind", "status": "active", "belief", ..}`; `id`
  is the node id). It no longer goes through the `about` edge, so a claim written without one is seen
  (test `a_claim_without_its_about_edge_is_seen_as_a_duplicate`). The 0127 note above about a missing
  edge no longer applies. Cost: one read, grows with the claims about the subject (indexed on Postgres;
  `MemoryStore` filters a type listing, which is a test store).
- Left as whole-type listings, because today's match is not an exact match on a stored property and an
  exact read would change results: `Person` by `display_name` (`norm` = trim + lowercase),
  each declared type and every ontology type plus `Topic` by `name` (`norm`, and the 0056/0059 extension
  and twin rules, which need every name of the type; `ingest.rs` `TypeListings::get`, used by the
  declared-entity step, the derived-entity base search and `resolve_entity`), and `records_of::<Question>`
  (open questions compared by `norm(text)`, any target). A stored normalised property (`name_key`) would
  not be seen on nodes written before it, nor by other writers, and the twin rules still need the whole
  type, so none was added. What would remove them: a store read by a normalised name (a functional index
  on `lower(trim(props->>'name'))` and a trait method for it), plus a read of open questions by status.

## Packs on a delay (spec 0164)

- `Pipeline::without_pack_refresh()` makes `ingest` skip the pack rebuild at the end of `settle_commits`
  (`refresh_packs` false: it returns `(beliefs_updated, 0)`). `settle` (erasure) always rebuilds. Default unchanged.

## An ingest job that survives a save (spec 0172)

- The problem (spike 0171, section 7): `extract_batch` pins the head, reads, calls the model and only then commits, so under
  live saves the commit lost the head again and again and the worker ran the whole job from nothing. Now a window is
  `plan` (read at the head, build the request, model call, rewording) and `write_window` (build the commit from the reply,
  reading at the head the transaction is pinned to). On `HeadMoved` at the commit, if `ko_conflict::repin::only_adds_unread`
  holds for the commits between the head the window was planned at and the new head (watched: the job's sources), the same
  reply is written again with a transaction pinned to the new head: no model call, nothing extracted again. At most
  `MAX_REPINS` (32) times per commit; past it, or for any other commit in between, the `HeadMoved` error is returned and the
  worker plans the job again (its bound unchanged).
- Why `write_window` reads again instead of keeping the change set: `ko_graph::Tx` is pinned to its head and has no way to move
  it. The reads (type listings, claims by subject, scopes) are the same as on the first try and cost no model call; a
  `Tx::repin(new_head)` in `ko-graph` would save them (not done: not this crate).
- What an ingest result depends on, and how each item is checked against the commits in between (a commit passes only if it
  adds a Source that did not exist or changes a `CaptureProposal`, `Thread` or `Turn`, with edges only between those or to a
  Scope; everything else, a deletion, a merge and a log that cannot be read send the job to plan again):
  - the window's sources: text, labels, scopes, erasure state, author. Source nodes by id. A source that changes is an existing
    Source node, so not harmless; the job's sources are also `watched`. Erasure is a commit that changes the Source node.
  - the ontology the request describes and validates against: `OntologyType`/`OntologyRelation` nodes, not allowed to change.
  - the entities listed (`Already known entities`) and every whole-type listing the write reads (`Person`, domain types, `Topic`,
    ontology types in `resolve_entity`): nodes of those types, not allowed to change. A new entity or person of the type, a
    renamed one, a merged one: not harmless.
  - the claims listed to the model (`Current claims about those entities`, 10 an entity, 60 in all) and matched against
    (duplicates, corroboration, supersession, `corrects`): Claim nodes by `subject`. A claim added, changed, retracted, superseded
    or deleted on a subject the group writes: not harmless. The numbers in `supersedes` mean the listing the model saw, and
    the listing cannot have changed.
  - open questions compared by text: Question nodes, not allowed to change.
  - the scopes the window's entities and sources touch: Scope nodes, not allowed to change.
  - settings: none are read by extraction; a Role or Person change is not harmless either.
  - the conflict step's reads: see `crates/conflict/AGENTS.md` (spec 0172), checked the same way by `detect` itself.
- Erasure and retraction: an erased source or a retracted/superseded claim is a changed node, so the job plans again, and the
  new plan loads the sources at the new head (a shredded source is dropped) and lists only active claims. Purges
  (`PurgeErased`, a rewrite of history under unchanged commit ids) run as a job on the tenant's lane (specs 0165, 0168), as
  does the ingest job, so one cannot start while the other holds the lane in this process; the erasure itself is a commit
  before the purge, and it is in the log. A purge by another process would not be seen (the assumption of every read scope).
- Between windows: a window checks the commits since its own plan. `loaded` (the sources) and the ontology are read once at the
  start of `extract`, as before; a window never sees an erasure that landed between two windows (it could not before: erasure
  is on the lane too).
- `Pipeline::settle_commits` scores again when the belief commit loses the head (any writer): scoring reads the claims at the head
  and makes no model call, so it is simply run again, at most `MAX_REPINS` times.
- Not changed: `Pipeline::ingest` after a failure in a late stage still reruns from the worker with the earlier windows'
  claims "already recorded", so a rerun does not detect conflicts for them (the claim list of the report is empty). This
  predates 0172; the re-pins make the late stages lose far less often.
- Tests: `tests/ingest_survives_saves.rs` (racers on `Racing`, `tests/common/racing.rs`).

## Chat load does not rerun ingest (spec 0176)

- No change in `src/`. `ko_conflict::repin::only_adds_unread` now also lets through a `ThreadSummary` or `TopicStats` node and a
  new `People` scope that no source of the job is in (what each `ko-chat` commit writes, what reads it and the rule:
  `crates/conflict/AGENTS.md`, spec 0176). A changed existing scope, a new scope of another kind (a connector's `Tenant` scope is found
  by kind), and anything off the list still send the job to plan again. The "what an ingest result depends on" list above is
  unchanged: the scopes the window's entities and sources touch are read by id, so a scope no source or entity is in is never read.
- `Pipeline::conflicts` checks go out together: `ko_conflict::MAX_CONCURRENT_CHECKS` is 32 (was 8); see `crates/conflict/AGENTS.md`.
- Tests: `tests/ingest_survives_saves.rs` (`chat_commits_that_land_before_each_commit_do_not_redo_the_job`: hand-built commits with the
  shape of `ko-chat`'s, 1, 6 and 25 before the extraction, detection and belief commits; `a_changed_scope_or_a_new_scope_of_another_kind_plans_the_job_again`).
