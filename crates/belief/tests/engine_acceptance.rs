#![allow(clippy::unwrap_used)]

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Duration, TimeZone, Utc};
use ko_belief::{
    BeliefConfig, BeliefEngine, BeliefError, LABEL_INTERNAL, RELIABILITY_TYPE, Reliability,
    ResolutionOutcome, reliability_node_id, score,
};
use ko_graph::{Graph, GraphError};
use ko_kernel::*;
use ko_ontology::{Ontology, TypeDef};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, MemoryStore, Ref, Store};

struct Env {
    graph: Graph,
    engine: BeliefEngine,
    tenant: TenantId,
    admin: PersonId,
    sys: TenantCtx,
}

fn now() -> DateTime<Utc> {
    Utc.with_ymd_and_hms(2026, 12, 2, 12, 0, 0).unwrap()
}

fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

async fn env() -> Env {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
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
    graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    Env {
        engine: BeliefEngine::new(graph.clone(), BeliefConfig::default()),
        graph,
        tenant,
        admin: admin_id,
        sys: ctx_for(tenant, Actor::System),
    }
}

impl Env {
    fn admin_ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(self.admin))
    }

    fn store(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.sys).unwrap()
    }

    async fn person(&self, name: &str) -> PersonId {
        let p = Person {
            id: PersonId::new(),
            display_name: name.to_owned(),
            email: None,
            manager: None,
            locale: None,
        };
        let id = p.id;
        self.graph
            .add_person(&self.admin_ctx(), p, &["member"], &[])
            .await
            .unwrap();
        id
    }

    /// A domain node of type `ty`.
    async fn node(&self, ty: &str) -> NodeId {
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new(ty),
            props: Props::new(),
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        };
        let id = node.id;
        let mut tx = self.graph.tx(&self.sys, &BranchName::main()).await.unwrap();
        tx.put_node(node).unwrap();
        self.commit(tx).await;
        id
    }

    async fn commit(&self, tx: ko_graph::Tx) -> Commit {
        tx.commit_at(Cause::Human, "test", Vec::new(), now())
            .await
            .unwrap()
    }

    async fn set_ontology(&self, types: Vec<TypeDef>) {
        let target = Ontology {
            types,
            relations: Vec::new(),
        };
        let store = self.store();
        let cs = ko_ontology::changes_to(&*store, &self.sys, &BranchName::main(), &target)
            .await
            .unwrap();
        let head = store.resolve(&self.sys, &Ref::main()).await.unwrap();
        store
            .commit(
                &self.sys,
                &BranchName::main(),
                Some(&head),
                cs,
                CommitMeta {
                    actor: Actor::System,
                    cause: Cause::Human,
                    message: "ontology".to_owned(),
                    derived_from: Vec::new(),
                    at: now(),
                },
            )
            .await
            .unwrap();
    }

    async fn get_claim(&self, id: ClaimId) -> Claim {
        let node = self
            .store()
            .get_node(&self.sys, &Ref::main(), id.into())
            .await
            .unwrap()
            .unwrap();
        Record::<Claim>::from_node(&node).unwrap().value
    }
}

fn source(kind: SourceKind, author: Option<PersonId>, at: DateTime<Utc>) -> Source {
    Source {
        id: SourceId::new(),
        kind,
        uri: None,
        content: SourceContent::Inline {
            text: "t".to_owned(),
            language: "en".to_owned(),
        },
        author,
        captured_at: at,
    }
}

fn claim(subject: NodeId, belief: f64) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "owns".to_owned(),
        object: ClaimObject::Value(serde_json::json!("x")),
        statement: "s".to_owned(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::new(belief),
        confidential: false,
        asserted_at: now(),
    }
}

/// Adds a claim with one source per entry in `sources`; returns the claim id and source ids.
async fn add_claim(env: &Env, c: Claim, sources: Vec<Source>) -> (ClaimId, Vec<SourceId>) {
    let mut tx = env.graph.tx(&env.sys, &BranchName::main()).await.unwrap();
    let mut ids = Vec::new();
    for s in sources {
        ids.push(tx.add_source(Record::new(s)).unwrap());
    }
    let id = tx.assert_claim(c, &ids, None, &[]).unwrap();
    env.commit(tx).await;
    (id, ids)
}

