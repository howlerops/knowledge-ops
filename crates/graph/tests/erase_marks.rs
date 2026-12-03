#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{
    ERASED_STATEMENT, ERASURE_MARK_TYPE, ErasureMark, ErasureOrigin, Graph, PurgeStatus,
    erased_source_of,
};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{ChangeSet, MemoryStore, Ref, Store};
use ko_vault::Vault;
use serde_json::json;

const STATEMENT: &str = "Zebulon prefers invoices in quarterly batches ZQX-MARK-STATEMENT-1";
const SOURCE_TEXT: &str = "Zebulon prefers quarterly ZQX-MARK-SOURCE-2";
const FILE_NAME: &str = "zebulon-payroll-ZQX-MARK-FILENAME-3.pdf";
const DOC_TITLE: &str = "Zebulon payroll ZQX-MARK-TITLE-4";
const MARKERS: &[&str] = &[
    "ZQX-MARK-STATEMENT-1",
    "ZQX-MARK-SOURCE-2",
    "ZQX-MARK-FILENAME-3",
    "ZQX-MARK-TITLE-4",
    "ZQX-MARK-HASH-5",
];

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn graph(vault: bool) -> Graph {
    let g = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    if vault {
        g.with_vault(Vault::in_memory())
    } else {
        g
    }
}

/// Everything the store returns: every node version of every id ever changed, at every
/// commit, plus the commits and the pairwise diffs, as text.
async fn scan(g: &Graph, e: &Env) -> String {
    let sys = e.system_ctx();
    let store = g.system_store(&sys).unwrap();
    let mut seen: BTreeSet<CommitId> = BTreeSet::new();
    let mut stack: Vec<CommitId> = store
        .branches(&sys)
        .await
        .unwrap()
        .into_iter()
        .map(|b| b.head)
        .collect();
    let mut commits = Vec::new();
    while let Some(id) = stack.pop() {
        if seen.insert(id.clone()) {
            let c = store.get_commit(&sys, &id).await.unwrap();
            stack.extend(c.parents.iter().cloned());
            commits.push(c);
        }
    }
    let ids: BTreeSet<NodeId> = commits
        .iter()
        .flat_map(|c| c.changed_nodes.iter().copied())
        .collect();
    let mut out = String::new();
    for c in &commits {
        let at = Ref::Commit(c.id.clone());
        out.push_str(&format!("{c:?}\n"));
        for id in &ids {
            out.push_str(&format!(
                "{:?}\n",
                store.get_node(&sys, &at, *id).await.unwrap()
            ));
        }
        for q in ["ZQX", "Zebulon", "quarterly", "payroll"] {
            out.push_str(&format!(
                "{:?}\n",
                store.search_text(&sys, &at, q, None, 100).await.unwrap()
            ));
        }
        for d in &commits {
            let to = Ref::Commit(d.id.clone());
            out.push_str(&format!(
                "{:?}\n",
                store.diff(&sys, &at, &to).await.unwrap()
            ));
        }
    }
    out
}

fn leaks(text: &str) -> Vec<&'static str> {
    MARKERS
        .iter()
        .copied()
        .filter(|m| text.contains(m))
        .collect()
}

