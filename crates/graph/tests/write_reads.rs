//! Spec 0123: a write transaction reads only the sources it uses. Counted, not timed.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, GraphError};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};

/// A `MemoryStore` that logs every read as text: the call and what it asked for.
#[derive(Default)]
struct Logging {
    inner: MemoryStore,
    log: Mutex<Vec<String>>,
}

impl Logging {
    fn note(&self, s: String) {
        self.log.lock().unwrap().push(s);
    }
    fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

#[async_trait]
impl Store for Logging {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.inner.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.note("graph_exists".into());
        self.inner.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.note("branches".into());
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
        self.note("resolve".into());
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
        self.note("commit".into());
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
        self.note("get_commit".into());
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.note("log".into());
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
        self.note(format!("get_node {id}"));
        self.inner.get_node(c, at, id).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.note("get_edge".into());
        self.inner.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!("nodes_by_type {}", ty.as_str()));
        self.inner.nodes_by_type(c, at, ty).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.note("edges_from".into());
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.note("edges_to".into());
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
        self.note("search_text".into());
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

fn logged() -> (Arc<Logging>, Graph) {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    (store, graph)
}

fn source(text: &str) -> Source {
    Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: text.into(),
            language: "en".into(),
        },
        author: None,
        captured_at: ts(),
    }
}

fn claim(subject: NodeId, confidential: bool) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "owns".into(),
        object: ClaimObject::Value(serde_json::json!(1)),
        statement: "x owns y".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential,
        asserted_at: ts(),
    }
}

struct World {
    store: Arc<Logging>,
    e: Env,
    subject: NodeId,
    /// Labels `hr`, tenant scope.
    s1: SourceId,
    /// Label `legal`, team scope.
    s2: SourceId,
    team_scope: ScopeId,
}

/// A tenant with `filler` extra sources and two known sources with different labels and scopes.
async fn world(filler: usize) -> World {
    let (store, graph) = logged();
    let e = bootstrap_on(&graph).await;
    let sys = e.system_ctx();
    let main = BranchName::main();
    let subject = e.put_doc(&sys, &main, "subject", &[], &[]).await;
    let mut tx = graph.tx(&sys, &main).await.unwrap();
    let team_scope = tx
        .ensure_scope(ScopeKind::Team(TeamId::new()), "team")
        .unwrap();
    for i in 0..filler {
        tx.add_source(Record::new(source(&format!("filler {i}"))))
            .unwrap();
    }
    let s1 = tx
        .add_source(
            Record::new(source("one"))
                .with_labels(LabelSet::from_labels([Label::new("hr").unwrap()]))
                .with_scope(e.boot.tenant_scope),
        )
        .unwrap();
    let s2 = tx
        .add_source(
            Record::new(source("two"))
                .with_labels(LabelSet::from_labels([Label::new("legal").unwrap()]))
                .with_scope(team_scope),
        )
        .unwrap();
    tx.commit_at(Cause::Human, "seed", vec![], ts())
        .await
        .unwrap();
    World {
        store,
        e,
        subject,
        s1,
        s2,
        team_scope,
    }
}

/// Starts a transaction at the current head once, so the commit's scope table is cached and the
/// calls counted afterwards are those of the transaction under test.
async fn warm(w: &World) {
    w.e.graph
        .tx(&w.e.system_ctx(), &BranchName::main())
        .await
        .unwrap();
}

fn no_listing(calls: &[String]) {
    assert!(
        calls.iter().all(|c| !c.starts_with("nodes_by_type")),
        "no whole-type listing: {calls:?}"
    );
}

/// Normalises ids out of a call log so logs of two graphs compare.
fn shape(calls: &[String]) -> Vec<&str> {
    calls
        .iter()
        .map(|c| c.split(' ').next().unwrap_or(""))
        .collect()
}