async fn add_conflict(
    env: &Env,
    claims: Vec<ClaimId>,
    status: ConflictStatus,
    winner: Option<ClaimId>,
    resolved_at: DateTime<Utc>,
) -> ConflictId {
    let resolution = (status == ConflictStatus::Resolved).then(|| Resolution {
        winner,
        note: "n".to_owned(),
        resolved_by: env.admin,
        at: resolved_at,
    });
    let c = Conflict {
        id: ConflictId::new(),
        claims,
        status,
        owner: None,
        summary: "s".to_owned(),
        resolution,
        opened_at: now(),
    };
    let id = c.id;
    let mut tx = env.graph.tx(&env.sys, &BranchName::main()).await.unwrap();
    tx.put(Record::new(c)).unwrap();
    env.commit(tx).await;
    id
}

async fn link(env: &Env, ty: &str, from: ClaimId, to: ClaimId) -> Commit {
    let mut tx = env.graph.tx(&env.sys, &BranchName::main()).await.unwrap();
    tx.link(ty, from.into(), to.into());
    env.commit(tx).await
}

async fn put_reliability(env: &Env, person: PersonId, area: &str, alpha: f64, beta: f64) {
    let mut props = Props::new();
    props.insert("person".to_owned(), serde_json::json!(person.to_string()));
    props.insert("area".to_owned(), serde_json::json!(area));
    props.insert("alpha".to_owned(), serde_json::json!(alpha));
    props.insert("beta".to_owned(), serde_json::json!(beta));
    props.insert("applied_conflicts".to_owned(), serde_json::json!([]));
    let node = Node {
        id: reliability_node_id(person, area),
        ty: TypeName::new(RELIABILITY_TYPE),
        props,
        labels: LabelSet::from_labels([Label::new(LABEL_INTERNAL).unwrap()]),
        scopes: BTreeSet::new(),
    };
    let mut tx = env.graph.tx(&env.sys, &BranchName::main()).await.unwrap();
    tx.put_node(node).unwrap();
    env.commit(tx).await;
}

fn main_branch() -> BranchName {
    BranchName::main()
}

#[tokio::test]
async fn engine_requires_system_ctx() {
    let env = env().await;
    let subject = env.node("Service").await;
    let (c, _) = add_claim(&env, claim(subject, 0.0), vec![]).await;
    let admin = env.admin_ctx();
    let not_system = |r: Result<(), BeliefError>| {
        assert!(matches!(r, Err(BeliefError::Graph(GraphError::NotSystem))));
    };
    let at = Ref::main();
    not_system(env.engine.evidence_for(&admin, &at, c).await.map(|_| ()));
    not_system(
        env.engine
            .recompute(&admin, &main_branch(), &[c], now())
            .await
            .map(|_| ()),
    );
    let commit = env.store().log(&env.sys, &at, 1).await.unwrap().remove(0);
    not_system(env.engine.affected_by(&admin, &commit).await.map(|_| ()));
    not_system(
        env.engine
            .reliability(&admin, &at, env.admin, "Service")
            .await
            .map(|_| ()),
    );
    not_system(
        env.engine
            .learn_from_resolution(&admin, &main_branch(), ConflictId::new(), now())
            .await
            .map(|_| ()),
    );
}

