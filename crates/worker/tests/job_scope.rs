#![allow(clippy::unwrap_used)]
//! Spec 0155: the worker runs each attempt of a job in a read scope (`ko_store::job_reads`), so a
//! question the job puts to the store twice is asked once; erasure jobs are not scoped; a failed
//! job leaves no memory; a rerun after a lost head race starts empty.
//!
//! Offline: `Scoping` is a store over the env's `MemoryStore` that memoizes through the scope the
//! way `PgStore` does (heads, nodes, by-property and edge reads) and counts the calls that reach
//! the inner store, the statements of a real backend. Only bounds are asserted; the numbers are
//! printed (`--nocapture`). The same jobs over Postgres were measured with a relay at the wire
//! (see `crates/worker/AGENTS.md`).

mod common;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use common::*;
use ko_answer::CollectSteps;
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError, job_reads,
};
use ko_worker::{Job, JobQueue, Worker};
use serde_json::json;

/// What one call to the store was.
#[derive(Clone, Debug)]
struct Call {
    what: &'static str,
    /// Inside a read scope when it was made.
    scoped: bool,
    /// It reached the inner store (a statement, on Postgres).
    sent: bool,
}

struct Scoping {
    inner: Arc<MemoryStore>,
    calls: Mutex<Vec<Call>>,
    /// Heads `resolve` answered at `main` from the inner store, in order.
    heads: Mutex<Vec<CommitId>>,
    /// While set, the next commit with an expected head is first beaten by this writer.
    race: Mutex<Option<ChangeSet>>,
    raced: AtomicUsize,
}

impl Scoping {
    fn new(inner: Arc<MemoryStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            calls: Mutex::default(),
            heads: Mutex::default(),
            race: Mutex::default(),
            raced: AtomicUsize::new(0),
        })
    }

    fn note(&self, what: &'static str, sent: bool) {
        self.calls.lock().unwrap().push(Call {
            what,
            scoped: job_reads::is_active(),
            sent,
        });
    }

    fn mark(&self) -> usize {
        self.calls.lock().unwrap().len()
    }

    fn since(&self, mark: usize) -> Vec<Call> {
        self.calls.lock().unwrap()[mark..].to_vec()
    }

    /// The commit a read is addressed by: the remembered head inside a scope.
    async fn at(&self, c: &TenantCtx, at: &Ref) -> Result<Ref, StoreError> {
        match at {
            Ref::Branch(_) => Ok(Ref::Commit(self.resolve(c, at).await?)),
            Ref::Commit(_) => Ok(at.clone()),
        }
    }
}

/// Answers `read` from the scope, noting whether it reached the inner store.
macro_rules! memoized {
    ($self:ident, $c:ident, $what:literal, $key:expr, $read:expr) => {{
        let sent = std::sync::atomic::AtomicBool::new(false);
        let out = job_reads::memo(
            $c.tenant(),
            $key,
            |_| 64,
            || async {
                sent.store(true, Ordering::SeqCst);
                $read.await
            },
        )
        .await;
        $self.note($what, sent.load(Ordering::SeqCst));
        out
    }};
}

