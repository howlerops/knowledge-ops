# 0017: Runtime composition and background worker

- **Wave:** 5
- **Crate:** `ko-worker`
- **Depends on:** 0008 to 0016
- **Plan reference:** `docs/PLAN.md` section 3

## Goal

One place that wires the engines together per tenant, so the API and the worker share the
same behaviour: provisioning a tenant, building a tenant's engines with metered models, the
operations that span several engines, and an idempotent job queue for the slow parts.

## Files you own

- `crates/worker/**`

Dependencies: every `ko-*` crate below this layer as needed (`{ workspace = true }`), plus
`serde`, `serde_json`, `thiserror`, `chrono`, `async-trait`, `tokio`, `uuid`, `tracing`.

## Public API (contract)

```rust
/// Where a tenant's models come from.
#[async_trait] pub trait ModelSource: Send + Sync {
    async fn models_for(&self, tenant: &Tenant) -> Result<ModelSet, RuntimeError>;
}
pub struct FixedModels(pub ModelSet);            // same set for every tenant (dev, tests)
impl ModelSource for FixedModels;

pub enum Job {
    Ingest { tenant: TenantId, sources: Vec<SourceId>, cause: Cause },
    Settle { tenant: TenantId, commit: CommitId },
    FindGaps { tenant: TenantId },
}
pub struct QueuedJob { pub id: u64, pub job: Job, pub attempts: u32 }
#[async_trait] pub trait JobQueue: Send + Sync {
    async fn enqueue(&self, job: Job) -> u64;
    async fn next(&self) -> Option<QueuedJob>;                 // leases the job
    async fn done(&self, id: u64);
    async fn failed(&self, id: u64, error: String);            // requeue, or dead-letter after 3 attempts
    async fn dead(&self) -> Vec<(QueuedJob, String)>;
    async fn pending(&self) -> usize;
}
pub struct MemoryQueue;   // new(), Default, Clone (shared state), FIFO

#[derive(Clone)]
pub struct Runtime { /* store, registry, meter, authorizer, model source, queue */ }
pub struct RuntimeParts { pub store: Arc<dyn Store>, pub registry: Arc<dyn TenantRegistry>,
                          pub meter: Arc<dyn Meter>, pub models: Arc<dyn ModelSource>,
                          pub queue: Arc<dyn JobQueue>, pub policies: PolicySet }
pub struct NewTenant { pub slug: String, pub name: String, pub region: Region,
                       pub domains: Vec<String>, pub regulated: bool, pub admin: Person }
impl Runtime {
    pub fn new(parts: RuntimeParts) -> Self;
    /// All-in-memory runtime for dev and tests.
    pub fn in_memory(models: ModelSet) -> Self;
    /// Registers the tenant, bootstraps its graph with the admin, marks it Active.
    pub async fn provision(&self, new: NewTenant, now: DateTime<Utc>) -> Result<Tenant, RuntimeError>;
    pub async fn tenant(&self, id: TenantId) -> Result<TenantRuntime, RuntimeError>;
    pub fn registry(&self) -> &Arc<dyn TenantRegistry>;
    pub fn meter(&self) -> &Arc<dyn Meter>;
    pub fn queue(&self) -> &Arc<dyn JobQueue>;
}

/// A tenant's engines, built on demand; cheap to build.
pub struct TenantRuntime {
    pub tenant: Tenant,
    pub graph: Graph,
    pub models: ModelSet,            // chat wrapped in MeteredChat for this tenant
    pub agenda: Agenda,
    pub sessions: Sessions,
    pub conflicts: ConflictEngine,
    pub beliefs: BeliefEngine,
    pub packs: PackBuilder,
    pub pipeline: Pipeline,
    pub answers: AnswerEngine,
}
impl TenantRuntime {
    pub fn ctx(&self, actor: Actor) -> TenantCtx;
    pub fn system_ctx(&self) -> TenantCtx;

    /// Completes the session and queues ingest of its replies. Meters `InterviewTurns`.
    pub async fn complete_interview(&self, ctx: &TenantCtx, interview: InterviewId, now: DateTime<Utc>)
        -> Result<Completed, RuntimeError>;
    /// Resolves, learns reliability from the outcome, and queues a settle of beliefs and packs.
    pub async fn resolve_conflict(&self, ctx: &TenantCtx, conflict: ConflictId, winner: Option<ClaimId>,
                                  note: &str, now: DateTime<Utc>) -> Result<Commit, RuntimeError>;
    /// Answers and meters `Questions`.
    pub async fn ask(&self, ctx: &TenantCtx, question: &str, sink: &dyn StepSink, now: DateTime<Utc>)
        -> Result<Outcome, RuntimeError>;
    /// Runs the goals-interview-to-ontology proposal (admin only: `Action::ManageOntology`).
    pub async fn propose_ontology(&self, ctx: &TenantCtx, transcript: &str, slug: &str, now: DateTime<Utc>)
        -> Result<Proposal, RuntimeError>;
}

pub struct Worker { /* Runtime */ }
impl Worker {
    pub fn new(runtime: Runtime) -> Self;
    /// Runs one job if any is queued. Returns whether a job was taken.
    pub async fn run_once(&self, now: DateTime<Utc>) -> bool;
    /// Runs until the queue is empty (jobs may enqueue more). Returns jobs processed.
    pub async fn run_until_idle(&self, now: DateTime<Utc>) -> usize;
}

#[derive(Debug, thiserror::Error)]
pub enum RuntimeError { /* #[from] for each lower crate's error type */, UnknownTenant(TenantId) }
```