#[tokio::test]
async fn engine_evidence_assertions_origin_and_reliability() {
    let env = env().await;
    let author = env.person("Bo").await;
    let subject = env.node("Service").await;
    put_reliability(&env, author, "Service", 3.0, 1.0).await;

    // Document lineage.
    let doc = Document {
        id: DocumentId::new(),
        title: "d".to_owned(),
        uri: None,
        connector: None,
        mime: None,
    };
    let doc_id = doc.id;
    let t1 = now() - Duration::days(10);
    let t2 = now() - Duration::days(20);
    let t3 = now() - Duration::days(30);
    let s_authored = source(SourceKind::InterviewTurn, Some(author), t1);
    let s_doc = source(SourceKind::DocumentChunk, Some(author), t2);
    let s_anon = source(SourceKind::Message, None, t3);
    let anon_id = s_anon.id;
    let doc_src_id = s_doc.id;

    let mut tx = env.graph.tx(&env.sys, &main_branch()).await.unwrap();
    tx.put(Record::new(doc)).unwrap();
    let ids: Vec<SourceId> = [s_authored, s_doc, s_anon]
        .into_iter()
        .map(|s| tx.add_source(Record::new(s)).unwrap())
        .collect();
    tx.link(DERIVED_FROM, doc_src_id.into(), doc_id.into());
    let c = tx
        .assert_claim(claim(subject, 0.0), &ids, None, &[])
        .unwrap();
    env.commit(tx).await;

    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), c)
        .await
        .unwrap();
    assert_eq!(ev.assertions.len(), 3);
    let by_kind = |k: SourceKind| {
        ev.assertions
            .iter()
            .find(|a| a.source_kind == k)
            .unwrap()
            .clone()
    };
    let a = by_kind(SourceKind::InterviewTurn);
    assert_eq!(a.origin, author.to_string());
    assert_eq!(a.at, t1);
    assert!((a.reliability - 0.75).abs() < 1e-12);
    let d = by_kind(SourceKind::DocumentChunk);
    assert_eq!(d.origin, doc_id.to_string());
    assert_eq!(d.at, t2);
    assert!((d.reliability - 0.75).abs() < 1e-12);
    let m = by_kind(SourceKind::Message);
    assert_eq!(m.origin, anon_id.to_string());
    assert_eq!(m.at, t3);
    assert!((m.reliability - 0.5).abs() < 1e-12);
    assert!(ev.supports.is_empty() && ev.contradicts.is_empty());
    assert_eq!(ev.resolution, None);

    // A different area of the same person is unknown (0.5).
    let other = env.node("Team").await;
    let s = source(SourceKind::Message, Some(author), t1);
    let (c2, _) = add_claim(&env, claim(other, 0.0), vec![s]).await;
    let ev2 = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), c2)
        .await
        .unwrap();
    assert!((ev2.assertions[0].reliability - 0.5).abs() < 1e-12);

    // Unknown claim.
    let missing = ClaimId::new();
    assert!(matches!(
        env.engine.evidence_for(&env.sys, &Ref::main(), missing).await,
        Err(BeliefError::UnknownClaim(id)) if id == missing
    ));
}

#[tokio::test]
async fn engine_shredded_source_still_counts_unless_claim_retracted() {
    let env = env().await;
    let subject = env.node("Service").await;
    let mut s = source(SourceKind::Message, None, now());
    s.content = SourceContent::Shredded { at: now() };
    let (c, _) = add_claim(&env, claim(subject, 0.0), vec![s.clone()]).await;
    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), c)
        .await
        .unwrap();
    assert_eq!(ev.assertions.len(), 1);

    let mut retracted = claim(subject, 0.0);
    retracted.status = ClaimStatus::Retracted;
    let mut s2 = source(SourceKind::Message, None, now());
    s2.content = SourceContent::Shredded { at: now() };
    let (c2, _) = add_claim(&env, retracted, vec![s2]).await;
    let ev2 = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), c2)
        .await
        .unwrap();
    assert!(ev2.assertions.is_empty());
}

