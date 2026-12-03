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
