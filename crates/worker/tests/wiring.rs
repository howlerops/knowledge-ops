#![allow(clippy::unwrap_used)]
mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::*;
use ko_answer::{CollectSteps, Outcome};
use ko_control::{
    HostPolicy, MemoryRegistry, ProviderConfig, SecretStore, Tenant, TenantRegistry, TenantStatus,
};
use ko_index::{EmbeddingIndex, IndexError, MemoryIndex};
use ko_kernel::*;
use ko_models::{Embedder, MockChat, ModelError, ModelSet, ProviderInfo};
use ko_store::Ref;
use ko_vault::{DirBlobs, LocalKms, Vault};
use ko_worker::{
    Candidate, FixedModels, Job, JobQueue, ModelSource, QueueError, QueuedJob, Runtime,
    RuntimeError, RuntimeParts, TenantModels, VaultSecrets, Worker,
};
use serde_json::json;

// ---- doubles ---------------------------------------------------------------------------

/// Vectors by meaning, not by word: every word of the payment family points the same way.
struct ConceptEmbedder;

const PAYMENT: &[&str] = &[
    "pays", "pay", "net", "settle", "invoices", "bills", "payment",
];

#[async_trait]
impl Embedder for ConceptEmbedder {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "concept".into(),
            model: "concept".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    fn dimensions(&self) -> usize {
        2
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts
            .iter()
            .map(|t| {
                let hits = t
                    .to_lowercase()
                    .split(|c: char| !c.is_alphanumeric())
                    .filter(|w| PAYMENT.contains(w))
                    .count();
                vec![hits as f32, 0.1]
            })
            .collect())
    }
}

/// A `MemoryIndex` that counts how often it is asked for neighbours.
#[derive(Default)]
struct Counting {
    inner: MemoryIndex,
    nearest: std::sync::atomic::AtomicUsize,
}

impl Counting {
    fn nearest_calls(&self) -> usize {
        self.nearest.load(std::sync::atomic::Ordering::SeqCst)
    }
}

#[async_trait]
impl EmbeddingIndex for Counting {
    async fn upsert(&self, t: TenantId, items: Vec<(NodeId, Vec<f32>)>) -> Result<(), IndexError> {
        self.inner.upsert(t, items).await
    }
    async fn remove(&self, t: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        self.inner.remove(t, ids).await
    }
    async fn nearest(
        &self,
        t: TenantId,
        q: &[f32],
        n: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        self.nearest
            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        self.inner.nearest(t, q, n).await
    }
    async fn len(&self, t: TenantId) -> Result<usize, IndexError> {
        self.inner.len(t).await
    }
}

struct FailingEmbedder;

#[async_trait]
impl Embedder for FailingEmbedder {
    fn info(&self) -> ProviderInfo {
        ConceptEmbedder.info()
    }
    fn dimensions(&self) -> usize {
        2
    }
    async fn embed(&self, _texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Err(ModelError::Scripted("embedder down".into()))
    }
}

struct FailingIndex;

#[async_trait]
impl EmbeddingIndex for FailingIndex {
    async fn upsert(&self, _: TenantId, _: Vec<(NodeId, Vec<f32>)>) -> Result<(), IndexError> {
        Err(IndexError::EmbeddingCount {
            expected: 1,
            got: 0,
        })
    }
    async fn remove(&self, _: TenantId, _: &[NodeId]) -> Result<(), IndexError> {
        Err(IndexError::NotSystem)
    }
    async fn nearest(
        &self,
        _: TenantId,
        _: &[f32],
        _: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        Err(IndexError::NotSystem)
    }
    async fn len(&self, _: TenantId) -> Result<usize, IndexError> {
        Err(IndexError::NotSystem)
    }
}

/// A queue that refuses everything.
struct DownQueue;

#[async_trait]
impl JobQueue for DownQueue {
    async fn enqueue(&self, _job: Job) -> Result<u64, QueueError> {
        Err(QueueError::Unavailable("connection refused".into()))
    }
    async fn next(&self) -> Option<QueuedJob> {
        None
    }
    async fn done(&self, _id: u64) {}
    async fn failed(&self, _id: u64, _error: String) {}
    async fn dead(&self) -> Vec<(QueuedJob, String)> {
        Vec::new()
    }
    async fn pending(&self) -> usize {
        0
    }
}