#[tokio::test]
async fn engine_evidence_links_and_resolution() {
    let env = env().await;
    let p1 = env.person("P1").await;
    let p2 = env.person("P2").await;
    let subject = env.node("Service").await;
    let (a, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Message, None, now())],
    )
    .await;
    let (sup, _) = add_claim(
        &env,
        claim(subject, 2.0),
        vec![source(SourceKind::Message, Some(p1), now())],
    )
    .await;
    let (con_out, _) = add_claim(
        &env,
        claim(subject, -1.0),
        vec![source(SourceKind::Message, Some(p2), now())],
    )
    .await;
    let (con_in, _) = add_claim(
        &env,
        claim(subject, 3.0),
        vec![source(SourceKind::Message, None, now())],
    )
    .await;
    let mut retracted = claim(subject, 4.0);
    retracted.status = ClaimStatus::Retracted;
    let (dead, _) = add_claim(
        &env,
        retracted,
        vec![source(SourceKind::Message, None, now())],
    )
    .await;
    link(&env, SUPPORTS, sup, a).await;
    link(&env, SUPPORTS, dead, a).await;
    link(&env, SUPPORTS, a, sup).await; // wrong direction for `a`
    link(&env, CONTRADICTS, a, con_out).await;
    link(&env, CONTRADICTS, con_in, a).await;

    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), a)
        .await
        .unwrap();
    assert_eq!(ev.supports.len(), 1);
    assert_eq!(ev.supports[0].belief, LogOdds::new(2.0));
    assert_eq!(ev.supports[0].origin, p1.to_string());
    assert_eq!(ev.contradicts.len(), 2);
    let mut beliefs: Vec<f64> = ev.contradicts.iter().map(|l| l.belief.value()).collect();
    beliefs.sort_by(f64::total_cmp);
    assert_eq!(beliefs, vec![-1.0, 3.0]);
    let out = ev
        .contradicts
        .iter()
        .find(|l| l.belief == LogOdds::new(-1.0))
        .unwrap();
    assert_eq!(out.origin, p2.to_string());
    assert_eq!(ev.resolution, None);

    // Open and dismissed conflicts and a winner-less resolution decide nothing.
    add_conflict(&env, vec![a, sup], ConflictStatus::Open, None, now()).await;
    add_conflict(
        &env,
        vec![a, sup],
        ConflictStatus::Resolved,
        None,
        now() - Duration::days(10),
    )
    .await;
    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), a)
        .await
        .unwrap();
    assert_eq!(ev.resolution, None);

    // Won, then a later resolution flips it to Lost: the most recent decides.
    add_conflict(
        &env,
        vec![a, sup],
        ConflictStatus::Resolved,
        Some(a),
        now() - Duration::days(2),
    )
    .await;
    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), a)
        .await
        .unwrap();
    assert_eq!(ev.resolution, Some(ResolutionOutcome::Won));
    let ev_sup = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), sup)
        .await
        .unwrap();
    assert_eq!(ev_sup.resolution, Some(ResolutionOutcome::Lost));

    add_conflict(
        &env,
        vec![a, con_in],
        ConflictStatus::Resolved,
        Some(con_in),
        now() - Duration::days(1),
    )
    .await;
    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), a)
        .await
        .unwrap();
    assert_eq!(ev.resolution, Some(ResolutionOutcome::Lost));
}

#[tokio::test]
async fn engine_half_life_from_ontology() {
    let env = env().await;
    let mk = |name: &str, h: Option<f64>| TypeDef {
        name: name.to_owned(),
        description: String::new(),
        props: Vec::new(),
        serves_goals: Vec::new(),
        half_life_days: h,
    };
    env.set_ontology(vec![mk("Service", Some(30.0)), mk("Team", None)])
        .await;
    let service = env.node("Service").await;
    let team = env.node("Team").await;
    let other = env.node("Gadget").await;
    let ghost = NodeId::new();
    for (subject, expected) in [
        (service, Some(30.0)),
        (team, None),
        (other, None),
        (ghost, None),
    ] {
        let (c, _) = add_claim(&env, claim(subject, 0.0), vec![]).await;
        let ev = env
            .engine
            .evidence_for(&env.sys, &Ref::main(), c)
            .await
            .unwrap();
        assert_eq!(ev.half_life_days, expected);
    }
}

