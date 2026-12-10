//! Spec 0189: `erase_person` marks the person erased, in its own commit before it erases
//! anything, and a commit that adds a source authored by them is refused.

#![allow(clippy::unwrap_used)]

mod common;

use std::sync::Arc;

use chrono::{DateTime, Utc};
use common::*;
use ko_graph::{Graph, GraphError};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{MemoryStore, Ref, StoreError};
use ko_vault::Vault;

fn at(secs: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(1_700_000_000 + secs, 0).unwrap()
}

fn source(author: Option<PersonId>) -> Record<Source> {
    Record::new(Source {
        id: SourceId::new(),
        kind: SourceKind::Message,
        uri: None,
        content: SourceContent::Inline {
            text: "plain text".to_owned(),
            language: "en".to_owned(),
        },
        author,
        captured_at: at(0),
    })
}

struct World {
    graph: Graph,
    env: Env,
    mia: PersonId,
}

async fn world() -> World {
    let graph = Graph::new(
        Arc::new(MemoryStore::new()),
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_vault(Vault::in_memory());
    let env = bootstrap_on(&graph).await;
    let mia = env.add("Mia", None, &["member"]).await;
    World { graph, env, mia }
}

impl World {
    async fn save_as(
        &self,
        ctx: &TenantCtx,
        author: Option<PersonId>,
    ) -> Result<SourceId, GraphError> {
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await?;
        let id = tx.add_source(source(author))?;
        tx.commit_at(Cause::Human, "save", Vec::new(), at(1))
            .await?;
        Ok(id)
    }

    async fn head(&self) -> CommitId {
        let sys = self.env.system_ctx();
        self.graph
            .system_store(&sys)
            .unwrap()
            .resolve(&sys, &Ref::main())
            .await
            .unwrap()
    }

    async fn marked(&self, p: PersonId) -> bool {
        self.graph
            .is_person_erased(&self.env.system_ctx(), p)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn the_marker_is_its_own_commit_before_the_first_erase_and_a_save_is_refused_after() {
    let w = world().await;
    let kept = w.save_as(&w.env.ctx(w.mia), Some(w.mia)).await.unwrap();
    assert!(!w.marked(w.mia).await);
    let out = w
        .graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(5))
        .await
        .unwrap();
    assert_eq!(out.sources_erased, [kept]);
    assert!(w.marked(w.mia).await);
    // Log: the marker commit comes before the erase commit.
    let sys = w.env.system_ctx();
    let store = w.graph.system_store(&sys).unwrap();
    let log = store.log(&sys, &Ref::main(), 4).await.unwrap();
    assert!(
        log[0].meta.message.starts_with("erase source"),
        "{:?}",
        log[0].meta.message
    );
    assert!(
        log[1].meta.message.starts_with("person erased"),
        "{:?}",
        log[1].meta.message
    );
    // As the person, for the person, or as anyone for the person: refused, nothing stored.
    let before = w.head().await;
    for ctx in [w.env.ctx(w.mia), w.env.admin_ctx(), w.env.system_ctx()] {
        let err = w.save_as(&ctx, Some(w.mia)).await.unwrap_err();
        assert!(err.is_person_erased(), "{err:?}");
    }
    assert_eq!(w.head().await, before);
    // Other people and sources with no author are not affected.
    w.save_as(&w.env.admin_ctx(), Some(w.env.admin))
        .await
        .unwrap();
    w.save_as(&w.env.ctx(w.mia), None).await.unwrap();
    // The marker is internal: no person reads it.
    let view = w
        .graph
        .view(&w.env.admin_ctx(), &Ref::main())
        .await
        .unwrap();
    assert!(
        view.node(Graph::person_marker_id(w.mia))
            .await
            .unwrap()
            .is_none()
    );
}

#[tokio::test]
async fn a_person_with_nothing_saved_is_still_marked_and_who_may_mark_is_checked() {
    let w = world().await;
    let bob = w.env.add("Bob", None, &["member"]).await;
    // A member cannot erase another person, and nothing is marked.
    let err = w
        .graph
        .erase_person(&w.env.ctx(bob), w.mia, at(5))
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::Policy(_)), "{err:?}");
    assert!(!w.marked(w.mia).await);
    // A person may erase themselves.
    let out = w
        .graph
        .erase_person(&w.env.ctx(bob), bob, at(6))
        .await
        .unwrap();
    assert!(out.sources_erased.is_empty());
    assert!(w.marked(bob).await);
    // An admin marks a person who has saved nothing.
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(7))
        .await
        .unwrap();
    assert!(w.marked(w.mia).await);
    // A repeat writes no second marker.
    let head = w.head().await;
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(8))
        .await
        .unwrap();
    assert_eq!(w.head().await, head);
}

