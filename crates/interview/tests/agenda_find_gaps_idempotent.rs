#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::Agenda;
use ko_kernel::*;

#[tokio::test]
async fn agenda_find_gaps_idempotent() {
    let env = env().await;
    let alice = env.add("Alice", &["member"]).await;
    let uncovered = env.add_goal("Reduce churn").await;
    let covered = env.add_goal("Grow revenue").await;
    env.add_ontology(&["customer", "supplier"]).await;
    let acme = env.add_domain_node("supplier", "Acme").await;
    let known = env.add_domain_node("supplier", "Globex").await;
    // Globex has a claim; Grow revenue is covered through a node that serves it.
    env.add_claim(known, Some(alice), ClaimStatus::Active).await;
    env.link(SERVES_GOAL, known, covered.into()).await;

    let agenda = Agenda::new(env.graph.clone());
    let first = agenda.find_gaps(&env.sys(), ts()).await.unwrap();
    let mut texts: Vec<String> = env
        .questions()
        .await
        .into_iter()
        .map(|q| q.value.text)
        .collect();
    texts.sort();
    assert_eq!(
        texts,
        vec![
            "We have no customer recorded yet. Which ones matter and why?".to_owned(),
            "What should we know about Acme?".to_owned(),
            "What should we know about Reduce churn?".to_owned(),
        ]
    );
    assert_eq!(first.len(), 3);
    let qs = env.questions().await;
    assert!(qs.iter().all(|q| q.value.status == QuestionStatus::Open));
    assert!(qs.iter().all(|q| (q.value.priority - 0.3).abs() < 1e-9));
    let by_text = |t: &str| qs.iter().find(|q| q.value.text == t).unwrap().value.target;
    assert_eq!(by_text("What should we know about Acme?"), Some(acme));
    assert_eq!(
        by_text("What should we know about Reduce churn?"),
        Some(uncovered.into())
    );

    // Rerun: nothing new, nothing duplicated.
    let second = agenda.find_gaps(&env.sys(), ts()).await.unwrap();
    assert!(second.is_empty());
    assert_eq!(env.questions().await.len(), 3);
}
