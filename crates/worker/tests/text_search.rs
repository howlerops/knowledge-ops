#![allow(clippy::unwrap_used)]
//! Search through the text index (spec 0143): the seam over `ko_index`, kept current by this
//! process's commits and by another's, rebuilt when empty, per tenant and per permission, and
//! forgotten from in a purge.

mod common;

use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::*;
use ko_graph::{Graph, ROLE_MEMBER};
use ko_index::{IndexError, TantivyTextIndex, TextDoc, TextIndex};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store};
use ko_worker::{Job, JobQueue, TextIndexing, Worker};

/// A text index that counts how often a tenant's index was dropped (a rebuild drops it once).
struct Counting {
    inner: TantivyTextIndex,
    clears: AtomicUsize,
}

#[async_trait]
impl TextIndex for Counting {
    async fn upsert(&self, t: TenantId, d: Vec<TextDoc>) -> Result<(), IndexError> {
        self.inner.upsert(t, d).await
    }
    async fn remove(&self, t: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        self.inner.remove(t, ids).await
    }
    async fn search(
        &self,
        t: TenantId,
        q: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, IndexError> {
        self.inner.search(t, q, types, limit).await
    }
    async fn commit(&self, t: TenantId) -> Result<Option<CommitId>, IndexError> {
        self.inner.commit(t).await
    }
    async fn set_commit(&self, t: TenantId, at: CommitId) -> Result<(), IndexError> {
        self.inner.set_commit(t, at).await
    }
    async fn purge(&self, t: TenantId, ids: &[NodeId]) -> Result<(), IndexError> {
        self.inner.purge(t, ids).await
    }
    async fn clear(&self, t: TenantId) -> Result<(), IndexError> {
        self.clears.fetch_add(1, Ordering::SeqCst);
        self.inner.clear(t).await
    }
    async fn len(&self, t: TenantId) -> Result<usize, IndexError> {
        self.inner.len(t).await
    }
}

fn counting() -> Arc<Counting> {
    Arc::new(Counting {
        inner: TantivyTextIndex::in_memory(),
        clears: AtomicUsize::new(0),
    })
}

fn authorizer() -> Arc<Authorizer> {
    Arc::new(Authorizer::new(PolicySet::default_policies()))
}

/// A graph over `store` that searches through `index`.
fn graph_over(store: &Arc<MemoryStore>, index: Arc<dyn TextIndex>) -> Graph {
    let store: Arc<dyn Store> = store.clone();
    Graph::new(store.clone(), authorizer())
        .with_text_search(Arc::new(TextIndexing::new(store, index)))
}

fn ctx(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

async fn bootstrap(graph: &Graph) -> (TenantId, PersonId) {
    let tenant = TenantId::new();
    let admin = admin_person("Ada");
    let id = admin.id;
    graph
        .bootstrap(&ctx(tenant, Actor::Person(id)), admin)
        .await
        .unwrap();
    (tenant, id)
}

async fn put_doc(
    graph: &Graph,
    tenant: TenantId,
    admin: PersonId,
    title: &str,
    labels: &[&str],
) -> NodeId {
    let mut props = BTreeMap::new();
    props.insert("title".to_owned(), serde_json::json!(title));
    let node = Node {
        id: NodeId::new(),
        ty: TypeName::new("Doc"),
        props,
        labels: LabelSet::from_labels(labels.iter().map(|l| Label::new(l).unwrap())),
        scopes: Default::default(),
    };
    let id = node.id;
    let c = ctx(tenant, Actor::Person(admin));
    let mut tx = graph.tx(&c, &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    tx.commit_at(Cause::Human, "doc", Vec::new(), ts())
        .await
        .unwrap();
    id
}

async fn found(graph: &Graph, tenant: TenantId, who: PersonId, q: &str) -> Vec<NodeId> {
    let v = graph
        .view(&ctx(tenant, Actor::Person(who)), &Ref::main())
        .await
        .unwrap();
    v.search(q, None, 20)
        .await
        .unwrap()
        .into_iter()
        .map(|(n, _)| n.id)
        .collect()
}

#[tokio::test]
async fn a_commit_by_this_process_is_searchable_at_once() {
    let store = Arc::new(MemoryStore::new());
    let index = counting();
    let dyn_store: Arc<dyn Store> = store.clone();
    let indexing = Arc::new(TextIndexing::new(dyn_store, index.clone()));
    let graph = Graph::new(store.clone(), authorizer()).with_text_search(indexing.clone());
    let (tenant, admin) = bootstrap(&graph).await;
    // The first search builds the index; later commits are caught up in the background
    // (spec 0146), and a search sees them whether or not that has finished.
    assert!(found(&graph, tenant, admin, "anything").await.is_empty());
    let clears = index.clears.load(Ordering::SeqCst);
    let id = put_doc(&graph, tenant, admin, "quokkaphant roams", &[]).await;
    let head = store
        .resolve(&ctx(tenant, Actor::System), &Ref::main())
        .await
        .unwrap();
    // Not applied by the commit call any more (spec 0146); once the background catch-up has
    // settled the index is at the head with no search yet.
    indexing.settle().await;
    assert_eq!(index.commit(tenant).await.unwrap(), Some(head));
    assert_eq!(found(&graph, tenant, admin, "quokkaphant").await, vec![id]);
    assert_eq!(index.clears.load(Ordering::SeqCst), clears, "no rebuild");
}

#[tokio::test]
async fn a_commit_by_another_process_is_found_by_the_next_search() {
    let store = Arc::new(MemoryStore::new());
    let mine = counting();
    let theirs = counting();
    let a = graph_over(&store, mine.clone());
    let b = graph_over(&store, theirs);
    let (tenant, admin) = bootstrap(&a).await;
    assert!(found(&a, tenant, admin, "anything").await.is_empty());
    let clears = mine.clears.load(Ordering::SeqCst);
    // Committed through the second graph: the first one's index is not told.
    let id = put_doc(&b, tenant, admin, "marmoset migrates", &[]).await;
    let head = store
        .resolve(&ctx(tenant, Actor::System), &Ref::main())
        .await
        .unwrap();
    assert_ne!(mine.commit(tenant).await.unwrap(), Some(head.clone()));
    assert_eq!(found(&a, tenant, admin, "marmoset").await, vec![id]);
    assert_eq!(mine.commit(tenant).await.unwrap(), Some(head));
    assert_eq!(
        mine.clears.load(Ordering::SeqCst),
        clears,
        "caught up, not rebuilt"
    );
}

#[tokio::test]
async fn an_empty_index_is_rebuilt_once_under_concurrent_searches() {
    let store = Arc::new(MemoryStore::new());
    // The data exists before any index does.
    let plain = Graph::new(store.clone(), authorizer());
    let (tenant, admin) = bootstrap(&plain).await;
    let id = put_doc(&plain, tenant, admin, "pangolin pauses", &[]).await;

    let index = counting();
    let graph = graph_over(&store, index.clone());
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let graph = graph.clone();
        tasks.push(tokio::spawn(async move {
            found(&graph, tenant, admin, "pangolin").await
        }));
    }
    for t in tasks {
        assert_eq!(t.await.unwrap(), vec![id]);
    }
    assert_eq!(index.clears.load(Ordering::SeqCst), 1, "built once");
}

#[tokio::test]
async fn permissions_and_tenants_are_kept_with_the_index_on() {
    let store = Arc::new(MemoryStore::new());
    let graph = graph_over(&store, counting());
    let (t1, admin1) = bootstrap(&graph).await;
    let (t2, admin2) = bootstrap(&graph).await;
    let open1 = put_doc(&graph, t1, admin1, "ocelot open", &[]).await;
    let secret1 = put_doc(&graph, t1, admin1, "ocelot secret", &["confidential"]).await;
    let open2 = put_doc(&graph, t2, admin2, "ocelot other tenant", &[]).await;

    // A member of tenant 1 reads the open node, not the confidential one.
    let mia = person_in(&graph, t1, admin1).await;
    let mine = found(&graph, t1, mia, "ocelot").await;
    assert_eq!(mine, vec![open1]);
    // The admin of tenant 1 reads both and nothing of tenant 2; the other way round too.
    let mut all = found(&graph, t1, admin1, "ocelot").await;
    all.sort();
    let mut want = vec![open1, secret1];
    want.sort();
    assert_eq!(all, want);
    assert_eq!(found(&graph, t2, admin2, "ocelot").await, vec![open2]);
}

async fn person_in(graph: &Graph, tenant: TenantId, admin: PersonId) -> PersonId {
    let p = admin_person("Mia");
    let id = p.id;
    graph
        .add_person(&ctx(tenant, Actor::Person(admin)), p, &[ROLE_MEMBER], &[])
        .await
        .unwrap();
    id
}

fn bytes_of(dir: &Path) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            out.extend(bytes_of(&p));
        } else {
            out.push((p.display().to_string(), std::fs::read(&p).unwrap()));
        }
    }
    out
}

