//! Spec 0194: content search, and filters answered from the catalog instead of by reading every
//! file record.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_files::{
    Extraction, FileGroup, FilePage, FileQuery, FileSort, Files, ItemFilter, ItemId, Match,
    Placement, ReadState, SearchIn, TypeTerm,
};
use ko_graph::{Graph, ROLE_MEMBER};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use ko_vault::Vault;

fn q(text: &str, scope: SearchIn) -> FileQuery {
    FileQuery {
        text: Some(text.to_owned()),
        search_in: scope,
        ..FileQuery::default()
    }
}

fn names(p: &FilePage) -> Vec<String> {
    p.hits.iter().map(|h| h.item.title.clone()).collect()
}

fn found(p: &FilePage) -> BTreeSet<ItemId> {
    p.hits.iter().map(|h| h.item.id).collect()
}

const BUDGET: &[u8] =
    b"Quarterly review.\n\nThe zebrafish budget was approved for the sales team in March.\n";
const OTHER: &[u8] = b"Notes about lunch and the weather.\n";

// ---------------------------------------------------------------- content search

#[tokio::test]
async fn a_search_finds_names_and_content_and_says_which() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let by_text = e
        .put_extracted(ann, "minutes.txt", BUDGET.to_vec(), Placement::Company)
        .await;
    let by_name = e
        .put_extracted(
            ann,
            "zebrafish-plan.txt",
            OTHER.to_vec(),
            Placement::Company,
        )
        .await;
    let neither = e
        .put_extracted(
            ann,
            "lunch.txt",
            b"Lunch menu for Friday.".to_vec(),
            Placement::Company,
        )
        .await;
    let ctx = e.ctx(ann);

    let all = e
        .files
        .search(&ctx, &q("zebrafish", SearchIn::All))
        .await
        .unwrap();
    assert_eq!(all.total, 2);
    assert_eq!(found(&all), BTreeSet::from([by_text.id, by_name.id]));
    for h in &all.hits {
        match (&h.matched, h.item.id == by_text.id) {
            (Some(Match::Content { snippet }), true) => {
                assert!(
                    snippet.contains("zebrafish budget was approved"),
                    "{snippet}"
                );
                assert!(snippet.chars().count() <= 170);
            }
            (Some(Match::Name), false) => {}
            other => panic!("unexpected match {other:?}"),
        }
    }

    let name_only = e
        .files
        .search(&ctx, &q("zebrafish", SearchIn::Name))
        .await
        .unwrap();
    assert_eq!(found(&name_only), BTreeSet::from([by_name.id]));
    assert_eq!(name_only.hits[0].matched, Some(Match::Name));

    let content_only = e
        .files
        .search(&ctx, &q("zebrafish", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(found(&content_only), BTreeSet::from([by_text.id]));
    assert!(matches!(
        content_only.hits[0].matched,
        Some(Match::Content { .. })
    ));
    assert!(!found(&all).contains(&neither.id));

    // Every word must be there, whole, in any case; a part of a word is not a content hit.
    let both = e
        .files
        .search(&ctx, &q("BUDGET approved", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(found(&both), BTreeSet::from([by_text.id]));
    let one_missing = e
        .files
        .search(&ctx, &q("budget lunch", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(one_missing.total, 0);
    let part = e
        .files
        .search(&ctx, &q("zebra", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(part.total, 0);
    // ... but a part of a name is a name hit, as before.
    let part = e
        .files
        .search(&ctx, &q("zebra", SearchIn::All))
        .await
        .unwrap();
    assert_eq!(found(&part), BTreeSet::from([by_name.id]));

    // No text: no `matched`.
    let plain = e.files.search(&ctx, &FileQuery::default()).await.unwrap();
    assert_eq!(plain.total, 3);
    assert!(plain.hits.iter().all(|h| h.matched.is_none()));
    // A blank query is no query.
    let blank = e
        .files
        .search(&ctx, &q("   ", SearchIn::All))
        .await
        .unwrap();
    assert_eq!(blank.total, 3);
}

#[tokio::test]
async fn content_filters_and_sorts_like_any_other_search() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let mut ups = Vec::new();
    for (i, name) in ["c.txt", "a.txt", "b.txt"].iter().enumerate() {
        let mut up = e.upload(
            name,
            format!("the budget of file {name}").into_bytes(),
            Placement::Company,
        );
        up.now = ts(100 + i as i64);
        let item = e.files.upload(&e.ctx(ann), up).await.unwrap().item;
        e.files.extract(&e.sys(), item.id).await.unwrap();
        ups.push(item);
    }
    let ctx = e.ctx(ann);
    let mut query = q("budget", SearchIn::Content);
    query.sort = FileSort::Name;
    let page = e.files.search(&ctx, &query).await.unwrap();
    assert_eq!(names(&page), ["a.txt", "b.txt", "c.txt"]);
    query.sort = FileSort::Oldest;
    assert_eq!(
        names(&e.files.search(&ctx, &query).await.unwrap()),
        ["c.txt", "a.txt", "b.txt"]
    );
    // Paging a content search keeps the count and the order.
    query.sort = FileSort::Newest;
    query.limit = 2;
    let first = e.files.search(&ctx, &query).await.unwrap();
    assert_eq!((first.total, first.more), (3, true));
    assert_eq!(names(&first), ["b.txt", "a.txt"]);
    let last = first.hits.last().unwrap();
    query.after = Some(ko_files::FilePos::of(&last.item, FileSort::Newest));
    let second = e.files.search(&ctx, &query).await.unwrap();
    assert_eq!((second.total, second.more), (3, false));
    assert_eq!(names(&second), ["c.txt"]);
    // A filter narrows a content search too.
    let mut narrow = q("budget", SearchIn::Content);
    narrow.since = Some(ts(101));
    assert_eq!(e.files.search(&ctx, &narrow).await.unwrap().total, 2);
}

#[tokio::test]
async fn text_that_is_read_after_the_index_exists_is_found() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    // The index exists (a first content search) before the file does.
    assert_eq!(
        e.files
            .search(&ctx, &q("zebrafish", SearchIn::Content))
            .await
            .unwrap()
            .total,
        0
    );
    let item = e
        .put(ann, "later.txt", BUDGET.to_vec(), Placement::Company)
        .await;
    // Not read yet: nothing to find.
    assert_eq!(
        e.files
            .search(&ctx, &q("zebrafish", SearchIn::Content))
            .await
            .unwrap()
            .total,
        0
    );
    e.files.extract(&e.sys(), item.id).await.unwrap();
    let hit = e
        .files
        .search(&ctx, &q("zebrafish", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(found(&hit), BTreeSet::from([item.id]));
}

// ---------------------------------------------------------------- permissions

#[tokio::test]
async fn content_of_a_file_the_caller_cannot_read_is_never_found_or_shown() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let team = e.team("Sales").await;
    let carl = e.member_in("Carl", &[ROLE_MEMBER], &[team]).await;

    let personal = e
        .put_extracted(ann, "mine.txt", BUDGET.to_vec(), Placement::Personal)
        .await;
    let teamwide = e
        .put_extracted(carl, "sales.txt", BUDGET.to_vec(), Placement::Team(team))
        .await;
    // Under a label only the admin holds.
    let mut up = e.upload("secret.txt", BUDGET.to_vec(), Placement::Company);
    up.labels = labels(&["confidential"]);
    let secret = e.files.upload(&e.admin_ctx(), up).await.unwrap().item;
    e.files.extract(&e.sys(), secret.id).await.unwrap();
    let open = e
        .put_extracted(ann, "open.txt", BUDGET.to_vec(), Placement::Company)
        .await;

    let ask = |who: PersonId| {
        let files = e.files.clone();
        let ctx = e.ctx(who);
        async move {
            let page = files
                .search(&ctx, &q("zebrafish", SearchIn::All))
                .await
                .unwrap();
            // Whatever is in the answer, no snippet and no name of anything unreadable.
            let blob = format!("{:?}", page.hits);
            (found(&page), page.total, blob)
        }
    };
    // Ann: her own, the company's; not the team's, not the labelled one.
    let (a, total, _) = ask(ann).await;
    assert_eq!(a, BTreeSet::from([personal.id, open.id]));
    assert_eq!(total, 2);
    // Bob: only what the company shares.
    let (b, total, blob) = ask(bob).await;
    assert_eq!(b, BTreeSet::from([open.id]));
    assert_eq!(total, 1);
    for hidden in ["mine.txt", "sales.txt", "secret.txt"] {
        assert!(!blob.contains(hidden), "{hidden} leaked: {blob}");
    }
    // Carl is in the team: his own team file and the company's.
    let (c, _, _) = ask(carl).await;
    assert_eq!(c, BTreeSet::from([teamwide.id, open.id]));
    // The admin reads the team's and the labelled one, not Ann's private file.
    let (ad, _, _) = ask(e.admin).await;
    assert_eq!(ad, BTreeSet::from([teamwide.id, secret.id, open.id]));
    // Content-only and with filters: the same sets.
    let ctx = e.ctx(bob);
    let mut only = q("zebrafish", SearchIn::Content);
    only.types = vec![TypeTerm::Group(FileGroup::Documents)];
    let page = e.files.search(&ctx, &only).await.unwrap();
    assert_eq!(found(&page), BTreeSet::from([open.id]));
    assert_eq!(page.total, 1);
}

#[tokio::test]
async fn a_file_shared_or_relabelled_changes_who_finds_it() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let item = e
        .put_extracted(ann, "plan.txt", BUDGET.to_vec(), Placement::Personal)
        .await;
    let ask = |who: PersonId| {
        let files = e.files.clone();
        let ctx = e.ctx(who);
        async move {
            files
                .search(&ctx, &q("zebrafish", SearchIn::Content))
                .await
                .unwrap()
                .total
        }
    };
    assert_eq!((ask(ann).await, ask(bob).await), (1, 0));
    e.files
        .share(&e.ctx(ann), item.id, Placement::Company)
        .await
        .unwrap();
    assert_eq!((ask(ann).await, ask(bob).await), (1, 1));
    // Labelled again, under a label only the admin holds: Ann (the uploader) loses it too.
    e.files
        .relabel(&e.admin_ctx(), item.id, labels(&["confidential"]))
        .await
        .unwrap();
    assert_eq!((ask(ann).await, ask(bob).await), (0, 0));
    assert_eq!(ask(e.admin).await, 1);
}

// ---------------------------------------------------------------- erasure

#[tokio::test]
async fn erased_text_is_never_found_or_shown_and_leaves_the_index() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let keep = e
        .put_extracted(
            ann,
            "keep.txt",
            b"A kept file about the harbour crane.".to_vec(),
            Placement::Company,
        )
        .await;
    let gone = e
        .put_extracted(ann, "gone.txt", BUDGET.to_vec(), Placement::Company)
        .await;
    // Another process: its own catalog and content index over the same graph, built before the
    // erasure.
    let other = Files::new(e.graph.clone(), e.vault.clone());

    let tenant = e.tenant;
    for files in [&e.files, &other] {
        let page = files
            .search(&e.ctx(bob), &q("zebrafish", SearchIn::Content))
            .await
            .unwrap();
        assert_eq!(found(&page), BTreeSet::from([gone.id]));
        assert_eq!(files.indexed_content_docs(tenant).await.unwrap(), 2);
    }

    e.files.erase(&e.ctx(ann), gone.id, ts(500)).await.unwrap();

    // This process forgot at once; the other at its next search.
    assert_eq!(e.files.indexed_content_docs(tenant).await.unwrap(), 1);
    for files in [&e.files, &other] {
        for who in [ann, bob, e.admin] {
            for scope in [SearchIn::Content, SearchIn::All] {
                let page = files
                    .search(&e.ctx(who), &q("zebrafish", scope))
                    .await
                    .unwrap();
                assert_eq!(page.total, 0);
                assert!(page.hits.is_empty());
                let page = files.search(&e.ctx(who), &q("gone", scope)).await.unwrap();
                assert_eq!(page.total, 0, "the name is gone too");
            }
        }
        assert_eq!(files.indexed_content_docs(tenant).await.unwrap(), 1);
        let list = files
            .search(&e.ctx(ann), &FileQuery::default())
            .await
            .unwrap();
        assert_eq!(found(&list), BTreeSet::from([keep.id]));
        assert_eq!(list.total, 1);
    }
    // What is left still works.
    let page = e
        .files
        .search(&e.ctx(bob), &q("harbour", SearchIn::Content))
        .await
        .unwrap();
    assert_eq!(found(&page), BTreeSet::from([keep.id]));
}

#[tokio::test]
async fn another_process_catches_up_on_an_erasure_before_it_answers() {
    // The catalog and index of a process that has not caught up yet must not show an erased
    // file: the record is read again through the caller's view and is a tombstone there.
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let gone = e
        .put_extracted(ann, "gone.txt", BUDGET.to_vec(), Placement::Company)
        .await;
    let other = Files::new(e.graph.clone(), e.vault.clone());
    let ctx = e.ctx(ann);
    assert_eq!(
        other
            .search(&ctx, &q("zebrafish", SearchIn::All))
            .await
            .unwrap()
            .total,
        1
    );
    e.files.erase(&ctx, gone.id, ts(500)).await.unwrap();
    // `other` catches up inside `search`, so it is not stale for the caller...
    assert_eq!(
        other
            .search(&ctx, &q("zebrafish", SearchIn::All))
            .await
            .unwrap()
            .total,
        0
    );
    // ... and the text is not in any commit's plaintext either way.
    assert!(!e.history_text().await.contains("zebrafish"));
}

// ---------------------------------------------------------------- filters from the catalog

#[tokio::test]
async fn every_filter_and_order_agrees_with_the_listing() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let bob = e.member("Bob").await;
    let team = e.team("Sales").await;
    let carl = e.member_in("Carl", &[ROLE_MEMBER], &[team]).await;
    // A mix: types, equal names, equal sizes, equal times, owners, placements.
    let spec: &[(&str, &[u8], PersonId, Placement, i64)] = &[
        ("a.txt", b"same size one", ann, Placement::Company, 10),
        ("A.txt", b"same size two", bob, Placement::Company, 10),
        ("b.md", b"# heading", ann, Placement::Company, 20),
        ("c.csv", b"x,y\n1,2\n", carl, Placement::Team(team), 30),
        ("d.txt", b"private note", ann, Placement::Personal, 40),
        ("e.txt", b"another private", bob, Placement::Personal, 50),
        ("a.txt", b"same name newer", carl, Placement::Company, 60),
    ];
    for (name, bytes, who, at, t) in spec {
        let mut up = e.upload(name, bytes.to_vec(), *at);
        up.now = ts(*t);
        let item = e.files.upload(&e.ctx(*who), up).await.unwrap().item;
        // The last one stays unread (still being read).
        if *t != 60 {
            e.files.extract(&e.sys(), item.id).await.unwrap();
        }
    }
    let mut queries: Vec<FileQuery> = Vec::new();
    for sort in [
        FileSort::Newest,
        FileSort::Oldest,
        FileSort::Name,
        FileSort::Size,
    ] {
        let base = FileQuery {
            sort,
            ..FileQuery::default()
        };
        queries.push(base.clone());
        queries.push(FileQuery {
            uploader: Some(ann),
            ..base.clone()
        });
        queries.push(FileQuery {
            not_uploader: Some(ann),
            ..base.clone()
        });
        queries.push(FileQuery {
            placement: Some(ko_files::PlacementKind::Company),
            ..base.clone()
        });
        queries.push(FileQuery {
            types: vec![TypeTerm::Group(FileGroup::Documents)],
            ..base.clone()
        });
        queries.push(FileQuery {
            types: vec![
                TypeTerm::Group(FileGroup::Spreadsheets),
                TypeTerm::Prefix("text/markdown".to_owned()),
            ],
            ..base.clone()
        });
        queries.push(FileQuery {
            since: Some(ts(20)),
            until: Some(ts(60)),
            ..base.clone()
        });
        queries.push(FileQuery {
            status: Some(ReadState::Done),
            ..base.clone()
        });
        queries.push(FileQuery {
            status: Some(ReadState::Waiting),
            ..base.clone()
        });
        queries.push(q("a.", SearchIn::Name));
    }
    for who in [ann, bob, carl, e.admin] {
        let ctx = e.ctx(who);
        let readable = e.files.list(&ctx, &ItemFilter::default()).await.unwrap();
        for query in &queries {
            // Whole answer.
            let all = e
                .files
                .search(
                    &ctx,
                    &FileQuery {
                        limit: 100,
                        ..query.clone()
                    },
                )
                .await
                .unwrap();
            // The old way: filter the listing in memory.
            let mut want: Vec<&ko_files::Item> = readable
                .iter()
                .filter(|i| query.uploader.is_none_or(|u| u == i.uploader))
                .filter(|i| query.not_uploader.is_none_or(|u| u != i.uploader))
                .filter(|i| query.placement.is_none_or(|p| p == i.placement.kind()))
                .filter(|i| {
                    query.types.is_empty()
                        || query.types.iter().any(|t| match t {
                            TypeTerm::Group(g) => ko_files::file_group(&i.mime, &i.title) == *g,
                            TypeTerm::Prefix(p) => i.mime.starts_with(p.as_str()),
                        })
                })
                .filter(|i| query.since.is_none_or(|t| i.uploaded_at >= t))
                .filter(|i| query.until.is_none_or(|t| i.uploaded_at < t))
                .filter(|i| {
                    query
                        .status
                        .is_none_or(|s| ReadState::of(&i.extraction) == Some(s))
                })
                .filter(|i| {
                    query
                        .text
                        .as_ref()
                        .is_none_or(|t| i.title.to_lowercase().contains(&t.to_lowercase()))
                })
                .collect();
            want.sort_by(|a, b| {
                ko_files::FilePos::of(a, query.sort)
                    .cmp_by(&ko_files::FilePos::of(b, query.sort), query.sort)
            });
            let want_ids: Vec<ItemId> = want.iter().map(|i| i.id).collect();
            let got_ids: Vec<ItemId> = all.hits.iter().map(|h| h.item.id).collect();
            assert_eq!(got_ids, want_ids, "{who} {query:?}");
            assert_eq!(all.total, want_ids.len());
            // Page by page through the same order: no repeat, no gap, `total` constant.
            let mut seen = Vec::new();
            let mut after = None;
            loop {
                let page = e
                    .files
                    .search(
                        &ctx,
                        &FileQuery {
                            limit: 2,
                            after: after.clone(),
                            ..query.clone()
                        },
                    )
                    .await
                    .unwrap();
                assert_eq!(page.total, want_ids.len());
                seen.extend(page.hits.iter().map(|h| h.item.id));
                match (page.more, page.hits.last()) {
                    (true, Some(last)) => {
                        after = Some(ko_files::FilePos::of(&last.item, query.sort));
                    }
                    _ => break,
                }
            }
            assert_eq!(seen, want_ids, "paged: {who} {query:?}");
        }
    }
}

#[tokio::test]
async fn extraction_state_changes_reach_the_catalog() {
    let e = Env::new().await;
    let ann = e.member("Ann").await;
    let ctx = e.ctx(ann);
    let item = e
        .put(ann, "x.txt", b"words here".to_vec(), Placement::Company)
        .await;
    let waiting = FileQuery {
        status: Some(ReadState::Waiting),
        ..FileQuery::default()
    };
    let done = FileQuery {
        status: Some(ReadState::Done),
        ..FileQuery::default()
    };
    assert_eq!(e.files.search(&ctx, &waiting).await.unwrap().total, 1);
    assert_eq!(e.files.search(&ctx, &done).await.unwrap().total, 0);
    let out = e.files.extract(&e.sys(), item.id).await.unwrap();
    assert!(matches!(out.item.extraction, Extraction::Done { .. }));
    assert_eq!(e.files.search(&ctx, &waiting).await.unwrap().total, 0);
    assert_eq!(e.files.search(&ctx, &done).await.unwrap().total, 1);
}

// ---------------------------------------------------------------- reads

/// A store that counts the node records it hands out, by how they are asked for.
#[derive(Default)]
struct Counting {
    inner: MemoryStore,
    /// Records returned by `get_node` and `get_nodes`.
    point_reads: AtomicUsize,
    /// Records returned by `nodes_by_type` of `FileItem`.
    file_listing_rows: AtomicUsize,
    /// Calls of `nodes_by_type` for `FileItem`.
    file_listings: AtomicUsize,
}

impl Counting {
    /// (records read one by one or by id, records listed from the whole `FileItem` type,
    /// listings of it) since the last call.
    fn take(&self) -> (usize, usize, usize) {
        (
            self.point_reads.swap(0, Ordering::SeqCst),
            self.file_listing_rows.swap(0, Ordering::SeqCst),
            self.file_listings.swap(0, Ordering::SeqCst),
        )
    }
}

#[async_trait]
impl Store for Counting {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.inner.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.inner.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.inner.branches(c).await
    }
    async fn create_branch(
        &self,
        c: &TenantCtx,
        n: &BranchName,
        f: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.inner.create_branch(c, n, f).await
    }
    async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
        self.inner.delete_branch(c, n).await
    }
    async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.inner.resolve(c, at).await
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.inner.commit(c, b, h, ch, m).await
    }
    async fn merge(
        &self,
        c: &TenantCtx,
        s: &BranchName,
        t: &BranchName,
        r: &[MergeResolution],
        m: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.inner.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.inner.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.inner.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let n = self.inner.get_node(c, at, id).await?;
        self.point_reads
            .fetch_add(usize::from(n.is_some()), Ordering::SeqCst);
        Ok(n)
    }
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        let nodes = self.inner.get_nodes(c, at, ids).await?;
        self.point_reads
            .fetch_add(nodes.iter().flatten().count(), Ordering::SeqCst);
        Ok(nodes)
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.inner.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let nodes = self.inner.nodes_by_type(c, at, ty).await?;
        if ty.as_str() == "FileItem" {
            self.file_listings.fetch_add(1, Ordering::SeqCst);
            self.file_listing_rows
                .fetch_add(nodes.len(), Ordering::SeqCst);
        }
        Ok(nodes)
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.inner.edges_to(c, at, n, ty).await
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

const BIG: usize = 5_000;
/// Records `Graph::view` reads for the caller itself (their person node, roles).
const VIEW_READS: usize = 4;

/// One tenant with `BIG` file records written in a few commits (as the upload would, one node
/// each), over a store that counts reads.
async fn big_tenant() -> (
    Arc<Counting>,
    Files,
    TenantId,
    PersonId,
    PersonId,
    Vec<ItemId>,
) {
    let store = Arc::new(Counting::default());
    let vault = Arc::new(Vault::in_memory());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault((*vault).clone());
    let tenant = TenantId::new();
    let admin = person("Ada");
    let admin_id = admin.id;
    graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let ann = person("Ann");
    let ann_id = ann.id;
    graph
        .add_person(
            &ctx_for(tenant, Actor::Person(admin_id)),
            ann,
            &[ROLE_MEMBER],
            &[],
        )
        .await
        .unwrap();
    let files = Files::new(graph.clone(), vault);
    let sys = ctx_for(tenant, Actor::System);
    let company = graph
        .view(&sys, &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::Tenant)
        .unwrap();
    let mut ids = Vec::new();
    let types = [
        ("text/plain", "txt"),
        ("application/pdf", "pdf"),
        ("text/csv", "csv"),
        ("image/png", "png"),
    ];
    let mut head = store.resolve(&sys, &Ref::main()).await.unwrap();
    for chunk in 0..(BIG / 500) {
        let mut cs = ChangeSet::new();
        for k in 0..500 {
            let n = chunk * 500 + k;
            let id = ItemId::new();
            ids.push(id);
            let (mime, ext) = types[n % types.len()];
            let when = DateTime::from_timestamp(1_700_000_000 + n as i64, 0).unwrap();
            let uploader = if n % 2 == 0 { ann_id } else { admin_id };
            let body = serde_json::json!({
                "name": format!("file-{n:05}.{ext}"),
                "mime": mime,
                "size": 100 + (n % 97) as u64,
                "uploader": uploader,
                "placement": serde_json::to_value(Placement::Company).unwrap(),
                "extraction": serde_json::to_value(Extraction::Pending).unwrap(),
                "document": DocumentId::new(),
                "sources": [],
                "uploaded_at": when,
            });
            let serde_json::Value::Object(map) = body else {
                unreachable!()
            };
            cs.put_node(Node {
                id: id.into(),
                ty: TypeName::new("FileItem"),
                props: map.into_iter().collect(),
                labels: LabelSet::empty(),
                scopes: BTreeSet::from([company]),
            });
        }
        let c = store
            .commit(
                &sys,
                &BranchName::main(),
                Some(&head),
                cs,
                CommitMeta {
                    actor: Actor::System,
                    cause: Cause::Human,
                    message: "bulk".into(),
                    derived_from: vec![],
                    at: DateTime::from_timestamp(1_700_000_000, 0).unwrap(),
                },
            )
            .await
            .unwrap();
        head = c.id;
    }
    store.take();
    (store, files, tenant, ann_id, admin_id, ids)
}

#[tokio::test]
async fn a_page_of_50_out_of_5000_reads_50_records() {
    let (store, files, tenant, ann, _admin, _ids) = big_tenant().await;
    let ctx = ctx_for(tenant, Actor::Person(ann));

    // The old way, for scale: the whole type is read to answer one page.
    let listed = files.list(&ctx, &ItemFilter::default()).await.unwrap();
    assert_eq!(listed.len(), BIG);
    let (_, rows, listings) = store.take();
    assert_eq!((rows, listings), (BIG, 1), "Files::list reads every record");

    // The first search builds the catalog: one listing of the type, once per process.
    let first = files.search(&ctx, &FileQuery::default()).await.unwrap();
    assert_eq!((first.hits.len(), first.total, first.more), (50, BIG, true));
    let (point, rows, listings) = store.take();
    assert_eq!((rows, listings), (BIG, 1), "built once");
    // The 50 of the page, by id, and the few records the caller's view itself reads (the
    // person and their roles): a constant, not a function of the number of files.
    assert!((50..=VIEW_READS + 50).contains(&point), "read {point}");

    // From then on a page reads its own 50 records and lists nothing, for any filter or order.
    let mut asks = vec![
        FileQuery::default(),
        FileQuery {
            sort: FileSort::Name,
            ..FileQuery::default()
        },
        FileQuery {
            sort: FileSort::Size,
            types: vec![TypeTerm::Group(FileGroup::Pdf)],
            ..FileQuery::default()
        },
        FileQuery {
            status: Some(ReadState::Waiting),
            since: DateTime::from_timestamp(1_700_000_000 + 1_000, 0),
            sort: FileSort::Oldest,
            ..FileQuery::default()
        },
        FileQuery {
            text: Some("file-0042".to_owned()),
            search_in: SearchIn::Name,
            ..FileQuery::default()
        },
    ];
    // A later page through a cursor.
    asks.push(FileQuery {
        after: Some(ko_files::FilePos::of(
            &first.hits[49].item,
            FileSort::Newest,
        )),
        ..FileQuery::default()
    });
    for query in &asks {
        let page = files.search(&ctx, query).await.unwrap();
        let (point, rows, listings) = store.take();
        assert_eq!((rows, listings), (0, 0), "{query:?} listed the type");
        assert!(
            (page.hits.len()..=page.hits.len() + VIEW_READS).contains(&point),
            "{query:?} read {point} records for {} on the page",
            page.hits.len()
        );
    }

    // A content search builds the content index from the files' text (here none has any: they
    // are all still being read) and still reads only the page.
    let page = files
        .search(
            &ctx,
            &FileQuery {
                text: Some("nothing".to_owned()),
                search_in: SearchIn::Content,
                ..FileQuery::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.total, 0);
    let (_, rows, listings) = store.take();
    assert_eq!((rows, listings), (0, 0));
}

#[tokio::test]
async fn a_new_file_costs_the_next_search_one_record_not_a_relisting() {
    let (store, files, tenant, ann, _admin, _ids) = big_tenant().await;
    let ctx = ctx_for(tenant, Actor::Person(ann));
    files.search(&ctx, &FileQuery::default()).await.unwrap();
    store.take();

    let mut up = ko_files::Upload {
        name: "fresh.txt".to_owned(),
        declared_mime: None,
        bytes: b"fresh bytes".to_vec(),
        placement: Placement::Company,
        labels: LabelSet::empty(),
        now: DateTime::from_timestamp(1_800_000_000, 0).unwrap(),
    };
    up.now = DateTime::from_timestamp(1_800_000_000, 0).unwrap();
    // `upload` itself looks for duplicates by listing the type; that is not what is measured.
    let fresh = files.upload(&ctx, up).await.unwrap().item;
    store.take();

    let page = files.search(&ctx, &FileQuery::default()).await.unwrap();
    assert_eq!(page.total, BIG + 1);
    assert_eq!(page.hits[0].item.id, fresh.id, "newest first");
    let (point, rows, listings) = store.take();
    assert_eq!((rows, listings), (0, 0));
    // The changed records to catch up on (the item; its document is not a file record), the 50
    // of the page and the view's own reads.
    assert!(point <= 50 + 1 + VIEW_READS, "read {point} records");
}
