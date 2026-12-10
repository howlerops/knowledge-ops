#![allow(clippy::unwrap_used)]
mod common;

use common::*;
use ko_interview::Agenda;
use ko_kernel::*;

#[tokio::test]
async fn agenda_interviewee_selection_order() {
    let env = env().await;
    let a = env.add("A", &["member"]).await;
    let b = env.add("B", &["member"]).await;
    let c = env.add("C", &["member"]).await;
    let d = env.add("D", &["member"]).await;
    let agenda = Agenda::new(env.graph.clone());
    let sys = env.sys();

    // 1. conflict owner wins over everything else.
    let target = env.add_domain_node("thing", "T1").await;
    env.link(OWNED_BY, target, b.into()).await;
    let owned = env.add_conflict(Some(a), ConflictStatus::Open).await;
    let q1 = env.add_question("q1", 0.3, Some(target), &[]).await;
    env.link(SPAWNED_BY, q1.into(), owned.into()).await;
    assert_eq!(agenda.interviewee_for(&sys, q1).await.unwrap(), Some(a));

    // 2. an ownerless conflict falls through to the target's owner.
    let ownerless = env.add_conflict(None, ConflictStatus::Open).await;
    let q2 = env.add_question("q2", 0.3, Some(target), &[]).await;
    env.link(SPAWNED_BY, q2.into(), ownerless.into()).await;
    assert_eq!(agenda.interviewee_for(&sys, q2).await.unwrap(), Some(b));

    // 3. most active claims: C asserts two, D one, and a retracted one is ignored.
    let t3 = env.add_domain_node("thing", "T3").await;
    env.add_claim(t3, Some(c), ClaimStatus::Active).await;
    env.add_claim(t3, Some(c), ClaimStatus::Active).await;
    env.add_claim(t3, Some(d), ClaimStatus::Active).await;
    env.add_claim(t3, Some(d), ClaimStatus::Retracted).await;
    env.add_claim(t3, Some(d), ClaimStatus::Retracted).await;
    let q3 = env.add_question("q3", 0.3, Some(t3), &[]).await;
    assert_eq!(agenda.interviewee_for(&sys, q3).await.unwrap(), Some(c));

    // 4. ties go to the lowest person id.
    let t4 = env.add_domain_node("thing", "T4").await;
    env.add_claim(t4, Some(c), ClaimStatus::Active).await;
    env.add_claim(t4, Some(d), ClaimStatus::Active).await;
    let q4 = env.add_question("q4", 0.3, Some(t4), &[]).await;
    assert_eq!(
        agenda.interviewee_for(&sys, q4).await.unwrap(),
        Some(c.min(d))
    );

    // 5. nobody to ask.
    let t5 = env.add_domain_node("thing", "T5").await;
    let q5 = env.add_question("q5", 0.3, Some(t5), &[]).await;
    assert_eq!(agenda.interviewee_for(&sys, q5).await.unwrap(), None);
    let q6 = env.add_question("q6", 0.3, None, &[]).await;
    assert_eq!(agenda.interviewee_for(&sys, q6).await.unwrap(), None);
}
