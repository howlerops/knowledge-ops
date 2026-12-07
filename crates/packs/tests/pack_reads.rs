//! Spec 0140: finding a pack reads by target, not the whole Pack type. Counted.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::Graph;
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, Usage};
use ko_packs::{PackBuilder, PackConfig, PackKey, best_pack};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError, records_of,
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

struct World {
    t: T,
    store: Arc<Logging>,
    scope: ScopeId,
    private: ScopeId,
    node: NodeId,
    other_node: NodeId,
    goal: GoalId,
    unserved_goal: GoalId,
    lead: PersonId,
}

fn pack(
    scope: ScopeId,
    target: PackTarget,
    profile: &[&str],
    cites: usize,
    head: &CommitId,
) -> Pack {
    Pack {
        id: PackId::new(),
        scope,
        target,
        label_set: labels(profile),
        summary: "s".into(),
        citations: (0..cites).map(|_| ClaimId::new()).collect(),
        open_conflicts: Vec::new(),
        built_at: ts(),
        built_from: head.clone(),
    }
}

async fn world(filler: usize) -> World {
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
    let builder = PackBuilder::new(graph.clone(), model.clone(), PackConfig::default());
    let t = T {
        graph,
        tenant,
        boot,
        admin: admin_id,
        model,
        builder,
    };
    t.role("lead", &["confidential"]).await;
    let lead = t.add_person("Lee", &["lead"]).await;
    let scope = t.tenant_scope();
    let private = t
        .graph
        .view(&t.admin_ctx(), &Ref::main())
        .await
        .unwrap()
        .scope_for(&ScopeKind::PersonProfile(t.admin))
        .unwrap();
    let node = t.node("Team", "Alpha", &[scope]).await;
    let other_node = t.node("Team", "Beta", &[scope]).await;
    let goal = GoalId::new();
    let unserved_goal = GoalId::new();
    let unserved_goal_node: NodeId = unserved_goal.into();
    for g in [goal, unserved_goal] {
        t.put(
            Record::new(Goal {
                id: g,
                kind: GoalKind::Goal,
                title: "G".into(),
                description: String::new(),
                parent: None,
            })
            .with_scope(scope),
        )
        .await;
    }
    let _ = unserved_goal_node;
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    tx.link(SERVES_GOAL, node, goal.into());
    tx.commit_at(Cause::Human, "link", Vec::new(), ts())
        .await
        .unwrap();
    let head = t.head().await;

    // Packs of the targets under test: different profiles, citation counts, scopes (one in the
    // admin's private scope, which the lead cannot read), a pack whose node labels are empty but
    // whose label_set is {finance} (the lead is not cleared for it), and an equal-rank pair.
    let targets = [
        PackTarget::Tenant,
        PackTarget::Node(node),
        PackTarget::Type(TypeName::new("Team")),
        PackTarget::Goal(goal),
    ];
    let mut tx = t.graph.tx(&t.sys(), &BranchName::main()).await.unwrap();
    for target in &targets {
        let shapes: [(ScopeId, &[&str], usize, &[&str]); 7] = [
            (scope, &[], 3, &[]),
            (scope, &[], 5, &[]),
            (scope, &["confidential"], 1, &["confidential"]),
            (scope, &["confidential"], 1, &["confidential"]),
            (private, &["confidential"], 9, &["confidential"]),
            (scope, &["confidential", "finance"], 9, &[]),
            (scope, &["finance"], 7, &[]),
        ];
        for (sc, profile, cites, node_labels) in shapes {
            let p = pack(sc, target.clone(), profile, cites, &head);
            tx.put(
                Record::new(p)
                    .with_labels(labels(node_labels))
                    .with_scope(sc),
            )
            .unwrap();
        }
    }
    // Packs of other targets, and of a type that is a prefix of the wanted one.
    for target in [
        PackTarget::Node(other_node),
        PackTarget::Type(TypeName::new("Teams")),
        PackTarget::Goal(unserved_goal),
    ] {
        for profile in [&[][..], &["confidential"]] {
            tx.put(
                Record::new(pack(scope, target.clone(), profile, 40, &head))
                    .with_labels(labels(profile))
                    .with_scope(scope),
            )
            .unwrap();
        }
    }
    for i in 0..filler {
        let target = match i % 3 {
            0 => PackTarget::Node(NodeId::new()),
            1 => PackTarget::Type(TypeName::new(format!("Filler{i}"))),
            _ => PackTarget::Goal(GoalId::new()),
        };
        tx.put(Record::new(pack(scope, target, &[], 2, &head)).with_scope(scope))
            .unwrap();
    }
    tx.commit_at(Cause::Human, "packs", Vec::new(), ts())
        .await
        .unwrap();
    World {
        t,
        store,
        scope,
        private,
        node,
        other_node,
        goal,
        unserved_goal,
        lead,
    }
}

