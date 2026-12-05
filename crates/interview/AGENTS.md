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