#[async_trait::async_trait]
impl Store for Scoping {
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
        let Ref::Branch(b) = at else {
            return self.inner.resolve(c, at).await;
        };
        let sent = std::sync::atomic::AtomicBool::new(false);
        let id = job_reads::head_memo(c.tenant(), b.as_str(), || async {
            sent.store(true, Ordering::SeqCst);
            let id = self.inner.resolve(c, at).await?;
            if b.is_main() {
                self.heads.lock().unwrap().push(id.clone());
            }
            Ok::<_, StoreError>(id)
        })
        .await;
        self.note("resolve", sent.load(Ordering::SeqCst));
        id
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let _moved = job_reads::head_guard(c.tenant(), b.as_str());
        self.note("commit", true);
        if h.is_some() {
            let beaten = self.race.lock().unwrap().take();
            if let Some(other) = beaten {
                self.raced.fetch_add(1, Ordering::SeqCst);
                self.inner.commit(c, b, None, other, m.clone()).await?;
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
        let _moved = job_reads::head_guard(c.tenant(), t.as_str());
        self.inner.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.note("get_commit", true);
        self.inner.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.note("log", true);
        self.inner.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.note("commit_at", true);
        self.inner.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.note("diff", true);
        self.inner.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let at = self.at(c, at).await?;
        let key = format!("n|{at:?}|{id:?}");
        memoized!(self, c, "get_node", key, self.inner.get_node(c, &at, id))
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        let at = self.at(c, at).await?;
        let key = format!("g|{at:?}|{id:?}");
        memoized!(self, c, "get_edge", key, self.inner.get_edge(c, &at, id))
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let at = self.at(c, at).await?;
        let key = format!("t|{at:?}|{ty}");
        memoized!(
            self,
            c,
            "nodes_by_type",
            key,
            self.inner.nodes_by_type(c, &at, ty)
        )
    }
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        let at = self.at(c, at).await?;
        let k = format!("p|{at:?}|{ty}|{key}|{value}");
        memoized!(
            self,
            c,
            "nodes_by_prop",
            k,
            self.inner.nodes_by_prop(c, &at, ty, key, value)
        )
    }
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        let at = self.at(c, at).await?;
        let k = format!("pp|{at:?}|{ty}|{path:?}|{value}");
        memoized!(
            self,
            c,
            "nodes_by_prop_path",
            k,
            self.inner.nodes_by_prop_path(c, &at, ty, path, value)
        )
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let at = self.at(c, at).await?;
        let k = format!("ef|{at:?}|{n:?}|{ty:?}");
        memoized!(
            self,
            c,
            "edges_from",
            k,
            self.inner.edges_from(c, &at, n, ty)
        )
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        let at = self.at(c, at).await?;
        let k = format!("et|{at:?}|{n:?}|{ty:?}");
        memoized!(self, c, "edges_to", k, self.inner.edges_to(c, &at, n, ty))
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.note("search_text", true);
        self.inner.search_text(c, at, q, t, l).await
    }
    async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
        let _mark = job_reads::PurgeMark(c.tenant());
        self.note("purge_history", true);
        self.inner.purge_history(c, p).await
    }
    async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.inner.redacted_commits(c).await
    }
}

/// An env whose runtime is over a `Scoping` store of its own `MemoryStore`.
fn scoping_env() -> (Env, Arc<Scoping>) {
    let e = env();
    let store = Scoping::new(e.store.clone());
    let rt = e.runtime_over(store.clone(), Setup::default());
    (Env { rt, ..e }, store)
}

fn extraction_of(n: usize) -> serde_json::Value {
    let claims: Vec<_> = (0..n)
        .map(|i| {
            json!({
                "subject": "acme", "predicate": format!("term_{i}"), "object_ref": null,
                "object_value": format!("v{i}"), "statement": format!("Acme term {i}."),
                "kind": "fact", "source": i as i64 + 1
            })
        })
        .collect();
    extraction(claims)
}

fn sent(calls: &[Call]) -> usize {
    calls.iter().filter(|c| c.sent).count()
}

