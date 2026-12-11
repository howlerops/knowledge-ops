#![allow(clippy::unwrap_used, clippy::expect_used)]
//! Spec 0201: the conflicts list answers quickly.
//!
//! * The number of store round trips of `GET /v1/conflicts` does not grow with the number of
//!   conflicts listed (counting store under the runtime, memory and Postgres).
//! * `?count=1`, `?limit=` and `?cursor=` behave as documented, and a page is the same
//!   conflicts, in the same order, as the unpaged list.
//! * The output for a fixed fixture is what the one-read-per-side implementation answered
//!   (the `GOLDEN_*` texts were recorded from it, and the new output was compared with its
//!   output byte for byte before it was removed; ids and times are replaced by their order of
//!   appearance).
//! * Whole cost: see `the_whole_cost_is_constant` (needs the `ko-graph` change of the spec).
//! * Access is unchanged: a restricted member sees the conflicts, sides and files they saw.
//!
//! The Postgres part needs `KO_TEST_DATABASE_URL` (skipped, saying so, without it).

mod common;

use std::collections::BTreeMap;
use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use axum::http::StatusCode;
use chrono::{DateTime, Duration, Utc};
use common::*;
use ko_kernel::{
    Actor, BranchName, Cause, Claim, ClaimId, ClaimKind, ClaimObject, ClaimStatus, Conflict,
    ConflictId, ConflictStatus, Label, LabelSet, NodeId, PersonId, Record, ScopeKind,
};
use ko_kernel::{LogOdds, TenantId};
use ko_store::{MemoryStore, Ref, Store};
use serde_json::{Value, json};

mod counting {
    use super::*;
    use ko_kernel::{CommitId, CommitMeta, Edge, EdgeId, Node, TenantCtx, TypeName};
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MergeOutcome, MergeResolution, NodeVersion, Purge,
        PurgeBlock, Purged, SearchHit, StoreError,
    };

    /// Forwards every `Store` method (so the inner store's own implementation is reached) and
    /// counts the calls made while `on`.
    pub struct Counting {
        inner: Arc<dyn Store>,
        pub on: AtomicBool,
        total: AtomicUsize,
        by: Mutex<BTreeMap<&'static str, usize>>,
    }

    impl Counting {
        pub fn new(inner: Arc<dyn Store>) -> Arc<Self> {
            Arc::new(Self {
                inner,
                on: AtomicBool::new(false),
                total: AtomicUsize::new(0),
                by: Mutex::new(BTreeMap::new()),
            })
        }

        fn hit(&self, name: &'static str) {
            if self.on.load(Ordering::SeqCst) {
                self.total.fetch_add(1, Ordering::SeqCst);
                *self.by.lock().unwrap().entry(name).or_default() += 1;
            }
        }

        /// Calls since the last `take`, in total and by method.
        pub fn take(&self) -> (usize, BTreeMap<&'static str, usize>) {
            (
                self.total.swap(0, Ordering::SeqCst),
                std::mem::take(&mut *self.by.lock().unwrap()),
            )
        }
    }

    #[async_trait::async_trait]
    impl Store for Counting {
        async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
            self.hit("create_graph");
            self.inner.create_graph(c, m).await
        }
        async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
            self.hit("graph_exists");
            self.inner.graph_exists(c).await
        }
        async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
            self.hit("branches");
            self.inner.branches(c).await
        }
        async fn create_branch(
            &self,
            c: &TenantCtx,
            n: &BranchName,
            f: &Ref,
        ) -> Result<BranchInfo, StoreError> {
            self.hit("create_branch");
            self.inner.create_branch(c, n, f).await
        }
        async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
            self.hit("delete_branch");
            self.inner.delete_branch(c, n).await
        }
        async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
            self.hit("resolve");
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
            self.hit("commit");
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
            self.hit("merge");
            self.inner.merge(c, s, t, r, m).await
        }
        async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
            self.hit("get_commit");
            self.inner.get_commit(c, id).await
        }
        async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
            self.hit("log");
            self.inner.log(c, at, l).await
        }
        async fn commit_at(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            at: DateTime<Utc>,
        ) -> Result<Option<CommitId>, StoreError> {
            self.hit("commit_at");
            self.inner.commit_at(c, b, at).await
        }
        async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
            self.hit("diff");
            self.inner.diff(c, f, t).await
        }
        async fn get_node(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: NodeId,
        ) -> Result<Option<Node>, StoreError> {
            self.hit("get_node");
            self.inner.get_node(c, at, id).await
        }
        async fn get_nodes(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ids: &[NodeId],
        ) -> Result<Vec<Option<Node>>, StoreError> {
            self.hit("get_nodes");
            self.inner.get_nodes(c, at, ids).await
        }
        async fn get_edge(
            &self,
            c: &TenantCtx,
            at: &Ref,
            id: EdgeId,
        ) -> Result<Option<Edge>, StoreError> {
            self.hit("get_edge");
            self.inner.get_edge(c, at, id).await
        }
        async fn nodes_by_type(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ty: &TypeName,
        ) -> Result<Vec<Node>, StoreError> {
            self.hit("nodes_by_type");
            self.inner.nodes_by_type(c, at, ty).await
        }
        async fn nodes_by_prop(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ty: &TypeName,
            key: &str,
            value: &Value,
        ) -> Result<Vec<Node>, StoreError> {
            self.hit("nodes_by_prop");
            self.inner.nodes_by_prop(c, at, ty, key, value).await
        }
        async fn nodes_by_prop_path(
            &self,
            c: &TenantCtx,
            at: &Ref,
            ty: &TypeName,
            path: &[&str],
            value: &Value,
        ) -> Result<Vec<Node>, StoreError> {
            self.hit("nodes_by_prop_path");
            self.inner.nodes_by_prop_path(c, at, ty, path, value).await
        }
        async fn edges_from(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.hit("edges_from");
            self.inner.edges_from(c, at, n, ty).await
        }
        async fn edges_to(
            &self,
            c: &TenantCtx,
            at: &Ref,
            n: NodeId,
            ty: Option<&str>,
        ) -> Result<Vec<Edge>, StoreError> {
            self.hit("edges_to");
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
            self.hit("search_text");
            self.inner.search_text(c, at, q, t, l).await
        }
        async fn purge_history(&self, c: &TenantCtx, p: &Purge) -> Result<Purged, StoreError> {
            self.hit("purge_history");
            self.inner.purge_history(c, p).await
        }
        async fn node_versions(
            &self,
            c: &TenantCtx,
            ids: &[NodeId],
        ) -> Result<Vec<NodeVersion>, StoreError> {
            self.hit("node_versions");
            self.inner.node_versions(c, ids).await
        }
        async fn node_versions_mentioning(
            &self,
            c: &TenantCtx,
            ids: &[NodeId],
        ) -> Result<Vec<NodeVersion>, StoreError> {
            self.hit("node_versions_mentioning");
            self.inner.node_versions_mentioning(c, ids).await
        }
        async fn edges_to_ever(
            &self,
            c: &TenantCtx,
            to: &[NodeId],
            ty: &str,
        ) -> Result<Vec<Edge>, StoreError> {
            self.hit("edges_to_ever");
            self.inner.edges_to_ever(c, to, ty).await
        }
        async fn redacted_commits(&self, c: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
            self.hit("redacted_commits");
            self.inner.redacted_commits(c).await
        }
        async fn purge_blocked(&self, c: &TenantCtx) -> Result<Option<PurgeBlock>, StoreError> {
            self.hit("purge_blocked");
            self.inner.purge_blocked(c).await
        }
    }
}

