#![allow(clippy::unwrap_used)]
//! Spec 0165: the kept sets of conflict detection (0161) and packs (0156) live as long as the
//! `Runtime`, not as long as one job. A counting store logs every read; two ingest groups of one
//! tenant run by one `Worker` as separate jobs. Offline and deterministic: a mock model, no
//! sleeps; the concurrency tests use gates the test opens.

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use ko_worker::{Job, JobQueue, MAX_COALESCED_SOURCES, Runtime, Worker};
use serde_json::json;

/// A rendezvous the test controls: the held call says it arrived, then waits to be let go.
struct Gate {
    entered: tokio::sync::Semaphore,
    open: tokio::sync::Semaphore,
    /// Holds only a call made while this is true (always, when `None`).
    when: Option<Box<dyn Fn() -> bool + Send + Sync>>,
}

impl Gate {
    /// Waits until a call is held.
    async fn held(&self) {
        self.entered.acquire().await.unwrap().forget();
    }
    /// Lets the held call go.
    fn open(&self) {
        self.open.add_permits(1);
    }
}

/// A store over the env's `MemoryStore` that logs every call.
struct Counting {
    inner: Arc<MemoryStore>,
    log: Mutex<Vec<Call>>,
    /// The subject of every `Claim` by `subject` read, as text.
    subjects: Mutex<Vec<String>>,
    /// The next `log` read waits here (one shot); see [`Gate`].
    gate: Mutex<Option<Arc<Gate>>>,
}

#[derive(Clone, Debug)]
struct Call {
    /// `nodes_by_type Claim`, `get_nodes`, `edges_from`, ...
    what: String,
}

impl Counting {
    fn new(inner: Arc<MemoryStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            log: Mutex::default(),
            subjects: Mutex::default(),
            gate: Mutex::default(),
        })
    }
    fn note(&self, what: String) {
        self.log.lock().unwrap().push(Call { what });
    }
    fn note_listing(&self, what: String) {
        self.note(what);
    }
    fn take_subjects(&self) -> Vec<String> {
        std::mem::take(&mut *self.subjects.lock().unwrap())
    }
    /// Holds the first `log` read made while `when` is true (`None`: the next one).
    fn arm_when(&self, when: Option<Box<dyn Fn() -> bool + Send + Sync>>) -> Arc<Gate> {
        let gate = Arc::new(Gate {
            entered: tokio::sync::Semaphore::new(0),
            open: tokio::sync::Semaphore::new(0),
            when,
        });
        *self.gate.lock().unwrap() = Some(gate.clone());
        gate
    }
    fn take(&self) -> Vec<Call> {
        std::mem::take(&mut *self.log.lock().unwrap())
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
        self.note("merge".into());
        self.inner.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.note("get_commit".into());
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.note("log".into());
        let gate = {
            let mut slot = self.gate.lock().unwrap();
            match &*slot {
                Some(g) if g.when.as_ref().is_none_or(|f| f()) => slot.take(),
                _ => None,
            }
        };
        if let Some(gate) = gate {
            gate.entered.add_permits(1);
            gate.open.acquire().await.unwrap().forget();
        }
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
        self.note("get_node".into());
        self.inner.get_node(c, at, id).await
    }
    async fn get_nodes(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        self.note("get_nodes".into());
        self.inner.get_nodes(c, at, ids).await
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
        self.note_listing(format!("nodes_by_type {}", ty.as_str()));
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
        if ty.as_str() == "Claim" && key == "subject" {
            self.subjects
                .lock()
                .unwrap()
                .push(value.as_str().unwrap_or_default().to_owned());
        }
        self.inner.nodes_by_prop(c, at, ty, key, value).await
    }
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!(
            "nodes_by_prop_path {} {}",
            ty.as_str(),
            path.join(".")
        ));
        self.inner.nodes_by_prop_path(c, at, ty, path, value).await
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

// ---- the world -----------------------------------------------------------------------------

/// Peers linked to Acme by an edge, each the subject of one claim.
const PEERS: usize = 40;
/// Open conflicts among the first peers' claims, so a pack has some to list.
const OPEN: usize = 3;

fn uid(kind: u128, i: usize) -> uuid::Uuid {
    uuid::Uuid::from_u128((kind << 100) | (i as u128 + 1))
}

fn acme_id() -> NodeId {
    NodeId::from_uuid(uid(1, 0))
}

fn peer_id(i: usize) -> NodeId {
    NodeId::from_uuid(uid(2, i))
}

