#![allow(clippy::unwrap_used)]
//! Spec 0150: the jobs one saved source queues read in proportion to what the save touched, not
//! to the tenant. A counting store logs every call (method, type, caller); a tenant of 50 and one
//! of 400 sources each run one more save's jobs to the end.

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
use ko_worker::{Job, JobQueue, Worker};
use serde_json::json;

/// A store over the env's `MemoryStore` that logs every call.
struct Counting {
    inner: Arc<MemoryStore>,
    log: Mutex<Vec<Call>>,
    /// Name the caller of every call (slow); set `KO_SAVE_READS_TRACE=1` to read the table.
    trace: bool,
}

#[derive(Clone, Debug)]
struct Call {
    /// `nodes_by_type Claim`, `get_nodes`, `edges_from`, ...
    what: String,
    /// The nearest `ko_` frames above the store, for a listing only.
    caller: String,
}

impl Counting {
    fn new(inner: Arc<MemoryStore>) -> Arc<Self> {
        Arc::new(Self {
            inner,
            log: Mutex::default(),
            trace: std::env::var_os("KO_SAVE_READS_TRACE").is_some(),
        })
    }
    fn note(&self, what: String) {
        if self.trace {
            return self.note_listing(what);
        }
        self.log.lock().unwrap().push(Call {
            what,
            caller: String::new(),
        });
    }
    /// Remember who asked.
    fn note_listing(&self, what: String) {
        if !self.trace {
            return self.note(what);
        }
        let bt = std::backtrace::Backtrace::force_capture().to_string();
        let frames: Vec<String> = bt
            .lines()
            .filter_map(|l| l.split_once(": ").map(|(_, s)| s.trim().to_owned()))
            .map(|s| s.trim_start_matches('<').to_owned())
            .filter(|s| {
                s.starts_with("ko_")
                    && !s.starts_with("ko_store::")
                    && !s.contains("Counting")
                    && !s.contains("save_reads")
            })
            .map(|s| s.split("::{{closure}}").next().unwrap_or(&s).to_owned())
            .collect();
        let mut seen: Vec<String> = Vec::new();
        for f in frames {
            if !seen.contains(&f) {
                seen.push(f);
            }
            if seen.len() == 4 {
                break;
            }
        }
        self.log.lock().unwrap().push(Call {
            what,
            caller: seen.join(" < "),
        });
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

/// What one run of a save's jobs did, per job kind.
struct Saved {
    /// (job kind, call) in order of the calls.
    calls: Vec<(String, Call)>,
}

impl Saved {
    fn total(&self) -> usize {
        self.calls.len()
    }
    /// Every whole-type listing: (job, call, caller) and how often.
    fn listings(&self) -> BTreeMap<(String, String, String), usize> {
        let mut out = BTreeMap::new();
        for (job, c) in &self.calls {
            if c.what.starts_with("nodes_by_type") {
                *out.entry((job.clone(), c.what.clone(), c.caller.clone()))
                    .or_default() += 1;
            }
        }
        out
    }
}

/// Open conflicts in every tenant, whatever its size: the conflict sweep (`ko-conflict`, out of
/// this spec's lane) reads once per open conflict, so a tenant that grows in conflicts grows its
/// cost. See `the_sweep_reads_per_open_conflict_by_property_and_lists_nothing`.
const OPEN_CONFLICTS: usize = 5;

/// A tenant of `n` saved sources, each with a Company and a claim about it; the first
/// `open_conflicts` subjects have a second claim and an open conflict between the two. Written straight to the graph, then one save is run to warm the packs.
async fn tenant_of(n: usize, open_conflicts: usize) -> (Env, T, Arc<Counting>) {
    let mut e = env();
    let counting = Counting::new(e.store.clone());
    e.rt = e.runtime_over(counting.clone(), Setup::default());
    let t = e.tenant("acme-co").await;
    let scope = t.tenant_scope().await;
    let sys = t.sys();
    for chunk in (0..n).collect::<Vec<_>>().chunks(25) {
        let mut tx = t.graph().tx(&sys, &BranchName::main()).await.unwrap();
        for i in chunk {
            let source = Source {
                id: SourceId::new(),
                kind: SourceKind::InterviewTurn,
                uri: None,
                content: SourceContent::Inline {
                    text: format!("Company {i} pays net {i}"),
                    language: "en".to_owned(),
                },
                author: None,
                captured_at: ts(),
            };
            let sid = tx
                .add_source(Record::new(source).with_scope(scope))
                .unwrap();
            let company = NodeId::new();
            let mut props = BTreeMap::new();
            props.insert("name".to_owned(), json!(format!("Company {i}")));
            tx.put_node(Node {
                id: company,
                ty: TypeName::new("Company"),
                props,
                labels: LabelSet::empty(),
                scopes: [scope].into_iter().collect(),
            })
            .unwrap();
            let claim = |predicate: &str, value: &str| Claim {
                id: ClaimId::new(),
                subject: company,
                predicate: predicate.to_owned(),
                object: ClaimObject::Value(json!(value)),
                statement: format!("Company {i} {predicate} {value}."),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::from_probability(0.8),
                confidential: false,
                asserted_at: ts(),
            };
            let first = tx
                .assert_claim(claim("terms", "net30"), &[sid], None, &[scope])
                .unwrap();
            if *i < open_conflicts {
                let second = tx
                    .assert_claim(claim("terms", "net60"), &[sid], None, &[scope])
                    .unwrap();
                let conflict = Conflict {
                    id: ConflictId::new(),
                    claims: vec![first, second],
                    status: ConflictStatus::Open,
                    owner: None,
                    summary: format!("Company {i} terms differ"),
                    resolution: None,
                    opened_at: ts(),
                };
                let mut rec = Record::new(conflict);
                rec.scopes = [scope].into_iter().collect();
                tx.put(rec).unwrap();
            }
        }
        tx.commit_at(Cause::Human, "seed", Vec::new(), ts())
            .await
            .unwrap();
    }
    // One save before the measured one, so the Tenant and Type packs exist as in a live tenant.
    let worker = Worker::new(e.rt.clone());
    save(&e, &t, &worker, "Acme pays net 30", "net30", &counting).await;
    (e, t, counting)
}

/// One more save: a source, an `Ingest` job, run to the end. Calls are grouped by the job kind
/// that ran.
async fn save(
    e: &Env,
    t: &T,
    worker: &Worker,
    text: &str,
    value: &str,
    counting: &Arc<Counting>,
) -> Saved {
    let source = t.source(text, Some(t.admin)).await;
    e.script_ok(extraction(vec![acme_claim(
        "payment_terms",
        value,
        &format!("Acme pays {value}."),
        1,
    )]));
    e.queue
        .enqueue(Job::Ingest {
            tenant: t.id(),
            sources: vec![source],
            cause: Cause::Human,
        })
        .await
        .unwrap();
    counting.take();
    let mut calls = Vec::new();
    loop {
        let kind = e
            .queue
            .unfinished()
            .await
            .first()
            .map(|q| q.job.kind().to_owned());
        if !worker.run_once(ts()).await {
            break;
        }
        let kind = kind.unwrap_or_else(|| "?".to_owned());
        calls.extend(counting.take().into_iter().map(|c| (kind.clone(), c)));
    }
    assert!(e.queue.dead().await.is_empty());
    Saved { calls }
}

/// What the jobs of one save list from a whole type, besides Claim, Conflict and Role (spec
/// 0150, rule 2c): left in place, each named here with the code that makes it.
///
/// * `Company`: `ko_interview::ingest::TypeListings`, the extractor reads every entity of the
///   type a claim's subject may be, to match a name (one listing per extracted type; this grows
///   with the entities of that type).
/// * `OntologyType`, `OntologyRelation`: the ontology tables, `ko_ontology::storage::load`, read
///   by the extractor and the belief engine; as large as the ontology, not as the tenant's data.
/// * `Scope`: `ko_graph::graph::load_scopes`, the scope table when a transaction starts; as large
///   as the people and groups of the tenant.
/// * `Skill`: `ko_skills::engine::SkillEngine::triggered_by`, the skills a commit may trigger,
///   once per commit; as large as the tenant's skills.
const NAMED: [&str; 5] = [
    "Company",
    "OntologyRelation",
    "OntologyType",
    "Scope",
    "Skill",
];

fn listed_types(saved: &Saved) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for ((_, call, _), n) in saved.listings() {
        let ty = call.trim_start_matches("nodes_by_type ").to_owned();
        *out.entry(ty).or_default() += n;
    }
    out
}

#[tokio::test]
async fn a_saves_jobs_list_no_growing_type() {
    let mut runs = Vec::new();
    for n in [50usize, 400] {
        let (e, t, counting) = tenant_of(n, OPEN_CONFLICTS).await;
        let worker = Worker::new(e.rt.clone());
        let saved = save(&e, &t, &worker, "Acme pays net 45", "net45", &counting).await;
        let listed = listed_types(&saved);
        println!(
            "{n} sources: {} store calls, whole-type listings {listed:?}",
            saved.total()
        );
        for ty in ["Claim", "Conflict", "Role"] {
            assert!(
                !listed.contains_key(ty),
                "{n} sources: a save's jobs listed every {ty}: {:?}",
                saved.listings()
            );
        }
        // Whatever else is listed is named above, and listed as often at both sizes.
        for ty in listed.keys() {
            assert!(
                NAMED.contains(&ty.as_str()),
                "{n} sources: an unnamed listing of {ty}: {:?}",
                saved.listings()
            );
        }
        runs.push((saved.total(), listed));
    }
    assert_eq!(runs[0].1, runs[1].1, "the same listings at 50 and at 400");
    let (small, large) = (runs[0].0 as f64, runs[1].0 as f64);
    assert!(
        (large - small).abs() / small.max(large) < 0.2,
        "store calls per save: {small} at 50 sources, {large} at 400"
    );
}

/// The conflict sweep (`ko_conflict::ConflictEngine::sweep`, run by the ingest chain's settle,
/// out of this spec's lane) reads the claims of every open conflict on every save. It does so by
/// property, never by listing a type, but it makes the cost of a save grow with the tenant's
/// open conflicts. Named here, not hidden: the calls per save at 5 and at 40 open conflicts.
#[tokio::test]
async fn the_sweep_reads_per_open_conflict_by_property_and_lists_nothing() {
    let mut totals = Vec::new();
    for open in [5usize, 40] {
        let (e, t, counting) = tenant_of(60, open).await;
        let worker = Worker::new(e.rt.clone());
        let saved = save(&e, &t, &worker, "Acme pays net 45", "net45", &counting).await;
        let listed = listed_types(&saved);
        for ty in ["Claim", "Conflict", "Role"] {
            assert!(!listed.contains_key(ty), "{open} open conflicts: {ty}");
        }
        println!("{open} open conflicts: {} store calls", saved.total());
        totals.push(saved.total());
    }
    // Linear in the open conflicts (about three calls each), not worse.
    assert!(totals[1] <= totals[0] + 35 * 6, "{totals:?}");
}
