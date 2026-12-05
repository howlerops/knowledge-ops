#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_answer::Outcome;
use ko_chat::{ChatConfig, ChatError, ThreadRole, TurnView};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::{Value, json};

#[tokio::test]
async fn follow_up_uses_history_and_focus() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    w.claim(
        acme,
        "rebate",
        "3",
        "Acme rebate is three percent",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    {
        let mut s = w.script();
        s.router = Box::new(|m| {
            if m.contains("their rebate") {
                // The follow-up is rewritten, but the search terms match nothing by themselves.
                router_reply("What discount applies?", "question", Value::Null, &["zzzz"])
            } else {
                router_reply(m, "question", Value::Null, &["Acme", "renews"])
            }
        });
    }
    let t = w.thread(mia).await;
    w.script().cite = "renews".into();
    let first = w.ask(mia, t.id, "When does Acme renew?").await;
    assert_eq!(cited(&first), vec!["Acme renews every January"]);
    assert!(first.turn.focus.contains(&acme));
    assert_eq!(
        w.engine
            .thread(&w.ctx(mia), t.id)
            .await
            .unwrap()
            .thread
            .title,
        "When does Acme renew?"
    );

    let mark = w.request_count();
    w.script().cite = "rebate".into();
    let second = w.ask(mia, t.id, "what about their rebate?").await;
    // The router saw turn 1 (the question and the answer).
    let router = &w.requests_since(mark, Purpose::Router)[0];
    let sent = serde_json::to_string(router).unwrap();
    assert!(sent.contains("When does Acme renew?") && sent.contains("Here you go [1]."));
    assert!(sent.contains("their rebate"));
    // Retrieval found the rebate claim only through the carried focus.
    assert_eq!(cited(&second), vec!["Acme rebate is three percent"]);
    // The router's rewrite names nobody although "their" refers back: the guard (spec 0061)
    // asked again, got the same, and appended the subjects of the last answered turn.
    assert_eq!(
        second.turn.standalone_question,
        "What discount applies? (about Acme)"
    );
    assert_eq!(w.requests_since(mark, Purpose::Router).len(), 2);
    assert_eq!(second.turn.index, 1);

    // A fresh thread has no focus: the same message finds nothing and is queued.
    let t2 = w.thread(mia).await;
    let alone = w.ask(mia, t2.id, "what about their rebate?").await;
    assert!(matches!(alone.turn.outcome, Outcome::Unanswered { .. }));
}

/// Two people share a thread; the owner is cleared for confidential, the other is not.
async fn shared_world() -> (W, PersonId, PersonId, ko_chat::ThreadId, ClaimId) {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets SECRETDISCOUNT of forty percent",
            &["confidential"],
            &[],
        )
        .await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    {
        let mut s = w.script();
        s.router = Box::new(|m| {
            let terms: &[&str] = if m.contains("DISCOUNTQ") {
                &["SECRETDISCOUNT"]
            } else {
                &["renews"]
            };
            router_reply(m, "question", Value::Null, terms)
        });
        s.answer =
            json!({"answerable": true, "answer": "Answer [1].", "used": [1], "confidence": 0.9});
    }
    // Cite whichever statement the question is about.

    let t = w.thread(lee).await;
    (w, lee, mia, t.id, secret)
}