/// How the runtime of a world keeps its sets.
#[derive(Clone, Copy)]
enum Kept {
    Off,
    On,
    /// At most this many tenants.
    Cap(usize),
}

struct World {
    e: Env,
    t: T,
    reads: Arc<Counting>,
    worker: Worker,
}

/// What one ingest group did.
struct Group {
    calls: Vec<Call>,
    /// The subjects of the `Claim` by `subject` reads, in order.
    subjects: Vec<String>,
    sources: Vec<SourceId>,
}

impl Group {
    fn count(&self, what: &str) -> usize {
        self.calls.iter().filter(|c| c.what == what).count()
    }
    fn by_subject(&self) -> usize {
        self.count("nodes_by_prop Claim subject")
    }
    fn by_status(&self) -> usize {
        self.count("nodes_by_prop Conflict status")
    }
}

fn configure(rt: Runtime, kept: Kept) -> Runtime {
    match kept {
        Kept::Off => rt.with_kept_sets(false),
        Kept::On => rt.with_kept_sets(true),
        Kept::Cap(n) => rt.with_kept_tenants(n),
    }
}

/// Seeds `t` with Acme linked to `PEERS` companies, each the subject of one claim; the first
/// `OPEN` have a second, contradicting claim and an open conflict. Ids are fixed.
async fn seed(t: &T, peers: usize) {
    let scope = t.tenant_scope().await;
    let claim = |n: usize, subject: NodeId, text: &str, value: &str| Claim {
        id: ClaimId::from_uuid(uid(3, n)),
        subject,
        predicate: "terms".to_owned(),
        object: ClaimObject::Value(json!(value)),
        statement: text.to_owned(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::from_probability(0.8),
        confidential: false,
        asserted_at: ts(),
    };
    let mut tx = t.graph().tx(&t.sys(), &BranchName::main()).await.unwrap();
    let source = tx
        .add_source(
            Record::new(Source {
                id: SourceId::from_uuid(uid(4, 0)),
                kind: SourceKind::InterviewTurn,
                uri: None,
                content: SourceContent::Inline {
                    text: "seed".to_owned(),
                    language: "en".to_owned(),
                },
                author: None,
                captured_at: ts(),
            })
            .with_scope(scope),
        )
        .unwrap();
    let company = |id: NodeId, name: &str| Node {
        id,
        ty: TypeName::new("Company"),
        props: [("name".to_owned(), json!(name))].into_iter().collect(),
        labels: LabelSet::empty(),
        scopes: [scope].into_iter().collect(),
    };
    tx.put_node(company(acme_id(), "Acme")).unwrap();
    for i in 0..peers {
        let peer = peer_id(i);
        tx.put_node(company(peer, &format!("Peer {i}"))).unwrap();
        tx.link("partner_of", acme_id(), peer);
        let first = tx
            .assert_claim(
                claim(2 * i, peer, &format!("Peer {i} terms net30."), "net30"),
                &[source],
                None,
                &[scope],
            )
            .unwrap();
        if i < OPEN {
            let second = tx
                .assert_claim(
                    claim(2 * i + 1, peer, &format!("Peer {i} terms net60."), "net60"),
                    &[source],
                    None,
                    &[scope],
                )
                .unwrap();
            let mut rec = Record::new(Conflict {
                id: ConflictId::from_uuid(uid(5, i)),
                claims: vec![first, second],
                status: ConflictStatus::Open,
                owner: None,
                summary: format!("Peer {i} terms differ"),
                resolution: None,
                opened_at: ts(),
            });
            rec.scopes = [scope].into_iter().collect();
            tx.put(rec).unwrap();
        }
    }
    tx.commit_at(Cause::Human, "seed", Vec::new(), ts())
        .await
        .unwrap();
}

/// A tenant "acme-co" seeded as above, over a counting store, run by a worker that coalesces.
async fn world(kept: Kept) -> World {
    world_of(kept, PEERS).await
}

/// Like [`world`] with `peers` companies linked to Acme.
async fn world_of(kept: Kept, peers: usize) -> World {
    let mut e = env();
    let chat = fact_chat();
    e.chat = chat.clone();
    e.models = ko_models::ModelSet::offline(chat);
    let reads = Counting::new(e.store.clone());
    e.rt = configure(e.runtime_over(reads.clone(), Setup::default()), kept);
    let t = e.tenant("acme-co").await;
    seed(&t, peers).await;
    let worker = Worker::new(e.rt.clone()).with_max_coalesced(MAX_COALESCED_SOURCES);
    World {
        e,
        t,
        reads,
        worker,
    }
}

/// Queues the sources "Fact k: ..." of `ks` for `t` as separate saves.
async fn queue_group(e: &Env, t: &T, ks: std::ops::Range<usize>) -> Vec<SourceId> {
    let mut sources = Vec::new();
    for k in ks {
        let source = t
            .source(&format!("Fact {k}: Acme attr_{k} is value_{k}."), None)
            .await;
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![source],
                cause: Cause::Human,
            })
            .await
            .unwrap();
        sources.push(source);
    }
    sources
}