fn indexed(index: Arc<dyn EmbeddingIndex>, embedder: Arc<dyn Embedder>) -> Setup {
    Setup {
        index: Some((index, embedder)),
        ..Setup::default()
    }
}

async fn ingest_one(
    e: &Env,
    t: &T,
    author: Option<PersonId>,
    text: &str,
    statement: &str,
) -> (SourceId, ClaimId) {
    let before: Vec<ClaimId> = t.claims().await.iter().map(|c| c.value.id).collect();
    let src = t.source(text, author).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        statement,
        statement,
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let claim = t
        .claims()
        .await
        .into_iter()
        .map(|c| c.value.id)
        .find(|id| !before.contains(id))
        .unwrap();
    (src, claim)
}

async fn status_of(t: &T, id: ClaimId) -> ClaimStatus {
    t.claims()
        .await
        .into_iter()
        .find(|c| c.value.id == id)
        .unwrap()
        .value
        .status
}

// ---- vault ------------------------------------------------------------------------------

#[tokio::test]
async fn sources_are_sealed_by_default_and_readable_through_views() {
    // In-memory constructors carry a vault.
    let rt = Runtime::in_memory(ModelSet::offline(Arc::new(MockChat::new())));
    assert!(rt.vault().is_some());

    let e = env();
    let t = e.tenant("acme-co").await;
    let id = t.source("The renewal code is ZEBRA-4711.", None).await;

    // The stored node holds ciphertext only.
    let raw = t.all::<Source>().await;
    assert_eq!(raw.len(), 1);
    assert!(matches!(raw[0].value.content, SourceContent::Sealed { .. }));
    assert!(!format!("{:?}", raw[0]).contains("ZEBRA"));

    // Views open it.
    let view = t.graph().view(&t.admin_ctx(), &Ref::main()).await.unwrap();
    let seen = view.records::<Source>().await.unwrap();
    assert_eq!(
        seen[0].get().value.content,
        SourceContent::Inline {
            text: "The renewal code is ZEBRA-4711.".into(),
            language: "en".into()
        }
    );
    let opened = t
        .graph()
        .open_source(&t.sys(), &Ref::main(), id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(opened.value.content, SourceContent::Inline { .. }));
}

#[tokio::test]
async fn provider_key_survives_a_new_runtime_over_the_same_vault() {
    let dir = tempfile::tempdir().unwrap();
    let master = [7u8; 32];
    let open = || {
        Arc::new(Vault::new(
            Arc::new(LocalKms::from_master_key(&master)),
            Arc::new(DirBlobs::open(dir.path()).unwrap()),
        ))
    };
    let registry = MemoryRegistry::new();
    let tenant = Tenant {
        id: TenantId::new(),
        slug: "acme".into(),
        name: "acme".into(),
        region: Region::new("us-east"),
        domains: vec![],
        regulated: false,
        status: TenantStatus::Active,
        created_at: ts(),
    };
    registry.create(tenant.clone()).await.unwrap();
    let build = |vault: Arc<Vault>| {
        TenantModels::new(
            Arc::new(FixedModels(ModelSet::offline(Arc::new(MockChat::new())))),
            Arc::new(registry.clone()),
            Arc::new(VaultSecrets::new(vault)),
        )
        .with_host_policy(HostPolicy::default())
    };

    let first = build(open());
    first
        .save(
            &tenant,
            Candidate {
                provider: ProviderConfig::OpenAiCompat {
                    base_url: "https://api.z.ai/api/coding/paas/v4".into(),
                    model: "glm-5.4".into(),
                    self_hosted: false,
                    covered_by_agreement: false,
                },
                preset: Some("zai".into()),
                api_key: Some("sk-live-123".into()),
            },
            PersonId::new(),
            ts(),
        )
        .await
        .unwrap();
    assert!(first.key_set(tenant.id).await.unwrap());
    drop(first);

    // A new process: a fresh vault object over the same directory and master key.
    let second = build(open());
    assert!(second.key_set(tenant.id).await.unwrap());
    let info = second.models_for(&tenant).await.unwrap().chat.info();
    assert_eq!(
        (info.name.as_str(), info.model.as_str()),
        ("openai-compat", "glm-5.4")
    );
    let secrets = VaultSecrets::new(open());
    assert_eq!(
        secrets
            .get(tenant.id, "chat_api_key")
            .await
            .unwrap()
            .as_deref(),
        Some("sk-live-123")
    );
    // The key is not on disk in the clear.
    for entry in walk(dir.path()) {
        let bytes = std::fs::read(&entry).unwrap();
        assert!(!String::from_utf8_lossy(&bytes).contains("sk-live-123"));
    }
    // Another tenant has none.
    assert!(
        !secrets
            .exists(TenantId::new(), "chat_api_key")
            .await
            .unwrap()
    );

    second.clear(tenant.id).await.unwrap();
    assert!(!secrets.exists(tenant.id, "chat_api_key").await.unwrap());
}

