//! A `MemoryStore` that logs every read as text (the call and what it asked for). Same wrapper as
//! `tenant_size.rs`, shared by the spec 0156 tests.
#![allow(clippy::unwrap_used, dead_code)]

use std::collections::VecDeque;
use std::sync::Mutex;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_kernel::*;
use ko_store::{
    BranchInfo, ChangeSet, Commit, Diff, MemoryStore, MergeOutcome, MergeResolution, Purge, Purged,
    Ref, SearchHit, Store, StoreError,
};

/// Another writer, run just before a pack commit is attempted (spec 0170).
pub type Racer = Box<dyn FnOnce() -> futures::future::BoxFuture<'static, ()> + Send>;

#[derive(Default)]
pub struct Logging {
    pub inner: MemoryStore,
    pub log: Mutex<Vec<String>>,
    /// One racer is run before each commit whose message names packs, in order: the commit
    /// then finds the head moved, as when a writer lands between a refresh's plan and commit.
    pub racers: Mutex<VecDeque<Racer>>,
    /// Pack commits tried (the races that were run, and the one that landed).
    pub pack_commits: Mutex<usize>,
}

impl Logging {
    pub fn note(&self, s: String) {
        self.log.lock().unwrap().push(s);
    }
    pub fn take(&self) -> Vec<String> {
        std::mem::take(&mut *self.log.lock().unwrap())
    }
}

#[async_trait]
impl Store for Logging {
    async fn create_graph(&self, c: &TenantCtx, m: CommitMeta) -> Result<Commit, StoreError> {
        self.inner.create_graph(c, m).await
    }
    async fn graph_exists(&self, c: &TenantCtx) -> Result<bool, StoreError> {
        self.inner.graph_exists(c).await
    }
    async fn branches(&self, c: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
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
        if m.message.contains("packs") {
            *self.pack_commits.lock().unwrap() += 1;
            let racer = self.racers.lock().unwrap().pop_front();
            if let Some(racer) = racer {
                racer().await;
            }
        }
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
        self.note("get_node".into());
        self.inner.get_node(c, at, id).await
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
        self.note(format!("nodes_by_type {}", ty.as_str()));
        self.inner.nodes_by_type(c, at, ty).await
    }
    async fn nodes_by_prop(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!("nodes_by_prop {} {key}", ty.as_str()));
        self.inner.nodes_by_prop(c, at, ty, key, value).await
    }
    async fn nodes_by_prop_path(
        &self,
        c: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.note(format!(
            "nodes_by_prop_path {} {}",
            ty.as_str(),
            path.join(".")
        ));
        self.inner.nodes_by_prop_path(c, at, ty, path, value).await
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