/// One ingest group of `t`: the saves queued, run to idle by `worker` as one coalesced job.
async fn run_group(
    e: &Env,
    reads: &Counting,
    worker: &Worker,
    t: &T,
    ks: std::ops::Range<usize>,
) -> Group {
    let sources = queue_group(e, t, ks).await;
    reads.take();
    reads.take_subjects();
    worker.run_until_idle(ts()).await;
    assert!(
        e.queue.dead().await.is_empty(),
        "{:?}",
        e.queue.dead().await
    );
    assert!(e.queue.unfinished().await.is_empty());
    Group {
        calls: reads.take(),
        subjects: reads.take_subjects(),
        sources,
    }
}

async fn group(w: &World, ks: std::ops::Range<usize>) -> Group {
    // Boxed: a debug build keeps every future of a test on one 2 MB stack.
    Box::pin(run_group(&w.e, &w.reads, &w.worker, &w.t, ks)).await
}

/// Peers (by number) among the subjects `g` read by `subject`.
fn peers_read(g: &Group) -> std::collections::BTreeSet<usize> {
    (0..PEERS)
        .filter(|i| g.subjects.contains(&peer_id(*i).to_string()))
        .collect()
}

// ---- 1. the second group does not read what the first one read ----------------------------

#[tokio::test]
async fn the_second_group_reads_by_subject_for_its_own_claims_and_no_status() {
    let off = world(Kept::Off).await;
    let on = world(Kept::On).await;
    for (name, w) in [("off", &off), ("on", &on)] {
        let g1 = group(w, 0..6).await;
        let g2 = group(w, 6..12).await;
        let g3 = group(w, 12..18).await;
        println!(
            "kept {name}: Claim by subject {} / {} / {}, Conflict by status {} / {} / {}, \
             peers read {} / {} / {} of {PEERS}",
            g1.by_subject(),
            g2.by_subject(),
            g3.by_subject(),
            g1.by_status(),
            g2.by_status(),
            g3.by_status(),
            peers_read(&g1).len(),
            peers_read(&g2).len(),
            peers_read(&g3).len(),
        );
        if name == "off" {
            // As before 0165: every group reads every linked subject and the open conflicts again.
            for g in [&g1, &g2, &g3] {
                assert_eq!(peers_read(g).len(), PEERS);
                assert!(g.by_subject() >= PEERS, "{}", g.by_subject());
                assert!(g.by_status() >= 2, "{}", g.by_status());
            }
        } else {
            // The first group is cold: it reads what it needs.
            assert_eq!(peers_read(&g1).len(), PEERS);
            assert!(g1.by_status() >= 2);
            // The next ones read the subject of their new claims (Acme), the subjects of the open
            // conflicts (the sweep looks at the claims about them: OPEN peers) and nothing that
            // is only linked; and no conflict by status.
            let allowed: std::collections::BTreeSet<usize> = (0..OPEN).collect();
            for g in [&g2, &g3] {
                assert_eq!(peers_read(g), allowed, "only the peers of open conflicts");
                assert_eq!(g.by_status(), 0, "the open conflicts are carried");
                assert!(
                    g.by_subject() <= 1 + OPEN + 8,
                    "reads by subject grew with the linked nodes: {}",
                    g.by_subject()
                );
                // Acme, the one subject of the new claims, is read by conflict detection.
                assert!(g.subjects.contains(&acme_id().to_string()));
            }
        }
    }
}

// ---- 2. the same results with the sets on and off ---------------------------------------------

