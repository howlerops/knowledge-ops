#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeSet;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{ERASED_AT, ERASED_STATEMENT, Graph};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{ItemValue, MemoryStore, Ref, Store};
use ko_vault::Vault;

const STATEMENT: &str = "Zebulon prefers invoices in quarterly batches ZQX-STATEMENT-7731";
const OTHER_STATEMENT: &str = "Zebulon uses the Berlin office ZQX-OTHER-1180";

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn vault_graph() -> Graph {
    Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(Vault::in_memory())
}

fn source(author: PersonId) -> Record<Source> {
    Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "plain text of a message".to_owned(),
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
        object: ClaimObject::Value(serde_json::json!("quarterly ZQX-OBJECT-5521")),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

impl Env {
    async fn add_source(&self, ctx: &TenantCtx) -> SourceId {
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await.unwrap();
        let id = tx.add_source(source(self.admin)).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), at(1))
            .await
            .unwrap();
        id
    }

    /// A domain entity written by a commit derived from `sources`, as ingest does.
    async fn add_entity(&self, ctx: &TenantCtx, name: &str, sources: &[SourceId]) -> NodeId {
        let mut props = Props::new();
        props.insert("name".to_owned(), serde_json::json!(name));
        let node = Node {
            id: NodeId::new(),
            ty: TypeName::new("Company"),
            props,
            labels: LabelSet::empty(),
            scopes: BTreeSet::new(),
        };
        let id = node.id;
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await.unwrap();
        tx.put_node(node).unwrap();
        tx.commit_at(Cause::Human, "entity", sources.to_vec(), at(2))
            .await
            .unwrap();
        id
    }

    async fn add_claim(
        &self,
        ctx: &TenantCtx,
        subject: NodeId,
        statement: &str,
        sources: &[SourceId],
    ) -> ClaimId {
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await.unwrap();
        let id = tx
            .assert_claim(claim(subject, statement), sources, None, &[])
            .unwrap();
        tx.commit_at(Cause::Human, "claim", sources.to_vec(), at(3))
            .await
            .unwrap();
        id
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

    async fn claim_at(&self, at: &Ref, id: ClaimId) -> Record<Claim> {
        let v = self.graph.view(&self.admin_ctx(), at).await.unwrap();
        v.record::<Claim>(id.into())
            .await
            .unwrap()
            .unwrap()
            .into_inner()
    }

    async fn exists(&self, id: NodeId) -> bool {
        self.raw()
            .get_node(&self.system_ctx(), &Ref::main(), id)
            .await
            .unwrap()
            .is_some()
    }
}

#[tokio::test]
async fn erased_claim_statement_is_redacted_at_head_and_at_every_older_commit() {
    let graph = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let s = e.add_source(&ctx).await;
    let subject = e.add_entity(&ctx, "Zebulon", &[s]).await;
    let c = e.add_claim(&ctx, subject, STATEMENT, &[s]).await;
    let before_erase = e.head().await;
    // Before the erasure the statement reads normally.
    assert_eq!(
        e.claim_at(&Ref::Commit(before_erase.clone()), c)
            .await
            .value
            .statement,
        STATEMENT
    );

    let erased = graph.erase_source(&ctx, s, at(50)).await.unwrap();
    assert_eq!(erased.retracted_claims, vec![c]);

    // At head and at every commit on main, however it is read.
    let log = e
        .raw()
        .log(&e.system_ctx(), &Ref::main(), usize::MAX)
        .await
        .unwrap();
    for commit in &log {
        let r = Ref::Commit(commit.id.clone());
        let v = graph.view(&e.system_ctx(), &r).await.unwrap();
        if let Some(rec) = v.record::<Claim>(c.into()).await.unwrap() {
            let claim = rec.into_inner().value;
            assert_eq!(claim.statement, ERASED_STATEMENT, "at {}", commit.id);
            assert_eq!(claim.object, ClaimObject::Value(serde_json::Value::Null));
        }
        let node = v.node(c.into()).await.unwrap();
        if let Some(node) = node {
            let json = serde_json::to_string(&*node).unwrap();
            assert!(!json.contains("ZQX-"), "text at {}: {json}", commit.id);
        }
        // Search and neighbours do not leak it either.
        for hit in v.search("ZQX", None, 20).await.unwrap() {
            let json = serde_json::to_string(&*hit.0).unwrap();
            assert!(!json.contains("ZQX-STATEMENT"), "{json}");
        }
    }
    // At head the claim is retracted and carries `erased_at`.
    let node = e
        .raw()
        .get_node(&e.system_ctx(), &Ref::main(), c.into())
        .await
        .unwrap()
        .unwrap();
    assert!(node.props.contains_key(ERASED_AT));
    assert_eq!(
        e.claim_at(&Ref::main(), c).await.value.status,
        ClaimStatus::Retracted
    );
    // Time travel to before the erasure is redacted too.
    let old = e.claim_at(&Ref::Commit(before_erase), c).await;
    assert_eq!(old.value.statement, ERASED_STATEMENT);
    assert_eq!(old.value.status, ClaimStatus::Active);
}

