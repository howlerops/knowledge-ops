# 0042: Semantic retrieval and voice (two independent parts, two agents)

- **Wave:** 19
- **Depends on:** 0016, 0015, 0036; ADR 0004 (no raw microphone capture in the TSX UI)

## Part A: `ko-index`, hybrid retrieval

**Files:** `crates/index/**`, `crates/answer/**`.

Retrieval is word matching, so "late shipments" does not find "deliveries often arrive a
day behind". Add an embedding index and fuse it with lexical search.

```rust
// ko-index (depends on ko-kernel, ko-models, ko-store)
#[async_trait] pub trait EmbeddingIndex: Send + Sync {
    async fn upsert(&self, tenant: TenantId, items: Vec<(NodeId, Vec<f32>)>) -> Result<(), IndexError>;
    async fn remove(&self, tenant: TenantId, ids: &[NodeId]) -> Result<(), IndexError>;
    async fn nearest(&self, tenant: TenantId, query: &[f32], limit: usize) -> Result<Vec<(NodeId, f32)>, IndexError>;
    async fn len(&self, tenant: TenantId) -> Result<usize, IndexError>;
}
pub struct MemoryIndex;                                   // exact cosine; tenant-isolated
/// Keeps the index in step with a commit: embeds new or changed Claims (their statement) and
/// domain entities (name plus short props), removes deleted or non-Active claims.
pub struct Indexer { /* Arc<dyn Store>, Arc<dyn Embedder>, Arc<dyn EmbeddingIndex> */ }
impl Indexer {
    pub async fn apply(&self, ctx: &TenantCtx, commit: &Commit) -> Result<usize, IndexError>;   // system ctx
    pub async fn rebuild(&self, ctx: &TenantCtx) -> Result<usize, IndexError>;
}
/// Reciprocal rank fusion of ranked id lists (k = 60), deterministic tie-break by id.
pub fn rrf(lists: &[Vec<NodeId>], limit: usize) -> Vec<(NodeId, f32)>;
```

`ko-answer`: `AnswerEngine::with_index(self, index: Arc<dyn EmbeddingIndex>) -> Self`. With
an index, seed search is hybrid: lexical hits and vector neighbours of the standalone
question, fused with `rrf`, then **every candidate is read through the asker's view**, so a
vector hit the asker may not see is dropped exactly like a lexical one (the index stores
ids only, never text). Without an index behaviour is unchanged. Sources, turns, memories and
other non-knowledge nodes are never indexed.

Tests: index isolation between tenants; `apply` adds, updates, removes; retracted claims
leave the index; `rrf` properties; an answer test where the question shares no word with
the relevant claim and is found only through the index (use a small deterministic test
embedder that maps listed synonyms to the same vector, since the hash embedder is lexical);
`vector_hits_the_asker_cannot_read_are_dropped` (restricted claim, uncleared asker: its
text reaches no model request); unchanged behaviour without an index.

## Part B: voice

**Files:** `crates/models/src/speech.rs` (new), `crates/models/src/lib.rs` (one module line
and re-exports), `crates/models/tests/speech.rs`, `crates/voice/**`.

```rust
// ko-models: OpenAI-compatible speech (works with any service exposing these two routes)
pub struct OpenAiCompatStt;   // POST {base}/v1/audio/transcriptions (multipart: file, model, language?) -> Transcript
pub struct OpenAiCompatTts;   // POST {base}/v1/audio/speech {model, voice, input, response_format} -> audio bytes
// same constructor flags as the chat provider: base url, optional key, model, self_hosted, covered_by_agreement
pub struct MockStt; pub struct MockTts;   // scripted, for tests
```

```rust
// ko-voice (depends on ko-interview, ko-models, ko-graph)
pub struct VoiceTurn { pub transcript: Transcript, pub interviewer_text: String,
                       pub interviewer_audio: Option<Vec<u8>>, pub audio_mime: &'static str, pub done: bool }
pub struct VoiceSessions { /* Sessions, ModelSet */ }
impl VoiceSessions {
    pub fn new(sessions: Sessions, models: ModelSet) -> Result<Self, VoiceError>;   // needs stt; tts optional
    /// Starts a voice interview: consent is mandatory (`ConsentRequired` otherwise).
    pub async fn start(&self, ctx: &TenantCtx, interview: InterviewId, consent: bool, now: DateTime<Utc>) -> Result<VoiceTurn, VoiceError>;
    /// One spoken reply: transcribe, store the **transcript** as the reply source, get the next
    /// question, synthesise it. The audio bytes are dropped when this returns.
    pub async fn reply(&self, ctx: &TenantCtx, interview: InterviewId, audio: &[u8], mime: &str,
                       confidential: bool, now: DateTime<Utc>) -> Result<VoiceTurn, VoiceError>;
}
```

Rules: audio is never written to the graph, the vault, disk or logs, and is not kept in any
struct that outlives the call (plan: "audio is deleted once the transcript has been
reviewed"; here it is never stored at all, and the person reviews the transcript returned
in the turn); the transcript's detected language is recorded on the source; empty or
unintelligible audio (empty transcript) is `VoiceError::NothingHeard` and stores nothing;
audio over 25 MB or an unsupported mime type is refused before any provider call; TTS
failure does not fail the turn (text is still returned); regulated mode applies to the
speech providers through `ModelSet::validate`.

Tests: provider request shapes against an in-process fake (multipart fields, auth header
only with a key, redaction), the voice flow with mocks (consent required, transcript stored
as source with language, audio appears in no node of any commit: scan for a marker byte
string, nothing heard, size and mime limits, TTS failure tolerated, regulated refusal).

Both parts: workspace fmt, clippy, tests green; `backends/omnigraph` builds and passes.

## Out of scope

Wiring into the worker and API (spec 0041), microphone capture in the UI (ADR 0004: needs a
Rust/WebAssembly module; tracked separately), streaming speech, a production vector store.
