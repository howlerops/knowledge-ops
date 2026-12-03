#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, GraphError, ROLE_MEMBER, source_key_id};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, Store};
use ko_vault::{Vault, VaultError};

const TEXT: &str = "Zebulon prefers invoices in quarterly batches ZQX-PLAINTEXT-4471";
const TEXT_B: &str = "Second witness statement about ZQX-PLAINTEXT-9902";

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn vault_graph() -> (Graph, Vault) {
    let vault = Vault::in_memory();
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(vault.clone());
    (graph, vault)
}

fn source(text: &str, author: Option<PersonId>) -> Record<Source> {
    Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: text.to_owned(),
            language: "en".to_owned(),
        },
        author,
        captured_at: at(0),
    })
}

fn claim() -> Claim {
    Claim {
        id: ClaimId::new(),
        subject: NodeId::new(),
        predicate: "prefers".into(),
        object: ClaimObject::Value(serde_json::json!("quarterly")),
        statement: "Zebulon prefers quarterly invoices".into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

impl Env {
    async fn add_source(&self, ctx: &TenantCtx, rec: Record<Source>) -> SourceId {
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await.unwrap();
        let id = tx.add_source(rec).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), at(1))
            .await
            .unwrap();
        id
    }

    async fn add_claim(&self, ctx: &TenantCtx, sources: &[SourceId]) -> ClaimId {
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await.unwrap();
        let id = tx.assert_claim(claim(), sources, None, &[]).unwrap();
        tx.commit_at(Cause::Human, "claim", Vec::new(), at(2))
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

    async fn read_source(&self, ctx: &TenantCtx, at: &Ref, id: SourceId) -> Option<Source> {
        let v = self.graph.view(ctx, at).await.unwrap();
        v.record::<Source>(id.into())
            .await
            .unwrap()
            .map(|r| r.into_inner().value)
    }

    async fn claim_status(&self, id: ClaimId) -> ClaimStatus {
        let v = self
            .graph
            .view(&self.system_ctx(), &Ref::main())
            .await
            .unwrap();
        v.record::<Claim>(id.into())
            .await
            .unwrap()
            .unwrap()
            .value
            .status
            .clone()
    }

    /// Every node touched by every commit on main, as the store has it, plus the commit
    /// metadata, as one string per item.
    async fn everything_ever_stored(&self) -> Vec<String> {
        let ctx = self.system_ctx();
        let store = self.raw();
        let commits = store.log(&ctx, &Ref::main(), usize::MAX).await.unwrap();
        let mut out = Vec::new();
        for c in &commits {
            out.push(serde_json::to_string(c).unwrap());
            for n in &c.changed_nodes {
                if let Some(node) = store
                    .get_node(&ctx, &Ref::Commit(c.id.clone()), *n)
                    .await
                    .unwrap()
                {
                    out.push(serde_json::to_string(&node).unwrap());
                }
            }
            for e in &c.changed_edges {
                if let Some(edge) = store
                    .get_edge(&ctx, &Ref::Commit(c.id.clone()), *e)
                    .await
                    .unwrap()
                {
                    out.push(serde_json::to_string(&edge).unwrap());
                }
            }
        }
        out
    }
}

#[tokio::test]
async fn sealed_source_plaintext_is_in_no_commit() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let a = e.add_source(&ctx, source(TEXT, Some(e.admin))).await;
    let b = e.add_source(&ctx, source(TEXT_B, Some(e.admin))).await;
    e.add_claim(&ctx, &[a, b]).await;
    // Rewrite the first source (a new commit touching the same node) and erase the second.
    let mut again = source(TEXT, Some(e.admin));
    again.value.id = a;
    e.add_source(&ctx, again).await;
    e.graph.erase_source(&ctx, b, at(10)).await.unwrap();

    let stored = e.everything_ever_stored().await;
    assert!(stored.len() > 6);
    for item in &stored {
        assert!(!item.contains("ZQX-PLAINTEXT"), "plaintext stored: {item}");
        assert!(!item.contains("Zebulon prefers invoices"));
    }
    // What is stored is the sealed form.
    let raw = e
        .raw()
        .get_node(&e.system_ctx(), &Ref::main(), a.into())
        .await
        .unwrap()
        .unwrap();
    let rec = Record::<Source>::from_node(&raw).unwrap();
    assert!(matches!(rec.value.content, SourceContent::Sealed { .. }));
    assert!(vault.has_key(e.tenant, &source_key_id(a)).await.unwrap());
}

