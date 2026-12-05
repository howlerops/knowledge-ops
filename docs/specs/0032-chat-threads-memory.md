# 0032: Conversations that carry context, remember, and teach the graph

- **Wave:** 12
- **Crates:** new `ko-chat`; additive changes in `ko-kernel`, `ko-policy`, `ko-graph`,
  `ko-models`, `ko-answer`
- **Depends on:** 0008, 0014, 0016, 0023
- **Plan reference:** `docs/PLAN.md` sections 4.3, 6, 7; owner decisions of 2026-12-02 (below)

## Goal

Today every question is answered alone. This spec makes a chat a real conversation and a
source of learning, at three levels:

1. **Thread context.** Follow-ups understand what came before: the server stores threads,
   rewrites a follow-up into a standalone question, keeps the entities and evidence of the
   conversation in focus, and summarises long threads.
2. **Personal memory.** The assistant remembers what each person tells it about themselves
   and how they like answers, across threads. On by default, shown when created, listed,
   editable, deletable, and private to the person.
3. **Company learning.** When someone states or corrects a fact in chat the assistant offers
   to save it to company knowledge; "this is wrong" on a citation starts a correction;
   answers can be rated; gaps and popular topics are counted so the system works on what
   people actually ask.

Owner decisions this implements:

- Chat-stated facts: **offered, one click to save**; never saved silently.
- Personal memory: **on, visible and editable**.
- Thread visibility: **the owner, anyone they share it with (viewers), anyone they invite
  (participants)**. Nobody else: not managers, not admins.
- Learning loop: **all of**: "this is wrong" on a citation, unanswered questions driving
  interviews by how often the gap is hit, popular topics getting fresher summaries, and
  helpful / not helpful ratings.

## Files you own

- `crates/chat/**` (new crate `ko-chat`, layer: same as `skills` and `connectors`), the
  root `Cargo.toml` workspace dependency line for it, and its line in
  `scripts/check_deps.py` and the layering list in `AGENTS.md` (add `chat` beside
  `skills, connectors`; it is an **open** crate)
- `crates/kernel/src/**`, `crates/kernel/tests/**` (one new `ScopeKind` variant)
- `crates/policy/src/**`, `crates/policy/tests/**` (one new hard rule)
- `crates/graph/src/**`, `crates/graph/tests/**` (resolving the new scope kind)
- `crates/models/src/types.rs` (one new `Purpose` variant)
- `crates/answer/src/**`, `crates/answer/tests/**` (context-aware asking)
- Elsewhere: only the minimal mechanical edits needed to keep the workspace compiling
  after the enum additions (a new match arm), each listed in your report.

## Design

### A. Shared private scopes (`ko-kernel`, `ko-policy`, `ko-graph`)

```rust
pub enum ScopeKind { /* existing */, People(BTreeSet<PersonId>) }
```

Hard rule in `ko-policy`, alongside the personal-scope rule and equally non-overridable:
a resource in a `People(set)` scope may be acted on, for **any** action, only by a principal
whose person is in the set. Managers and admins get no exception; system passes. With
several restrictive scopes on one resource, all must pass. `ko-graph` resolves it like any
other scope. Changing who is in the set is rewriting that Scope node.

### B. Context-aware asking (`ko-answer`)

```rust
pub struct PriorTurn { pub question: String, pub answer: String }
pub struct AskContext {
    pub history: Vec<PriorTurn>,        // oldest first; already filtered to what the asker may read
    pub summary: Option<String>,        // summary of turns older than `history`
    pub focus: Vec<NodeId>,             // entities the conversation is about
    pub memories: Vec<String>,          // personal memories relevant to this person
    pub queue_unanswered: bool,         // false = read-only
}
pub enum Intent { Question, Statement, Correction, Preference, Other }
pub struct Asked {
    pub outcome: Outcome,
    pub standalone_question: String,    // the follow-up rewritten to stand alone
    pub intent: Intent,
    pub noted: Option<String>,          // the stated fact, correction or preference, verbatim from the message
    pub focus: Vec<NodeId>,             // subjects of cited claims plus seeds used
}
impl AnswerEngine {
    pub async fn ask_with(&self, ctx: &TenantCtx, message: &str, context: &AskContext,
                          sink: &dyn StepSink, now: DateTime<Utc>) -> Result<Asked, AnswerError>;
}
pub enum Outcome { /* existing */, Noted { text: String } }   // a message with nothing to answer
pub enum Step    { /* existing */, Noted { text: String } }   // terminal
```