use counting::Counting;

const BOUNDARY: &str = "----ko-test-boundary";

fn at(secs: i64) -> DateTime<Utc> {
    ts() + Duration::seconds(secs)
}

/// What the fixture made, to pick conflicts by position in the list.
struct Made {
    /// Conflict ids in listing order (opened_at ascending).
    ids: Vec<ConflictId>,
    sides: Vec<[ClaimId; 2]>,
}

/// Writes `n` open conflicts (two claims each) straight into the graph, opened one second
/// apart, so the order of the list is known. Position 1 has a confidential claim, position 2 is
/// private to the admin, position 3 is resolved (a closed conflict).
async fn write_conflicts(w: &World, f: &Fixture, n: usize) -> Made {
    let rt = w.rt.tenant(f.tenant).await.unwrap();
    let sys = rt.ctx(Actor::System);
    let view = rt.graph.view(&sys, &Ref::main()).await.unwrap();
    let tenant_scope = view.scope_for(&ScopeKind::Tenant).unwrap();
    let private = view
        .scope_for(&ScopeKind::PersonPrivate(f.admin))
        .unwrap_or(tenant_scope);
    let mut tx = rt.graph.tx(&sys, &BranchName::main()).await.unwrap();
    let mut made = Made {
        ids: Vec::new(),
        sides: Vec::new(),
    };
    for i in 0..n {
        let mut claims = Vec::new();
        for side in 0..2 {
            let id = ClaimId::new();
            let mut rec = Record::new(Claim {
                id,
                subject: NodeId::new(),
                predicate: format!("terms_{i}"),
                object: ClaimObject::Value(json!(format!("net {}", 30 + side * 15))),
                statement: format!("Customer {i} pays net {} days.", 30 + side * 15),
                kind: ClaimKind::Fact,
                status: ClaimStatus::Active,
                belief: LogOdds::new(0.5 + side as f64),
                confidential: false,
                asserted_at: at(i as i64),
            })
            .with_scope(tenant_scope);
            if i == 1 && side == 1 {
                rec = rec.with_labels(LabelSet::from_labels([Label::new(
                    ko_graph::LABEL_CONFIDENTIAL,
                )
                .unwrap()]));
            }
            tx.put(rec).unwrap();
            claims.push(id);
        }
        let id = ConflictId::new();
        let mut rec = Record::new(Conflict {
            id,
            claims: claims.clone(),
            status: if i == 3 {
                ConflictStatus::Resolved
            } else {
                ConflictStatus::Open
            },
            owner: (i % 2 == 0).then_some(f.admin),
            summary: format!("Customer {i}: net 30 against net 45."),
            resolution: None,
            opened_at: at(i as i64),
        })
        .with_scope(if i == 2 { private } else { tenant_scope });
        if i == 2 {
            rec = rec.with_scope(private);
        }
        tx.put(rec).unwrap();
        made.ids.push(id);
        made.sides.push([claims[0], claims[1]]);
    }
    tx.commit_at(Cause::Human, "conflicts", Vec::new(), ts())
        .await
        .unwrap();
    made
}

