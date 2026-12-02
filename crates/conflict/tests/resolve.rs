#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_conflict::ConflictError;
use ko_graph::GraphError;
use ko_kernel::*;
use ko_policy::PolicyError;
use ko_store::{Ref, records_of};

struct Setup {
    w: World,
    owner: PersonId,
    e: ClaimId,
    n: ClaimId,
    conflict: ConflictId,
}

async fn setup() -> Setup {
    let w = world(no_model()).await;
    let owner = w.add("Olive", &["lead"]).await;
    let s = w.subject("Acme", Some(owner)).await;
    let e = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    Setup {
        conflict: d.conflicts[0],
        w,
        owner,
        e,
        n,
    }
}

async fn conflict_of(w: &World, id: ConflictId) -> Conflict {
    ko_store::get_record::<Conflict>(&*w.store(), &w.sys(), &Ref::main(), id.into())
        .await
        .unwrap()
        .unwrap()
        .value
}

#[tokio::test]
async fn resolve_supersedes_losers_and_answers_question() {
    let Setup {
        w,
        owner,
        e,
        n,
        conflict,
    } = setup().await;
    // a third claim joins the conflict
    let s = w.claim_rec(e).await.value.subject;
    let n2 = w
        .assert(claim(s, "terms", "net90", "Acme pays net 90"))
        .await;
    w.engine
        .detect(&w.sys(), &main(), &[n2], ts())
        .await
        .unwrap();
    assert_eq!(conflict_of(&w, conflict).await.claims, vec![e, n, n2]);

    let at = ts() + chrono::Duration::hours(1);
    let commit = w
        .engine
        .resolve(
            &w.ctx(owner),
            &main(),
            conflict,
            Some(n),
            "finance confirmed",
            at,
        )
        .await
        .unwrap();
    assert_eq!(commit.meta.cause, Cause::Human);

    let c = conflict_of(&w, conflict).await;
    assert_eq!(c.status, ConflictStatus::Resolved);
    assert_eq!(
        c.resolution,
        Some(Resolution {
            winner: Some(n),
            note: "finance confirmed".into(),
            resolved_by: owner,
            at,
        })
    );
    assert_eq!(w.claim_rec(n).await.value.status, ClaimStatus::Active);
    assert_eq!(w.claim_rec(e).await.value.status, ClaimStatus::Superseded);
    assert_eq!(w.claim_rec(n2).await.value.status, ClaimStatus::Superseded);
    let sup = w.edges(SUPERSEDES, n).await;
    let mut targets: Vec<NodeId> = sup.iter().map(|x| x.to).collect();
    targets.sort();
    let mut want: Vec<NodeId> = vec![e.into(), n2.into()];
    want.sort();
    assert_eq!(targets, want);
    let qs = w.questions().await;
    assert_eq!(qs.len(), 1);
    assert_eq!(qs[0].value.status, QuestionStatus::Answered);
}

#[tokio::test]
async fn resolve_dismiss_keeps_both() {
    let Setup {
        w,
        owner,
        e,
        n,
        conflict,
    } = setup().await;
    // an already-asked question is answered too
    let mut q = w.questions().await.remove(0);
    q.value.status = QuestionStatus::Asked;
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.put(q).unwrap();
    tx.commit_at(Cause::Human, "asked", vec![], ts())
        .await
        .unwrap();

    w.engine
        .resolve(
            &w.ctx(owner),
            &main(),
            conflict,
            None,
            "different regions",
            ts(),
        )
        .await
        .unwrap();
    let c = conflict_of(&w, conflict).await;
    assert_eq!(c.status, ConflictStatus::Dismissed);
    let r = c.resolution.unwrap();
    assert_eq!(r.winner, None);
    assert_eq!(r.note, "different regions");
    assert_eq!(r.resolved_by, owner);
    assert_eq!(w.claim_rec(e).await.value.status, ClaimStatus::Active);
    assert_eq!(w.claim_rec(n).await.value.status, ClaimStatus::Active);
    assert!(w.edges(SUPERSEDES, e).await.is_empty());
    assert!(w.edges(SUPERSEDES, n).await.is_empty());
    assert_eq!(
        w.questions().await[0].value.status,
        QuestionStatus::Answered
    );
}

#[tokio::test]
async fn resolve_requires_permission_and_owner() {
    let Setup {
        w,
        owner,
        n,
        conflict,
        ..
    } = setup().await;
    let member = w.add("Mia", &["member"]).await;
    let other_lead = w.add("Lee", &["lead"]).await;
    let nobody = w.add("Nobody", &[]).await;

    // a member can read the conflict but may not resolve conflicts
    let err = w
        .engine
        .resolve(&w.ctx(member), &main(), conflict, Some(n), "x", ts())
        .await
        .unwrap_err();
    assert!(
        matches!(
            err,
            ConflictError::Graph(GraphError::Policy(PolicyError::Denied(_)))
        ),
        "{err:?}"
    );
    // someone who cannot read it does not learn it exists
    let err = w
        .engine
        .resolve(&w.ctx(nobody), &main(), conflict, Some(n), "x", ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::UnknownConflict(_)), "{err:?}");
    // a lead who is not the owner
    let err = w
        .engine
        .resolve(&w.ctx(other_lead), &main(), conflict, Some(n), "x", ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::NotOwner), "{err:?}");
    // nothing changed
    assert_eq!(conflict_of(&w, conflict).await.status, ConflictStatus::Open);

    // an admin may resolve a conflict they do not own
    w.engine
        .resolve(
            &w.admin_ctx(),
            &main(),
            conflict,
            Some(n),
            "admin call",
            ts(),
        )
        .await
        .unwrap();
    assert_eq!(
        conflict_of(&w, conflict).await.status,
        ConflictStatus::Resolved
    );
    let _ = owner;
}

