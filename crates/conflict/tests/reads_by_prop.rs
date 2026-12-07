//! Spec 0131: detection and the sweep read the claims and conflicts they need (by property or by
//! id), not every claim and conflict of the tenant. Counted, not timed.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::{candidates_of, reply, ts};
use ko_conflict::{ConflictEngine, DetectConfig};
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::MockChat;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use serde_json::json;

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
        self.note("diff".into());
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
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!("nodes_by_prop {} {key}", ty.as_str()));
        self.inner.nodes_by_prop(c, at, ty, key, value).await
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

struct Run {
    detect: Vec<String>,
    sweep: Vec<String>,
    conflicts: usize,
}

/// A tenant with `filler` unrelated claims (each about its own subject) and `filler` unrelated
/// closed conflicts, then Acme with one claim; detects a second, contradicting Acme claim, then sweeps.
async fn run(filler: usize, named: bool) -> Run {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let ctx = TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin_id));
    graph.bootstrap(&ctx, admin).await.unwrap();
    let sys = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    let main = BranchName::main();

    let doc = |title: Option<&str>| {
        let mut props = BTreeMap::new();
        if let Some(t) = title {
            props.insert("title".to_owned(), json!(t));
        }
        Node {
            id: NodeId::new(),
            ty: TypeName::new("Doc"),
            props,
            labels: LabelSet::empty(),
            scopes: Default::default(),
        }
    };
    let claim = |subject: NodeId, predicate: &str, value: &str, statement: &str| Claim {
        id: ClaimId::new(),
        subject,
        predicate: predicate.into(),
        object: ClaimObject::Value(json!(value)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: ts(),
    };
    let source = Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "seed".into(),
            language: "en".into(),
        },
        author: None,
        captured_at: ts(),
    };

    let acme = doc(named.then_some("Acme Corp"));
    let acme_id = acme.id;
    let mut tx = graph.tx(&admin_ctx(tenant, admin_id), &main).await.unwrap();
    tx.put_node(acme).unwrap();
    let src = tx.add_source(Record::new(source)).unwrap();
    for i in 0..filler {
        let d = doc(Some(&format!("Other {i}")));
        let did = d.id;
        tx.put_node(d).unwrap();
        let c = tx
            .assert_claim(
                claim(
                    did,
                    "colour",
                    "red",
                    &format!("gadget {} is red", letters(i)),
                ),
                &[src],
                None,
                &[],
            )
            .unwrap();
        // Closed conflicts only: the sweep goes over the OPEN conflicts by design, so their
        // number (not the tenant's size) is what its cost grows with.
        let open = false;
        tx.put(Record::new(Conflict {
            id: ConflictId::new(),
            claims: vec![c],
            status: if open {
                ConflictStatus::Open
            } else if i % 2 == 0 {
                ConflictStatus::Resolved
            } else {
                ConflictStatus::Dismissed
            },
            owner: None,
            summary: format!("filler {i}"),
            resolution: None,
            opened_at: ts(),
        }))
        .unwrap();
    }
    let old = tx
        .assert_claim(
            claim(acme_id, "terms", "net 30", "Acme pays net 30"),
            &[src],
            None,
            &[],
        )
        .unwrap();
    let new = tx
        .assert_claim(
            claim(acme_id, "terms", "net 60", "Acme pays net 60"),
            &[src],
            None,
            &[],
        )
        .unwrap();
    tx.commit_at(Cause::Human, "seed", vec![src], ts())
        .await
        .unwrap();
    let _ = old;

    let model = MockChat::new().with_handler(|req| {
        let results: Vec<_> = candidates_of(req)
            .into_iter()
            .filter(|(_, text)| text.contains("net 30"))
            .map(|(i, _)| json!({"index": i, "relation": "contradicts", "explanation": "x"}))
            .collect();
        Ok(reply(json!({ "results": results })))
    });
    let engine = ConflictEngine::new(graph.clone(), Arc::new(model), DetectConfig::default());

    store.take();
    let found = engine.detect(&sys, &main, &[new], ts()).await.unwrap();
    let detect = store.take();
    engine.sweep(&sys, &main, ts()).await.unwrap();
    let sweep = store.take();
    Run {
        detect,
        sweep,
        conflicts: found.conflicts.len(),
    }
}

/// `i` spelled with letters, so a filler statement never shares a token with the Acme ones.
fn letters(mut i: usize) -> String {
    let mut out = String::new();
    loop {
        out.push((b'a' + (i % 26) as u8) as char);
        i /= 26;
        if i == 0 {
            return out;
        }
    }
}

fn admin_ctx(tenant: TenantId, admin: PersonId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(admin))
}

fn shape(calls: &[String]) -> Vec<&str> {
    calls
        .iter()
        .map(|c| c.split(' ').next().unwrap_or(""))
        .collect()
}

fn listings(calls: &[String]) -> Vec<&String> {
    calls
        .iter()
        .filter(|c| c.starts_with("nodes_by_type") || c.starts_with("diff"))
        .collect()
}

#[tokio::test]
async fn calls_do_not_grow_with_the_tenant() {
    for named in [false, true] {
        let small = run(10, named).await;
        let large = run(2000, named).await;
        assert_eq!(small.conflicts, 1);
        assert_eq!(large.conflicts, 1);
        assert_eq!(
            small.detect.len(),
            large.detect.len(),
            "detect, named={named}"
        );
        assert_eq!(shape(&small.detect), shape(&large.detect));
        assert_eq!(shape(&small.sweep), shape(&large.sweep));
        assert_eq!(small.sweep.len(), large.sweep.len());
        for r in [&small, &large] {
            // No conflict listing, no diff; the sweep lists nothing at all.
            assert!(listings(&r.sweep).is_empty(), "{:?}", r.sweep);
            let d = listings(&r.detect);
            if named {
                // The one step left: statements naming the subject are matched by text.
                assert_eq!(d, vec!["nodes_by_type Claim"], "{:?}", r.detect);
            } else {
                assert!(d.is_empty(), "{:?}", r.detect);
            }
            assert!(
                r.detect
                    .iter()
                    .any(|c| c.starts_with("nodes_by_prop Claim subject"))
            );
            assert!(
                r.detect
                    .iter()
                    .any(|c| c.starts_with("nodes_by_prop Conflict claims"))
            );
            assert!(
                r.sweep
                    .iter()
                    .any(|c| c.starts_with("nodes_by_prop Conflict status"))
            );
        }
    }
}

/// The stored JSON the reads query by (pinned: nodes written before this change have it too).
#[test]
fn stored_shape_is_what_the_reads_query() {
    let subject = NodeId::new();
    let claim = Claim {
        id: ClaimId::new(),
        subject,
        predicate: "terms".into(),
        object: ClaimObject::Value(json!("net 30")),
        statement: "Acme pays net 30".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: ts(),
    };
    let node = Record::new(claim.clone()).to_node().unwrap();
    assert_eq!(node.props["subject"], json!(subject.to_string()));

    let conflict = Conflict {
        id: ConflictId::new(),
        claims: vec![claim.id, ClaimId::new()],
        status: ConflictStatus::InReview,
        owner: None,
        summary: String::new(),
        resolution: None,
        opened_at: ts(),
    };
    let node = Record::new(conflict.clone()).to_node().unwrap();
    assert_eq!(node.props["status"], json!("in_review"));
    assert_eq!(
        node.props["claims"][0],
        json!(claim.id.to_string()),
        "claims is an array of id strings, matched by element"
    );
}
