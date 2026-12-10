//! Spec 0127: extraction does not read the whole tenant. Counted, not timed.
//!
//! The store is wrapped so that every read is logged. The same extraction is run on a tenant
//! with a few unrelated records and on one with many (sources, claims about other subjects,
//! open questions); the reads must be the same calls, and none of them a `diff` or a listing
//! of a type that grows with use. The listings that remain are of the entity types the window
//! names (`Company`, `Contract`, `Topic`, `Person`): their names are matched case-folded, which
//! `nodes_by_prop` (exact equality) cannot do (spec 0130) (see `crates/interview/AGENTS.md`, spec 0127).
#![allow(clippy::unwrap_used)]

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_interview::{Extracted, Extractor};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_ontology::{Ontology, PropDef, PropKind, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError, records_of,
};
use serde_json::json;

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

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

/// The whole-type listings the extraction still makes, none of them avoidable with the
/// `Store` trait as it is:
/// - `OntologyType`, `OntologyRelation`: the ontology (grows with the ontology, cached per
///   commit by `ko_ontology::load`);
/// - `Company`, `Contract`, `Topic`, `Person`: a name is looked for among the nodes of its type
///   (the trait has no read by type and name);
/// - `Question`: the open questions are compared by text before a question is stored (the
///   trait has no read by text, and a question carries no edge from its target). It is read
///   only when the window has a question to store.
const LEFT_LISTINGS: &[&str] = &[
    "OntologyType",
    "OntologyRelation",
    "Company",
    "Contract",
    "Topic",
    "Person",
    "Question",
];

fn type_def(name: &str) -> TypeDef {
    TypeDef {
        name: name.to_owned(),
        description: format!("{name} description"),
        props: vec![PropDef {
            name: "name".to_owned(),
            kind: PropKind::Text,
            required: true,
            description: String::new(),
        }],
        serves_goals: Vec::new(),
        half_life_days: None,
    }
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

fn claim(subject: NodeId, predicate: &str, value: &str) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: predicate.into(),
        object: ClaimObject::Value(json!(value)),
        statement: format!("{predicate} is {value}"),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: ts(),
    }
}