/// What a tenant holds, without the random ids of what a run made: claims, conflicts (status and
/// the statements of their claims) and packs (target, summary, cited statements, open conflicts).
async fn signature(t: &T) -> String {
    let claims = t.claims().await;
    let said: BTreeMap<ClaimId, String> = claims
        .iter()
        .map(|c| (c.value.id, c.value.statement.clone()))
        .collect();
    let mut rows: Vec<String> = claims
        .iter()
        .map(|c| format!("claim {} {:?}", c.value.statement, c.value.status))
        .collect();
    let named = |ids: &[ClaimId]| {
        let mut v: Vec<&str> = ids.iter().map(|i| said[i].as_str()).collect();
        v.sort();
        v.join(" | ")
    };
    let conflicts = t.all::<Conflict>().await;
    let by_conflict: BTreeMap<ConflictId, String> = conflicts
        .iter()
        .map(|c| (c.value.id, named(&c.value.claims)))
        .collect();
    for c in &conflicts {
        rows.push(format!(
            "conflict {:?} {}",
            c.value.status,
            named(&c.value.claims)
        ));
    }
    for p in t.all::<Pack>().await {
        let mut open: Vec<&str> = p
            .value
            .open_conflicts
            .iter()
            .map(|c| by_conflict[c].as_str())
            .collect();
        open.sort();
        rows.push(format!(
            "pack {:?} {:?} {} [{}] open [{}]",
            p.value.target,
            p.value.label_set,
            p.value.summary,
            named(&p.value.citations),
            open.join("; ")
        ));
    }
    rows.sort();
    rows.join("\n")
}

/// The model requests made, as (purpose, sorted lines without their numbers), sorted: the order
/// of concurrent calls and of candidates does not matter, what is asked does.
fn requests(chat: &ko_models::MockChat) -> Vec<String> {
    let mut out: Vec<String> = chat
        .requests()
        .iter()
        .map(|r| {
            let mut lines: Vec<String> = r
                .messages
                .iter()
                .flat_map(|m| m.content.lines())
                .map(
                    |l| match l.strip_prefix('[').and_then(|x| x.split_once("] ")) {
                        Some((n, rest)) if n.chars().all(|c| c.is_ascii_digit()) => rest.to_owned(),
                        _ => l.to_owned(),
                    },
                )
                .collect();
            lines.sort();
            format!("{:?}: {}", r.purpose, lines.join("\n"))
        })
        .collect();
    out.sort();
    out
}

/// A new claim about peer `i` that contradicts its terms, written straight to the graph and then
/// checked by the tenant's own conflict engine (as a `Detect` job or a request would).
async fn contradict(w: &World, i: usize) {
    let scope = w.t.tenant_scope().await;
    let id = ClaimId::new();
    let mut tx =
        w.t.graph()
            .tx(&w.t.sys(), &BranchName::main())
            .await
            .unwrap();
    tx.assert_claim(
        Claim {
            id,
            subject: peer_id(i),
            predicate: "terms".to_owned(),
            object: ClaimObject::Value(json!("net90")),
            statement: format!("Peer {i} terms net90."),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(0.8),
            confidential: false,
            asserted_at: ts(),
        },
        &[SourceId::from_uuid(uid(4, 0))],
        None,
        &[scope],
    )
    .unwrap();
    tx.commit_at(Cause::Human, "new claim", Vec::new(), ts())
        .await
        .unwrap();
    // The tenant runtime of a request: another object than the jobs', the same runtime's sets.
    let rt = w.e.rt.tenant(w.t.id()).await.unwrap();
    rt.conflicts
        .detect(&w.t.sys(), &BranchName::main(), &[id], ts())
        .await
        .unwrap();
}

#[tokio::test]
async fn results_are_identical_with_the_kept_sets_on_and_off() {
    // Few enough claims that no conflict check is cut at its 12 candidates: which candidates a cut
    // keeps depends on the order of random claim ids (the extractor makes them), not on the sets,
    // and two runs with the sets off would then differ from each other.
    let mut seen = Vec::new();
    for kept in [Kept::Off, Kept::On, Kept::Cap(1)] {
        let w = world_of(kept, 4).await;
        group(&w, 0..2).await;
        contradict(&w, 3).await;
        group(&w, 2..3).await;
        contradict(&w, 1).await;
        let sig = signature(&w.t).await;
        assert!(sig.contains("conflict Open Peer 3 terms net30. | Peer 3 terms net90."));
        assert!(sig.lines().filter(|l| l.starts_with("pack ")).count() >= 3);
        seen.push((sig, requests(&w.e.chat)));
    }
    assert_eq!(seen[0].0, seen[1].0, "claims, conflicts, packs: on");
    assert_eq!(seen[0].0, seen[2].0, "claims, conflicts, packs: cap 1");
    assert_eq!(seen[0].1, seen[1].1, "model requests: on");
    assert_eq!(seen[0].1, seen[2].1, "model requests: cap 1");
    assert!(
        seen[0].1.len() > 15,
        "{} requests: the test must ask something",
        seen[0].1.len()
    );
}

