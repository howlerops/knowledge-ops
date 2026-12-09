//! Spec 0182: an erase lands while other commits keep landing on `main`.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{ERASE_MAX_COMMITS, ERASED_STATEMENT, Graph, GraphError};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_vault::Vault;

const STATEMENT: &str = "Zebulon prefers invoices in quarterly batches ZQX-STATEMENT-7731";

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

/// What the wrapper lands just before an erase commit goes to the store.
#[derive(Clone)]
enum Noise {
    None,
    /// A raw commit on `main` (no expected head).
    Raw(ChangeSet, CommitMeta),
    /// Another graph over the same store erases this source.
    EraseElsewhere(SourceId),
}

type Script = Box<dyn FnMut(usize) -> Noise + Send>;

#[derive(Default)]
struct Seen {
    node_reads: Vec<NodeId>,
    edge_lists: usize,
    erase_commit_attempts: usize,
}

/// A store that, before the n-th commit whose message starts with "erase source", runs
/// `script(n)`: another writer got there first, so the erase's pinned head is stale.
struct Noisy {
    inner: Arc<MemoryStore>,
    script: Mutex<Script>,
    side: Mutex<Option<(Graph, TenantCtx)>>,
    seen: Mutex<Seen>,
}

impl Noisy {
    fn new(script: Script) -> Arc<Self> {
        Arc::new(Self {
            inner: Arc::new(MemoryStore::new()),
            script: Mutex::new(script),
            side: Mutex::new(None),
            seen: Mutex::new(Seen::default()),
        })
    }

    fn set_script(&self, script: Script) {
        *self.script.lock().unwrap() = script;
        self.seen.lock().unwrap().erase_commit_attempts = 0;
    }

    fn attempts(&self) -> usize {
        self.seen.lock().unwrap().erase_commit_attempts
    }

    fn reads_of(&self, id: NodeId) -> usize {
        self.seen
            .lock()
            .unwrap()
            .node_reads
            .iter()
            .filter(|n| **n == id)
            .count()
    }

    fn edge_lists(&self) -> usize {
        self.seen.lock().unwrap().edge_lists
    }
}

#[async_trait::async_trait]
impl Store for Noisy {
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
        if m.message.starts_with("erase source") {
            let n = {
                let mut seen = self.seen.lock().unwrap();
                seen.erase_commit_attempts += 1;
                seen.erase_commit_attempts - 1
            };
            let noise = (self.script.lock().unwrap())(n);
            match noise {
                Noise::None => {}
                Noise::Raw(changes, meta) => {
                    self.inner.commit(c, b, None, changes, meta).await?;
                }
                Noise::EraseElsewhere(id) => {
                    let side = self.side.lock().unwrap().clone();
                    let (graph, ctx) = side.unwrap();
                    graph.erase_source(&ctx, id, at(60)).await.unwrap();
                }
            }
        }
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
        self.seen.lock().unwrap().node_reads.push(id);
        self.inner.get_node(c, at, id).await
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
        self.inner.nodes_by_type(c, at, ty).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.seen.lock().unwrap().edge_lists += 1;
        self.inner.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.seen.lock().unwrap().edge_lists += 1;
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
}

struct World {
    store: Arc<Noisy>,
    graph: Graph,
    env: Env,
    vault: Vault,
}

async fn world() -> World {
    let store = Noisy::new(Box::new(|_| Noise::None));
    let vault = Vault::in_memory();
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(vault.clone());
    let env = bootstrap_on(&graph).await;
    // The side graph is over the bare store: its commits do not run through the script.
    let side = Graph::new(
        store.inner.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(vault.clone());
    *store.side.lock().unwrap() = Some((side, env.admin_ctx()));
    World {
        store,
        graph,
        env,
        vault,
    }
}

fn source(author: PersonId) -> Record<Source> {
    Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "plain text of a message".to_owned(),
            language: "en".to_owned(),
        },
        author: Some(author),
        captured_at: at(0),
    })
}

fn claim(subject: NodeId, statement: &str) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "prefers".into(),
        object: ClaimObject::Value(serde_json::json!("quarterly ZQX-OBJECT-5521")),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

