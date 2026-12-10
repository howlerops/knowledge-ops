//! Spec 0187: knowledge derived from an erased source is refused at the head the commit is
//! pinned to, and `erase_person` lists again until nothing is left.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{ERASE_PERSON_ROUNDS, Graph, GraphError, TextSearch, source_key_id};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{ChangeSet, Commit, MemoryStore, Ref, StoreError};
use ko_vault::Vault;

const STATEMENT: &str = "Zebulon prefers invoices in quarterly batches ZQX-STATEMENT-7731";

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn authorizer() -> Arc<Authorizer> {
    Arc::new(Authorizer::new(PolicySet::default_policies()))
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

fn claim(subject: NodeId) -> Claim {
    Claim {
        id: ClaimId::new(),
        subject,
        predicate: "prefers".into(),
        object: ClaimObject::Value(serde_json::json!("quarterly")),
        statement: STATEMENT.into(),
        kind: ClaimKind::Fact,
        status: ClaimStatus::Active,
        belief: LogOdds::ZERO,
        confidential: false,
        asserted_at: at(0),
    }
}

struct World {
    graph: Graph,
    env: Env,
    vault: Vault,
}

async fn world() -> World {
    let vault = Vault::in_memory();
    let graph = Graph::new(Arc::new(MemoryStore::new()), authorizer()).with_vault(vault.clone());
    let env = bootstrap_on(&graph).await;
    World { graph, env, vault }
}

impl World {
    async fn save(&self, graph: &Graph) -> SourceId {
        let ctx = self.env.admin_ctx();
        let mut tx = graph.tx(&ctx, &BranchName::main()).await.unwrap();
        let id = tx.add_source(source(self.env.admin)).unwrap();
        tx.commit_at(Cause::Human, "source", Vec::new(), at(1))
            .await
            .unwrap();
        id
    }

    async fn head(&self) -> CommitId {
        self.graph
            .system_store(&self.env.system_ctx())
            .unwrap()
            .resolve(&self.env.system_ctx(), &Ref::main())
            .await
            .unwrap()
    }

    async fn subject(&self) -> NodeId {
        self.env
            .put_doc(&self.env.admin_ctx(), &BranchName::main(), "d", &[], &[])
            .await
    }

    async fn tombstoned(&self, s: SourceId) -> bool {
        let node = self
            .graph
            .system_store(&self.env.system_ctx())
            .unwrap()
            .get_node(&self.env.system_ctx(), &Ref::main(), s.into())
            .await
            .unwrap()
            .unwrap();
        matches!(
            Record::<Source>::from_node(&node).unwrap().value.content,
            SourceContent::Shredded { .. }
        )
    }
}

#[tokio::test]
async fn a_claim_citing_a_source_erased_at_the_head_is_refused() {
    let w = world().await;
    let s = w.save(&w.graph).await;
    let subject = w.subject().await;
    // The writer read the source while it was live and started at that head.
    let mut late = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    late.assert_claim(claim(subject), &[s], None, &[]).unwrap();
    // The erase lands first. The writer's head is stale, but the source is checked before the
    // store is asked to commit, and it is refused as erased.
    w.graph
        .erase_source(&w.env.admin_ctx(), s, at(5))
        .await
        .unwrap();
    let err = late
        .commit_at(Cause::Human, "claim", vec![s], at(6))
        .await
        .unwrap_err();
    assert!(err.is_source_erased(), "{err:?}");
    // Read again at the new head, the write is refused, not committed.
    let before = w.head().await;
    let mut again = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    again.assert_claim(claim(subject), &[s], None, &[]).unwrap();
    let err = again
        .commit_at(Cause::Human, "claim", vec![s], at(7))
        .await
        .unwrap_err();
    assert!(err.is_source_erased(), "{err:?}");
    assert_eq!(w.head().await, before);
}

#[tokio::test]
async fn a_shredded_key_counts_before_the_tombstone_is_written() {
    let w = world().await;
    let s = w.save(&w.graph).await;
    let subject = w.subject().await;
    // An erase has shredded the key and not yet committed its tombstone.
    w.vault
        .shred_at(w.env.tenant, &source_key_id(s), at(5))
        .await
        .unwrap();
    assert!(!w.tombstoned(s).await);
    let mut tx = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    tx.assert_claim(claim(subject), &[s], None, &[]).unwrap();
    let err = tx
        .commit_at(Cause::Human, "claim", vec![s], at(6))
        .await
        .unwrap_err();
    assert!(err.is_source_erased(), "{err:?}");
}

#[tokio::test]
async fn derived_from_alone_and_an_entity_commit_are_refused_too() {
    let w = world().await;
    let s = w.save(&w.graph).await;
    w.graph
        .erase_source(&w.env.admin_ctx(), s, at(5))
        .await
        .unwrap();
    let mut tx = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    tx.put_node(doc("Zebulon", &[], &[])).unwrap();
    let err = tx
        .commit_at(Cause::Human, "entity", vec![s], at(6))
        .await
        .unwrap_err();
    assert!(err.is_source_erased(), "{err:?}");
}

#[tokio::test]
async fn live_sources_and_connector_deletions_still_commit() {
    let w = world().await;
    let live = w.save(&w.graph).await;
    let subject = w.subject().await;
    let mut tx = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    tx.assert_claim(claim(subject), &[live], None, &[]).unwrap();
    tx.commit_at(Cause::Human, "claim", vec![live], at(6))
        .await
        .unwrap();
    // A connector deletion writes its source Shredded: that is an erase, not a derivation.
    let mut tx = w
        .graph
        .tx(&w.env.system_ctx(), &BranchName::main())
        .await
        .unwrap();
    let mut rec = source(w.env.admin);
    rec.value.content = SourceContent::Shredded { at: at(7) };
    let id = rec.value.id;
    tx.put(rec).unwrap();
    tx.commit_at(Cause::Human, "deleted upstream", vec![id], at(7))
        .await
        .unwrap();
    assert!(w.tombstoned(id).await);
}

#[tokio::test]
async fn erased_sources_and_claims_are_listed() {
    let w = world().await;
    let a = w.save(&w.graph).await;
    let b = w.save(&w.graph).await;
    let subject = w.subject().await;
    let mut tx = w
        .graph
        .tx(&w.env.admin_ctx(), &BranchName::main())
        .await
        .unwrap();
    let c = tx.assert_claim(claim(subject), &[a], None, &[]).unwrap();
    tx.commit_at(Cause::Human, "claim", vec![a], at(2))
        .await
        .unwrap();
    let sys = w.env.system_ctx();
    assert!(
        w.graph
            .erased_sources(&sys, &[a, b])
            .await
            .unwrap()
            .is_empty()
    );
    assert!(w.graph.erased_claims(&sys, &[c]).await.unwrap().is_empty());
    w.graph
        .erase_source(&w.env.admin_ctx(), a, at(5))
        .await
        .unwrap();
    assert_eq!(w.graph.erased_sources(&sys, &[a, b, a]).await.unwrap(), [a]);
    assert_eq!(w.graph.erased_claims(&sys, &[c]).await.unwrap(), [c]);
    // A person ctx cannot ask.
    assert!(
        w.graph
            .erased_sources(&w.env.admin_ctx(), &[a])
            .await
            .is_err()
    );
}

/// What the hook does right after each of the first `left` erase commits returns from the
/// store (it is told through the text-search seam, before `erase_source_for` returns).
#[derive(Clone, Copy)]
enum Late {
    /// Save a source authored by the person through a `Tx`, as a request made as them would.
    Tx,
    /// Commit a source of theirs straight on the store: a route the person-erased check does
    /// not guard (the only way left to outrun the rounds).
    Raw,
}

struct SaveDuringErase {
    side: Graph,
    ctx: TenantCtx,
    person: PersonId,
    how: Late,
    left: Mutex<usize>,
    /// Every save the hook tried: the source, or why it was refused.
    tried: Mutex<Vec<Result<SourceId, GraphError>>>,
}

#[async_trait::async_trait]
impl TextSearch for SaveDuringErase {
    async fn search(
        &self,
        _ctx: &TenantCtx,
        _query: &str,
        _types: Option<&[TypeName]>,
        _limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        Ok(Vec::new())
    }

    async fn committed(&self, _ctx: &TenantCtx, commit: &Commit) {
        if !commit.meta.message.starts_with("erase source") {
            return;
        }
        {
            let mut left = self.left.lock().unwrap();
            if *left == 0 {
                return;
            }
            *left -= 1;
        }
        let rec = source(self.person);
        let id = rec.value.id;
        let result = match self.how {
            Late::Tx => {
                let mut tx = self.side.tx(&self.ctx, &BranchName::main()).await.unwrap();
                tx.add_source(rec).unwrap();
                tx.commit_at(Cause::Human, "late save", Vec::new(), at(30))
                    .await
                    .map(|_| id)
            }
            Late::Raw => {
                let sys = self.ctx.with_actor(Actor::System);
                let store = self.side.system_store(&sys).unwrap();
                let mut changes = ChangeSet::new();
                changes.put_node(rec.to_node().unwrap());
                let meta = CommitMeta {
                    actor: Actor::System,
                    cause: Cause::Human,
                    message: "raw late save".to_owned(),
                    derived_from: Vec::new(),
                    at: at(30),
                };
                store
                    .commit(&sys, &BranchName::main(), None, changes, meta)
                    .await
                    .map(|_| id)
                    .map_err(GraphError::from)
            }
        };
        self.tried.lock().unwrap().push(result);
    }
}

async fn racing_world(saves: usize, how: Late) -> (World, Arc<SaveDuringErase>) {
    let vault = Vault::in_memory();
    let store = Arc::new(MemoryStore::new());
    let side = Graph::new(store.clone(), authorizer()).with_vault(vault.clone());
    let env = bootstrap_on(&side).await;
    let hook = Arc::new(SaveDuringErase {
        side,
        ctx: env.admin_ctx(),
        person: env.admin,
        how,
        left: Mutex::new(saves),
        tried: Mutex::new(Vec::new()),
    });
    let graph = Graph::new(store, authorizer())
        .with_vault(vault.clone())
        .with_text_search(hook.clone());
    (World { graph, env, vault }, hook)
}

#[tokio::test]
async fn a_source_the_person_saves_during_the_erase_is_refused() {
    // Before spec 0189 each of these saves landed and the next round erased it.
    let (w, hook) = racing_world(2, Late::Tx).await;
    let first = w.save(&w.graph).await;
    let second = w.save(&w.graph).await;
    let out = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.env.admin, at(10))
        .await
        .unwrap();
    {
        let tried = hook.tried.lock().unwrap();
        assert_eq!(tried.len(), 2);
        for t in tried.iter() {
            let e = t.as_ref().unwrap_err();
            assert!(e.is_person_erased(), "{e:?}");
        }
    }
    assert_eq!(out.sources_erased.len(), 2);
    for s in [first, second] {
        assert!(w.tombstoned(s).await, "{s} survived the erase");
        assert!(out.sources_erased.contains(&s));
    }
    // One commit per source: the marker is not an erasure commit.
    assert_eq!(out.commits.len(), 2);
    let again = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.env.admin, at(11))
        .await
        .unwrap();
    assert!(again.sources_erased.is_empty());
    assert_eq!(again.already_erased, 2);
}

