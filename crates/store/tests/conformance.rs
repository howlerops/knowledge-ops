//! Runs the conformance kit against `MemoryStore`; every case must pass.
#![cfg(feature = "testkit")]

use std::sync::Arc;

use ko_store::testkit::{MakeStore, cases, run_all};
use ko_store::{MemoryStore, Store};

fn make() -> MakeStore {
    Arc::new(|| Box::pin(async { Arc::new(MemoryStore::new()) as Arc<dyn Store> }))
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_store_passes_every_case() {
    let results = run_all(make()).await;
    assert_eq!(results.len(), cases().len());
    let failures: Vec<String> = results
        .iter()
        .filter_map(|(name, r)| r.as_ref().err().map(|e| format!("{name}: {e}")))
        .collect();
    assert!(
        failures.is_empty(),
        "failing cases:\n{}",
        failures.join("\n")
    );
}

/// A store that delegates to `MemoryStore` but is deliberately wrong in four ways, to show the
/// kit has teeth: it must flag exactly the cases that cover those rules.
mod broken {
    use super::*;
    use chrono::{DateTime, Utc};
    use ko_kernel::{
        BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TypeName,
    };
    use ko_store::{
        BranchInfo, ChangeSet, Commit, Diff, MergeOutcome, MergeResolution, Ref, SearchHit,
        StoreError,
    };

    pub struct Broken(pub MemoryStore);

    #[async_trait::async_trait]
    impl Store for Broken {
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
        // Wrong: ignores `expected_head`.
        async fn commit(
            &self,
            c: &TenantCtx,
            b: &BranchName,
            _expected: Option<&CommitId>,
            cs: ChangeSet,
            m: CommitMeta,
        ) -> Result<Commit, StoreError> {
            self.0.commit(c, b, None, cs, m).await
        }
        // Wrong: a merge never reports conflicts, it just fast-forwards.
        async fn merge(
            &self,
            c: &TenantCtx,
            s: &BranchName,
            t: &BranchName,
            r: &[MergeResolution],
            m: CommitMeta,
        ) -> Result<MergeOutcome, StoreError> {
            match self.0.merge(c, s, t, r, m).await? {
                MergeOutcome::Conflicts(_) => Ok(MergeOutcome::UpToDate),
                other => Ok(other),
            }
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
        // Wrong: always empty.
        async fn diff(&self, _c: &TenantCtx, _f: &Ref, _t: &Ref) -> Result<Diff, StoreError> {
            Ok(Diff::default())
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
        // Wrong: ignores the type filter.
        async fn search_text(
            &self,
            c: &TenantCtx,
            at: &Ref,
            q: &str,
            _types: Option<&[TypeName]>,
            l: usize,
        ) -> Result<Vec<SearchHit>, StoreError> {
            self.0.search_text(c, at, q, None, l).await
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn kit_flags_a_deliberately_broken_store() {
    let make: MakeStore = Arc::new(|| {
        Box::pin(async { Arc::new(broken::Broken(MemoryStore::new())) as Arc<dyn Store> })
    });
    let results = run_all(make).await;
    // A backend without purge support is a declared gap: the cases fail and say so.
    for case in [
        "purge_history_rewrites_old_versions",
        "purge_history_remove_leaves_tombstones",
    ] {
        let result = results.iter().find(|(n, _)| *n == case).map(|(_, r)| r);
        assert!(
            matches!(result, Some(Err(e)) if e.starts_with("declared gap")),
            "{case} must report a declared gap, got {result:?}"
        );
    }
    let failed: Vec<&str> = results
        .into_iter()
        .filter(|(_, r)| r.is_err())
        .map(|(n, _)| n)
        .collect();
    for expected in [
        "head_moved_rejected",
        "concurrent_commits_single_winner",
        "merge_conflict_reports_fields_and_writes_nothing",
        "merge_with_resolutions",
        "merge_delete_vs_modify_conflict",
        "diff_between_refs",
        "search_text_ranking",
    ] {
        assert!(
            failed.contains(&expected),
            "kit missed the bug behind {expected}; failed: {failed:?}"
        );
    }
    // Cases that cover untouched behaviour still pass.
    for ok in [
        "create_graph_and_root",
        "branch_lifecycle",
        "typed_record_helpers",
    ] {
        assert!(!failed.contains(&ok), "{ok} failed unexpectedly");
    }
}
