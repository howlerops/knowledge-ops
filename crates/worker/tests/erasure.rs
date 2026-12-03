#![allow(clippy::unwrap_used)]
mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::*;
use ko_index::{EmbeddingIndex, MemoryIndex};
use ko_kernel::*;
use ko_models::{Embedder, ModelError, ProviderInfo};
use ko_store::Ref;
use ko_worker::{
    FixedModels, Job, JobQueue, QueueError, QueuedJob, Runtime, RuntimeError, RuntimeParts, Worker,
};

const SECRET: &str = "ZEBRA-4711";

/// Every text lands on the same axis, so a claim is always a neighbour of any query.
struct FlatEmbedder;

#[async_trait]
impl Embedder for FlatEmbedder {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "flat".into(),
            model: "flat".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    fn dimensions(&self) -> usize {
        2
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts.iter().map(|_| vec![1.0, 0.1]).collect())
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

async fn ingest(
    e: &Env,
    t: &T,
    text: &str,
    predicate: &str,
    statement: &str,
) -> (SourceId, ClaimId) {
    let before: Vec<ClaimId> = t.claims().await.iter().map(|c| c.value.id).collect();
    let src = t.source(text, None).await;
    e.script_ok(extraction(vec![acme_claim(
        predicate, statement, statement, 1,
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
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    let claim = t
        .claims()
        .await
        .into_iter()
        .map(|c| c.value.id)
        .find(|id| !before.contains(id))
        .unwrap();
    (src, claim)
}

fn indexed(index: Arc<dyn EmbeddingIndex>) -> Setup {
    Setup {
        index: Some((index, Arc::new(FlatEmbedder))),
        ..Setup::default()
    }
}

/// Every pack on `main`, serialised.
async fn packs_json(t: &T) -> Vec<String> {
    t.all::<Pack>()
        .await
        .iter()
        .map(|p| serde_json::to_string(&p.value).unwrap())
        .collect()
}

#[tokio::test]
async fn no_pack_or_index_entry_keeps_an_erased_statement() {
    let index = Arc::new(MemoryIndex::new());
    let e = env_with(indexed(index.clone()));
    let t = e.tenant("acme-co").await;
    let secret_statement = format!("Acme pays net 30 {SECRET}");
    let (src, claim) = ingest(
        &e,
        &t,
        &format!("Acme pays net 30. {SECRET}"),
        "payment_terms",
        &secret_statement,
    )
    .await;
    // A second, unrelated source keeps the Acme entity alive.
    let (_other_src, other_claim) = ingest(
        &e,
        &t,
        "Acme renews in May.",
        "renewal",
        "Acme renews in May",
    )
    .await;

    // Before: the packs cite the claim and the index has it.
    let before = t.all::<Pack>().await;
    assert!(!before.is_empty());
    assert!(before.iter().any(|p| p.value.citations.contains(&claim)));
    let hits = index.nearest(t.id(), &[1.0, 0.1], 50).await.unwrap();
    assert!(hits.iter().any(|(id, _)| *id == NodeId::from(claim)));
    let requests_before = e.chat.requests().len();

    let erasure = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert_eq!(erasure.retracted_claims, vec![claim]);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );

    // Packs: rebuilt without the claim, and nothing in them holds the statement.
    let after = t.all::<Pack>().await;
    assert!(!after.is_empty());
    for p in &after {
        assert!(!p.value.citations.contains(&claim), "{:?}", p.value);
    }
    assert!(
        after
            .iter()
            .any(|p| p.value.citations.contains(&other_claim))
    );
    for json in packs_json(&t).await {
        assert!(!json.contains(SECRET), "{json}");
    }
    // No model call after the erasure was shown the statement.
    for req in &e.chat.requests()[requests_before..] {
        let text = serde_json::to_string(&req.messages).unwrap();
        assert!(!text.contains(SECRET), "{text}");
    }
    // Index: no entry for the erased claim, and the other claim is still there.
    let hits = index.nearest(t.id(), &[1.0, 0.1], 50).await.unwrap();
    assert!(hits.iter().all(|(id, _)| *id != NodeId::from(claim)));
    assert!(hits.iter().any(|(id, _)| *id == NodeId::from(other_claim)));
    // The node itself reads as erased, in the head and in every older commit.
    let log = t.store().log(&t.sys(), &Ref::main(), 1000).await.unwrap();
    for c in &log {
        let v = t
            .graph()
            .view(&t.sys(), &Ref::Commit(c.id.clone()))
            .await
            .unwrap();
        if let Some(node) = v.node(claim.into()).await.unwrap() {
            let json = serde_json::to_string(&*node).unwrap();
            assert!(!json.contains(SECRET), "{json}");
        }
    }
}

#[tokio::test]
async fn an_entity_made_only_from_the_erased_source_takes_its_pack_with_it() {
    let index = Arc::new(MemoryIndex::new());
    let e = env_with(indexed(index.clone()));
    let t = e.tenant("acme-co").await;
    let (src, claim) = ingest(
        &e,
        &t,
        &format!("Acme pays net 30. {SECRET}"),
        "payment_terms",
        &format!("Acme pays net 30 {SECRET}"),
    )
    .await;
    assert!(!t.all::<Pack>().await.is_empty());

    t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );

    for json in packs_json(&t).await {
        assert!(!json.contains(SECRET), "{json}");
    }
    let hits = index.nearest(t.id(), &[1.0, 0.1], 50).await.unwrap();
    assert!(hits.iter().all(|(id, _)| *id != NodeId::from(claim)));
}

fn down_runtime(e: &Env) -> Runtime {
    Runtime::new(RuntimeParts {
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
    })
}

#[tokio::test]
async fn retry_after_queue_failure_still_settles() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let (src, claim) = ingest(
        &e,
        &t,
        "Acme pays net 30.",
        "payment_terms",
        "Acme pays net 30",
    )
    .await;
    ingest(
        &e,
        &t,
        "Acme pays net 60.",
        "payment_terms",
        "Acme pays net 60",
    )
    .await;
    assert_eq!(e.queue.pending().await, 0);

    // The queue is down: the source is erased, the caller is told the settle was not queued.
    let down = down_runtime(&e).tenant(t.id()).await.unwrap();
    let err = down
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, RuntimeError::Queue(QueueError::Unavailable(_))),
        "{err:?}"
    );
    assert_eq!(e.queue.pending().await, 0);
    let status = t
        .claims()
        .await
        .into_iter()
        .find(|c| c.value.id == claim)
        .unwrap()
        .value
        .status;
    assert_eq!(status, ClaimStatus::Retracted);

