#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{ERASED_STATEMENT, Graph, GraphError, PurgeStatus, Treatment};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Ref,
    SearchHit, Store, StoreError,
};
use ko_vault::Vault;
use serde_json::{Value, json};

const STATEMENT: &str = "Zebulon prefers invoices in quarterly batches ZQX-STATEMENT-7731";
const OBJECT: &str = "quarterly ZQX-OBJECT-5521";
const KEPT_STATEMENT: &str = "Zebulon uses the Berlin office ZQX-KEPT-1180";
const KEPT_OBJECT: &str = "Berlin ZQX-KEPT-OBJECT-4410";
const NAME: &str = "Zebulon GmbH ZQX-NAME-9042";
const PACK_TEXT: &str = "Zebulon prefers quarterly invoices ZQX-PACK-3318";
const PACK_CLEAN: &str = "The Berlin office is in use ZQX-PACK-CLEAN-6150";
const CONFLICT_TEXT: &str = "Statements about Zebulon disagree ZQX-CONFLICT-2207";
const QUESTION_TEXT: &str = "Which is right, quarterly batches ZQX-QUESTION-8821?";
const ANSWER_TEXT: &str = "Zebulon wants quarterly batches ZQX-ANSWER-1984";
const SUMMARY_TEXT: &str = "Earlier: quarterly batches ZQX-SUMMARY-5532";
const SOURCE_TEXT: &str = "Zebulon prefers quarterly ZQX-SOURCE-TEXT-7101";

/// Everything that must be gone after a purge of the erased source.
const ERASED_MARKERS: &[&str] = &[
    "ZQX-STATEMENT-7731",
    "ZQX-OBJECT-5521",
    "ZQX-NAME-9042",
    "ZQX-PACK-3318",
    "ZQX-CONFLICT-2207",
    "ZQX-QUESTION-8821",
    "ZQX-ANSWER-1984",
    "ZQX-SUMMARY-5532",
    "ZQX-SOURCE-TEXT-7101",
    "ZQX-ANSWERREC-4417",
    "ZQX-ABOUT-ENTITY-5150",
];

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn graph_over(store: Arc<dyn Store>, vault: bool) -> Graph {
    let g = Graph::new(
        store,
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    if vault {
        g.with_vault(Vault::in_memory())
    } else {
        g
    }
}

fn source(author: PersonId, text: &str) -> Record<Source> {
    Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: text.to_owned(),
            language: "en".to_owned(),
        },
        author: Some(author),
        captured_at: at(0),
    })
}

fn claim(subject: NodeId, statement: &str, object: &str) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "prefers".into(),
        object: ClaimObject::Value(json!(object)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

impl Env {
    async fn add_source(&self, text: &str) -> SourceId {
        let ctx = self.admin_ctx();
        let mut tx = self.graph.tx(&ctx, &BranchName::main()).await.unwrap();
        let id = tx.add_source(source(self.admin, text)).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), at(1))
            .await
            .unwrap();
        id
    }

    async fn add_entity(&self, name: &str, sources: &[SourceId]) -> NodeId {
        let mut props = Props::new();
        props.insert("name".to_owned(), json!(name));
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
            .tx(&self.admin_ctx(), &BranchName::main())
            .await
            .unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "entity", sources.to_vec(), at(2))
            .await
            .unwrap();
        id
    }

    async fn add_claim(
        &self,
        subject: NodeId,
        statement: &str,
        object: &str,
        sources: &[SourceId],
    ) -> ClaimId {
        let mut tx = self
            .graph
            .tx(&self.admin_ctx(), &BranchName::main())
            .await
            .unwrap();
        let id = tx
            .assert_claim(claim(subject, statement, object), sources, None, &[])
            .unwrap();
        tx.commit_at(Cause::Human, "claim", sources.to_vec(), at(3))
            .await
            .unwrap();
        id
    }

    /// Writes nodes and edges as the system, as the engines do.
    async fn write(&self, f: impl FnOnce(&mut ko_graph::Tx)) -> CommitId {
        let mut tx = self
            .graph
            .tx(&self.system_ctx(), &BranchName::main())
            .await
            .unwrap();
        f(&mut tx);
        tx.commit_at(
            Cause::System { job: "test".into() },
            "derived",
            Vec::new(),
            at(10),
        )
        .await
        .unwrap()
        .id
    }

    fn raw(&self) -> Arc<dyn Store> {
        self.graph.system_store(&self.system_ctx()).unwrap()
    }

    async fn head(&self) -> CommitId {
        self.raw()
            .resolve(&self.system_ctx(), &Ref::main())
            .await
            .unwrap()
    }

    async fn node(&self, at: &Ref, id: NodeId) -> Option<Node> {
        self.raw()
            .get_node(&self.system_ctx(), at, id)
            .await
            .unwrap()
    }
}

