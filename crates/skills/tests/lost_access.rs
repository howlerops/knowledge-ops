#![allow(clippy::unwrap_used)]
//! Spec 0218: a conflict's summary quotes its sides. When a side is relabelled so the run's
//! reader can no longer read it, the conflict is left out of the skill's prompt at once (the
//! conflict node itself keeps the labels it was written with).

mod common;

use common::*;
use ko_kernel::*;
use ko_skills::TriggerEvent;
use ko_store::Ref;

#[tokio::test]
async fn a_conflict_with_an_unreadable_side_is_not_listed() {
    let t = T::new().await;
    let member = t.role("member").await;
    let mia = t.add_person("Mia Member", &["member"]).await;
    let acme = t.node("Customer", "Acme").await;
    let (a, _) = t.claim(acme, "Acme pays net 30", &[], &[]).await;
    let (b, _) = t.claim(acme, "Acme pays net 60 SECRETX", &[], &[]).await;
    let c = Conflict {
        id: ConflictId::new(),
        claims: vec![a, b],
        status: ConflictStatus::Open,
        owner: None,
        summary: "\"Acme pays net 30\" vs \"Acme pays net 60 SECRETX\"".into(),
        resolution: None,
        opened_at: ts(),
    };
    t.put(Record::new(c)).await;
    let s = skill("Conflicts", vec![member], &["list_conflicts"]);
    t.put(Record::new(s.clone())).await;

    // Control: both sides readable, the conflict is listed.
    t.engine
        .run(&t.ctx(mia), s.id, mia, TriggerEvent::OnDemand, later())
        .await
        .unwrap();
    assert!(t.sent_text().contains("SECRETX"));

    // One side relabelled, as a file relabel does in one commit.
    let store = t.graph.system_store(&t.sys()).unwrap();
    let mut node = store
        .get_node(&t.sys(), &Ref::main(), b.into())
        .await
        .unwrap()
        .unwrap();
    node.labels = labels(&["confidential"]);
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "relabel file", Vec::new(), ts())
        .await
        .unwrap();

    let before = t.chat.requests().len();
    let run = t
        .engine
        .run(&t.ctx(mia), s.id, mia, TriggerEvent::OnDemand, later())
        .await
        .unwrap();
    let sent: String = t.chat.requests()[before..]
        .iter()
        .map(|r| serde_json::to_string(r).unwrap())
        .collect();
    assert!(!sent.contains("SECRETX"), "leak: {sent}");
    assert!(sent.contains("Open conflicts: 0"), "{sent}");
    assert!(!run.output.contains("SECRETX"));
}