## Behaviour

1. `provision` creates the registry entry as `Provisioning`, bootstraps the graph through
   `Graph::bootstrap` with a system ctx, then sets `Active`. If bootstrap fails the tenant is
   left `Provisioning` and the error returned. Slug and domain rules come from the registry.
2. `tenant` fails with `UnknownTenant` for a missing id and with the control error for a
   non-active tenant. It builds the `ModelSet` from the `ModelSource`, wraps `chat` in
   `MeteredChat` for that tenant, and constructs every engine with default configs over one
   shared `Graph`.
3. Two `TenantRuntime`s for different tenants share nothing but the process-wide store,
   registry, meter and queue; every engine call takes that tenant's ctx.
4. `complete_interview` calls `Sessions::complete`, enqueues `Job::Ingest` with
   `Cause::Interview(id)` when there are sources, and records `InterviewTurns` = number of
   reply sources.
5. `resolve_conflict` calls `ConflictEngine::resolve` as the caller, then (as system)
   `BeliefEngine::learn_from_resolution`, then enqueues `Job::Settle` for the resolution
   commit.
6. `ask` delegates to `AnswerEngine::ask` and records `Questions` = 1 whatever the outcome.
7. `propose_ontology` checks `Action::ManageOntology` for the caller, reads the tenant's
   Goal records as system, and calls `ko_ontology::propose`.
8. **Job handlers** (all run with the tenant's system ctx):
   - `Ingest`: `Pipeline::ingest`; records `SourcesIngested`.
   - `Settle`: loads the commit and runs `Pipeline::settle`.
   - `FindGaps`: `Agenda::find_gaps`.
   Success calls `done`; an error calls `failed` with its text. Handlers are idempotent, so a
   retried job does no harm.
9. `MemoryQueue`: FIFO; `failed` requeues at the back with `attempts + 1`; on the third
   failure the job moves to the dead list instead. A leased job is not returned by `next`
   again until `failed` is called.
10. Token usage is metered automatically because the engines use the metered chat model.

## Acceptance tests

In `crates/worker/tests/` (in-memory runtime, `MockChat` with a handler keyed on
`ChatRequest::purpose`):

- `provision_creates_active_tenant_with_admin` (1)
- `unknown_and_suspended_tenants_rejected` (2)
- `queue_fifo_retry_and_dead_letter` (9)
- `complete_interview_enqueues_ingest_and_meters` (4)
- `worker_ingest_job_builds_knowledge` (8)
- `resolve_conflict_learns_and_settles` (5, 8)
- `ask_meters_questions_and_tokens` (6, 10)
- `propose_ontology_admin_only` (7)
- `two_tenants_do_not_mix` (3; same question in both, each answer cites only its own claims)
- `failed_job_retries_then_dead_letters` (8, 9; model error injected)

## Out of scope

HTTP, MCP, authentication, a durable queue, scheduling by time, connectors and skills.
