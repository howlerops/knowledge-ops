#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use async_trait::async_trait;
use common::*;
use ko_answer::{AnswerConfig, AnswerEngine, Outcome};
use ko_index::{EmbeddingIndex, Indexer, MemoryIndex};
use ko_models::{Embedder, ModelError, ModelSet, ProviderInfo};

/// Deterministic embedder: every word of a synonym group lands on the same axis, so
/// "late" and "behind" are the same direction while sharing no characters. Other words are
/// hashed onto axes 4..16, which the question never uses.
struct SynEmbedder;

const GROUPS: &[&[&str]] = &[
    &["late", "behind", "delayed", "slow", "tardy"],
    &["shipments", "deliveries", "orders", "parcels"],
    &["refund", "reimbursement", "payback"],
    &["boss", "manager", "supervisor"],
];

impl SynEmbedder {
    fn one(text: &str) -> Vec<f32> {
        let mut v = vec![0f32; 16];
        for w in text
            .split(|c: char| !c.is_alphanumeric())
            .filter(|w| !w.is_empty())
        {
            let w = w.to_lowercase();
            if let Some(i) = GROUPS.iter().position(|g| g.contains(&w.as_str())) {
                v[i] += 1.0;
            } else {
                let slot = 4 + w.bytes().map(usize::from).sum::<usize>() % 12;
                v[slot] += 0.2;
            }
        }
        v
    }
}

#[async_trait]
impl Embedder for SynEmbedder {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "syn".into(),
            model: "syn-16".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    fn dimensions(&self) -> usize {
        16
    }
    async fn embed(&self, texts: &[String]) -> Result<Vec<Vec<f32>>, ModelError> {
        Ok(texts.iter().map(|t| Self::one(t)).collect())
    }
}

const RELEVANT: &str = "deliveries often arrive a day behind";
const QUESTION: &str = "are late shipments an issue?";

/// Replaces the engine with one over the same graph and chat, optionally with an index that
/// has been built from the tenant's graph.
async fn engine(t: &mut T, with_index: bool) -> Arc<MemoryIndex> {
    let index = Arc::new(MemoryIndex::new());
    let mut models = ModelSet::offline(t.chat.clone());
    models.embedder = Arc::new(SynEmbedder);
    let store = t.graph.system_store(&t.sys()).unwrap();
    let indexer = Indexer::new(store, models.embedder.clone(), index.clone());
    indexer.rebuild(&t.sys()).await.unwrap();
    let mut e = AnswerEngine::new(t.graph.clone(), models, AnswerConfig::default());
    if with_index {
        e = e.with_index(index.clone());
    }
    t.engine = e;
    index
}

async fn world() -> T {
    // The router gives no search terms, so lexical search only has the question's own words.
    T::scripted(router_reply("Checking.", &[]), answer_reply(&[1], 0.9)).await
}

#[tokio::test]
async fn found_only_through_the_index() {
    let mut t = world().await;
    let depot = t.node("Depot", "North depot").await;
    t.claim(depot, RELEVANT, 0.9, &[], &[]).await;
    t.claim(depot, "the depot has two docks", 0.9, &[], &[])
        .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;

    // Control: no word is shared, so lexical search finds nothing.
    engine(&mut t, false).await;
    let (out, _) = t.ask(&t.ctx(member), QUESTION).await;
    assert!(matches!(out.unwrap(), Outcome::Unanswered { .. }));
    assert!(t.requests_for(ko_models::Purpose::Answer).is_empty());

    // With the index the relevant claim is a seed and is cited.
    engine(&mut t, true).await;
    let (out, _) = t.ask(&t.ctx(member), QUESTION).await;
    let answered = answered(out.unwrap());
    assert_eq!(answered.citations.len(), 1);
    assert_eq!(answered.citations[0].statement, RELEVANT);
    let req = t.requests_for(ko_models::Purpose::Answer);
    assert_eq!(req.len(), 1);
    assert!(serde_json::to_string(&req[0]).unwrap().contains(RELEVANT));
}

