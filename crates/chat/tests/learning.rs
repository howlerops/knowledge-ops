#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::*;
use ko_answer::{Intent, Outcome};
use ko_chat::{ChatError, ProposalStatus, Rating, ThreadRole};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::MockChat;
use ko_store::Ref;
use serde_json::{Value, json};

/// A router that treats "FYI ..." messages as stated facts.
fn statement_router(w: &W) {
    w.script().router = Box::new(|m| {
        if let Some(fact) = m.strip_prefix("FYI ") {
            router_reply("", "statement", json!(fact), &[])
        } else {
            router_reply(m, "question", Value::Null, &["Acme"])
        }
    });
}

async fn offered(
    w: &W,
    who: PersonId,
    t: ko_chat::ThreadId,
    fact: &str,
) -> ko_chat::CaptureProposal {
    let asked = w.ask(who, t, &format!("FYI {fact}")).await;
    assert_eq!(asked.turn.intent, Intent::Statement);
    assert!(matches!(asked.turn.outcome, Outcome::Noted { .. }));
    asked.capture.unwrap()
}

#[tokio::test]
async fn statement_offers_capture_and_saves_nothing_until_confirmed() {
    let w = W::new().await;
    statement_router(&w);
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    let mark = w.request_count();
    let (asked, steps) = w
        .ask_at(mia, t.id, "FYI Acme moved to net 45 terms", 10)
        .await
        .unwrap();
    // No retrieval: one router call, an ack and the terminal Noted step.
    assert_eq!(w.request_count() - mark, 1);
    assert_eq!(steps.len(), 2);
    assert!(matches!(steps[1], ko_answer::Step::Noted { .. }));
    assert_eq!(asked.turn.steps, steps);
    let p = asked.capture.unwrap();
    assert_eq!(p.text, "Acme moved to net 45 terms");
    assert_eq!(p.status, ProposalStatus::Offered);
    assert_eq!((p.person, p.thread, p.turn), (mia, t.id, asked.turn.id));
    // Nothing reached company knowledge.
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    assert!(v.records::<Source>().await.unwrap().is_empty());
    assert!(v.records::<Claim>().await.unwrap().is_empty());
    // The offer is private to the person: not even a thread participant can read it.
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    w.engine
        .share(&w.ctx(mia), t.id, pat, ThreadRole::Participant, ts(11))
        .await
        .unwrap();
    for who in [pat, w.admin] {
        assert!(!w.sees(who, p.id.into()).await);
    }
    assert!(w.sees(mia, p.id.into()).await);
    // Questions offer nothing.
    let q = w.ask(mia, t.id, "What about Acme?").await;
    assert!(q.capture.is_none());
}

