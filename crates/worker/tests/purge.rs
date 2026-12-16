#![allow(clippy::unwrap_used)]
mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use common::*;
use ko_answer::{AnswerBasis, Answered, Citation, Intent, Outcome, Step};
use ko_chat::{ThreadId, Turn, TurnId};
use ko_graph::PurgeStatus;
use ko_index::{EmbeddingIndex, MemoryIndex};
use ko_kernel::*;
use ko_models::{Embedder, ModelError, ProviderInfo};
use ko_store::Ref;
use ko_worker::{Job, JobQueue, Worker};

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

/// Everything the store returns for every commit reachable from every branch, as text: the
/// commits, every node changed in each, and the pairwise diffs.
async fn everything(t: &T) -> String {
    let store = t.store();
    let sys = t.sys();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let mut out = String::new();
    for c in &commits {
        out.push_str(&format!("{c:?}\n"));
        let at = Ref::Commit(c.id.clone());
        for id in &c.changed_nodes {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
        out.push_str(&format!(
            "{:?}\n",
            store
                .search_text(&sys, &at, "Acme", None, 100)
                .await
                .unwrap()
        ));
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&sys, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

#[tokio::test]
async fn the_purge_job_runs_after_an_erasure_and_removes_the_text_from_history_and_the_index() {
    let index = Arc::new(MemoryIndex::new());
    let e = env_with(Setup {
        index: Some((index.clone(), Arc::new(FlatEmbedder))),
        ..Setup::default()
    });
    let t = e.tenant("acme-co").await;
    let statement = format!("Acme pays net 30 {SECRET}");
    let (src, claim) = ingest(
        &e,
        &t,
        &format!("Acme pays net 30. {SECRET}"),
        "payment_terms",
        &statement,
    )
    .await;
    let (_other, other_claim) = ingest(
        &e,
        &t,
        "Acme renews in May.",
        "renewal",
        "Acme renews in May",
    )
    .await;

    // A chat turn that answered from the claim, written with the real chat types.
    let answered = Answered {
        text: format!("Acme pays net 30 ({SECRET})"),
        citations: vec![Citation {
            index: 1,
            claim,
            statement: statement.clone(),
            probability: 0.9,
            kind: ClaimKind::Fact,
            sources: vec![src],
        }],
        confidence: 0.9,
        open_conflicts: Vec::new(),
        packs_used: Vec::new(),
        basis: None::<AnswerBasis>,
        model: None,
        attachments_used: Vec::new(),
    };
    let turn = Turn {
        id: TurnId::new(),
        thread: ThreadId::new(),
        index: 0,
        asker: t.admin,
        message: "what are the payment terms".into(),
        standalone_question: "what are the payment terms".into(),
        intent: Intent::Question,
        noted: None,
        steps: vec![Step::Answer(answered.clone())],
        outcome: Outcome::Answered(answered),
        focus: Vec::new(),
        at: ts(),
        from_side: None,
    };
    let turn_id = NodeId::from(turn.id);
    {
        let mut tx = t.graph().tx(&t.sys(), &BranchName::main()).await.unwrap();
        tx.put(Record::new(turn)).unwrap();
        tx.commit_at(
            Cause::System { job: "test".into() },
            "turn",
            Vec::new(),
            ts(),
        )
        .await
        .unwrap();
    }
    assert!(everything(&t).await.contains(SECRET));

    let erasure = t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    assert_eq!(erasure.retracted_claims, vec![claim]);
    // A stale vector for the erased claim (as if an earlier index update had been lost).
    index
        .upsert(t.id(), vec![(claim.into(), vec![1.0, 0.1])])
        .await
        .unwrap();
    assert_eq!(
        t.graph()
            .purge_state(&t.sys(), src)
            .await
            .unwrap()
            .unwrap()
            .purge,
        PurgeStatus::Pending
    );
    // The erasure alone leaves the text in old commits.
    assert!(everything(&t).await.contains(SECRET));

    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert_eq!(e.queue.pending().await, 0);

    // The job ran (queued by the settle of the erasure): the state is done.
    let state = t.graph().purge_state(&t.sys(), src).await.unwrap().unwrap();
    assert!(matches!(state.purge, PurgeStatus::Done { .. }), "{state:?}");
    // No commit, snapshot or diff holds the text any more.
    let text = everything(&t).await;
    assert!(!text.contains(SECRET), "text remains");
    // The turn kept its structure and the cited claim, with the quote erased.
    let node = t
        .store()
        .get_node(&t.sys(), &Ref::main(), turn_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        node.props["outcome"]["Answered"]["text"],
        serde_json::json!("[erased]")
    );
    let back = Record::<Turn>::from_node(&node).unwrap().value;
    match back.outcome {
        Outcome::Answered(a) => {
            assert_eq!(a.citations[0].claim, claim);
            assert_eq!(a.citations[0].statement, "[erased]");
        }
        other => panic!("{other:?}"),
    }
    // The index no longer returns the erased claim; the other claim is still found.
    let hits = index.nearest(t.id(), &[1.0, 0.1], 50).await.unwrap();
    assert!(hits.iter().all(|(id, _)| *id != NodeId::from(claim)));
    assert!(hits.iter().any(|(id, _)| *id == NodeId::from(other_claim)));
    // The unrelated claim is still readable in history.
    assert!(text.contains("Acme renews in May"));

    // Idempotent: another purge job changes nothing and writes no commit.
    let head = t.store().resolve(&t.sys(), &Ref::main()).await.unwrap();
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(
        t.store().resolve(&t.sys(), &Ref::main()).await.unwrap(),
        head
    );
    let report = t.rt.purge_erased(ts()).await.unwrap();
    assert_eq!(report, ko_graph::PurgeReport::default());
}

#[tokio::test]
async fn a_purge_job_with_nothing_erased_does_nothing() {
    let e = env();
    let t = e.tenant("acme-co").await;
    ingest(
        &e,
        &t,
        "Acme renews in May.",
        "renewal",
        "Acme renews in May",
    )
    .await;
    let head = t.store().resolve(&t.sys(), &Ref::main()).await.unwrap();
    e.queue
        .enqueue(Job::PurgeErased { tenant: t.id() })
        .await
        .unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(
        t.store().resolve(&t.sys(), &Ref::main()).await.unwrap(),
        head
    );
}

#[tokio::test]
async fn erasing_a_person_purges_every_source_they_wrote() {
    let e = env();
    let t = e.tenant("acme-co").await;
    let bob = t.add_person("Bob", &[]).await;
    let src = t
        .source(&format!("Acme pays net 30. {SECRET}"), Some(bob))
        .await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        &format!("Acme pays net 30 {SECRET}"),
        &format!("Acme pays net 30 {SECRET}"),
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
    assert!(everything(&t).await.contains(SECRET));

    t.rt.erase_person(&t.admin_ctx(), bob, ts()).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert!(!everything(&t).await.contains(SECRET));
    let state = t.graph().purge_state(&t.sys(), src).await.unwrap().unwrap();
    assert!(matches!(state.purge, PurgeStatus::Done { .. }));
}
