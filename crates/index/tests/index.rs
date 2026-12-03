#![allow(clippy::unwrap_used)]

use std::collections::BTreeMap;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_index::{EmbeddingIndex, IndexError, Indexer, MemoryIndex, rrf};
use ko_kernel::*;
use ko_models::{Embedder, HashEmbedder};
use ko_store::{ChangeSet, Commit, MemoryStore, Store};
use serde_json::json;

fn ts() -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000, 0).unwrap()
}

fn meta() -> CommitMeta {
    CommitMeta {
        actor: Actor::System,
        cause: Cause::Human,
        message: "m".into(),
        derived_from: vec![],
        at: ts(),
    }
}

fn sys(tenant: TenantId) -> TenantCtx {
    TenantCtx::new(tenant, Region::new("us-east"), Actor::System)
}

fn claim(id: ClaimId, statement: &str, status: ClaimStatus) -> Record<Claim> {
    Record::new(Claim {
        id,
        subject: NodeId::new(),
        predicate: "p".into(),
        object: ClaimObject::Value(json!(1)),
        statement: statement.into(),
        kind: ClaimKind::Fact,
        status,
        belief: LogOdds::from_probability(0.9),
        confidential: false,
        asserted_at: ts(),
    })
}

fn node(ty: &str, props: &[(&str, &str)]) -> Node {
    Node {
        id: NodeId::new(),
        ty: TypeName::new(ty),
        props: props
            .iter()
            .map(|(k, v)| ((*k).to_owned(), json!(v)))
            .collect::<BTreeMap<_, _>>(),
        labels: LabelSet::empty(),
        scopes: Default::default(),
    }
}

struct Fixture {
    tenant: TenantId,
    ctx: TenantCtx,
    store: Arc<MemoryStore>,
    index: Arc<MemoryIndex>,
    indexer: Indexer,
}

async fn fixture() -> Fixture {
    let tenant = TenantId::new();
    let ctx = sys(tenant);
    let store = Arc::new(MemoryStore::new());
    store.create_graph(&ctx, meta()).await.unwrap();
    let index = Arc::new(MemoryIndex::new());
    let indexer = Indexer::new(
        store.clone(),
        Arc::new(HashEmbedder::new(64)),
        index.clone(),
    );
    Fixture {
        tenant,
        ctx,
        store,
        index,
        indexer,
    }
}

impl Fixture {
    async fn commit(&self, changes: ChangeSet) -> Commit {
        self.store
            .commit(&self.ctx, &BranchName::main(), None, changes, meta())
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn tenants_are_isolated() {
    let index = MemoryIndex::new();
    let (a, b) = (TenantId::new(), TenantId::new());
    let id = NodeId::new();
    index.upsert(a, vec![(id, vec![1.0, 0.0])]).await.unwrap();
    assert_eq!(index.len(a).await.unwrap(), 1);
    assert_eq!(index.len(b).await.unwrap(), 0);
    assert!(index.nearest(b, &[1.0, 0.0], 5).await.unwrap().is_empty());
    assert_eq!(index.nearest(a, &[1.0, 0.0], 5).await.unwrap()[0].0, id);
    // Removing under the other tenant touches nothing.
    index.remove(b, &[id]).await.unwrap();
    assert_eq!(index.len(a).await.unwrap(), 1);
    index.remove(a, &[id]).await.unwrap();
    assert_eq!(index.len(a).await.unwrap(), 0);
}

#[tokio::test]
async fn nearest_orders_by_cosine_then_id_and_limits() {
    let index = MemoryIndex::new();
    let t = TenantId::new();
    let (x, y, z) = (NodeId::new(), NodeId::new(), NodeId::new());
    index
        .upsert(
            t,
            vec![
                (x, vec![1.0, 0.0]),
                (y, vec![1.0, 1.0]),
                (z, vec![0.0, 1.0]),
            ],
        )
        .await
        .unwrap();
    let hits = index.nearest(t, &[1.0, 0.1], 2).await.unwrap();
    assert_eq!(hits.len(), 2);
    assert_eq!(hits[0].0, x);
    assert_eq!(hits[1].0, y);
    assert!(hits[0].1 > hits[1].1);
    // Upsert replaces.
    index.upsert(t, vec![(x, vec![0.0, 1.0])]).await.unwrap();
    assert_eq!(index.len(t).await.unwrap(), 3);
    assert_ne!(index.nearest(t, &[1.0, 0.0], 1).await.unwrap()[0].0, x);
    // Equal scores: lower id first.
    let t2 = TenantId::new();
    let (p, q) = (NodeId::new(), NodeId::new());
    index
        .upsert(t2, vec![(q, vec![1.0]), (p, vec![1.0])])
        .await
        .unwrap();
    let hits = index.nearest(t2, &[1.0], 2).await.unwrap();
    assert_eq!(hits[0].0, p.min(q));
}

#[tokio::test]
async fn apply_adds_updates_and_removes() {
    let f = fixture().await;
    let cid = ClaimId::new();
    let mut cs = ChangeSet::new();
    cs.put_record(&claim(
        cid,
        "deliveries often arrive late",
        ClaimStatus::Active,
    ))
    .unwrap();
    let customer = node("Customer", &[("name", "Acme"), ("region", "EMEA")]);
    let customer_id = customer.id;
    cs.put_node(customer);
    // Never indexed: a source-like kernel type, a conversation node, a node with no text.
    cs.put_node(node("Source", &[("name", "a document")]));
    cs.put_node(node("Turn", &[("name", "hello there")]));
    cs.put_node(node("Memory", &[("text", "likes tea")]));
    cs.put_node(node("Widget", &[]));
    let commit = f.commit(cs).await;
    let n = f.indexer.apply(&f.ctx, &commit).await.unwrap();
    assert_eq!(n, 2);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 2);

    // Update: same id, new statement, new vector.
    let e = HashEmbedder::new(64);
    let q = e
        .embed(&["shipments arrive early".to_owned()])
        .await
        .unwrap();
    let before = f.index.nearest(f.tenant, &q[0], 5).await.unwrap();
    let mut cs = ChangeSet::new();
    cs.put_record(&claim(cid, "shipments arrive early", ClaimStatus::Active))
        .unwrap();
    let commit = f.commit(cs).await;
    assert_eq!(f.indexer.apply(&f.ctx, &commit).await.unwrap(), 1);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 2);
    let after = f.index.nearest(f.tenant, &q[0], 5).await.unwrap();
    let score = |hits: &[(NodeId, f32)]| hits.iter().find(|h| h.0 == cid.into()).unwrap().1;
    assert!(score(&after) > score(&before));

