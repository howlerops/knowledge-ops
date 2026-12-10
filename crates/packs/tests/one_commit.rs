//! Spec 0158: the packs of one refresh are written in one commit.
#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::hash::{Hash, Hasher};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use futures::FutureExt;
use futures::future::BoxFuture;
use ko_kernel::*;
use ko_models::{ChatModel, ChatRequest, ChatResponse, ModelError, ProviderInfo, Usage};
use ko_packs::{PackBuilder, PackConfig};
use ko_store::{Commit, Ref, get_record};

type Hook = Box<dyn FnOnce() -> BoxFuture<'static, ()> + Send>;

/// Echoes the prompt as the summary (so any text sent shows in the pack), counts and records
/// calls, and can run one async hook on its first call (another writer), fail on a prompt
/// holding some text, or never answer on one.
#[derive(Default)]
struct Probe {
    requests: Mutex<Vec<ChatRequest>>,
    hook: Mutex<Option<Hook>>,
    fail_on: Mutex<Option<String>>,
    hang_on: Mutex<Option<String>>,
    calls: AtomicUsize,
}

impl Probe {
    fn prompts(&self) -> Vec<String> {
        let mut v: Vec<String> = self
            .requests
            .lock()
            .unwrap()
            .iter()
            .map(|r| serde_json::to_string(r).unwrap())
            .collect();
        v.sort();
        v
    }
    fn calls(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }
    fn on_first_call(&self, hook: Hook) {
        *self.hook.lock().unwrap() = Some(hook);
    }
}

#[async_trait]
impl ChatModel for Probe {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "probe".into(),
            model: "probe".into(),
            self_hosted: true,
            covered_by_agreement: false,
        }
    }
    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        self.calls.fetch_add(1, Ordering::SeqCst);
        let hook = self.hook.lock().unwrap().take();
        if let Some(hook) = hook {
            hook().await;
        }
        let prompt = request
            .messages
            .iter()
            .map(|m| m.content.clone())
            .collect::<Vec<_>>()
            .join("\n");
        self.requests.lock().unwrap().push(request);
        let fail = self.fail_on.lock().unwrap().clone();
        if fail.is_some_and(|f| prompt.contains(&f)) {
            return Err(ModelError::Status {
                status: 502,
                body: String::new(),
            });
        }
        let hang = self.hang_on.lock().unwrap().clone();
        if hang.is_some_and(|h| prompt.contains(&h)) {
            std::future::pending::<()>().await;
        }
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": prompt })),
            usage: Usage::default(),
            model: "probe".into(),
        })
    }
}