impl World {
    fn ctx(&self) -> TenantCtx {
        self.env.admin_ctx()
    }

    fn raw(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.env.system_ctx()).unwrap()
    }

    async fn add_source(&self) -> SourceId {
        let ctx = self.ctx();
        let mut tx = self.graph.tx(&ctx, &BranchName::main()).await.unwrap();
        let id = tx.add_source(source(self.env.admin)).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), at(1))
            .await
            .unwrap();
        id
    }

    async fn add_entity(&self, name: &str, sources: &[SourceId]) -> NodeId {
        let mut props = Props::new();
        props.insert("name".to_owned(), serde_json::json!(name));
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Company"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        };
        let id = node.id;
        let mut tx = self
            .graph
            .tx(&self.ctx(), &BranchName::main())
            .await
            .unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "entity", sources.to_vec(), at(2))
            .await
            .unwrap();
        id
    }

    async fn add_claim(&self, subject: NodeId, sources: &[SourceId]) -> ClaimId {
        let mut tx = self
            .graph
            .tx(&self.ctx(), &BranchName::main())
            .await
            .unwrap();
        let id = tx
            .assert_claim(claim(subject, STATEMENT), sources, None, &[])
            .unwrap();
        tx.commit_at(Cause::Human, "claim", sources.to_vec(), at(3))
            .await
            .unwrap();
        id
    }

    /// A source with a claim derived from it (and an entity the claim is about) as ingest
    /// writes them.
    async fn ingest(&self) -> (SourceId, ClaimId, NodeId) {
        let s = self.add_source().await;
        let entity = self.add_entity("Zebulon", &[s]).await;
        let c = self.add_claim(entity, &[s]).await;
        (s, c, entity)
    }

    async fn node(&self, id: NodeId) -> Option<Node> {
        self.raw()
            .get_node(&self.env.system_ctx(), &Ref::main(), id)
            .await
            .unwrap()
    }

    async fn claim(&self, id: ClaimId) -> Record<Claim> {
        let node = self.node(id.into()).await.unwrap();
        Record::<Claim>::from_node(&node).unwrap()
    }

    async fn erase_commits(&self) -> usize {
        self.raw()
            .log(&self.env.system_ctx(), &Ref::main(), usize::MAX)
            .await
            .unwrap()
            .iter()
            .filter(|c| c.meta.message.starts_with("erase source"))
            .count()
    }

    async fn is_tombstone(&self, s: SourceId) -> bool {
        let node = self.node(s.into()).await.unwrap();
        matches!(
            Record::<Source>::from_node(&node).unwrap().value.content,
            SourceContent::Shredded { .. }
        )
    }
}

fn meta(message: &str) -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::System {
            job: "noise".to_owned(),
        },
        message: message.to_owned(),
        derived_from: Vec::new(),
        at: at(5),
    }
}

/// A new source with a claim of its own, as one save writes them.
fn unrelated_save(label: &str) -> (Noise, SourceId, ClaimId) {
    let src = source(PersonId::new());
    let sid = src.value.id;
    let c = claim(NodeId::new(), "an unrelated statement");
    let cid = c.id;
    let mut changes = ChangeSet::new();
    changes.put_record(&src).unwrap();
    let claim_node = Record::new(c).to_node().unwrap();
    let claim_node_id = claim_node.id;
    changes.put_node(claim_node);
    changes.put_edge(Edge::new(DERIVED_FROM, claim_node_id, sid.into()));
    (Noise::Raw(changes, meta(label)), sid, cid)
}

/// Runs the erase of a fresh source with `n` unrelated saves landing before the first `n`
/// commit attempts. Returns the erasure and what the wrapper saw.
struct Harmless {
    w: World,
    erasure: Erasure,
    s: SourceId,
    c: ClaimId,
    entity: NodeId,
    saves: Vec<(SourceId, ClaimId)>,
    /// Reads of the source, claim and entity, and edge lists, right after the erase.
    reads: (Vec<usize>, usize),
}