fn node(ty: &str, name: &str) -> Node {
    let mut props = Props::new();
    props.insert("name".to_owned(), json!(name));
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props,
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

struct World {
    store: Arc<Logging>,
    graph: Graph,
    sys: TenantCtx,
    extractor: Extractor,
    source: SourceId,
    acme: NodeId,
    other: NodeId,
}

/// A tenant with `filler` unrelated records of each growing kind, then one new source that
/// mentions Acme. Acme has one stored claim (`payment_terms` net 30); the window restates it,
/// adds `region`, and asks one question.
async fn world(filler: usize) -> World {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let ada = Person {
        id: PersonId::new(),
        display_name: "Ada".to_owned(),
        email: None,
        manager: None,
        locale: None,
    };
    let sys = TenantCtx::new(tenant, Region::new("us-east"), Actor::System);
    graph
        .bootstrap(
            &TenantCtx::new(tenant, Region::new("us-east"), Actor::Person(ada.id)),
            ada,
        )
        .await
        .unwrap();
    let st: Arc<dyn Store> = store.clone();
    let target = Ontology {
        types: vec![type_def("Company"), type_def("Contract")],
        relations: Vec::new(),
    };
    let cs = ko_ontology::changes_to(&*st, &sys, &BranchName::main(), &target)
        .await
        .unwrap();
    let head = st.resolve(&sys, &Ref::main()).await.unwrap();
    st.commit(
        &sys,
        &BranchName::main(),
        Some(&head),
        cs,
        CommitMeta {
            actor: Actor::System,
            cause: Cause::Human,
            message: "ontology".to_owned(),
            derived_from: Vec::new(),
            at: ts(),
        },
    )
    .await
    .unwrap();

    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    let acme = node("Company", "Acme");
    let acme_id = acme.id;
    tx.put_node(acme).unwrap();
    let other = node("Contract", "Unrelated deal");
    let other_id = other.id;
    tx.put_node(other).unwrap();
    let first = tx
        .add_source(Record::new(source("Acme pays net 30.")))
        .unwrap();
    tx.assert_claim(
        claim(acme_id, "payment_terms", "net 30"),
        &[first],
        None,
        &[],
    )
    .unwrap();
    for i in 0..filler {
        let s = tx
            .add_source(Record::new(source(&format!("filler {i}"))))
            .unwrap();
        tx.assert_claim(claim(other_id, &format!("fact_{i}"), "x"), &[s], None, &[])
            .unwrap();
        tx.put(Record::new(Question {
            id: QuestionId::new(),
            text: format!("filler question {i}?"),
            status: QuestionStatus::Open,
            priority: 0.5,
            target: None,
        }))
        .unwrap();
    }
    tx.commit_at(Cause::Human, "seed", vec![first], ts())
        .await
        .unwrap();

    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    let new = tx
        .add_source(Record::new(source("Acme pays net 30 and sits in EMEA.")))
        .unwrap();
    tx.commit_at(Cause::Human, "capture", Vec::new(), ts())
        .await
        .unwrap();

    let model = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(json!({
                "entities": [{ "ref": "acme", "type": "Company", "name": "Acme", "props": {} }],
                "claims": [
                    { "subject": "acme", "predicate": "payment_terms", "object_ref": null,
                      "object_value": "net 30", "statement": "Acme pays net 30.",
                      "kind": "fact", "source": 1 },
                    { "subject": "acme", "predicate": "region", "object_ref": null,
                      "object_value": "EMEA", "statement": "Acme is in EMEA.",
                      "kind": "fact", "source": 1 }
                ],
                "questions": [{ "text": "Who owns the Acme renewal?", "about": "acme" }]
            })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    World {
        store,
        extractor: Extractor::new(graph.clone(), model),
        graph,
        sys,
        source: new,
        acme: acme_id,
        other: other_id,
    }
}

/// Runs the extraction and returns what it did and every store read it made.
async fn run(w: &World) -> (Extracted, Vec<String>) {
    w.store.take();
    let out = w
        .extractor
        .extract(&w.sys, &BranchName::main(), &[w.source], Cause::Human, ts())
        .await
        .unwrap();
    (out, w.store.take())
}

/// The call log with ids left out: what was called, and for a listing, of which type.
fn shape(calls: &[String]) -> Vec<String> {
    calls
        .iter()
        .map(|c| {
            if c.starts_with("nodes_by_type") || c.starts_with("nodes_by_prop") {
                c.clone()
            } else {
                c.split(' ').next().unwrap_or("").to_owned()
            }
        })
        .collect()
}

#[tokio::test]
async fn extraction_reads_the_same_on_a_small_and_a_large_tenant() {
    let small = world(10).await;
    let large = world(2_000).await;
    let (out_small, calls_small) = run(&small).await;
    let (out_large, calls_large) = run(&large).await;

    // The same results: a stored claim corroborated, one new claim, one question.
    for out in [&out_small, &out_large] {
        assert_eq!(out.claims.len(), 2, "{:?}", out.skipped);
        assert_eq!(out.questions.len(), 1);
        assert_eq!(out.commits.len(), 1);
        assert!(
            out.skipped.iter().any(|s| s.contains("already recorded")),
            "{:?}",
            out.skipped
        );
    }

    // The same calls, however many unrelated records the tenant holds.
    assert_eq!(shape(&calls_small), shape(&calls_large));

    for calls in [&calls_small, &calls_large] {
        // No diff, and the only listings are of the entity types the window names.
        assert!(calls.iter().all(|c| c != "diff"), "{calls:?}");
        for c in calls {
            if let Some(ty) = c.strip_prefix("nodes_by_type ") {
                assert!(LEFT_LISTINGS.contains(&ty), "listing of {ty}: {calls:?}");
            }
        }
        // And no more than one read of any listing.
        let listings: Vec<&String> = calls
            .iter()
            .filter(|c| c.starts_with("nodes_by_type"))
            .collect();
        let mut distinct = listings.clone();
        distinct.sort();
        distinct.dedup();
        assert_eq!(listings.len(), distinct.len(), "{listings:?}");
    }
    // Claims are read by their stored `subject` property, never as a listing of the type.
    for calls in [&calls_small, &calls_large] {
        assert!(calls.iter().any(|c| c == "nodes_by_prop Claim subject"));
        assert!(
            calls.iter().all(|c| c != "nodes_by_type Claim"),
            "{calls:?}"
        );
    }
    // The calls are bounded by the window, not by the tenant: far fewer than the filler.
    assert!(calls_large.len() < 100, "{} calls", calls_large.len());
}

#[tokio::test]
async fn corroboration_and_new_claims_land_as_before_on_a_large_tenant() {
    let w = world(300).await;
    let (out, _) = run(&w).await;
    let store: Arc<dyn Store> = w.graph.system_store(&w.sys).unwrap();
    let claims = records_of::<Claim>(&*store, &w.sys, &Ref::main())
        .await
        .unwrap();
    // The stored payment_terms claim is still the only one of its kind about Acme and is
    // linked to the new source; the region claim is new.
    let about_acme: Vec<_> = claims
        .iter()
        .filter(|c| c.value.subject == w.acme)
        .collect();
    assert_eq!(about_acme.len(), 2);
    let terms = about_acme
        .iter()
        .find(|c| c.value.predicate == "payment_terms")
        .unwrap();
    let edges = store
        .edges_from(
            &w.sys,
            &Ref::main(),
            terms.value.id.into(),
            Some(DERIVED_FROM),
        )
        .await
        .unwrap();
    assert!(edges.iter().any(|e| e.to == NodeId::from(w.source)));
    assert!(out.claims.contains(&terms.value.id));
    // Nothing was written about the unrelated subject.
    assert_eq!(
        claims.iter().filter(|c| c.value.subject == w.other).count(),
        300
    );
}

/// Spec 0130: claims are read by the stored `subject` property, so a claim written without an
/// `about` edge (its subject did not exist when it was stored) is seen as a duplicate. The old
/// read went through the edge and would have stored the restated claim a second time.
#[tokio::test]
async fn a_claim_without_its_about_edge_is_seen_as_a_duplicate() {
    let w = world(0).await;
    // The stored shape the read goes by: a flat object with a string `subject`.
    let stray = claim(w.acme, "region", "EMEA");
    let stray_id = stray.id;
    let mut tx = w.graph.tx(&w.sys, &BranchName::main()).await.unwrap();
    tx.put(Record::new(stray)).unwrap();
    tx.commit_at(Cause::Human, "stray claim, no about edge", Vec::new(), ts())
        .await
        .unwrap();
    let store: Arc<dyn Store> = w.graph.system_store(&w.sys).unwrap();
    let node = store
        .get_node(&w.sys, &Ref::main(), stray_id.into())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(node.props.get("subject"), Some(&json!(w.acme.to_string())));
    assert!(
        store
            .edges_from(&w.sys, &Ref::main(), stray_id.into(), Some(ABOUT))
            .await
            .unwrap()
            .is_empty()
    );

    let (out, _) = run(&w).await;
    let claims = records_of::<Claim>(&*store, &w.sys, &Ref::main())
        .await
        .unwrap();
    let regions: Vec<_> = claims
        .iter()
        .filter(|c| c.value.subject == w.acme && c.value.predicate == "region")
        .collect();
    assert_eq!(regions.len(), 1, "{:?}", out.skipped);
    assert_eq!(regions[0].value.id, stray_id);
    assert!(out.claims.contains(&stray_id), "{:?}", out.skipped);
}
