//! Spec 0150: a Tenant or Type pack that exists is made current from what changed, not from the
//! whole tenant, and the pack is the one the full listing gives.
//!
//! The reference is `select_claims` (the listing, unchanged), the open conflicts are computed
//! here from a listing of every Conflict, and the calls are counted.

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{PackBuilder, PackConfig, PackKey};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError, get_record, records_of,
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

/// A small deterministic generator (no randomness without a seed).
struct Lcg(u64);

impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        self.0 >> 33
    }
    fn below(&mut self, n: usize) -> usize {
        (self.next() % n as u64) as usize
    }
    fn belief(&mut self) -> f64 {
        0.25 + (self.next() % 75) as f64 / 100.0
    }
}

struct W {
    t: T,
    store: Arc<Logging>,
    scope: ScopeId,
    /// Subject nodes and their types.
    subjects: Vec<(NodeId, &'static str)>,
    claims: Vec<ClaimId>,
    conflicts: Vec<ConflictId>,
}

async fn world(max_claims: usize) -> W {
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
    let model = Arc::new(MockChat::new().with_handler(|_| {
        Ok(ChatResponse {
            text: String::new(),
            json: Some(serde_json::json!({ "summary": "Summary [1]" })),
            usage: Usage::default(),
            model: "mock".into(),
        })
    }));
    let builder = PackBuilder::new(
        graph.clone(),
        model.clone(),
        PackConfig {
            max_claims,
            ..PackConfig::default()
        },
    );
    let t = T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    };
    t.role("lead", &["confidential"]).await;
    let scope = t.tenant_scope();
    W {
        t,
        store,
        scope,
        subjects: Vec::new(),
        claims: Vec::new(),
        conflicts: Vec::new(),
    }
}