#[tokio::test]
async fn engine_recompute_writes_only_changes_and_is_idempotent() {
    let env = env().await;
    let subject = env.node("Service").await;
    let (a, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Issue, None, now())],
    )
    .await;
    let (b, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Message, None, now())],
    )
    .await;
    let mut retracted = claim(subject, 0.0);
    retracted.status = ClaimStatus::Retracted;
    let (r, _) = add_claim(
        &env,
        retracted,
        vec![source(SourceKind::Issue, None, now())],
    )
    .await;

    let first = env
        .engine
        .recompute(&env.sys, &main_branch(), &[a, b, a, r], now())
        .await
        .unwrap();
    // Duplicates and the retracted claim are not scored again.
    let scored: Vec<ClaimId> = first.scores.iter().map(|(c, _)| *c).collect();
    assert_eq!(scored, vec![a, b]);
    let commit = first.commit.unwrap();
    assert_eq!(
        commit.meta.cause,
        Cause::System {
            job: "belief".to_owned()
        }
    );
    let nodes: BTreeSet<NodeId> = commit.changed_nodes.iter().copied().collect();
    assert_eq!(nodes, BTreeSet::from([a.into(), b.into()]));
    for (id, s) in &first.scores {
        assert_eq!(env.get_claim(*id).await.belief, s.belief);
    }
    assert!(env.get_claim(a).await.belief.value() > env.get_claim(b).await.belief.value());
    assert_eq!(env.get_claim(r).await.belief, LogOdds::ZERO);

    let before = env.store().resolve(&env.sys, &Ref::main()).await.unwrap();
    let second = env
        .engine
        .recompute(&env.sys, &main_branch(), &[a, b], now())
        .await
        .unwrap();
    assert!(second.commit.is_none());
    assert_eq!(second.scores.len(), 2);
    assert_eq!(
        env.store().resolve(&env.sys, &Ref::main()).await.unwrap(),
        before
    );

    // Only the claim whose evidence is new gets written.
    let (c, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::PullRequest, None, now())],
    )
    .await;
    let third = env
        .engine
        .recompute(&env.sys, &main_branch(), &[a, b, c], now())
        .await
        .unwrap();
    assert_eq!(third.commit.unwrap().changed_nodes, vec![NodeId::from(c)]);

    // Unknown claim.
    let missing = ClaimId::new();
    assert!(matches!(
        env.engine
            .recompute(&env.sys, &main_branch(), &[missing], now())
            .await,
        Err(BeliefError::UnknownClaim(id)) if id == missing
    ));
}