// ---- 3. a purge drops what lasts ----------------------------------------------------------

/// Runs jobs one at a time until one of `kind` has ended.
async fn run_until(w: &World, kind: &str) {
    for _ in 0..200 {
        let next =
            w.e.queue
                .unfinished()
                .await
                .first()
                .map(|q| q.job.kind().to_owned());
        assert!(
            Box::pin(w.worker.run_once(ts())).await,
            "no {kind} job came"
        );
        if next.as_deref() == Some(kind) {
            return;
        }
    }
    panic!("no {kind} job in 200 jobs");
}

#[tokio::test]
async fn after_the_purge_job_nothing_erased_is_held_and_the_next_job_reads_afresh() {
    let w = world(Kept::On).await;
    let kept = w.e.rt.kept_sets().unwrap().clone();
    let tenant = w.t.id();
    let first = group(&w, 0..6).await;
    let second = group(&w, 6..12).await;
    assert!(second.by_subject() < first.by_subject() / 3, "warm before");
    assert_eq!(second.by_status(), 0);

    // The claim of "Fact 2" is held by id, and so are the open conflicts.
    let erased =
        w.t.claims()
            .await
            .into_iter()
            .find(|c| c.value.statement == "Acme attr_2 is value_2.")
            .unwrap()
            .value
            .id;
    assert!(kept.conflicts.holds_claim(tenant, erased));
    assert!(kept.conflicts.sizes(tenant).is_some());
    assert!(kept.packs.open_conflicts(tenant).is_some());

    w.t.rt
        .erase_source(&w.t.admin_ctx(), first.sources[2], ts())
        .await
        .unwrap();
    run_until(&w, "purge_erased").await;
    // The purge job has ended: nothing of the tenant is kept, so nothing of the claim.
    assert!(!kept.conflicts.holds_claim(tenant, erased));
    assert!(kept.conflicts.sizes(tenant).is_none());
    assert_eq!(kept.conflicts.tenants(), 0);
    assert!(kept.packs.open_conflicts(tenant).is_none());
    assert_eq!(kept.packs.tenants(), 0);
    assert!(
        matches!(
            w.t.graph()
                .purge_state(&w.t.sys(), first.sources[2])
                .await
                .unwrap()
                .unwrap()
                .purge,
            ko_graph::PurgeStatus::Done { .. }
        ),
        "the purge ran"
    );
    w.worker.run_until_idle(ts()).await;

    // The next job reads afresh: every linked subject and the open conflicts again.
    let after = group(&w, 12..18).await;
    println!(
        "after the purge: Claim by subject {}, by status {}, peers read {}",
        after.by_subject(),
        after.by_status(),
        peers_read(&after).len()
    );
    assert_eq!(peers_read(&after).len(), PEERS, "read afresh");
    assert!(after.by_status() >= 2);
    // And the group after that is warm again.
    let warm = group(&w, 18..24).await;
    assert_eq!(peers_read(&warm), (0..OPEN).collect());
    assert_eq!(warm.by_status(), 0);
}

// ---- 4. two runtimes share nothing ----------------------------------------------------------

#[tokio::test]
async fn two_runtimes_over_one_store_share_nothing() {
    let a = world(Kept::On).await;
    // A second runtime over the same store, queue and tenants.
    let rt_b = configure(
        a.e.runtime_over(a.reads.clone(), Setup::default()),
        Kept::On,
    );
    let worker_b = Worker::new(rt_b.clone()).with_max_coalesced(MAX_COALESCED_SOURCES);
    let tenant = a.t.id();

    group(&a, 0..6).await;
    let warm_a = group(&a, 6..12).await;
    assert_eq!(peers_read(&warm_a).len(), OPEN);
    let kept_a = a.e.rt.kept_sets().unwrap();
    let kept_b = rt_b.kept_sets().unwrap();
    assert!(kept_a.conflicts.sizes(tenant).is_some());
    assert!(
        kept_b.conflicts.sizes(tenant).is_none(),
        "B holds nothing of A's"
    );
    assert_eq!(kept_b.packs.tenants(), 0);

    // B's first group is cold although A is warm.
    let cold_b = run_group(&a.e, &a.reads, &worker_b, &a.t, 12..18).await;
    assert_eq!(peers_read(&cold_b).len(), PEERS);
    assert!(cold_b.by_status() >= 2);
    assert!(kept_b.conflicts.sizes(tenant).is_some());

    // Forgetting in B leaves A's alone, and a clone of a runtime is the same runtime.
    let size = kept_a.conflicts.sizes(tenant);
    kept_b.forget_tenant(tenant);
    assert_eq!(kept_a.conflicts.sizes(tenant), size);
    assert!(kept_b.conflicts.sizes(tenant).is_none());
    let clone = a.e.rt.clone();
    clone.kept_sets().unwrap().forget_tenant(tenant);
    assert!(
        kept_a.conflicts.sizes(tenant).is_none(),
        "a clone shares the sets"
    );
}

