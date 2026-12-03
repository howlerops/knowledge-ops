#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use common::*;
use ko_files::{FilesError, ItemFilter, Placement};
use ko_graph::{ROLE_LEAD, ROLE_MEMBER};
use ko_kernel::*;
use ko_models::MockStt;
use ko_store::{MemoryStore, Ref, Store};
use ko_vault::Vault;

const MARKER: &str = "PLAINTEXT-MARKER-91c3";

#[tokio::test]
async fn upload_stores_sealed_bytes_and_no_plaintext_in_any_commit() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    let body = format!("Initech payment terms are net 60. {MARKER}\n");
    let item = e
        .put_extracted(
            a,
            "terms.txt",
            body.clone().into_bytes(),
            Placement::Company,
        )
        .await;
    assert_eq!(item.mime, "text/plain");
    assert!(!item.sources.is_empty());
    // The reader gets the text back; the bytes round-trip.
    assert_eq!(
        e.files.download(&e.ctx(a), item.id).await.unwrap(),
        body.as_bytes()
    );
    assert!(e.texts(&item).await.join("").contains(MARKER));

    // No commit ever held the text or the bytes in the clear.
    let history = e.history_text().await;
    assert!(!history.contains(MARKER), "plaintext found in a commit");
    assert!(!history.contains("Initech payment terms"));

    // The bytes live in the vault under the item's key, sealed.
    let secrets = e.vault.list_secrets(e.tenant).await.unwrap();
    let blob = format!("filedata:{}", item.id);
    assert!(secrets.contains(&blob));
    let stored = e.vault.get_secret(e.tenant, &blob).await.unwrap().unwrap();
    assert!(!stored.contains(MARKER));
    assert!(
        e.vault
            .has_key(e.tenant, &format!("file:{}", item.id))
            .await
            .unwrap()
    );
}

#[tokio::test]
async fn type_is_decided_from_content_not_name() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    let mut up = e.upload("notes.txt", fixture("sample.pdf"), Placement::Personal);
    up.declared_mime = Some("text/plain".into());
    let pdf = e.files.upload(&e.ctx(a), up).await.unwrap().item;
    assert_eq!(pdf.mime, "application/pdf");

    let mut up = e.upload(
        "report.pdf",
        b"plain words, not a pdf\n".to_vec(),
        Placement::Personal,
    );
    up.declared_mime = Some("application/pdf".into());
    let text = e.files.upload(&e.ctx(a), up).await.unwrap().item;
    assert_eq!(text.mime, "text/plain");

    let png = e
        .put(a, "x.txt", fixture("image.png"), Placement::Personal)
        .await;
    assert_eq!(png.mime, "image/png");
    let docx = e
        .put(a, "doc.bin", fixture("sample.docx"), Placement::Personal)
        .await;
    assert!(docx.mime.ends_with("wordprocessingml.document"));
    let wav = e
        .put(a, "a.dat", fixture("recording.wav"), Placement::Personal)
        .await;
    assert_eq!(wav.mime, "audio/wav");
    let csv = e
        .put(a, "t.csv", fixture("sample.csv"), Placement::Personal)
        .await;
    assert_eq!(csv.mime, "text/csv");
    let json = e
        .put(a, "t.txt", fixture("sample.json"), Placement::Personal)
        .await;
    assert_eq!(json.mime, "application/json");
    let opaque = e
        .put(
            a,
            "t.txt",
            vec![0, 159, 146, 150, 0, 1],
            Placement::Personal,
        )
        .await;
    assert_eq!(opaque.mime, "application/octet-stream");
    // The name shown is the file name only, never a path.
    let sneaky = e
        .put(a, "../../etc/passwd", b"x".to_vec(), Placement::Personal)
        .await;
    assert_eq!(sneaky.title, "passwd");
}

