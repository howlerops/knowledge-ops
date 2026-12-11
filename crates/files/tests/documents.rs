#![allow(clippy::unwrap_used)]
//! Documents written in the app and their versions (spec 0205, ADR 0021).

mod common;

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::*;
use ko_files::{
    DocError, DocKind, Extraction, FilesError, Item, ItemId, Limits, NewDocument, Origin,
    Placement, ThreadId, TurnId,
};
use ko_graph::ROLE_ADMIN;
use ko_kernel::*;
use ko_store::Ref;
use ko_vault::{Blobs, MemoryBlobs, Vault, VaultError};
use serde_json::json;

fn new(name: &str, kind: DocKind, text: &str, placement: Placement) -> NewDocument {
    NewDocument {
        name: name.to_owned(),
        kind,
        text: text.to_owned(),
        placement,
        labels: LabelSet::empty(),
        note: None,
        origin: None,
        now: ts(30),
    }
}

async fn make(e: &Env, who: PersonId, text: &str, placement: Placement) -> Item {
    e.files
        .create_document(
            &e.ctx(who),
            new("plan.md", DocKind::Markdown, text, placement),
        )
        .await
        .unwrap()
        .item
}

async fn save(e: &Env, who: PersonId, id: ItemId, text: &str, base: u32) -> Result<u32, DocError> {
    e.files
        .save_text(
            &e.ctx(who),
            id,
            text.to_owned(),
            base,
            None,
            ts(40 + base as i64),
        )
        .await
        .map(|s| s.version)
}

/// A claim drawn from the given sources, as ingest would write it.
async fn claim_from(e: &Env, item: &Item, sources: &[SourceId], text: &str) -> ClaimId {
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
        sources,
        None,
        &scopes,
    )
    .unwrap();
    tx.commit_at(Cause::Human, "claim", vec![], ts(20))
        .await
        .unwrap();
    id
}

async fn status(e: &Env, id: ClaimId) -> ClaimStatus {
    let view = e.graph.view(&e.sys(), &Ref::main()).await.unwrap();
    view.record::<Claim>(id.into())
        .await
        .unwrap()
        .unwrap()
        .value
        .status
        .clone()
}

fn is_conflict(r: Result<u32, DocError>, current: u32) -> bool {
    matches!(r, Err(DocError::Conflict { current: c }) if c == current)
}

#[tokio::test]
async fn a_document_is_an_ordinary_item_with_version_one() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let text = "# Plan\n\nShip in March.\n\nHire two people.";
    let saved = e
        .files
        .create_document(
            &ctx,
            new("plan.md", DocKind::Markdown, text, Placement::Company),
        )
        .await
        .unwrap();
    assert_eq!(saved.version, 1);
    assert!(saved.ingest, "a company document is ingested");
    let item = e.files.get(&ctx, saved.item.id).await.unwrap();
    assert_eq!(item.mime, "text/markdown");
    assert_eq!(item.size, text.len() as u64);
    assert_eq!(item.uploader, ann);
    assert!(matches!(item.extraction, Extraction::Done { .. }));
    assert_eq!(item.sources, saved.new_sources);
    // Exact text, not the chunks re-joined.
    assert_eq!(
        e.files.text(&ctx, item.id).await.unwrap().as_deref(),
        Some(text)
    );
    assert_eq!(
        e.files.download(&ctx, item.id).await.unwrap(),
        text.as_bytes()
    );
    // It is in the list, found by name and by a word of its text.
    let listed = e.files.list(&ctx, &Default::default()).await.unwrap();
    assert_eq!(ids(&listed), ids(std::slice::from_ref(&item)));
    let q = ko_files::FileQuery {
        text: Some("march".to_owned()),
        ..Default::default()
    };
    assert_eq!(e.files.search(&ctx, &q).await.unwrap().total, 1);
    let state = e.files.doc_state(&ctx, item.id).await.unwrap();
    assert_eq!(
        (state.kind, state.version, state.editable, state.origin),
        (Some(DocKind::Markdown), 1, true, None)
    );
    let versions = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(
        (versions[0].n, versions[0].author, versions[0].current),
        (1, Some(ann), true)
    );
    assert_eq!(versions[0].size, text.len() as u64);
}