async fn cite_existing(w: &World) -> Vec<String> {
    warm(w).await;
    w.store.take();
    let mut tx =
        w.e.graph
            .tx(&w.e.system_ctx(), &BranchName::main())
            .await
            .unwrap();
    tx.assert_claim(claim(w.subject, false), &[w.s1], None, &[])
        .unwrap();
    tx.commit_at(Cause::Human, "c", vec![w.s1], ts())
        .await
        .unwrap();
    w.store.take()
}

async fn add_and_cite(w: &World) -> Vec<String> {
    warm(w).await;
    w.store.take();
    let mut tx =
        w.e.graph
            .tx(&w.e.system_ctx(), &BranchName::main())
            .await
            .unwrap();
    let s = tx.add_source(Record::new(source("new"))).unwrap();
    tx.assert_claim(claim(w.subject, false), &[s], None, &[])
        .unwrap();
    tx.commit_at(Cause::Human, "c", vec![s], ts())
        .await
        .unwrap();
    w.store.take()
}

async fn put_only(w: &World) -> Vec<String> {
    warm(w).await;
    w.store.take();
    let mut tx =
        w.e.graph
            .tx(&w.e.system_ctx(), &BranchName::main())
            .await
            .unwrap();
    tx.put_node(doc("d", &[], &[])).unwrap();
    tx.commit_at(Cause::Human, "d", vec![], ts()).await.unwrap();
    w.store.take()
}

#[tokio::test]
async fn store_calls_do_not_depend_on_the_number_of_sources() {
    let small = world(10).await;
    let large = world(2_000).await;

    let (a, b) = (cite_existing(&small).await, cite_existing(&large).await);
    no_listing(&a);
    no_listing(&b);
    assert_eq!(shape(&a), shape(&b));
    // The cited source is read by id, once.
    let reads = |calls: &[String], id: SourceId| {
        let want = format!("get_node {}", NodeId::from(id));
        calls.iter().filter(|c| **c == want).count()
    };
    assert_eq!(reads(&a, small.s1), 1);
    assert_eq!(reads(&b, large.s1), 1);

    let (a, b) = (add_and_cite(&small).await, add_and_cite(&large).await);
    no_listing(&a);
    no_listing(&b);
    assert_eq!(shape(&a), shape(&b));

    let (a, b) = (put_only(&small).await, put_only(&large).await);
    no_listing(&a);
    no_listing(&b);
    assert_eq!(shape(&a), shape(&b));
}

#[tokio::test]
async fn a_source_added_in_the_transaction_is_not_read_and_one_cited_twice_is_read_once() {
    let w = world(3).await;
    warm(&w).await;
    w.store.take();
    let mut tx =
        w.e.graph
            .tx(&w.e.system_ctx(), &BranchName::main())
            .await
            .unwrap();
    let added = tx.add_source(Record::new(source("new"))).unwrap();
    for _ in 0..3 {
        tx.assert_claim(claim(w.subject, false), &[added, w.s2], None, &[])
            .unwrap();
    }
    tx.commit_at(Cause::Human, "c", vec![added], ts())
        .await
        .unwrap();
    let calls = w.store.take();
    let count = |id: SourceId| {
        let want = format!("get_node {}", NodeId::from(id));
        calls.iter().filter(|c| **c == want).count()
    };
    assert_eq!(count(added), 0);
    assert_eq!(count(w.s2), 1);
}