fn walk(dir: &std::path::Path) -> Vec<std::path::PathBuf> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            out.extend(walk(&path));
        } else {
            out.push(path);
        }
    }
    out
}

// ---- erasure ----------------------------------------------------------------------------

#[tokio::test]
async fn erase_source_retracts_settles_and_logs_without_text() {
    let index = Arc::new(MemoryIndex::new());
    let e = env_with(indexed(index.clone(), Arc::new(ConceptEmbedder)));
    let t = e.tenant("acme-co").await;
    let (src, claim) = ingest_one(
        &e,
        &t,
        None,
        "Acme pays net 30. Renewal code ZEBRA-4711.",
        "Acme pays net 30.",
    )
    .await;
    assert!(index.len(t.id()).await.unwrap() >= 1);
    let indexed_before = index.len(t.id()).await.unwrap();
    assert_eq!(e.queue.pending().await, 0);

    let erasure = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert!(!erasure.already_erased);
    assert_eq!(erasure.retracted_claims, vec![claim]);

    // The claim is retracted and gone from the index right away.
    let claims = t.claims().await;
    assert_eq!(claims[0].value.status, ClaimStatus::Retracted);
    // The claim leaves the index, and so does the entity that existed only because of it.
    assert!(index.len(t.id()).await.unwrap() < indexed_before);
    let hits = index.nearest(t.id(), &[1.0, 0.1], 10).await.unwrap();
    assert!(hits.iter().all(|(id, _)| *id != NodeId::from(claim)));

    // The settle job is queued and runs.
    assert_eq!(e.queue.pending().await, 1);
    let queued = e.queue.unfinished().await;
    assert!(matches!(
        &queued[0].job,
        Job::Settle { commit, .. } if Some(commit) == erasure.commit.as_ref()
    ));
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert_eq!(e.queue.pending().await, 0);

    // The ledger names who erased what, and holds no text.
    let log = t.store().log(&t.sys(), &Ref::main(), 1000).await.unwrap();
    let entry = log
        .iter()
        .find(|c| Some(&c.id) == erasure.commit.as_ref())
        .unwrap();
    assert_eq!(entry.meta.actor, Actor::Person(t.admin));
    assert!(entry.meta.message.contains(&src.to_string()));
    for c in &log {
        assert!(!c.meta.message.contains("ZEBRA"));
    }
    // The text is unreadable now, in the head and in old commits alike.
    let opened = t
        .graph()
        .open_source(&t.sys(), &Ref::main(), src)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        opened.value.content,
        SourceContent::Shredded { .. }
    ));
    let dump = format!("{:?}", t.all::<Source>().await);
    assert!(!dump.contains("ZEBRA"));

    // Again: nothing to do, nothing queued.
    let again = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert!(again.already_erased);
    assert_eq!(e.queue.pending().await, 0);
}

#[tokio::test]
async fn erase_person_erases_every_source_they_authored() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let bob = t.add_person("Bob", &["member"]).await;
    let cleo = t.add_person("Cleo", &["member"]).await;
    let (b1, c1) = ingest_one(&e, &t, Some(bob), "Bob one", "Acme pays net 30.").await;
    let (b2, c2) = ingest_one(&e, &t, Some(bob), "Bob two", "Acme pays net 60.").await;
    let (keep, c3) = ingest_one(&e, &t, Some(cleo), "Cleo one", "Acme pays net 45.").await;
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;

    let erasure = t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    let mut erased = erasure.sources_erased.clone();
    erased.sort();
    let mut expected = vec![b1, b2];
    expected.sort();
    assert_eq!(erased, expected);
    assert_eq!(erasure.commits.len(), 2);
    let mut retracted = erasure.retracted_claims.clone();
    retracted.sort();
    let mut expected = vec![c1, c2];
    expected.sort();
    assert_eq!(retracted, expected);

    assert_eq!(status_of(&t, c1).await, ClaimStatus::Retracted);
    assert_eq!(status_of(&t, c2).await, ClaimStatus::Retracted);
    assert_ne!(status_of(&t, c3).await, ClaimStatus::Retracted);
    let kept = t
        .graph()
        .open_source(&t.sys(), &Ref::main(), keep)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(kept.value.content, SourceContent::Inline { .. }));

    // One settle per erasure commit, and they run.
    assert_eq!(e.queue.pending().await, 2);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());

    // Idempotent.
    let again = t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    assert!(again.sources_erased.is_empty());
    assert_eq!(again.already_erased, 2);
    assert_eq!(e.queue.pending().await, 0);
}