    // Delete the entity.
    let mut cs = ChangeSet::new();
    cs.delete_node(customer_id);
    let commit = f.commit(cs).await;
    assert_eq!(f.indexer.apply(&f.ctx, &commit).await.unwrap(), 0);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 1);
}

#[tokio::test]
async fn retracted_and_superseded_claims_leave_the_index() {
    let f = fixture().await;
    let (a, b) = (ClaimId::new(), ClaimId::new());
    let mut cs = ChangeSet::new();
    cs.put_record(&claim(a, "alpha statement", ClaimStatus::Active))
        .unwrap();
    cs.put_record(&claim(b, "beta statement", ClaimStatus::Active))
        .unwrap();
    let commit = f.commit(cs).await;
    f.indexer.apply(&f.ctx, &commit).await.unwrap();
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 2);

    let mut cs = ChangeSet::new();
    cs.put_record(&claim(a, "alpha statement", ClaimStatus::Retracted))
        .unwrap();
    cs.put_record(&claim(b, "beta statement", ClaimStatus::Superseded))
        .unwrap();
    let commit = f.commit(cs).await;
    assert_eq!(f.indexer.apply(&f.ctx, &commit).await.unwrap(), 0);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 0);
}

#[tokio::test]
async fn apply_and_rebuild_need_a_system_ctx() {
    let f = fixture().await;
    let person = TenantCtx::new(
        f.tenant,
        Region::new("us-east"),
        Actor::Person(PersonId::new()),
    );
    let commit = f
        .commit({
            let mut cs = ChangeSet::new();
            cs.put_node(node("Customer", &[("name", "Acme")]));
            cs
        })
        .await;
    assert!(matches!(
        f.indexer.apply(&person, &commit).await,
        Err(IndexError::NotSystem)
    ));
    assert!(matches!(
        f.indexer.rebuild(&person).await,
        Err(IndexError::NotSystem)
    ));
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 0);
}