#[tokio::test]
async fn save_capture_writes_company_source_attributed_to_person_dismiss_capture() {
    let w = W::new().await;
    statement_router(&w);
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person_under("Mia", &[ROLE_MEMBER], lee).await;
    let sam = w.person("Sam", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    let p1 = offered(&w, mia, t.id, "Acme moved to net 45 terms").await;
    let p2 = offered(&w, mia, t.id, "Zed is a customer in Oslo").await;
    let p3 = offered(&w, mia, t.id, "Acme pays in euros").await;

    let saved = w
        .engine
        .save_capture(&w.ctx(mia), p1.id, false, ts(20))
        .await
        .unwrap();
    assert!(saved.claim.is_none());
    assert_eq!(saved.commit.meta.actor, Actor::Person(mia));
    let v = w.graph.view(&w.ctx(sam), &Ref::main()).await.unwrap();
    let src = v
        .record::<Source>(saved.source.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src.value.kind, SourceKind::Message);
    assert_eq!(src.value.author, Some(mia));
    assert_eq!(src.value.captured_at, ts(20));
    assert_eq!(
        src.value.content,
        SourceContent::Inline {
            text: "Acme moved to net 45 terms".into(),
            language: "en".into()
        }
    );
    assert!(src.labels.is_empty());
    assert!(src.scopes.contains(&w.boot.tenant_scope));
    assert!(!src.scopes.contains(&w.private_scope(mia).await));
    // Marked saved.
    let mv = w.graph.view(&w.ctx(mia), &Ref::main()).await.unwrap();
    let rec = mv
        .record::<ko_chat::CaptureProposal>(p1.id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        rec.value.status,
        ProposalStatus::Saved {
            source: saved.source
        }
    );

    // Confidential: only people cleared for it can read the source.
    let s2 = w
        .engine
        .save_capture(&w.ctx(mia), p2.id, true, ts(21))
        .await
        .unwrap();
    let node = NodeId::from(s2.source);
    assert!(!w.sees(sam, node).await);
    assert!(w.sees(lee, node).await);
    // Cleared roles only: the (uncleared) author cannot read it back either.
    assert!(!w.sees(mia, node).await);

    // Dismissed proposals stay out of company knowledge and cannot be saved afterwards.
    w.engine
        .dismiss_capture(&w.ctx(mia), p3.id, ts(22))
        .await
        .unwrap();
    assert!(matches!(
        w.engine.save_capture(&w.ctx(mia), p3.id, false, ts(23)).await,
        Err(ChatError::AlreadyDecided(id)) if id == p3.id
    ));
    let sources = w.nodes("Source").await;
    assert_eq!(sources.len(), 2);
}

#[tokio::test]
async fn capture_only_by_its_person_and_only_once() {
    let w = W::new().await;
    statement_router(&w);
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let viewer = w.person("Vic", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.engine
        .share(&w.ctx(mia), t.id, pat, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.engine
        .share(&w.ctx(mia), t.id, viewer, ThreadRole::Viewer, ts(2))
        .await
        .unwrap();
    let p = offered(&w, mia, t.id, "Acme moved to net 45 terms").await;
    for who in [pat, viewer, w.admin] {
        let c = w.ctx(who);
        assert!(matches!(
            w.engine.save_capture(&c, p.id, false, ts(30)).await,
            Err(ChatError::UnknownProposal(_))
        ));
        assert!(matches!(
            w.engine.dismiss_capture(&c, p.id, ts(30)).await,
            Err(ChatError::UnknownProposal(_))
        ));
    }
    assert!(w.nodes("Source").await.is_empty());
    w.engine
        .save_capture(&w.ctx(mia), p.id, false, ts(31))
        .await
        .unwrap();
    assert!(matches!(
        w.engine
            .save_capture(&w.ctx(mia), p.id, false, ts(32))
            .await,
        Err(ChatError::AlreadyDecided(_))
    ));
    assert!(matches!(
        w.engine.dismiss_capture(&w.ctx(mia), p.id, ts(32)).await,
        Err(ChatError::AlreadyDecided(_))
    ));
    assert_eq!(w.nodes("Source").await.len(), 1);
    // A made-up proposal id does not exist.
    assert!(matches!(
        w.engine
            .save_capture(&w.ctx(mia), ko_chat::ProposalId::new(), false, ts(33))
            .await,
        Err(ChatError::UnknownProposal(_))
    ));
}

#[tokio::test]
async fn correct_writes_contradicting_claim_that_opens_a_conflict() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let disputed = w
        .claim(acme, "payment terms", "net30", "Acme pays net 30", &[], &[])
        .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.script().cite = "net 30".into();
    let asked = w.ask(mia, t.id, "What are the Acme payment terms?").await;
    assert_eq!(cited(&asked), vec!["Acme pays net 30"]);

    let saved = w
        .engine
        .correct(
            &w.ctx(mia),
            asked.turn.id,
            disputed,
            "Acme pays net 60",
            false,
            ts(40),
        )
        .await
        .unwrap();
    let new_claim = saved.claim.unwrap();
    assert_eq!(saved.commit.meta.actor, Actor::Person(mia));

    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    let c = v
        .record::<Claim>(new_claim.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .clone();
    let old = v
        .record::<Claim>(disputed.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .clone();
    assert_eq!((c.subject, c.predicate.as_str()), (acme, "payment terms"));
    assert_eq!(c.object, ClaimObject::Value(json!("Acme pays net 60")));
    assert_eq!(c.statement, "Acme pays net 60");
    assert_eq!(c.kind, ClaimKind::Fact);
    assert_eq!(old.status, ClaimStatus::Active);
    assert_eq!(old.statement, "Acme pays net 30");
    let src = v
        .record::<Source>(saved.source.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(src.value.author, Some(mia));
    assert_eq!(
        src.value.content,
        SourceContent::Inline {
            text: "Correction to \"Acme pays net 30\": Acme pays net 60".into(),
            language: "en".into()
        }
    );
    // Derived from the source, asserted by the person, in one commit.
    let derived = v.out(new_claim.into(), Some(DERIVED_FROM)).await.unwrap();
    assert_eq!(derived.len(), 1);
    assert_eq!(derived[0].1.id, NodeId::from(saved.source));
    let by = v.out(new_claim.into(), Some(ASSERTED_BY)).await.unwrap();
    assert_eq!(by[0].1.id, NodeId::from(mia));

    // The caller runs conflict detection: a conflict opens between the two claims.
    let engine = ConflictEngine::new(
        w.graph.clone(),
        Arc::new(MockChat::new()),
        DetectConfig {
            use_model: false,
            ..DetectConfig::default()
        },
    );
    let d = engine
        .detect(&w.sys(), &BranchName::main(), &[new_claim], ts(41))
        .await
        .unwrap();
    assert_eq!(d.conflicts.len(), 1);
    let v = w.graph.view(&w.sys(), &Ref::main()).await.unwrap();
    let conflict = v.records::<Conflict>().await.unwrap();
    assert_eq!(conflict.len(), 1);
    assert_eq!(conflict[0].value.status, ConflictStatus::Open);
    assert!(conflict[0].value.claims.contains(&disputed));
    assert!(conflict[0].value.claims.contains(&new_claim));

    // The correction of a confidential claim is itself confidential.
    let cacme = w.entity("Customer", "Zed").await;
    let secret = w
        .claim(
            cacme,
            "discount",
            "40",
            "Zed SECRETDISCOUNT is forty",
            &["confidential"],
            &[],
        )
        .await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let lt = w.thread(lee).await;
    w.script().cite = "SECRETDISCOUNT".into();
    let a2 = w.ask(lee, lt.id, "What is the Zed SECRETDISCOUNT?").await;
    let s2 = w
        .engine
        .correct(
            &w.ctx(lee),
            a2.turn.id,
            secret,
            "Zed discount is 35",
            false,
            ts(42),
        )
        .await
        .unwrap();
    assert!(!w.sees(mia, NodeId::from(s2.source)).await);
    assert!(!w.sees(mia, NodeId::from(s2.claim.unwrap())).await);
    assert!(w.sees(lee, NodeId::from(s2.claim.unwrap())).await);
}

#[tokio::test]
async fn correct_requires_cited_and_readable_claim() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    let cited_claim = w
        .claim(acme, "payment terms", "net30", "Acme pays net 30", &[], &[])
        .await;
    let other = w
        .claim(acme, "region", "emea", "Acme is in EMEA", &[], &[])
        .await;
    let secret = w
        .claim(
            acme,
            "discount",
            "40",
            "Acme SECRETDISCOUNT forty",
            &["confidential"],
            &[],
        )
        .await;
    let lee = w.person("Lee", &[ROLE_LEAD]).await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(lee).await;
    w.engine
        .share(&w.ctx(lee), t.id, mia, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    w.script().cite = "net 30".into();
    let open = w.ask(lee, t.id, "What are the Acme payment terms?").await;
    w.script().cite = "SECRETDISCOUNT".into();
    let restricted = w.ask(lee, t.id, "What is the Acme SECRETDISCOUNT?").await;

    let c = w.ctx(lee);
    // A claim the turn did not cite, or one that does not exist.
    for bad in [other, ClaimId::new()] {
        assert!(matches!(
            w.engine.correct(&c, open.turn.id, bad, "x", false, ts(50)).await,
            Err(ChatError::NotCited(id)) if id == bad
        ));
    }
    assert!(matches!(
        w.engine
            .correct(&c, open.turn.id, cited_claim, "  ", false, ts(50))
            .await,
        Err(ChatError::EmptyMessage)
    ));
    // Mia cannot read the restricted turn, so it does not exist for her; and cannot dispute
    // a claim her own view cannot read.
    let m = w.ctx(mia);
    assert!(matches!(
        w.engine
            .correct(&m, restricted.turn.id, secret, "x", false, ts(50))
            .await,
        Err(ChatError::UnknownTurn(_))
    ));
    assert!(matches!(
        w.engine
            .correct(&m, open.turn.id, secret, "x", false, ts(50))
            .await,
        Err(ChatError::NotCited(_))
    ));
    assert!(matches!(
        w.engine
            .correct(&c, ko_chat::TurnId::new(), cited_claim, "x", false, ts(50))
            .await,
        Err(ChatError::UnknownTurn(_))
    ));
    // Nothing was written by the refused attempts: only the fixture sources exist.
    assert_eq!(w.nodes("Source").await.len(), 3);
    let _ = w
        .engine
        .correct(
            &c,
            open.turn.id,
            cited_claim,
            "Acme pays net 45",
            false,
            ts(51),
        )
        .await
        .unwrap();

    // The owner may; a viewer may not.
    let vic = w.person("Vic", &[ROLE_MEMBER]).await;
    w.engine
        .share(&c, t.id, vic, ThreadRole::Viewer, ts(52))
        .await
        .unwrap();
    assert!(matches!(
        w.engine
            .correct(&w.ctx(vic), open.turn.id, cited_claim, "x", false, ts(53))
            .await,
        Err(ChatError::ReadOnly)
    ));
}

#[tokio::test]
async fn rate_replaces_previous() {
    let w = W::new().await;
    let acme = w.entity("Customer", "Acme").await;
    w.claim(acme, "payment terms", "net30", "Acme pays net 30", &[], &[])
        .await;
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let pat = w.person("Pat", &[ROLE_MEMBER]).await;
    let out = w.person("Otto", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    w.engine
        .share(&w.ctx(mia), t.id, pat, ThreadRole::Participant, ts(2))
        .await
        .unwrap();
    let asked = w.ask(mia, t.id, "Acme payment terms?").await;
    let turn = asked.turn.id;

    w.engine
        .rate(&w.ctx(mia), turn, Rating::Helpful, Some("great"), ts(60))
        .await
        .unwrap();
    assert_eq!(w.nodes("Feedback").await.len(), 1);
    w.engine
        .rate(&w.ctx(mia), turn, Rating::NotHelpful, None, ts(61))
        .await
        .unwrap();
    let fb = w.nodes("Feedback").await;
    assert_eq!(fb.len(), 1);
    assert_eq!(fb[0].props["rating"], json!("not_helpful"));
    assert_eq!(fb[0].props["comment"], Value::Null);
    // One per person.
    w.engine
        .rate(&w.ctx(pat), turn, Rating::Helpful, None, ts(62))
        .await
        .unwrap();
    assert_eq!(w.nodes("Feedback").await.len(), 2);
    // Strangers cannot see the turn, so cannot rate it.
    assert!(matches!(
        w.engine
            .rate(&w.ctx(out), turn, Rating::Helpful, None, ts(63))
            .await,
        Err(ChatError::UnknownTurn(_))
    ));
    // Feedback lives in the thread's scope.
    for n in w.nodes("Feedback").await {
        assert!(!w.sees(out, n.id).await);
    }
}

#[tokio::test]
async fn preference_message_is_noted_with_no_capture_offer_and_nothing_queued() {
    let w = W::new().await;
    // What the real model did: classified a preference but also filled `standalone_question`.
    w.script().router = Box::new(|m| {
        router_reply(
            "I could not find how I run renewals",
            "preference",
            json!(m),
            &["renewals"],
        )
    });
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    let msg = "I run renewals for EMEA, keep answers short.";
    let asked = w.ask(mia, t.id, msg).await;
    assert_eq!(asked.turn.intent, Intent::Preference);
    assert!(matches!(asked.turn.outcome, Outcome::Noted { .. }));
    assert!(asked.capture.is_none());
    assert!(w.nodes("Question").await.is_empty());
    assert!(w.nodes("CaptureProposal").await.is_empty());
}

#[tokio::test]
async fn company_statement_offers_the_isolated_fact_not_the_whole_message() {
    let w = W::new().await;
    w.script().router =
        Box::new(|_| router_reply("", "statement", json!("Contoso pays net 30"), &["Contoso"]));
    let mia = w.person("Mia", &[ROLE_MEMBER]).await;
    let t = w.thread(mia).await;
    let asked = w
        .ask(mia, t.id, "Just so you know, Contoso pays net 30, cheers")
        .await;
    assert_eq!(asked.capture.unwrap().text, "Contoso pays net 30");
}