    // A retry while the queue is still down fails the same way.
    let err = down
        .erase_source(&t.admin_ctx(), src, ts())
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Queue(_)), "{err:?}");

    // The queue is back: the retry finds the source already erased and queues the settle.
    let erasure_commit = t
        .graph()
        .erasure_commit(&t.sys(), src)
        .await
        .unwrap()
        .unwrap();
    let again = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert!(again.already_erased);
    assert_eq!(e.queue.pending().await, 1);
    let queued = e.queue.unfinished().await;
    assert!(matches!(
        &queued[0].job,
        Job::Settle { commit, .. } if *commit == erasure_commit
    ));
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );

    // Settled and marked: a further call queues nothing.
    let third = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert!(third.already_erased);
    assert_eq!(e.queue.pending().await, 0);
}

#[tokio::test]
async fn retry_of_erase_person_after_queue_failure_still_settles() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let bob = t.add_person("Bob", &[]).await;
    let src = t.source("Acme pays net 30.", Some(bob)).await;

    let down = down_runtime(&e).tenant(t.id()).await.unwrap();
    let err = down
        .erase_person(&t.admin_ctx(), bob, ts())
        .await
        .unwrap_err();
    assert!(matches!(err, RuntimeError::Queue(_)), "{err:?}");

    let again = t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    assert_eq!(again.already_erased, 1);
    assert_eq!(again.already_erased_sources, vec![src]);
    assert_eq!(e.queue.pending().await, 1);
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    let third = t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    assert_eq!(third.already_erased, 1);
    assert_eq!(e.queue.pending().await, 0);
}