/// The calls one coalesced ingest group of four saved sources makes.
async fn ingest_group(scopes: bool, slug: &str) -> Vec<Call> {
    let (e, store) = scoping_env();
    let t = e.tenant_on(slug, false, &*store).await;
    let mut ids = Vec::new();
    for i in 0..4 {
        ids.push(t.source(&format!("Acme term {i} is v{i}"), None).await);
    }
    e.script_ok(extraction_of(4));
    for id in &ids {
        e.queue
            .enqueue(Job::Ingest {
                tenant: t.id(),
                sources: vec![*id],
                cause: Cause::Human,
            })
            .await
            .unwrap();
    }
    let worker = Worker::new(e.rt.clone())
        .with_max_coalesced(20)
        .with_read_scopes(scopes);
    let mark = store.mark();
    worker.run_until_idle(ts()).await;
    let calls = store.since(mark);
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(
        t.all::<Claim>().await.len(),
        4,
        "the group's claims are written"
    );
    calls
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_ingest_group_runs_in_a_scope_and_asks_less() {
    let off = ingest_group(false, "off-co").await;
    let on = ingest_group(true, "on-co").await;
    eprintln!(
        "ingest group (4 sources): {} reads reached the store without a scope, {} with",
        sent(&off),
        sent(&on)
    );
    // About the same calls are made; the scope answers some of them itself. The count is not
    // exact: the text index's catch-up may add one, and the number of `get_node` calls of a
    // group varies by a few from run to run (258 to 272 seen; the cause is not pinned down).
    assert!(off.len().abs_diff(on.len()) <= off.len() / 10);
    assert!(off.iter().all(|c| !c.scoped), "no scope without the switch");
    let reads = |calls: &[Call]| {
        calls
            .iter()
            .filter(|c| c.what != "commit")
            .cloned()
            .collect::<Vec<_>>()
    };
    assert!(
        reads(&on).iter().filter(|c| c.scoped).count() >= 50,
        "the group's reads are made inside a scope"
    );
    assert!(sent(&on) < sent(&off), "{} < {}", sent(&on), sent(&off));
    assert!(
        sent(&on) * 10 <= sent(&off) * 9,
        "at least a tenth fewer: {} of {}",
        sent(&on),
        sent(&off)
    );
}

/// The calls one Remember job makes.
async fn remember(scopes: bool, slug: &str) -> Vec<Call> {
    let (e, store) = scoping_env();
    let t = e.tenant_on(slug, false, &*store).await;
    *e.router_reply.lock().unwrap() = json!({
        "ack": "Noted.", "plan": "answer", "clarifying_question": null,
        "search_terms": [], "types": [],
        "standalone_question": "", "intent": "preference", "noted": "keep answers short"
    });
    let ctx = t.admin_ctx();
    let thread = t.rt.chat.create_thread(&ctx, None, ts()).await.unwrap();
    let sink = CollectSteps::new();
    t.rt.chat_ask(
        &ctx,
        thread.id,
        "keep answers short",
        &sink,
        &ko_chat::Stop::new(),
        ts(),
    )
    .await
    .unwrap();
    let worker = Worker::new(e.rt.clone()).with_read_scopes(scopes);
    let mark = store.mark();
    assert_eq!(worker.run_until_idle(ts()).await, 1);
    assert!(e.queue.dead().await.is_empty());
    store.since(mark)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_remember_job_runs_in_a_scope_and_asks_less() {
    let off = remember(false, "off-co").await;
    let on = remember(true, "on-co").await;
    eprintln!(
        "remember: {} reads reached the store without a scope, {} with",
        sent(&off),
        sent(&on)
    );
    assert!(off.len().abs_diff(on.len()) <= 1);
    assert!(on.iter().any(|c| c.scoped));
    assert!(off.iter().all(|c| !c.scoped));
    assert!(sent(&on) < sent(&off), "{} < {}", sent(&on), sent(&off));
}

/// `Settle` (which follows an erasure commit) and `PurgeErased` run without a scope; so do the
/// whole-graph scans. Everything else does.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn erasure_jobs_do_not_use_a_scope() {
    let tenant = TenantId::new();
    let commit = CommitId::new("c");
    for (job, scoped) in [
        (Job::Settle { tenant, commit }, false),
        (Job::PurgeErased { tenant }, false),
        (Job::Reindex { tenant }, false),
        (Job::Repair { tenant }, false),
        (Job::Tick { tenant }, false),
        (Job::FindGaps { tenant }, false),
        (
            Job::Ingest {
                tenant,
                sources: vec![],
                cause: Cause::Human,
            },
            true,
        ),
    ] {
        assert_eq!(ko_worker::uses_read_scope(&job), scoped, "{}", job.kind());
    }

    let (e, store) = scoping_env();
    let t = e.tenant_on("erase-co", false, &*store).await;
    let src = t.source("Acme pays net 30", None).await;
    e.script_ok(extraction_of(1));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let worker = Worker::new(e.rt.clone());
    worker.run_until_idle(ts()).await;
    let head = store.resolve(&t.sys(), &Ref::main()).await.unwrap();
    for job in [
        Job::Settle {
            tenant: t.id(),
            commit: head,
        },
        Job::PurgeErased { tenant: t.id() },
    ] {
        let kind = job.kind();
        e.queue.enqueue(job).await.unwrap();
        let mark = store.mark();
        assert_eq!(worker.run_until_idle(ts()).await, 1);
        let calls = store.since(mark);
        assert!(
            calls.iter().filter(|c| c.what != "resolve").count() >= 1,
            "{kind} reads the store"
        );
        assert!(
            calls.iter().all(|c| !c.scoped || c.what == "resolve"),
            "{kind} runs without a scope: {calls:?}"
        );
    }
    assert!(e.queue.dead().await.is_empty());
}

/// A job that fails leaves nothing behind: the memory goes with the attempt, nothing reaches
/// a scope the caller has, and the retry reads what the store holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_failed_job_leaves_no_memory() {
    let (e, store) = scoping_env();
    let t = e.tenant_on("fail-co", false, &*store).await;
    let src = t.source("Acme pays net 30", None).await;
    e.script_err("model is down");
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let worker = Worker::new(e.rt.clone());
    let (base, kept) = job_reads::scope(async {
        // The worker's own look at which tenants it serves (outside any job) is the baseline.
        e.rt.served_tenants().await;
        let base = job_reads::stats();
        assert!(worker.run_once(ts()).await);
        (base, job_reads::stats())
    })
    .await;
    assert_eq!(
        kept, base,
        "nothing the job read reached the caller's scope"
    );
    assert!(!job_reads::is_active());
    assert_eq!(job_reads::stats(), None);
    assert_eq!(e.queue.dead().await.len(), 0);

    // The retry writes what the failed attempt did not.
    e.script_ok(extraction_of(1));
    worker.run_until_idle(ts()).await;
    assert_eq!(t.all::<Claim>().await.len(), 1);
    assert!(e.queue.dead().await.is_empty());
}