struct World {
    t: T,
    builder: PackBuilder,
    probe: Arc<Probe>,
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

/// A tenant of `nodes` Team nodes, a few claims each, an open conflict on the first node, two
/// roles (so several profiles), all from `seed`.
async fn world(seed: u64, nodes: usize) -> World {
    let t = setup().await;
    let probe = Arc::new(Probe::default());
    let builder = PackBuilder::new(t.graph.clone(), probe.clone(), PackConfig::default());
    let s = t.tenant_scope();
    t.role("fin", &["finance"]).await;
    t.role("both", &["finance", "hr"]).await;
    let mut rng = Lcg(seed);
    let mut w = World {
        t,
        builder,
        probe,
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

impl World {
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

    /// A pack without ids that differ between worlds: what it is about, for whom, its text,
    /// the statements it cites in order, how many conflicts it lists.
    fn shape(&self, p: &Pack) -> (String, String, String, Vec<String>, usize) {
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

    async fn shapes(&self) -> Vec<(String, String, String, Vec<String>, usize)> {
        let mut v: Vec<_> = self.packs().await.iter().map(|p| self.shape(p)).collect();
        v.sort();
        v
    }

    async fn log_len(&self) -> usize {
        let store = self.t.graph.system_store(&self.t.sys()).unwrap();
        store
            .log(&self.t.sys(), &Ref::main(), 100_000)
            .await
            .unwrap()
            .len()
    }

    /// An unrelated writer: a node of another type, no claims.
    fn unrelated_writer(&self) -> Hook {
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

    /// A writer that changes one claim: `f` edits its record.
    fn claim_writer(&self, id: ClaimId, f: fn(&mut Record<Claim>)) -> Hook {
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
}

fn hash_of(v: &[String]) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    v.hash(&mut h);
    h.finish()
}

#[tokio::test]
async fn same_packs_and_prompts_as_one_commit_each() {
    for seed in [1u64, 7, 42, 2026] {
        let a = world(seed, 6).await;
        let b = world(seed, 6).await;
        let one = a
            .builder
            .refresh_many(&a.t.sys(), &a.commits, ts())
            .await
            .unwrap();
        let each = b
            .builder
            .refresh_many_one_commit_each(&b.t.sys(), &b.commits, ts())
            .await
            .unwrap();
        assert!(one.len() > 12, "seed {seed}: {} packs", one.len());
        let shape = |w: &World, v: &[Pack]| {
            let mut s: Vec<_> = v.iter().map(|p| w.shape(p)).collect();
            s.sort();
            s
        };
        assert_eq!(shape(&a, &one), shape(&b, &each), "seed {seed}");
        assert_eq!(a.shapes().await, b.shapes().await, "seed {seed}");
        assert_eq!(a.probe.prompts(), b.probe.prompts(), "seed {seed}");
        assert_eq!(
            hash_of(&a.probe.prompts()),
            hash_of(&b.probe.prompts()),
            "seed {seed}"
        );
        // A second refresh finds everything current in both: no call, no commit.
        let (la, lb) = (a.log_len().await, b.log_len().await);
        a.builder
            .refresh_many(&a.t.sys(), &a.commits, ts())
            .await
            .unwrap();
        b.builder
            .refresh_many_one_commit_each(&b.t.sys(), &b.commits, ts())
            .await
            .unwrap();
        assert_eq!(a.probe.prompts(), b.probe.prompts());
        assert_eq!((a.log_len().await, b.log_len().await), (la, lb));
    }
}

#[tokio::test]
async fn one_refresh_of_k_packs_is_one_commit_and_readers_see_none_or_all() {
    let w = world(3, 5).await;
    let before = w.log_len().await;
    let head_before = w.t.head().await;
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    let k = packs.len();
    assert!(k > 10, "{k}");
    assert_eq!(w.log_len().await, before + 1, "K packs, one commit");
    assert_eq!(w.probe.calls(), k);

    // The commit's changed nodes are exactly the packs; its parent is the old head.
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let log = store.log(&w.t.sys(), &Ref::main(), 1).await.unwrap();
    assert_eq!(log[0].parents, vec![head_before.clone()]);
    assert_eq!(log[0].changed_nodes.len(), k);

    // A reader at the old head sees none, at the new head all.
    let at = |c: CommitId| {
        let w = &w;
        async move {
            let view = w.t.graph.view(&w.t.sys(), &Ref::Commit(c)).await.unwrap();
            view.records::<Pack>().await.unwrap().len()
        }
    };
    assert_eq!(at(head_before).await, 0);
    assert_eq!(at(log[0].id.clone()).await, k);
}

#[tokio::test]
async fn a_writer_that_leaves_the_cited_claims_costs_one_more_attempt_and_no_model_call() {
    let w = world(5, 4).await;
    let before = w.log_len().await;
    let planned = w.t.head().await;
    w.probe.on_first_call(w.unrelated_writer());
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    assert_eq!(w.probe.calls(), packs.len(), "no call made twice");
    assert_eq!(
        w.log_len().await,
        before + 2,
        "the writer's, and one of packs"
    );
    // Committed on the new head (the pack commit's parent is the writer's commit), and since
    // spec 0170 the packs say what they were built from: the head they were planned at. The
    // writer changed nothing a pack reads, so they are not planned again at the new head.
    let head = w.t.head().await;
    let writer = head_parent(&w).await;
    assert_ne!(writer, planned);
    for p in w.packs().await {
        assert_eq!(p.built_from, planned);
    }
    assert_ne!(head, writer);
}

async fn head_parent(w: &World) -> CommitId {
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let log = store.log(&w.t.sys(), &Ref::main(), 1).await.unwrap();
    log[0].parents[0].clone()
}

#[tokio::test]
async fn a_writer_that_changes_a_cited_claim_rebuilds_only_the_packs_that_cite_it() {
    let w = world(11, 4).await;
    let (_, claim) = w.claims[1];
    let old = w.statements[&claim].clone();
    w.probe.on_first_call(w.claim_writer(claim, |r| {
        r.value.statement = "changed text".into();
    }));
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    let citing = packs
        .iter()
        .filter(|p| p.citations.contains(&claim))
        .count();
    assert!(citing >= 2, "the node's packs, and the organisation's");
    assert!(citing < packs.len());
    assert_eq!(w.probe.calls(), packs.len() + citing);
    // The new text is in the packs that cite it, the old text in none.
    for p in w.packs().await {
        assert!(!p.summary.contains(&old), "old text in {:?}", p.target);
        assert_eq!(
            p.summary.contains("changed text"),
            p.citations.contains(&claim)
        );
    }
}

#[tokio::test]
async fn a_claim_retracted_or_superseded_between_plan_and_commit_is_not_in_any_pack() {
    for status in [ClaimStatus::Retracted, ClaimStatus::Superseded] {
        let w = world(13, 4).await;
        let (_, claim) = w.claims[0];
        let gone = w.statements[&claim].clone();
        let writer = if status == ClaimStatus::Retracted {
            w.claim_writer(claim, |r| r.value.status = ClaimStatus::Retracted)
        } else {
            w.claim_writer(claim, |r| r.value.status = ClaimStatus::Superseded)
        };
        w.probe.on_first_call(writer);
        let packs = w
            .builder
            .refresh_many(&w.t.sys(), &w.commits, ts())
            .await
            .unwrap();
        assert!(!packs.is_empty());
        for p in w.packs().await {
            assert!(!p.citations.contains(&claim), "{status:?}");
            assert!(!p.summary.contains(&gone), "{status:?}: {}", p.summary);
        }
    }
}

#[tokio::test]
async fn one_failed_summary_leaves_the_others_committed_in_one_commit() {
    let w = world(17, 4).await;
    // The prompt of the whole-organisation packs says so.
    *w.probe.fail_on.lock().unwrap() = Some("the whole organisation".into());
    let before = w.log_len().await;
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    assert!(!packs.is_empty());
    assert!(
        packs
            .iter()
            .all(|p| !matches!(p.target, PackTarget::Tenant))
    );
    assert_eq!(w.packs().await.len(), packs.len());
    assert_eq!(w.log_len().await, before + 1);

    // As the one-commit-each path reports it: same packs.
    let b = world(17, 4).await;
    *b.probe.fail_on.lock().unwrap() = Some("the whole organisation".into());
    let each = b
        .builder
        .refresh_many_one_commit_each(&b.t.sys(), &b.commits, ts())
        .await
        .unwrap();
    assert_eq!(each.len(), packs.len());
    assert_eq!(w.shapes().await, b.shapes().await);
}

#[tokio::test]
async fn a_failure_is_not_asked_again_when_the_head_moves() {
    let w = world(19, 3).await;
    *w.probe.fail_on.lock().unwrap() = Some("the whole organisation".into());
    w.probe.on_first_call(w.unrelated_writer());
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    // Calls: every stale key once (the failed ones included), none repeated.
    let tenant_packs = w
        .probe
        .prompts()
        .iter()
        .filter(|p| p.contains("the whole organisation"))
        .count();
    assert!(tenant_packs > 0);
    assert_eq!(w.probe.calls(), packs.len() + tenant_packs);
}

#[tokio::test]
async fn a_crash_before_the_commit_leaves_no_partial_packs() {
    let w = world(23, 4).await;
    // The last pack's model call never answers; the refresh is dropped while it waits.
    *w.probe.hang_on.lock().unwrap() = Some("team-23-3".into());
    let before = w.log_len().await;
    {
        let sys = w.t.sys();
        let fut = w.builder.refresh_many(&sys, &w.commits, ts());
        assert!(fut.now_or_never().is_none(), "the refresh must be waiting");
    }
    assert!(w.probe.calls() > 1, "other calls were made");
    assert_eq!(w.log_len().await, before);
    assert!(w.packs().await.is_empty());

    // The next run finds the packs stale and builds them.
    *w.probe.hang_on.lock().unwrap() = None;
    let packs = w
        .builder
        .refresh_many(&w.t.sys(), &w.commits, ts())
        .await
        .unwrap();
    assert!(packs.len() > 10);
    assert_eq!(w.packs().await.len(), packs.len());
    assert_eq!(w.log_len().await, before + 1);
}

#[tokio::test]
async fn nothing_stale_commits_nothing_and_asks_nothing() {
    // Nothing to write (no stale key) commits nothing and makes no call.
    let w = world(29, 2).await;
    let before = w.log_len().await;
    let packs = w.builder.refresh_many(&w.t.sys(), &[], ts()).await.unwrap();
    assert!(packs.is_empty());
    assert_eq!(w.log_len().await, before);
    assert_eq!(w.probe.calls(), 0);
}