#[tokio::test]
async fn a_person_who_never_stops_saving_no_longer_hits_the_round_bound() {
    // A save after every erase commit, for ever. Each is refused, so the rounds end.
    let (w, hook) = racing_world(usize::MAX, Late::Tx).await;
    for _ in 0..3 {
        w.save(&w.graph).await;
    }
    let out = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.env.admin, at(10))
        .await
        .unwrap();
    assert_eq!(out.sources_erased.len(), 3);
    let tried = hook.tried.lock().unwrap();
    assert_eq!(tried.len(), 3);
    assert!(
        tried
            .iter()
            .all(|t| t.as_ref().unwrap_err().is_person_erased())
    );
}

#[tokio::test]
async fn a_source_that_bypasses_the_check_still_gets_the_bounded_error() {
    // A raw store commit is not a `Tx`: nothing refuses it, so the rounds can still run out.
    // That is what the bound is left for; the repeat finishes.
    let (w, hook) = racing_world(usize::MAX, Late::Raw).await;
    w.save(&w.graph).await;
    let err = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.env.admin, at(10))
        .await
        .unwrap_err();
    assert!(
        matches!(err, GraphError::Store(StoreError::HeadMoved { .. })),
        "{err:?}"
    );
    let saved: Vec<SourceId> = hook
        .tried
        .lock()
        .unwrap()
        .iter()
        .map(|t| *t.as_ref().unwrap())
        .collect();
    assert_eq!(saved.len(), ERASE_PERSON_ROUNDS);
    let (last, earlier) = saved.split_last().unwrap();
    for s in earlier {
        assert!(w.tombstoned(*s).await);
    }
    assert!(!w.tombstoned(*last).await);
    *hook.left.lock().unwrap() = 0;
    let out = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.env.admin, at(11))
        .await
        .unwrap();
    assert_eq!(out.sources_erased, [*last]);
    for s in saved {
        assert!(w.tombstoned(s).await);
    }
}
