//! Spec 0132: the belief path makes the same store calls on a small tenant as on a large one,
//! and lists no growing type. Counted, not timed.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, TimeZone, Utc};
use ko_belief::{BeliefConfig, BeliefEngine};
use ko_graph::Graph;
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};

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

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap()
}

/// A tenant with one claim of interest (a source, a supporter, a contradicting claim and a
/// resolved conflict) and `filler` unrelated claims, conflicts and sources. Returns the claim
/// and the calls made (as text) by `evidence_for`, `recompute`, `affected_by` and
/// `learn_from_resolution` on it, plus the result of recompute.
async fn run(filler: usize) -> (Vec<String>, Vec<String>, Vec<String>, Vec<String>, f64) {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let region = Region::new("us-east");
    graph
        .bootstrap(
            &TenantCtx::new(tenant, region.clone(), Actor::Person(admin_id)),
            admin,
        )
        .await
        .unwrap();
    let sys = TenantCtx::new(tenant, region, Actor::System);

    let mk_claim = |subject: NodeId, belief: f64| Claim {
        id: ClaimId::new(),
        subject,
        predicate: "owns".into(),
        object: ClaimObject::Value(serde_json::json!(1)),
        statement: "x owns y".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::new(belief),
        asserted_at: now(),
        confidential: false,
    };
    let mk_source = || Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "t".to_owned(),
            language: "en".to_owned(),
        },
        author: Some(admin_id),
        captured_at: now(),
    };
    let mk_conflict = |claims: Vec<ClaimId>, winner: Option<ClaimId>| Conflict {
        id: ConflictId::new(),
        claims,
        status: ConflictStatus::Resolved,
        owner: None,
        summary: "s".to_owned(),
        resolution: Some(Resolution {
            winner,
            note: "n".to_owned(),
            resolved_by: admin_id,
            at: now(),
        }),
        opened_at: now(),
    };

    let subject = NodeId::new();
    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put_node(Node {
        id: subject,
        ty: TypeName::new("Thing"),
        props: Props::new(),
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    })
    .unwrap();
    let main = mk_claim(subject, 0.0);
    let other = mk_claim(subject, 1.0);
    let sup = mk_claim(subject, 2.0);
    for (c, s) in [(&main, mk_source()), (&other, mk_source())] {
        tx.put(Record::new(c.clone())).unwrap();
        tx.put(Record::new(s.clone())).unwrap();
        tx.link(DERIVED_FROM, c.id.into(), s.id.into());
    }
    tx.put(Record::new(sup.clone())).unwrap();
    tx.link(SUPPORTS, sup.id.into(), main.id.into());
    let conflict = mk_conflict(vec![main.id, other.id], Some(main.id));
    tx.put(Record::new(conflict.clone())).unwrap();
    for _ in 0..filler {
        let a = mk_claim(subject, 0.5);
        let b = mk_claim(subject, 0.5);
        tx.put(Record::new(a.clone())).unwrap();
        tx.put(Record::new(b.clone())).unwrap();
        tx.put(Record::new(mk_source())).unwrap();
        tx.put(Record::new(mk_conflict(vec![a.id, b.id], Some(a.id))))
            .unwrap();
    }
    tx.commit_at(Cause::Human, "seed", Vec::new(), now())
        .await
        .unwrap();
    // A small later commit (a new claim supporting `main`): affected_by reads this commit's
    // changes, which do not grow with the tenant.
    let late = mk_claim(subject, 0.5);
    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put(Record::new(late.clone())).unwrap();
    tx.link(SUPPORTS, late.id.into(), main.id.into());
    let commit = tx
        .commit_at(Cause::Human, "late", Vec::new(), now())
        .await
        .unwrap();

    let engine = BeliefEngine::new(graph.clone(), BeliefConfig::default());
    let main_ref = BranchName::main();
    store.take();
    let ev = engine
        .evidence_for(&sys, &Ref::main(), main.id)
        .await
        .unwrap();
    assert_eq!(ev.resolution, Some(ko_belief::ResolutionOutcome::Won));
    let evidence = store.take();
    let rec = engine
        .recompute(&sys, &main_ref, &[main.id, other.id], now())
        .await
        .unwrap();
    let belief = rec
        .scores
        .iter()
        .map(|(_, s)| s.belief.value())
        .sum::<f64>();
    let recompute = store.take();
    engine.affected_by(&sys, &commit).await.unwrap();
    let affected = store.take();
    engine
        .learn_from_resolution(&sys, &main_ref, conflict.id, now())
        .await
        .unwrap();
    let learn = store.take();
    (evidence, recompute, affected, learn, belief)
}

/// Replaces every id in a call with its shape so runs with different ids compare.
fn shape(calls: &[String]) -> Vec<String> {
    calls
        .iter()
        .map(|c| c.split(' ').take(3).collect::<Vec<_>>().join(" "))
        .map(|c| {
            if c.starts_with("get_node") {
                "get_node".into()
            } else {
                c
            }
        })
        .collect()
}

#[tokio::test]
async fn belief_reads_do_not_grow_with_the_tenant() {
    let (e10, r10, a10, l10, b10) = run(10).await;
    let (e2k, r2k, a2k, l2k, b2k) = run(2000).await;
    assert_eq!(shape(&e10), shape(&e2k), "evidence_for");
    assert_eq!(shape(&r10), shape(&r2k), "recompute");
    assert_eq!(shape(&a10), shape(&a2k), "affected_by");
    assert_eq!(shape(&l10), shape(&l2k), "learn_from_resolution");
    // Same belief whatever else is stored.
    assert_eq!(b10.to_bits(), b2k.to_bits());
    for calls in [&e2k, &r2k, &a2k, &l2k] {
        for c in calls {
            assert!(
                // The ontology (its size is the schema's, not the records') is read by type.
                (!c.starts_with("nodes_by_type") || c.starts_with("nodes_by_type Ontology"))
                    && !c.starts_with("diff")
                    && c != "search_text",
                "unexpected whole-type or diff read: {c}"
            );
        }
    }
    assert!(
        e2k.iter().any(|c| c == "nodes_by_prop Conflict claims"),
        "{e2k:?}"
    );
}