#[tokio::test]
async fn duplicate_upload_returns_the_same_item_in_scope_only() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    let b = e.member("Bob").await;
    let bytes = fixture("sample.txt");

    let first = e
        .files
        .upload(
            &e.ctx(a),
            e.upload("a.txt", bytes.clone(), Placement::Company),
        )
        .await
        .unwrap();
    assert!(!first.duplicate);
    // Anyone uploading the same bytes into the same scope gets the existing item.
    let again = e
        .files
        .upload(
            &e.ctx(b),
            e.upload("other-name.txt", bytes.clone(), Placement::Company),
        )
        .await
        .unwrap();
    assert!(again.duplicate);
    assert_eq!(again.item.id, first.item.id);

    // Another scope is another item: personal copies are one per person.
    let pa = e
        .files
        .upload(
            &e.ctx(a),
            e.upload("a.txt", bytes.clone(), Placement::Personal),
        )
        .await
        .unwrap();
    assert!(!pa.duplicate);
    assert_ne!(pa.item.id, first.item.id);
    let pa2 = e
        .files
        .upload(
            &e.ctx(a),
            e.upload("a.txt", bytes.clone(), Placement::Personal),
        )
        .await
        .unwrap();
    assert!(pa2.duplicate && pa2.item.id == pa.item.id);
    let pb = e
        .files
        .upload(
            &e.ctx(b),
            e.upload("a.txt", bytes.clone(), Placement::Personal),
        )
        .await
        .unwrap();
    assert!(
        !pb.duplicate && pb.item.id != pa.item.id,
        "another person's personal copy is not a duplicate"
    );

    // The hash is kept as a keyed hash: nothing in the graph is a plain digest of the bytes.
    use sha2::{Digest, Sha256};
    let plain = hex::encode(Sha256::digest(&bytes));
    assert!(!e.history_text().await.contains(&plain));
}

#[tokio::test]
async fn personal_item_is_invisible_to_others_until_shared() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    let b = e.member("Bob").await;
    let item = e
        .put_extracted(a, "p.txt", fixture("sample.txt"), Placement::Personal)
        .await;
    assert_eq!(item.placement, Placement::Personal);

    for who in [b, e.admin] {
        let ctx = e.ctx(who);
        assert!(
            e.files
                .list(&ctx, &ItemFilter::default())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            e.files.get(&ctx, item.id).await,
            Err(FilesError::UnknownItem(_))
        ));
        assert!(matches!(
            e.files.download(&ctx, item.id).await,
            Err(FilesError::UnknownItem(_))
        ));
        assert!(matches!(
            e.files.share(&ctx, item.id, Placement::Company).await,
            Err(FilesError::UnknownItem(_))
        ));
        // Nor can the text be reached through the graph.
        let view = e.graph.view(&ctx, &Ref::main()).await.unwrap();
        assert!(view.node(item.sources[0].into()).await.unwrap().is_none());
        assert!(view.node(item.document.into()).await.unwrap().is_none());
    }
    assert_eq!(
        e.files
            .list(&e.ctx(a), &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );

    // Sharing can only widen.
    let shared = e
        .files
        .share(&e.ctx(a), item.id, Placement::Company)
        .await
        .unwrap();
    assert_eq!(shared.item.placement, Placement::Company);
    assert!(shared.commit.is_some());
    assert!(matches!(
        e.files.share(&e.ctx(a), item.id, Placement::Personal).await,
        Err(FilesError::NotWider(_))
    ));
    assert!(matches!(
        e.files.share(&e.ctx(a), item.id, Placement::Company).await,
        Err(FilesError::NotWider(_))
    ));

    let ctx = e.ctx(b);
    assert_eq!(e.files.get(&ctx, item.id).await.unwrap().id, item.id);
    assert!(!e.files.download(&ctx, item.id).await.unwrap().is_empty());
    let view = e.graph.view(&ctx, &Ref::main()).await.unwrap();
    assert!(view.node(item.sources[0].into()).await.unwrap().is_some());
    assert!(view.node(item.document.into()).await.unwrap().is_some());
}

#[tokio::test]
async fn team_items_are_for_the_team_and_admins() {
    let e = Env::new().await;
    let team = e.team("sales").await;
    let a = e.member_in("Ann", &[ROLE_MEMBER], &[team]).await;
    let b = e.member("Bob").await;
    // A person outside the team cannot put a file in it.
    assert!(matches!(
        e.files
            .upload(
                &e.ctx(b),
                e.upload("t.txt", fixture("sample.txt"), Placement::Team(team))
            )
            .await,
        Err(FilesError::BadPlacement)
    ));
    let item = e
        .put(a, "t.txt", fixture("sample.txt"), Placement::Team(team))
        .await;
    assert_eq!(item.placement, Placement::Team(team));
    assert!(e.files.get(&e.ctx(b), item.id).await.is_err());
    assert!(e.files.get(&e.admin_ctx(), item.id).await.is_ok());
    // A team's item can go to the company, not back.
    e.files
        .share(&e.ctx(a), item.id, Placement::Company)
        .await
        .unwrap();
    assert!(e.files.get(&e.ctx(b), item.id).await.is_ok());
}