// ---- 5. two tasks of one tenant at once ---------------------------------------------------------

#[tokio::test]
async fn two_tasks_of_one_tenant_at_once_never_wait_for_each_other() {
    let w = world(Kept::On).await;
    let kept = w.e.rt.kept_sets().unwrap().clone();
    let tenant = w.t.id();
    group(&w, 0..6).await;
    group(&w, 6..12).await;
    assert!(kept.conflicts.sizes(tenant).is_some());
    assert!(kept.packs.open_conflicts(tenant).is_some());
    // The head has moved since the sets were last at it: the next user must bring them forward.
    let newest =
        w.t.claims()
            .await
            .into_iter()
            .find(|c| c.value.statement == "Acme attr_11 is value_11.")
            .unwrap()
            .value
            .id;

    let a = Arc::new(w.e.rt.tenant(tenant).await.unwrap());
    let b = w.e.rt.tenant(tenant).await.unwrap();
    let sys = w.t.sys();

    // Task A takes the conflict memory and stops where it reads the log with it in hand.
    let probe = kept.clone();
    let gate = w
        .reads
        .arm_when(Some(Box::new(move || probe.conflicts.tenants() == 0)));
    let task = {
        let a = a.clone();
        let sys = sys.clone();
        tokio::spawn(async move {
            a.conflicts
                .detect(&sys, &BranchName::main(), &[newest], ts())
                .await
                .map(|d| d.conflicts.len())
        })
    };
    gate.held().await;
    assert_eq!(
        kept.conflicts.tenants(),
        0,
        "A holds the memory out of the set"
    );

    // Task B, the same tenant, meanwhile: finds nothing kept, reads as before, does not wait for
    // A (a hang here is the failure), and ends with the same answer.
    let b_result = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        b.conflicts
            .detect(&sys, &BranchName::main(), &[newest], ts()),
    )
    .await
    .expect("B waited for A")
    .unwrap();
    // B also builds packs meanwhile (the pack set is untouched by A's hold on the other one).
    let head =
        w.t.store()
            .resolve(&sys, &ko_store::Ref::main())
            .await
            .unwrap();
    let commit = w.t.store().get_commit(&sys, &head).await.unwrap();
    tokio::time::timeout(
        std::time::Duration::from_secs(60),
        b.packs.refresh(&sys, &commit, ts()),
    )
    .await
    .expect("pack refresh waited for A")
    .unwrap();

    gate.open();
    let a_result = task.await.unwrap().unwrap();
    assert_eq!(a_result, b_result.conflicts.len(), "the same answer");

    // Whoever gave back last has left a set that is right: the next group is warm and correct.
    assert!(kept.conflicts.sizes(tenant).is_some());
    let next = group(&w, 12..18).await;
    assert_eq!(peers_read(&next), (0..OPEN).collect());
    assert_eq!(next.by_status(), 0);
}

