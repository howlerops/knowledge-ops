#![allow(clippy::unwrap_used)]
//! Spec 0211: documents listed by the answer they came from, and the document fields of every
//! row of a search, answered from the catalog without a read per row.

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_files::{
    DocKind, FileQuery, Files, ItemId, NewDocument, Origin, Placement, PlacementKind, ThreadId,
    TurnId,
};
use ko_graph::{Graph, ROLE_MEMBER};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use ko_vault::Vault;
use serde_json::json;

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
    /// Calls of `get_node` and `get_nodes`.
    point_calls: AtomicUsize,
}

impl Counting {
    /// (records read one by one or by id, calls that read them, listings of the whole
    /// `FileItem` type) since the last call.
    fn take(&self) -> (usize, usize, usize) {
        self.file_listing_rows.swap(0, Ordering::SeqCst);
        (
            self.point_reads.swap(0, Ordering::SeqCst),
            self.point_calls.swap(0, Ordering::SeqCst),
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
        self.point_calls.fetch_add(1, Ordering::SeqCst);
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
        self.point_calls.fetch_add(1, Ordering::SeqCst);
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

/// Records `Graph::view` reads for the caller itself (their person node, roles).
const VIEW_READS: usize = 4;

struct World {
    store: Arc<Counting>,
    graph: Graph,
    files: Files,
    tenant: TenantId,
    ann: PersonId,
    bob: PersonId,
    /// Ann's private thread and one turn of it; a company-wide thread and one turn of it.
    private: Origin,
    shared: Origin,
}

async fn thread(graph: &Graph, tenant: TenantId, scope: ScopeId, at: i64) -> Origin {
    let sys = ctx_for(tenant, Actor::System);
    let thread = NodeId::new();
    let turn = NodeId::new();
    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    for (id, ty, props) in [
        (thread, "Thread", json!({ "title": "A chat" })),
        (turn, "Turn", json!({ "thread": thread })),
    ] {
        let serde_json::Value::Object(map) = props else {
            unreachable!()
        };
        tx.put_node(Node {
            id,
            ty: TypeName::new(ty),
            props: map.into_iter().collect(),
            labels: LabelSet::empty(),
            scopes: BTreeSet::from([scope]),
        })
        .unwrap();
    }
    tx.commit_at(Cause::Human, "thread", vec![], ts(at))
        .await
        .unwrap();
    Origin {
        thread: ThreadId::from(thread),
        message: TurnId::from(turn),
    }
}

async fn world() -> World {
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
    let admin_ctx = ctx_for(tenant, Actor::Person(admin_id));
    graph.bootstrap(&admin_ctx, admin).await.unwrap();
    let mut ids = Vec::new();
    for name in ["Ann", "Bob"] {
        let p = person(name);
        ids.push(p.id);
        graph
            .add_person(&admin_ctx, p, &[ROLE_MEMBER], &[])
            .await
            .unwrap();
    }
    let sys = ctx_for(tenant, Actor::System);
    let view = graph.view(&sys, &Ref::main()).await.unwrap();
    let private = view.scope_for(&ScopeKind::PersonPrivate(ids[0])).unwrap();
    let company = view.scope_for(&ScopeKind::Tenant).unwrap();
    let private = thread(&graph, tenant, private, 1).await;
    let shared = thread(&graph, tenant, company, 2).await;
    World {
        files: Files::new(graph.clone(), vault),
        store,
        graph,
        tenant,
        ann: ids[0],
        bob: ids[1],
        private,
        shared,
    }
}

impl World {
    fn ctx(&self, p: PersonId) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(p))
    }

    async fn make(
        &self,
        who: PersonId,
        name: &str,
        origin: Option<Origin>,
        placement: Placement,
        n: i64,
    ) -> ItemId {
        self.files
            .create_document(
                &self.ctx(who),
                NewDocument {
                    name: name.to_owned(),
                    kind: DocKind::Markdown,
                    text: format!("text of {name}"),
                    placement,
                    labels: LabelSet::empty(),
                    note: None,
                    origin,
                    now: ts(10 + n),
                },
            )
            .await
            .unwrap()
            .item
            .id
    }
}

fn of_thread(o: &Origin) -> FileQuery {
    FileQuery {
        origin_thread: Some(o.thread),
        ..FileQuery::default()
    }
}

#[tokio::test]
async fn documents_are_found_by_the_thread_they_came_from_and_carry_their_fields() {
    let w = world().await;
    let (ann, bob) = (w.ann, w.bob);
    let a1 = w
        .make(ann, "a1.md", Some(w.shared), Placement::Company, 1)
        .await;
    let a2 = w
        .make(ann, "a2.md", Some(w.shared), Placement::Personal, 2)
        .await;
    let b1 = w
        .make(bob, "b1.md", Some(w.shared), Placement::Company, 3)
        .await;
    let none = w.make(ann, "plain.md", None, Placement::Company, 4).await;
    // Saved twice: the row says version 3.
    for (base, text) in [(1, "two"), (2, "three")] {
        w.files
            .save_text(&w.ctx(ann), a1, text.to_owned(), base, None, ts(50))
            .await
            .unwrap();
    }

    let page = w
        .files
        .search(&w.ctx(ann), &of_thread(&w.shared))
        .await
        .unwrap();
    let got: BTreeSet<ItemId> = page.hits.iter().map(|h| h.item.id).collect();
    assert_eq!(got, BTreeSet::from([a1, a2, b1]), "{none:?} is not from it");
    assert_eq!(page.total, 3);
    for h in &page.hits {
        assert_eq!(h.doc.origin, Some(w.shared));
        assert_eq!(h.doc.kind, Some(DocKind::Markdown));
        assert_eq!(h.doc.version, if h.item.id == a1 { 3 } else { 1 });
        // Ann saves her own documents, not Bob's.
        assert_eq!(h.doc.editable, h.item.id != b1);
    }

    // Bob reads the company's two, not Ann's personal one, and may only edit his own.
    let page = w
        .files
        .search(&w.ctx(bob), &of_thread(&w.shared))
        .await
        .unwrap();
    let got: BTreeSet<ItemId> = page.hits.iter().map(|h| h.item.id).collect();
    assert_eq!(got, BTreeSet::from([a1, b1]));
    assert_eq!(page.total, 2);
    assert!(
        page.hits
            .iter()
            .all(|h| h.doc.editable == (h.item.id == b1))
    );

    // It combines with the other filters and with paging.
    let mine = FileQuery {
        origin_thread: Some(w.shared.thread),
        uploader: Some(ann),
        placement: Some(PlacementKind::Company),
        ..FileQuery::default()
    };
    let page = w.files.search(&w.ctx(ann), &mine).await.unwrap();
    assert_eq!(
        page.hits.iter().map(|h| h.item.id).collect::<Vec<_>>(),
        [a1]
    );
    let first = FileQuery {
        limit: 2,
        ..of_thread(&w.shared)
    };
    let one = w.files.search(&w.ctx(ann), &first).await.unwrap();
    assert_eq!((one.hits.len(), one.total, one.more), (2, 3, true));
    let rest = FileQuery {
        after: Some(ko_files::FilePos::of(
            &one.hits[1].item,
            ko_files::FileSort::Newest,
        )),
        ..of_thread(&w.shared)
    };
    let two = w.files.search(&w.ctx(ann), &rest).await.unwrap();
    assert_eq!((two.hits.len(), two.more), (1, false));

    // Rows of an ordinary listing carry the same fields, and none for a thread nothing came
    // from.
    let all = w
        .files
        .search(&w.ctx(ann), &FileQuery::default())
        .await
        .unwrap();
    let plain = all.hits.iter().find(|h| h.item.id == none).unwrap();
    assert_eq!((plain.doc.origin, plain.doc.version), (None, 1));
    let unknown = Origin {
        thread: ThreadId::from(NodeId::new()),
        message: w.shared.message,
    };
    let page = w
        .files
        .search(&w.ctx(ann), &of_thread(&unknown))
        .await
        .unwrap();
    assert_eq!((page.hits.len(), page.total, page.more), (0, 0, false));
}

#[tokio::test]
async fn a_caller_who_cannot_read_the_thread_gets_nothing_the_same_as_for_no_documents() {
    let w = world().await;
    let (ann, bob) = (w.ann, w.bob);
    // Ann's document from her private thread is the company's, so Bob reads it, but not where
    // it came from.
    let made = w
        .make(
            ann,
            "from-private.md",
            Some(w.private),
            Placement::Company,
            1,
        )
        .await;
    let page = w
        .files
        .search(&w.ctx(ann), &of_thread(&w.private))
        .await
        .unwrap();
    assert_eq!(
        page.hits.iter().map(|h| h.item.id).collect::<Vec<_>>(),
        [made]
    );
    assert_eq!(page.hits[0].doc.origin, Some(w.private));

    let asked = w
        .files
        .search(&w.ctx(bob), &of_thread(&w.private))
        .await
        .unwrap();
    let nothing = w
        .files
        .search(
            &w.ctx(bob),
            &of_thread(&Origin {
                thread: ThreadId::from(NodeId::new()),
                message: w.private.message,
            }),
        )
        .await
        .unwrap();
    assert_eq!(
        (asked.hits.len(), asked.total, asked.more),
        (nothing.hits.len(), nothing.total, nothing.more)
    );
    assert_eq!(asked.total, 0);
    // In the plain list Bob reads the document, with no origin (the thread id is not his).
    let all = w
        .files
        .search(&w.ctx(bob), &FileQuery::default())
        .await
        .unwrap();
    let row = all.hits.iter().find(|h| h.item.id == made).unwrap();
    assert_eq!(row.doc.origin, None);
    assert!(!row.doc.editable);
    // The admin cannot read her private thread either.
    let admin = w
        .files
        .search(&w.ctx(w_admin(&w).await), &of_thread(&w.private))
        .await
        .unwrap();
    assert_eq!(admin.total, 0);
}

async fn w_admin(w: &World) -> PersonId {
    use ko_kernel::Person;
    let sys = ctx_for(w.tenant, Actor::System);
    let view = w.graph.view(&sys, &Ref::main()).await.unwrap();
    view.records::<Person>()
        .await
        .unwrap()
        .into_iter()
        .find(|p| p.value.display_name == "Ada")
        .unwrap()
        .value
        .id
}

#[tokio::test]
async fn a_page_with_origins_costs_one_read_call_however_many_rows() {
    let w = world().await;
    let ann = w.ann;
    let third = {
        let sys = ctx_for(w.tenant, Actor::System);
        let view = w.graph.view(&sys, &Ref::main()).await.unwrap();
        let company = view.scope_for(&ScopeKind::Tenant).unwrap();
        thread(&w.graph, w.tenant, company, 3).await
    };
    let origins = [w.shared, third, w.private];
    for n in 0..60 {
        w.make(
            ann,
            &format!("d{n:02}.md"),
            Some(origins[n as usize % 3]),
            Placement::Company,
            n,
        )
        .await;
    }
    // The first search builds the catalog.
    w.files
        .search(&w.ctx(ann), &FileQuery::default())
        .await
        .unwrap();
    w.store.take();

    let mut calls = Vec::new();
    for limit in [3usize, 12, 60] {
        let q = FileQuery {
            limit,
            ..FileQuery::default()
        };
        let page = w.files.search(&w.ctx(ann), &q).await.unwrap();
        assert_eq!(page.hits.len(), limit);
        assert!(page.hits.iter().all(|h| h.doc.origin.is_some()));
        let (records, call_count, listings) = w.store.take();
        assert_eq!(listings, 0, "nothing is listed");
        // The rows, the (at most three) threads, and the caller's own reads.
        assert!(
            records <= limit + 3 + VIEW_READS,
            "{limit} rows read {records} records"
        );
        calls.push(call_count);
    }
    assert_eq!(
        calls[0], calls[2],
        "the number of read calls does not grow with the rows: {calls:?}"
    );

    // One thread asked for: its page, the thread once, and the view's own reads.
    let page = w
        .files
        .search(&w.ctx(ann), &of_thread(&third))
        .await
        .unwrap();
    assert_eq!(page.total, 20);
    let (records, _, listings) = w.store.take();
    assert_eq!(listings, 0);
    assert!(records <= 20 + 1 + VIEW_READS, "read {records} records");

    // An unreadable thread costs one read of it, and no document is read at all.
    let bob = w.bob;
    w.store.take();
    let page = w
        .files
        .search(&w.ctx(bob), &of_thread(&w.private))
        .await
        .unwrap();
    assert_eq!(page.total, 0);
    let (records, _, listings) = w.store.take();
    assert_eq!(listings, 0);
    assert!(records <= VIEW_READS, "read {records} records");
}