#[tokio::test]
async fn engine_affected_by_commit() {
    let env = env().await;
    let subject = env.node("Service").await;
    let mut ids = Vec::new();
    for _ in 0..6 {
        let (c, _) = add_claim(&env, claim(subject, 0.0), vec![]).await;
        ids.push(c);
    }
    let [a, b, c, d, x, y] = [ids[0], ids[1], ids[2], ids[3], ids[4], ids[5]];
    let sorted = |mut v: Vec<ClaimId>| {
        v.sort();
        v
    };

    // A new link touches both endpoints.
    let commit = link(&env, SUPPORTS, b, a).await;
    assert_eq!(
        env.engine.affected_by(&env.sys, &commit).await.unwrap(),
        sorted(vec![a, b])
    );

    // Touching a claim brings in claims linked to it in either direction.
    link(&env, CONTRADICTS, c, d).await;
    let mut tx = env.graph.tx(&env.sys, &main_branch()).await.unwrap();
    let mut changed = env.get_claim(d).await;
    changed.statement = "edited".to_owned();
    tx.put(Record::new(changed)).unwrap();
    let commit = env.commit(tx).await;
    assert_eq!(
        env.engine.affected_by(&env.sys, &commit).await.unwrap(),
        sorted(vec![c, d])
    );
    let mut tx = env.graph.tx(&env.sys, &main_branch()).await.unwrap();
    let mut changed = env.get_claim(a).await;
    changed.statement = "edited".to_owned();
    tx.put(Record::new(changed)).unwrap();
    let commit = env.commit(tx).await;
    assert_eq!(
        env.engine.affected_by(&env.sys, &commit).await.unwrap(),
        sorted(vec![a, b])
    );

    // A touched conflict names its claims.
    let mut tx = env.graph.tx(&env.sys, &main_branch()).await.unwrap();
    tx.put(Record::new(Conflict {
        id: ConflictId::new(),
        claims: vec![y, x, y],
        status: ConflictStatus::Open,
        owner: None,
        summary: "s".to_owned(),
        resolution: None,
        opened_at: now(),
    }))
    .unwrap();
    let commit = env.commit(tx).await;
    assert_eq!(
        env.engine.affected_by(&env.sys, &commit).await.unwrap(),
        sorted(vec![x, y])
    );

    // A removed link still reports its endpoints.
    let store = env.store();
    let edge = store
        .edges_from(&env.sys, &Ref::main(), b.into(), Some(SUPPORTS))
        .await
        .unwrap()
        .remove(0);
    let mut tx = env.graph.tx(&env.sys, &main_branch()).await.unwrap();
    tx.unlink(edge.id);
    let commit = env.commit(tx).await;
    assert_eq!(
        env.engine.affected_by(&env.sys, &commit).await.unwrap(),
        sorted(vec![a, b])
    );

    // A commit touching no claims affects none.
    let other = env.node("Service").await;
    let _ = other;
    let log = store.log(&env.sys, &Ref::main(), 1).await.unwrap();
    assert!(
        env.engine
            .affected_by(&env.sys, &log[0])
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn engine_reliability_learned_once_per_conflict() {
    let env = env().await;
    let p1 = env.person("P1").await;
    let p2 = env.person("P2").await;
    let subject = env.node("Service").await;
    let (w, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![
            source(SourceKind::Message, Some(p1), now()),
            source(SourceKind::Issue, Some(p1), now()),
        ],
    )
    .await;
    let (l, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Message, Some(p2), now())],
    )
    .await;
    let at = Ref::main();
    let rel = |p, area: &'static str| {
        let engine = env.engine.clone();
        let sys = env.sys.clone();
        async move {
            engine
                .reliability(&sys, &Ref::main(), p, area)
                .await
                .unwrap()
        }
    };
    assert_eq!(rel(p1, "Service").await, Reliability::UNKNOWN);

    let conflict = add_conflict(&env, vec![w, l], ConflictStatus::Resolved, Some(w), now()).await;
    let commit = env
        .engine
        .learn_from_resolution(&env.sys, &main_branch(), conflict, now())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        commit.meta.cause,
        Cause::System {
            job: "belief".to_owned()
        }
    );
    // One observation per person per claim, even with two sources.
    assert_eq!(
        rel(p1, "Service").await,
        Reliability {
            alpha: 2.0,
            beta: 1.0
        }
    );
    assert_eq!(
        rel(p2, "Service").await,
        Reliability {
            alpha: 1.0,
            beta: 2.0
        }
    );
    assert_eq!(rel(p1, "Team").await, Reliability::UNKNOWN);

    // The stored node is internal and records the conflict.
    let node = env
        .store()
        .get_node(&env.sys, &at, reliability_node_id(p1, "Service"))
        .await
        .unwrap()
        .unwrap();
    assert_eq!(node.ty.as_str(), RELIABILITY_TYPE);
    assert!(node.labels.contains(&Label::new(LABEL_INTERNAL).unwrap()));
    assert_eq!(
        node.props["applied_conflicts"],
        serde_json::json!([conflict.to_string()])
    );

    // Second application changes nothing.
    let again = env
        .engine
        .learn_from_resolution(&env.sys, &main_branch(), conflict, now())
        .await
        .unwrap();
    assert!(again.is_none());
    assert_eq!(
        rel(p1, "Service").await,
        Reliability {
            alpha: 2.0,
            beta: 1.0
        }
    );

    // A second conflict accumulates.
    let second = add_conflict(&env, vec![w, l], ConflictStatus::Resolved, Some(l), now()).await;
    assert!(
        env.engine
            .learn_from_resolution(&env.sys, &main_branch(), second, now())
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(
        rel(p1, "Service").await,
        Reliability {
            alpha: 2.0,
            beta: 2.0
        }
    );
    assert_eq!(
        rel(p2, "Service").await,
        Reliability {
            alpha: 2.0,
            beta: 2.0
        }
    );

    // No winner: nothing to learn. Open or missing conflict: error.
    let no_winner = add_conflict(&env, vec![w, l], ConflictStatus::Resolved, None, now()).await;
    assert!(
        env.engine
            .learn_from_resolution(&env.sys, &main_branch(), no_winner, now())
            .await
            .unwrap()
            .is_none()
    );
    let open = add_conflict(&env, vec![w, l], ConflictStatus::Open, None, now()).await;
    for id in [open, ConflictId::new()] {
        assert!(matches!(
            env.engine
                .learn_from_resolution(&env.sys, &main_branch(), id, now())
                .await,
            Err(BeliefError::UnknownConflict(c)) if c == id
        ));
    }

    // Authors are the only thing learned from: a winner with no authors changes nothing.
    let (n1, _) = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Message, None, now())],
    )
    .await;
    let anon = add_conflict(&env, vec![n1], ConflictStatus::Resolved, Some(n1), now()).await;
    assert!(
        env.engine
            .learn_from_resolution(&env.sys, &main_branch(), anon, now())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn engine_reliability_hidden_from_people() {
    let env = env().await;
    let p = env.person("P").await;
    put_reliability(&env, p, "Service", 5.0, 1.0).await;
    let id = reliability_node_id(p, "Service");

    let sys_view = env.graph.view(&env.sys, &Ref::main()).await.unwrap();
    assert!(sys_view.node(id).await.unwrap().is_some());

    for who in [env.admin, p] {
        let view = env
            .graph
            .view(&ctx_for(env.tenant, Actor::Person(who)), &Ref::main())
            .await
            .unwrap();
        assert!(view.node(id).await.unwrap().is_none());
        assert!(
            view.nodes_of_type(&TypeName::new(RELIABILITY_TYPE))
                .await
                .unwrap()
                .is_empty()
        );
    }
}

#[tokio::test]
async fn engine_two_independent_sources_beat_one_repeated() {
    let env = env().await;
    let p1 = env.person("P1").await;
    let p2 = env.person("P2").await;
    let subject = env.node("Service").await;
    let repeated = (0..3)
        .map(|_| source(SourceKind::Message, Some(p1), now()))
        .collect();
    let independent = vec![
        source(SourceKind::Message, Some(p1), now()),
        source(SourceKind::Message, Some(p2), now()),
    ];
    let (rep, _) = add_claim(&env, claim(subject, 0.0), repeated).await;
    let (ind, _) = add_claim(&env, claim(subject, 0.0), independent).await;
    let one = add_claim(
        &env,
        claim(subject, 0.0),
        vec![source(SourceKind::Message, Some(p1), now())],
    )
    .await
    .0;

    let result = env
        .engine
        .recompute(&env.sys, &main_branch(), &[rep, ind, one], now())
        .await
        .unwrap();
    let belief = |c| env_belief(&result, c);
    assert!(
        belief(ind) > belief(rep),
        "{} vs {}",
        belief(ind),
        belief(rep)
    );
    assert!(belief(rep) > belief(one));
    // Stored beliefs equal the pure score of the gathered evidence.
    let ev = env
        .engine
        .evidence_for(&env.sys, &Ref::main(), ind)
        .await
        .unwrap();
    let expected = score(&BeliefConfig::default(), &ev, now());
    assert_eq!(env.get_claim(ind).await.belief, expected.belief);
}

fn env_belief(r: &ko_belief::Recomputed, c: ClaimId) -> f64 {
    r.scores
        .iter()
        .find(|(id, _)| *id == c)
        .unwrap()
        .1
        .belief
        .value()
}