#[tokio::test]
async fn a_save_started_before_the_marker_loses_the_head_race_then_is_refused() {
    let w = world().await;
    // The request read the head, built its source, and was slow.
    let ctx = w.env.ctx(w.mia);
    let mut late = w.graph.tx(&ctx, &BranchName::main()).await.unwrap();
    late.add_source(source(Some(w.mia))).unwrap();
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(5))
        .await
        .unwrap();
    // Its check, at its own head, does not see the marker; the commit pinned to that head
    // cannot land, because the marker moved the head.
    let err = late
        .commit_at(Cause::Human, "late", Vec::new(), at(6))
        .await
        .unwrap_err();
    assert!(
        matches!(err, GraphError::Store(StoreError::HeadMoved { .. })),
        "{err:?}"
    );
    // The retry reads again and is refused.
    let err = w.save_as(&ctx, Some(w.mia)).await.unwrap_err();
    assert!(err.is_person_erased(), "{err:?}");
}

#[tokio::test]
async fn a_branch_write_reads_the_marker_at_the_head_of_main() {
    let w = world().await;
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(5))
        .await
        .unwrap();
    let branch = BranchName::new("proposal/x").unwrap();
    w.graph
        .create_branch(&w.env.admin_ctx(), &branch, &Ref::main())
        .await
        .unwrap();
    let mut tx = w.graph.tx(&w.env.admin_ctx(), &branch).await.unwrap();
    tx.add_source(source(Some(w.mia))).unwrap();
    let err = tx
        .commit_at(Cause::Human, "proposal", Vec::new(), at(6))
        .await
        .unwrap_err();
    assert!(err.is_person_erased(), "{err:?}");
}

#[tokio::test]
async fn a_tombstone_for_an_erased_persons_source_still_commits() {
    // A connector deletion writes a source Shredded; that is an erase, never a save.
    let w = world().await;
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(5))
        .await
        .unwrap();
    let mut rec = source(Some(w.mia));
    rec.value.content = SourceContent::Shredded { at: at(6) };
    let mut tx = w
        .graph
        .tx(&w.env.system_ctx(), &BranchName::main())
        .await
        .unwrap();
    tx.put(rec).unwrap();
    tx.commit_at(Cause::Human, "deleted upstream", Vec::new(), at(6))
        .await
        .unwrap();
}

#[tokio::test]
async fn restore_lifts_the_marker_and_brings_nothing_back() {
    let w = world().await;
    let kept = w.save_as(&w.env.ctx(w.mia), Some(w.mia)).await.unwrap();
    w.graph
        .erase_person(&w.env.admin_ctx(), w.mia, at(5))
        .await
        .unwrap();
    // Only the system restores.
    let err = w
        .graph
        .restore_person(&w.env.admin_ctx(), w.mia, at(6))
        .await
        .unwrap_err();
    assert!(matches!(err, GraphError::NotSystem), "{err:?}");
    assert!(w.marked(w.mia).await);
    assert!(
        w.graph
            .restore_person(&w.env.system_ctx(), w.mia, at(7))
            .await
            .unwrap()
    );
    assert!(!w.marked(w.mia).await);
    assert!(
        !w.graph
            .restore_person(&w.env.system_ctx(), w.mia, at(8))
            .await
            .unwrap()
    );
    w.save_as(&w.env.ctx(w.mia), Some(w.mia)).await.unwrap();
    // The old source stays erased.
    let opened = w
        .graph
        .open_source(&w.env.system_ctx(), &Ref::main(), kept)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        opened.value.content,
        SourceContent::Shredded { .. }
    ));
}
