#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::Agenda;
use ko_kernel::*;
use ko_store::Ref;

#[tokio::test]
async fn agenda_ranked_boosts_conflict_questions() {
    let env = env().await;
    let alice = env.add("Alice", &["member"]).await;
    let covered = env.add_domain_node("thing", "Covered").await;
    let bare = env.add_domain_node("thing", "Bare").await;
    env.add_claim(covered, Some(alice), ClaimStatus::Active)
        .await;

    let plain = env.add_question("plain", 0.55, None, &[]).await;
    let open = env.add_conflict(None, ConflictStatus::Open).await;
    let resolved = env.add_conflict(None, ConflictStatus::Resolved).await;
    let boosted = env.add_question("boosted", 0.3, None, &[]).await;
    env.link(SPAWNED_BY, boosted.into(), open.into()).await;
    let not_boosted = env.add_question("resolved conflict", 0.3, None, &[]).await;
    env.link(SPAWNED_BY, not_boosted.into(), resolved.into())
        .await;
    let uncovered = env.add_question("uncovered", 0.3, Some(bare), &[]).await;
    let covered_q = env.add_question("covered", 0.29, Some(covered), &[]).await;

    let agenda = Agenda::new(env.graph.clone());
    let view = env
        .graph
        .view(&env.ctx(env.admin), &Ref::main())
        .await
        .unwrap();
    let ranked = agenda.ranked(&view).await.unwrap();
    let order: Vec<QuestionId> = ranked.iter().map(|(q, _)| q.value.value.id).collect();
    assert_eq!(
        order,
        vec![boosted, plain, uncovered, not_boosted, covered_q]
    );
    let score = |id: QuestionId| {
        ranked
            .iter()
            .find(|(q, _)| q.value.value.id == id)
            .unwrap()
            .1
    };
    assert!((score(boosted) - 1.3).abs() < 1e-9);
    assert!((score(uncovered) - 0.5).abs() < 1e-9);
    assert!((score(covered_q) - 0.29).abs() < 1e-9);
}