impl World {
    fn targets(&self) -> Vec<PackTarget> {
        vec![
            PackTarget::Tenant,
            PackTarget::Node(self.node),
            PackTarget::Type(TypeName::new("Team")),
            PackTarget::Goal(self.goal),
            PackTarget::Node(NodeId::new()),
            PackTarget::Node(self.other_node),
            PackTarget::Goal(self.unserved_goal),
        ]
    }
}

/// What the old code chose, computed from a listing and the stated rules: the principal reads a
/// pack when it is in the tenant scope (the private scope is the admin's) and its node labels
/// are within their clearances; best_pack also needs label_set within them; largest profile,
/// then most citations, then smallest id.
async fn expected(
    w: &World,
    target: &PackTarget,
    clearances: &LabelSet,
    system: bool,
) -> Option<PackId> {
    let store = w.t.graph.system_store(&w.t.sys()).unwrap();
    let all = records_of::<Pack>(&*store, &w.t.sys(), &Ref::main())
        .await
        .unwrap();
    let mut cands: Vec<&Record<Pack>> = all
        .iter()
        .filter(|p| p.value.target == *target)
        .filter(|p| system || p.scopes.contains(&w.scope))
        .filter(|p| system || p.labels.is_subset(clearances))
        .filter(|p| system || p.value.label_set.is_subset(clearances))
        .collect();
    cands.sort_by(|a, b| {
        let ka = (a.value.label_set.iter().count(), a.value.citations.len());
        let kb = (b.value.label_set.iter().count(), b.value.citations.len());
        kb.cmp(&ka).then(a.value.id.cmp(&b.value.id))
    });
    cands.first().map(|p| p.value.id)
}

#[tokio::test]
async fn best_pack_reads_the_same_on_a_small_and_a_large_tenant_and_never_lists_packs() {
    let small = world(10).await;
    let large = world(2_000).await;
    for (w, name) in [(&small, "small"), (&large, "large")] {
        let view =
            w.t.graph
                .view(&w.t.admin_ctx(), &Ref::main())
                .await
                .unwrap();
        w.store.take();
        for target in w.targets() {
            best_pack(&view, &target).await.unwrap();
        }
        let calls = w.store.take();
        assert!(
            !calls.iter().any(|c| c.starts_with("nodes_by_type Pack")),
            "{name}: {calls:?}"
        );
        assert!(calls.iter().any(|c| c.starts_with("nodes_by_prop")));
    }
    // Same calls, per target, on both sizes.
    let mut seen = Vec::new();
    for w in [&small, &large] {
        let view =
            w.t.graph
                .view(&w.t.admin_ctx(), &Ref::main())
                .await
                .unwrap();
        let mut per = Vec::new();
        for target in w.targets() {
            w.store.take();
            best_pack(&view, &target).await.unwrap();
            per.push(w.store.take());
        }
        seen.push(per);
    }
    assert_eq!(seen[0], seen[1]);
}