#[tokio::test]
async fn tables_and_charts_keep_their_exact_text_and_charts_must_be_json_objects() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    // Blank lines and spaces inside: chunking would trim and re-join them.
    let csv = "region,sales\n north , 10\n\n south,20\n";
    let t = e
        .files
        .create_document(&ctx, new("t.csv", DocKind::Table, csv, Placement::Personal))
        .await
        .unwrap();
    assert_eq!(t.item.mime, "text/csv");
    assert_eq!(
        e.files.text(&ctx, t.item.id).await.unwrap().as_deref(),
        Some(csv)
    );
    let chart = r#"{"type":"bar","series":[{"name":"a","values":[1,2,3]}]}"#;
    let c = e
        .files
        .create_document(
            &ctx,
            new("c.json", DocKind::Chart, chart, Placement::Personal),
        )
        .await
        .unwrap();
    assert_eq!(c.item.mime, "application/json");
    assert_eq!(
        e.files.text(&ctx, c.item.id).await.unwrap().as_deref(),
        Some(chart)
    );
    for bad in ["[1,2]", "not json", "\"text\"", "42"] {
        let r = e
            .files
            .create_document(
                &ctx,
                new("c.json", DocKind::Chart, bad, Placement::Personal),
            )
            .await;
        assert!(matches!(r, Err(DocError::BadChart)), "{bad}");
    }
    // A save of a chart is checked the same way.
    let r = save(&e, ann, c.item.id, "[1]", 1).await;
    assert!(matches!(r, Err(DocError::BadChart)));
    assert_eq!(
        save(&e, ann, c.item.id, r#"{"type":"line"}"#, 1)
            .await
            .unwrap(),
        2
    );
    // Empty text is refused.
    let r = e
        .files
        .create_document(
            &ctx,
            new("e.md", DocKind::Markdown, "  \n", Placement::Personal),
        )
        .await;
    assert!(matches!(r, Err(DocError::Files(FilesError::Empty))));
}

#[tokio::test]
async fn text_is_limited_like_extracted_text() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let small = e.files.clone().with_limits(Limits {
        max_text_bytes: 40,
        ..Limits::default()
    });
    let r = small
        .create_document(
            &ctx,
            new(
                "a.md",
                DocKind::Markdown,
                &"x".repeat(41),
                Placement::Personal,
            ),
        )
        .await;
    assert!(matches!(
        r,
        Err(DocError::Files(FilesError::TooLarge {
            size: 41,
            limit: 40
        }))
    ));
    let ok = small
        .create_document(
            &ctx,
            new(
                "a.md",
                DocKind::Markdown,
                &"x".repeat(40),
                Placement::Personal,
            ),
        )
        .await
        .unwrap();
    let r = small
        .save_text(&ctx, ok.item.id, "y".repeat(41), 1, None, ts(50))
        .await;
    assert!(matches!(
        r,
        Err(DocError::Files(FilesError::TooLarge { .. }))
    ));
    // Nothing was kept of the refused save: one version.
    assert_eq!(small.versions(&ctx, ok.item.id).await.unwrap().len(), 1);
}

#[tokio::test]
async fn every_save_is_a_version_and_earlier_ones_stay_readable() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let item = make(&e, ann, "first draft", Placement::Company).await;
    let saved = e
        .files
        .save_text(
            &ctx,
            item.id,
            "second draft".to_owned(),
            1,
            Some(" fix the intro ".into()),
            ts(50),
        )
        .await
        .unwrap();
    assert_eq!(saved.version, 2);
    save(&e, ann, item.id, "third draft", 2).await.unwrap();

    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(
        v.iter().map(|r| r.n).collect::<Vec<_>>(),
        [3, 2, 1],
        "newest first"
    );
    assert_eq!(v.iter().filter(|r| r.current).count(), 1);
    assert!(v[0].current);
    assert_eq!(v[1].note.as_deref(), Some("fix the intro"));
    assert_eq!(v[1].size, "second draft".len() as u64);
    assert_eq!(v[1].at, ts(50));
    for (n, text) in [(1, "first draft"), (2, "second draft"), (3, "third draft")] {
        let got = e.files.version(&ctx, item.id, n).await.unwrap();
        assert_eq!(got.text, text);
        assert_eq!(got.info.n, n);
    }
    assert!(matches!(
        e.files.version(&ctx, item.id, 4).await,
        Err(DocError::NoSuchVersion)
    ));
    assert!(matches!(
        e.files.version(&ctx, item.id, 0).await,
        Err(DocError::NoSuchVersion)
    ));
    // The item shows the current text, size and sources.
    let now = e.files.get(&ctx, item.id).await.unwrap();
    assert_eq!(now.size, "third draft".len() as u64);
    assert_eq!(e.texts(&now).await, ["third draft"]);
    assert_eq!(
        e.files.text(&ctx, item.id).await.unwrap().as_deref(),
        Some("third draft")
    );
    // A note that is too long is refused; control characters are dropped.
    let long = "n".repeat(201);
    let r = e
        .files
        .save_text(&ctx, item.id, "x".into(), 3, Some(long), ts(60))
        .await;
    assert!(matches!(r, Err(DocError::NoteTooLong)));
}