async fn upload(w: &World, token: &str, name: &str, bytes: &[u8], placement: &str) -> String {
    let mut body = Vec::new();
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"placement\"\r\n\r\n{placement}\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(
        format!(
            "--{BOUNDARY}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"{name}\"\r\nContent-Type: text/plain\r\n\r\n"
        )
        .as_bytes(),
    );
    body.extend_from_slice(bytes);
    body.extend_from_slice(format!("\r\n--{BOUNDARY}--\r\n").as_bytes());
    let r = w
        .post_bytes(
            "/v1/files",
            token,
            &format!("multipart/form-data; boundary={BOUNDARY}"),
            body,
        )
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
    r.json()["id"].as_str().unwrap().to_owned()
}

async fn attach(w: &World, token: &str, conflict: ConflictId, item: &str, side: Option<ClaimId>) {
    let mut body = json!({ "item": item });
    if let Some(side) = side {
        body["side"] = json!(side.to_string());
    }
    let r = w
        .post(&format!("/v1/conflicts/{conflict}/evidence"), token, body)
        .await;
    assert_eq!(r.status, StatusCode::CREATED, "{}", r.text());
}

/// A world over a counting store, a tenant with `n` conflicts, and the admin and member tokens.
async fn setup(
    inner: Arc<dyn Store>,
    n: usize,
    evidence_on: &[usize],
) -> (World, Arc<Counting>, Fixture, String, Made) {
    let store = Counting::new(inner);
    let w = World::with_options(WorldOptions {
        vault: true,
        store: Some(store.clone()),
        ..WorldOptions::default()
    });
    let f = w.tenant("acme").await;
    let (_, bea) = w.member(&f, "Bea", None, &["member"]).await;
    let made = write_conflicts(&w, &f, n).await;
    for (k, pos) in evidence_on.iter().enumerate() {
        let company = upload(
            &w,
            &f.admin_token,
            &format!("contract-{k}.txt"),
            format!("the signed contract {k} says net 45").as_bytes(),
            "company",
        )
        .await;
        attach(&w, &f.admin_token, made.ids[*pos], &company, None).await;
        attach(
            &w,
            &f.admin_token,
            made.ids[*pos],
            &company,
            Some(made.sides[*pos][1]),
        )
        .await;
        // A file only its uploader may read, so the list shows a hidden count to others.
        let mine = upload(
            &w,
            &f.admin_token,
            &format!("private-{k}.txt"),
            format!("the admin's own notes {k}").as_bytes(),
            "personal",
        )
        .await;
        attach(&w, &f.admin_token, made.ids[*pos], &mine, None).await;
    }
    (w, store, f, bea, made)
}

/// The number of store calls one request makes.
async fn calls(w: &World, store: &Counting, token: &str, uri: &str) -> Cost {
    // Warm anything the first request caches (the runtime of the tenant).
    let _ = w.get(uri, token).await;
    store.on.store(true, Ordering::SeqCst);
    let _ = store.take();
    let r = w.get(uri, token).await;
    store.on.store(false, Ordering::SeqCst);
    assert_eq!(r.status, StatusCode::OK, "{}", r.text());
    let (n, by) = store.take();
    eprintln!("COST {uri}: {n} {by:?}");
    Cost {
        total: n,
        by,
        body: r.json(),
    }
}