#[tokio::test]
async fn shared_thread_hides_turns_citing_restricted_claims() {
    let (w, lee, mia, t, _) = shared_world().await;
    w.script().cite = "renews".into();
    let open = w.ask(lee, t, "When does it renew? OPENQ").await;
    w.script().cite = "SECRETDISCOUNT".into();
    assert_eq!(cited(&open), vec!["Acme renews every January"]);
    let restricted = w
        .ask(lee, t, "What discount does Acme get? DISCOUNTQ")
        .await;
    assert_eq!(
        cited(&restricted),
        vec!["Acme gets SECRETDISCOUNT of forty percent"]
    );
    // The owner reads both.
    let ov = w.engine.thread(&w.ctx(lee), t).await.unwrap();
    assert!(ov.turns.iter().all(|t| matches!(t, TurnView::Visible(_))));

    w.engine
        .share(&w.ctx(lee), t, mia, ThreadRole::Viewer, ts(20))
        .await
        .unwrap();
    let mv = w.engine.thread(&w.ctx(mia), t).await.unwrap();
    assert!(matches!(&mv.turns[0], TurnView::Visible(t) if t.message.contains("OPENQ")));
    match &mv.turns[1] {
        TurnView::Hidden { index, asker, at } => {
            assert_eq!((*index, *asker, *at), (1, lee, restricted.turn.at));
        }
        TurnView::Visible(_) => panic!("restricted turn visible to an uncleared viewer"),
    }
    // Not readable through the graph at all.
    assert!(!w.sees(mia, restricted.turn.id.into()).await);
    assert!(w.sees(mia, open.turn.id.into()).await);
    assert!(w.sees(lee, restricted.turn.id.into()).await);

    // Promoted to participant, she asks a follow-up: nothing restricted reaches any model.
    w.engine
        .share(&w.ctx(lee), t, mia, ThreadRole::Participant, ts(21))
        .await
        .unwrap();
    w.script().cite = "renews".into();
    let mark = w.request_count();
    let hers = w.ask(mia, t, "and when does it renew again? OPENQ").await;
    assert_eq!(cited(&hers), vec!["Acme renews every January"]);
    assert!(w.request_count() > mark);
    let sent = w.sent_since(mark);
    for needle in ["SECRETDISCOUNT", "DISCOUNTQ", "What discount does Acme get"] {
        assert!(!sent.contains(needle), "{needle} reached a model");
    }
    // Her history was the one visible turn.
    assert!(sent.contains("When does it renew? OPENQ"));

    // The owner's next turn is shaped by the restricted turn, so it is hidden from her too.
    let next = w.ask(lee, t, "and the renewal? OPENQ").await;
    let mv = w.engine.thread(&w.ctx(mia), t).await.unwrap();
    let hidden = mv
        .turns
        .iter()
        .filter(|t| matches!(t, TurnView::Hidden { .. }))
        .count();
    assert_eq!(hidden, 2);
    assert!(!w.sees(mia, next.turn.id.into()).await);
    // The turn she asked is visible to the owner.
    assert!(w.sees(lee, hers.turn.id.into()).await);
}

#[tokio::test]
async fn turn_citing_private_claim_is_hidden_from_viewers() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let private = w.private_scope(lee).await;
    w.claim(
        acme,
        "note",
        "x",
        "Acme PRIVATENOTE is mine",
        &[],
        &[private],
    )
    .await;
    let t = w.thread(lee).await;
    w.engine
        .share(&w.ctx(lee), t.id, mia, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let asked = w.ask(lee, t.id, "Tell me about Acme PRIVATENOTE").await;
    assert_eq!(cited(&asked), vec!["Acme PRIVATENOTE is mine"]);
    let mv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert!(matches!(mv.turns[0], TurnView::Hidden { .. }));
}