#[tokio::test]
async fn restoring_makes_a_new_version_and_rewrites_nothing() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let item = make(&e, ann, "alpha", Placement::Company).await;
    save(&e, ann, item.id, "beta", 1).await.unwrap();
    let restored = e
        .files
        .restore_version(&ctx, item.id, 1, 2, ts(70))
        .await
        .unwrap();
    assert_eq!(restored.version, 3);
    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(v.len(), 3);
    assert_eq!(
        e.files.version(&ctx, item.id, 3).await.unwrap().text,
        "alpha"
    );
    assert_eq!(
        e.files.version(&ctx, item.id, 2).await.unwrap().text,
        "beta"
    );
    assert_eq!(
        e.files.version(&ctx, item.id, 1).await.unwrap().text,
        "alpha"
    );
    assert_eq!(
        e.files.text(&ctx, item.id).await.unwrap().as_deref(),
        Some("alpha")
    );
    // The base version is checked, and a version that does not exist is refused.
    let r = e.files.restore_version(&ctx, item.id, 1, 2, ts(71)).await;
    assert!(matches!(r, Err(DocError::Conflict { current: 3 })));
    let r = e.files.restore_version(&ctx, item.id, 9, 3, ts(72)).await;
    assert!(matches!(r, Err(DocError::NoSuchVersion)));
    assert_eq!(e.files.versions(&ctx, item.id).await.unwrap().len(), 3);
}

#[tokio::test]
async fn a_stale_base_version_is_a_conflict_and_writes_nothing() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let item = make(&e, ann, "one", Placement::Company).await;
    save(&e, ann, item.id, "two", 1).await.unwrap();
    let before = e.head().await;
    assert!(is_conflict(save(&e, ann, item.id, "stale", 1).await, 2));
    assert!(is_conflict(save(&e, ann, item.id, "future", 7).await, 2));
    assert_eq!(e.head().await, before, "no commit");
    let ctx = e.ctx(ann);
    assert_eq!(
        e.files.text(&ctx, item.id).await.unwrap().as_deref(),
        Some("two")
    );
    assert_eq!(e.files.versions(&ctx, item.id).await.unwrap().len(), 2);
    // No secret was left behind by the refused saves: two versions, two secrets.
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(names.iter().filter(|n| n.starts_with("ver:")).count(), 2);
}

#[tokio::test]
async fn two_saves_at_once_one_wins_and_the_other_is_told() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let admin = e.admin;
    let item = make(&e, ann, "base", Placement::Company).await;
    // Ann and an admin both edit version 1 at the same time.
    let a = save(&e, ann, item.id, "Ann's edit", 1);
    let b = save(&e, admin, item.id, "Admin's edit", 1);
    let (a, b) = tokio::join!(a, b);
    let wins = [a.is_ok(), b.is_ok()];
    assert_eq!(wins.iter().filter(|w| **w).count(), 1, "{a:?} {b:?}");
    let lost = if a.is_ok() { b } else { a };
    assert!(is_conflict(lost, 2));
    let ctx = e.ctx(ann);
    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(v.len(), 2);
    // The text read back is the winner's, and every version's text is intact.
    let current = e.files.text(&ctx, item.id).await.unwrap().unwrap();
    assert!(current == "Ann's edit" || current == "Admin's edit");
    assert_eq!(
        e.files.version(&ctx, item.id, 2).await.unwrap().text,
        current
    );
    assert_eq!(
        e.files.version(&ctx, item.id, 1).await.unwrap().text,
        "base"
    );
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(names.iter().filter(|n| n.starts_with("ver:")).count(), 2);
}

#[tokio::test]
async fn only_the_owner_or_an_admin_who_can_read_it_may_save() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = make(&e, ann, "company text", Placement::Company).await;
    // Bob reads it but is neither the owner nor an admin: there is no editing right to give him.
    assert!(e.files.get(&e.ctx(bob), item.id).await.is_ok());
    let r = save(&e, bob, item.id, "bob", 1).await;
    assert!(
        matches!(r, Err(DocError::Files(FilesError::NotUploader))),
        "{r:?}"
    );
    let state = e.files.doc_state(&e.ctx(bob), item.id).await.unwrap();
    assert!(!state.editable);
    assert!(
        e.files
            .doc_state(&e.ctx(ann), item.id)
            .await
            .unwrap()
            .editable
    );
    // An admin may.
    assert_eq!(save(&e, e.admin, item.id, "by admin", 1).await.unwrap(), 2);
    let v = e.files.versions(&e.ctx(bob), item.id).await.unwrap();
    assert_eq!(v[0].author, Some(e.admin));
    // A personal document is a 404 for others, admins included: not even a conflict.
    let mine = make(&e, ann, "private", Placement::Personal).await;
    for who in [bob, e.admin] {
        let r = save(&e, who, mine.id, "x", 1).await;
        assert!(
            matches!(r, Err(DocError::Files(FilesError::UnknownItem(_)))),
            "{r:?}"
        );
        assert!(matches!(
            e.files.versions(&e.ctx(who), mine.id).await,
            Err(DocError::Files(FilesError::UnknownItem(_)))
        ));
        assert!(matches!(
            e.files.version(&e.ctx(who), mine.id, 1).await,
            Err(DocError::Files(FilesError::UnknownItem(_)))
        ));
    }
    // A person is needed.
    let r = e
        .files
        .save_text(&e.sys(), item.id, "sys".into(), 2, None, ts(80))
        .await;
    assert!(matches!(r, Err(DocError::Files(FilesError::NotAPerson))));
}