/// Whether any segment's term dictionary in the tenant's index directory has `term`.
fn in_dictionary(dir: &Path, term: &str) -> bool {
    let index = tantivy::Index::open_in_dir(dir).unwrap();
    let f = index.schema().get_field("text").unwrap();
    let searcher = index.reader().unwrap().searcher();
    searcher.segment_readers().iter().any(|s| {
        s.inverted_index(f)
            .unwrap()
            .terms()
            .get(term.as_bytes())
            .unwrap()
            .is_some()
    })
}

#[tokio::test]
async fn an_erased_word_is_not_found_and_not_on_disk_after_the_purge() {
    const WORD: &str = "xylophonic";
    let dir = tempfile::tempdir().unwrap();
    let index = Arc::new(TantivyTextIndex::open(dir.path()).unwrap());
    let e = env_with(Setup {
        text: Some(index.clone()),
        ..Setup::default()
    });
    let t = e.tenant("acme-co").await;
    let ingest = |text: String| {
        let e = &e;
        let t = &t;
        async move {
            let src = t.source(&text, None).await;
            e.script_ok(extraction(vec![acme_claim("note", &text, &text, 1)]));
            e.queue
                .enqueue(Job::Ingest {
                    tenant: t.id(),
                    sources: vec![src],
                    cause: Cause::Human,
                })
                .await
                .unwrap();
            Worker::new(e.rt.clone()).run_until_idle(ts()).await;
            assert!(
                e.queue.dead().await.is_empty(),
                "{:?}",
                e.queue.dead().await
            );
            src
        }
    };
    let src = ingest(format!("Acme pays net 30 {WORD}")).await;
    ingest("Acme renews with a marmot".to_owned()).await;

    let search = |q: &'static str| {
        let t = &t;
        async move {
            let v = t.graph().view(&t.admin_ctx(), &Ref::main()).await.unwrap();
            v.search(q, None, 20).await.unwrap().len()
        }
    };
    assert!(search(WORD).await >= 1, "indexed before the erasure");
    let tdir = dir.path().join(t.id().to_string());
    assert!(
        in_dictionary(&tdir, WORD),
        "the check is meaningful: the word is in the term dictionary before the purge"
    );

    t.rt.erase_source(&t.admin_ctx(), src, ts()).await.unwrap();
    Worker::new(e.rt.clone()).run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );

    assert_eq!(search(WORD).await, 0);
    assert!(!in_dictionary(&tdir, WORD), "term dictionary");
    for (name, bytes) in bytes_of(&tdir) {
        assert!(
            !bytes.windows(WORD.len()).any(|w| w == WORD.as_bytes()),
            "{WORD} still in {name}"
        );
    }
    // The index still works for what stays.
    assert_eq!(search("marmot").await, 1);
}
