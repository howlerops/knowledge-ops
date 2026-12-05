# 0014: Extraction and the ingest pipeline

- **Wave:** 4
- **Crate:** `ko-interview` (module `ingest`)
- **Depends on:** 0008 graph, 0009 ontology, 0011 belief engine, 0012 conflict, 0013 packs
- **Plan reference:** `docs/PLAN.md` sections 5.1, 5.2

## Goal

Turn captured text (interview turns now, connector content later) into graph knowledge:
domain entities, attributed claims and perceptions, and follow-up questions; then run the
chain that keeps the graph consistent: conflict detection, belief recomputation, pack refresh.

## Files you own

- `crates/interview/src/ingest.rs` (and `crates/interview/src/ingest/**` if you split it)
- `crates/interview/tests/ingest_*.rs`

`crates/interview/Cargo.toml` and `src/lib.rs` are prepared by the lead; do not edit them
(report anything missing). Another agent is implementing other modules of this crate at the
same time; do not touch their files.

## Public API (contract)

```rust
pub struct Extracted {
    pub entities_created: Vec<NodeId>,
    pub claims: Vec<ClaimId>,
    pub questions: Vec<QuestionId>,
    pub skipped: Vec<String>,          // human-readable reasons for items the model proposed that were rejected
    pub commit: Option<Commit>,
}

pub struct Extractor { /* Graph, Arc<dyn ChatModel> */ }
impl Extractor {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>) -> Self;
    /// Extracts from the given sources (already stored on `branch`) and writes the result in
    /// one commit. `ctx` must be a system ctx; `cause` is recorded on the commit.
    pub async fn extract(&self, ctx: &TenantCtx, branch: &BranchName, sources: &[SourceId],
                         cause: Cause, now: DateTime<Utc>) -> Result<Extracted, IngestError>;
}

pub struct IngestReport {
    pub extracted: Extracted,
    pub conflicts: Vec<ConflictId>,
    pub follow_up_questions: Vec<QuestionId>,   // from extraction and from conflicts
    pub beliefs_updated: usize,
    pub packs_refreshed: usize,
}

pub struct Pipeline { /* Extractor, ConflictEngine, BeliefEngine, PackBuilder */ }
impl Pipeline {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>) -> Self;   // default configs
    /// extract -> detect conflicts -> recompute beliefs -> refresh packs, on `main`.
    pub async fn ingest(&self, ctx: &TenantCtx, sources: &[SourceId], cause: Cause,
                        now: DateTime<Utc>) -> Result<IngestReport, IngestError>;
    /// The tail of the chain after any commit that changed claims or conflicts
    /// (for example a conflict resolution): beliefs then packs.
    pub async fn settle(&self, ctx: &TenantCtx, commit: &Commit, now: DateTime<Utc>)
        -> Result<(usize, usize), IngestError>;   // (beliefs updated, packs refreshed)
}

#[derive(Debug, thiserror::Error)]
pub enum IngestError { Graph(#[from] GraphError), Store(#[from] StoreError), Model(#[from] ModelError),
                       Ontology(#[from] OntologyError), Conflict(#[from] ConflictError),
                       Belief(#[from] BeliefError), Pack(#[from] PackError),
                       Kernel(#[from] KernelError), UnknownSource(SourceId) }
```

## Behaviour

1. **Input.** Sources are read with the system store. `Shredded` sources are skipped. An
   unknown id is `UnknownSource`. If nothing remains, return an empty `Extracted` without
   calling the model.
2. **Request.** One `ChatRequest` with `Purpose::Extraction` containing: the tenant
   ontology's `describe()`, the sources numbered from 1 with their language and author
   display name, and a JSON schema for:
   `{ entities: [{ ref: string, type: string, name: string, props: object }],
      claims: [{ subject: string, predicate: string, object_ref: string|null,
                 object_value: any|null, statement: string, kind: "fact"|"perception",
                 source: integer }],
      questions: [{ text: string, about: string|null }] }`
   where `ref`/`subject`/`object_ref`/`about` are model-chosen local references to entities
   in the same reply. The system prompt requires `statement` to be a self-contained English
   sentence whatever the source language, opinions to be `perception`, and nothing to be
   invented beyond the sources.
3. **Entity resolution.** For each entity: its type must be a domain type in the ontology,
   else it is skipped with a reason. An existing node of that type whose `name` prop equals
   the entity name (trimmed, case-insensitive) is reused; otherwise a new node is created
   with `props = props + { name }`, validated with `Ontology::validate_node`; invalid nodes
   are skipped with a reason. People may be referenced by `type: "Person"` and resolve to an
   existing Person by `display_name` only (never created here).
4. **Claims.** A claim whose `subject` does not resolve, or whose `source` index is out of
   range, is skipped with a reason. Others are written with `Tx::assert_claim`:
   `asserted_by` = the source's author; scopes = the source's scopes; `belief` =
   `LogOdds::ZERO` (the belief engine sets it); `confidential` = true when the source
   carries the `confidential` label. Labels therefore come from the source (0008 rule 6).
5. **Duplicate claims.** If an active claim with the same subject, predicate (trimmed,
   case-insensitive) and object already exists, no new claim is created; instead a
   `derived_from` edge from the existing claim to the new source is added (corroboration),
   and the existing claim id is returned in `claims`.
6. **Questions.** Each becomes a `Question { status: Open, priority: 0.5, target }` with a
   `spawned_by` edge to the first source, inheriting that source's labels and scopes.
   A question whose text (trimmed, case-insensitive) equals an existing open question's is
   not duplicated.
7. Everything is written in one commit on `branch`; `commit` is `None` when nothing was.
8. **Pipeline.** `ingest` runs: `Extractor::extract` on `main`; `ConflictEngine::detect` for
   the returned claims; `BeliefEngine::recompute` for the union of the claims and
   `affected_by` each commit produced so far; `PackBuilder::refresh` for each of those
   commits. A model error at any stage is returned; work already committed by earlier stages
   stays (each stage is idempotent, so the caller can retry).
9. Extraction never reads or writes outside the tenant in `ctx` and needs a system ctx.

## Acceptance tests

In `crates/interview/tests/ingest_*.rs` (on `MemoryStore`, `MockChat` with scripted JSON):

- `ingest_extract_creates_entities_claims_questions` (2, 3, 4, 6)
- `ingest_extract_request_has_ontology_sources_schema` (2)
- `ingest_extract_reuses_entities_by_name` (3)
- `ingest_extract_skips_unknown_types_and_bad_refs_with_reasons` (3, 4)
- `ingest_extract_duplicate_claim_becomes_corroboration` (5)
- `ingest_extract_labels_and_confidential_from_source` (4)
- `ingest_extract_skips_shredded_and_empty` (1)
- `ingest_pipeline_end_to_end_conflict_belief_pack`: two people state contradictory facts in
  two ingests; afterwards there is one open Conflict, a follow-up Question, beliefs differ
  from zero, and a pack exists (8)
- `ingest_pipeline_corroboration_raises_belief` (5, 8)
- `ingest_requires_system_ctx` (9)

## Out of scope

Running interviews, connectors, chunking of long documents, embeddings.