#[tokio::test]
async fn a_label_the_writer_does_not_hold_is_refused_and_new_text_carries_the_label() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let lead = e.member_in("Lee", &[ko_graph::ROLE_LEAD], &[]).await;
    let mut doc = new("l.md", DocKind::Markdown, "secret plan", Placement::Company);
    doc.labels = labels(&["confidential"]);
    let r = e.files.create_document(&e.ctx(ann), doc.clone()).await;
    assert!(
        matches!(r, Err(DocError::Files(FilesError::LabelNotHeld(ref l))) if l == "confidential"),
        "{r:?}"
    );
    // Someone cleared for it can, and the label stays through saves, on the text too.
    let made = e.files.create_document(&e.ctx(lead), doc).await.unwrap();
    assert_eq!(made.item.labels, labels(&["confidential"]));
    let saved = e
        .files
        .save_text(
            &e.ctx(lead),
            made.item.id,
            "revised plan".into(),
            1,
            None,
            ts(60),
        )
        .await
        .unwrap();
    assert_eq!(saved.item.labels, labels(&["confidential"]));
    let view = e.graph.view(&e.ctx(ann), &Ref::main()).await.unwrap();
    for s in made.new_sources.iter().chain(&saved.new_sources) {
        assert!(view.node((*s).into()).await.unwrap().is_none());
    }
    // Ann cannot read it, so she cannot save or list its versions either.
    let r = save(&e, ann, made.item.id, "x", 2).await;
    assert!(
        matches!(r, Err(DocError::Files(FilesError::UnknownItem(_)))),
        "{r:?}"
    );
    assert!(e.files.versions(&e.ctx(ann), made.item.id).await.is_err());
}

#[tokio::test]
async fn re_ingest_follows_the_current_version_only() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let saved = e
        .files
        .create_document(
            &ctx,
            new(
                "t.md",
                DocKind::Markdown,
                "Payment terms are net 45.",
                Placement::Company,
            ),
        )
        .await
        .unwrap();
    let item = saved.item;
    let old_sources = item.sources.clone();
    // What ingest would have asserted from version 1, plus a claim that also rests on a
    // source that is not this item's.
    let from_v1 = claim_from(&e, &item, &old_sources, "Terms are net 45.").await;
    assert_eq!(status(&e, from_v1).await, ClaimStatus::Active);

    let v2 = e
        .files
        .save_text(
            &ctx,
            item.id,
            "Payment terms are net 30.".to_owned(),
            1,
            None,
            ts(90),
        )
        .await
        .unwrap();
    // The new text is the item's sources; the old claim is retracted and says nothing now.
    assert_ne!(v2.new_sources, old_sources);
    assert_eq!(v2.item.sources, v2.new_sources);
    assert_eq!(status(&e, from_v1).await, ClaimStatus::Retracted);
    assert_eq!(v2.erased.retracted_claims, vec![from_v1]);
    assert_eq!(v2.erased.sources_erased, old_sources.len());
    assert!(!v2.erased.commits.is_empty());
    // The superseded sources are shredded: their text is in no source, only in the version.
    let sys = e.sys();
    for s in &old_sources {
        let rec = e
            .graph
            .open_source(&sys, &Ref::main(), *s)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(rec.value.content, SourceContent::Shredded { .. }));
    }
    assert_eq!(e.texts(&v2.item).await, ["Payment terms are net 30."]);
    assert_eq!(
        e.files.version(&ctx, item.id, 1).await.unwrap().text,
        "Payment terms are net 45."
    );
    // The old text, and the claim drawn from it, are not in the history in the clear once the
    // purge of those erasures has run.
    e.graph.purge_erased(&sys, ts(300)).await.unwrap();
    assert!(!e.history_text().await.contains("net 45"));
    // The item's record has no superseded source pending once the saves are finished.
    assert!(e.files.held_sources(&sys).await.unwrap().is_empty());
    // Search follows the current text: the old word is gone from the content index.
    let q = |w: &str| ko_files::FileQuery {
        text: Some(w.to_owned()),
        ..Default::default()
    };
    assert_eq!(e.files.search(&ctx, &q("45")).await.unwrap().total, 0);
    assert_eq!(e.files.search(&ctx, &q("30")).await.unwrap().total, 1);
    // A restore re-reads too: fresh sources for the restored text.
    let v3 = e
        .files
        .restore_version(&ctx, item.id, 1, 2, ts(95))
        .await
        .unwrap();
    assert!(v3.new_sources.iter().all(|s| !old_sources.contains(s)));
    assert_eq!(e.texts(&v3.item).await, ["Payment terms are net 45."]);
}

