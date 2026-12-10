# 0023: Interview knowledge goes to the company scope; read-only ask for skills

- **Wave:** 6b (fixes found by the M1 demo test and by spec 0021)
- **Crates:** `ko-interview`, `ko-answer`, `ko-skills`; verified through `ko-api`'s `m1_demo`
- **Depends on:** 0015, 0016, 0018, 0021
- **Plan reference:** `docs/PLAN.md` section 4.3 ("everything else they say in interviews
  flows to team and company scopes under normal labels"), 6.3 (skills write no knowledge)

## Goal

1. **Scope of interview knowledge (spec 0015 was wrong).** Reply Sources currently take the
   Interview node's scopes, which is the interviewee's `PersonProfile` scope. Claims derived
   from them inherit it, so interview knowledge is visible only to the person and their
   managers, and a Conflict between two people's claims carries two profile scopes that no
   single principal can act in: nobody can resolve it (`m1_demo` step 7 fails with 403).
   Per the plan, what people say in interviews is company knowledge; only what they mark
   confidential is restricted (by label), and only their drafts are private.
2. **Read-only ask.** `AnswerEngine::ask` queues a Question on `main` when it cannot answer.
   A skill run that uses the `ask` tool therefore writes knowledge-side state, which skills
   must never do.

## Files you own

- `crates/interview/src/session.rs`, `crates/interview/tests/session_*.rs`,
  `crates/interview/tests/common/mod.rs`, `crates/interview/AGENTS.md`
- `crates/answer/src/**`, `crates/answer/tests/**`, `crates/answer/AGENTS.md`
- `crates/skills/src/engine.rs`, `crates/skills/tests/**`, `crates/skills/AGENTS.md`
- Read-only for you, but must end green: `crates/api/tests/m1_demo.rs` (do not edit it; if
  it still fails after your change, report exactly which assertion and why).

## Behaviour

**Interviews**

1. The `Interview` node itself (session metadata and the interviewer's side of the
   transcript) stays in the interviewee's `PersonProfile` scope with the topic labels, as now.
2. Each reply `Source` is scoped to the **Tenant scope** (`ScopeKind::Tenant`, found with
   `View::scope_for` / the graph; it is created by `Graph::bootstrap`), plus the Team scope
   of each team the interviewee is a `member_of` when such scopes exist. It is **not** put
   in the `PersonProfile` scope. Labels are unchanged: the interview's topic labels, plus
   `confidential` when the reply is flagged.
3. Therefore claims extracted from a reply (0014) are company knowledge readable by every
   member cleared for their labels, a Conflict between two people's claims is tenant-scoped,
   and a lead or admin (or the conflict's owner) can resolve it.
4. `mark_confidential` is unchanged (adds the label to the source).
5. If the tenant scope cannot be found the reply fails with a `Graph` error rather than
   silently writing an unscoped or personal source.

**Answering**

6. Add to `ko-answer` (additive; existing signatures unchanged):
   ```rust
   impl AnswerEngine {
       /// Like `ask`, but never writes: an unanswerable question is not queued.
       /// `Outcome::Unanswered.question` is then `None`.
       pub async fn ask_read_only(&self, ctx: &TenantCtx, question: &str, sink: &dyn StepSink,
                                  now: DateTime<Utc>) -> Result<Outcome, AnswerError>;
   }
   ```
   `Outcome::Unanswered { text, question }` and `Step::Unanswered { text, question }` change
   `question` from `QuestionId` to `Option<QuestionId>` (`Some` from `ask`, `None` from
   `ask_read_only`). Update the callers that match on it in `ko-skills` (yours); report any
   other caller that needs a one-line change (`ko-worker`, `ko-api`) rather than editing it,
   unless the workspace no longer compiles, in which case make the minimal mechanical change
   there and list it.

**Skills**

7. The `ask` tool in a skill run uses `ask_read_only`. Add the `ask` tool to the
   no-knowledge-writes test (`run_records_commit_with_skill_cause_and_writes_no_knowledge`),
   with a question the engine cannot answer, and assert no `Question` node was created.

## Acceptance tests

- `ko-interview`: `session_reply_sources_are_tenant_scoped_not_profile`,
  `session_reply_includes_team_scopes`; existing session tests updated only where they
  asserted the old scope (list them).
- `ko-answer`: `read_only_ask_does_not_queue_question`; existing tests updated for the
  `Option`.
- `ko-skills`: the extended no-knowledge-writes test.
- Workspace: `cargo test --workspace --no-fail-fast` has no failures, **including
  `m1_demo`**; `cargo clippy --workspace --all-targets -- -D warnings` is clean;
  `cargo fmt --all -- --check` is clean.

## Out of scope

Changing policy rules, changing the conflict or packs crates, editing the M1 demo test.
