//! Spec 0170: a pack refresh that finishes while saves keep arriving.
//!
//! A writer lands between the refresh's plan and its commit, again and again (a racer the store
//! runs just before each pack commit, no sleeps). The refresh reads what those commits changed,
//! plans again only the packs whose own inputs they changed, and commits at the new head.
#![allow(clippy::unwrap_used)]

mod common;
#[path = "common/logging.rs"]
mod logging;

use std::collections::BTreeMap;
use std::sync::Arc;

use common::*;
use futures::FutureExt;
use ko_graph::{Graph, GraphError};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{MAX_COMMIT_ATTEMPTS, PackBuilder, PackConfig, PackError};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, Ref, StoreError, get_record};
use logging::{Logging, Racer};

struct W {
    t: T,
    store: Arc<Logging>,
    commits: Vec<Commit>,
    names: BTreeMap<NodeId, String>,
    statements: BTreeMap<ClaimId, String>,
    claims: Vec<(NodeId, ClaimId)>,
}

struct Lcg(u64);
impl Lcg {
    fn next(&mut self, n: u64) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (self.0 >> 33) % n
    }
}

/// A tenant of `nodes` Team nodes with a few claims each, an open conflict on the first node
/// and two roles (so several profiles), all from `seed`, on a store that can race. The model
/// echoes its prompt, so a summary shows what it was built from.
async fn world(seed: u64, nodes: usize) -> W {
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
    let boot = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let model = Arc::new(MockChat::new().with_handler(|req| {
        let prompt = req
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": prompt })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(graph.clone(), model.clone(), PackConfig::default());
    let t = T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    };
    let s = t.tenant_scope();
    t.role("fin", &["finance"]).await;
    t.role("both", &["finance", "hr"]).await;
    let mut rng = Lcg(seed);
    let mut w = W {
        t,
        store,
        commits: Vec::new(),
        names: BTreeMap::new(),
        statements: BTreeMap::new(),
        claims: Vec::new(),
    };
    let mut first_two = Vec::new();
    for i in 0..nodes {
        let name = format!("team-{seed}-{i}");
        let n = w.t.node("Team", &name, &[s]).await;
        w.names.insert(n, name);
        for k in 0..2 + rng.next(3) {
            let statement = format!("fact {seed}-{i}-{k}");
            let p = [0.9, 0.6, 0.5][rng.next(3) as usize];
            let lbls: &[&str] = if rng.next(3) == 0 { &["finance"] } else { &[] };
            let (id, commit) = w.t.claim(n, &statement, p, lbls, &[s]).await;
            w.statements.insert(id, statement);
            w.claims.push((n, id));
            w.commits.push(commit);
            if i == 0 && k < 2 {
                first_two.push(id);
            }
        }
    }
    w.t.conflict(&first_two, "they disagree", &[], &[s], ConflictStatus::Open)
        .await;
    w
}

type Shape = (String, String, String, Vec<String>, usize);

impl W {
    async fn packs(&self) -> Vec<Pack> {
        let view = self
            .t
            .graph
            .view(&self.t.sys(), &Ref::main())
            .await
            .unwrap();
        let mut v: Vec<Pack> = view
            .records::<Pack>()
            .await
            .unwrap()
            .into_iter()
            .map(|r| r.value.clone())
            .collect();
        v.sort_by_key(|p| p.id);
        v
    }

    fn shape(&self, p: &Pack) -> Shape {
        let target = match &p.target {
            PackTarget::Node(n) => self.names[n].clone(),
            other => format!("{other:?}"),
        };
        (
            target,
            p.label_set.key(),
            p.summary.clone(),
            p.citations
                .iter()
                .map(|c| self.statements[c].clone())
                .collect(),
            p.open_conflicts.len(),
        )
    }

    async fn shapes(&self) -> Vec<Shape> {
        let mut v: Vec<_> = self.packs().await.iter().map(|p| self.shape(p)).collect();
        v.sort();
        v
    }

    fn calls(&self) -> usize {
        self.t.model.requests().len()
    }

    fn race(&self, racer: Racer) {
        self.store.racers.lock().unwrap().push_back(racer);
    }

    fn races_left(&self) -> usize {
        self.store.racers.lock().unwrap().len()
    }

    /// A writer that adds a node of another type: no claim, nothing a pack reads.
    fn unrelated(&self) -> Racer {
        let graph = self.t.graph.clone();
        let sys = self.t.sys();
        Box::new(move || {
            async move {
                let node = Node {
                    id: NodeId::new(),
                    ty: TypeName::new("Other"),
                    props: BTreeMap::new(),
                    labels: LabelSet::empty(),
                    scopes: Default::default(),
                };
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                tx.put_node(node).unwrap();
                tx.commit_at(Cause::Human, "other", Vec::new(), ts())
                    .await
                    .unwrap();
            }
            .boxed()
        })
    }

    /// A writer that changes one claim.
    fn edit(&self, id: ClaimId, f: impl FnOnce(&mut Record<Claim>) + Send + 'static) -> Racer {
        let graph = self.t.graph.clone();
        let sys = self.t.sys();
        Box::new(move || {
            async move {
                let store = graph.system_store(&sys).unwrap();
                let mut rec = get_record::<Claim>(&*store, &sys, &Ref::main(), id.into())
                    .await
                    .unwrap()
                    .unwrap();
                f(&mut rec);
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                tx.put(rec).unwrap();
                tx.commit_at(Cause::Human, "edit claim", Vec::new(), ts())
                    .await
                    .unwrap();
            }
            .boxed()
        })
    }

    /// A writer that erases one claim.
    fn erase(&self, id: ClaimId) -> Racer {
        let graph = self.t.graph.clone();
        let sys = self.t.sys();
        Box::new(move || {
            async move {
                let store = graph.system_store(&sys).unwrap();
                let at = Ref::main();
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                let from = store.edges_from(&sys, &at, id.into(), None).await.unwrap();
                let to = store.edges_to(&sys, &at, id.into(), None).await.unwrap();
                for e in from.iter().chain(to.iter()) {
                    tx.unlink(e.id);
                }
                tx.delete_node(id.into());
                tx.commit_at(Cause::Human, "erase claim", Vec::new(), ts())
                    .await
                    .unwrap();
            }
            .boxed()
        })
    }

    /// A writer that adds a claim about `subject` (a save, as ingest makes it): it names the
    /// Tenant pack, the Type pack and the subject's Node pack, in every profile. Its commit is
    /// pushed on `commits`, its claim id on `ids`.
    fn adding(
        &self,
        subject: NodeId,
        n: usize,
        commits: Arc<std::sync::Mutex<Vec<Commit>>>,
        ids: Arc<std::sync::Mutex<Vec<ClaimId>>>,
    ) -> Racer {
        let graph = self.t.graph.clone();
        let sys = self.t.sys();
        let scope = self.t.tenant_scope();
        Box::new(move || {
            async move {
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                let src = Source {
                    id: SourceId::new(),
                    kind: SourceKind::Other("test".into()),
                    uri: None,
                    content: SourceContent::Inline {
                        text: "x".into(),
                        language: "en".into(),
                    },
                    author: None,
                    captured_at: ts(),
                };
                let sid = tx.add_source(Record::new(src)).unwrap();
                let claim = Claim {
                    id: ClaimId::new(),
                    subject,
                    predicate: "p".into(),
                    object: ClaimObject::Value(serde_json::json!(1)),
                    statement: format!("arriving fact {n}"),
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::from_probability(0.95),
                    confidential: false,
                    asserted_at: ts(),
                };
                let id = tx.assert_claim(claim, &[sid], None, &[scope]).unwrap();
                let commit = tx
                    .commit_at(Cause::Human, "claim", Vec::new(), ts())
                    .await
                    .unwrap();
                ids.lock().unwrap().push(id);
                commits.lock().unwrap().push(commit);
            }
            .boxed()
        })
    }

    /// A writer that adds a role (the profiles may then differ).
    fn role(&self) -> Racer {
        let graph = self.t.graph.clone();
        let sys = self.t.sys();
        Box::new(move || {
            async move {
                let role = Role {
                    id: RoleId::new(),
                    name: "late".into(),
                    clearances: labels(&["legal"]),
                };
                let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
                tx.put(Record::new(role)).unwrap();
                tx.commit_at(Cause::Human, "role", Vec::new(), ts())
                    .await
                    .unwrap();
            }
            .boxed()
        })
    }
}

fn is_head_moved(e: &PackError) -> bool {
    matches!(
        e,
        PackError::Graph(GraphError::Store(StoreError::HeadMoved { .. }))
            | PackError::Store(StoreError::HeadMoved { .. })
    )
}

#[tokio::test]
async fn unrelated_writers_again_and_again_cost_no_model_call_and_change_no_pack() {
    for writers in [1usize, 8, 31] {
        let w = world(21, 4).await;
        let reference = world(21, 4).await;
        let sys = reference.t.sys();
        let expected = reference
            .t
            .builder
            .refresh_many(&sys, &reference.commits, ts())
            .await
            .unwrap();
        assert!(!expected.is_empty());

        let planned = w.t.head().await;
        for _ in 0..writers {
            w.race(w.unrelated());
        }
        let packs =
            w.t.builder
                .refresh_many(&w.t.sys(), &w.commits, ts())
                .await
                .unwrap();

        assert_eq!(w.races_left(), 0, "every writer landed before a commit");
        assert_eq!(packs.len(), expected.len());
        assert_eq!(w.calls(), reference.calls(), "{writers} writers");
        assert_eq!(w.calls(), packs.len(), "each pack summarised once");
        assert_eq!(w.shapes().await, reference.shapes().await);
        // The packs say what they were built from: the head they were planned at. They are
        // committed on the head the last writer left.
        for p in w.packs().await {
            assert_eq!(p.built_from, planned);
        }
        let store = w.t.graph.system_store(&w.t.sys()).unwrap();
        let log = store.log(&w.t.sys(), &Ref::main(), 1).await.unwrap();
        assert_eq!(log[0].meta.message, "build packs");
        assert!(w.t.head().await != planned);
    }
}

#[tokio::test]
async fn a_writer_that_changes_one_packs_inputs_costs_a_summary_for_the_packs_that_cite_it_only() {
    let w = world(11, 4).await;
    let (_, claim) = w.claims[1];
    let old = w.statements[&claim].clone();
    w.race(w.unrelated());
    w.race(w.edit(claim, |r| r.value.statement = "changed text".into()));
    w.race(w.unrelated());
    let packs =
        w.t.builder
            .refresh_many(&w.t.sys(), &w.commits, ts())
            .await
            .unwrap();
    let citing = packs
        .iter()
        .filter(|p| p.citations.contains(&claim))
        .count();
    assert!(citing >= 2, "the node's packs, and the organisation's");
    assert!(citing < packs.len());
    assert_eq!(w.calls(), packs.len() + citing);
    // A pack that does not cite the claim was summarised once: its text (the prompt) was sent
    // once. The packs that do were summarised from the old text and again from the new.
    let sent: Vec<String> =
        w.t.model
            .requests()
            .iter()
            .map(|r| r.messages[0].content.clone())
            .collect();
    let written = w.packs().await;
    for p in &written {
        // Packs of equal inputs (the same claims for two profiles) share a text and a call.
        let n = sent.iter().filter(|s| **s == p.summary).count();
        let same = written.iter().filter(|q| q.summary == p.summary).count();
        assert_eq!(n, same, "{:?}", p.target);
        assert!(!p.summary.contains(&old));
        assert_eq!(
            p.summary.contains("changed text"),
            p.citations.contains(&claim)
        );
    }
}

#[tokio::test]
async fn a_claim_retracted_superseded_or_erased_between_plan_and_commit_is_in_no_pack() {
    for how in ["retracted", "superseded", "erased"] {
        let w = world(13, 4).await;
        let (_, claim) = w.claims[0];
        let gone = w.statements[&claim].clone();
        w.race(w.unrelated());
        match how {
            "retracted" => w.race(w.edit(claim, |r| r.value.status = ClaimStatus::Retracted)),
            "superseded" => w.race(w.edit(claim, |r| r.value.status = ClaimStatus::Superseded)),
            _ => w.race(w.erase(claim)),
        }
        w.race(w.unrelated());
        let packs =
            w.t.builder
                .refresh_many(&w.t.sys(), &w.commits, ts())
                .await
                .unwrap();
        assert!(!packs.is_empty());
        for p in packs.iter().chain(w.packs().await.iter()) {
            assert!(!p.citations.contains(&claim), "{how}");
            assert!(!p.summary.contains(&gone), "{how}: {}", p.summary);
        }
    }
}

#[tokio::test]
async fn a_writer_that_changes_the_same_packs_inputs_every_attempt_ends_the_refresh() {
    let w = world(5, 4).await;
    let sys = w.t.sys();
    w.t.builder
        .refresh_many(&sys, &w.commits, ts())
        .await
        .unwrap();
    let before = w.packs().await;
    let calls_before = w.calls();

    // A new claim makes the node's packs stale; a writer then changes the same claim at every
    // commit attempt.
    let s = w.t.tenant_scope();
    let (node, first) = w.claims[0];
    let (_, commit) = w.t.claim(node, "newest fact", 0.9, &[], &[s]).await;
    for i in 0..20 {
        w.race(w.edit(first, move |r| {
            r.value.statement = format!("edit number {i}");
        }));
    }
    let stale =
        w.t.builder
            .stale_keys(&sys, std::slice::from_ref(&commit))
            .await
            .unwrap()
            .len();
    let err =
        w.t.builder
            .refresh_many(&sys, std::slice::from_ref(&commit), ts())
            .await
            .unwrap_err();
    assert!(is_head_moved(&err), "{err:?}");

    // Bounded: one commit attempt for each planning pass, and nothing written.
    assert_eq!(
        *w.store.pack_commits.lock().unwrap(),
        MAX_COMMIT_ATTEMPTS + 1
    );
    assert_eq!(w.races_left(), 20 - MAX_COMMIT_ATTEMPTS);
    assert!(w.calls() - calls_before <= stale * MAX_COMMIT_ATTEMPTS);
    assert_eq!(w.packs().await, before, "the packs are as they were");
}

#[tokio::test]
async fn a_role_added_between_plan_and_commit_plans_every_pack_again_and_asks_nothing_twice() {
    let w = world(7, 3).await;
    w.race(w.role());
    let packs =
        w.t.builder
            .refresh_many(&w.t.sys(), &w.commits, ts())
            .await
            .unwrap();
    assert_eq!(w.calls(), packs.len(), "same prompts, same answers kept");
    assert_eq!(w.races_left(), 0);
}

#[tokio::test]
async fn saves_that_add_claims_to_the_built_packs_cost_one_pass_and_the_next_refresh_has_them() {
    for arriving in [1usize, 6, 25] {
        let w = world(31, 4).await;
        let reference = world(31, 4).await;
        let expected = reference
            .t
            .builder
            .refresh_many(&reference.t.sys(), &reference.commits, ts())
            .await
            .unwrap();
        let planned = w.t.head().await;
        let (subject, _) = w.claims[0];
        let commits = Arc::new(std::sync::Mutex::new(Vec::new()));
        let ids = Arc::new(std::sync::Mutex::new(Vec::new()));
        for n in 0..arriving {
            w.race(w.adding(subject, n, commits.clone(), ids.clone()));
        }

        // Every lost commit is a save that names the Tenant, Type and Node packs: one pass.
        let packs =
            w.t.builder
                .refresh_many(&w.t.sys(), &w.commits, ts())
                .await
                .unwrap();
        assert_eq!(w.races_left(), 0);
        assert_eq!(packs.len(), expected.len(), "{arriving} saves");
        assert_eq!(
            w.calls(),
            packs.len(),
            "{arriving} saves: one summary a pack"
        );
        assert_eq!(*w.store.pack_commits.lock().unwrap(), arriving + 1);
        for p in w.packs().await {
            assert_eq!(
                p.built_from, planned,
                "written as planned: behind, not re-planned"
            );
            assert!(p.citations.iter().all(|c| !ids.lock().unwrap().contains(c)));
        }
        let before = w.packs().await;

        // The next refresh covers the saves' commits and rebuilds exactly the packs they touch.
        let calls = w.calls();
        let commits = commits.lock().unwrap().clone();
        assert_eq!(commits.len(), arriving);
        let again =
            w.t.builder
                .refresh_many(&w.t.sys(), &commits, ts())
                .await
                .unwrap();
        let touched = |p: &Pack| match &p.target {
            PackTarget::Tenant | PackTarget::Type(_) => true,
            PackTarget::Node(n) => *n == subject,
            PackTarget::Goal(_) => false,
        };
        let should = before.iter().filter(|p| touched(p)).count();
        assert!(should > 0);
        assert_eq!(w.calls() - calls, should, "{arriving} saves");
        assert_eq!(again.len(), should);
        let now = w.packs().await;
        let new_ids = ids.lock().unwrap().clone();
        for (old, new) in before.iter().zip(&now) {
            assert_eq!(old.id, new.id);
            if touched(new) {
                assert!(
                    new.citations.iter().any(|c| new_ids.contains(c)),
                    "{:?} cites the new claims",
                    new.target
                );
                assert!(new.built_from != planned);
            } else {
                assert_eq!(old, new, "an untouched pack is left as it was");
            }
        }
    }
}