fn plain_source(author: PersonId, text: &str) -> Record<Source> {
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

fn claim(subject: NodeId, statement: &str) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "prefers".into(),
        object: ClaimObject::Value(json!("quarterly")),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

/// A source with one claim about a company entity, written by `author`.
async fn source_with_claim(
    g: &Graph,
    e: &Env,
    author: PersonId,
    text: &str,
    statement: &str,
) -> SourceId {
    let ctx = e.admin_ctx();
    let mut props = Props::new();
    props.insert("name".to_owned(), json!("Zebulon"));
    let entity = Node {
        id: NodeId::new(),
        ty: TypeName::new("Company"),
        props,
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    };
    let subject = entity.id;
    let mut tx = g.tx(&ctx, &BranchName::main()).await.unwrap();
    let source = tx.add_source(plain_source(author, text)).unwrap();
    tx.put_node(entity).unwrap();
    tx.assert_claim(claim(subject, statement), &[source], None, &[])
        .unwrap();
    tx.commit_at(Cause::Human, "ingest", vec![source], at(1))
        .await
        .unwrap();
    source
}

#[tokio::test]
async fn every_erase_path_writes_the_typed_marker_and_the_old_message_stays_recognised() {
    let g = graph(true);
    let e = bootstrap_on(&g).await;
    let sys = e.system_ctx();
    let bob = e.add("Bob", None, &["member"]).await;
    let direct = source_with_claim(&g, &e, e.admin, SOURCE_TEXT, STATEMENT).await;
    let by_bob = source_with_claim(&g, &e, bob, "bob wrote this", "Bob statement").await;
    let for_file = source_with_claim(&g, &e, e.admin, "file text", "File statement").await;
    let for_conn = source_with_claim(&g, &e, e.admin, "connector text", "Conn statement").await;
    let item = NodeId::new();

    g.erase_source(&e.admin_ctx(), direct, at(10))
        .await
        .unwrap();
    g.erase_person(&e.admin_ctx(), bob, at(11)).await.unwrap();
    g.erase_source_for(&sys, for_file, at(12), ErasureOrigin::File(item))
        .await
        .unwrap();
    g.erase_source_for(&sys, for_conn, at(13), ErasureOrigin::Connector)
        .await
        .unwrap();

    let records = g.erasures(&sys).await.unwrap();
    let got: Vec<(&str, Vec<SourceId>)> = records
        .iter()
        .map(|r| (r.origin.kind(), r.sources.clone()))
        .collect();
    assert_eq!(
        got,
        vec![
            ("source", vec![direct]),
            ("person", vec![by_bob]),
            ("file", vec![for_file]),
            ("connector", vec![for_conn]),
        ]
    );
    assert_eq!(records[1].origin, ErasureOrigin::Person(bob));
    assert_eq!(records[2].origin.subject(), Some(item));
    assert!(records.iter().all(|r| r.purge == PurgeStatus::Pending));
    assert_eq!(records[0].erased_at, at(10));
    assert_eq!(
        records[0].purge_due(30),
        at(10) + chrono::Duration::days(30)
    );

    // The marker is in the erasure's own commit, as a node of its own type with ids only.
    let store = g.system_store(&sys).unwrap();
    for r in &records {
        let commit = store.get_commit(&sys, &r.commit).await.unwrap();
        assert!(g.is_erasure_commit(&sys, &commit).await.unwrap());
        // The old message is still written, so `erasure_commit` and old readers keep working.
        assert!(erased_source_of(&commit.meta.message).is_some());
        let marks: Vec<Node> = {
            let mut v = Vec::new();
            for id in &commit.changed_nodes {
                // A node the commit deleted (an orphaned entity) is gone at it.
                let n = store
                    .get_node(&sys, &Ref::Commit(commit.id.clone()), *id)
                    .await
                    .unwrap();
                if let Some(n) = n.filter(|n| n.ty.as_str() == ERASURE_MARK_TYPE) {
                    v.push(n);
                }
            }
            v
        };
        assert_eq!(marks.len(), 1);
        assert!(marks[0].labels.contains(&Label::new("internal").unwrap()));
        assert!(marks[0].scopes.is_empty());
        assert!(marks[0].props.values().all(|v| !v.is_string()));
        let back = ErasureMark::from_node(&marks[0]).unwrap();
        assert_eq!(back.origin, r.origin);
        assert_eq!(back.sources, r.sources);
    }
    // A commit that is not an erasure is not one.
    let log = store.log(&sys, &Ref::main(), 1000).await.unwrap();
    let plain = log.iter().find(|c| c.meta.message == "ingest").unwrap();
    assert!(!g.is_erasure_commit(&sys, plain).await.unwrap());

    // One purge covers all four kinds; nothing of the erased source stays.
    let report = g.purge_erased(&sys, at(100)).await.unwrap();
    assert_eq!(report.pending_reason, None);
    assert_eq!(report.records.len(), 4);
    assert!(
        g.erasures(&sys)
            .await
            .unwrap()
            .iter()
            .all(|r| r.purge == PurgeStatus::Done { at: at(100) })
    );
    assert!(leaks(&scan(&g, &e).await).is_empty());
}

#[tokio::test]
async fn an_erasure_made_before_marks_existed_is_found_by_its_message_and_purged() {
    // No vault: the source text is plain in old commits, as it was in old data.
    let g = graph(false);
    let e = bootstrap_on(&g).await;
    let sys = e.system_ctx();
    let source = source_with_claim(&g, &e, e.admin, SOURCE_TEXT, STATEMENT).await;
    assert!(!leaks(&scan(&g, &e).await).is_empty());

    // The commit `Graph::erase_source` wrote before 0068: the message, and no marker node.
    let store = g.system_store(&sys).unwrap();
    let at_head = Ref::main();
    let src_node = store
        .get_node(&sys, &at_head, source.into())
        .await
        .unwrap()
        .unwrap();
    let mut rec = Record::<Source>::from_node(&src_node).unwrap();
    rec.value.content = SourceContent::Shredded { at: at(10) };
    let mut changes = ChangeSet::new();
    changes.put_record(&rec).unwrap();
    for edge in store
        .edges_to(&sys, &at_head, source.into(), Some(DERIVED_FROM))
        .await
        .unwrap()
    {
        let node = store
            .get_node(&sys, &at_head, edge.from)
            .await
            .unwrap()
            .unwrap();
        let mut c = Record::<Claim>::from_node(&node).unwrap();
        c.value.statement = ERASED_STATEMENT.to_owned();
        c.value.status = ClaimStatus::Retracted;
        c.value.object = ClaimObject::Value(serde_json::Value::Null);
        let mut n = c.to_node().unwrap();
        n.props
            .insert("erased_at".to_owned(), json!(at(10).to_rfc3339()));
        changes.put_node(n);
    }
    let head = store.resolve(&sys, &Ref::main()).await.unwrap();
    store
        .commit(
            &sys,
            &BranchName::main(),
            Some(&head),
            changes,
            CommitMeta {
                actor: Actor::System,
                cause: Cause::System { job: "erase_source".into() },
                message: format!("erase source {source}; retracted 1 claim(s) left without a source; deleted 0 entity node(s)"),
                derived_from: Vec::new(),
                at: at(10),
            },
        )
        .await
        .unwrap();

    let records = g.erasures(&sys).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin, ErasureOrigin::Source);
    assert_eq!(records[0].sources, vec![source]);
    assert_eq!(
        g.purge_state(&sys, source).await.unwrap().unwrap().purge,
        PurgeStatus::Pending
    );
    let report = g.purge_erased(&sys, at(100)).await.unwrap();
    assert_eq!(report.pending_reason, None);
    assert!(report.versions_rewritten > 0);
    assert!(
        leaks(&scan(&g, &e).await).is_empty(),
        "{:?}",
        leaks(&scan(&g, &e).await)
    );
}

