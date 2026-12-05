# 0015: Interview agenda, autonomy policy and sessions

- **Wave:** 4
- **Crate:** `ko-interview` (modules `agenda`, `autonomy`, `session`)
- **Depends on:** 0006 models, 0008 graph, 0009 ontology
- **Plan reference:** `docs/PLAN.md` section 5.1

## Goal

The loop that captures tribal knowledge: decide what is worth asking and whom to ask, decide
whether the system may invite that person on its own, and run an adaptive conversation whose
turns are stored as Sources.

## Files you own

- `crates/interview/src/agenda.rs`, `autonomy.rs`, `session.rs`
- `crates/interview/tests/agenda_*.rs`, `autonomy_*.rs`, `session_*.rs`
- `crates/interview/AGENTS.md`

`Cargo.toml` and `src/lib.rs` are prepared by the lead; do not edit them. Another agent is
implementing `ingest` in this crate at the same time; do not touch its files and do not call
it (sessions hand back source ids; the caller runs the ingest pipeline).

## Public API (contract)

```rust
// ---------- agenda ----------
pub struct Agenda { /* Graph */ }
impl Agenda {
    pub fn new(graph: Graph) -> Self;
    /// Creates Questions for coverage gaps on `main` (system ctx). Deterministic, no model.
    pub async fn find_gaps(&self, ctx: &TenantCtx, now: DateTime<Utc>) -> Result<Vec<QuestionId>, InterviewError>;
    /// Open questions the principal may read, most valuable first, with their score.
    pub async fn ranked(&self, view: &View) -> Result<Vec<(Authorized<Record<Question>>, f64)>, InterviewError>;
    /// Who should be asked (system ctx).
    pub async fn interviewee_for(&self, ctx: &TenantCtx, question: QuestionId)
        -> Result<Option<PersonId>, InterviewError>;
}

// ---------- autonomy ----------
pub struct AutonomyPolicy {
    pub sensitive_labels: LabelSet,       // default: {confidential}
    pub senior_roles: Vec<String>,        // default: ["admin"]
    pub max_autonomous_campaign: usize,   // default 5 interviewees
    pub max_invites_per_person_per_week: u32, // default 2
    pub trust_min_samples: u32,           // default 5
    pub trust_threshold: f64,             // default 0.8
}
impl Default for AutonomyPolicy;
#[derive(Copy)] pub struct TopicTrust { pub approved_unchanged: u32, pub changed_or_rejected: u32 }
impl TopicTrust { pub fn score(&self) -> f64; pub fn is_trusted(&self, policy: &AutonomyPolicy) -> bool; }
pub struct AutonomyFacts { pub topic_labels: LabelSet, pub interviewee_roles: BTreeSet<String>,
                           pub campaign_size: usize, pub invites_last_7_days: u32,
                           pub trust: TopicTrust }
pub enum ApprovalReason { SensitiveTopic, SeniorInterviewee, LargeCampaign }
pub enum AutonomyDecision { Invite, NeedsApproval(Vec<ApprovalReason>), RateLimited }
pub fn decide(policy: &AutonomyPolicy, facts: &AutonomyFacts) -> AutonomyDecision;

// ---------- sessions ----------
pub struct Proposal { pub interviewee: PersonId, pub topic: String, pub questions: Vec<QuestionId>,
                      pub mode: InterviewMode, pub language: String, pub facts: AutonomyFacts }
pub struct Turn { pub interviewer: String, pub done: bool }
pub struct Completed { pub interview: InterviewId, pub sources: Vec<SourceId>, pub commit: Option<Commit> }

pub struct Sessions { /* Graph, Arc<dyn ChatModel>, AutonomyPolicy */ }
impl Sessions {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>, policy: AutonomyPolicy) -> Self;
    /// System proposes an interview; status follows the autonomy decision.
    pub async fn propose(&self, ctx: &TenantCtx, proposal: Proposal, now: DateTime<Utc>)
        -> Result<Record<Interview>, InterviewError>;
    /// A person starts an interview with themselves on a topic (always allowed).
    pub async fn self_start(&self, ctx: &TenantCtx, topic: &str, mode: InterviewMode,
                            language: &str, now: DateTime<Utc>) -> Result<Record<Interview>, InterviewError>;
    pub async fn approve(&self, ctx: &TenantCtx, interview: InterviewId, now: DateTime<Utc>) -> Result<(), InterviewError>;
    pub async fn reject(&self, ctx: &TenantCtx, interview: InterviewId, now: DateTime<Utc>) -> Result<(), InterviewError>;
    pub async fn decline(&self, ctx: &TenantCtx, interview: InterviewId, now: DateTime<Utc>) -> Result<(), InterviewError>;
    /// The interviewee opens the session and gets the first question.
    pub async fn start(&self, ctx: &TenantCtx, interview: InterviewId, consent_to_recording: bool,
                       now: DateTime<Utc>) -> Result<Turn, InterviewError>;
    /// The interviewee answers; the reply is stored as a Source and the next question returned.
    pub async fn reply(&self, ctx: &TenantCtx, interview: InterviewId, text: &str, language: &str,
                       confidential: bool, now: DateTime<Utc>) -> Result<Turn, InterviewError>;
    /// Marks an earlier reply confidential (interviewee only).
    pub async fn mark_confidential(&self, ctx: &TenantCtx, source: SourceId, now: DateTime<Utc>) -> Result<(), InterviewError>;
    /// Ends the session and returns the reply sources for the ingest pipeline.
    pub async fn complete(&self, ctx: &TenantCtx, interview: InterviewId, now: DateTime<Utc>)
        -> Result<Completed, InterviewError>;
    /// Topic trust recorded so far for a topic (system ctx).
    pub async fn trust(&self, ctx: &TenantCtx, topic: &str) -> Result<TopicTrust, InterviewError>;
}

#[derive(Debug, thiserror::Error)]
pub enum InterviewError { Graph(#[from] GraphError), Store(#[from] StoreError), Model(#[from] ModelError),
                          Ontology(#[from] OntologyError), Kernel(#[from] KernelError), Policy(#[from] PolicyError),
                          UnknownInterview(InterviewId), UnknownQuestion(QuestionId),
                          NotInterviewee, WrongStatus { expected: &'static str, found: InterviewStatus },
                          ConsentRequired, RateLimited }
```