#[tokio::test]
async fn best_pack_chooses_what_the_listing_chose() {
    let w = world(30).await;
    let admin_view =
        w.t.graph
            .view(&w.t.admin_ctx(), &Ref::main())
            .await
            .unwrap();
    let sys_view = w.t.graph.view(&w.t.sys(), &Ref::main()).await.unwrap();
    let lead_view =
        w.t.graph
            .view(&w.t.person_ctx(w.lead), &Ref::main())
            .await
            .unwrap();
    let lead_clear = labels(&["confidential"]);
    let none = LabelSet::empty();
    let _ = w.private;
    for target in w.targets() {
        let got = best_pack(&sys_view, &target).await.unwrap();
        assert_eq!(
            got.map(|p| p.value.id),
            expected(&w, &target, &none, true).await,
            "system {target:?}"
        );
        let got = best_pack(&lead_view, &target).await.unwrap();
        assert_eq!(
            got.map(|p| p.value.id),
            expected(&w, &target, &lead_clear, false).await,
            "lead {target:?}"
        );
        let got = best_pack(&admin_view, &target).await.unwrap();
        let admin_clear = admin_view.principal().clearances.clone();
        let sys = admin_view.principal().system;
        let exp = {
            // The admin may read the private scope too; compute with their own clearances.
            let store = w.t.graph.system_store(&w.t.sys()).unwrap();
            let all = records_of::<Pack>(&*store, &w.t.sys(), &Ref::main())
                .await
                .unwrap();
            let mut c: Vec<&Record<Pack>> = all
                .iter()
                .filter(|p| p.value.target == target)
                .filter(|p| sys || p.value.label_set.is_subset(&admin_clear))
                .filter(|p| sys || p.labels.is_subset(&admin_clear))
                .collect();
            c.sort_by(|a, b| {
                let ka = (a.value.label_set.iter().count(), a.value.citations.len());
                let kb = (b.value.label_set.iter().count(), b.value.citations.len());
                kb.cmp(&ka).then(a.value.id.cmp(&b.value.id))
            });
            c.first().map(|p| p.value.id)
        };
        assert_eq!(got.map(|p| p.value.id), exp, "admin {target:?}");
    }
    // The lead really is held back: for the Node target the best pack overall is not theirs.
    let lead_pick = best_pack(&lead_view, &PackTarget::Node(w.node))
        .await
        .unwrap()
        .unwrap();
    let sys_pick = best_pack(&sys_view, &PackTarget::Node(w.node))
        .await
        .unwrap()
        .unwrap();
    assert_ne!(lead_pick.value.id, sys_pick.value.id);
    assert_eq!(lead_pick.value.label_set, lead_clear);
}

/// The calls and the keys of `stale_after` for a commit that adds a claim about the node.
async fn stale(w: &World) -> (Vec<String>, Vec<PackKey>) {
    let (_, commit) = w.t.claim(w.node, "a change", 0.9, &[], &[w.scope]).await;
    w.store.take();
    let keys = w.t.builder.stale_after(&w.t.sys(), &commit).await.unwrap();
    (w.store.take(), keys)
}

#[tokio::test]
async fn stale_after_finds_goal_packs_by_target_and_gives_the_same_keys() {
    let small = world(10).await;
    let large = world(2_000).await;
    let (a, ka) = stale(&small).await;
    let (b, kb) = stale(&large).await;
    assert_eq!(a, b, "same calls on 10 and 2,000 unrelated packs");
    assert!(
        !a.iter().any(|c| c.starts_with("nodes_by_type Pack")),
        "{a:?}"
    );
    for (w, keys) in [(&small, &ka), (&large, &kb)] {
        // The claim's profile is every profile covering no labels: the empty one and the lead's.
        let profiles = [LabelSet::empty(), labels(&["confidential"])];
        let mut want: Vec<(String, String)> = Vec::new();
        for target in [
            PackTarget::Tenant,
            PackTarget::Node(w.node),
            PackTarget::Type(TypeName::new("Team")),
            // The node serves `goal`, which has packs; `unserved_goal` has packs but is not
            // served.
            PackTarget::Goal(w.goal),
        ] {
            for p in &profiles {
                want.push((format!("{target:?}"), p.key()));
            }
        }
        want.sort();
        let mut got: Vec<(String, String)> = keys
            .iter()
            .map(|k| {
                assert_eq!(k.scope, w.scope);
                (format!("{:?}", k.target), k.profile.key())
            })
            .collect();
        got.sort();
        assert_eq!(got, want);
    }
}