fn file_node(id: NodeId, name: &str, hash: &str, attempts: u64) -> Node {
    let mut props = Props::new();
    props.insert("name".to_owned(), json!(name));
    props.insert("hash".to_owned(), json!(hash));
    props.insert("attempts".to_owned(), json!(attempts));
    Node {
        id,
        ty: TypeName::new("FileItem"),
        props,
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    }
}

fn doc_node(id: NodeId, title: &str) -> Node {
    let mut props = Props::new();
    props.insert("title".to_owned(), json!(title));
    props.insert("uri".to_owned(), json!(format!("file:{title}")));
    Node {
        id,
        ty: TypeName::new("Document"),
        props,
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    }
}

#[tokio::test]
async fn a_nodes_blanked_by_an_erasure_mark_are_rewritten_in_every_older_version_and_only_those() {
    let g = graph(true);
    let e = bootstrap_on(&g).await;
    let sys = e.system_ctx();
    let store = g.system_store(&sys).unwrap();
    let (item, doc) = (NodeId::new(), NodeId::new());
    let (other_item, other_doc) = (NodeId::new(), NodeId::new());

    let write = |nodes: Vec<Node>, message: &'static str, secs: i64| {
        let g = g.clone();
        let sys = sys.clone();
        async move {
            let mut tx = g.tx(&sys, &BranchName::main()).await.unwrap();
            for n in nodes {
                tx.put_node(n).unwrap();
            }
            tx.commit_at(Cause::Human, message, Vec::new(), at(secs))
                .await
                .unwrap()
                .id
        }
    };
    write(
        vec![
            file_node(item, FILE_NAME, "ZQX-MARK-HASH-5", 0),
            doc_node(doc, DOC_TITLE),
            file_node(other_item, "other-file.txt", "other-hash", 0),
            doc_node(other_doc, "Other document"),
        ],
        "upload file",
        1,
    )
    .await;
    // A later version of the same item (an extraction attempt), so two versions hold the name.
    write(
        vec![file_node(item, FILE_NAME, "ZQX-MARK-HASH-5", 1)],
        "extract",
        2,
    )
    .await;
    assert!(leaks(&scan(&g, &e).await).len() >= 3);

    // What `Files::erase` writes: bare tombstone, blanked document, and the marker.
    let mut tomb_props = Props::new();
    tomb_props.insert("erased_at".to_owned(), json!(at(10).to_rfc3339()));
    let tomb = Node {
        id: item,
        ty: TypeName::new("FileItem"),
        props: tomb_props.clone(),
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    };
    let blank_doc = doc_node(doc, "(erased file)");
    let mut tx = g.tx(&sys, &BranchName::main()).await.unwrap();
    tx.put_node(tomb).unwrap();
    tx.put_node(blank_doc.clone()).unwrap();
    tx.put_node(ErasureMark::file(item, vec![item, doc]).to_node().unwrap())
        .unwrap();
    let erase = tx
        .commit_at(Cause::Human, "erase file", Vec::new(), at(10))
        .await
        .unwrap();

    let records = g.erasures(&sys).await.unwrap();
    assert_eq!(records.len(), 1);
    assert_eq!(records[0].origin, ErasureOrigin::File(item));
    assert_eq!(records[0].commit, erase.id);
    assert!(records[0].sources.is_empty());
    // A file's own commit is no source erasure.
    assert!(g.purge_states(&sys).await.unwrap().is_empty());
    assert!(!leaks(&scan(&g, &e).await).is_empty());

    let other_before = (
        store
            .get_node(&sys, &Ref::main(), other_item)
            .await
            .unwrap(),
        store.get_node(&sys, &Ref::main(), other_doc).await.unwrap(),
    );
    let report = g.purge_erased(&sys, at(100)).await.unwrap();
    assert_eq!(report.pending_reason, None);
    assert_eq!(report.records.len(), 1);
    assert!(report.versions_rewritten >= 3, "{report:?}");
    let text = scan(&g, &e).await;
    assert!(leaks(&text).is_empty(), "{:?}", leaks(&text));
    // Structure stays; the head is the blank form; the other file is untouched.
    let head_item = store
        .get_node(&sys, &Ref::main(), item)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head_item.props, tomb_props);
    let head_doc = store
        .get_node(&sys, &Ref::main(), doc)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(head_doc.props, blank_doc.props);
    assert_eq!(
        (
            store
                .get_node(&sys, &Ref::main(), other_item)
                .await
                .unwrap(),
            store.get_node(&sys, &Ref::main(), other_doc).await.unwrap(),
        ),
        other_before
    );
    assert!(text.contains("other-hash"));
    assert!(matches!(
        g.erasures(&sys).await.unwrap()[0].purge,
        PurgeStatus::Done { .. }
    ));

    // Idempotent: nothing pending, nothing written.
    let head = store.resolve(&sys, &Ref::main()).await.unwrap();
    let again = g.purge_erased(&sys, at(200)).await.unwrap();
    assert_eq!(again, ko_graph::PurgeReport::default());
    assert_eq!(store.resolve(&sys, &Ref::main()).await.unwrap(), head);
}