## Behaviour

**Agenda**

1. `find_gaps` creates one open Question (priority 0.3, deterministic id from its text so
   reruns do not duplicate) for each: Goal with no claim about it or about any node that
   `serves_goal` it ("What should we know about <goal title>?"); domain ontology type with
   no nodes ("We have no <Type> recorded yet. Which ones matter and why?"); domain node with
   no claims ("What should we know about <name>?").
2. `ranked` score = `priority` + 1.0 if the question is `spawned_by` an open Conflict
   + 0.2 if its target node has no claims. Sorted by score descending, then id.
3. `interviewee_for`: the owner of the conflict the question was spawned by; else the Person
   the target is `owned_by`; else the person who asserted the most active claims about the
   target (ties by person id); else `None`.

**Autonomy** (pure)

4. `RateLimited` when `invites_last_7_days >= max_invites_per_person_per_week`; this wins.
5. Otherwise reasons are collected: `SensitiveTopic` when `topic_labels` intersects
   `sensitive_labels` (never waived); `SeniorInterviewee` when the interviewee holds a
   senior role, waived when the topic is trusted; `LargeCampaign` when `campaign_size`
   exceeds `max_autonomous_campaign`, or twice that when the topic is trusted.
   No reasons means `Invite`.
6. `TopicTrust::score = (approved_unchanged + 1) / (approved_unchanged + changed_or_rejected + 2)`;
   trusted when samples `>= trust_min_samples` and score `>= trust_threshold`.

**Sessions**

7. `propose` (system ctx) creates the Interview with status `Scheduled` on `Invite`,
   `AwaitingApproval` on `NeedsApproval`, and returns `RateLimited` (nothing written)
   otherwise. The Interview node gets the topic labels, the interviewee's PersonProfile
   scope, an `about` edge to each question, and its `topic` normalised (trimmed, lowercase)
   for trust accounting. Proposed questions become `Asked` when the session starts.
8. `approve`/`reject` need `Action::ApproveInterview` and status `AwaitingApproval`;
   approve moves to `Scheduled` and counts as `approved_unchanged` for the topic's trust,
   reject moves to `Cancelled` and counts as `changed_or_rejected`. Trust counters are
   stored on an internal node (label `internal`, type `TopicTrust`, deterministic id per
   normalised topic).
9. `decline` is for the interviewee only (`NotInterviewee` otherwise), from `Scheduled` or
   `AwaitingApproval`, to `Declined`.
10. `self_start` creates a `Scheduled` interview for the calling person, no approval, not
    rate limited.
11. `start`: only the interviewee; status must be `Scheduled`; voice mode requires
    `consent_to_recording == true` else `ConsentRequired` (text mode ignores the flag);
    sets `Active` and `consent_at`. The first interviewer message comes from the model
    (`Purpose::Interview`), given the topic, the question texts and the interview language,
    with a schema `{ message: string, done: boolean }`.
12. `reply`: only the interviewee; status `Active`. Stores a `Source { kind: InterviewTurn,
    content: Inline { text, language }, author: interviewee }` with the interview's labels
    (plus `confidential` when flagged) and scopes, a `derived_from` edge from the source to
    the Interview node, and then asks the model for the next message with the whole
    transcript so far (interviewer and interviewee turns in order). The interviewer's own
    messages are stored on the Interview node's props (`transcript`), not as Sources.
    The reply source is committed before the model is called, so a model failure loses no
    answer.
13. The system prompt tells the interviewer to: ask one question at a time, follow up on
    vague answers, speak the interview language, never reveal other people's statements, and
    set `done` when the questions are covered or the person wants to stop.
14. `mark_confidential`: only the source's author; adds the `confidential` label to the
    source (claims already derived are handled by the caller re-running ingest).
15. `complete`: interviewee or system; status `Active` to `Completed`; returns the ids of
    all reply sources in order. Completing twice is `WrongStatus`.
16. Writes by a person go through `Graph::tx` as that person; an interviewee can therefore
    always write their own replies but nobody else's.

## Acceptance tests

- `agenda_find_gaps_idempotent` (1), `agenda_ranked_boosts_conflict_questions` (2),
  `agenda_ranked_respects_view`, `agenda_interviewee_selection_order` (3)
- `autonomy_decision_table` (4, 5; table-driven), `autonomy_trust_score_and_threshold` (6),
  `autonomy_sensitive_never_waived` (5)
- `session_propose_follows_autonomy` (7), `session_approve_reject_update_trust` (8),
  `session_decline_interviewee_only` (9), `session_self_start` (10),
  `session_voice_requires_consent` (11), `session_reply_stores_source_before_model_call` (12;
  model error after the source is committed), `session_transcript_sent_to_model_in_order`
  (12, 13), `session_confidential_reply_labelled`, `session_mark_confidential_author_only`
  (14), `session_complete_returns_sources_once` (15), `session_only_interviewee_can_reply`
  (16)

## Out of scope

Extraction (0014), voice audio handling, Slack delivery, scheduling and reminders.