#[tokio::test]
async fn labels_restrict_readers_and_download() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    let b = e.member("Bob").await;
    let lead = e.member_in("Lee", &[ROLE_LEAD], &[]).await;
    let item = e
        .put_extracted(a, "salaries.txt", fixture("sample.txt"), Placement::Company)
        .await;
    // A claim drawn from the file, to see labels follow.
    let claim = ClaimId::new();
    {
        let mut tx = e.graph.tx(&e.sys(), &BranchName::main()).await.unwrap();
        tx.assert_claim(
            Claim {
                id: claim,
                subject: item.document.into(),
                predicate: "terms".into(),
                object: ClaimObject::Value(serde_json::json!("net 60")),
                statement: "Terms are net 60.".into(),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::ZERO,
                confidential: false,
                asserted_at: ts(20),
            },
            &item.sources[..1],
            None,
            &[],
        )
        .unwrap();
        tx.commit_at(Cause::Human, "claim", vec![], ts(20))
            .await
            .unwrap();
    }
    let bv = e.graph.view(&e.ctx(b), &Ref::main()).await.unwrap();
    assert!(bv.node(claim.into()).await.unwrap().is_some());

    // Ann is not cleared for "confidential": she may not put it on her own file (it would
    // vanish from her list and she could not erase it), and nothing changes.
    assert!(matches!(
        e.files
            .relabel(&e.ctx(a), item.id, labels(&["confidential"]))
            .await,
        Err(FilesError::LabelNotHeld(l)) if l == "confidential"
    ));
    assert!(e.files.get(&e.ctx(a), item.id).await.is_ok());
    assert!(e.files.get(&e.ctx(b), item.id).await.is_ok());
    // An admin, who is cleared, marks it confidential; Ann and Bob cannot read it any more.
    let changed = e
        .files
        .relabel(&e.admin_ctx(), item.id, labels(&["confidential"]))
        .await
        .unwrap();
    assert!(changed.commit.is_some());
    assert!(changed.item.labels.contains(&label("confidential")));
    for who in [a, b] {
        let ctx = e.ctx(who);
        assert!(
            e.files
                .list(&ctx, &ItemFilter::default())
                .await
                .unwrap()
                .is_empty()
        );
        assert!(matches!(
            e.files.get(&ctx, item.id).await,
            Err(FilesError::UnknownItem(_))
        ));
        assert!(matches!(
            e.files.download(&ctx, item.id).await,
            Err(FilesError::UnknownItem(_))
        ));
        let view = e.graph.view(&ctx, &Ref::main()).await.unwrap();
        assert!(
            view.node(claim.into()).await.unwrap().is_none(),
            "the claim follows the label"
        );
        assert!(view.node(item.sources[0].into()).await.unwrap().is_none());
    }
    // Cleared readers (a lead, an admin) still read it.
    for who in [lead, e.admin] {
        let ctx = e.ctx(who);
        assert_eq!(
            e.files
                .list(&ctx, &ItemFilter::default())
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(!e.files.download(&ctx, item.id).await.unwrap().is_empty());
    }
    // A lead who did not upload it may not relabel it.
    assert!(matches!(
        e.files.relabel(&e.ctx(lead), item.id, labels(&[])).await,
        Err(FilesError::NotUploader)
    ));
    // The uploader cannot remove a label she is not cleared for (she cannot even see the item).
    assert!(
        e.files
            .relabel(&e.ctx(a), item.id, labels(&[]))
            .await
            .is_err()
    );
    // An admin, cleared for it, can; then readers come back.
    e.files
        .relabel(&e.admin_ctx(), item.id, labels(&[]))
        .await
        .unwrap();
    assert!(e.files.download(&e.ctx(b), item.id).await.is_ok());
    let bv = e.graph.view(&e.ctx(b), &Ref::main()).await.unwrap();
    assert!(bv.node(claim.into()).await.unwrap().is_some());

    // A member cannot give an upload a label they are not cleared for: refused, nothing stored.
    let mut up = e.upload("mine.txt", b"my notes\n".to_vec(), Placement::Personal);
    up.labels = labels(&["confidential"]);
    assert!(matches!(
        e.files.upload(&e.ctx(a), up).await,
        Err(FilesError::LabelNotHeld(l)) if l == "confidential"
    ));
    assert!(
        e.files
            .list(&e.ctx(a), &ItemFilter::default())
            .await
            .unwrap()
            .iter()
            .all(|i| i.title != "mine.txt")
    );
    // A label can be given at upload by someone cleared for it, and a reader without it never
    // sees the item. Their own upload stays visible to them.
    let mut up = e.upload("hr.txt", b"hr notes\n".to_vec(), Placement::Company);
    up.labels = labels(&["confidential"]);
    let hr = e.files.upload(&e.ctx(lead), up).await.unwrap().item;
    assert!(hr.labels.contains(&label("confidential")));
    assert!(e.files.get(&e.ctx(b), hr.id).await.is_err());
    assert!(e.files.get(&e.admin_ctx(), hr.id).await.is_ok());
    assert!(e.files.get(&e.ctx(lead), hr.id).await.is_ok());
}