#[tokio::test]
async fn ledger_diff_of_an_erased_claim_shows_no_text() {
    let graph = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let sys = e.system_ctx();
    let s = e.add_source(&ctx).await;
    let subject = e.add_entity(&ctx, "Zebulon", &[s]).await;
    let c = e.add_claim(&ctx, subject, STATEMENT, &[s]).await;
    let before_erase = e.head().await;
    graph.erase_source(&ctx, s, at(50)).await.unwrap();

    for (from, to) in [
        (Ref::Commit(before_erase.clone()), Ref::main()),
        (Ref::main(), Ref::Commit(before_erase.clone())),
    ] {
        let diff = graph.diff(&sys, &from, &to).await.unwrap();
        let mut saw_claim = false;
        for entry in &diff.entries {
            for side in [&entry.before, &entry.after] {
                if let Some(ItemValue::Node(n)) = side {
                    let json = serde_json::to_string(n).unwrap();
                    assert!(!json.contains("ZQX-"), "{json}");
                    if n.id == NodeId::from(c) {
                        saw_claim = true;
                        assert_eq!(n.props["statement"], serde_json::json!(ERASED_STATEMENT));
                    }
                }
            }
        }
        assert!(saw_claim);
    }
    // The commit that erased it is findable and names the source, never text.
    let commit = graph.erasure_commit(&sys, s).await.unwrap().unwrap();
    assert_eq!(commit, e.head().await);
    assert!(
        graph
            .erasure_commit(&sys, SourceId::new())
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn claim_with_another_living_source_is_untouched() {
    let graph = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let a = e.add_source(&ctx).await;
    let b = e.add_source(&ctx).await;
    let subject = e.add_entity(&ctx, "Zebulon", &[a, b]).await;
    let shared = e.add_claim(&ctx, subject, OTHER_STATEMENT, &[a, b]).await;
    let only_a = e.add_claim(&ctx, subject, STATEMENT, &[a]).await;

    let erased = graph.erase_source(&ctx, a, at(50)).await.unwrap();
    assert_eq!(erased.retracted_claims, vec![only_a]);
    let rec = e.claim_at(&Ref::main(), shared).await;
    assert_eq!(rec.value.statement, OTHER_STATEMENT);
    assert_eq!(rec.value.status, ClaimStatus::Active);
    assert_eq!(
        rec.value.object,
        ClaimObject::Value(serde_json::json!("quarterly ZQX-OBJECT-5521"))
    );
    let node = e
        .raw()
        .get_node(&e.system_ctx(), &Ref::main(), shared.into())
        .await
        .unwrap()
        .unwrap();
    assert!(!node.props.contains_key(ERASED_AT));
    // Old commits show it as written.
    let log = e
        .raw()
        .log(&e.system_ctx(), &Ref::main(), usize::MAX)
        .await
        .unwrap();
    let old = e.claim_at(&Ref::Commit(log[1].id.clone()), shared).await;
    assert_eq!(old.value.statement, OTHER_STATEMENT);
    // The entity is still referenced by living claims.
    assert!(e.exists(subject).await);
}

#[tokio::test]
async fn orphaned_entity_from_erased_sources_is_deleted_but_shared_entity_stays() {
    let graph = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let a = e.add_source(&ctx).await;
    let b = e.add_source(&ctx).await;
    // Created from `a` only, nothing else refers to it.
    let orphan = e.add_entity(&ctx, "Orphan GmbH", &[a]).await;
    // Created from `a`, but a claim from `b` is also about it.
    let shared = e.add_entity(&ctx, "Shared AG", &[a]).await;
    // Created from `a` and `b`: `b` is not erased.
    let mixed = e.add_entity(&ctx, "Mixed Ltd", &[a, b]).await;
    // Created from `b`, claim only from `a`.
    let foreign = e.add_entity(&ctx, "Foreign Inc", &[b]).await;
    e.add_claim(&ctx, orphan, STATEMENT, &[a]).await;
    e.add_claim(&ctx, shared, STATEMENT, &[a]).await;
    let living = e.add_claim(&ctx, shared, OTHER_STATEMENT, &[b]).await;
    e.add_claim(&ctx, mixed, STATEMENT, &[a]).await;
    e.add_claim(&ctx, foreign, STATEMENT, &[a]).await;

    graph.erase_source(&ctx, a, at(50)).await.unwrap();
    assert!(!e.exists(orphan).await);
    assert!(e.exists(shared).await);
    assert!(e.exists(mixed).await);
    assert!(e.exists(foreign).await);
    assert_eq!(
        e.claim_at(&Ref::main(), living).await.value.statement,
        OTHER_STATEMENT
    );
    // No edge dangles: the head reads cleanly and the entity's old state is still a commit.
    let v = graph.view(&ctx, &Ref::main()).await.unwrap();
    assert!(v.node(orphan.into()).await.unwrap().is_none());
    assert_eq!(v.inn(shared.into(), Some(ABOUT)).await.unwrap().len(), 2);

    // Erasing the second source now orphans what only it held: `mixed` (both gone) goes,
    // `shared` loses its last living claim and goes, `foreign` was created from `b` and goes.
    graph.erase_source(&ctx, b, at(60)).await.unwrap();
    assert!(!e.exists(mixed).await);
    assert!(!e.exists(shared).await);
    assert!(!e.exists(foreign).await);
}