#[tokio::test]
async fn personal_and_thread_documents_are_never_ingested_and_superseded_text_is_held() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let mine = e
        .files
        .create_document(
            &ctx,
            new(
                "p.md",
                DocKind::Markdown,
                "private note",
                Placement::Personal,
            ),
        )
        .await
        .unwrap();
    assert!(!mine.ingest);
    let held = e.files.held_sources(&e.sys()).await.unwrap();
    assert!(mine.new_sources.iter().all(|s| held.contains(s)));
    let v2 = e
        .files
        .save_text(
            &ctx,
            mine.item.id,
            "private note, edited".into(),
            1,
            None,
            ts(60),
        )
        .await
        .unwrap();
    assert!(!v2.ingest);
    let held = e.files.held_sources(&e.sys()).await.unwrap();
    assert!(
        v2.new_sources.iter().all(|s| held.contains(s)),
        "the current text stays held"
    );
    // Sharing makes the current version the company's, and it is then ingested.
    let shared = e
        .files
        .share(&ctx, mine.item.id, Placement::Company)
        .await
        .unwrap();
    assert_eq!(shared.item.sources, v2.new_sources);
    assert!(shared.item.placement.is_ingested());
    assert_eq!(
        e.files.text(&ctx, mine.item.id).await.unwrap().as_deref(),
        Some("private note, edited")
    );
    let held = e.files.held_sources(&e.sys()).await.unwrap();
    assert!(v2.new_sources.iter().all(|s| !held.contains(s)));
}

#[tokio::test]
async fn an_upload_of_a_text_type_is_edited_with_the_upload_as_version_one() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let up = e
        .put_extracted(
            ann,
            "notes.md",
            b"# Notes\n\nOriginal line.\n".to_vec(),
            Placement::Company,
        )
        .await;
    let state = e.files.doc_state(&ctx, up.id).await.unwrap();
    assert_eq!(
        (state.kind, state.version, state.editable),
        (Some(DocKind::Markdown), 1, true)
    );
    let versions = e.files.versions(&ctx, up.id).await.unwrap();
    assert_eq!(
        (versions.len(), versions[0].n, versions[0].author),
        (1, 1, Some(ann))
    );
    let old_sources = up.sources.clone();
    let from_upload = claim_from(&e, &up, &old_sources, "Original.").await;

    let saved = e
        .files
        .save_text(
            &ctx,
            up.id,
            "# Notes\n\nEdited line.".to_owned(),
            1,
            None,
            ts(70),
        )
        .await
        .unwrap();
    assert_eq!(saved.version, 2);
    let versions = e.files.versions(&ctx, up.id).await.unwrap();
    assert_eq!(versions.len(), 2);
    assert_eq!(
        e.files.version(&ctx, up.id, 1).await.unwrap().text,
        "# Notes\n\nOriginal line."
    );
    assert_eq!(
        e.files.version(&ctx, up.id, 2).await.unwrap().text,
        "# Notes\n\nEdited line."
    );
    assert_eq!(status(&e, from_upload).await, ClaimStatus::Retracted);
    // What the file now is: the edited text.
    assert_eq!(
        e.files.download(&ctx, up.id).await.unwrap(),
        b"# Notes\n\nEdited line."
    );
    // The same bytes uploaded again are not mistaken for the edited item.
    let again = e
        .files
        .upload(
            &ctx,
            e.upload(
                "notes.md",
                b"# Notes\n\nOriginal line.\n".to_vec(),
                Placement::Company,
            ),
        )
        .await
        .unwrap();
    assert!(!again.duplicate);

    // CSV is a table; plain text is Markdown; the rest is not editable.
    let csv = e
        .put_extracted(ann, "t.csv", b"a,b\n1,2\n".to_vec(), Placement::Personal)
        .await;
    assert_eq!(
        e.files.doc_state(&ctx, csv.id).await.unwrap().kind,
        Some(DocKind::Table)
    );
    let txt = e
        .put_extracted(ann, "t.txt", b"plain words".to_vec(), Placement::Personal)
        .await;
    assert_eq!(
        e.files.doc_state(&ctx, txt.id).await.unwrap().kind,
        Some(DocKind::Markdown)
    );
    for (name, bytes) in [
        ("p.pdf", fixture("sample.pdf")),
        ("i.png", b"\x89PNG\r\n\x1a\n0000".to_vec()),
        ("j.json", br#"{"a":1}"#.to_vec()),
    ] {
        let item = e.put_extracted(ann, name, bytes, Placement::Personal).await;
        let state = e.files.doc_state(&ctx, item.id).await.unwrap();
        assert!(!state.editable && state.kind.is_none(), "{name}");
        let r = save(&e, ann, item.id, "text", 1).await;
        assert!(matches!(r, Err(DocError::NotEditable)), "{name}: {r:?}");
        // A file never edited still lists its upload as version 1.
        assert_eq!(e.files.versions(&ctx, item.id).await.unwrap().len(), 1);
    }
    // Not read yet: refused for now (409 at the API), not as "never".
    let pending = e
        .put(ann, "later.md", b"words".to_vec(), Placement::Personal)
        .await;
    let r = save(&e, ann, pending.id, "x", 1).await;
    assert!(matches!(r, Err(DocError::NotReady)), "{r:?}");
}