#[tokio::test]
async fn two_tenants_same_bytes_do_not_meet() {
    let store = Arc::new(MemoryStore::new());
    let vault = Arc::new(Vault::in_memory());
    let one = Env::on(store.clone(), vault.clone(), None).await;
    let two = Env::on(store.clone(), vault.clone(), None).await;
    let bytes = fixture("sample.md");
    let x = one
        .files
        .upload(
            &one.admin_ctx(),
            one.upload("a.md", bytes.clone(), Placement::Company),
        )
        .await
        .unwrap();
    let y = two
        .files
        .upload(
            &two.admin_ctx(),
            two.upload("a.md", bytes.clone(), Placement::Company),
        )
        .await
        .unwrap();
    assert!(!x.duplicate && !y.duplicate);
    assert_ne!(x.item.id, y.item.id);

    // Each tenant has no trace of the other's item.
    assert!(matches!(
        two.files.get(&two.admin_ctx(), x.item.id).await,
        Err(FilesError::UnknownItem(_)) | Err(FilesError::Graph(_)) | Err(FilesError::Store(_))
    ));
    assert_eq!(
        one.files
            .list(&one.admin_ctx(), &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        two.files
            .list(&two.admin_ctx(), &ItemFilter::default())
            .await
            .unwrap()
            .len(),
        1
    );

    // The stored hashes differ: the key is per tenant.
    let hash_of = |env: &Env, id: ko_files::ItemId| {
        let store = env.store.clone();
        let sys = env.sys();
        async move {
            let node = store
                .get_node(&sys, &Ref::main(), id.into())
                .await
                .unwrap()
                .unwrap();
            node.props["hash"].as_str().unwrap().to_owned()
        }
    };
    assert_ne!(
        hash_of(&one, x.item.id).await,
        hash_of(&two, y.item.id).await
    );
    // Bytes are sealed under each tenant's own keys.
    assert_eq!(
        one.files
            .download(&one.admin_ctx(), x.item.id)
            .await
            .unwrap(),
        bytes
    );
    assert_eq!(
        two.files
            .download(&two.admin_ctx(), y.item.id)
            .await
            .unwrap(),
        bytes
    );
    let _ = MockStt::new();
}

#[tokio::test]
async fn upload_refuses_empty_oversize_and_non_people() {
    let e = Env::new().await;
    let a = e.member("Ann").await;
    assert!(matches!(
        e.files
            .upload(&e.ctx(a), e.upload("e.txt", vec![], Placement::Personal))
            .await,
        Err(FilesError::Empty)
    ));
    let small = e.files.clone().with_limits(ko_files::Limits {
        max_bytes: 100,
        ..ko_files::Limits::default()
    });
    assert!(matches!(
        small
            .upload(
                &e.ctx(a),
                e.upload("big.txt", vec![b'a'; 101], Placement::Personal)
            )
            .await,
        Err(FilesError::TooLarge {
            size: 101,
            limit: 100
        })
    ));
    assert!(
        small
            .upload(
                &e.ctx(a),
                e.upload("ok.txt", vec![b'a'; 100], Placement::Personal)
            )
            .await
            .is_ok()
    );
    assert!(matches!(
        e.files
            .upload(
                &e.sys(),
                e.upload("s.txt", b"x".to_vec(), Placement::Company)
            )
            .await,
        Err(FilesError::NotAPerson)
    ));
    // Nothing from a refused upload is left in the vault.
    let secrets = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(
        secrets
            .iter()
            .filter(|s| s.starts_with("filedata:"))
            .count(),
        1
    );
}