struct Cost {
    total: usize,
    by: BTreeMap<&'static str, usize>,
    body: Value,
}

impl Cost {
    fn of(&self, method: &str) -> usize {
        self.by.get(method).copied().unwrap_or(0)
    }
}

/// Ids and times replaced by their order of appearance, so two runs over fresh ids compare.
fn normalise(v: &Value, seen: &mut BTreeMap<String, usize>) -> Value {
    match v {
        Value::String(s) if looks_like_id(s) || looks_like_time(s) => {
            let next = seen.len();
            let n = *seen.entry(s.clone()).or_insert(next);
            json!(format!("#{n}"))
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| normalise(x, seen)).collect()),
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, x)| {
                    // An id used as a key (the sides of the evidence) was met as a value
                    // before: the claims come first.
                    let key = if looks_like_id(k) {
                        let next = seen.len();
                        format!("#{}", *seen.entry(k.clone()).or_insert(next))
                    } else {
                        k.clone()
                    };
                    (key, normalise(x, seen))
                })
                .collect(),
        ),
        other => other.clone(),
    }
}

fn looks_like_id(s: &str) -> bool {
    s.len() == 36 && s.matches('-').count() == 4
}

fn looks_like_time(s: &str) -> bool {
    s.len() >= 20 && s.as_bytes().get(4) == Some(&b'-') && s.contains('T')
}

/// Keys of a conflict that vary between runs (the id of an uploaded file's time) are normalised
/// above; what stays is the shape and the order.
fn shape(v: &Value) -> String {
    let mut seen = BTreeMap::new();
    serde_json::to_string_pretty(&normalise(v, &mut seen)).unwrap()
}

// ---------------------------------------------------------------- the same output

/// The fixture the golden output was taken from, before the list was batched.
async fn golden_fixture(inner: Arc<dyn Store>) -> (World, Fixture, String, Made) {
    let (w, _, f, bea, made) = setup(inner, 5, &[0, 4]).await;
    (w, f, bea, made)
}

#[tokio::test]
async fn the_list_is_byte_for_byte_what_it_was() {
    let (w, f, bea, _) = golden_fixture(Arc::new(MemoryStore::new())).await;
    let mut checks = Vec::new();
    for (who, token, golden) in [
        ("admin", &f.admin_token, GOLDEN_ADMIN),
        ("member", &bea, GOLDEN_MEMBER),
    ] {
        let got = w.get("/v1/conflicts", token).await.json();
        checks.push((who, got, golden));
    }
    for (who, got, golden) in checks {
        assert_eq!(shape(&got), golden.trim(), "{who}");
    }
}

#[tokio::test]
async fn closed_conflicts_are_what_they_were() {
    let (w, f, bea, _) = golden_fixture(Arc::new(MemoryStore::new())).await;
    let mut checks = Vec::new();
    for (who, token, golden) in [
        ("admin", &f.admin_token, GOLDEN_CLOSED_ADMIN),
        ("member", &bea, GOLDEN_CLOSED_MEMBER),
    ] {
        let got = w.get("/v1/conflicts?include=closed", token).await.json();
        checks.push((who, got, golden));
    }
    for (who, got, golden) in checks {
        assert_eq!(shape(&got), golden.trim(), "{who}");
    }
}

// ---------------------------------------------------------------- the cost

/// Store calls of the list for 1, 10 and 50 conflicts (admin, member, count).
struct Row {
    n: usize,
    list: Cost,
    member: Cost,
    count: Cost,
}

async fn measure(inner: impl Fn() -> Arc<dyn Store>, label: &str) -> Vec<Row> {
    let mut rows = Vec::new();
    for n in [1usize, 10, 50] {
        let (w, store, f, bea, _) = setup(inner(), n, &[]).await;
        let list = calls(&w, &store, &f.admin_token, "/v1/conflicts").await;
        let member = calls(&w, &store, &bea, "/v1/conflicts").await;
        let count = calls(&w, &store, &f.admin_token, "/v1/conflicts?count=1").await;
        eprintln!(
            "COST {label} n={n}: list admin {}, list member {}, count {}",
            list.total, member.total, count.total
        );
        // The closed one is at position 3, once there is one.
        let open = n - usize::from(n > 3);
        assert_eq!(count.body["open"], json!(open), "{}", count.body);
        assert_eq!(list.body["conflicts"].as_array().unwrap().len(), open);
        rows.push(Row {
            n,
            list,
            member,
            count,
        });
    }
    rows
}

/// What every read of the list needs however many conflicts there are: the caller's view (who
/// they are, what they may read), the conflicts, one read of the sides, one for the files.
const BOUND: usize = 24;
/// The same for `?count=1`: the view and the conflicts.
const COUNT_BOUND: usize = 20;