`ask` and `ask_read_only` keep their signatures and behaviour (they call `ask_with` with an
empty context). Behaviour of `ask_with`:

1. The router request additionally carries the summary, the history and the memories, and
   its schema gains `standalone_question`, `intent` and `noted`. The system prompt says:
   rewrite the message so it can be understood with no history (resolve pronouns and
   ellipsis from the history); classify the message; copy a stated fact, correction or
   preference verbatim into `noted`; a message can be both a statement and a question.
   Router failure falls back as today, with `standalone_question` = the message and
   `intent` = `Question`.
2. Search terms, embedding relevance and the queued-question text use the standalone
   question, not the raw message. `context.focus` nodes are added to the seeds (read
   through the asker's view; unreadable ones are dropped silently).
3. The compose request includes the history and summary as conversation context and the
   memories as "about the person you are answering", under an instruction that only the
   numbered statements are evidence: history and memories shape wording and relevance and
   are never cited or treated as facts.
4. Intent `Statement`, `Correction` or `Preference` with no question in it: no retrieval;
   one `Ack`, then terminal `Noted` with a short acknowledgement. With a question as well,
   the question is answered normally and `noted` is still returned.
5. Rule 10 of spec 0016 still holds and now also covers context: nothing reaches a model
   that the asker's view did not return, except the caller-supplied history, summary and
   memories, which the caller guarantees the asker may read.

### C. `ko-chat`

Node types owned by this crate (not kernel types): `Thread`, `Turn`, `Memory`,
`CaptureProposal`, `Feedback`, `ChatSettings`, `TopicStats`. `ko-models` gains
`Purpose::Memory`.

```rust
pub struct ThreadId(/* NodeId */); pub struct TurnId(..); pub struct MemoryId(..); pub struct ProposalId(..);
pub enum ThreadRole { Owner, Participant, Viewer }
pub struct Thread { pub id: ThreadId, pub title: String, pub owner: PersonId,
                    pub participants: BTreeSet<PersonId>, pub viewers: BTreeSet<PersonId>,
                    pub summary: Option<String>, pub summarised_through: usize,
                    pub created_at: DateTime<Utc>, pub updated_at: DateTime<Utc> }
pub struct Turn { pub id: TurnId, pub thread: ThreadId, pub index: usize, pub asker: PersonId,
                  pub message: String, pub standalone_question: String, pub intent: Intent,
                  pub steps: Vec<Step>, pub outcome: Outcome, pub focus: Vec<NodeId>,
                  pub at: DateTime<Utc> }
pub enum TurnView { Visible(Turn), Hidden { index: usize, asker: PersonId, at: DateTime<Utc> } }
pub struct ThreadView { pub thread: Thread, pub role: ThreadRole, pub turns: Vec<TurnView> }

pub enum MemoryKind { AboutMe, Preference, WorkingContext }
pub struct Memory { pub id: MemoryId, pub person: PersonId, pub kind: MemoryKind, pub text: String,
                    pub from_thread: Option<ThreadId>, pub created_at: DateTime<Utc>,
                    pub updated_at: DateTime<Utc> }

pub enum ProposalKind { Statement, Correction { claim: ClaimId } }
pub enum ProposalStatus { Offered, Saved { source: SourceId }, Dismissed }
pub struct CaptureProposal { pub id: ProposalId, pub thread: ThreadId, pub turn: TurnId,
                             pub person: PersonId, pub text: String, pub kind: ProposalKind,
                             pub status: ProposalStatus }
pub enum Rating { Helpful, NotHelpful }

pub struct Asked { pub turn: Turn, pub capture: Option<CaptureProposal> }
pub struct Saved { pub source: SourceId, pub claim: Option<ClaimId>, pub commit: Commit }

pub struct ChatConfig { pub history_turns: usize /* 6 */, pub answer_chars_in_history: usize /* 1200 */,
                        pub max_memories: usize /* 200 per person */, pub memories_in_context: usize /* 8 */ }

pub struct ChatEngine { /* Graph, ModelSet, AnswerEngine, ChatConfig */ }
impl ChatEngine {
    pub fn new(graph: Graph, models: ModelSet, answers: AnswerEngine, config: ChatConfig) -> Self;

    // threads
    pub async fn create_thread(&self, ctx: &TenantCtx, title: Option<&str>, now: DateTime<Utc>) -> Result<Thread, ChatError>;
    pub async fn list_threads(&self, ctx: &TenantCtx) -> Result<Vec<(Thread, ThreadRole)>, ChatError>;   // newest activity first
    pub async fn thread(&self, ctx: &TenantCtx, id: ThreadId) -> Result<ThreadView, ChatError>;
    pub async fn rename(&self, ctx: &TenantCtx, id: ThreadId, title: &str, now: DateTime<Utc>) -> Result<(), ChatError>;
    pub async fn delete_thread(&self, ctx: &TenantCtx, id: ThreadId, now: DateTime<Utc>) -> Result<(), ChatError>;
    pub async fn share(&self, ctx: &TenantCtx, id: ThreadId, with: PersonId, role: ThreadRole, now: DateTime<Utc>) -> Result<(), ChatError>;
    pub async fn unshare(&self, ctx: &TenantCtx, id: ThreadId, person: PersonId, now: DateTime<Utc>) -> Result<(), ChatError>;

    // asking
    pub async fn ask(&self, ctx: &TenantCtx, thread: ThreadId, message: &str, sink: &dyn StepSink,
                     now: DateTime<Utc>) -> Result<Asked, ChatError>;

    // company learning
    pub async fn save_capture(&self, ctx: &TenantCtx, proposal: ProposalId, confidential: bool, now: DateTime<Utc>) -> Result<Saved, ChatError>;
    pub async fn dismiss_capture(&self, ctx: &TenantCtx, proposal: ProposalId, now: DateTime<Utc>) -> Result<(), ChatError>;
    /// "This is wrong": the person disputes a claim cited in a turn and says what is right.
    pub async fn correct(&self, ctx: &TenantCtx, turn: TurnId, claim: ClaimId, correction: &str,
                         confidential: bool, now: DateTime<Utc>) -> Result<Saved, ChatError>;
    pub async fn rate(&self, ctx: &TenantCtx, turn: TurnId, rating: Rating, comment: Option<&str>, now: DateTime<Utc>) -> Result<(), ChatError>;

    // personal memory
    /// Extracts memories from a finished turn (system ctx; the worker calls it after `ask`).
    pub async fn remember(&self, ctx: &TenantCtx, turn: TurnId, now: DateTime<Utc>) -> Result<Vec<Memory>, ChatError>;
    pub async fn memories(&self, ctx: &TenantCtx) -> Result<Vec<Memory>, ChatError>;
    pub async fn add_memory(&self, ctx: &TenantCtx, kind: MemoryKind, text: &str, now: DateTime<Utc>) -> Result<Memory, ChatError>;
    pub async fn update_memory(&self, ctx: &TenantCtx, id: MemoryId, text: &str, now: DateTime<Utc>) -> Result<Memory, ChatError>;
    pub async fn delete_memory(&self, ctx: &TenantCtx, id: MemoryId, now: DateTime<Utc>) -> Result<(), ChatError>;
    pub async fn memory_enabled(&self, ctx: &TenantCtx) -> Result<bool, ChatError>;
    pub async fn set_memory_enabled(&self, ctx: &TenantCtx, enabled: bool, now: DateTime<Utc>) -> Result<(), ChatError>;

    // signals (system ctx)
    /// How often each entity has been the subject of an answered question, most asked first.
    pub async fn popular_subjects(&self, ctx: &TenantCtx, limit: usize) -> Result<Vec<(NodeId, u64)>, ChatError>;
}

#[derive(Debug, thiserror::Error)]
pub enum ChatError { Graph(#[from] GraphError), Store(#[from] StoreError), Model(#[from] ModelError),
                     Answer(#[from] AnswerError), Kernel(#[from] KernelError), Policy(#[from] PolicyError),
                     UnknownThread(ThreadId), UnknownTurn(TurnId), UnknownMemory(MemoryId),
                     UnknownProposal(ProposalId), NotOwner, ReadOnly, NotCited(ClaimId),
                     AlreadyDecided(ProposalId), NotAPerson, EmptyMessage, UnknownPerson(PersonId) }
```

## Behaviour

**Threads and access**

1. A thread has its own Scope of kind `People(owner + participants + viewers)`. The Thread
   node and every Turn carry that scope. Access is therefore enforced by the graph for
   every read: to anyone outside the set a thread does not exist (`UnknownThread`, never
   "forbidden"). Managers and admins are outside the set unless added.
2. Only the owner may `share`, `unshare`, `rename` or `delete_thread` (`NotOwner`). Sharing
   updates the Scope node and the Thread record in one commit. Sharing with an unknown
   person is `UnknownPerson`. The owner cannot be removed or demoted.
3. Viewers can read; `ask`, `correct`, `rate` and capture actions by a viewer are `ReadOnly`.
4. **A turn never shows more than its reader may see.** Each Turn node's labels are the
   union of the labels of every claim it cites and every conflict it reports. A reader not
   cleared for those labels cannot read that Turn through the graph; `thread()` returns it
   as `TurnView::Hidden` (index, asker and time only). This is what makes sharing safe:
   sharing a thread never shares a restricted answer with someone not cleared for it.
5. `delete_thread` deletes the thread, its turns, proposals and feedback (their content is
   gone from the head; history retention and erasure are spec'd elsewhere). Saved captures
   and corrections are company knowledge and stay.
6. Non-person actors cannot own or join threads (`NotAPerson`).

**Asking in a thread**

7. `ask` builds the `AskContext` from what **the asker** can read: the last
   `history_turns` visible turns (answer text cut to `answer_chars_in_history`), the
   thread summary only if every turn it covers is visible to the asker (otherwise no
   summary), `focus` from the visible turns' focus lists (most recent first, at most 12),
   and up to `memories_in_context` of the asker's own memories, chosen by embedding
   similarity to the message, when their memory is enabled. `queue_unanswered` is true.
   It then calls `AnswerEngine::ask_with` as the asker and forwards steps to `sink`.
8. The turn is stored with its steps and outcome in one commit attributed to the asker
   (`tx_on_behalf`), with the labels of rule 4. A thread with no title takes the first
   standalone question (cut to 80 characters) as its title.
9. When the thread has more than `2 * history_turns` turns, turns older than the newest
   `history_turns` are folded into `summary` by one `Purpose::Summary` request (system
   ctx), and `summarised_through` advances. The summary is stored on the Thread node with
   labels equal to the union of the labels of the turns it covers, so rule 7's visibility
   test is a label check. A summarisation failure never fails `ask`.
10. A failed answer (model error) stores nothing for that turn and returns the error; the
    thread is unchanged.

**Offering to save (owner decision: offered, one click)**

11. When `Asked.intent` is `Statement` or `Correction` and `noted` is non-empty, `ask`
    creates a `CaptureProposal { status: Offered, text: noted }` in the asker's
    `PersonPrivate` scope and returns it. Nothing is added to company knowledge.
12. `save_capture` (only by the proposal's person; `Offered` only, else `AlreadyDecided`)
    writes a Source `{ kind: Message, content: the text, author: person }` in the Tenant
    scope (plus team scopes, as interview replies are scoped by spec 0023), labelled
    `confidential` when asked, attributed to the person, and marks the proposal `Saved`.
    It returns the source; **the caller runs the ingest pipeline** on it. `dismiss_capture`
    marks it `Dismissed`.
13. `correct`: the claim must be cited by that turn (`NotCited`) and readable by the
    caller. It writes a Source as in 12 with text
    `Correction to "<disputed statement>": <correction>` and, in the same commit, a Claim
    by the person with the disputed claim's `subject` and `predicate`, `object` =
    `Value(correction)`, `statement` = the correction, `kind: Fact`. Same subject and
    predicate with a different object is the structural contradiction rule of spec 0012,
    so conflict detection (run by the caller on the returned claim) is guaranteed to open
    or extend a conflict. Returns source and claim. The disputed claim is not changed here:
    the normal resolution process decides, and that is what feeds source reliability.

**Personal memory (owner decision: on, visible, editable)**

14. Memory is enabled unless the person turned it off (`ChatSettings` node in their
    `PersonPrivate` scope). When off, `remember` does nothing and no memories are put in
    context; existing memories are kept until the person deletes them.
15. `remember` (system ctx, for a stored turn): one `Purpose::Memory` request with the
    turn's message, the router's `noted` text if the intent was `Preference`, and the
    person's existing memories, with a schema
    `{ add: [{kind, text}], update: [{index, text}], remove: [index] }`. The system prompt
    restricts memories to durable facts **about the person and their preferences** that
    they stated themselves: their role and focus, how they want answers, standing context.
    Never facts about the company, customers or colleagues (those are company knowledge,
    offered through capture), never anything inferred about health, beliefs or other
    sensitive traits, never credentials. Each text is one sentence, at most 200 characters.
    A model failure is returned as an error and changes nothing.
16. Memories live in the person's `PersonPrivate` scope: no other principal can read them,
    including admins and anyone the thread is shared with. `memories`, `add_memory`,
    `update_memory`, `delete_memory` act only on the caller's own (`UnknownMemory` for
    anyone else's). At `max_memories` the oldest is dropped when a new one is added.
17. Memories are passed to the answer engine only for their owner's questions (rule 7),
    never stored on a Turn, never included in a summary, and never shown to other people in
    a shared thread.

**Signals**

18. `rate` stores one `Feedback` per (turn, person) in the thread's scope; rating again
    replaces it.
19. After an `Answered` turn, `ask` increments a `TopicStats` counter (internal node, label
    `internal`, deterministic id per subject) for each distinct subject of the cited
    claims. No person, thread or wording is stored on it. `popular_subjects` reads them.
20. **Gap frequency.** In `ko-answer`: when an unanswerable question matches an already
    queued Question (same text), increment an `asks` counter in that Question's props
    (starting at 1 when created) instead of only reusing it. The interview agenda's use of
    the counter is a later spec.

## Acceptance tests

`ko-kernel` / `ko-policy` / `ko-graph`: `people_scope_roundtrip`;
`people_scope_members_only_even_for_admin_and_manager`;
`people_scope_combined_with_labels`; `view_hides_people_scoped_nodes_from_non_members`.

`ko-answer`: `ask_with_rewrites_follow_up_and_searches_standalone`;
`ask_with_focus_nodes_seed_retrieval`; `history_and_memories_reach_models_but_are_not_cited`;
`statement_only_message_is_noted_without_retrieval`;
`statement_plus_question_answers_and_returns_noted`;
`unreadable_focus_nodes_are_dropped`; `repeated_gap_increments_asks`; the existing 15 tests
unchanged and passing.

`ko-chat` (`MemoryStore`, `MockChat` keyed on purpose, `HashEmbedder`):

- `thread_private_to_owner_not_admin_not_manager` (1)
- `share_viewer_reads_cannot_ask; invite_participant_can_ask` (2, 3)
- `only_owner_shares_renames_deletes` (2)
- `follow_up_uses_history_and_focus` (7): turn 1 asks about an entity, turn 2 says "what
  about their rebate?"; the router request contains turn 1; retrieval finds the rebate
  claim through the carried focus
- `shared_thread_hides_turns_citing_restricted_claims` (4): the owner is cleared and gets
  an answer citing a confidential claim; a viewer without clearance sees that turn as
  `Hidden`, and when that viewer is promoted to participant and asks a follow-up, the
  restricted statement and the hidden turn's text appear in **no** model request
- `summary_only_used_when_all_covered_turns_visible` (7, 9)
- `long_thread_is_summarised_and_summary_failure_is_harmless` (9)
- `failed_answer_stores_no_turn` (10)
- `statement_offers_capture_and_saves_nothing_until_confirmed` (11)
- `save_capture_writes_company_source_attributed_to_person; dismiss_capture` (12)
- `capture_only_by_its_person_and_only_once` (12)
- `correct_writes_contradicting_claim_that_opens_a_conflict` (13; runs
  `ConflictEngine::detect` in the test to show the conflict opens; add `ko-conflict` as a
  dev-dependency)
- `correct_requires_cited_and_readable_claim` (13)
- `remember_extracts_only_personal_memories_and_respects_off_switch` (14, 15)
- `memories_private_to_owner_even_from_admin_and_system_view_as` (16)
- `memories_used_for_owner_only_in_shared_thread` (17): two participants; A's memory text
  appears in the model requests for A's question and in none for B's
- `memory_crud_and_cap` (16)
- `rate_replaces_previous` (18); `topic_stats_count_subjects_without_identity` (19)
- `delete_thread_removes_turns_keeps_saved_knowledge` (5)

Workspace: `cargo fmt --all -- --check`, `cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace --no-fail-fast` with no failures (both demo tests included),
`python3 scripts/check_deps.py` ok.

## Out of scope

HTTP and MCP endpoints, worker jobs, and the UI (spec 0033); using `asks` in the agenda and
`popular_subjects` for pack refresh order (spec 0033); streaming tokens; erasure.