#[tokio::test]
async fn versions_past_the_limit_are_dropped_oldest_first() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let files = e.files.clone().with_max_versions(3);
    let made = files
        .create_document(
            &ctx,
            new("v.md", DocKind::Markdown, "v1", Placement::Personal),
        )
        .await
        .unwrap();
    for n in 1..=4u32 {
        files
            .save_text(
                &ctx,
                made.item.id,
                format!("v{}", n + 1),
                n,
                None,
                ts(100 + n as i64),
            )
            .await
            .unwrap();
    }
    // Five versions were made; three are kept, with their numbers.
    let v = files.versions(&ctx, made.item.id).await.unwrap();
    assert_eq!(v.iter().map(|r| r.n).collect::<Vec<_>>(), [5, 4, 3]);
    assert_eq!(
        files.version(&ctx, made.item.id, 3).await.unwrap().text,
        "v3"
    );
    for gone in [1, 2] {
        assert!(matches!(
            files.version(&ctx, made.item.id, gone).await,
            Err(DocError::VersionGone)
        ));
    }
    assert!(matches!(
        files.version(&ctx, made.item.id, 6).await,
        Err(DocError::NoSuchVersion)
    ));
    // The dropped versions' text is gone from the vault, not just hidden.
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(names.iter().filter(|n| n.starts_with("ver:")).count(), 3);
    // The next save still takes the right base.
    assert!(
        files
            .save_text(&ctx, made.item.id, "v6".into(), 5, None, ts(120))
            .await
            .is_ok()
    );
    // The default keeps 200.
    assert_eq!(ko_files::DEFAULT_MAX_VERSIONS, 200);
}

#[tokio::test]
async fn erasing_the_item_erases_every_version() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let made = make(&e, ann, "zebra-one first", Placement::Company).await;
    let mut claims = Vec::new();
    claims.push(claim_from(&e, &made, &made.sources, "zebra-one fact").await);
    for (base, text) in [(1, "zebra-two second"), (2, "zebra-three third")] {
        let s = e
            .files
            .save_text(
                &ctx,
                made.id,
                text.to_owned(),
                base,
                Some(format!("note-{text}")),
                ts(60 + base as i64),
            )
            .await
            .unwrap();
        claims.push(claim_from(&e, &s.item, &s.new_sources, text).await);
    }
    let live = e.files.get(&ctx, made.id).await.unwrap();
    let live_sources = live.sources.clone();
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(names.iter().filter(|n| n.starts_with("ver:")).count(), 3);

    let erased = e.files.erase(&ctx, made.id, ts(200)).await.unwrap();
    assert!(erased.sources_erased >= 1);
    // Every version's secret is gone, none is readable, the item is a tombstone.
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert!(names.iter().all(|n| !n.starts_with("ver:")), "{names:?}");
    assert!(matches!(
        e.files.get(&ctx, made.id).await,
        Err(FilesError::UnknownItem(_))
    ));
    assert!(matches!(
        e.files.version(&ctx, made.id, 1).await,
        Err(DocError::Files(FilesError::UnknownItem(_)))
    ));
    for s in &live_sources {
        let rec = e
            .graph
            .open_source(&e.sys(), &Ref::main(), *s)
            .await
            .unwrap()
            .unwrap();
        assert!(matches!(rec.value.content, SourceContent::Shredded { .. }));
    }
    for c in claims {
        assert_eq!(status(&e, c).await, ClaimStatus::Retracted);
    }
    // Purge: the history holds none of the text, the notes or the name.
    let report = e.graph.purge_erased(&e.sys(), ts(300)).await.unwrap();
    let _ = report;
    let history = e.history_text().await;
    for needle in [
        "zebra-one",
        "zebra-two",
        "zebra-three",
        "plan.md",
        "note-zebra",
    ] {
        assert!(
            !history.contains(needle),
            "{needle} is still in the history"
        );
    }
    // The content index forgot it.
    let q = ko_files::FileQuery {
        text: Some("zebra".to_owned()),
        ..Default::default()
    };
    assert_eq!(e.files.search(&ctx, &q).await.unwrap().total, 0);
}