async fn run_harmless(n: usize) -> Harmless {
    let w = world().await;
    let (s, c, entity) = w.ingest().await;
    let saves: Arc<Mutex<Vec<(SourceId, ClaimId)>>> = Arc::default();
    let log = saves.clone();
    w.store.set_script(Box::new(move |i| {
        if i < n {
            let (noise, sid, cid) = unrelated_save(&format!("save {i}"));
            log.lock().unwrap().push((sid, cid));
            noise
        } else {
            Noise::None
        }
    }));
    let e = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap();
    let saves = saves.lock().unwrap().clone();
    let reads = (
        [s.into(), c.into(), entity]
            .into_iter()
            .map(|id: NodeId| w.store.reads_of(id))
            .collect(),
        w.store.edge_lists(),
    );
    Harmless {
        w,
        erasure: e,
        s,
        c,
        entity,
        saves,
        reads,
    }
}

use ko_graph::Erasure;

#[tokio::test]
async fn an_erase_lands_after_unrelated_saves_without_reading_again() {
    let base = run_harmless(0).await;
    assert_eq!(base.erasure.retracted_claims, vec![base.c]);
    assert!(base.w.node(base.entity).await.is_none());

    for n in [1usize, 5, 40] {
        let h = run_harmless(n).await;
        let (w, e, s, c) = (&h.w, &h.erasure, h.s, h.c);
        assert!(!e.already_erased);
        assert_eq!(e.retracted_claims, vec![c], "n = {n}");
        assert!(e.commit.is_some());
        assert_eq!(
            w.store.attempts(),
            n + 1,
            "one commit per lost race, n = {n}"
        );
        assert_eq!(w.erase_commits().await, 1, "n = {n}");
        assert!(w.is_tombstone(s).await);
        let claim = w.claim(c).await;
        assert_eq!(claim.value.status, ClaimStatus::Retracted);
        assert_eq!(claim.value.statement, ERASED_STATEMENT);
        assert!(w.node(h.entity).await.is_none(), "orphaned entity deleted");
        // The unrelated saves are intact.
        assert_eq!(h.saves.len(), n);
        for (sid, cid) in &h.saves {
            assert!(w.node((*sid).into()).await.is_some());
            let other = w.claim(*cid).await;
            assert_eq!(other.value.status, ClaimStatus::Active);
            assert_ne!(other.value.statement, ERASED_STATEMENT);
        }
        // Nothing the erase read was read again, and no edge list either.
        assert_eq!(h.reads, base.reads, "n = {n}");
    }
}

#[tokio::test]
async fn a_claim_derived_from_the_source_meanwhile_is_retracted_too() {
    let w = world().await;
    let (s, c, _entity) = w.ingest().await;
    // An ingest that finishes late: a new claim citing the source being erased.
    let late = claim(NodeId::new(), "late ZQX-LATE-1");
    let late_id = late.id;
    let mut changes = ChangeSet::new();
    let node = Record::new(late).to_node().unwrap();
    let node_id = node.id;
    changes.put_node(node);
    changes.put_edge(Edge::new(DERIVED_FROM, node_id, s.into()));
    let noise = Noise::Raw(changes, meta("late claim"));
    let mut once = Some(noise);
    w.store
        .set_script(Box::new(move |_| once.take().unwrap_or(Noise::None)));
    let reads_before = w.store.reads_of(s.into());
    let e = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap();
    let got: BTreeSet<_> = e.retracted_claims.iter().copied().collect();
    assert_eq!(got, BTreeSet::from([c, late_id]));
    assert_eq!(w.store.attempts(), 2);
    assert_eq!(w.erase_commits().await, 1);
    let late = w.claim(late_id).await;
    assert_eq!(late.value.status, ClaimStatus::Retracted);
    assert_eq!(late.value.statement, ERASED_STATEMENT);
    // The source was read again.
    assert_eq!(w.store.reads_of(s.into()) - reads_before, 2);
}

#[tokio::test]
async fn a_commit_derived_from_the_source_is_never_harmless() {
    let w = world().await;
    let (s, c, _) = w.ingest().await;
    // A new source written by a commit derived from the one being erased.
    let (noise, sid, _) = unrelated_save("derived save");
    let Noise::Raw(changes, mut m) = noise else {
        unreachable!()
    };
    m.derived_from = vec![s];
    let mut once = Some(Noise::Raw(changes, m));
    w.store
        .set_script(Box::new(move |_| once.take().unwrap_or(Noise::None)));
    let reads_before = w.store.reads_of(s.into());
    let e = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap();
    assert_eq!(e.retracted_claims, vec![c]);
    assert!(w.node(sid.into()).await.is_some());
    // Read again: the source node was read once more than a single pass.
    assert_eq!(w.store.reads_of(s.into()) - reads_before, 2);
}

