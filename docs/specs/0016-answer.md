# 0016: Answering: router, acknowledgement, traversal, cited answer

- **Wave:** 4
- **Crate:** `ko-answer`
- **Depends on:** 0006 models, 0008 graph, 0009 ontology, 0013 packs
- **Plan reference:** `docs/PLAN.md` sections 6, 6.1

## Goal

Answer a person's question from the graph, accurately and with citations, while showing
progress: an immediate acknowledgement written for that person and request, then one visible
step per tool used, then the answer. Everything is read through the asker's `View`, so an
answer can never contain something the asker may not see.

## Files you own

- `crates/answer/**`

Dependencies: `ko-kernel`, `ko-store`, `ko-policy`, `ko-models`, `ko-graph`, `ko-ontology`,
`ko-packs`, `serde`, `serde_json`, `thiserror`, `chrono`, `async-trait`, `tokio`, `uuid`.

## Public API (contract)

```rust
pub enum ToolName { LoadPack, Search, WalkGraph, CheckConflicts, Compose }
impl ToolName { pub fn as_str(&self) -> &'static str; }   // "load_pack", "search", ...

pub enum Step {
    Ack { text: String },
    Tool { tool: ToolName, detail: String },     // human-readable, e.g. "Searching for \"renewal terms\""
    Clarify { question: String },                // terminal: the engine needs more from the asker
    Answer(Answered),                            // terminal
    Unanswered { text: String, question: QuestionId },  // terminal: queued for an interview
}
pub struct Citation { pub index: usize, pub claim: ClaimId, pub statement: String,
                      pub probability: f64, pub kind: ClaimKind, pub sources: Vec<SourceId> }
pub struct Answered { pub text: String, pub citations: Vec<Citation>, pub confidence: f64,
                      pub open_conflicts: Vec<ConflictId>, pub packs_used: Vec<PackId> }
pub enum Outcome { Answered(Answered), Clarify(String), Unanswered { text: String, question: QuestionId } }

#[async_trait] pub trait StepSink: Send + Sync { async fn emit(&self, step: Step); }
pub struct CollectSteps;   // new(), steps() -> Vec<Step>; a StepSink that records
pub struct NoSteps;        // a StepSink that drops everything

pub struct AnswerConfig {
    pub max_seeds: usize,          // 8
    pub max_claims: usize,         // 30 considered by the composer
    pub max_expansions: usize,     // 60 nodes expanded in the walk
    pub enough_evidence: f64,      // 3.0: stop walking when summed relevance*probability passes this
    pub min_confidence: f64,       // 0.35: below this the question is treated as unanswered
}
impl Default for AnswerConfig;

pub struct AnswerEngine { /* Graph, ModelSet, AnswerConfig */ }
impl AnswerEngine {
    pub fn new(graph: Graph, models: ModelSet, config: AnswerConfig) -> Self;
    /// Answers as `ctx`'s principal at `main`, emitting steps to `sink` as they happen.
    pub async fn ask(&self, ctx: &TenantCtx, question: &str, sink: &dyn StepSink, now: DateTime<Utc>)
        -> Result<Outcome, AnswerError>;
}

#[derive(Debug, thiserror::Error)]
pub enum AnswerError { Graph(#[from] GraphError), Store(#[from] StoreError), Model(#[from] ModelError),
                       Ontology(#[from] OntologyError), Pack(#[from] PackError),
                       Kernel(#[from] KernelError), EmptyQuestion }
```

Public data types derive `Debug, Clone, PartialEq, Serialize, Deserialize`.

## Behaviour

1. **Order of steps.** Exactly one `Ack` is emitted first, before any graph search or pack
   load. Then zero or more `Tool` steps, each emitted before that tool's work starts. Then
   exactly one terminal step, equal to the returned `Outcome`.
2. **Router.** One `ChatRequest` with `Purpose::Router`: the asker's display name (from
   their Person record; "there" for non-person actors), the question, the ontology
   `describe()`, and a schema `{ ack: string, plan: "answer"|"clarify",
   clarifying_question: string|null, search_terms: [string], types: [string] }`. The system
   prompt asks for an acknowledgement of at most 20 words that addresses the person by first
   name and names what is being looked up, never claiming a result. If the router call
   fails or returns an empty ack, the ack is `"Got it <first name>, looking into that now."`
   and the plan is `answer` with the question's own words as search terms: a router failure
   never fails the request.