#[tokio::test]
async fn erasing_a_person_removes_their_authorship_and_notes_from_every_version() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = make(&e, ann, "base text", Placement::Company).await;
    let ctx = e.ctx(ann);
    // Bob is an admin so he may save; his note names a token to look for in history.
    let bob_admin = e.member_in("Bea", &[ROLE_ADMIN], &[]).await;
    let _ = bob;
    e.files
        .save_text(
            &e.ctx(bob_admin),
            item.id,
            "edited by bea".into(),
            1,
            Some("bea-wrote-this-note".into()),
            ts(60),
        )
        .await
        .unwrap();
    save(&e, ann, item.id, "edited by ann", 2).await.unwrap();
    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(v[1].author, Some(bob_admin));
    assert_eq!(v[1].note.as_deref(), Some("bea-wrote-this-note"));

    // Marked erased: reads hide the person's authorship and notes at once.
    e.graph
        .erase_person(&e.admin_ctx(), bob_admin, ts(100))
        .await
        .unwrap();
    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!((v[1].author, v[1].note.clone()), (None, None));
    assert_eq!(v[0].author, Some(ann), "other people keep theirs");
    let one = e.files.version(&ctx, item.id, 2).await.unwrap();
    assert_eq!((one.info.author, one.info.note), (None, None));
    // The text they wrote stays: it is the document's.
    assert_eq!(one.text, "edited by bea");

    // The stored record is rewritten under an erasure mark, and the purge reaches history.
    let commit = e
        .files
        .erase_person_authorship(&e.sys(), bob_admin, ts(101))
        .await
        .unwrap();
    assert!(commit.is_some());
    assert!(
        e.files
            .erase_person_authorship(&e.sys(), bob_admin, ts(102))
            .await
            .unwrap()
            .is_none()
    );
    e.graph.purge_erased(&e.sys(), ts(200)).await.unwrap();
    let history = e.history_text().await;
    assert!(!history.contains("bea-wrote-this-note"));
    let v = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!((v[1].author, v[1].note.clone()), (None, None));
    // Only someone who may erase can ask for it.
    assert!(
        e.files
            .erase_person_authorship(&e.ctx(ann), ann, ts(103))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn origin_is_checked_and_only_shown_to_readers_of_the_thread() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    // A private thread of Ann's with one turn in it.
    let sys = e.sys();
    let view = e.graph.view(&sys, &Ref::main()).await.unwrap();
    let private = view.scope_for(&ScopeKind::PersonPrivate(ann)).unwrap();
    let thread = NodeId::new();
    let turn = NodeId::new();
    let mut tx = e.graph.tx(&sys, &BranchName::main()).await.unwrap();
    for (id, ty, props) in [
        (thread, "Thread", json!({"title": "Plan chat"})),
        (turn, "Turn", json!({"thread": thread})),
    ] {
        let serde_json::Value::Object(map) = props else {
            unreachable!()
        };
        tx.put_node(Node {
            id,
            ty: TypeName::new(ty),
            props: map.into_iter().collect(),
            labels: LabelSet::empty(),
            scopes: std::collections::BTreeSet::from([private]),
        })
        .unwrap();
    }
    tx.commit_at(Cause::Human, "thread", vec![], ts(5))
        .await
        .unwrap();
    let origin = Origin {
        thread: ThreadId::from(thread),
        message: TurnId::from(turn),
    };

    // Bob cannot name Ann's thread; a turn of another thread does not match.
    let mut doc = new(
        "from-chat.md",
        DocKind::Markdown,
        "from a chat",
        Placement::Company,
    );
    doc.origin = Some(origin);
    let r = e.files.create_document(&e.ctx(bob), doc.clone()).await;
    assert!(matches!(r, Err(DocError::BadOrigin)), "{r:?}");
    let mut wrong = doc.clone();
    wrong.origin = Some(Origin {
        thread: ThreadId::from(thread),
        message: TurnId::from(NodeId::new()),
    });
    assert!(matches!(
        e.files.create_document(&e.ctx(ann), wrong).await,
        Err(DocError::BadOrigin)
    ));

    let made = e.files.create_document(&e.ctx(ann), doc).await.unwrap();
    // The document is the company's; the thread is not. Ann sees where it came from, Bob and the
    // admin (who cannot read her private thread) do not, though they read the document.
    let id = made.item.id;
    assert_eq!(
        e.files.doc_state(&e.ctx(ann), id).await.unwrap().origin,
        Some(origin)
    );
    for who in [bob, e.admin] {
        let state = e.files.doc_state(&e.ctx(who), id).await.unwrap();
        assert_eq!(
            state.origin, None,
            "the thread id is not given to people who cannot read it"
        );
    }
    // Saves keep it.
    save(&e, ann, id, "from a chat, edited", 1).await.unwrap();
    assert_eq!(
        e.files.doc_state(&e.ctx(ann), id).await.unwrap().origin,
        Some(origin)
    );
}