// ---- index ------------------------------------------------------------------------------

#[tokio::test]
async fn ingest_updates_the_index_and_answers_find_a_paraphrase() {
    let index = Arc::new(Counting::default());
    let e = env_with(indexed(index.clone(), Arc::new(ConceptEmbedder)));
    let t = e.tenant("acme-co").await;
    // Lexical search must not be what finds it.
    *e.router_reply.lock().unwrap() = json!({
        "ack": "Looking.", "plan": "answer", "clarifying_question": null,
        "search_terms": ["zzzz"], "types": [],
        "standalone_question": "", "intent": "question", "noted": null
    });
    *e.cite.lock().unwrap() = "pays net".into();
    let question = "How quickly do customers settle invoices?";

    let calls_before = e.chat.requests().len() as u64;
    let (_, claim) = ingest_one(&e, &t, None, "Acme pays net 30.", "Acme pays net 30.").await;
    assert!(index.len(t.id()).await.unwrap() >= 1);
    let ingest_calls = e.chat.requests().len() as u64 - calls_before;
    // Embedding calls are metered with the rest of the tenant's model usage.
    let input = e.totals(t.id()).await[&ko_control::Metric::InputTokens];
    assert!(
        input > ingest_calls * INPUT,
        "{input} vs {ingest_calls} calls"
    );

    let outcome =
        t.rt.ask(&t.admin_ctx(), question, &CollectSteps::new(), ts())
            .await
            .unwrap();
    let Outcome::Answered(answered) = &outcome else {
        panic!("{outcome:?}");
    };
    assert_eq!(answered.citations.len(), 1);
    assert_eq!(answered.citations[0].claim, claim);

    // The index was consulted for the question.
    assert!(index.nearest_calls() >= 1);

    // Reindex rebuilds from the graph.
    index.remove(t.id(), &[NodeId::from(claim)]).await.unwrap();
    e.rt.queue()
        .enqueue(Job::Reindex { tenant: t.id() })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let hits = index.nearest(t.id(), &[1.0, 0.1], 5).await.unwrap();
    assert_eq!(hits[0].0, NodeId::from(claim));
}

#[tokio::test]
async fn index_failure_does_not_fail_ingest() {
    let cases: Vec<(Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>)> = vec![
        (Arc::new(FailingIndex), Arc::new(ConceptEmbedder)),
        (Arc::new(MemoryIndex::new()), Arc::new(FailingEmbedder)),
    ];
    for (index, embedder) in cases {
        let e = env_with(indexed(index, embedder));
        let t = e.tenant("acme-co").await;
        let (src, _) = ingest_one(&e, &t, None, "Acme pays net 30.", "Acme pays net 30.").await;
        assert_eq!(t.claims().await.len(), 1);
        assert!(
            e.queue.dead().await.is_empty(),
            "{:?}",
            e.queue.dead().await
        );
        assert_eq!(e.queue.pending().await, 0);
        assert_eq!(
            e.totals(t.id()).await[&ko_control::Metric::SourcesIngested],
            1
        );

        // Answers fall back to lexical search.
        let outcome =
            t.rt.ask(
                &t.admin_ctx(),
                "How does Acme pay?",
                &CollectSteps::new(),
                ts(),
            )
            .await
            .unwrap();
        assert!(matches!(outcome, Outcome::Answered(_)), "{outcome:?}");

        // Erasure also succeeds with a broken index.
        t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    }
}

// ---- queue ------------------------------------------------------------------------------