/// The reads this crate makes do not grow with the conflicts: one read of the conflicts, one
/// of all their sides, one that names the conflicts with files, whatever their number.
async fn the_reads_of_the_list_are_constant(inner: impl Fn() -> Arc<dyn Store>, label: &str) {
    let rows = measure(inner, label).await;
    for row in &rows {
        for (cost, first) in [(&row.list, &rows[0].list), (&row.member, &rows[0].member)] {
            assert_eq!(cost.of("nodes_by_type"), 1, "{label} n={}", row.n);
            assert_eq!(cost.of("get_nodes"), 1, "{label} n={}", row.n);
            assert_eq!(cost.of("edges_to_ever"), 1, "{label} n={}", row.n);
            // No conflict has a file, so none is read for its files: the reads of edges are
            // the caller's own, as for one conflict.
            for m in ["edges_to", "edges_from"] {
                assert_eq!(cost.of(m), first.of(m), "{label} n={} {m}", row.n);
            }
        }
        assert_eq!(row.count.of("nodes_by_type"), 1);
        assert_eq!(row.count.of("get_nodes"), 0, "the count reads no side");
        assert!(
            row.count.total <= COUNT_BOUND,
            "{label}: {}",
            row.count.total
        );
    }
    let (one, fifty) = (&rows[0], &rows[2]);
    assert_eq!(
        one.count.total, fifty.count.total,
        "{label}: the count does not grow"
    );
    // The view's own per-claim check for an erased claim (two reads a claim, in `ko-graph`) is
    // all that grows; see `the_whole_cost_is_constant`.
    let claims = 2 * (fifty.n - 1);
    assert!(
        fifty.list.total <= one.list.total + 2 * claims,
        "{label}: 1 -> {}, 50 -> {}",
        one.list.total,
        fifty.list.total
    );
}

/// The whole cost of the list is constant: 50 conflicts cost what 1 costs. Needs `ko-graph`'s
/// `View::nodes` to check the claims it reads for an erasure together (the patch of spec 0201,
/// `redact_erased_many`); without it each claim costs two store calls.
async fn the_whole_cost_is_constant(inner: impl Fn() -> Arc<dyn Store>, label: &str) {
    let rows = measure(inner, label).await;
    let (one, ten, fifty) = (&rows[0], &rows[1], &rows[2]);
    for who in [|r: &Row| r.list.total, |r: &Row| r.member.total] {
        assert!(
            who(fifty) <= BOUND,
            "{label}: 50 conflicts cost {} store calls, more than {BOUND}",
            who(fifty)
        );
        assert!(
            who(fifty) <= who(ten) && who(ten) <= who(one),
            "{label}: the cost grows with the conflicts: 1 -> {}, 10 -> {}, 50 -> {}",
            who(one),
            who(ten),
            who(fifty)
        );
    }
}

#[tokio::test]
async fn memory_the_reads_of_the_list_are_constant() {
    the_reads_of_the_list_are_constant(|| Arc::new(MemoryStore::new()), "memory").await;
}

#[tokio::test]
async fn memory_the_whole_cost_is_constant() {
    the_whole_cost_is_constant(|| Arc::new(MemoryStore::new()), "memory").await;
}

/// A conflict with files costs its own reads (the files and who may read them), and only
/// that: what files add to the list does not depend on how many conflicts have none.
#[tokio::test]
async fn files_cost_only_the_conflicts_that_have_them() {
    let mut extra = Vec::new();
    for n in [10usize, 30] {
        let mut totals = Vec::new();
        for evidence in [&[][..], &[0, 4][..]] {
            let (w, store, f, _, _) = setup(Arc::new(MemoryStore::new()), n, evidence).await;
            let cost = calls(&w, &store, &f.admin_token, "/v1/conflicts").await;
            totals.push(cost.total);
        }
        eprintln!(
            "COST files n={n}: without {}, with files on 2: {}",
            totals[0], totals[1]
        );
        extra.push(totals[1] - totals[0]);
    }
    assert_eq!(
        extra[0], extra[1],
        "the cost of two conflicts' files: {extra:?}"
    );
}

// ---------------------------------------------------------------- paging and the count