#[tokio::test]
async fn a_second_living_source_given_meanwhile_keeps_the_claim() {
    let w = world().await;
    let (s, c, entity) = w.ingest().await;
    let other = source(w.env.admin);
    let other_id = other.value.id;
    let mut changes = ChangeSet::new();
    changes.put_record(&other).unwrap();
    changes.put_edge(Edge::new(DERIVED_FROM, c.into(), other_id.into()));
    let mut once = Some(Noise::Raw(changes, meta("second source")));
    w.store
        .set_script(Box::new(move |_| once.take().unwrap_or(Noise::None)));
    let e = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap();
    assert!(e.retracted_claims.is_empty(), "{:?}", e.retracted_claims);
    assert!(w.is_tombstone(s).await);
    let claim = w.claim(c).await;
    assert_eq!(claim.value.status, ClaimStatus::Active);
    assert_eq!(claim.value.statement, STATEMENT);
    // The entity is about a living claim: kept.
    assert!(w.node(entity).await.is_some());
    assert_eq!(w.erase_commits().await, 1);
}

#[tokio::test]
async fn an_erase_of_the_same_source_meanwhile_is_already_erased() {
    let w = world().await;
    let (s, c, _) = w.ingest().await;
    let mut once = Some(Noise::EraseElsewhere(s));
    w.store
        .set_script(Box::new(move |_| once.take().unwrap_or(Noise::None)));
    let e = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap();
    assert!(e.already_erased);
    assert!(e.retracted_claims.is_empty());
    assert!(e.commit.is_none());
    assert_eq!(w.erase_commits().await, 1, "only the other erase wrote");
    assert_eq!(w.claim(c).await.value.status, ClaimStatus::Retracted);
}

#[tokio::test]
async fn out_of_attempts_is_a_typed_error_and_a_repeat_completes_it() {
    let w = world().await;
    let (s, c, entity) = w.ingest().await;
    w.store
        .set_script(Box::new(|i| unrelated_save(&format!("w {i}")).0));
    let err = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap_err();
    assert!(
        matches!(err, GraphError::Store(StoreError::HeadMoved { .. })),
        "{err:?}"
    );
    assert_eq!(w.store.attempts(), ERASE_MAX_COMMITS);
    // The key is gone, the node is still sealed, the claim is still active.
    let opened = w
        .graph
        .open_source(&w.env.system_ctx(), &Ref::main(), s)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        opened.value.content,
        SourceContent::Shredded { .. }
    ));
    assert!(!w.is_tombstone(s).await);
    assert!(
        !w.vault
            .has_key(w.env.tenant, &format!("source:{s}"))
            .await
            .unwrap()
    );
    assert_eq!(w.claim(c).await.value.status, ClaimStatus::Active);
    assert_eq!(w.erase_commits().await, 0);

    // A later call with no interference writes the tombstone and retracts the claim.
    w.store.set_script(Box::new(|_| Noise::None));
    let e = w.graph.erase_source(&w.ctx(), s, at(70)).await.unwrap();
    assert!(!e.already_erased);
    assert_eq!(e.retracted_claims, vec![c]);
    assert!(w.is_tombstone(s).await);
    assert_eq!(w.claim(c).await.value.statement, ERASED_STATEMENT);
    assert!(w.node(entity).await.is_none());
    assert_eq!(w.erase_commits().await, 1);
    // And once more is idempotent.
    let again = w.graph.erase_source(&w.ctx(), s, at(71)).await.unwrap();
    assert!(again.already_erased);
}