#[tokio::test]
async fn vector_hits_the_asker_cannot_read_are_dropped() {
    let mut t = world().await;
    let depot = t.node("Depot", "North depot").await;
    t.claim(depot, "the depot has two docks", 0.9, &[], &[])
        .await;
    t.claim(
        depot,
        "deliveries arrive a day behind SECRETLATE because of the strike",
        0.9,
        &["confidential"],
        &[],
    )
    .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;
    let index = engine(&mut t, true).await;
    // The restricted claim really is in the index (ids only), so the drop is the view's doing.
    assert!(index.len(t.tenant).await.unwrap() >= 2);

    let (out, steps) = t.ask(&t.ctx(member), QUESTION).await;
    let outcome = out.unwrap();
    let everything = format!("{} {:?} {:?}", t.sent_text(), steps, outcome);
    assert!(!everything.contains("SECRET"), "leak: {everything}");
    assert!(matches!(outcome, Outcome::Unanswered { .. }));

    // Control: someone cleared for confidential gets it through the same index.
    let lead = t.add_person("Hedy Lamarr", &["lead"]).await;
    let (out, _) = t.ask(&t.ctx(lead), QUESTION).await;
    let a = answered(out.unwrap());
    assert!(a.citations[0].statement.contains("SECRETLATE"));
}

#[tokio::test]
async fn private_scope_vector_hits_are_dropped() {
    let mut t = world().await;
    let depot = t.node("Depot", "North depot").await;
    let owner = t.add_person("Hedy Lamarr", &["member"]).await;
    let scope = t.private_scope(owner).await;
    t.claim(depot, "parcels are delayed PRIVATENOTE", 0.9, &[], &[scope])
        .await;
    let other = t.add_person("Grace Hopper", &["member"]).await;
    engine(&mut t, true).await;
    let (out, steps) = t.ask(&t.ctx(other), QUESTION).await;
    let everything = format!("{} {:?} {:?}", t.sent_text(), steps, out.unwrap());
    assert!(!everything.contains("PRIVATENOTE"), "leak: {everything}");
}

#[tokio::test]
async fn behaviour_is_unchanged_without_an_index() {
    let mut t = world().await;
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme renews every January", 0.9, &[], &[])
        .await;
    t.claim(acme, "Acme pays net 30", 0.9, &[], &[]).await;
    let member = t.add_person("Grace Hopper", &["member"]).await;

    engine(&mut t, false).await;
    let (plain, plain_steps) = t.ask(&t.ctx(member), "Acme renews when?").await;
    let plain = answered(plain.unwrap());
    let plain_prompt = t.sent_text();

    // An index changes nothing for a question whose words match lexically and whose
    // neighbours are the same claims.
    let mut t2 = world().await;
    let acme = t2.node("Customer", "Acme").await;
    t2.claim(acme, "Acme renews every January", 0.9, &[], &[])
        .await;
    t2.claim(acme, "Acme pays net 30", 0.9, &[], &[]).await;
    let member2 = t2.add_person("Grace Hopper", &["member"]).await;
    engine(&mut t2, true).await;
    let (hybrid, hybrid_steps) = t2.ask(&t2.ctx(member2), "Acme renews when?").await;
    let hybrid = answered(hybrid.unwrap());
    assert_eq!(plain.citations.len(), hybrid.citations.len());
    assert_eq!(plain.citations[0].statement, hybrid.citations[0].statement);
    assert_eq!(tools(&plain_steps), tools(&hybrid_steps));
    assert!(plain_prompt.contains("Acme renews every January"));
}

#[tokio::test]
async fn an_index_that_knows_nothing_changes_nothing() {
    let mut t = world().await;
    let acme = t.node("Customer", "Acme").await;
    t.claim(acme, "Acme renews every January", 0.9, &[], &[])
        .await;
    let member = t.add_person("Grace Hopper", &["member"]).await;
    // An empty index (never built): lexical results are what remains.
    let mut models = ModelSet::offline(t.chat.clone());
    models.embedder = Arc::new(SynEmbedder);
    t.engine = AnswerEngine::new(t.graph.clone(), models, AnswerConfig::default())
        .with_index(Arc::new(MemoryIndex::new()));
    let (out, _) = t.ask(&t.ctx(member), "Acme renews when?").await;
    assert_eq!(answered(out.unwrap()).citations.len(), 1);
}