#[tokio::test]
async fn enqueue_failure_is_an_error_not_a_success() {
    let e = env();
    let down = Runtime::new(RuntimeParts {
        store: e.store.clone(),
        registry: e.registry.clone(),
        meter: e.meter.clone(),
        models: Arc::new(FixedModels(e.models.clone())),
        queue: Arc::new(DownQueue),
        policies: ko_policy::PolicySet::default_policies(),
        connectors: Arc::new(ko_worker::NoConnectors),
        actions: ko_skills::ActionRegistry::new(),
        allowed_actions: Default::default(),
        vault: Some(e.vault.clone()),
        index: None,
    });
    let t = e.tenant("acme-co").await;
    let src = t.source("Acme pays net 30.", None).await;
    let rt = down.tenant(t.id()).await.unwrap();

    // The erasure happened, but the follow-up work was not queued: that is reported.
    let err = rt
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, RuntimeError::Queue(QueueError::Unavailable(_))),
        "{err:?}"
    );
    assert!(!err.to_string().contains("Acme"));

    let err = DownQueue
        .enqueue(Job::FindGaps { tenant: t.id() })
        .await
        .unwrap_err();
    assert_eq!(err, QueueError::Unavailable("connection refused".into()));
}

// ---- crash repair -----------------------------------------------------------------------

#[tokio::test]
async fn repair_in_the_background_does_not_hold_up_the_first_use_and_shutdown_waits_for_it() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let lost = t.source("Acme pays net 30.", None).await;
    assert_eq!(e.queue.pending().await, 0);

    // A new process that repairs in the background (ko-server): the first use returns, and
    // the repair has queued the lost source once the runtime has stopped.
    let restarted = e.runtime(Setup::default());
    restarted.repair_in_background();
    restarted.tenant(t.id()).await.unwrap();
    restarted.shutdown().await;
    let jobs = e.queue.unfinished().await;
    let repaired: Vec<&Job> = jobs
        .iter()
        .map(|j| &j.job)
        .filter(|j| matches!(j, Job::Ingest { sources, .. } if sources == &vec![lost]))
        .collect();
    assert_eq!(repaired.len(), 1);

    // Once per process, as when it runs inline: later uses queue nothing more.
    restarted.tenant(t.id()).await.unwrap();
    restarted.shutdown().await;
    assert_eq!(e.queue.pending().await, 1);
}

#[tokio::test]
async fn repair_enqueues_ingest_for_an_uningested_source_once() {
    let e = env();
    let t = e.tenant("acme-co").await;
    // Committed, never ingested: the process died before the job ran.
    let lost = t.source("Acme pays net 30.", None).await;
    // Ingested earlier (has a claim) and queued already: neither is repaired.
    let (_done, _) = ingest_one(&e, &t, None, "Acme pays net 60.", "Acme pays net 60.").await;
    let queued = t.source("Acme pays net 45.", None).await;
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![queued],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    assert_eq!(e.queue.pending().await, 1);

    // A new process: first use of the tenant runs repair.
    let restarted = e.runtime(Setup::default());
    restarted.tenant(t.id()).await.unwrap();
    assert_eq!(e.queue.pending().await, 2);
    let jobs = e.queue.unfinished().await;
    let repaired: Vec<&Job> = jobs
        .iter()
        .map(|j| &j.job)
        .filter(|j| matches!(j, Job::Ingest { sources, .. } if sources == &vec![lost]))
        .collect();
    assert_eq!(repaired.len(), 1);

    // Using the tenant again, or asking for a repair, queues nothing more.
    restarted.tenant(t.id()).await.unwrap();
    restarted
        .queue()
        .enqueue(Job::Repair { tenant: t.id() })
        .await
        .unwrap();
    // Run only the first two jobs' worth: the queued one, then the repair ingest.
    e.script_ok(empty_extraction());
    e.script_ok(empty_extraction());
    Worker::new(restarted.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert_eq!(e.queue.pending().await, 0);

    // After ingest the sources are marked, even though they produced no claims: another
    // restart finds nothing to repair.
    let again = e.runtime(Setup::default());
    again.tenant(t.id()).await.unwrap();
    assert_eq!(e.queue.pending().await, 0);
    // The marker is an internal node, not knowledge.
    let view = t.graph().view(&t.admin_ctx(), &Ref::main()).await.unwrap();
    assert!(
        view.nodes_of_type(&TypeName::new("IngestMarker"))
            .await
            .unwrap()
            .is_empty()
    );
}