#[tokio::test]
async fn summary_only_used_when_all_covered_turns_visible() {
    let config = ChatConfig {
        history_turns: 1,
        ..ChatConfig::default()
    };
    let w = W::with_config(config).await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    w.claim(
        acme,
        "discount",
        "40",
        "Acme gets SECRETDISCOUNT",
        &["confidential"],
        &[],
    )
    .await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    {
        let mut s = w.script();
        s.router = Box::new(|m| {
            let terms: &[&str] = if m.contains("DISCOUNTQ") {
                &["SECRETDISCOUNT"]
            } else {
                &["renews"]
            };
            router_reply(m, "question", Value::Null, terms)
        });
    }

    // Thread A: the first turn cites a confidential claim.
    let a = w.thread(lee).await;
    w.engine
        .share(&w.ctx(lee), a.id, mia, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.script().cite = "SECRETDISCOUNT".into();
    w.ask(lee, a.id, "discount? DISCOUNTQ").await;
    w.script().cite = "renews".into();
    w.ask(lee, a.id, "renewal? one").await;
    w.ask(lee, a.id, "renewal? two").await; // 3 > 2 * 1: turns 0 and 1 are folded
    let tv = w.engine.thread(&w.ctx(lee), a.id).await.unwrap();
    assert_eq!(tv.thread.summarised_through, 2);
    assert_eq!(
        tv.thread.summary.as_deref(),
        Some("SUMMARYMARK of the earlier turns")
    );
    // The uncleared participant cannot read the summary: it covers a restricted turn.
    let mv = w.engine.thread(&w.ctx(mia), a.id).await.unwrap();
    assert_eq!(mv.thread.summarised_through, 2);
    assert!(mv.thread.summary.is_none());

    let mark = w.request_count();
    w.ask(mia, a.id, "renewal? from Mia").await;
    let sent = w.sent_for_asking_since(mark);
    assert!(!sent.contains("SUMMARYMARK") && !sent.contains("SECRETDISCOUNT"));
    let mark = w.request_count();
    w.ask(lee, a.id, "renewal? from Lee").await;
    assert!(w.sent_since(mark).contains("SUMMARYMARK"));

    // Thread B: everything is open, so the summary is shared.
    let b = w.thread(lee).await;
    w.engine
        .share(&w.ctx(lee), b.id, mia, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.script().cite = "renews".into();
    for i in 0..3 {
        w.ask(lee, b.id, &format!("renewal? open {i}")).await;
    }
    let mark = w.request_count();
    w.ask(mia, b.id, "renewal? from Mia again").await;
    let router = &w.requests_since(mark, Purpose::Router)[0];
    assert!(
        serde_json::to_string(router)
            .unwrap()
            .contains("SUMMARYMARK")
    );
    let compose = &w.requests_since(mark, Purpose::Answer)[0];
    assert!(
        serde_json::to_string(compose)
            .unwrap()
            .contains("SUMMARYMARK")
    );
    assert!(
        w.engine
            .thread(&w.ctx(mia), b.id)
            .await
            .unwrap()
            .thread
            .summary
            .is_some()
    );
}

#[tokio::test]
async fn long_thread_is_summarised_and_summary_failure_is_harmless() {
    let config = ChatConfig {
        history_turns: 2,
        ..ChatConfig::default()
    };
    let w = W::with_config(config).await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    for i in 0..4 {
        w.ask(mia, t.id, &format!("renews question number {i}"))
            .await;
    }
    // 4 turns is not more than twice the history: no summary yet.
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert_eq!(tv.thread.summarised_through, 0);
    assert!(w.requests_since(0, Purpose::Summary).is_empty());

    w.ask(mia, t.id, "renews question number 4").await;
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert_eq!(tv.thread.summarised_through, 3);
    assert!(tv.thread.summary.is_some());
    let req = &w.requests_since(0, Purpose::Summary)[0];
    let text = serde_json::to_string(req).unwrap();
    assert!(text.contains("renews question number 0") && text.contains("renews question number 2"));
    assert!(!text.contains("renews question number 3"));

    // Summary model down: asking still works and nothing changes.
    w.script().summary = None;
    let before = tv.thread.summary.clone();
    let asked = w.ask(mia, t.id, "renews question number 5").await;
    assert_eq!(asked.turn.index, 5);
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert_eq!(tv.thread.summarised_through, 3);
    assert_eq!(tv.thread.summary, before);
    assert_eq!(tv.turns.len(), 6);

    // Recovered: it catches up, folding the previous summary in.
    w.script().summary = Some("SECOND summary".into());
    w.ask(mia, t.id, "renews question number 6").await;
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert_eq!(tv.thread.summarised_through, 5);
    assert_eq!(tv.thread.summary.as_deref(), Some("SECOND summary"));
    let last = w.requests_since(0, Purpose::Summary).pop().unwrap();
    assert!(
        serde_json::to_string(&last)
            .unwrap()
            .contains("SUMMARYMARK")
    );
}

#[tokio::test]
async fn failed_answer_stores_no_turn() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(
        acme,
        "renewal",
        "January",
        "Acme renews every January",
        &[],
        &[],
    )
    .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.script().answer_fails = true;
    let err = w
        .ask_at(mia, t.id, "When does Acme renews?", 5)
        .await
        .unwrap_err();
    assert!(matches!(err, ChatError::Answer(_)));
    let tv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert!(tv.turns.is_empty());
    assert_eq!(tv.thread.title, "");
    assert_eq!(tv.thread.updated_at, t.updated_at);
    assert!(w.nodes("Turn").await.is_empty());
    assert!(
        w.engine
            .popular_subjects(&w.sys(), 5)
            .await
            .unwrap()
            .is_empty()
    );
    // Empty messages are refused before anything is asked.
    let mark = w.request_count();
    assert!(matches!(
        w.ask_at(mia, t.id, "   ", 5).await,
        Err(ChatError::EmptyMessage)
    ));
    assert_eq!(w.request_count(), mark);

    w.script().answer_fails = false;
    let ok = w.ask(mia, t.id, "When does Acme renews?").await;
    assert_eq!(ok.turn.index, 0);
}

// ---- spec 0034, change 12: a turn's labels come from what it cites, not from the pack's
// clearance profile ---------------------------------------------------------------------------

async fn put_pack(w: &W, citations: &[ClaimId], profile: &[&str]) -> PackId {
    let pack = Pack {
        id: PackId::new(),
        scope: w.boot.tenant_scope,
        target: PackTarget::Tenant,
        label_set: labels(profile),
        summary: "Acme renews every January [1].".into(),
        citations: citations.to_vec(),
        open_conflicts: Vec::new(),
        built_at: ts(0),
        built_from: CommitId::new("test"),
    };
    let id = pack.id;
    let mut tx = w
        .graph
        .tx(&w.sys(), &ko_kernel::BranchName::main())
        .await
        .unwrap();
    tx.put(
        Record::new(pack)
            .with_labels(labels(profile))
            .with_scope(w.boot.tenant_scope),
    )
    .unwrap();
    tx.commit_at(Cause::Human, "pack", Vec::new(), ts(0))
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn answer_citing_only_public_claims_via_a_confidential_pack_is_readable_by_a_member() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let public = w
        .claim(
            acme,
            "renewal",
            "January",
            "Acme renews every January",
            &[],
            &[],
        )
        .await;
    let pack = put_pack(&w, &[public], &["confidential"]).await;
    let owner = w.admin;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    {
        let mut s = w.script();
        s.cite = "renews".into();
    }
    let t = w
        .engine
        .create_thread(&w.admin_ctx(), None, ts(1))
        .await
        .unwrap();
    w.engine
        .share(&w.admin_ctx(), t.id, mia, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let asked = w.ask(owner, t.id, "When does Acme renew? renews").await;
    let Outcome::Answered(a) = &asked.turn.outcome else {
        panic!("expected an answer: {:?}", asked.turn.outcome);
    };
    assert_eq!(a.packs_used, vec![pack], "the confidential pack was used");
    assert_eq!(cited(&asked), vec!["Acme renews every January"]);
    // Read by an uncleared viewer of the shared thread.
    let mv = w.engine.thread(&w.ctx(mia), t.id).await.unwrap();
    assert!(matches!(&mv.turns[0], TurnView::Visible(_)), "over-hidden");
    assert!(w.sees(mia, asked.turn.id.into()).await);
}

#[tokio::test]
async fn pack_summarising_a_confidential_claim_still_hides_the_turn() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let public = w
        .claim(
            acme,
            "renewal",
            "January",
            "Acme renews every January",
            &[],
            &[],
        )
        .await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme gets SECRETDISCOUNT",
            &["confidential"],
            &[],
        )
        .await;
    put_pack(&w, &[public, secret], &["confidential"]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    w.script().cite = "renews".into();
    let t = w
        .engine
        .create_thread(&w.admin_ctx(), None, ts(1))
        .await
        .unwrap();
    w.engine
        .share(&w.admin_ctx(), t.id, mia, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let asked = w.ask(w.admin, t.id, "When does Acme renew? renews").await;
    assert_eq!(cited(&asked), vec!["Acme renews every January"]);
    // The pack summary the composer saw covered a confidential claim: stay hidden.
    assert!(!w.sees(mia, asked.turn.id.into()).await);
}

// ---- spec 0037, change 3: the title is the person's own first message ----------------------

#[tokio::test]
async fn title_is_the_persons_own_words_cut_at_a_word_boundary() {
    let w = W::new().await;
    let mia = w.person("Mia Wong", &["member"]).await;
    w.script().router = Box::new(|_| {
        router_reply(
            "What is the rewritten standalone question about something else entirely?",
            "question",
            Value::Null,
            &["acme"],
        )
    });
    let t = w.thread(mia).await;
    let message = "How reliable are their deliveries, and have they ever been late on a big order?";
    w.ask(mia, t.id, message).await;
    let title = w
        .engine
        .thread(&w.ctx(mia), t.id)
        .await
        .unwrap()
        .thread
        .title;
    assert_eq!(
        title,
        "How reliable are their deliveries, and have they ever been\u{2026}"
    );
    assert!(title.chars().count() <= 60);
}
