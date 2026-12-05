#![allow(clippy::unwrap_used)]

mod common;

use common::*;
use ko_files::{Extraction, FilesError, PerceptionScope, Placement, Target, ThreadId};
use ko_graph::ROLE_ADMIN;
use ko_kernel::*;
use ko_store::{Ref, Store};
use serde_json::json;

/// A claim drawn from the item's first source, in the item's scopes, asserted as the system.
async fn claim_from(e: &Env, item: &ko_files::Item, text: &str) -> ClaimId {
    let sys = e.sys();
    let view = e.graph.view(&sys, &Ref::main()).await.unwrap();
    let node = view.node(item.id.into()).await.unwrap().unwrap();
    let id = ClaimId::new();
    let mut tx = e.graph.tx(&sys, &BranchName::main()).await.unwrap();
    let scopes: Vec<ScopeId> = node.scopes.iter().copied().collect();
    tx.assert_claim(
        Claim {
            id,
            subject: item.document.into(),
            predicate: "states".to_owned(),
            object: ClaimObject::Value(json!(text)),
            statement: text.to_owned(),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::ZERO,
            confidential: false,
            asserted_at: ts(20),
        },
        &item.sources[..1],
        None,
        &scopes,
    )
    .unwrap();
    tx.commit_at(Cause::Human, "claim", vec![], ts(20))
        .await
        .unwrap();
    id
}