#[tokio::test]
async fn resolve_owner_less_conflict_allows_any_resolver() {
    let w = world(no_model()).await;
    let lead = w.add("Lee", &["lead"]).await;
    let s = w.subject("Acme", None).await;
    let e = w
        .assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    let d = w
        .engine
        .detect(&w.sys(), &main(), &[n], ts())
        .await
        .unwrap();
    w.engine
        .resolve(&w.ctx(lead), &main(), d.conflicts[0], Some(e), "ok", ts())
        .await
        .unwrap();
    assert_eq!(w.claim_rec(n).await.value.status, ClaimStatus::Superseded);
}

#[tokio::test]
async fn resolve_errors() {
    let Setup {
        w,
        owner,
        e,
        n,
        conflict,
    } = setup().await;
    let ctx = w.ctx(owner);
    let head = w.head().await;

    let err = w
        .engine
        .resolve(&ctx, &main(), ConflictId::new(), Some(n), "x", ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::UnknownConflict(_)), "{err:?}");

    let stranger = w
        .assert(claim(NodeId::new(), "terms", "net10", "Other"))
        .await;
    let err = w
        .engine
        .resolve(&ctx, &main(), conflict, Some(stranger), "x", ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ConflictError::NotInConflict(c) if c == stranger),
        "{err:?}"
    );
    let head_after_assert = w.head().await;
    assert_ne!(head, head_after_assert);
    assert_eq!(conflict_of(&w, conflict).await.status, ConflictStatus::Open);

    w.engine
        .resolve(&ctx, &main(), conflict, Some(e), "first", ts())
        .await
        .unwrap();
    let head = w.head().await;
    let err = w
        .engine
        .resolve(&ctx, &main(), conflict, Some(n), "second", ts())
        .await
        .unwrap_err();
    assert!(
        matches!(err, ConflictError::AlreadyResolved(c) if c == conflict),
        "{err:?}"
    );
    let err = w
        .engine
        .resolve(&ctx, &main(), conflict, None, "third", ts())
        .await
        .unwrap_err();
    assert!(matches!(err, ConflictError::AlreadyResolved(_)), "{err:?}");
    assert_eq!(w.head().await, head);
}

#[tokio::test]
async fn open_respects_view() {
    let w = world(no_model()).await;
    let mia = w.add("Mia", &["member"]).await;
    let s = w.subject("Acme", None).await;
    let t = w.subject("Beta", None).await;
    let u = w.subject("Gamma", None).await;
    // public conflict, opened later
    w.assert(claim(s, "terms", "net30", "Acme pays net 30"))
        .await;
    let n1 = w
        .assert(claim(s, "terms", "net60", "Acme pays net 60"))
        .await;
    // confidential conflict, opened earlier
    w.assert_with(
        claim(t, "terms", "net30", "Beta pays net 30"),
        &["confidential"],
        &[],
    )
    .await;
    let n2 = w
        .assert_with(claim(t, "terms", "net60", "Beta pays net 60"), &[], &[])
        .await;
    // third, public, opened last
    w.assert(claim(u, "terms", "net30", "Gamma pays net 30"))
        .await;
    let n3 = w
        .assert(claim(u, "terms", "net60", "Gamma pays net 60"))
        .await;

    let t0 = ts();
    let c_pub = w
        .engine
        .detect(&w.sys(), &main(), &[n1], t0 + chrono::Duration::seconds(10))
        .await
        .unwrap()
        .conflicts[0];
    let c_conf = w
        .engine
        .detect(&w.sys(), &main(), &[n2], t0)
        .await
        .unwrap()
        .conflicts[0];
    let c_last = w
        .engine
        .detect(&w.sys(), &main(), &[n3], t0 + chrono::Duration::seconds(20))
        .await
        .unwrap()
        .conflicts[0];

    let admin_view = w.graph.view(&w.admin_ctx(), &Ref::main()).await.unwrap();
    let ids: Vec<ConflictId> = w
        .engine
        .open(&admin_view)
        .await
        .unwrap()
        .iter()
        .map(|c| c.value.id)
        .collect();
    assert_eq!(ids, vec![c_conf, c_pub, c_last]); // oldest first

    // a member without the confidential clearance does not see the labelled conflict
    let mia_view = w.graph.view(&w.ctx(mia), &Ref::main()).await.unwrap();
    let ids: Vec<ConflictId> = w
        .engine
        .open(&mia_view)
        .await
        .unwrap()
        .iter()
        .map(|c| c.value.id)
        .collect();
    assert_eq!(ids, vec![c_pub, c_last]);

    // in-review stays listed, resolved and dismissed drop out
    let mut rec = records_of::<Conflict>(&*w.store(), &w.sys(), &Ref::main())
        .await
        .unwrap()
        .into_iter()
        .find(|r| r.value.id == c_pub)
        .unwrap();
    rec.value.status = ConflictStatus::InReview;
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.put(rec).unwrap();
    tx.commit_at(Cause::Human, "review", vec![], ts())
        .await
        .unwrap();
    w.engine
        .resolve(&w.admin_ctx(), &main(), c_last, None, "fine", ts())
        .await
        .unwrap();
    let view = w.graph.view(&w.admin_ctx(), &Ref::main()).await.unwrap();
    let open = w.engine.open(&view).await.unwrap();
    let ids: Vec<ConflictId> = open.iter().map(|c| c.value.id).collect();
    assert_eq!(ids, vec![c_conf, c_pub]);
}
