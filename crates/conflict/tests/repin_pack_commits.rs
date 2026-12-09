#![allow(clippy::unwrap_used)]
//! Spec 0180: a pack refresh commits beside the tenant's lane, so a job that planned at a head
//! meets pack-only commits between its plan and its commit. The commits here are hand-built with
//! the shape of the real ones (`ko-packs` is a higher layer; `ko-worker`'s tests make the real
//! ones and check they have this shape): `Pack` nodes put, rewritten or deleted, no edge.

mod common;

use std::collections::{BTreeMap, BTreeSet};

use common::*;
use ko_conflict::DetectConfig;
use ko_conflict::repin::{PACK_TYPE, only_adds_unread};
use ko_kernel::*;
use ko_store::Ref;
use serde_json::json;

fn pack(id: PackId, scope: ScopeId, summary: &str, built_from: &CommitId) -> Record<Pack> {
    Record::new(Pack {
        id,
        scope,
        target: PackTarget::Tenant,
        label_set: LabelSet::empty(),
        summary: summary.to_owned(),
        citations: Vec::new(),
        open_conflicts: Vec::new(),
        built_at: ts(),
        built_from: built_from.clone(),
    })
    .with_scope(scope)
}

/// What a refresh commits: packs put (new or rewritten) and packs deleted, under the packs cause.
async fn refresh(w: &World, puts: &[(PackId, ScopeId, &str)], deletes: &[PackId]) {
    let built_from = w.head().await;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    for (id, scope, summary) in puts {
        tx.put(pack(*id, *scope, summary, &built_from)).unwrap();
    }
    for id in deletes {
        tx.delete_node((*id).into());
    }
    tx.commit_at(
        Cause::System {
            job: "packs".to_owned(),
        },
        "build packs",
        Vec::new(),
        ts(),
    )
    .await
    .unwrap();
}

async fn verdict(w: &World, base: &CommitId, watched: &BTreeSet<NodeId>) -> bool {
    let store = w.store();
    let head = store.resolve(&w.sys(), &Ref::main()).await.unwrap();
    only_adds_unread(&*store, &w.sys(), base, &head, watched)
        .await
        .unwrap()
}

#[test]
fn the_pack_type_is_the_kernels() {
    assert_eq!(PACK_TYPE, Pack::TYPE);
    assert_eq!(PACK_TYPE, "Pack");
}

#[tokio::test]
async fn a_pack_only_commit_between_the_heads_is_harmless() {
    let w = world(DetectConfig::default()).await;
    let scope = w.scope("everyone").await;
    let acme = w.subject("Acme", None).await;
    let claim = w
        .assert(claim(acme, "terms", "net30", "Acme pays net 30."))
        .await;
    let base = w.head().await;
    let watched = BTreeSet::from([NodeId::from(claim)]);
    let (a, b) = (PackId::new(), PackId::new());

    // Built, rebuilt, and one removed again (a pack with no claims left is deleted).
    refresh(&w, &[(a, scope, "one"), (b, scope, "two")], &[]).await;
    assert!(verdict(&w, &base, &watched).await);
    refresh(&w, &[(a, scope, "one, rebuilt")], &[]).await;
    assert!(verdict(&w, &base, &watched).await);
    refresh(&w, &[], &[b]).await;
    assert!(verdict(&w, &base, &watched).await);
    // Several refresh commits in a row stay harmless.
    for n in 0..4 {
        refresh(&w, &[(a, scope, &format!("round {n}"))], &[]).await;
    }
    assert!(verdict(&w, &base, &watched).await);
}