#[tokio::test]
async fn out_of_attempts_when_every_commit_touches_what_was_read() {
    let w = world().await;
    let (s, c, _) = w.ingest().await;
    // Each interfering commit gives the claim another (new) source: never harmless.
    w.store.set_script(Box::new(move |_| {
        let other = source(PersonId::new());
        let mut changes = ChangeSet::new();
        changes.put_record(&other).unwrap();
        changes.put_edge(Edge::new(
            DERIVED_FROM,
            NodeId::from(c),
            other.value.id.into(),
        ));
        Noise::Raw(changes, meta("touch"))
    }));
    let err = w.graph.erase_source(&w.ctx(), s, at(50)).await.unwrap_err();
    assert!(matches!(
        err,
        GraphError::Store(StoreError::HeadMoved { .. })
    ));
    assert_eq!(w.store.attempts(), ERASE_MAX_COMMITS);
    w.store.set_script(Box::new(|_| Noise::None));
    // The claim now has living sources: kept, as a fresh read would.
    let e = w.graph.erase_source(&w.ctx(), s, at(70)).await.unwrap();
    assert!(e.retracted_claims.is_empty());
    assert!(w.is_tombstone(s).await);
}

async fn three_sources(w: &World) -> Vec<(SourceId, ClaimId)> {
    let mut out = Vec::new();
    for _ in 0..3 {
        let s = w.add_source().await;
        let entity = w.add_entity("Zebulon", &[s]).await;
        let c = w.add_claim(entity, &[s]).await;
        out.push((s, c));
    }
    out
}

#[tokio::test]
async fn erase_person_erases_every_source_while_the_head_moves() {
    let w = world().await;
    let made = three_sources(&w).await;
    // Every attempt of each erase loses once, unrelated.
    w.store.set_script(Box::new(|i| {
        if i % 2 == 0 {
            unrelated_save(&format!("p {i}")).0
        } else {
            Noise::None
        }
    }));
    let total = w
        .graph
        .erase_person(&w.ctx(), w.env.admin, at(50))
        .await
        .unwrap();
    assert_eq!(total.sources_erased.len(), 3);
    assert_eq!(total.already_erased, 0);
    assert_eq!(total.commits.len(), 3);
    assert_eq!(total.retracted_claims.len(), 3);
    assert_eq!(w.store.attempts(), 6);
    for (s, c) in made {
        assert!(w.is_tombstone(s).await);
        assert_eq!(w.claim(c).await.value.statement, ERASED_STATEMENT);
    }
    assert_eq!(w.erase_commits().await, 3);
}

#[tokio::test]
async fn erase_person_that_runs_out_for_one_source_still_erases_the_rest() {
    let w = world().await;
    let made = three_sources(&w).await;
    // The first source's erase loses every attempt; the others land.
    w.store.set_script(Box::new(|i| {
        if i < ERASE_MAX_COMMITS {
            unrelated_save(&format!("p {i}")).0
        } else {
            Noise::None
        }
    }));
    let err = w
        .graph
        .erase_person(&w.ctx(), w.env.admin, at(50))
        .await
        .unwrap_err();
    assert!(matches!(
        err,
        GraphError::Store(StoreError::HeadMoved { .. })
    ));
    // Exactly one source is still not tombstoned: the one that ran out. Every key is gone.
    let mut open = Vec::new();
    for (s, c) in &made {
        assert!(
            !w.vault
                .has_key(w.env.tenant, &format!("source:{s}"))
                .await
                .unwrap()
        );
        if !w.is_tombstone(*s).await {
            assert_eq!(w.claim(*c).await.value.status, ClaimStatus::Active);
            open.push(*s);
        }
    }
    assert_eq!(open.len(), 1);
    assert_eq!(w.erase_commits().await, 2);

    // The caller learns what was done from a repeated call: two already erased, one now.
    w.store.set_script(Box::new(|_| Noise::None));
    let total = w
        .graph
        .erase_person(&w.ctx(), w.env.admin, at(80))
        .await
        .unwrap();
    assert_eq!(total.sources_erased, open);
    assert_eq!(total.already_erased, 2);
    assert_eq!(total.already_erased_sources.len(), 2);
    assert_eq!(total.retracted_claims.len(), 1);
    for (s, c) in made {
        assert!(w.is_tombstone(s).await);
        assert_eq!(w.claim(c).await.value.status, ClaimStatus::Retracted);
    }
    assert_eq!(w.erase_commits().await, 3);
}
