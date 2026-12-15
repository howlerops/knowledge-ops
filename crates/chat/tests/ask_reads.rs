//! Spec 0139: the store reads of one ask do not grow with the tenant. Counted, not timed.
//!
//! The ask runs the way the server runs it (`ChatEngine::ask` through `AnswerEngine`, mock model,
//! in-memory store behind a call-counting wrapper) on a tenant with a few unrelated records and
//! on one with many (claims, sources, entities, memories of other people, conflicts, threads,
//! turns, topic counters, packs of other subjects, questions). The calls are the same, except the
//! lines listed in `LEFT`, which are asserted so the test documents them.

#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use chrono::{DateTime, Duration, Utc};
use ko_answer::{AnswerConfig, AnswerEngine, CollectSteps};
use ko_chat::{ChatConfig, ChatEngine, Memory, MemoryId, MemoryKind, TopicStats};
use ko_graph::{Bootstrap, Graph};
use ko_kernel::*;
use ko_models::{ChatResponse, MockChat, ModelError, ModelSet, Purpose, Usage};
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};
use serde_json::{Value, json};

fn ts(n: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap() + Duration::seconds(n)
}

/// Counts every read: the method, and for `get_node` the type of what came back.
#[derive(Default)]
struct Logging {
    inner: MemoryStore,
    log: Mutex<Vec<String>>,
}

impl Logging {
    fn note(&self, s: String) {
        if std::env::var_os("KO_TRACE_CALLERS").is_some() {
            let bt = std::backtrace::Backtrace::force_capture().to_string();
            let at: Vec<String> = bt
                .lines()
                .map(str::trim)
                .filter(|l| {
                    l.contains("ko_answer::")
                        || l.contains("ko_chat::")
                        || l.contains("ko_packs::")
                        || l.contains("ko_graph::view")
                })
                .map(|l| {
                    l.split_once(": ")
                        .map_or(l, |x| x.1)
                        .replace("{{closure}}", "")
                })
                .collect();
            eprintln!("CALL {s} <- {}", at.join(" | "));
        }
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
        self.note("graph_exists".into());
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
        let node = self.inner.get_node(c, at, id).await?;
        let what = node.as_ref().map_or("missing", |n| n.ty.as_str());
        self.note(format!("get_node {what}"));
        Ok(node)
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
        let rows = self.inner.nodes_by_type(c, at, ty).await?;
        self.note(format!("nodes_by_type {} rows={}", ty.as_str(), rows.len()));
        Ok(rows)
    }
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &Value,
    ) -> Result<Vec<Node>, StoreError> {
        let rows = self.inner.nodes_by_prop(c, at, ty, key, value).await?;
        self.note(format!(
            "nodes_by_prop {} {key} rows={}",
            ty.as_str(),
            rows.len()
        ));
        Ok(rows)
    }
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &Value,
    ) -> Result<Vec<Node>, StoreError> {
        let rows = self
            .inner
            .nodes_by_prop_path(c, at, ty, path, value)
            .await?;
        self.note(format!(
            "nodes_by_prop_path {} {} rows={}",
            ty.as_str(),
            path.join("."),
            rows.len()
        ));
        Ok(rows)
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

fn ctx_for(tenant: TenantId, actor: Actor) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), actor)
}

fn reply(v: Value) -> Result<ChatResponse, ModelError> {
    Ok(ChatResponse {
        text: String::new(),
        json: Some(v),
        usage: Usage::default(),
        model: "mock".into(),
    })
}

fn words(message: &str) -> Vec<String> {
    message
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| w.chars().count() >= 3)
        .map(str::to_owned)
        .collect()
}

struct World {
    store: Arc<Logging>,
    graph: Graph,
    tenant: TenantId,
    admin: PersonId,
    engine: ChatEngine,
    filler: usize,
}

fn src(text: &str) -> Source {
    Source {
        id: SourceId::new(),
        kind: SourceKind::Other("test".into()),
        uri: None,
        content: SourceContent::Inline {
            text: text.into(),
            language: "en".into(),
        },
        author: None,
        captured_at: ts(0),
    }
}

fn claim(subject: NodeId, statement: &str, p: f64) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: if statement.starts_with("Acme") {
            "terms"
        } else {
            "ships"
        }
        .into(),
        object: ClaimObject::Value(json!(statement)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::from_probability(p),
        confidential: false,
        asserted_at: ts(0),
    }
}

fn entity(name: &str, scope: ScopeId) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Customer"),
        props: BTreeMap::from([("name".to_owned(), json!(name))]),
        labels: LabelSet::empty(),
        scopes: [scope].into_iter().collect(),
    }
}