// ---------------------------------------------------------------- reads

/// Blobs that count how many secrets are read.
#[derive(Default)]
struct CountingBlobs {
    inner: MemoryBlobs,
    secret_reads: AtomicUsize,
}

#[async_trait]
impl Blobs for CountingBlobs {
    async fn put(&self, t: TenantId, name: &str, bytes: &[u8]) -> Result<(), VaultError> {
        self.inner.put(t, name, bytes).await
    }
    async fn get(&self, t: TenantId, name: &str) -> Result<Option<Vec<u8>>, VaultError> {
        if name.starts_with("secret/ver:") {
            self.secret_reads.fetch_add(1, Ordering::SeqCst);
        }
        self.inner.get(t, name).await
    }
    async fn delete(&self, t: TenantId, name: &str) -> Result<bool, VaultError> {
        self.inner.delete(t, name).await
    }
    async fn list(&self, t: TenantId, prefix: &str) -> Result<Vec<String>, VaultError> {
        self.inner.list(t, prefix).await
    }
}

#[tokio::test]
async fn the_versions_list_reads_no_version_text_and_its_cost_does_not_grow() {
    let blobs = Arc::new(CountingBlobs::default());
    let vault = Arc::new(Vault::new(
        Arc::new(ko_vault::LocalKms::generate()),
        blobs.clone(),
    ));
    let e = Env::on(Arc::new(ko_store::MemoryStore::new()), vault, None).await;
    let ann = e.member("Ann").await;
    let bea = e.member_in("Bea", &[ROLE_ADMIN], &[]).await;
    let ctx = e.ctx(ann);
    let item = make(&e, ann, "start", Placement::Company).await;
    save(&e, bea, item.id, "next", 1).await.unwrap();

    let before = blobs.secret_reads.swap(0, Ordering::SeqCst);
    let _ = before;
    let few = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(few.len(), 2);
    assert_eq!(
        blobs.secret_reads.load(Ordering::SeqCst),
        0,
        "no version text is read to list"
    );

    // Thirty more versions by the same two people: still no text read.
    let base = e.files.versions(&ctx, item.id).await.unwrap().len() as u32;
    for n in 0..30u32 {
        let who = if n % 2 == 0 { ann } else { bea };
        save(&e, who, item.id, &format!("text {n}"), base + n)
            .await
            .unwrap();
    }
    blobs.secret_reads.store(0, Ordering::SeqCst);
    let many = e.files.versions(&ctx, item.id).await.unwrap();
    assert_eq!(many.len(), 32);
    assert_eq!(blobs.secret_reads.load(Ordering::SeqCst), 0);
    // One version's text is one secret read.
    e.files.version(&ctx, item.id, 7).await.unwrap();
    assert_eq!(blobs.secret_reads.load(Ordering::SeqCst), 1);
    // Reading the item's exact text is one more.
    e.files.text(&ctx, item.id).await.unwrap();
    assert_eq!(blobs.secret_reads.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn the_default_keeps_two_hundred_versions() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let made = make(&e, ann, "v1", Placement::Personal).await;
    for n in 1..=204u32 {
        e.files
            .save_text(
                &ctx,
                made.id,
                format!("v{}", n + 1),
                n,
                None,
                ts(1000 + n as i64),
            )
            .await
            .unwrap();
    }
    // 205 versions were made; the 200 newest are kept, the five oldest are gone for good.
    let v = e.files.versions(&ctx, made.id).await.unwrap();
    assert_eq!(v.len(), 200);
    assert_eq!((v[0].n, v[199].n), (205, 6));
    assert_eq!(e.files.version(&ctx, made.id, 6).await.unwrap().text, "v6");
    for gone in 1..=5 {
        assert!(matches!(
            e.files.version(&ctx, made.id, gone).await,
            Err(DocError::VersionGone)
        ));
    }
    let names = e.vault.list_secrets(e.tenant).await.unwrap();
    assert_eq!(names.iter().filter(|n| n.starts_with("ver:")).count(), 200);
}