#[tokio::test]
async fn paging_and_the_count() {
    let (w, _, f, bea, made) = setup(Arc::new(MemoryStore::new()), 12, &[]).await;
    let all = w.get("/v1/conflicts", &f.admin_token).await.json();
    let ids = |v: &Value| -> Vec<String> {
        v["conflicts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|c| c["id"].as_str().unwrap().to_owned())
            .collect()
    };
    let everything = ids(&all);
    // Without parameters: the whole first page (50 at most), no cursor when it is all.
    assert!(all.get("next_cursor").is_none_or(Value::is_null), "{all}");
    // Position 2 is private to the admin and position 3 is closed: both are known.
    assert_eq!(everything.len(), 11);
    assert!(!everything.contains(&made.ids[3].to_string()));

    let mut paged = Vec::new();
    let mut cursor: Option<String> = None;
    let mut pages = 0;
    loop {
        let uri = match &cursor {
            Some(c) => format!("/v1/conflicts?limit=3&cursor={c}"),
            None => "/v1/conflicts?limit=3".to_owned(),
        };
        let page = w.get(&uri, &f.admin_token).await.json();
        assert!(page["conflicts"].as_array().unwrap().len() <= 3);
        paged.extend(ids(&page));
        pages += 1;
        match page["next_cursor"].as_str() {
            Some(c) => cursor = Some(c.to_owned()),
            None => break,
        }
        assert!(pages < 10, "the cursor does not advance");
    }
    assert_eq!(paged, everything, "pages are the list, in order");
    assert_eq!(pages, 4);

    // The member sees fewer, and pages over what they see.
    let mine = w.get("/v1/conflicts", &bea).await.json();
    assert_eq!(ids(&mine).len(), 10, "not the admin's private one");
    let page = w.get("/v1/conflicts?limit=4", &bea).await.json();
    assert_eq!(page["conflicts"].as_array().unwrap().len(), 4);
    assert!(page["next_cursor"].is_string());

    // The count is what the list holds for that caller.
    assert_eq!(
        w.get("/v1/conflicts?count=1", &f.admin_token).await.json(),
        json!({ "open": 11 })
    );
    assert_eq!(
        w.get("/v1/conflicts?count=1", &bea).await.json(),
        json!({ "open": 10 })
    );

    // The limit is capped and checked.
    for bad in ["limit=0", "limit=abc", "cursor=nonsense"] {
        let r = w.get(&format!("/v1/conflicts?{bad}"), &f.admin_token).await;
        assert_eq!(r.status, StatusCode::BAD_REQUEST, "{bad}: {}", r.text());
    }
    let r = w.get("/v1/conflicts?limit=100000", &f.admin_token).await;
    assert_eq!(
        r.status,
        StatusCode::OK,
        "a large limit is capped, not refused"
    );
    assert_eq!(
        w.get("/v1/conflicts?count=1", "nobody").await.status,
        StatusCode::UNAUTHORIZED
    );
}

#[tokio::test]
async fn evidence_is_listed_for_the_page_and_hidden_files_are_counted() {
    let (w, _, f, bea, made) = setup(Arc::new(MemoryStore::new()), 8, &[0, 5]).await;
    let list = w.get("/v1/conflicts", &bea).await.json();
    let first = &list["conflicts"][0];
    assert_eq!(first["id"], json!(made.ids[0].to_string()));
    let side = made.sides[0][1].to_string();
    assert_eq!(first["evidence"]["items"][0]["name"], "contract-0.txt");
    assert_eq!(
        first["evidence"]["sides"][&side]["items"][0]["name"],
        "contract-0.txt"
    );
    // Bea may not read the admin's personal file; she is told there is one.
    assert_eq!(first["evidence"]["hidden"], 1, "{first}");
    // The admin reads both.
    let list = w.get("/v1/conflicts", &f.admin_token).await.json();
    assert_eq!(
        list["conflicts"][0]["evidence"]["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    // A conflict without files answers the same empty shape for every side.
    let empty = &list["conflicts"][1]["evidence"];
    assert_eq!(empty["items"], json!([]));
    assert_eq!(empty["hidden"], 0);
    assert_eq!(
        empty["sides"].as_object().unwrap().len(),
        2,
        "one entry per side: {empty}"
    );
}

// ---------------------------------------------------------------- postgres

mod pg {
    use super::*;
    use ko_store_pg::PgStore;
    use sqlx::PgPool;

    fn schema_url(base: &str, schema: &str) -> String {
        let mut url = url::Url::parse(base).unwrap();
        url.query_pairs_mut()
            .append_pair("options", &format!("-c search_path={schema}"));
        url.to_string()
    }

    /// Runs `body` over stores in private schemas (one per call of the factory); skipped, saying
    /// so, without a database.
    async fn with_pg<F, Fut>(test: &str, body: F)
    where
        F: FnOnce(Arc<dyn Fn() -> Arc<dyn Store> + Send + Sync>) -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let Ok(base) = std::env::var("KO_TEST_DATABASE_URL") else {
            eprintln!("SKIPPED {test}: KO_TEST_DATABASE_URL is not set");
            return;
        };
        let admin = PgPool::connect(&base).await.unwrap();
        let schemas: Arc<Mutex<Vec<String>>> = Arc::default();
        // The factory is sync, so the stores are made up front: three are enough.
        let mut stores: Vec<Arc<dyn Store>> = Vec::new();
        for _ in 0..4 {
            let schema = format!("ko_s201_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(sqlx::AssertSqlSafe(format!("CREATE SCHEMA {schema}")))
                .execute(&admin)
                .await
                .unwrap();
            let pg = PgStore::connect(&schema_url(&base, &schema)).await.unwrap();
            pg.migrate().await.unwrap();
            stores.push(Arc::new(pg));
            schemas.lock().unwrap().push(schema);
        }
        let stores = Mutex::new(stores);
        let factory: Arc<dyn Fn() -> Arc<dyn Store> + Send + Sync> =
            Arc::new(move || stores.lock().unwrap().pop().expect("a store per call"));
        body(factory).await;
        let made: Vec<String> = schemas.lock().unwrap().clone();
        for schema in &made {
            sqlx::query(sqlx::AssertSqlSafe(format!("DROP SCHEMA {schema} CASCADE")))
                .execute(&admin)
                .await
                .unwrap();
        }
    }

    #[tokio::test]
    async fn postgres_the_reads_of_the_list_are_constant() {
        with_pg("postgres_reads", |factory| async move {
            the_reads_of_the_list_are_constant(move || factory(), "postgres").await;
        })
        .await;
    }

    #[tokio::test]
    async fn postgres_the_whole_cost_is_constant() {
        with_pg("postgres_whole", |factory| async move {
            the_whole_cost_is_constant(move || factory(), "postgres").await;
        })
        .await;
    }

    #[tokio::test]
    async fn postgres_the_list_is_what_it_was() {
        with_pg("postgres_golden", |factory| async move {
            let (w, f, bea, _) = golden_fixture(factory()).await;
            for (token, golden) in [(&f.admin_token, GOLDEN_ADMIN), (&bea, GOLDEN_MEMBER)] {
                let got = w.get("/v1/conflicts", token).await.json();
                assert_eq!(shape(&got), golden.trim());
            }
        })
        .await;
    }
}

#[allow(dead_code)]
fn unused(_: TenantId, _: PersonId) {}

const GOLDEN_ADMIN: &str = r##"
{
  "conflicts": [
    {
      "id": "#0",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 0: net 30 against net 45.",
      "owner": "#1",
      "opened_at": "#2",
      "claims": [
        {
          "id": "#3",
          "statement": "Customer 0 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#4",
          "statement": "Customer 0 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [
          {
            "id": "#5",
            "name": "contract-0.txt",
            "mime": "text/plain",
            "size": 33,
            "extraction": {
              "state": "done",
              "chars": 33,
              "parts": 1
            }
          },
          {
            "id": "#6",
            "name": "private-0.txt",
            "mime": "text/plain",
            "size": 23,
            "extraction": {
              "state": "done",
              "chars": 23,
              "parts": 1
            }
          }
        ],
        "hidden": 0,
        "sides": {
          "#3": {
            "items": [],
            "hidden": 0
          },
          "#4": {
            "items": [
              {
                "id": "#5",
                "name": "contract-0.txt",
                "mime": "text/plain",
                "size": 33,
                "extraction": {
                  "state": "done",
                  "chars": 33,
                  "parts": 1
                }
              }
            ],
            "hidden": 0
          }
        }
      }
    },
    {
      "id": "#7",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 1: net 30 against net 45.",
      "owner": null,
      "opened_at": "#8",
      "claims": [
        {
          "id": "#9",
          "statement": "Customer 1 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#10",
          "statement": "Customer 1 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [],
        "hidden": 0,
        "sides": {
          "#9": {
            "items": [],
            "hidden": 0
          },
          "#10": {
            "items": [],
            "hidden": 0
          }
        }
      }
    },
    {
      "id": "#11",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 2: net 30 against net 45.",
      "owner": "#1",
      "opened_at": "#12",
      "claims": [
        {
          "id": "#13",
          "statement": "Customer 2 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#14",
          "statement": "Customer 2 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [],
        "hidden": 0,
        "sides": {
          "#13": {
            "items": [],
            "hidden": 0
          },
          "#14": {
            "items": [],
            "hidden": 0
          }
        }
      }
    },
    {
      "id": "#15",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 4: net 30 against net 45.",
      "owner": "#1",
      "opened_at": "#16",
      "claims": [
        {
          "id": "#17",
          "statement": "Customer 4 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#18",
          "statement": "Customer 4 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [
          {
            "id": "#19",
            "name": "contract-1.txt",
            "mime": "text/plain",
            "size": 33,
            "extraction": {
              "state": "done",
              "chars": 33,
              "parts": 1
            }
          },
          {
            "id": "#20",
            "name": "private-1.txt",
            "mime": "text/plain",
            "size": 23,
            "extraction": {
              "state": "done",
              "chars": 23,
              "parts": 1
            }
          }
        ],
        "hidden": 0,
        "sides": {
          "#17": {
            "items": [],
            "hidden": 0
          },
          "#18": {
            "items": [
              {
                "id": "#19",
                "name": "contract-1.txt",
                "mime": "text/plain",
                "size": 33,
                "extraction": {
                  "state": "done",
                  "chars": 33,
                  "parts": 1
                }
              }
            ],
            "hidden": 0
          }
        }
      }
    }
  ]
}
"##;

const GOLDEN_MEMBER: &str = r##"
{
  "conflicts": [
    {
      "id": "#0",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 0: net 30 against net 45.",
      "owner": "#1",
      "opened_at": "#2",
      "claims": [
        {
          "id": "#3",
          "statement": "Customer 0 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#4",
          "statement": "Customer 0 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [
          {
            "id": "#5",
            "name": "contract-0.txt",
            "mime": "text/plain",
            "size": 33,
            "extraction": {
              "state": "done",
              "chars": 33,
              "parts": 1
            }
          }
        ],
        "hidden": 1,
        "sides": {
          "#3": {
            "items": [],
            "hidden": 0
          },
          "#4": {
            "items": [
              {
                "id": "#5",
                "name": "contract-0.txt",
                "mime": "text/plain",
                "size": 33,
                "extraction": {
                  "state": "done",
                  "chars": 33,
                  "parts": 1
                }
              }
            ],
            "hidden": 0
          }
        }
      }
    },
    {
      "id": "#6",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 1: net 30 against net 45.",
      "owner": null,
      "opened_at": "#7",
      "claims": [
        {
          "id": "#8",
          "statement": "Customer 1 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        }
      ],
      "evidence": {
        "items": [],
        "hidden": 0,
        "sides": {
          "#8": {
            "items": [],
            "hidden": 0
          }
        }
      }
    },
    {
      "id": "#9",
      "status": "open",
      "closed_reason": null,
      "summary": "Customer 4: net 30 against net 45.",
      "owner": "#1",
      "opened_at": "#10",
      "claims": [
        {
          "id": "#11",
          "statement": "Customer 4 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#12",
          "statement": "Customer 4 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [
          {
            "id": "#13",
            "name": "contract-1.txt",
            "mime": "text/plain",
            "size": 33,
            "extraction": {
              "state": "done",
              "chars": 33,
              "parts": 1
            }
          }
        ],
        "hidden": 1,
        "sides": {
          "#11": {
            "items": [],
            "hidden": 0
          },
          "#12": {
            "items": [
              {
                "id": "#13",
                "name": "contract-1.txt",
                "mime": "text/plain",
                "size": 33,
                "extraction": {
                  "state": "done",
                  "chars": 33,
                  "parts": 1
                }
              }
            ],
            "hidden": 0
          }
        }
      }
    }
  ]
}
"##;

const GOLDEN_CLOSED_ADMIN: &str = r##"
{
  "conflicts": [
    {
      "id": "#0",
      "status": "resolved",
      "closed_reason": null,
      "summary": "Customer 3: net 30 against net 45.",
      "owner": null,
      "opened_at": "#1",
      "claims": [
        {
          "id": "#2",
          "statement": "Customer 3 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#3",
          "statement": "Customer 3 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [],
        "hidden": 0,
        "sides": {
          "#2": {
            "items": [],
            "hidden": 0
          },
          "#3": {
            "items": [],
            "hidden": 0
          }
        }
      }
    }
  ]
}
"##;

const GOLDEN_CLOSED_MEMBER: &str = r##"
{
  "conflicts": [
    {
      "id": "#0",
      "status": "resolved",
      "closed_reason": null,
      "summary": "Customer 3: net 30 against net 45.",
      "owner": null,
      "opened_at": "#1",
      "claims": [
        {
          "id": "#2",
          "statement": "Customer 3 pays net 30 days.",
          "kind": "fact",
          "probability": 0.6224593312018546
        },
        {
          "id": "#3",
          "statement": "Customer 3 pays net 45 days.",
          "kind": "fact",
          "probability": 0.8175744761936437
        }
      ],
      "evidence": {
        "items": [],
        "hidden": 0,
        "sides": {
          "#2": {
            "items": [],
            "hidden": 0
          },
          "#3": {
            "items": [],
            "hidden": 0
          }
        }
      }
    }
  ]
}
"##;