impl W {
    /// `n` subjects (alternately Team and Project) with one claim each (a second for every
    /// fifth), in one commit.
    async fn fill(&mut self, n: usize, rng: &mut Lcg) {
        let mut tx = self
            .t
            .graph
            .tx(&self.t.sys(), &BranchName::main())
            .await
            .unwrap();
        let source = Source {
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
        let sid = tx
            .add_source(Record::new(source).with_scope(self.scope))
            .unwrap();
        for i in 0..n {
            let ty = if i % 2 == 0 { "Team" } else { "Project" };
            let id = NodeId::new();
            let mut props = BTreeMap::new();
            props.insert("name".to_owned(), serde_json::json!(format!("S{i}")));
            tx.put_node(Node {
                id,
                ty: TypeName::new(ty),
                props,
                labels: LabelSet::empty(),
                scopes: [self.scope].into_iter().collect(),
            })
            .unwrap();
            self.subjects.push((id, ty));
            for k in 0..(1 + usize::from(i % 5 == 0)) {
                let claim = Claim {
                    id: ClaimId::new(),
                    subject: id,
                    predicate: format!("p{k}"),
                    object: ClaimObject::Value(serde_json::json!(i)),
                    statement: format!("S{i} p{k}"),
                    kind: ClaimKind::Fact,
                    status: ClaimStatus::Active,
                    belief: LogOdds::from_probability(rng.belief()),
                    confidential: false,
                    asserted_at: ts() + chrono::Duration::seconds(rng.below(1000) as i64),
                };
                let cid = tx.assert_claim(claim, &[sid], None, &[self.scope]).unwrap();
                self.claims.push(cid);
            }
        }
        tx.commit_at(Cause::Human, "fill", Vec::new(), ts())
            .await
            .unwrap();
    }

    fn keys(&self) -> Vec<PackKey> {
        let mut keys = Vec::new();
        for profile in [&[][..], &["confidential"][..]] {
            keys.push(self.t.key(self.scope, PackTarget::Tenant, profile));
            keys.push(
                self.t
                    .key(self.scope, PackTarget::Type(TypeName::new("Team")), profile),
            );
        }
        keys
    }

    async fn claim(&self, id: ClaimId) -> Option<Record<Claim>> {
        let store = self.t.graph.system_store(&self.t.sys()).unwrap();
        get_record::<Claim>(&*store, &self.t.sys(), &Ref::main(), id.into())
            .await
            .unwrap()
    }

    /// One random change, as a commit.
    async fn mutate(&mut self, rng: &mut Lcg) {
        match rng.below(9) {
            0 => {
                // A new claim about an existing subject, often under a predicate it has.
                let (subject, _) = self.subjects[rng.below(self.subjects.len())];
                let predicate = format!("p{}", rng.below(3));
                let (id, _) = self
                    .t
                    .claim_full(
                        subject,
                        ClaimObject::Value(serde_json::json!(rng.next())),
                        &format!("new {predicate}"),
                        rng.belief(),
                        ClaimKind::Fact,
                        &[],
                        &[self.scope],
                    )
                    .await;
                // `claim_full` fixes the predicate; set it.
                let mut rec = self.claim(id).await.unwrap();
                rec.value.predicate = predicate;
                self.t.put(rec).await;
                self.claims.push(id);
            }
            1 => {
                let ty = if rng.below(2) == 0 { "Team" } else { "Project" };
                let node = self.t.node(ty, "New", &[self.scope]).await;
                self.subjects.push((node, ty));
                let (id, _) = self
                    .t
                    .claim(node, "about the new one", rng.belief(), &[], &[self.scope])
                    .await;
                self.claims.push(id);
            }
            2 | 3 => {
                let id = self.claims[rng.below(self.claims.len())];
                if let Some(mut rec) = self.claim(id).await {
                    if rng.below(2) == 0 {
                        rec.value.belief = LogOdds::from_probability(rng.belief());
                    } else {
                        rec.value.status = ClaimStatus::Retracted;
                    }
                    self.t.put(rec).await;
                }
            }
            4 => {
                let a = self.claims[rng.below(self.claims.len())];
                let b = self.claims[rng.below(self.claims.len())];
                if a != b {
                    let status = if rng.below(3) == 0 {
                        ConflictStatus::InReview
                    } else {
                        ConflictStatus::Open
                    };
                    let id = self
                        .t
                        .conflict(&[a, b], "they differ", &[], &[self.scope], status)
                        .await;
                    self.conflicts.push(id);
                }
            }
            5 => {
                if !self.conflicts.is_empty() {
                    let id = self.conflicts[rng.below(self.conflicts.len())];
                    let store = self.t.graph.system_store(&self.t.sys()).unwrap();
                    let mut rec =
                        get_record::<Conflict>(&*store, &self.t.sys(), &Ref::main(), id.into())
                            .await
                            .unwrap()
                            .unwrap();
                    rec.value.status = if rng.below(2) == 0 {
                        ConflictStatus::Resolved
                    } else {
                        ConflictStatus::Open
                    };
                    self.t.put(rec).await;
                }
            }
            6 => {
                // A subject changes type.
                let i = rng.below(self.subjects.len());
                let (id, ty) = self.subjects[i];
                let other = if ty == "Team" { "Project" } else { "Team" };
                let store = self.t.graph.system_store(&self.t.sys()).unwrap();
                let mut node = store
                    .get_node(&self.t.sys(), &Ref::main(), id)
                    .await
                    .unwrap()
                    .unwrap();
                node.ty = TypeName::new(other);
                let mut tx = self
                    .t
                    .graph
                    .tx(&self.t.sys(), &BranchName::main())
                    .await
                    .unwrap();
                tx.put_node(node).unwrap();
                tx.commit_at(Cause::Human, "retype", Vec::new(), ts())
                    .await
                    .unwrap();
                self.subjects[i].1 = if other == "Team" { "Team" } else { "Project" };
            }
            7 => {
                let id = self.claims[rng.below(self.claims.len())];
                if let Some(mut rec) = self.claim(id).await {
                    rec.labels = if rec.labels.is_empty() {
                        labels(&["confidential"])
                    } else {
                        LabelSet::empty()
                    };
                    self.t.put(rec).await;
                }
            }
            _ => {
                let id = self.claims[rng.below(self.claims.len())];
                if let Some(mut rec) = self.claim(id).await {
                    rec.value.status = ClaimStatus::Superseded;
                    self.t.put(rec).await;
                }
            }
        }
    }

    /// The conflicts a pack for `key` lists, from a listing of every conflict.
    async fn open_conflicts_of(&self, key: &PackKey, cited: &[ClaimId]) -> Vec<ConflictId> {
        let store = self.t.graph.system_store(&self.t.sys()).unwrap();
        let mut out: Vec<ConflictId> = records_of::<Conflict>(&*store, &self.t.sys(), &Ref::main())
            .await
            .unwrap()
            .into_iter()
            .filter(|c| {
                matches!(
                    c.value.status,
                    ConflictStatus::Open | ConflictStatus::InReview
                ) && c.value.claims.iter().any(|id| cited.contains(id))
                    && c.labels.is_subset(&key.profile)
                    && (c.scopes.is_empty() || c.scopes.contains(&key.scope))
            })
            .map(|c| c.value.id)
            .collect();
        out.sort();
        out
    }

    /// Builds `key` and checks the pack against the listing.
    async fn build_and_check(&self, key: &PackKey) {
        let built = self
            .t
            .builder
            .build(&self.t.sys(), key, ts())
            .await
            .unwrap();
        self.check(key, built).await;
    }

    /// The listing's answer for `key` against `built`.
    async fn check(&self, key: &PackKey, built: Option<Pack>) {
        let want: Vec<ClaimId> = self
            .t
            .builder
            .select_claims(&self.t.sys(), &Ref::main(), key)
            .await
            .unwrap()
            .into_iter()
            .map(|c| c.value.id)
            .collect();
        match built {
            None => assert!(
                want.is_empty(),
                "no pack built but the listing cites {want:?}"
            ),
            Some(pack) => {
                assert_eq!(pack.citations, want, "citations of {key:?}");
                assert_eq!(
                    pack.open_conflicts,
                    self.open_conflicts_of(key, &want).await,
                    "open conflicts of {key:?}"
                );
            }
        }
    }
}

fn kinds(calls: &[String]) -> BTreeMap<String, usize> {
    let mut out = BTreeMap::new();
    for c in calls {
        *out.entry(c.clone()).or_default() += 1;
    }
    out
}

#[tokio::test]
async fn an_existing_tenant_or_type_pack_is_made_current_without_listing_claims_or_conflicts() {
    let mut per_size = Vec::new();
    for filler in [30usize, 600] {
        let mut rng = Lcg(7);
        let mut w = world(10).await;
        w.fill(filler, &mut rng).await;
        for key in w.keys() {
            w.t.builder.build(&w.t.sys(), &key, ts()).await.unwrap();
        }
        // One more claim about one subject, then every pack is made current.
        let (subject, _) = w.subjects[0];
        w.t.claim(subject, "one more", 0.999, &[], &[w.scope]).await;
        w.store.take();
        let mut packs = Vec::new();
        for key in w.keys() {
            packs.push(w.t.builder.build(&w.t.sys(), &key, ts()).await.unwrap());
        }
        let calls = w.store.take();
        for (key, pack) in w.keys().iter().zip(packs) {
            w.check(key, pack).await;
        }
        assert!(
            !calls
                .iter()
                .any(|c| c == "nodes_by_type Claim" || c == "nodes_by_type Conflict"),
            "{filler}: {:?}",
            kinds(&calls)
        );
        per_size.push(kinds(&calls));
    }
    // The same calls on 30 and on 600 subjects (the build checks above make some of them).
    assert_eq!(per_size[0], per_size[1]);
}

#[tokio::test]
async fn the_incremental_selection_is_the_listing_under_random_changes() {
    let mut listed = 0usize;
    let mut built = 0usize;
    for (seed, max_claims) in [(1u64, 3usize), (2, 5), (3, 8), (4, 40), (5, 6), (6, 4)] {
        let mut rng = Lcg(seed);
        let mut w = world(max_claims).await;
        w.fill(12, &mut rng).await;
        for key in w.keys() {
            w.build_and_check(&key).await;
        }
        for _ in 0..40 {
            w.mutate(&mut rng).await;
            for key in w.keys() {
                w.store.take();
                w.build_and_check(&key).await;
                // The listing the check itself makes is one call; a build that listed made two.
                built += 1;
                let n = w
                    .store
                    .take()
                    .iter()
                    .filter(|c| *c == "nodes_by_type Claim")
                    .count();
                listed += n.saturating_sub(1);
            }
        }
    }
    println!("builds {built}, of which listed the tenant {listed}");
    assert!(listed * 2 < built, "builds {built}, listed {listed}");
}

/// The nodes a commit changed are read in batches, and the Roles are listed once, not once per
/// commit.
#[tokio::test]
async fn stale_after_reads_changed_nodes_in_batches_and_lists_roles_at_most_once() {
    let mut rng = Lcg(11);
    let mut w = world(40).await;
    w.fill(10, &mut rng).await;
    let mut commits = Vec::new();
    for i in 0..3 {
        let (id, commit) =
            w.t.claim(
                w.subjects[0].0,
                &format!("change {i}"),
                0.9,
                &[],
                &[w.scope],
            )
            .await;
        w.claims.push(id);
        commits.push(commit);
    }
    // One commit that changes several claims, of two subjects, at once.
    let mut tx = w.t.graph.tx(&w.t.sys(), &BranchName::main()).await.unwrap();
    let src = tx
        .add_source(Record::new(Source {
            id: SourceId::new(),
            kind: SourceKind::Other("test".into()),
            uri: None,
            content: SourceContent::Inline {
                text: "x".into(),
                language: "en".into(),
            },
            author: None,
            captured_at: ts(),
        }))
        .unwrap();
    for i in 0..4 {
        let claim = Claim {
            id: ClaimId::new(),
            subject: w.subjects[i % 2].0,
            predicate: format!("q{i}"),
            object: ClaimObject::Value(serde_json::json!(i)),
            statement: format!("batch {i}"),
            kind: ClaimKind::Fact,
            status: ClaimStatus::Active,
            belief: LogOdds::from_probability(0.8),
            confidential: false,
            asserted_at: ts(),
        };
        tx.assert_claim(claim, &[src], None, &[w.scope]).unwrap();
    }
    commits.push(
        tx.commit_at(Cause::Human, "batch", Vec::new(), ts())
            .await
            .unwrap(),
    );

    let mut roles = 0;
    let mut keys = Vec::new();
    for commit in &commits {
        w.store.take();
        keys.push(w.t.builder.stale_after(&w.t.sys(), commit).await.unwrap());
        let calls = w.store.take();
        assert!(
            !calls.iter().any(|c| c == "get_node"),
            "node by node: {:?}",
            kinds(&calls)
        );
        assert!(
            !calls
                .iter()
                .any(|c| c == "nodes_by_type Claim" || c == "nodes_by_type Conflict"),
            "{:?}",
            kinds(&calls)
        );
        roles += calls.iter().filter(|c| *c == "nodes_by_type Role").count();
    }
    assert!(roles <= 1, "Roles listed {roles} times for 4 commits");
    // The keys are what they were: both subjects' Node packs, the Tenant and the Team type, in
    // the empty and the lead's profile (the batch commit also reaches the second subject).
    let batch = keys.last().unwrap();
    for (id, _) in &w.subjects[..2] {
        assert!(
            batch
                .iter()
                .any(|k| k.target == PackTarget::Node(*id) && k.profile.is_empty())
        );
    }
    assert!(batch.iter().any(|k| k.target == PackTarget::Tenant));
}