#[tokio::test]
async fn view_reads_source_opened() {
    let (graph, _vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let ctx = e.ctx(mia);
    let id = e.add_source(&ctx, source(TEXT, Some(mia))).await;
    for who in [ctx.clone(), e.admin_ctx(), e.system_ctx()] {
        let s = e.read_source(&who, &Ref::main(), id).await.unwrap();
        assert_eq!(
            s.content,
            SourceContent::Inline {
                text: TEXT.to_owned(),
                language: "en".to_owned()
            }
        );
    }
    // records(), nodes_of_type(), out/inn and search all hand out opened content.
    let v = graph.view(&ctx, &Ref::main()).await.unwrap();
    let all = v.records::<Source>().await.unwrap();
    assert_eq!(all.len(), 1);
    assert!(matches!(all[0].value.content, SourceContent::Inline { .. }));
    let nodes = v.nodes_of_type(&TypeName::new("Source")).await.unwrap();
    let rec = Record::<Source>::from_node(&nodes[0]).unwrap();
    assert!(matches!(rec.value.content, SourceContent::Inline { .. }));
    let claim = e.add_claim(&ctx, &[id]).await;
    let v = graph.view(&ctx, &Ref::main()).await.unwrap();
    let sources = v.out(claim.into(), Some(DERIVED_FROM)).await.unwrap();
    assert_eq!(sources.len(), 1);
    let rec = Record::<Source>::from_node(&sources[0].1).unwrap();
    assert!(matches!(rec.value.content, SourceContent::Inline { .. }));
    // Unreadable stays missing: a source in Mia's private scope is invisible to the admin.
    let private = v.scope_for(&ScopeKind::PersonPrivate(mia)).unwrap();
    let hidden = e
        .add_source(&ctx, source(TEXT_B, Some(mia)).with_scope(private))
        .await;
    assert!(
        e.read_source(&e.admin_ctx(), &Ref::main(), hidden)
            .await
            .is_none()
    );
    assert!(e.read_source(&ctx, &Ref::main(), hidden).await.is_some());
}

#[tokio::test]
async fn open_source_is_for_system_callers_and_tenant_scoped() {
    let (graph, _vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let id = e.add_source(&e.admin_ctx(), source(TEXT, None)).await;
    let rec = graph
        .open_source(&e.system_ctx(), &Ref::main(), id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(rec.value.content, SourceContent::Inline { ref text, .. } if text == TEXT));
    assert!(matches!(
        graph.open_source(&e.admin_ctx(), &Ref::main(), id).await,
        Err(GraphError::NotSystem)
    ));
    // Unknown id and a non-source node are `None`.
    assert!(
        graph
            .open_source(&e.system_ctx(), &Ref::main(), SourceId::new())
            .await
            .unwrap()
            .is_none()
    );
    // A second tenant on the same store and vault cannot reach it.
    let other = bootstrap_on(&graph).await;
    assert!(
        graph
            .open_source(&other.system_ctx(), &Ref::main(), id)
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn erase_source_shreds_retracts_only_orphaned_claims_and_is_idempotent() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let s1 = e.add_source(&ctx, source(TEXT, Some(e.admin))).await;
    let s2 = e.add_source(&ctx, source(TEXT_B, Some(e.admin))).await;
    let only = e.add_claim(&ctx, &[s1]).await;
    let both = e.add_claim(&ctx, &[s1, s2]).await;
    let unrelated = e.add_claim(&ctx, &[s2]).await;

    let before = e.head().await;
    let nodes_before = count_nodes(&e).await;
    let erased = graph.erase_source(&ctx, s1, at(100)).await.unwrap();
    assert!(!erased.already_erased);
    assert_eq!(erased.retracted_claims, vec![only]);
    let commit_id = erased.commit.clone().unwrap();
    assert_eq!(e.head().await, commit_id);

    assert_eq!(e.claim_status(only).await, ClaimStatus::Retracted);
    assert_eq!(e.claim_status(both).await, ClaimStatus::Active);
    assert_eq!(e.claim_status(unrelated).await, ClaimStatus::Active);
    // The source is a tombstone; the other source is untouched.
    let s = e.read_source(&ctx, &Ref::main(), s1).await.unwrap();
    assert_eq!(s.content, SourceContent::Shredded { at: at(100) });
    assert_eq!(s.author, Some(e.admin));
    let s = e.read_source(&ctx, &Ref::main(), s2).await.unwrap();
    assert!(matches!(s.content, SourceContent::Inline { .. }));
    // Nothing was removed, and the provenance edges are still there.
    assert_eq!(count_nodes(&e).await, nodes_before);
    let v = graph.view(&ctx, &Ref::main()).await.unwrap();
    assert_eq!(
        v.out(only.into(), Some(DERIVED_FROM)).await.unwrap().len(),
        1
    );
    // The commit records who and why.
    let commit = e.raw().get_commit(&ctx, &commit_id).await.unwrap();
    assert_eq!(commit.meta.actor, Actor::Person(e.admin));
    assert_eq!(commit.meta.cause, Cause::Human);
    assert_eq!(commit.parents, vec![before]);
    assert!(commit.meta.message.contains(&s1.to_string()));
    // The key is gone.
    assert!(
        vault
            .is_shredded(e.tenant, &source_key_id(s1))
            .await
            .unwrap()
    );
    assert!(!vault.has_key(e.tenant, &source_key_id(s1)).await.unwrap());

    // Idempotent: no new commit, no claims reported, state unchanged.
    let head = e.head().await;
    let again = graph.erase_source(&ctx, s1, at(200)).await.unwrap();
    assert!(again.already_erased);
    assert!(again.retracted_claims.is_empty());
    assert!(again.commit.is_none());
    assert_eq!(e.head().await, head);
    assert_eq!(
        e.read_source(&ctx, &Ref::main(), s1).await.unwrap().content,
        SourceContent::Shredded { at: at(100) }
    );

    // Erasing the second source now orphans the remaining claims.
    let second = graph.erase_source(&ctx, s2, at(300)).await.unwrap();
    let mut got = second.retracted_claims.clone();
    got.sort();
    let mut want = vec![both, unrelated];
    want.sort();
    assert_eq!(got, want);
    // An already retracted claim is not reported twice.
    assert!(!second.retracted_claims.contains(&only));
    // Unknown source.
    assert!(matches!(
        graph.erase_source(&ctx, SourceId::new(), at(1)).await,
        Err(GraphError::UnknownSource(_))
    ));
}

async fn count_nodes(e: &Env) -> usize {
    let ctx = e.system_ctx();
    let store = e.raw();
    let mut n = 0;
    for ty in ["Source", "Claim", "Person", "Scope", "Role"] {
        n += store
            .nodes_by_type(&ctx, &Ref::main(), &TypeName::new(ty))
            .await
            .unwrap()
            .len();
    }
    n
}

#[tokio::test]
async fn erase_requires_permission_or_authorship() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let bob = e.add("Bob", Some(e.admin), &[ROLE_MEMBER]).await;
    let by_mia = e.add_source(&e.ctx(mia), source(TEXT, Some(mia))).await;
    let by_bob = e.add_source(&e.ctx(bob), source(TEXT_B, Some(bob))).await;
    let anonymous = e
        .add_source(&e.admin_ctx(), source("anon text", None))
        .await;

    // Bob cannot erase Mia's source, nor an authorless one.
    for id in [by_mia, anonymous] {
        let err = graph
            .erase_source(&e.ctx(bob), id, at(5))
            .await
            .unwrap_err();
        assert!(matches!(err, GraphError::Policy(_)), "{err:?}");
    }
    // Nothing happened.
    assert!(
        !vault
            .is_shredded(e.tenant, &source_key_id(by_mia))
            .await
            .unwrap()
    );
    assert!(matches!(
        e.read_source(&e.admin_ctx(), &Ref::main(), by_mia)
            .await
            .unwrap()
            .content,
        SourceContent::Inline { .. }
    ));
    // The author can erase their own; the admin can erase anyone's; the system too.
    graph
        .erase_source(&e.ctx(mia), by_mia, at(6))
        .await
        .unwrap();
    graph
        .erase_source(&e.admin_ctx(), by_bob, at(7))
        .await
        .unwrap();
    graph
        .erase_source(&e.system_ctx(), anonymous, at(8))
        .await
        .unwrap();
    for id in [by_mia, by_bob, anonymous] {
        assert!(matches!(
            e.read_source(&e.admin_ctx(), &Ref::main(), id)
                .await
                .unwrap()
                .content,
            SourceContent::Shredded { .. }
        ));
    }
    // A member who is not the author cannot even erase an already erased source's tombstone.
    assert!(
        graph
            .erase_source(&e.ctx(bob), by_mia, at(9))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn erased_text_unreadable_at_old_commits() {
    let (graph, _vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    let id = e.add_source(&ctx, source(TEXT, Some(e.admin))).await;
    let old = Ref::Commit(e.head().await);
    // Before the erasure the old commit reads the text.
    assert!(matches!(
        e.read_source(&ctx, &old, id).await.unwrap().content,
        SourceContent::Inline { ref text, .. } if text == TEXT
    ));
    graph.erase_source(&ctx, id, at(50)).await.unwrap();
    // After it, the same old commit yields the tombstone, not the text, for every reader.
    for who in [ctx.clone(), e.system_ctx()] {
        let s = e.read_source(&who, &old, id).await.unwrap();
        assert_eq!(s.content, SourceContent::Shredded { at: at(50) });
    }
    let rec = graph
        .open_source(&e.system_ctx(), &old, id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rec.value.content, SourceContent::Shredded { at: at(50) });
    // Walk the whole history: no commit's view of the source contains the text any more.
    let log = e
        .raw()
        .log(&e.system_ctx(), &Ref::main(), usize::MAX)
        .await
        .unwrap();
    for c in log {
        if let Some(s) = e
            .read_source(&e.system_ctx(), &Ref::Commit(c.id.clone()), id)
            .await
        {
            assert!(
                !format!("{:?}", s.content).contains("ZQX-PLAINTEXT"),
                "text readable at {}",
                c.id
            );
        }
    }
}

#[tokio::test]
async fn erase_person() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let mia = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    let bob = e.add("Bob", Some(e.admin), &[ROLE_MEMBER]).await;
    let m1 = e.add_source(&e.ctx(mia), source(TEXT, Some(mia))).await;
    let m2 = e
        .add_source(&e.ctx(mia), source("mia again", Some(mia)))
        .await;
    let b1 = e.add_source(&e.ctx(bob), source(TEXT_B, Some(bob))).await;
    let only_mia = e.add_claim(&e.admin_ctx(), &[m1, m2]).await;
    let mixed = e.add_claim(&e.admin_ctx(), &[m1, b1]).await;

    // Bob may not erase Mia's data.
    assert!(matches!(
        graph.erase_person(&e.ctx(bob), mia, at(20)).await,
        Err(GraphError::Policy(_))
    ));
    assert!(
        !vault
            .is_shredded(e.tenant, &source_key_id(m1))
            .await
            .unwrap()
    );

    // Mia may erase her own; the admin may too (second run is idempotent).
    let first = graph.erase_person(&e.ctx(mia), mia, at(21)).await.unwrap();
    let mut got = first.sources_erased.clone();
    got.sort();
    let mut want = vec![m1, m2];
    want.sort();
    assert_eq!(got, want);
    assert_eq!(first.already_erased, 0);
    assert_eq!(first.retracted_claims, vec![only_mia]);
    assert_eq!(first.commits.len(), 2);
    assert_eq!(e.claim_status(only_mia).await, ClaimStatus::Retracted);
    assert_eq!(e.claim_status(mixed).await, ClaimStatus::Active);

    let head = e.head().await;
    let second = graph
        .erase_person(&e.admin_ctx(), mia, at(22))
        .await
        .unwrap();
    assert!(second.sources_erased.is_empty());
    assert_eq!(second.already_erased, 2);
    assert!(second.commits.is_empty());
    assert_eq!(e.head().await, head);

    // The Person node stays; Bob's source is untouched; Mia's are tombstones.
    let v = graph.view(&e.admin_ctx(), &Ref::main()).await.unwrap();
    assert!(v.record::<Person>(mia.into()).await.unwrap().is_some());
    assert!(matches!(
        e.read_source(&e.admin_ctx(), &Ref::main(), b1)
            .await
            .unwrap()
            .content,
        SourceContent::Inline { .. }
    ));
    for id in [m1, m2] {
        assert!(matches!(
            e.read_source(&e.admin_ctx(), &Ref::main(), id)
                .await
                .unwrap()
                .content,
            SourceContent::Shredded { .. }
        ));
    }
    // No sources, no problem.
    let none = graph
        .erase_person(&e.admin_ctx(), e.admin, at(23))
        .await
        .unwrap();
    assert!(none.sources_erased.is_empty() && none.already_erased == 0);
}

#[tokio::test]
async fn search_never_returns_source_text() {
    let (graph, _vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    e.add_source(&e.admin_ctx(), source(TEXT, Some(e.admin)))
        .await;
    let v = graph.view(&e.admin_ctx(), &Ref::main()).await.unwrap();
    for q in [
        "Zebulon",
        "invoices",
        "quarterly batches",
        "ZQX-PLAINTEXT-4471",
    ] {
        let hits = v.search(q, None, 10).await.unwrap();
        assert!(hits.is_empty(), "{q}: {} hit(s)", hits.len());
    }
    // The raw store's index does not see it either.
    for q in ["Zebulon", "invoices"] {
        let hits = e
            .raw()
            .search_text(&e.system_ctx(), &Ref::main(), q, None, 10)
            .await
            .unwrap();
        assert!(hits.is_empty());
    }
}

#[tokio::test]
async fn graph_without_vault_unchanged() {
    let graph = new_graph();
    let e = bootstrap_on(&graph).await;
    let id = e
        .add_source(&e.admin_ctx(), source(TEXT, Some(e.admin)))
        .await;
    // Stored and read inline, exactly as before.
    let raw = e
        .raw()
        .get_node(&e.system_ctx(), &Ref::main(), id.into())
        .await
        .unwrap()
        .unwrap();
    let rec = Record::<Source>::from_node(&raw).unwrap();
    assert!(matches!(rec.value.content, SourceContent::Inline { ref text, .. } if text == TEXT));
    assert!(matches!(
        e.read_source(&e.admin_ctx(), &Ref::main(), id)
            .await
            .unwrap()
            .content,
        SourceContent::Inline { .. }
    ));
    let opened = graph
        .open_source(&e.system_ctx(), &Ref::main(), id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(opened.value.content, SourceContent::Inline { .. }));
    // Erasure still writes the tombstone and retracts orphaned claims (the old commits keep
    // the text: only a vault makes erasure real).
    let claim = e.add_claim(&e.admin_ctx(), &[id]).await;
    let erased = graph.erase_source(&e.admin_ctx(), id, at(9)).await.unwrap();
    assert_eq!(erased.retracted_claims, vec![claim]);
    assert!(matches!(
        e.read_source(&e.admin_ctx(), &Ref::main(), id)
            .await
            .unwrap()
            .content,
        SourceContent::Shredded { .. }
    ));
}

#[tokio::test]
async fn sealed_content_without_a_vault_is_an_error_not_ciphertext() {
    let (graph, _vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let id = e.add_source(&e.admin_ctx(), source(TEXT, None)).await;
    // The same store, a graph that was not given the vault.
    let bare = Graph::new(
        e.raw(),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    );
    let v = bare.view(&e.admin_ctx(), &Ref::main()).await.unwrap();
    assert!(matches!(
        v.node(id.into()).await,
        Err(GraphError::VaultMissing)
    ));
}

#[tokio::test]
async fn writing_a_source_any_way_seals_it_and_shredded_writes_destroy_the_key() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    let ctx = e.admin_ctx();
    // Through `put` rather than `add_source`, on a branch, then merged.
    let branch = BranchName::new("work").unwrap();
    graph
        .create_branch(&ctx, &branch, &Ref::main())
        .await
        .unwrap();
    let rec = source(TEXT, Some(e.admin));
    let id = rec.value.id;
    let mut tx = graph.tx(&ctx, &branch).await.unwrap();
    tx.put(rec.clone()).unwrap();
    tx.commit_at(Cause::Human, "put", Vec::new(), at(1))
        .await
        .unwrap();
    graph
        .merge(&ctx, &branch, &BranchName::main(), &[], "merge")
        .await
        .unwrap();
    for item in e.everything_ever_stored().await {
        assert!(!item.contains("ZQX-PLAINTEXT"));
    }
    assert!(matches!(
        e.read_source(&ctx, &Ref::main(), id).await.unwrap().content,
        SourceContent::Inline { .. }
    ));
    // A later write of the same source as `Shredded` (what connectors do) destroys the key.
    let mut shredded = rec;
    shredded.value.content = SourceContent::Shredded { at: at(60) };
    let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
    tx.add_source(shredded).unwrap();
    tx.commit_at(Cause::Human, "shred", Vec::new(), at(60))
        .await
        .unwrap();
    assert!(
        vault
            .is_shredded(e.tenant, &source_key_id(id))
            .await
            .unwrap()
    );
    // Writing text for an erased source is refused rather than resurrecting it.
    let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
    let mut again = source(TEXT, None);
    again.value.id = id;
    tx.add_source(again).unwrap();
    let err = tx
        .commit_at(Cause::Human, "again", Vec::new(), at(61))
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::Vault(VaultError::Shredded)));
}

#[tokio::test]
async fn a_rejected_commit_leaves_no_key_and_no_plaintext() {
    let (graph, vault) = vault_graph();
    let e = bootstrap_on(&graph).await;
    // Agents may not write to main: the commit is rejected before anything is sealed.
    let agent = ctx_for(
        e.tenant,
        Actor::Agent {
            agent: AgentId::new(),
            on_behalf_of: e.admin,
        },
    );
    let rec = source(TEXT, None);
    let id = rec.value.id;
    let mut tx = graph.tx(&agent, &BranchName::main()).await.unwrap();
    tx.add_source(rec).unwrap();
    assert!(!tx.is_empty());
    assert!(
        tx.commit_at(Cause::Human, "x", Vec::new(), at(1))
            .await
            .is_err()
    );
    assert!(!vault.has_key(e.tenant, &source_key_id(id)).await.unwrap());
}