#[tokio::test]
async fn two_pack_readers_of_one_tenant_at_once() {
    let w = world(Kept::On).await;
    let kept = w.e.rt.kept_sets().unwrap().clone();
    let tenant = w.t.id();
    group(&w, 0..6).await;
    group(&w, 6..12).await;
    assert!(kept.packs.open_conflicts(tenant).is_some());
    let sys = w.t.sys();
    let a = Arc::new(w.e.rt.tenant(tenant).await.unwrap());
    let b = w.e.rt.tenant(tenant).await.unwrap();
    let head =
        w.t.store()
            .resolve(&sys, &ko_store::Ref::main())
            .await
            .unwrap();
    let commit = w.t.store().get_commit(&sys, &head).await.unwrap();

    // A new commit, so a later reader has to bring the pack set forward (reads the log).
    contradict(&w, 9).await;
    // Held at the first log read made while no pack set is in place: A has taken it.
    let probe = kept.clone();
    let gate = w
        .reads
        .arm_when(Some(Box::new(move || probe.packs.tenants() == 0)));
    let task = {
        let a = a.clone();
        let sys = sys.clone();
        let commit = commit.clone();
        tokio::spawn(async move {
            let head = a.graph.system_store(&sys).unwrap();
            let now = head.resolve(&sys, &ko_store::Ref::main()).await.unwrap();
            let latest = head.get_commit(&sys, &now).await.unwrap();
            a.packs
                .refresh_many(&sys, &[commit, latest], ts())
                .await
                .map(|p| p.len())
        })
    };
    gate.held().await;
    assert_eq!(
        kept.packs.tenants(),
        0,
        "A holds the pack set out of the kept sets"
    );
    // B reads the same tenant's conflicts while A holds the set out; it does not wait.
    let now =
        w.t.store()
            .resolve(&sys, &ko_store::Ref::main())
            .await
            .unwrap();
    let latest = w.t.store().get_commit(&sys, &now).await.unwrap();
    let from_b = tokio::time::timeout(
        std::time::Duration::from_secs(60),
        b.packs.refresh_many(&sys, &[commit, latest], ts()),
    )
    .await
    .expect("B waited for A")
    .unwrap();
    gate.open();
    let from_a = task.await.unwrap().unwrap();
    println!("packs built: A {from_a}, B {}", from_b.len());
    assert!(kept.packs.open_conflicts(tenant).is_some(), "a set is back");
    // Nothing is left stale: the packs both built are current, whoever wrote them.
    let now =
        w.t.store()
            .resolve(&sys, &ko_store::Ref::main())
            .await
            .unwrap();
    let latest = w.t.store().get_commit(&sys, &now).await.unwrap();
    let again = b.packs.refresh(&sys, &latest, ts()).await.unwrap();
    assert!(again.is_empty(), "{} packs still stale", again.len());
}

// ---- 6. the tenant cap -------------------------------------------------------------------------

#[tokio::test]
async fn the_tenant_cap_evicts_and_the_evicted_tenant_is_still_right() {
    // Two tenants, a cap of one: each group of one tenant evicts the other.
    let mut results = Vec::new();
    for kept in [Kept::Off, Kept::Cap(1)] {
        let w = world(kept).await;
        let other = w.e.tenant("beta-co").await;
        seed(&other, PEERS).await;
        let a = &w.t;
        run_group(&w.e, &w.reads, &w.worker, a, 0..6).await;
        run_group(&w.e, &w.reads, &w.worker, &other, 0..6).await;
        let a2 = run_group(&w.e, &w.reads, &w.worker, a, 6..12).await;
        let b2 = run_group(&w.e, &w.reads, &w.worker, &other, 6..12).await;
        if let Some(sets) = w.e.rt.kept_sets() {
            assert_eq!(sets.max_tenants(), 1);
            assert!(sets.conflicts.tenants() <= 1);
            assert!(sets.packs.tenants() <= 1);
            // Evicted by the other tenant's run: both read their linked subjects afresh.
            assert_eq!(
                peers_read(&a2).len(),
                PEERS,
                "evicted tenant A is cold again"
            );
            assert_eq!(
                peers_read(&b2).len(),
                PEERS,
                "evicted tenant B is cold again"
            );
            assert!(a2.by_status() >= 2 && b2.by_status() >= 2);
        }
        results.push((signature(a).await, signature(&other).await));
    }
    assert_eq!(results[0].0, results[1].0, "tenant A: same with the cap");
    assert_eq!(results[0].1, results[1].1, "tenant B: same with the cap");
    // One tenant alone under the cap stays warm.
    let w = world(Kept::Cap(1)).await;
    group(&w, 0..6).await;
    let warm = group(&w, 6..12).await;
    assert_eq!(peers_read(&warm).len(), OPEN);
}

#[tokio::test]
async fn the_default_cap_is_32_tenants_and_off_keeps_nothing() {
    let w = world(Kept::On).await;
    assert_eq!(w.e.rt.kept_sets().unwrap().max_tenants(), 32);
    assert_eq!(ko_worker::KeptSets::DEFAULT_MAX_TENANTS, 32);
    let off = world(Kept::Off).await;
    assert!(off.e.rt.kept_sets().is_none());
    group(&off, 0..4).await;
    group(&off, 4..8).await;
}

