#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_chat::{ChatError, ProposalStatus, ThreadRole, TurnView};
use ko_graph::ROLE_MEMBER;
use ko_kernel::*;
use ko_store::Ref;
use serde_json::{Value, json};

#[tokio::test]
async fn topic_stats_count_subjects_without_identity() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let zed = w.entity("Customer", "Zed").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    w.claim(acme, "region", "emea", "Acme is in EMEA", &[], &[])
        .await;
    w.claim(zed, "city", "oslo", "Zed is in Oslo", &[], &[])
        .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.engine
        .share(&w.ctx(mia), t.id, pat, ThreadRole::Participant, ts(2))
        .await
        .unwrap();

    w.script().cite = "Acme".into(); // cites both Acme claims: one subject, counted once
    w.ask(mia, t.id, "SECRETWORDING Acme details").await;
    w.ask(pat, t.id, "Acme details again").await;
    w.script().cite = "Zed".into();
    w.ask(mia, t.id, "Zed city").await;
    // An unanswerable question counts for nothing.
    w.script().router = Box::new(|m| router_reply(m, "question", Value::Null, &["nothing"]));
    w.script().answer =
        json!({"answerable": false, "answer": "No.", "used": [], "confidence": 0.9});
    w.script().cite = String::new();
    w.ask(mia, t.id, "unknownsubject").await;

    let top = w.engine.popular_subjects(&w.sys(), 10).await.unwrap();
    assert_eq!(top, vec![(acme, 2), (zed, 1)]);
    assert_eq!(
        w.engine.popular_subjects(&w.sys(), 1).await.unwrap(),
        vec![(acme, 2)]
    );

    // Internal: no role, and no person, thread or wording on the record.
    for who in [mia, w.admin] {
        assert!(
            w.engine
                .popular_subjects(&w.ctx(who), 10)
                .await
                .unwrap()
                .is_empty()
        );
    }
    let stats = w.nodes("TopicStats").await;
    assert_eq!(stats.len(), 2);
    for n in &stats {
        assert!(n.labels.contains(&Label::new("internal").unwrap()));
        assert!(n.scopes.is_empty());
        let s = serde_json::to_string(n).unwrap();
        for forbidden in [
            mia.to_string(),
            pat.to_string(),
            t.id.to_string(),
            "SECRETWORDING".to_owned(),
            "details".to_owned(),
        ] {
            assert!(!s.contains(&forbidden), "{forbidden} in {s}");
        }
        let keys: Vec<&String> = n.props.keys().collect();
        assert_eq!(keys, vec!["count", "subject"]);
    }
}

#[tokio::test]
async fn delete_thread_removes_turns_keeps_saved_knowledge() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let disputed = w
        .claim(acme, "payment terms", "net30", "Acme pays net 30", &[], &[])
        .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    w.script().router = Box::new(|m| {
        if let Some(f) = m.strip_prefix("FYI ") {
            router_reply("", "statement", json!(f), &[])
        } else {
            router_reply(m, "question", Value::Null, &["Acme"])
        }
    });
    let t = w.thread(mia).await;
    w.engine
        .share(&w.ctx(mia), t.id, pat, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    let answered = w.ask(mia, t.id, "Acme payment terms?").await;
    let stated = w.ask(mia, t.id, "FYI Acme moved to net 45 terms").await;
    let proposal = stated.capture.unwrap();
    let saved = w
        .engine
        .save_capture(&w.ctx(mia), proposal.id, false, ts(20))
        .await
        .unwrap();
    let fix = w
        .engine
        .correct(
            &w.ctx(mia),
            answered.turn.id,
            disputed,
            "Acme pays net 60",
            false,
            ts(21),
        )
        .await
        .unwrap();
    w.engine
        .rate(
            &w.ctx(pat),
            answered.turn.id,
            ko_chat::Rating::Helpful,
            None,
            ts(22),
        )
        .await
        .unwrap();
    let offered = w
        .ask(mia, t.id, "FYI Zed is in Oslo")
        .await
        .capture
        .unwrap();
    assert!(!w.nodes("Turn").await.is_empty());
    assert!(!w.nodes("Feedback").await.is_empty());
    let other = w.thread(mia).await;
    w.ask(mia, other.id, "Acme payment terms?").await;

    w.engine
        .delete_thread(&w.ctx(mia), t.id, ts(30))
        .await
        .unwrap();

    // Its content is gone from the head.
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    for id in [
        t.id.into(),
        answered.turn.id.into(),
        stated.turn.id.into(),
        proposal.id.into(),
        offered.id.into(),
    ] {
        assert!(v.node(id).await.unwrap().is_none());
    }
    assert!(w.nodes("Feedback").await.is_empty());
    assert!(w.nodes("CaptureProposal").await.is_empty());
    assert_eq!(w.nodes("Thread").await.len(), 1);
    assert_eq!(w.nodes("Turn").await.len(), 1);
    for who in [mia, pat] {
        assert!(matches!(
            w.engine.thread(&w.ctx(who), t.id).await,
            Err(ChatError::UnknownThread(_))
        ));
    }
    assert!(matches!(
        w.engine
            .save_capture(&w.ctx(mia), offered.id, false, ts(31))
            .await,
        Err(ChatError::UnknownProposal(_))
    ));
    assert_eq!(w.engine.list_threads(&w.ctx(pat)).await.unwrap().len(), 0);
    assert_eq!(w.engine.list_threads(&w.ctx(mia)).await.unwrap().len(), 1);
    let scopes = v.records::<Scope>().await.unwrap();
    assert_eq!(
        scopes
            .iter()
            .filter(|s| matches!(s.value.kind, ScopeKind::People(_)))
            .count(),
        1
    );

    // Saved captures and corrections are company knowledge and stay.
    assert!(
        v.record::<Source>(saved.source.into())
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        v.record::<Source>(fix.source.into())
            .await
            .unwrap()
            .is_some()
    );
    let claim = v
        .record::<Claim>(fix.claim.unwrap().into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(claim.value.statement, "Acme pays net 60");
    assert!(v.record::<Claim>(disputed.into()).await.unwrap().is_some());
    // The other thread is untouched.
    let ov = w.engine.thread(&w.ctx(mia), other.id).await.unwrap();
    assert!(matches!(ov.turns[0], TurnView::Visible(_)));
    let _ = ProposalStatus::Offered;
}