3. **Clarify.** With plan `clarify` and a non-empty clarifying question, emit `Clarify` and
   return; nothing else is read.
4. **Seeds.** `Tool(Search)` then `View::search` for each search term (and the full
   question), restricted to no type; keep the best `max_seeds` distinct nodes. Types named
   by the router that exist in the ontology add a Type target.
5. **Packs.** For each seed node, each router type, and the tenant: `best_pack` through the
   view; each found pack emits `Tool(LoadPack)` (detail names the target) and contributes
   its cited claims (read through the view) as candidates.
6. **Walk.** `Tool(WalkGraph)`, then best-first expansion from the seed nodes: for a node,
   claims `about` it (incoming `about` edges), and for a claim, its `supports` and
   `contradicts` neighbours and its subject/object nodes. Priority of a claim =
   `relevance * probability` where relevance = cosine similarity between the embedder's
   vectors for the question and the claim statement (clamped at 0). Stops after
   `max_expansions` expansions or when the summed priority of collected claims passes
   `enough_evidence`. Claims with status other than `Active` are not collected.
7. **Conflicts.** `Tool(CheckConflicts)`: open conflicts (read through the view) that
   include any candidate claim are attached, and both sides' claims become candidates.
8. **Compose.** `Tool(Compose)`: the top `max_claims` candidates by priority are numbered
   from 1 and sent with the question and pack summaries in one `ChatRequest` with
   `Purpose::Answer` and schema `{ answerable: boolean, answer: string, used: [integer],
   confidence: number }`. The prompt requires: cite as `[n]`, use only the numbered
   statements, present open conflicts as disagreements with both sides, mark perceptions as
   someone's view, and say so when the statements do not answer the question.
9. **Result.** Citations = the `used` indexes that are in range (others dropped), each with
   its claim's probability and source ids (sources the view cannot read are omitted).
   `confidence` = min(model confidence clamped to 0..1, mean probability of cited claims);
   0 when there are no citations. If `answerable` is false, there are no citations, or
   confidence is below `min_confidence`: create an open `Question` with the asker's question
   text on `main` as the system (priority 0.6, labelled and scoped to the asker's
   PersonProfile scope, deduplicated by text), and return `Unanswered` with a short message
   saying it has been queued to find out. Otherwise `Answered`.
10. **Access.** Every read after the router uses `Graph::view(ctx, main)`. No statement,
    pack summary or name that the view did not return is ever sent to a model. With no
    candidates at all the compose call is skipped and the outcome is `Unanswered`.
11. An empty or whitespace question is `EmptyQuestion` before anything is emitted.
12. A model error in compose is returned as `Model`; steps already emitted stand.

## Acceptance tests

In `crates/answer/tests/` (on `MemoryStore`, `MockChat`, `HashEmbedder` via
`ModelSet::offline`; fixture builds a small graph through `ko-graph`):

- `ack_is_first_and_personalised` (1, 2)
- `router_failure_falls_back_to_default_ack` (2)
- `clarify_short_circuits` (3)
- `answers_with_citations_and_confidence` (4 to 9)
- `step_order_and_single_terminal` (1)
- `uses_pack_when_available` (5)
- `walk_reaches_claims_not_matched_by_search` (6)
- `open_conflict_is_surfaced_with_both_sides` (7)
- `out_of_range_citations_dropped` (9)
- `unanswerable_question_is_queued_once` (9)
- `restricted_claims_never_reach_the_model` (10; asker without clearance: the restricted
  statement appears in no `MockChat` request and in no step or answer)
- `private_scope_claims_only_for_owner` (10)
- `empty_question_rejected` (11)
- `compose_error_propagates_after_steps` (12)

## Out of scope

Streaming tokens, conversation memory across questions, MCP and HTTP transport, writing
knowledge other than the queued question.