#[tokio::test]
async fn rebuild_matches_incremental_and_drops_stale_entries() {
    let f = fixture().await;
    let (a, b) = (ClaimId::new(), ClaimId::new());
    let mut cs = ChangeSet::new();
    cs.put_record(&claim(a, "alpha statement", ClaimStatus::Active))
        .unwrap();
    cs.put_record(&claim(b, "beta statement", ClaimStatus::Active))
        .unwrap();
    cs.put_node(node("Customer", &[("name", "Acme")]));
    f.commit(cs).await;
    let mut cs = ChangeSet::new();
    cs.put_record(&claim(b, "beta statement", ClaimStatus::Retracted))
        .unwrap();
    f.commit(cs).await;
    // A stale entry the graph knows nothing about.
    let ghost = NodeId::new();
    f.index
        .upsert(f.tenant, vec![(ghost, vec![1.0; 64])])
        .await
        .unwrap();
    // Rebuild embeds a and the customer; b is retracted. The ghost is not in any commit, so
    // rebuild leaves it (it only re-reads what the ledger touched).
    assert_eq!(f.indexer.rebuild(&f.ctx).await.unwrap(), 2);
    let hits = f.index.nearest(f.tenant, &[1.0; 64], 10).await.unwrap();
    let ids: Vec<NodeId> = hits.iter().map(|h| h.0).collect();
    assert!(ids.contains(&a.into()));
    assert!(!ids.contains(&b.into()));
}

#[test]
fn rrf_properties() {
    let ids: Vec<NodeId> = (0..4).map(|_| NodeId::new()).collect();
    let (a, b, c, d) = (ids[0], ids[1], ids[2], ids[3]);
    // Empty in, empty out.
    assert!(rrf(&[], 10).is_empty());
    assert!(rrf(&[vec![a]], 0).is_empty());
    // One list keeps its order.
    let one = rrf(&[vec![a, b, c]], 10);
    assert_eq!(one.iter().map(|x| x.0).collect::<Vec<_>>(), vec![a, b, c]);
    assert!((one[0].1 - 1.0 / 61.0).abs() < 1e-6);
    // An id in both lists beats ids in one.
    let fused = rrf(&[vec![a, b], vec![c, b]], 10);
    assert_eq!(fused[0].0, b);
    // Limit applies after sorting.
    assert_eq!(rrf(&[vec![a, b, c, d]], 2).len(), 2);
    // A repeat within a list counts once.
    let rep = rrf(&[vec![a, a, a]], 10);
    assert_eq!(rep.len(), 1);
    assert!((rep[0].1 - 1.0 / 61.0).abs() < 1e-6);
    // Ties break by id, whatever the list order.
    let t1 = rrf(&[vec![a], vec![b]], 10);
    let t2 = rrf(&[vec![b], vec![a]], 10);
    let expect = a.min(b);
    assert_eq!(t1[0].0, expect);
    assert_eq!(t2[0].0, expect);
    // Deterministic.
    assert_eq!(
        rrf(&[vec![a, b], vec![c, d]], 10),
        rrf(&[vec![a, b], vec![c, d]], 10)
    );
}

#[tokio::test]
async fn forget_removes_vectors_for_system_only_and_is_idempotent() {
    let f = fixture().await;
    let (a, b) = (ClaimId::new(), ClaimId::new());
    let mut ch = ChangeSet::new();
    ch.put_record(&claim(
        a,
        "quarterly invoices for Zebulon",
        ClaimStatus::Active,
    ))
    .unwrap();
    ch.put_record(&claim(b, "the Berlin office", ClaimStatus::Active))
        .unwrap();
    let c = f.commit(ch).await;
    assert_eq!(f.indexer.apply(&f.ctx, &c).await.unwrap(), 2);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 2);

    // Not a system context: refused, nothing removed.
    let person = TenantCtx::new(
        f.tenant,
        Region::new("us-east"),
        Actor::Person(PersonId::new()),
    );
    assert!(matches!(
        f.indexer.forget(&person, &[a.into()]).await,
        Err(IndexError::NotSystem)
    ));
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 2);

    // Forgotten whatever the graph still says (the claim is Active here).
    assert_eq!(f.indexer.forget(&f.ctx, &[a.into()]).await.unwrap(), 1);
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 1);
    let ids: Vec<NodeId> = f
        .index
        .nearest(f.tenant, &vec![1.0; 64], 10)
        .await
        .unwrap()
        .into_iter()
        .map(|(id, _)| id)
        .collect();
    assert_eq!(ids, vec![NodeId::from(b)]);
    // Idempotent, and an empty list does nothing.
    f.indexer.forget(&f.ctx, &[a.into()]).await.unwrap();
    f.indexer.forget(&f.ctx, &[]).await.unwrap();
    assert_eq!(f.index.len(f.tenant).await.unwrap(), 1);
    // Another tenant's index is untouched.
    let other = TenantId::new();
    f.index
        .upsert(other, vec![(a.into(), vec![1.0; 64])])
        .await
        .unwrap();
    f.indexer.forget(&f.ctx, &[a.into()]).await.unwrap();
    assert_eq!(f.index.len(other).await.unwrap(), 1);
}