#[tokio::test]
async fn a_claim_citing_two_existing_sources_gets_their_labels_and_scopes() {
    let w = world(5).await;
    let sys = w.e.system_ctx();
    let main = BranchName::main();
    let mut tx = w.e.graph.tx(&sys, &main).await.unwrap();
    // Scopes empty: the union of the sources' scopes.
    let c1 = tx
        .assert_claim(claim(w.subject, false), &[w.s1, w.s2], Some(w.e.admin), &[])
        .unwrap();
    // Explicit scopes win; labels still come from the source, plus confidential.
    let c2 = tx
        .assert_claim(claim(w.subject, true), &[w.s1], None, &[w.team_scope])
        .unwrap();
    assert!(!tx.is_empty());
    tx.commit_at(Cause::Human, "claims", vec![w.s1, w.s2], ts())
        .await
        .unwrap();

    let v = w.e.graph.view(&sys, &main_ref()).await.unwrap();
    let r1 = v.record::<Claim>(c1.into()).await.unwrap().unwrap();
    let labels: Vec<&str> = r1.labels.iter().map(|l| l.as_str()).collect();
    assert_eq!(labels, ["hr", "legal"]);
    assert_eq!(
        r1.scopes,
        [w.e.boot.tenant_scope, w.team_scope].into_iter().collect()
    );
    let r2 = v.record::<Claim>(c2.into()).await.unwrap().unwrap();
    let labels: Vec<&str> = r2.labels.iter().map(|l| l.as_str()).collect();
    assert_eq!(labels, ["confidential", "hr"]);
    assert_eq!(r2.scopes, [w.team_scope].into_iter().collect());

    let out = v.out(c1.into(), None).await.unwrap();
    let count = |ty: &str, to: NodeId| {
        out.iter()
            .filter(|(edge, n)| edge.ty.as_str() == ty && n.id == to)
            .count()
    };
    assert_eq!(count(DERIVED_FROM, w.s1.into()), 1);
    assert_eq!(count(DERIVED_FROM, w.s2.into()), 1);
    assert_eq!(count(ASSERTED_BY, w.e.admin.into()), 1);
    assert_eq!(count(ABOUT, w.subject), 1);
    assert_eq!(count(IN_SCOPE, w.e.boot.tenant_scope.into()), 1);
    assert_eq!(count(IN_SCOPE, w.team_scope.into()), 1);
}

#[tokio::test]
async fn an_unknown_source_is_refused_at_commit_and_nothing_is_committed() {
    let w = world(2).await;
    let sys = w.e.system_ctx();
    let head = w.store.resolve(&sys, &Ref::main()).await.unwrap();
    let ghost = SourceId::new();
    let mut tx = w.e.graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.assert_claim(claim(w.subject, false), &[w.s1, ghost], None, &[])
        .unwrap();
    let err = tx
        .commit_at(Cause::Human, "c", vec![], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownSource(s) if s == ghost));
    assert_eq!(w.store.resolve(&sys, &Ref::main()).await.unwrap(), head);

    // A node of another type under that id is not a source either.
    let mut tx = w.e.graph.tx(&sys, &BranchName::main()).await.unwrap();
    let not_source: SourceId = w.subject.into();
    tx.assert_claim(claim(w.subject, false), &[not_source], None, &[])
        .unwrap();
    let err = tx
        .commit_at(Cause::Human, "c", vec![], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownSource(s) if s == not_source));
    assert_eq!(w.store.resolve(&sys, &Ref::main()).await.unwrap(), head);
}

#[tokio::test]
async fn a_source_added_after_the_transaction_started_is_unknown_to_it() {
    let w = world(2).await;
    let sys = w.e.system_ctx();
    let main = BranchName::main();
    let mut late = w.e.graph.tx(&sys, &main).await.unwrap();

    let mut other = w.e.graph.tx(&sys, &main).await.unwrap();
    let newer = other.add_source(Record::new(source("later"))).unwrap();
    other
        .commit_at(Cause::Human, "later", vec![], ts())
        .await
        .unwrap();

    late.assert_claim(claim(w.subject, false), &[newer], None, &[])
        .unwrap();
    let err = late
        .commit_at(Cause::Human, "c", vec![], ts())
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownSource(s) if s == newer));
}

#[tokio::test]
async fn an_unknown_explicit_scope_is_still_refused_at_assert_time() {
    let w = world(1).await;
    let mut tx =
        w.e.graph
            .tx(&w.e.system_ctx(), &BranchName::main())
            .await
            .unwrap();
    let bad = ScopeId::new();
    let err = tx
        .assert_claim(claim(w.subject, false), &[w.s1], None, &[bad])
        .unwrap_err();
    assert!(matches!(err, GraphError::UnknownScope(s) if s == bad));
    assert!(tx.is_empty());
}