fn pack(citations: Vec<ClaimId>, target: PackTarget, summary: &str, built_from: CommitId) -> Pack {
    Pack {
        id: PackId::new(),
        scope: ScopeId::new(),
        target,
        label_set: LabelSet::empty(),
        summary: summary.to_owned(),
        citations,
        open_conflicts: Vec::new(),
        built_at: at(5),
        built_from,
    }
}

fn turn_node(thread: &str, index: u64, cited: &[(ClaimId, &str)], text: &str) -> Node {
    let citations: Vec<Value> = cited
        .iter()
        .enumerate()
        .map(|(i, (c, s))| {
            json!({ "index": i + 1, "claim": c.to_string(), "statement": s,
                     "probability": 0.5, "kind": "fact", "sources": [] })
        })
        .collect();
    let answered = json!({ "text": text, "citations": citations, "confidence": 0.9,
                            "open_conflicts": [], "packs_used": [] });
    let mut props = Props::new();
    props.insert("thread".to_owned(), json!(thread));
    props.insert("index".to_owned(), json!(index));
    props.insert("message".to_owned(), json!("what does Zebulon want"));
    props.insert(
        "outcome".to_owned(),
        json!({ "Answered": answered.clone() }),
    );
    props.insert("steps".to_owned(), json!([{ "Answer": answered }]));
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Turn"),
        props,
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    }
}