/// Two writers: the job reads the head, another writer commits before the job's commit, the
/// job's commit loses with `HeadMoved`, and the rerun (a new scope) reads the new head and
/// succeeds: no "head moved again and again".
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_job_that_lost_a_race_reads_the_new_head_on_its_rerun() {
    let (e, store) = scoping_env();
    let t = e.tenant_on("race-co", false, &*store).await;
    let src = t.source("Acme pays net 30", None).await;
    e.script_ok(extraction_of(1));
    e.script_ok(extraction_of(1));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![src],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    let mut other = ChangeSet::new();
    other.put_node(Node {
        id: NodeId::new(),
        ty: TypeName::new("Note"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    });
    *store.race.lock().unwrap() = Some(other);
    let heads_before = store.heads.lock().unwrap().len();
    let worker = Worker::new(e.rt.clone());
    worker.run_until_idle(ts()).await;
    assert_eq!(
        store.raced.load(Ordering::SeqCst),
        1,
        "the other writer won once"
    );
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    assert_eq!(t.all::<Claim>().await.len(), 1, "the rerun wrote the claim");
    // The rerun asked the store for the head again (a new scope), and it was not the first one.
    let heads = store.heads.lock().unwrap().clone();
    let mine = &heads[heads_before..];
    let head_now = store.resolve(&t.sys(), &Ref::main()).await.unwrap();
    assert!(mine.len() >= 2, "{} head reads", mine.len());
    assert!(mine.contains(&head_now));
    assert!(
        mine.windows(2).any(|w| w[0] != w[1]),
        "the head changed under the job"
    );
}

/// Spec 0172: a commit that lost the head race to a save is written again on the new head inside
/// the same attempt, so the same read scope goes on. Its later steps (conflict detection,
/// beliefs) must read the head the first commit left and the save before it, not the head the
/// scope saw first: the lost commit attempt forgets the scope's head (`head_guard`), and every
/// read at a commit is keyed by that commit.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_commit_written_again_after_a_save_keeps_the_scope_on_the_new_head() {
    let (e, store) = scoping_env();
    let t = e.tenant_on("repin-co", false, &*store).await;
    let a = t.source("Acme pays net 30", None).await;
    let b = t.source("Acme pays net 60", None).await;
    // One reply only: a second plan would find none queued and fail the job.
    e.script_ok(extraction(vec![
        acme_claim("payment_terms", "net30", "Acme pays net 30.", 1),
        acme_claim("payment_terms", "net60", "Acme pays net 60.", 2),
    ]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![a, b],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    // A save: a new Source and a proposal marked saved.
    let scope = t.tenant_scope().await;
    let saved = Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "an unrelated capture".to_owned(),
            language: "en".to_owned(),
        },
        author: None,
        captured_at: ts(),
    };
    let mut other = ChangeSet::new();
    other.put_node(Record::new(saved).with_scope(scope).to_node().unwrap());
    other.put_node(Node {
        id: NodeId::new(),
        ty: TypeName::new("CaptureProposal"),
        props: Default::default(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    });
    *store.race.lock().unwrap() = Some(other);

    let worker = Worker::new(e.rt.clone());
    worker.run_until_idle(ts()).await;

    assert_eq!(store.raced.load(Ordering::SeqCst), 1, "the save won once");
    assert!(e.queue.dead().await.is_empty());
    assert_eq!(e.queue.pending().await, 0);
    // Handled once: one extraction call, no second plan.
    let calls = calls_by_purpose(&e.chat);
    assert_eq!(calls.get("Extraction"), Some(&1), "{calls:?}");
    let claims = t.all::<Claim>().await;
    assert_eq!(claims.len(), 2);
    // The later steps read the head the re-pinned commit left: the claims were there to be
    // compared (a conflict) and to be scored (a belief that is not the prior).
    assert_eq!(
        t.all::<Conflict>().await.len(),
        1,
        "detection saw the claims"
    );
    assert!(
        claims.iter().all(|c| c.value.belief.value().abs() > 1e-9),
        "scoring saw the claims"
    );
}
