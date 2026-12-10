#![allow(clippy::unwrap_used)]

//! The text search seam (spec 0143): `View::search` through a `TextSearch` at the head of
//! `main`, and the store's search everywhere else.

mod common;

use std::sync::Arc;
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::*;
use ko_graph::{Graph, GraphError, ROLE_MEMBER, TextSearch};
use ko_kernel::*;
use ko_policy::{Authorizer, PolicySet};
use ko_store::{Commit, MemoryStore, Ref, Store};

/// A seam over the store's own search, plus extra ids it was told to return.
struct Fake {
    store: Arc<dyn Store>,
    extra: Mutex<Vec<NodeId>>,
    searches: AtomicUsize,
    commits: Mutex<Vec<CommitId>>,
}

#[async_trait]
impl TextSearch for Fake {
    async fn search(
        &self,
        ctx: &TenantCtx,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        self.searches.fetch_add(1, Ordering::SeqCst);
        let at = Ref::Commit(self.store.resolve(ctx, &Ref::main()).await?);
        let mut out: Vec<(NodeId, f32)> = self
            .store
            .search_text(ctx, &at, query, types, limit)
            .await?
            .into_iter()
            .map(|h| (h.node, h.score))
            .collect();
        out.extend(self.extra.lock().unwrap().iter().map(|id| (*id, 0.0)));
        out.truncate(limit);
        Ok(out)
    }

    async fn committed(&self, _: &TenantCtx, commit: &Commit) {
        self.commits.lock().unwrap().push(commit.id.clone());
    }
}

async fn with_seam() -> (Env, Arc<Fake>) {
    let store: Arc<dyn Store> = Arc::new(MemoryStore::new());
    let fake = Arc::new(Fake {
        store: store.clone(),
        extra: Mutex::default(),
        searches: AtomicUsize::new(0),
        commits: Mutex::default(),
    });
    let graph = Graph::new(
        store,
        Arc::new(Authorizer::new(PolicySet::default_policies())),
    )
    .with_text_search(fake.clone());
    (bootstrap_on(&graph).await, fake)
}

fn titles(hits: &[(ko_policy::Authorized<Node>, f32)]) -> Vec<String> {
    let mut t: Vec<String> = hits
        .iter()
        .map(|(n, _)| n.props["title"].as_str().unwrap().to_owned())
        .collect();
    t.sort();
    t
}

#[tokio::test]
async fn search_through_the_seam_keeps_the_permission_check() {
    let (e, fake) = with_seam().await;
    let main = BranchName::main();
    e.put_doc(&e.admin_ctx(), &main, "zebra open", &[], &[])
        .await;
    e.put_doc(
        &e.admin_ctx(),
        &main,
        "zebra secret",
        &["confidential"],
        &[],
    )
    .await;
    let member = e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;

    let mv = e.graph.view(&e.ctx(member), &main_ref()).await.unwrap();
    let hits = mv.search("zebra", None, 10).await.unwrap();
    assert_eq!(titles(&hits), vec!["zebra open"]);
    assert!(fake.searches.load(Ordering::SeqCst) >= 1);

    let av = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    let hits = av.search("zebra", None, 10).await.unwrap();
    assert_eq!(titles(&hits), vec!["zebra open", "zebra secret"]);
}

#[tokio::test]
async fn a_candidate_missing_at_the_view_is_dropped() {
    let (e, fake) = with_seam().await;
    e.put_doc(&e.admin_ctx(), &BranchName::main(), "zebra", &[], &[])
        .await;
    *fake.extra.lock().unwrap() = vec![NodeId::new()];
    let v = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(
        titles(&v.search("zebra", None, 10).await.unwrap()),
        ["zebra"]
    );
}

#[tokio::test]
async fn a_branch_or_an_old_commit_uses_the_store() {
    let (e, fake) = with_seam().await;
    let main = BranchName::main();
    e.put_doc(&e.admin_ctx(), &main, "zebra old", &[], &[])
        .await;
    let old = e
        .graph
        .view(&e.admin_ctx(), &main_ref())
        .await
        .unwrap()
        .commit()
        .clone();
    let branch = BranchName::new("review").unwrap();
    e.graph
        .create_branch(&e.admin_ctx(), &branch, &main_ref())
        .await
        .unwrap();
    e.put_doc(&e.admin_ctx(), &branch, "zebra on branch", &[], &[])
        .await;
    e.put_doc(&e.admin_ctx(), &main, "zebra new", &[], &[])
        .await;
    fake.searches.store(0, Ordering::SeqCst);

    let bv = e
        .graph
        .view(&e.admin_ctx(), &Ref::Branch(branch))
        .await
        .unwrap();
    assert_eq!(
        titles(&bv.search("zebra", None, 10).await.unwrap()),
        ["zebra old", "zebra on branch"]
    );
    let ov = e
        .graph
        .view(&e.admin_ctx(), &Ref::Commit(old))
        .await
        .unwrap();
    assert_eq!(
        titles(&ov.search("zebra", None, 10).await.unwrap()),
        ["zebra old"]
    );
    assert_eq!(fake.searches.load(Ordering::SeqCst), 0);

    let mv = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(mv.search("zebra", None, 10).await.unwrap().len(), 2);
    assert_eq!(fake.searches.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn a_graph_without_a_seam_searches_the_store() {
    let e = env().await;
    e.put_doc(&e.admin_ctx(), &BranchName::main(), "zebra", &[], &[])
        .await;
    let v = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    assert_eq!(v.search("zebra", None, 10).await.unwrap().len(), 1);
}

#[tokio::test]
async fn commits_to_main_are_announced_and_others_are_not() {
    let (e, fake) = with_seam().await;
    let announced = || fake.commits.lock().unwrap().clone();
    let before = announced().len();

    // A transaction on main.
    e.put_doc(&e.admin_ctx(), &BranchName::main(), "one", &[], &[])
        .await;
    assert_eq!(announced().len(), before + 1);
    // A transaction on another branch.
    let branch = BranchName::new("review").unwrap();
    e.graph
        .create_branch(&e.admin_ctx(), &branch, &main_ref())
        .await
        .unwrap();
    e.put_doc(&e.admin_ctx(), &branch, "two", &[], &[]).await;
    assert_eq!(announced().len(), before + 1);
    // add_person commits to main.
    e.add("Mia", Some(e.admin), &[ROLE_MEMBER]).await;
    assert_eq!(announced().len(), before + 2);
    // Announced before the call returned: the last one is the head.
    let head = e
        .graph
        .view(&e.admin_ctx(), &main_ref())
        .await
        .unwrap()
        .commit()
        .clone();
    assert_eq!(announced().last(), Some(&head));
}

/// Under constant writes a view is almost never at the head of `main`. It still asks the
/// index (falling back to the store's search then would bring back the cost the index
/// removes); what was written after the view opened is a candidate that the view's own
/// commit does not hold, so it is dropped.
#[tokio::test]
async fn a_view_of_main_uses_the_index_after_main_has_moved() {
    let (e, fake) = with_seam().await;
    let main = BranchName::main();
    e.put_doc(&e.admin_ctx(), &main, "zebra first", &[], &[])
        .await;
    let view = e.graph.view(&e.admin_ctx(), &main_ref()).await.unwrap();
    e.put_doc(&e.admin_ctx(), &main, "zebra later", &[], &[])
        .await;
    fake.searches.store(0, Ordering::SeqCst);

    assert_eq!(
        titles(&view.search("zebra", None, 10).await.unwrap()),
        ["zebra first"]
    );
    assert!(fake.searches.load(Ordering::SeqCst) >= 1);
}