/// Everything the store returns for every commit reachable from every branch: commits, nodes
/// of the given types at each commit, and every pairwise diff, as text.
async fn scan(e: &Env) -> String {
    let store = e.raw();
    let ctx = e.system_ctx();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&ctx)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&ctx, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let mut out = String::new();
    for c in &commits {
        let at = Ref::Commit(c.id.clone());
        out.push_str(&format!("{c:?}\n"));
        for ty in [
            "Claim",
            "Company",
            "Pack",
            "Conflict",
            "Question",
            "Turn",
            "Source",
            "ThreadSummary",
            "CaptureProposal",
            "Answer",
        ] {
            let nodes = store
                .nodes_by_type(&ctx, &at, &TypeName::new(ty))
                .await
                .unwrap();
            out.push_str(&format!("{nodes:?}\n"));
        }
        for hit in ["ZQX", "Zebulon", "quarterly"] {
            out.push_str(&format!(
                "{:?}\n",
                store.search_text(&ctx, &at, hit, None, 100).await.unwrap()
            ));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&ctx, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

fn leaks(text: &str) -> Vec<&'static str> {
    ERASED_MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

struct Fixture {
    e: Env,
    graph: Graph,
    erased: SourceId,
    kept: SourceId,
    c1: ClaimId,
    c2: ClaimId,
    c3: ClaimId,
    entity: NodeId,
    subject: NodeId,
    pack_old: PackId,
    pack_clean: PackId,
    pack_live: PackId,
    conflict: ConflictId,
    question: QuestionId,
    turn_old: NodeId,
    turn_clean: NodeId,
    summary: NodeId,
    unrelated: NodeId,
}

/// A history in which source `erased` fed claim c1 (only it), c2 (both sources) and an
/// entity; text derived from c1 sits in packs, a conflict, a question, a chat turn and a
/// thread summary; one pack still cites c1 at the head when the source is erased.
async fn fixture(vault: bool) -> Fixture {
    let graph = graph_over(Arc::new(MemoryStore::new()), vault);
    let e = bootstrap_on(&graph).await;
    let erased = e.add_source(SOURCE_TEXT).await;
    let kept = e.add_source("text of the other source").await;
    let entity = e.add_entity(NAME, &[erased]).await;
    let subject = e.add_entity("Berlin office", &[kept]).await;
    let c1 = e.add_claim(entity, STATEMENT, OBJECT, &[erased]).await;
    let c2 = e
        .add_claim(subject, KEPT_STATEMENT, KEPT_OBJECT, &[erased, kept])
        .await;
    let c3 = e
        .add_claim(subject, "The office has twelve desks", "twelve", &[kept])
        .await;
    let thread = NodeId::new().to_string();

    let base = e.head().await;
    let p_old = pack(vec![c1, c3], PackTarget::Tenant, PACK_TEXT, base.clone());
    let p_live = pack(
        vec![c1],
        PackTarget::Type(TypeName::new("Company")),
        PACK_TEXT,
        base.clone(),
    );
    let conflict = Conflict {
        id: ConflictId::new(),
        claims: vec![c1, c3],
        status: ConflictStatus::Open,
        owner: None,
        summary: CONFLICT_TEXT.to_owned(),
        resolution: None,
        opened_at: at(5),
    };
    let question = Question {
        id: QuestionId::new(),
        text: QUESTION_TEXT.to_owned(),
        status: QuestionStatus::Open,
        priority: 1.0,
        target: Some(subject),
    };
    let turn_old = turn_node(
        &thread,
        0,
        &[(c1, STATEMENT), (c3, "desks ZQX-CITED-OK")],
        ANSWER_TEXT,
    );
    let turn_clean = turn_node(
        &thread,
        1,
        &[(c3, "desks ZQX-CITED-OK")],
        "twelve desks ZQX-CLEAN-TURN",
    );
    let summary_node = {
        let mut props = Props::new();
        props.insert("thread".to_owned(), json!(thread));
        props.insert("text".to_owned(), json!(SUMMARY_TEXT));
        props.insert("through".to_owned(), json!(2));
        Node {
            id: NodeId::new(),
            ty: TypeName::new("ThreadSummary"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    };
    let unrelated = {
        let mut props = Props::new();
        props.insert("title".to_owned(), json!("an unrelated Doc ZQX-UNRELATED"));
        Node {
            id: NodeId::new(),
            ty: TypeName::new("Doc"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    };
    let about_entity = Question {
        id: QuestionId::new(),
        text: "What is Zebulon GmbH's tax number? ZQX-ABOUT-ENTITY-5150".to_owned(),
        status: QuestionStatus::Open,
        priority: 1.0,
        target: Some(entity),
    };
    let answer = Answer {
        id: AnswerId::new(),
        question: question.id,
        interview: None,
        source: erased,
        text: "quarterly, said Zebulon ZQX-ANSWERREC-4417".to_owned(),
    };
    let (po, kid, qid) = (p_old.id, conflict.id, question.id);
    let (to, tc, sid, uid) = (turn_old.id, turn_clean.id, summary_node.id, unrelated.id);
    e.write(|tx| {
        tx.put(Record::new(p_old)).unwrap();
        tx.put(Record::new(conflict)).unwrap();
        tx.put(Record::new(question)).unwrap();
        tx.put(Record::new(about_entity)).unwrap();
        tx.put(Record::new(answer)).unwrap();
        tx.link(SPAWNED_BY, qid.into(), kid.into());
        tx.put_node(turn_old).unwrap();
        tx.put_node(turn_clean).unwrap();
        tx.put_node(summary_node).unwrap();
        tx.put_node(unrelated).unwrap();
    })
    .await;
    // The pack is rebuilt without c1: its first version is old history, the second is clean.
    let rebuilt = pack(vec![c3], PackTarget::Tenant, PACK_CLEAN, e.head().await);
    let mut rebuilt = rebuilt;
    rebuilt.id = po;
    e.write(|tx| {
        tx.put(Record::new(rebuilt)).unwrap();
        // This one is not rebuilt before the erasure: it is live at the head.
        tx.put(Record::new(p_live.clone())).unwrap();
    })
    .await;
    // A side branch forked before the erasure holds the claim's text too.
    graph
        .create_branch(
            &e.system_ctx(),
            &BranchName::new("agent/draft").unwrap(),
            &Ref::main(),
        )
        .await
        .unwrap();
    Fixture {
        graph,
        erased,
        kept,
        c1,
        c2,
        c3,
        entity,
        subject,
        pack_old: po,
        pack_clean: po,
        pack_live: p_live.id,
        conflict: kid,
        question: qid,
        turn_old: to,
        turn_clean: tc,
        summary: sid,
        unrelated: uid,
        e,
    }
}

async fn log_ids(e: &Env) -> Vec<CommitId> {
    e.raw()
        .log(&e.system_ctx(), &Ref::main(), usize::MAX)
        .await
        .unwrap()
        .into_iter()
        .map(|c| c.id)
        .collect()
}

#[tokio::test]
async fn purge_removes_the_erased_text_from_every_old_version_and_only_that() {
    let f = fixture(true).await;
    let e = &f.e;
    let sys = e.system_ctx();
    let before_erase = scan(e).await;
    assert!(
        leaks(&before_erase).len() >= 8,
        "fixture should hold the text: {:?}",
        leaks(&before_erase)
    );

    let erasure = f
        .graph
        .erase_source(&e.admin_ctx(), f.erased, at(50))
        .await
        .unwrap();
    assert_eq!(erasure.retracted_claims, vec![f.c1]);
    // The erasure alone leaves the old text in the store (the reason for this item).
    assert!(!leaks(&scan(e).await).is_empty());
    let state = f.graph.purge_state(&sys, f.erased).await.unwrap().unwrap();
    assert_eq!(state.purge, PurgeStatus::Pending);
    assert_eq!(state.erased_at, at(50));
    assert_eq!(state.commit, erasure.commit.clone().unwrap());

    let kept_before = (
        e.node(&Ref::main(), f.c2.into()).await,
        e.node(&Ref::main(), f.c3.into()).await,
        e.node(&Ref::main(), f.unrelated).await,
        e.node(&Ref::main(), f.subject).await,
        e.node(&Ref::main(), f.pack_clean.into()).await,
        e.node(&Ref::main(), f.turn_clean).await,
    );
    let log_before = log_ids(e).await;
    let plan = f.graph.plan_purge(&sys).await.unwrap();
    assert_eq!(plan.erasures().len(), 1);
    let mut want = vec![NodeId::from(f.c1), f.entity];
    want.sort();
    assert_eq!(plan.index_nodes(), want);

    let report = f.graph.apply_purge(&sys, plan, at(100)).await.unwrap();
    assert_eq!(report.pending_reason, None);
    assert_eq!(report.erasures.len(), 1);
    assert_eq!(report.erasures[0].purge, PurgeStatus::Done { at: at(100) });
    assert!(report.versions_rewritten > 0);
    assert!(!report.commits_redacted.is_empty());
    assert!(report.record_commit.is_some());
    // Derived nodes still live at the head (a pack not rebuilt, the conflict and its question,
    // the turn, the summary) were rewritten by a commit of their own, so the head is clean.
    let live: BTreeSet<NodeId> = [
        f.pack_live.into(),
        f.conflict.into(),
        f.question.into(),
        f.turn_old,
        f.summary,
    ]
    .into_iter()
    .collect();
    let scrubbed: BTreeSet<NodeId> = report.scrubbed.iter().copied().collect();
    assert!(live.is_subset(&scrubbed));
    // ... and the question about the removed entity and the answer copied from the source.
    assert_eq!(scrubbed.len(), live.len() + 2);
    assert!(report.scrub_commit.is_some());
    for id in [
        NodeId::from(f.c1),
        f.entity,
        f.pack_old.into(),
        f.conflict.into(),
        f.question.into(),
        f.turn_old,
        f.summary,
    ] {
        assert!(report.nodes.contains(&id), "{id} not purged");
    }
    // Sealed source versions hold only ciphertext whose key is gone: nothing to rewrite.
    assert!(!report.nodes.contains(&f.erased.into()));
    for id in [
        f.c2.into(),
        f.c3.into(),
        f.unrelated,
        f.turn_clean,
        f.subject,
    ] {
        assert!(!report.nodes.contains(&id), "{id} must not be touched");
    }

    // No stored commit, snapshot, diff, search or log holds any erased text.
    let after = scan(e).await;
    assert!(
        leaks(&after).is_empty(),
        "text remains: {:?}",
        leaks(&after)
    );

    // What was not erased is byte-equal, in history and at the head.
    let kept_after = (
        e.node(&Ref::main(), f.c2.into()).await,
        e.node(&Ref::main(), f.c3.into()).await,
        e.node(&Ref::main(), f.unrelated).await,
        e.node(&Ref::main(), f.subject).await,
        e.node(&Ref::main(), f.pack_clean.into()).await,
        e.node(&Ref::main(), f.turn_clean).await,
    );
    assert_eq!(kept_before, kept_after);
    for needle in [
        KEPT_STATEMENT,
        KEPT_OBJECT,
        "ZQX-CITED-OK",
        "ZQX-CLEAN-TURN",
        "ZQX-UNRELATED",
        PACK_CLEAN,
    ] {
        assert!(after.contains(needle), "{needle} was removed");
    }
    // The clean pack version is the one at the head; the old version of the same pack is erased.
    let log = log_ids(e).await;
    let pack_versions: Vec<Node> = {
        let mut v = Vec::new();
        for id in &log {
            if let Some(n) = e.node(&Ref::Commit(id.clone()), f.pack_old.into()).await
                && v.last() != Some(&n)
            {
                v.push(n);
            }
        }
        v
    };
    let summaries: BTreeSet<String> = pack_versions
        .iter()
        .map(|n| n.props["summary"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        summaries,
        BTreeSet::from([ERASED_STATEMENT.to_owned(), PACK_CLEAN.to_owned()])
    );

    // The turn: the citation of c1 and its answer are erased, the other citation stays.
    let turn = e.node(&Ref::main(), f.turn_old).await.unwrap();
    let answered = &turn.props["outcome"]["Answered"];
    assert_eq!(answered["text"], json!(ERASED_STATEMENT));
    assert_eq!(
        answered["citations"][0]["statement"],
        json!(ERASED_STATEMENT)
    );
    assert_eq!(
        answered["citations"][1]["statement"],
        json!("desks ZQX-CITED-OK")
    );
    assert_eq!(turn.props["message"], json!("what does Zebulon want"));
    assert_eq!(
        turn.props["steps"][0]["Answer"]["text"],
        json!(ERASED_STATEMENT)
    );
    assert_eq!(report.retained, Vec::new());

    // Structure: ids, order and edges are unchanged (the erasure, scrub and record commits
    // are the only new ones, on top).
    let log_after = log_ids(e).await;
    assert_eq!(
        &log_after[log_after.len() - log_before.len()..],
        &log_before[..]
    );
    assert_eq!(log_after.len(), log_before.len() + 2, "scrub and record");
    let q_edges = e
        .raw()
        .edges_from(&sys, &Ref::main(), f.question.into(), Some(SPAWNED_BY))
        .await
        .unwrap();
    assert_eq!(q_edges.len(), 1);
    let redacted = e.raw().redacted_commits(&sys).await.unwrap();
    assert_eq!(
        redacted.iter().cloned().collect::<BTreeSet<_>>(),
        report
            .commits_redacted
            .iter()
            .cloned()
            .collect::<BTreeSet<_>>()
    );
    // Claim history: the redacted claim, at the side branch too.
    let side = e
        .raw()
        .get_node(
            &sys,
            &Ref::Branch(BranchName::new("agent/draft").unwrap()),
            f.c1.into(),
        )
        .await
        .unwrap()
        .unwrap();
    assert_eq!(side.props["statement"], json!(ERASED_STATEMENT));
    assert_eq!(side.props["object"], json!({ "value": null }));
    // The removed entity is a tombstone in old commits and gone at the head.
    for id in &log_before {
        if let Some(n) = e.node(&Ref::Commit(id.clone()), f.entity).await {
            assert!(n.props.is_empty(), "entity text in {id}");
        }
    }
    assert!(e.node(&Ref::main(), f.entity).await.is_none());

    // State: done, with the time; another source has none.
    let state = f.graph.purge_state(&sys, f.erased).await.unwrap().unwrap();
    assert_eq!(state.purge, PurgeStatus::Done { at: at(100) });
    assert_eq!(state.purge_due(30), at(50) + chrono::Duration::days(30));
    assert!(f.graph.purge_state(&sys, f.kept).await.unwrap().is_none());

    // A second call finds nothing pending and writes nothing.
    let head = e.head().await;
    let again = f.graph.purge_erased(&sys, at(200)).await.unwrap();
    assert_eq!(again, ko_graph::PurgeReport::default());
    assert_eq!(e.head().await, head);
    assert_eq!(scan(e).await, after);
}

#[tokio::test]
async fn a_later_erasure_is_purged_without_redoing_the_first() {
    let f = fixture(true).await;
    let e = &f.e;
    let sys = e.system_ctx();
    f.graph
        .erase_source(&e.admin_ctx(), f.erased, at(50))
        .await
        .unwrap();
    f.graph.purge_erased(&sys, at(100)).await.unwrap();
    // The kept source is erased later; its purge covers only its own erasure.
    f.graph
        .erase_source(&e.admin_ctx(), f.kept, at(150))
        .await
        .unwrap();
    let states = f.graph.purge_states(&sys).await.unwrap();
    assert_eq!(states.len(), 2);
    assert_eq!(states[0].purge, PurgeStatus::Done { at: at(100) });
    assert_eq!(states[1].purge, PurgeStatus::Pending);
    let report = f.graph.purge_erased(&sys, at(200)).await.unwrap();
    assert_eq!(report.erasures.len(), 1);
    assert_eq!(report.erasures[0].source, f.kept);
    let states = f.graph.purge_states(&sys).await.unwrap();
    assert_eq!(states[0].purge, PurgeStatus::Done { at: at(100) });
    assert_eq!(states[1].purge, PurgeStatus::Done { at: at(200) });
    let text = scan(e).await;
    assert!(!text.contains("ZQX-KEPT-1180"), "claim c2 is erased now");
    assert!(!text.contains("twelve desks"), "claim c3 is erased now");
}

#[tokio::test]
async fn text_in_the_clear_from_before_a_vault_is_purged_from_the_source_too() {
    let f = fixture(false).await;
    let e = &f.e;
    let sys = e.system_ctx();
    assert!(scan(e).await.contains("ZQX-SOURCE-TEXT-7101"));
    f.graph
        .erase_source(&e.admin_ctx(), f.erased, at(50))
        .await
        .unwrap();
    // Without a vault the erasure only tombstones the head: the text is in old commits.
    assert!(scan(e).await.contains("ZQX-SOURCE-TEXT-7101"));
    f.graph.purge_erased(&sys, at(100)).await.unwrap();
    let text = scan(e).await;
    assert!(leaks(&text).is_empty(), "text remains: {:?}", leaks(&text));
    let old = e
        .node(
            &Ref::Commit(log_ids(e).await.pop().unwrap()),
            f.erased.into(),
        )
        .await;
    assert!(old.is_none(), "the root predates the source");
    // Every stored version of the source is now the shredded form, or untouched ciphertext.
    for id in log_ids(e).await {
        if let Some(n) = e.node(&Ref::Commit(id), f.erased.into()).await {
            assert!(n.props["content"].get("inline").is_none());
        }
    }
}

#[tokio::test]
async fn capture_proposal_saved_as_an_erased_source_is_purged_and_the_turn_is_reported() {
    let graph = graph_over(Arc::new(MemoryStore::new()), true);
    let e = bootstrap_on(&graph).await;
    let s = e.add_source("captured from chat").await;
    let turn_id = NodeId::new();
    let proposal = {
        let mut props = Props::new();
        props.insert("thread".to_owned(), json!(NodeId::new().to_string()));
        props.insert("turn".to_owned(), json!(turn_id.to_string()));
        props.insert(
            "text".to_owned(),
            json!("we ship on Fridays ZQX-SOURCE-TEXT-7101"),
        );
        props.insert(
            "status".to_owned(),
            json!({ "saved": { "source": s.to_string() } }),
        );
        Node {
            id: NodeId::new(),
            ty: TypeName::new("CaptureProposal"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    };
    let turn = {
        let mut props = Props::new();
        props.insert("thread".to_owned(), json!(NodeId::new().to_string()));
        props.insert("index".to_owned(), json!(0));
        props.insert("message".to_owned(), json!("we ship on Fridays"));
        Node {
            id: turn_id,
            ty: TypeName::new("Turn"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    };
    let pid = proposal.id;
    e.write(|tx| {
        tx.put_node(proposal).unwrap();
        tx.put_node(turn).unwrap();
    })
    .await;
    graph.erase_source(&e.admin_ctx(), s, at(50)).await.unwrap();
    let report = graph.purge_erased(&e.system_ctx(), at(100)).await.unwrap();
    assert!(report.nodes.contains(&pid));
    assert!(!scan(&e).await.contains("ZQX-SOURCE-TEXT-7101"));
    let n = e.node(&Ref::main(), pid).await.unwrap();
    assert_eq!(n.props["text"], json!(ERASED_STATEMENT));
    assert_eq!(
        n.props["status"],
        json!({ "saved": { "source": s.to_string() } })
    );
    // The person's own message stays in their thread, and the report says so.
    assert_eq!(report.retained.len(), 1);
    assert_eq!(report.retained[0].ty, "Turn");
    assert_eq!(report.retained[0].nodes, 1);
    let turn = e.node(&Ref::main(), turn_id).await.unwrap();
    assert_eq!(turn.props["message"], json!("we ship on Fridays"));
}

/// A turn that brought a side chat back (spec 0231): a summary in `outcome`, and what the
/// summarised answers drew on, with no text, in `from_side.drew_on`.
fn bring_back_node(thread: &str, index: u64, drew_on: &[ClaimId], text: &str) -> Node {
    let drew: Vec<Value> = drew_on
        .iter()
        .map(|c| {
            json!({ "text": "", "confidence": 0.9, "open_conflicts": [], "packs_used": [],
                    "citations": [{ "index": 1, "claim": c.to_string(), "statement": "",
                                    "probability": 0.5, "kind": "fact", "sources": [] }] })
        })
        .collect();
    let mut props = Props::new();
    props.insert("thread".to_owned(), json!(thread));
    props.insert("index".to_owned(), json!(index));
    props.insert("message".to_owned(), json!(""));
    props.insert("outcome".to_owned(), json!({ "Noted": { "text": text } }));
    props.insert("steps".to_owned(), json!([]));
    props.insert(
        "from_side".to_owned(),
        json!({ "thread": NodeId::new().to_string(), "askers": [], "drew_on": drew }),
    );
    Node {
        id: NodeId::new(),
        ty: TypeName::new("Turn"),
        props,
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    }
}

#[tokio::test]
async fn bring_back_turn_summarising_an_erased_claim_is_purged() {
    let graph = graph_over(Arc::new(MemoryStore::new()), true);
    let e = bootstrap_on(&graph).await;
    let erased = e.add_source(SOURCE_TEXT).await;
    let kept = e.add_source("text of the other source").await;
    let entity = e.add_entity("Berlin office", &[kept]).await;
    let c1 = e.add_claim(entity, STATEMENT, OBJECT, &[erased]).await;
    let c3 = e
        .add_claim(entity, "The office has twelve desks", "twelve", &[kept])
        .await;
    let thread = NodeId::new().to_string();
    let hit = bring_back_node(&thread, 0, &[c1, c3], "Worked out: ZQX-BRING-3301");
    let clean = bring_back_node(&thread, 1, &[c3], "Worked out: ZQX-BRING-CLEAN-3302");
    let summary = {
        let mut props = Props::new();
        props.insert("thread".to_owned(), json!(thread));
        props.insert("text".to_owned(), json!("Earlier: ZQX-BRING-SUMMARY-3303"));
        props.insert("through".to_owned(), json!(1));
        Node {
            id: NodeId::new(),
            ty: TypeName::new("ThreadSummary"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        }
    };
    let (hid, cid, sid) = (hit.id, clean.id, summary.id);
    e.write(|tx| {
        tx.put_node(hit).unwrap();
        tx.put_node(clean).unwrap();
        tx.put_node(summary).unwrap();
    })
    .await;
    graph
        .erase_source(&e.admin_ctx(), erased, at(50))
        .await
        .unwrap();
    let report = graph.purge_erased(&e.system_ctx(), at(100)).await.unwrap();
    assert!(report.nodes.contains(&hid));
    let text = scan(&e).await;
    assert!(!text.contains("ZQX-BRING-3301"), "the summary text remains");
    assert!(
        !text.contains("ZQX-BRING-SUMMARY-3303"),
        "the thread summary remains"
    );
    assert!(
        text.contains("ZQX-BRING-CLEAN-3302"),
        "a clean bring-back is kept"
    );
    let n = e.node(&Ref::main(), hid).await.unwrap();
    assert_eq!(
        n.props["outcome"],
        json!({ "Noted": { "text": ERASED_STATEMENT } })
    );
    // What it drew on stays: ids, no text.
    assert_eq!(
        n.props["from_side"]["drew_on"][0]["citations"][0]["claim"],
        json!(c1.to_string())
    );
    let n = e.node(&Ref::main(), cid).await.unwrap();
    assert_eq!(
        n.props["outcome"],
        json!({ "Noted": { "text": "Worked out: ZQX-BRING-CLEAN-3302" } })
    );
    let n = e.node(&Ref::main(), sid).await.unwrap();
    assert_eq!(n.props["text"], json!(ERASED_STATEMENT));
}

#[tokio::test]
async fn only_the_system_may_purge_or_read_purge_state() {
    let f = fixture(true).await;
    let e = &f.e;
    f.graph
        .erase_source(&e.admin_ctx(), f.erased, at(50))
        .await
        .unwrap();
    let admin = e.admin_ctx();
    assert!(matches!(
        f.graph.purge_erased(&admin, at(100)).await,
        Err(GraphError::NotSystem)
    ));
    assert!(matches!(
        f.graph.plan_purge(&admin).await,
        Err(GraphError::NotSystem)
    ));
    assert!(matches!(
        f.graph.purge_state(&admin, f.erased).await,
        Err(GraphError::NotSystem)
    ));
    // Nothing was written by the refusals.
    assert_eq!(
        f.graph
            .purge_state(&e.system_ctx(), f.erased)
            .await
            .unwrap()
            .unwrap()
            .purge,
        PurgeStatus::Pending
    );
    // Another tenant's erasure is not this tenant's.
    let other = bootstrap_on(&f.graph).await;
    assert!(
        f.graph
            .purge_state(&other.system_ctx(), f.erased)
            .await
            .unwrap()
            .is_none()
    );
    let report = f
        .graph
        .purge_erased(&other.system_ctx(), at(100))
        .await
        .unwrap();
    assert_eq!(report, ko_graph::PurgeReport::default());
    assert!(
        leaks(&scan(e).await).len() >= 3,
        "this tenant is still unpurged"
    );
}

/// A store that cannot purge (the trait defaults), over a `MemoryStore`.
struct NoPurge(MemoryStore);

#[async_trait]
impl Store for NoPurge {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.0.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.0.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.0.branches(c).await
    }
    async fn create_branch(
        &self,
        c: &TenantCtx,
        n: &BranchName,
        f: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.0.create_branch(c, n, f).await
    }
    async fn delete_branch(&self, c: &TenantCtx, n: &BranchName) -> Result<(), StoreError> {
        self.0.delete_branch(c, n).await
    }
    async fn resolve(&self, c: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        self.0.resolve(c, at).await
    }
    async fn commit(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        h: Option<&CommitId>,
        ch: ChangeSet,
        m: CommitMeta,
    ) -> Result<Commit, StoreError> {
        self.0.commit(c, b, h, ch, m).await
    }
    async fn merge(
        &self,
        c: &TenantCtx,
        s: &BranchName,
        t: &BranchName,
        r: &[MergeResolution],
        m: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        self.0.merge(c, s, t, r, m).await
    }
    async fn get_commit(&self, c: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        self.0.get_commit(c, id).await
    }
    async fn log(&self, c: &TenantCtx, at: &Ref, l: usize) -> Result<Vec<Commit>, StoreError> {
        self.0.log(c, at, l).await
    }
    async fn commit_at(
        &self,
        c: &TenantCtx,
        b: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        self.0.commit_at(c, b, at).await
    }
    async fn diff(&self, c: &TenantCtx, f: &Ref, t: &Ref) -> Result<Diff, StoreError> {
        self.0.diff(c, f, t).await
    }
    async fn get_node(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        self.0.get_node(c, at, id).await
    }
    async fn get_edge(
        &self,
        c: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        self.0.get_edge(c, at, id).await
    }
    async fn nodes_by_type(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        self.0.nodes_by_type(c, at, ty).await
    }
    async fn edges_from(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_from(c, at, n, ty).await
    }
    async fn edges_to(
        &self,
        c: &TenantCtx,
        at: &Ref,
        n: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.0.edges_to(c, at, n, ty).await
    }
    async fn search_text(
        &self,
        c: &TenantCtx,
        at: &Ref,
        q: &str,
        t: Option<&[TypeName]>,
        l: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        self.0.search_text(c, at, q, t, l).await
    }
}

#[tokio::test]
async fn a_store_that_cannot_purge_leaves_the_erasure_pending_with_the_reason() {
    let graph = graph_over(Arc::new(NoPurge(MemoryStore::new())), true);
    let e = bootstrap_on(&graph).await;
    let sys = e.system_ctx();
    let s = e.add_source(SOURCE_TEXT).await;
    let entity = e.add_entity(NAME, &[s]).await;
    e.add_claim(entity, STATEMENT, OBJECT, &[s]).await;
    graph.erase_source(&e.admin_ctx(), s, at(50)).await.unwrap();
    let head = e.head().await;

    let report = graph.purge_erased(&sys, at(100)).await.unwrap();
    assert_eq!(
        report.pending_reason.as_deref(),
        Some("this store backend does not support the operation")
    );
    assert_eq!(report.erasures.len(), 1);
    assert_eq!(report.erasures[0].purge, PurgeStatus::Pending);
    assert_eq!(report.record_commit, None);
    assert_eq!(report.scrub_commit, None);
    // Nothing was written, and the state says pending (never silently done).
    assert_eq!(e.head().await, head);
    assert_eq!(
        graph.purge_state(&sys, s).await.unwrap().unwrap().purge,
        PurgeStatus::Pending
    );
    assert!(
        !leaks(&scan(&e).await).is_empty(),
        "the text is still there, and says so"
    );
}

#[test]
fn the_table_of_derived_text_names_what_is_and_is_not_purged() {
    let purged: Vec<&str> = ko_graph::DERIVED_TEXT
        .iter()
        .filter(|d| d.treatment == Treatment::Purged)
        .map(|d| d.ty)
        .collect();
    for ty in [
        "Claim",
        "Source",
        "Pack",
        "Conflict",
        "Question",
        "Answer",
        "Turn",
        "ThreadSummary",
        "CaptureProposal",
    ] {
        assert!(purged.contains(&ty), "{ty} should be purged");
    }
    assert!(
        ko_graph::DERIVED_TEXT
            .iter()
            .any(|d| d.treatment == Treatment::Reported && d.ty == "Interview")
    );
    assert_eq!(ko_graph::purge_days_from(None), 30);
    assert_eq!(ko_graph::purge_days_from(Some("14")), 14);
    assert_eq!(ko_graph::purge_days_from(Some("0")), 30);
    assert_eq!(ko_graph::purge_days_from(Some("soon")), 30);
}