#[tokio::test]
async fn a_commit_that_also_changes_a_claim_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let scope = w.scope("everyone").await;
    let acme = w.subject("Acme", None).await;
    let base = w.head().await;
    let watched = BTreeSet::new();
    let id = PackId::new();

    refresh(&w, &[(id, scope, "one")], &[]).await;
    assert!(verdict(&w, &base, &watched).await);
    // A claim lands after the pack commit: not harmless.
    let _ = w
        .assert(claim(acme, "terms", "net30", "Acme pays net 30."))
        .await;
    assert!(!verdict(&w, &base, &watched).await);

    // One commit that holds a pack and a claim change together is not harmless either.
    let base = w.head().await;
    let built_from = w.head().await;
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.put(pack(id, scope, "two", &built_from)).unwrap();
    let mut other = claim(acme, "terms", "net60", "Acme pays net 60.");
    other.id = ClaimId::new();
    tx.put_node(
        Record::new(other.clone())
            .with_scope(scope)
            .to_node()
            .unwrap(),
    )
    .unwrap();
    tx.commit_at(Cause::Human, "pack and claim", Vec::new(), ts())
        .await
        .unwrap();
    assert!(!verdict(&w, &base, &watched).await);
}

#[tokio::test]
async fn a_pack_commit_that_changes_a_watched_node_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let scope = w.scope("everyone").await;
    let id = PackId::new();
    refresh(&w, &[(id, scope, "one")], &[]).await;
    let base = w.head().await;
    // The pack itself is among the nodes the job watches: it must not change at all.
    let watched = BTreeSet::from([NodeId::from(id)]);
    refresh(&w, &[(id, scope, "two")], &[]).await;
    assert!(!verdict(&w, &base, &watched).await);
}

#[tokio::test]
async fn a_tenant_type_named_like_the_pack_type_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let scope = w.scope("everyone").await;
    let base = w.head().await;
    let watched = BTreeSet::new();
    let id = PackId::new();
    refresh(&w, &[(id, scope, "one")], &[]).await;
    assert!(verdict(&w, &base, &watched).await);

    // The tenant's ontology defines a domain type called "Pack": its nodes are listed by type
    // and read, so a change to a node of that name is never harmless.
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put_node(Node {
        id: NodeId::new(),
        ty: TypeName::new("OntologyType"),
        props: BTreeMap::from([("name".to_owned(), json!(PACK_TYPE))]),
        labels: LabelSet::empty(),
        scopes: BTreeSet::new(),
    })
    .unwrap();
    // The ontology node itself is a change a job reads; start after it.
    tx.commit_at(Cause::Human, "ontology", Vec::new(), ts())
        .await
        .unwrap();
    let base = w.head().await;
    refresh(&w, &[(id, scope, "two")], &[]).await;
    assert!(!verdict(&w, &base, &watched).await);
    // And a deletion of such a node is not harmless either.
    let base = w.head().await;
    refresh(&w, &[], &[id]).await;
    assert!(!verdict(&w, &base, &watched).await);
}

#[tokio::test]
async fn a_node_deleted_that_was_not_a_pack_is_not_harmless() {
    let w = world(DetectConfig::default()).await;
    let acme = w.subject("Acme", None).await;
    let base = w.head().await;
    let mut tx = w.graph.tx(&w.admin_ctx(), &main()).await.unwrap();
    tx.delete_node(acme);
    tx.commit_at(Cause::Human, "delete a subject", Vec::new(), ts())
        .await
        .unwrap();
    assert!(!verdict(&w, &base, &BTreeSet::new()).await);
}

#[tokio::test]
async fn an_edge_from_a_pack_to_a_claim_is_not_harmless() {
    // Packs write no edges. One that reached a claim could be of a type a job reads (supports,
    // derived_from, ...), so the rule lets edges through only between packs and scopes.
    let w = world(DetectConfig::default()).await;
    let scope = w.scope("everyone").await;
    let acme = w.subject("Acme", None).await;
    let claim = w
        .assert(claim(acme, "terms", "net30", "Acme pays net 30."))
        .await;
    let base = w.head().await;
    let id = PackId::new();
    let built_from = w.head().await;
    let mut tx = w.graph.tx(&w.sys(), &main()).await.unwrap();
    tx.put(pack(id, scope, "one", &built_from)).unwrap();
    tx.link("supports", id.into(), claim.into());
    tx.commit_at(
        Cause::System {
            job: "packs".to_owned(),
        },
        "build packs",
        Vec::new(),
        ts(),
    )
    .await
    .unwrap();
    assert!(!verdict(&w, &base, &BTreeSet::new()).await);
}