// ---- 7. a set held while the tenant is forgotten is not given back ---------------------------

#[tokio::test]
async fn a_set_held_across_a_purge_is_dropped_not_given_back() {
    let w = world(Kept::On).await;
    let kept = w.e.rt.kept_sets().unwrap().clone();
    let tenant = w.t.id();
    group(&w, 0..6).await;
    group(&w, 6..12).await;
    contradict(&w, 9).await;
    let newest =
        w.t.claims()
            .await
            .into_iter()
            .find(|c| c.value.statement == "Acme attr_11 is value_11.")
            .unwrap()
            .value
            .id;
    let a = Arc::new(w.e.rt.tenant(tenant).await.unwrap());
    let sys = w.t.sys();

    let probe = kept.clone();
    let gate = w
        .reads
        .arm_when(Some(Box::new(move || probe.conflicts.tenants() == 0)));
    let task = {
        let (a, sys) = (a.clone(), sys.clone());
        tokio::spawn(async move {
            a.conflicts
                .detect(&sys, &BranchName::main(), &[newest], ts())
                .await
                .unwrap()
        })
    };
    gate.held().await;
    // The purge runs now (it forgets the tenant) while A holds the memory it took before.
    kept.forget_tenant(tenant);
    gate.open();
    task.await.unwrap();
    assert!(
        kept.conflicts.sizes(tenant).is_none(),
        "A gave back what it took before the purge"
    );
    // The next run starts afresh and keeps its own.
    group(&w, 12..14).await;
    assert!(kept.conflicts.sizes(tenant).is_some());

    // The same for the pack set.
    let a = Arc::new(w.e.rt.tenant(tenant).await.unwrap());
    contradict(&w, 11).await;
    let probe = kept.clone();
    let gate = w
        .reads
        .arm_when(Some(Box::new(move || probe.packs.tenants() == 0)));
    let task = {
        let (a, sys) = (a.clone(), sys.clone());
        tokio::spawn(async move {
            let store = a.graph.system_store(&sys).unwrap();
            let head = store.resolve(&sys, &ko_store::Ref::main()).await.unwrap();
            let commit = store.get_commit(&sys, &head).await.unwrap();
            a.packs.refresh(&sys, &commit, ts()).await.unwrap().len()
        })
    };
    gate.held().await;
    kept.forget_tenant(tenant);
    w.reads.take();
    gate.open();
    task.await.unwrap();
    // What A took before the purge was not given back: the rest of its refresh read the open
    // conflicts by status again (a set given back would have answered without a read).
    let calls = w.reads.take();
    let status = calls
        .iter()
        .filter(|c| c.what == "nodes_by_prop Conflict status")
        .count();
    assert!(status >= 2, "{status} status reads after the purge");
}

// ---- 8. a cancelled run leaves nothing half done -------------------------------------------------

#[tokio::test]
async fn a_cancelled_run_drops_what_it_took() {
    let w = world(Kept::On).await;
    let kept = w.e.rt.kept_sets().unwrap().clone();
    let tenant = w.t.id();
    group(&w, 0..6).await;
    group(&w, 6..12).await;
    contradict(&w, 9).await;
    let newest =
        w.t.claims()
            .await
            .into_iter()
            .find(|c| c.value.statement == "Acme attr_11 is value_11.")
            .unwrap()
            .value
            .id;
    let a = Arc::new(w.e.rt.tenant(tenant).await.unwrap());
    let sys = w.t.sys();
    let probe = kept.clone();
    let gate = w
        .reads
        .arm_when(Some(Box::new(move || probe.conflicts.tenants() == 0)));
    let task = {
        let (a, sys) = (a.clone(), sys.clone());
        tokio::spawn(async move {
            a.conflicts
                .detect(&sys, &BranchName::main(), &[newest], ts())
                .await
        })
    };
    gate.held().await;
    // The run is cancelled while it brings the memory to the new head: the half-advanced memory
    // is dropped with it, not put back.
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert!(kept.conflicts.sizes(tenant).is_none());
    // The next group starts afresh, and is right: the same claims as a runtime with no sets.
    let next = group(&w, 12..16).await;
    assert_eq!(peers_read(&next).len(), PEERS);
    let off = world(Kept::Off).await;
    group(&off, 0..6).await;
    group(&off, 6..12).await;
    contradict(&off, 9).await;
    group(&off, 12..16).await;
    assert_eq!(signature(&w.t).await, signature(&off.t).await);
}
