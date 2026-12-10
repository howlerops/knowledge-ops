//! Spec 0188: an ask whose evidence holds both sides of an open conflict says so and gives both
//! values, even when the question names neither side's subject.

#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_kernel::*;
use ko_models::Purpose;
use serde_json::json;

/// The uptime ask of the seed run: the 99.9% claim is about the Growth plan, the 99.95% claim
/// about the architecture; the question names neither, so neither subject is a seed entity.
async fn uptime_tenant(
    status: ConflictStatus,
    extra_claims: usize,
) -> (T, ConflictId, Vec<ClaimId>) {
    let t = T::with_handler(|req| match req.purpose {
        Purpose::Router => json_reply(router_reply("Looking.", &["uptime", "availability"])),
        Purpose::Answer => {
            let prompt = &req.messages[0].content;
            // number the statements that mention availability, as the model would cite them
            let used: Vec<i64> = prompt
                .lines()
                .filter(|l| l.contains("availability") && l.starts_with('['))
                .filter_map(|l| l[1..l.find(']')?].parse().ok())
                .collect();
            json_reply(json!({
                "answerable": true,
                "answer": "Availability is 99.9% [1] or 99.95% [2].",
                "used": used,
                "confidence": 0.9
            }))
        }
        _ => Err(ko_models::ModelError::Scripted("unexpected purpose".into())),
    })
    .await;
    let growth = t.node("Plan", "Growth plan").await;
    let arch = t.node("Document", "Platform architecture").await;
    let a = t
        .claim(
            growth,
            "Growth and Scale plans have 99.9% monthly availability",
            0.8,
            &[],
            &[],
        )
        .await;
    let b = t
        .claim(
            arch,
            "All paid plans have 99.95% monthly availability",
            0.7,
            &[],
            &[],
        )
        .await;
    let mut ids = vec![a, b];
    // other claims that also match the question's words, ranked above both sides
    for i in 0..extra_claims {
        let s = t.node("Document", &format!("Uptime page {i}")).await;
        ids.push(
            t.claim(
                s,
                &format!("Uptime report {i} availability availability"),
                0.95,
                &[],
                &[],
            )
            .await,
        );
    }
    t.link(CONTRADICTS, a, b).await;
    let c = Conflict {
        id: ConflictId::new(),
        claims: vec![a, b],
        status,
        owner: None,
        summary: "Availability commitments disagree".into(),
        resolution: None,
        opened_at: ts(),
    };
    let id = c.id;
    t.put(Record::new(c)).await;
    (t, id, ids)
}

#[tokio::test]
async fn both_sides_of_a_conflict_reach_the_composer_when_the_question_names_neither_subject() {
    let (t, cid, _) = uptime_tenant(ConflictStatus::Open, 0).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What uptime do we commit to?").await;
    let a = answered(out.unwrap());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("99.9%") && sent.contains("99.95%"));
    assert!(
        sent.contains("Open disagreements"),
        "the composer was not told: {sent}"
    );
    assert_eq!(a.open_conflicts, vec![cid]);
}

#[tokio::test]
async fn a_conflict_in_review_is_still_a_disagreement() {
    let (t, cid, _) = uptime_tenant(ConflictStatus::InReview, 0).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What uptime do we commit to?").await;
    let a = answered(out.unwrap());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(sent.contains("Open disagreements"), "{sent}");
    assert_eq!(a.open_conflicts, vec![cid]);
}

#[tokio::test]
async fn a_resolved_conflict_is_not_a_disagreement() {
    let (t, _, _) = uptime_tenant(ConflictStatus::Resolved, 0).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What uptime do we commit to?").await;
    let a = answered(out.unwrap());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(!sent.contains("Open disagreements"));
    assert!(a.open_conflicts.is_empty());
}

/// More matching claims than the composer takes: the two sides of a conflict that is attached
/// are never the ones left out.
#[tokio::test]
async fn the_sides_of_an_attached_conflict_survive_the_cut() {
    let (t, cid, _) = uptime_tenant(ConflictStatus::Open, 40).await;
    let grace = t.add_person("Grace Hopper", &["member"]).await;
    let (out, _) = t.ask(&t.ctx(grace), "What uptime do we commit to?").await;
    let a = answered(out.unwrap());
    let sent = serde_json::to_string(&t.requests_for(Purpose::Answer)[0]).unwrap();
    assert!(
        sent.contains("99.9%") && sent.contains("99.95%"),
        "a side was cut"
    );
    assert!(sent.contains("Open disagreements"));
    assert_eq!(a.open_conflicts, vec![cid]);
}