async fn claim_status(e: &Env, id: ClaimId) -> ClaimStatus {
    let view = e.graph.view(&e.sys(), &Ref::main()).await.unwrap();
    view.record::<Claim>(id.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .status
        .clone()
}

#[tokio::test]
async fn perception_is_a_view_attributed_to_its_author() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = e
        .put_extracted(
            e.admin,
            "prices.txt",
            fixture("sample.txt"),
            Placement::Company,
        )
        .await;
    let before = e.texts(&item).await;

    let c = e
        .files
        .perceive(
            &e.ctx(ann),
            item.id,
            "This price list is out of date.",
            PerceptionScope::Item,
            ts(30),
        )
        .await
        .unwrap();
    let seen = e.files.perceptions(&e.ctx(bob), item.id).await.unwrap();
    assert_eq!(seen.len(), 1);
    assert_eq!(seen[0].claim, c);
    assert_eq!(seen[0].author, Some(ann));
    assert_eq!(seen[0].text, "This price list is out of date.");

    // The item's own text is untouched, and the view is a perception claim, not a fact.
    assert_eq!(e.texts(&item).await, before);
    let view = e.graph.view(&e.sys(), &Ref::main()).await.unwrap();
    let claim = view
        .record::<Claim>(c.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .clone();
    assert_eq!(claim.kind, ClaimKind::Perception);
    assert_eq!(claim.subject, NodeId::from(item.document));

    // Empty views and views on unreadable items are refused.
    assert!(matches!(
        e.files
            .perceive(&e.ctx(ann), item.id, "  ", PerceptionScope::Item, ts(31))
            .await,
        Err(FilesError::EmptyPerception)
    ));
    let mine = e
        .put(ann, "mine.txt", fixture("sample.md"), Placement::Personal)
        .await;
    assert!(matches!(
        e.files
            .perceive(&e.ctx(bob), mine.id, "hi", PerceptionScope::Item, ts(32))
            .await,
        Err(FilesError::UnknownItem(_))
    ));

    // A personal view stays personal even on a company item.
    e.files
        .perceive(
            &e.ctx(bob),
            item.id,
            "Bob's private doubt.",
            PerceptionScope::Personal,
            ts(33),
        )
        .await
        .unwrap();
    assert_eq!(
        e.files
            .perceptions(&e.ctx(ann), item.id)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        e.files
            .perceptions(&e.ctx(bob), item.id)
            .await
            .unwrap()
            .len(),
        2
    );
    // Only an admin may not read others' private views either.
    assert_eq!(
        e.files
            .perceptions(&e.admin_ctx(), item.id)
            .await
            .unwrap()
            .len(),
        1
    );
}

async fn thread_for(e: &Env, owner: PersonId, viewers: &[PersonId]) -> ThreadId {
    let id = ThreadId::new();
    let sys = e.sys();
    let mut tx = e.graph.tx(&sys, &BranchName::main()).await.unwrap();
    let scope = tx
        .ensure_scope(ScopeKind::PersonPrivate(owner), "private")
        .unwrap();
    let mut props = Props::new();
    props.insert("owner".to_owned(), json!(owner));
    props.insert("viewers".to_owned(), json!(viewers));
    tx.put_node(Node {
        id: id.into(),
        ty: TypeName::new("Thread"),
        props,
        labels: LabelSet::empty(),
        scopes: [scope].into(),
    })
    .unwrap();
    tx.commit_at(Cause::Human, "thread", vec![], ts(40))
        .await
        .unwrap();
    id
}

#[tokio::test]
async fn attachment_never_widens_access() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let thread = thread_for(&e, ann, &[]).await;

    // Ann attaches her personal file to her thread: readable by her, invisible to Bob.
    let mine = e
        .put_extracted(ann, "mine.txt", fixture("sample.txt"), Placement::Personal)
        .await;
    e.files
        .attach(&e.ctx(ann), mine.id, Target::Thread(thread))
        .await
        .unwrap();
    e.files
        .attach(&e.ctx(ann), mine.id, Target::Thread(thread))
        .await
        .unwrap(); // idempotent
    let a = e
        .files
        .attachments(&e.ctx(ann), Target::Thread(thread))
        .await
        .unwrap();
    assert_eq!(a.items.len(), 1);
    assert_eq!(a.hidden, 0);
    // Bob cannot even see the thread.
    assert!(matches!(
        e.files
            .attachments(&e.ctx(bob), Target::Thread(thread))
            .await,
        Err(FilesError::BadTarget)
    ));
    assert!(
        e.files
            .attach(&e.ctx(bob), mine.id, Target::Thread(thread))
            .await
            .is_err()
    );
    // The item is still Ann's alone, and still held back from the company.
    assert!(matches!(
        e.files.get(&e.ctx(bob), mine.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    assert!(
        e.files
            .held_sources(&e.sys())
            .await
            .unwrap()
            .contains(&mine.sources[0])
    );

    // Bob's file cannot be attached by Ann, whatever the target.
    let bobs = e
        .put(bob, "bobs.txt", fixture("sample.md"), Placement::Personal)
        .await;
    assert!(
        e.files
            .attach(&e.ctx(ann), bobs.id, Target::Thread(thread))
            .await
            .is_err()
    );

    // A read-only viewer of a thread may not attach to it.
    let viewer = e.member("Vic").await;
    let shared_thread = thread_for(&e, ann, &[viewer]).await;
    let vics = e
        .put(viewer, "vic.txt", fixture("sample.md"), Placement::Personal)
        .await;
    assert!(
        e.files
            .attach(&e.ctx(viewer), vics.id, Target::Thread(shared_thread))
            .await
            .is_err()
    );

    // A restricted-label item attached to a conflict stays hidden from people without clearance.
    let secret = {
        let mut up = e.upload("secret.txt", fixture("sample.csv"), Placement::Company);
        up.labels = labels(&["confidential"]);
        let ctx = e.admin_ctx();
        e.files.upload(&ctx, up).await.unwrap().item
    };
    let ok = e
        .put_extracted(
            e.admin,
            "plain.txt",
            fixture("sample.txt"),
            Placement::Company,
        )
        .await;
    let a = claim_from(&e, &ok, "A says net 60").await;
    let b = claim_from(&e, &ok, "B says net 30").await;
    let conflict = ConflictId::new();
    {
        let mut tx = e.graph.tx(&e.sys(), &BranchName::main()).await.unwrap();
        let tenant = tx.ensure_scope(ScopeKind::Tenant, "company").unwrap();
        tx.put(Record {
            value: Conflict {
                id: conflict,
                claims: vec![a, b],
                status: ConflictStatus::Open,
                owner: None,
                summary: "terms".to_owned(),
                resolution: None,
                opened_at: ts(41),
            },
            labels: LabelSet::empty(),
            scopes: [tenant].into(),
        })
        .unwrap();
        tx.commit_at(Cause::Human, "conflict", vec![], ts(41))
            .await
            .unwrap();
    }
    e.files
        .attach(
            &e.admin_ctx(),
            secret.id,
            Target::Conflict {
                conflict,
                side: Some(a),
            },
        )
        .await
        .unwrap();
    e.files
        .attach(
            &e.admin_ctx(),
            ok.id,
            Target::Conflict {
                conflict,
                side: Some(b),
            },
        )
        .await
        .unwrap();
    let admin_sees = e
        .files
        .attachments(
            &e.admin_ctx(),
            Target::Conflict {
                conflict,
                side: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(admin_sees.items.len(), 2);
    let side_a = e
        .files
        .attachments(
            &e.admin_ctx(),
            Target::Conflict {
                conflict,
                side: Some(a),
            },
        )
        .await
        .unwrap();
    assert_eq!(side_a.items.len(), 1);
    assert_eq!(side_a.items[0].id, secret.id);
    let bob_sees = e
        .files
        .attachments(
            &e.ctx(bob),
            Target::Conflict {
                conflict,
                side: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(bob_sees.items.len(), 1, "{bob_sees:?}");
    assert_eq!(bob_sees.hidden, 1);
    assert_eq!(bob_sees.items[0].id, ok.id);

    // Detach removes only the one side's evidence.
    e.files
        .detach(
            &e.admin_ctx(),
            secret.id,
            Target::Conflict {
                conflict,
                side: Some(a),
            },
        )
        .await
        .unwrap();
    let after = e
        .files
        .attachments(
            &e.admin_ctx(),
            Target::Conflict {
                conflict,
                side: Some(a),
            },
        )
        .await
        .unwrap();
    assert!(after.items.is_empty());
    assert_eq!(
        e.files
            .attachments(
                &e.admin_ctx(),
                Target::Conflict {
                    conflict,
                    side: None
                }
            )
            .await
            .unwrap()
            .items
            .len(),
        2
    );
}

#[tokio::test]
async fn share_widens_and_never_narrows_and_moves_claims() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = e
        .put_extracted(ann, "p.txt", fixture("sample.txt"), Placement::Personal)
        .await;
    let c = claim_from(&e, &item, "Initech pays net 60").await;
    let readable = |who: PersonId, id: ClaimId| {
        let e = &e;
        async move {
            let v = e.graph.view(&e.ctx(who), &Ref::main()).await.unwrap();
            v.record::<Claim>(id.into()).await.unwrap().is_some()
        }
    };
    assert!(readable(ann, c).await);
    assert!(!readable(bob, c).await);

    // Bob cannot share Ann's file; Ann cannot narrow it.
    assert!(
        e.files
            .share(&e.ctx(bob), item.id, Placement::Company)
            .await
            .is_err()
    );
    assert!(matches!(
        e.files
            .share(&e.ctx(ann), item.id, Placement::Personal)
            .await,
        Err(FilesError::NotWider(_))
    ));
    let changed = e
        .files
        .share(&e.ctx(ann), item.id, Placement::Company)
        .await
        .unwrap();
    assert!(changed.commit.is_some());
    assert_eq!(changed.item.placement, Placement::Company);
    assert!(readable(bob, c).await, "the claim follows the item");
    assert!(e.files.get(&e.ctx(bob), item.id).await.is_ok());
    assert!(e.files.held_sources(&e.sys()).await.unwrap().is_empty());
    assert!(matches!(
        e.files
            .share(&e.ctx(ann), item.id, Placement::Company)
            .await,
        Err(FilesError::NotWider(_))
    ));

    // Relabelling narrows readers and the claim follows.
    let ch = e
        .files
        .relabel(&e.admin_ctx(), item.id, labels(&["confidential"]))
        .await
        .unwrap();
    assert!(ch.commit.is_some());
    assert!(!readable(bob, c).await);
    assert!(readable(e.admin, c).await);
    let same = e
        .files
        .relabel(&e.admin_ctx(), item.id, labels(&["confidential"]))
        .await
        .unwrap();
    assert!(same.commit.is_none());
    let _ = ROLE_ADMIN;
}

#[tokio::test]
async fn erase_shreds_bytes_sources_and_retracts_claims() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = e
        .put_extracted(ann, "old.txt", fixture("sample.txt"), Placement::Company)
        .await;
    let claim = claim_from(&e, &item, "Initech pays net 60").await;
    let view = e
        .files
        .perceive(
            &e.ctx(bob),
            item.id,
            "Looks wrong to me",
            PerceptionScope::Item,
            ts(50),
        )
        .await
        .unwrap();
    // A claim that has another source survives the erasure of this one.
    let other = e
        .put_extracted(ann, "other.txt", fixture("sample.md"), Placement::Company)
        .await;
    let both = ClaimId::new();
    {
        let mut tx = e.graph.tx(&e.sys(), &BranchName::main()).await.unwrap();
        let node = e
            .graph
            .view(&e.sys(), &Ref::main())
            .await
            .unwrap()
            .node(item.id.into())
            .await
            .unwrap()
            .unwrap();
        let scopes: Vec<ScopeId> = node.scopes.iter().copied().collect();
        tx.assert_claim(
            Claim {
                id: both,
                subject: item.document.into(),
                predicate: "states".to_owned(),
                object: ClaimObject::Value(json!("x")),
                statement: "x".to_owned(),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::ZERO,
                confidential: false,
                asserted_at: ts(51),
            },
            &[item.sources[0], other.sources[0]],
            None,
            &scopes,
        )
        .unwrap();
        tx.commit_at(Cause::Human, "claim", vec![], ts(51))
            .await
            .unwrap();
    }

    // Bob (not the uploader, not an admin) may not erase.
    assert!(e.files.erase(&e.ctx(bob), item.id, ts(60)).await.is_err());
    assert!(e.files.download(&e.ctx(bob), item.id).await.is_ok());

    let erased = e
        .files
        .erase(&e.admin_ctx(), item.id, ts(60))
        .await
        .unwrap();
    assert!(erased.sources_erased >= 2, "{erased:?}");
    assert!(erased.retracted_claims.contains(&claim));
    assert!(erased.retracted_claims.contains(&view));
    assert!(!erased.retracted_claims.contains(&both));
    assert_eq!(claim_status(&e, claim).await, ClaimStatus::Retracted);
    assert_eq!(claim_status(&e, view).await, ClaimStatus::Retracted);
    assert_eq!(claim_status(&e, both).await, ClaimStatus::Active);

    // The bytes, the text and the name are gone from every commit's reach.
    assert!(matches!(
        e.files.download(&e.admin_ctx(), item.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    assert!(matches!(
        e.files.get(&e.admin_ctx(), item.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    let rec = e
        .graph
        .open_source(&e.sys(), &Ref::main(), item.sources[0])
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(rec.value.content, SourceContent::Shredded { .. }));
    let history = e.history_text().await;
    assert!(!history.contains("Initech payment terms"), "no plaintext");
    assert!(e.files.perceptions(&e.admin_ctx(), item.id).await.is_err());
    // Erasing again is harmless and the other file is untouched.
    assert!(
        e.files
            .erase(&e.admin_ctx(), item.id, ts(61))
            .await
            .is_err()
    );
    assert!(matches!(
        e.files
            .get(&e.admin_ctx(), other.id)
            .await
            .unwrap()
            .extraction,
        Extraction::Done { .. }
    ));
    let _ = e.store.log(&e.sys(), &Ref::main(), 1).await.unwrap();
}