/// A tenant with one customer ("Acme") with two claims, an open conflict between them, a pack,
/// and the asker's own memory; then `n` of each kind of unrelated record; then one thread
/// with one earlier turn (not counted).
async fn world(n: usize) -> World {
    let store = Arc::new(Logging::default());
    let graph = Graph::new(
        store.clone(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let tenant = TenantId::new();
    let admin = Person {
        id: PersonId::new(),
        display_name: "Ada Lovelace".into(),
        email: None,
        manager: None,
        locale: None,
    };
    let admin_id = admin.id;
    let boot: Bootstrap = graph
        .bootstrap(&ctx_for(tenant, Actor::Person(admin_id)), admin)
        .await
        .unwrap();
    let sys = ctx_for(tenant, Actor::System);
    let tenant_scope = boot.tenant_scope;
    let other = PersonId::new();
    let view = graph.view(&sys, &Ref::main()).await.unwrap();
    let admin_private = view.scope_for(&ScopeKind::PersonPrivate(admin_id)).unwrap();
    let head = view.commit().clone();

    let mut tx = graph.tx(&sys, &BranchName::main()).await.unwrap();
    // The subject of the question.
    let acme = entity("Acme Corp", tenant_scope);
    let acme_id = acme.id;
    tx.put_node(acme).unwrap();
    let s = tx
        .add_source(Record::new(src("acme")).with_scope(tenant_scope))
        .unwrap();
    let c1 = tx
        .assert_claim(
            claim(acme_id, "Acme payment terms are net 30", 0.9),
            &[s],
            None,
            &[tenant_scope],
        )
        .unwrap();
    let c2 = tx
        .assert_claim(
            claim(acme_id, "Acme payment terms are net 45", 0.8),
            &[s],
            None,
            &[tenant_scope],
        )
        .unwrap();
    let mk_conflict = |claims: Vec<ClaimId>| Conflict {
        id: ConflictId::new(),
        claims,
        status: ConflictStatus::Open,
        owner: None,
        summary: "disagreement about a number".into(),
        resolution: None,
        opened_at: ts(0),
    };
    tx.put(Record::new(mk_conflict(vec![c1, c2])).with_scope(tenant_scope))
        .unwrap();
    tx.put(
        Record::new(Pack {
            id: PackId::new(),
            scope: tenant_scope,
            target: PackTarget::Node(acme_id),
            label_set: LabelSet::empty(),
            summary: "Acme terms [1]".into(),
            citations: vec![c1],
            open_conflicts: Vec::new(),
            built_at: ts(0),
            built_from: head.clone(),
        })
        .with_scope(tenant_scope),
    )
    .unwrap();
    let mem = |person: PersonId, text: String| Memory {
        id: MemoryId::new(),
        person,
        kind: MemoryKind::Preference,
        text,
        from_thread: None,
        created_at: ts(0),
        updated_at: ts(0),
    };
    tx.put(Record::new(mem(admin_id, "Prefers short answers".into())).with_scope(admin_private))
        .unwrap();

    // Unrelated records.
    let other_private = tx
        .ensure_scope(ScopeKind::PersonPrivate(other), "private:other")
        .unwrap();
    let hidden = tx
        .ensure_scope(ScopeKind::Team(TeamId::new()), "team")
        .unwrap();
    for i in 0..n {
        let e = entity(&format!("Customer {i}"), tenant_scope);
        let eid = e.id;
        tx.put_node(e).unwrap();
        let s = tx
            .add_source(Record::new(src(&format!("source {i}"))).with_scope(tenant_scope))
            .unwrap();
        let a = tx
            .assert_claim(
                claim(eid, &format!("Customer {i} ships on friday {i}"), 0.8),
                &[s],
                None,
                &[tenant_scope],
            )
            .unwrap();
        let b = tx
            .assert_claim(
                claim(eid, &format!("Customer {i} ships on monday {i}"), 0.7),
                &[s],
                None,
                &[tenant_scope],
            )
            .unwrap();
        tx.put(Record::new(mk_conflict(vec![a, b])).with_scope(tenant_scope))
            .unwrap();
        tx.put(
            Record::new(mem(other, format!("Other person memory {i}"))).with_scope(other_private),
        )
        .unwrap();
        let thread = ko_chat::ThreadId::new();
        tx.put(
            Record::new(ko_chat::Thread {
                id: thread,
                title: format!("thread {i}"),
                owner: other,
                participants: Default::default(),
                viewers: Default::default(),
                summary: None,
                summarised_through: 0,
                created_at: ts(0),
                updated_at: ts(0),
                origin: None,
            })
            .with_scope(hidden),
        )
        .unwrap();
        tx.put(
            Record::new(TopicStats {
                id: NodeId::new(),
                subject: eid,
                count: 1,
            })
            .with_labels(LabelSet::from_labels([Label::new("internal").unwrap()])),
        )
        .unwrap();
        tx.put(
            Record::new(Pack {
                id: PackId::new(),
                scope: tenant_scope,
                target: PackTarget::Node(eid),
                label_set: LabelSet::empty(),
                summary: format!("Customer {i} [1]"),
                citations: vec![a],
                open_conflicts: Vec::new(),
                built_at: ts(0),
                built_from: head.clone(),
            })
            .with_scope(tenant_scope),
        )
        .unwrap();
        tx.put(Record::new(Question {
            id: QuestionId::new(),
            text: format!("Unrelated open question {i}"),
            status: QuestionStatus::Open,
            priority: 0.5,
            target: None,
        }))
        .unwrap();
    }
    tx.commit_at(Cause::Human, "seed", Vec::new(), ts(0))
        .await
        .unwrap();

    let chat = Arc::new(MockChat::new().with_handler(|req| match req.purpose {
        Purpose::Router => {
            let m = req.messages[0]
                .content
                .lines()
                .find_map(|l| l.strip_prefix("Question: "))
                .unwrap_or_default()
                .to_owned();
            let w = words(&m);
            // A message that starts with "Please" states a preference (spec 0157's test).
            let (intent, noted) = if m.starts_with("Please") {
                ("preference", json!(m))
            } else {
                ("question", Value::Null)
            };
            reply(json!({
                "ack": "Got it.", "plan": "answer", "clarifying_question": null,
                "search_terms": w, "types": [],
                "standalone_question": m, "intent": intent, "noted": noted
            }))
        }
        Purpose::Memory => reply(json!({
            "add": [{ "kind": "about_me", "text": "Runs EMEA sales." }],
            "update": [{ "index": 0, "text": "Prefers very short answers." }],
            "remove": []
        })),
        Purpose::Answer => reply(json!({
            "answerable": true, "answer": "Net 30 [1].", "used": [1], "confidence": 0.9
        })),
        Purpose::Summary => reply(json!({ "summary": "SUMMARY" })),
        _ => Err(ModelError::Scripted("unexpected purpose".into())),
    }));
    let models = ModelSet::offline(chat);
    let answers = AnswerEngine::new(graph.clone(), models.clone(), AnswerConfig::default());
    let engine = ChatEngine::new(graph.clone(), models, answers, ChatConfig::default());
    World {
        store,
        graph,
        tenant,
        admin: admin_id,
        engine,
        // entity, 2 claims, 1 source, conflict, memory, thread, topic, pack, question per round.
        filler: n * 10,
    }
}

impl World {
    fn ctx(&self) -> TenantCtx {
        ctx_for(self.tenant, Actor::Person(self.admin))
    }

    /// The store calls of one ask in a thread that already has one turn.
    async fn calls_of_ask(&self, warm_up: &str, message: &str) -> Vec<String> {
        let thread = self
            .engine
            .create_thread(&self.ctx(), None, ts(1))
            .await
            .unwrap();
        let sink = CollectSteps::new();
        self.engine
            .ask(&self.ctx(), thread.id, warm_up, &sink, ts(2))
            .await
            .unwrap();
        // One warm-up so every cache a server holds is filled: the commit's scope table.
        self.graph
            .view(&ctx_for(self.tenant, Actor::System), &Ref::main())
            .await
            .unwrap();
        self.store.take();
        if std::env::var_os("KO_TRACE_CALLERS").is_some() {
            eprintln!("MARK measured ask");
        }
        let sink = CollectSteps::new();
        self.engine
            .ask(&self.ctx(), thread.id, message, &sink, ts(3))
            .await
            .unwrap();
        self.store.take()
    }
}

fn tally(calls: &[String]) -> BTreeMap<String, usize> {
    let mut m = BTreeMap::new();
    for c in calls {
        *m.entry(c.clone()).or_insert(0) += 1;
    }
    m
}

fn show(label: &str, small: &BTreeMap<String, usize>, large: &BTreeMap<String, usize>) {
    let keys: std::collections::BTreeSet<&String> = small.keys().chain(large.keys()).collect();
    eprintln!("== {label}");
    for k in keys {
        let (a, b) = (small.get(k).unwrap_or(&0), large.get(k).unwrap_or(&0));
        eprintln!(
            "{:<40} {a:>6} {b:>6}{}",
            k,
            if a == b { "" } else { "   <-- differs" }
        );
    }
}

/// The reads that still grow with the tenant, each a whole-type listing. None since spec 0140:
/// `best_pack` (`ko-packs`) used to list every Pack once per pack target and now reads the packs
/// of its target by property. A read added here must be real: the assertions below fail when a
/// listed read no longer happens or no longer grows.
const LEFT: &[&str] = &[];

fn rows_of(key: &str) -> usize {
    key.rsplit_once("rows=")
        .and_then(|(_, n)| n.parse().ok())
        .unwrap_or(0)
}

/// `small` and `large` are the tallies of the same ask on a tenant with few and with many
/// unrelated records.
fn assert_same_reads(small: &BTreeMap<String, usize>, large: &BTreeMap<String, usize>) {
    let differing: Vec<&String> = small
        .keys()
        .chain(large.keys())
        .filter(|k| small.get(*k) != large.get(*k))
        .collect();
    let unexpected: Vec<&&String> = differing
        .iter()
        .filter(|k| !LEFT.iter().any(|l| k.starts_with(l)))
        .collect();
    assert!(
        unexpected.is_empty(),
        "grows with the tenant: {unexpected:?}"
    );
    // No listing of tenant data besides the left ones: the ontology (schema, not tenant
    // records) is the only other whole-type read, and it is the same on both.
    for k in small.keys().chain(large.keys()) {
        if k.starts_with("nodes_by_type ") {
            assert!(
                LEFT.iter().any(|l| k.starts_with(l)) || k.starts_with("nodes_by_type Ontology"),
                "unexpected whole-type listing: {k}"
            );
        }
    }
    // The left lines are real: read at both sizes, and returning more rows on the larger.
    for l in LEFT {
        let rows = |t: &BTreeMap<String, usize>| -> usize {
            t.iter()
                .filter(|(k, _)| k.starts_with(l))
                .map(|(k, n)| rows_of(k) * n)
                .sum()
        };
        let (a, b) = (rows(small), rows(large));
        assert!(a > 0, "{l} is no longer read; remove it from LEFT");
        assert!(
            b > a,
            "{l} no longer grows; remove it from LEFT ({a} vs {b})"
        );
    }
    // The by-property reads are the same size at both.
    for (k, n) in small {
        if k.starts_with("nodes_by_prop") {
            assert_eq!(large.get(k), Some(n), "{k}");
        }
    }
}

#[tokio::test]
async fn an_answered_ask_reads_the_same_on_a_small_and_a_large_tenant() {
    let small = world(2).await;
    let large = world(200).await;
    assert!(large.filler >= 2_000);
    let a = small
        .calls_of_ask("Hello Acme", "What are the Acme payment terms?")
        .await;
    let b = large
        .calls_of_ask("Hello Acme", "What are the Acme payment terms?")
        .await;
    let (ta, tb) = (tally(&a), tally(&b));
    show("answered", &ta, &tb);
    assert_same_reads(&ta, &tb);
    // The ask really ran through the conflict and memory reads it is meant to make.
    assert!(
        ta.keys()
            .any(|k| k.starts_with("nodes_by_prop Conflict claims"))
    );
    assert!(
        ta.keys()
            .any(|k| k.starts_with("nodes_by_prop Memory person"))
    );
}

#[tokio::test]
async fn an_unanswered_ask_reads_the_same_on_a_small_and_a_large_tenant() {
    let small = world(2).await;
    let large = world(200).await;
    let q = "Zyxwv qwerty plugh?";
    let a = small.calls_of_ask("Hello there", q).await;
    let b = large.calls_of_ask("Hello there", q).await;
    let (ta, tb) = (tally(&a), tally(&b));
    show("unanswered", &ta, &tb);
    assert_same_reads(&ta, &tb);
    // The question was queued: the Question read is by text, not a listing.
    assert!(
        ta.keys()
            .any(|k| k.starts_with("nodes_by_prop Question text"))
    );
}

/// Spec 0157: a `Remember` run reads the person's memories once. The job runs on a tenant with
/// 2 and with 200 rounds of unrelated records (other people's memories among them), the store
/// counts every `Memory` by `person` read, and the memories written are those the old path
/// wrote: the existing one reworded (index 0), the new one added, oldest first.
#[tokio::test]
async fn a_remember_run_reads_the_persons_memories_once() {
    for n in [2, 200] {
        let w = world(n).await;
        let thread = w.engine.create_thread(&w.ctx(), None, ts(1)).await.unwrap();
        let sink = CollectSteps::new();
        let asked = w
            .engine
            .ask(
                &w.ctx(),
                thread.id,
                "Please keep answers very short",
                &sink,
                ts(2),
            )
            .await
            .unwrap();
        w.store.take();
        let made = w
            .engine
            .remember(&w.ctx(), asked.turn.id, ts(5))
            .await
            .unwrap();
        let calls = w.store.take();
        let reads: Vec<&String> = calls
            .iter()
            .filter(|c| c.starts_with("nodes_by_prop Memory person"))
            .collect();
        assert_eq!(reads.len(), 1, "n={n}: {calls:?}");
        assert_eq!(
            made.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["Prefers very short answers.", "Runs EMEA sales."],
            "n={n}"
        );
        let all = w.engine.memories(&w.ctx()).await.unwrap();
        assert_eq!(
            all.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
            ["Prefers very short answers.", "Runs EMEA sales."],
            "n={n}: stored, oldest first"
        );
    }
}
