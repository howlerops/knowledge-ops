//! `impl Store for PgStore`.

use std::collections::{HashMap, HashSet};
use std::time::Instant;

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, CommitId, CommitMeta, Edge, EdgeId, Node, NodeId, TenantCtx, TypeName,
};
use ko_store::job_reads;
use ko_store::merge::{Merge, three_way};
use ko_store::snapshot::{Snapshot, changes_from_diff};
use ko_store::{
    BranchInfo, ChangeSet, Choice, Commit, Diff, DiffEntry, Item, ItemValue, MergeOutcome, MergeResolution, NodeVersion,
    Purge, Purged, Ref, SearchHit, Store, StoreError, props_mention,
};
use sqlx::{AssertSqlSafe, PgConnection, Postgres, Row, Transaction};
use uuid::Uuid;

use crate::error::{be, is_deadlock};
use crate::ident::{commit_id, tokens};
use crate::lineage::{Head, all_commits, ancestors};
use crate::rows::{commit_from_row, edge_from_row, node_from_row, version_from_row};
use crate::scoped::{edges_bytes, key, nodes_bytes, opt_edge_bytes, opt_node_bytes, scoped};
use crate::shape::Statement;
use crate::write::write_commit;
use crate::{PgStore, purge, sql};

/// Ids read by one `get_nodes` statement; a longer list is read in chunks (spec 0148).
pub const GET_NODES_CHUNK: usize = 5_000;

/// How often a commit that Postgres rolled back as a deadlock victim is tried again (spec 0175).
pub(crate) const DEADLOCK_RETRIES: u32 = 5;

/// Runs a whole commit transaction (`attempt` begins its own and returns after COMMIT or after the
/// failure) again when Postgres chose it as a deadlock victim. Safe: a deadlock is raised while a
/// statement waits for a lock, so the transaction is aborted and nothing of it is stored (a deadlock
/// is never raised by COMMIT, so no attempt that retries can have been committed), the branch row
/// lock went with it, and the next attempt reads the head again.
pub(crate) async fn retry_deadlock<T, F, Fut>(mut attempt: F) -> Result<T, StoreError>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Result<T, StoreError>>,
{
    let mut tried = 0;
    loop {
        match attempt().await {
            Err(e) if is_deadlock(&e) && tried < DEADLOCK_RETRIES => {
                tried += 1;
                tracing::warn!(
                    attempt = tried,
                    "commit was a deadlock victim; trying again"
                );
                tokio::time::sleep(std::time::Duration::from_millis(5 * u64::from(tried))).await;
            }
            other => return other,
        }
    }
}

/// Starts a transaction that returns from COMMIT only after its WAL is flushed, whatever the
/// session or server default is.
pub(crate) async fn begin_durable(
    pool: &sqlx::PgPool,
) -> Result<Transaction<'static, Postgres>, StoreError> {
    let mut tx = pool.begin().await.map_err(be)?;
    sqlx::query("SELECT set_config('synchronous_commit', 'on', true)")
        .execute(&mut *tx)
        .await
        .map_err(be)?;
    Ok(tx)
}

impl PgStore {
    /// The diff from a commit to its only child, from the items the child changed: the same
    /// entries `Snapshot::diff` gives (nodes first, then edges, each sorted by id, only items
    /// whose value differs).
    async fn diff_with_parent(
        &self,
        ctx: &TenantCtx,
        parent: &str,
        child: &str,
        commit: &Commit,
    ) -> Result<Diff, StoreError> {
        let before = Ref::Commit(CommitId::new(parent));
        let after = Ref::Commit(CommitId::new(child));
        let mut nodes = commit.changed_nodes.clone();
        nodes.sort();
        nodes.dedup();
        let old = self.get_nodes(ctx, &before, &nodes).await?;
        let new = self.get_nodes(ctx, &after, &nodes).await?;
        let mut entries = Vec::new();
        for ((id, b), a) in nodes.iter().zip(old).zip(new) {
            if b != a {
                entries.push(DiffEntry {
                    item: Item::Node(*id),
                    before: b.map(ItemValue::Node),
                    after: a.map(ItemValue::Node),
                });
            }
        }
        let mut edges = commit.changed_edges.clone();
        edges.sort();
        edges.dedup();
        for id in edges {
            let b = self.get_edge(ctx, &before, id).await?;
            let a = self.get_edge(ctx, &after, id).await?;
            if b != a {
                entries.push(DiffEntry {
                    item: Item::Edge(id),
                    before: b.map(ItemValue::Edge),
                    after: a.map(ItemValue::Edge),
                });
            }
        }
        Ok(Diff { entries })
    }

    /// Takes the branch row `FOR UPDATE` and returns the head and a fresh sequence value. The
    /// same statement pins the transaction's `synchronous_commit` to `on`.
    pub(crate) async fn lock_branch(
        &self,
        tx: &mut PgConnection,
        tenant: Uuid,
        branch: &BranchName,
    ) -> Result<(Head, i64), StoreError> {
        let row = sqlx::query(sql::LOCK_BRANCH)
            .bind(tenant)
            .bind(branch.as_str())
            .fetch_optional(&mut *tx)
            .await
            .map_err(be)?;
        match row {
            Some(r) => Ok((Head::from_row(&r)?, r.try_get("newseq").map_err(be)?)),
            None => Err(self
                .not_found(tenant, StoreError::BranchNotFound(branch.to_string()))
                .await),
        }
    }

    async fn load_snapshot(
        &self,
        conn: &mut PgConnection,
        ctx: &TenantCtx,
        h: &Head,
    ) -> Result<Snapshot, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let mut snap = Snapshot::default();
        let rows = sqlx::query(AssertSqlSafe(sql::ALL_NODES.as_str()))
            .bind(tenant)
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_all(&mut *conn)
            .await
            .map_err(be)?;
        for r in &rows {
            let n = node_from_row(r)?;
            snap.nodes.insert(n.id, n);
        }
        let rows = sqlx::query(AssertSqlSafe(sql::ALL_EDGES.as_str()))
            .bind(tenant)
            .bind(&h.lines)
            .bind(&h.maxs)
            .fetch_all(&mut *conn)
            .await
            .map_err(be)?;
        for r in &rows {
            let e = edge_from_row(r)?;
            snap.edges.insert(e.id, e);
        }
        Ok(snap)
    }

    async fn edges_at(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
        text: &str,
    ) -> Result<Vec<Edge>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let k = key(|| {
            format!(
                "e{}|{}|{}|{}",
                if text == sql::EDGES_FROM.as_str() {
                    "f"
                } else {
                    "t"
                },
                h.id,
                node.as_uuid(),
                ty.map_or_else(|| "-".to_owned(), |t| format!("+{t}")),
            )
        });
        scoped(
            ctx,
            k,
            |v: &Vec<Edge>| edges_bytes(v),
            || async {
                let rows = sqlx::query(AssertSqlSafe(text))
                    .bind(ctx.tenant().as_uuid())
                    .bind(node.as_uuid())
                    .bind(&h.lines)
                    .bind(&h.maxs)
                    .bind(ty)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(be)?;
                rows.iter().map(edge_from_row).collect()
            },
        )
        .await
    }
}

#[async_trait::async_trait]
impl Store for PgStore {
    async fn create_graph(&self, ctx: &TenantCtx, meta: CommitMeta) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let mut tx = begin_durable(&self.pool).await?;
        let inserted =
            sqlx::query("INSERT INTO graphs (tenant) VALUES ($1) ON CONFLICT DO NOTHING")
                .bind(tenant)
                .execute(&mut *tx)
                .await
                .map_err(be)?
                .rows_affected();
        if inserted == 0 {
            return Err(StoreError::GraphExists);
        }
        // This tenant's own partition of the text table: scrub rewrites it alone.
        purge::create_partition(&mut tx, tenant).await?;
        let seq: i64 = sqlx::query_scalar("SELECT nextval('ko_seq')")
            .fetch_one(&mut *tx)
            .await
            .map_err(be)?;
        let id = commit_id(ctx.tenant(), &[], &meta, &[])?;
        sqlx::query("INSERT INTO lines (tenant, line, tip_seq) VALUES ($1, $2, $2)")
            .bind(tenant)
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        sqlx::query(
            "INSERT INTO commits (tenant, seq, id, parents, meta, at, line, depth, lin_lines, lin_max, changed_nodes, changed_edges) \
             VALUES ($1, $2, $3, '{}', $4, $5, $2, 0, ARRAY[$2], ARRAY[$2], '{}', '{}')",
        )
        .bind(tenant)
        .bind(seq)
        .bind(id.as_str())
        .bind(serde_json::to_value(&meta).map_err(be)?)
        .bind(meta.at)
        .execute(&mut *tx)
        .await
        .map_err(be)?;
        sqlx::query("INSERT INTO branches (tenant, name, head_id, head_seq, head_line, head_depth, lin_lines, lin_max) VALUES ($1, 'main', $2, $3, $3, 0, ARRAY[$3], ARRAY[$3])")
            .bind(tenant)
            .bind(id.as_str())
            .bind(seq)
            .execute(&mut *tx)
            .await
            .map_err(be)?;
        tx.commit().await.map_err(be)?;
        Ok(Commit {
            id,
            parents: vec![],
            meta,
            changed_nodes: vec![],
            changed_edges: vec![],
        })
    }

    async fn graph_exists(&self, ctx: &TenantCtx) -> Result<bool, StoreError> {
        self.graph_exists_raw(ctx.tenant().as_uuid()).await
    }

    async fn branches(&self, ctx: &TenantCtx) -> Result<Vec<BranchInfo>, StoreError> {
        self.require_graph(ctx).await?;
        let rows = sqlx::query(
            "SELECT name, head_id FROM branches WHERE tenant = $1 ORDER BY name COLLATE \"C\"",
        )
        .bind(ctx.tenant().as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        let mut out = Vec::new();
        for r in &rows {
            let name: String = r.try_get("name").map_err(be)?;
            let head: String = r.try_get("head_id").map_err(be)?;
            out.push(BranchInfo {
                name: BranchName::new(&name)?,
                head: CommitId::new(head),
            });
        }
        Ok(out)
    }

    async fn create_branch(
        &self,
        ctx: &TenantCtx,
        name: &BranchName,
        from: &Ref,
    ) -> Result<BranchInfo, StoreError> {
        self.require_graph(ctx).await?;
        let tenant = ctx.tenant().as_uuid();
        let _moved = job_reads::head_guard(ctx.tenant(), name.as_str());
        let exists: i64 =
            sqlx::query_scalar("SELECT count(*) FROM branches WHERE tenant = $1 AND name = $2")
                .bind(tenant)
                .bind(name.as_str())
                .fetch_one(&self.pool)
                .await
                .map_err(be)?;
        if exists > 0 {
            return Err(StoreError::BranchExists(name.to_string()));
        }
        let head = self.lineage_fresh(ctx, from).await?;
        let n = sqlx::query(INSERT_BRANCH)
            .bind(tenant)
            .bind(name.as_str())
            .bind(&head.id)
            .bind(head.seq)
            .bind(head.line)
            .bind(head.depth)
            .bind(&head.lines)
            .bind(&head.maxs)
            .execute(&self.pool)
            .await
            .map_err(be)?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::BranchExists(name.to_string()));
        }
        Ok(BranchInfo {
            name: name.clone(),
            head: CommitId::new(head.id),
        })
    }

    async fn delete_branch(&self, ctx: &TenantCtx, name: &BranchName) -> Result<(), StoreError> {
        self.require_graph(ctx).await?;
        if name.is_main() {
            return Err(StoreError::ProtectedBranch(name.to_string()));
        }
        let _moved = job_reads::head_guard(ctx.tenant(), name.as_str());
        let n = sqlx::query("DELETE FROM branches WHERE tenant = $1 AND name = $2")
            .bind(ctx.tenant().as_uuid())
            .bind(name.as_str())
            .execute(&self.pool)
            .await
            .map_err(be)?
            .rows_affected();
        if n == 0 {
            return Err(StoreError::BranchNotFound(name.to_string()));
        }
        Ok(())
    }

    async fn resolve(&self, ctx: &TenantCtx, at: &Ref) -> Result<CommitId, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        match at {
            // In a job read scope the head is the one the scope remembers.
            Ref::Branch(_) if job_reads::is_active() => {
                Ok(CommitId::new(self.lineage(ctx, at).await?.id))
            }
            Ref::Branch(b) => {
                let id: Option<String> = sqlx::query_scalar(
                    "SELECT head_id FROM branches WHERE tenant = $1 AND name = $2",
                )
                .bind(tenant)
                .bind(b.as_str())
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
                match id {
                    Some(id) => Ok(CommitId::new(id)),
                    None => Err(self
                        .not_found(tenant, StoreError::BranchNotFound(b.to_string()))
                        .await),
                }
            }
            Ref::Commit(_) => Ok(CommitId::new(self.lineage(ctx, at).await?.id)),
        }
    }

    async fn commit(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        expected_head: Option<&CommitId>,
        changes: ChangeSet,
        meta: CommitMeta,
    ) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        // A job read scope forgets this branch's head when the attempt returns, whatever it
        // returns (and when it is cancelled).
        let _moved = job_reads::head_guard(ctx.tenant(), branch.as_str());
        if expected_head.is_none() && self.group_on {
            return self.commit_grouped(ctx, branch, changes, meta).await;
        }
        // A caller with a stale expected head learns it without queueing for the row lock.
        if let Some(expected) = expected_head
            && !changes.is_empty()
        {
            let head: Option<String> =
                sqlx::query_scalar("SELECT head_id FROM branches WHERE tenant = $1 AND name = $2")
                    .bind(tenant)
                    .bind(branch.as_str())
                    .fetch_optional(&self.pool)
                    .await
                    .map_err(be)?;
            if let Some(actual) = head
                && actual != expected.as_str()
            {
                return Err(StoreError::HeadMoved {
                    expected: expected.to_string(),
                    actual,
                });
            }
        }
        retry_deadlock(|| async {
            let typed_text = self.has_ty_column().await.map_err(be)?;
            let mut tx = self.pool.begin().await.map_err(be)?;
            let (head, seq) = self.lock_branch(&mut tx, tenant, branch).await?;
            if changes.is_empty() {
                return Err(StoreError::EmptyCommit);
            }
            if let Some(expected) = expected_head
                && expected.as_str() != head.id
            {
                return Err(StoreError::HeadMoved {
                    expected: expected.to_string(),
                    actual: head.id,
                });
            }
            let written = write_commit(
                &mut tx,
                ctx,
                branch.as_str(),
                &head,
                seq,
                vec![CommitId::new(head.id.clone())],
                head.depth + 1,
                &changes.changes,
                meta.clone(),
                typed_text,
            )
            .await?;
            tx.commit().await.map_err(be)?;
            self.cache_put(tenant, &written.head);
            Ok(written.commit)
        })
        .await
    }

    async fn merge(
        &self,
        ctx: &TenantCtx,
        source: &BranchName,
        target: &BranchName,
        resolutions: &[MergeResolution],
        meta: CommitMeta,
    ) -> Result<MergeOutcome, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let _moved = job_reads::head_guard(ctx.tenant(), target.as_str());
        let s_head = self
            .lineage_fresh(ctx, &Ref::Branch(source.clone()))
            .await?;
        retry_deadlock(|| async {
            let typed_text = self.has_ty_column().await.map_err(be)?;
            let mut tx = self.pool.begin().await.map_err(be)?;
            let (t_head, seq) = self.lock_branch(&mut tx, tenant, target).await?;
            let commits = all_commits(&mut tx, tenant).await?;
            let t_anc = ancestors(&commits, &t_head.id);
            if t_anc.contains(&s_head.id) {
                return Ok(MergeOutcome::UpToDate);
            }
            let s_anc = ancestors(&commits, &s_head.id);
            if s_anc.contains(&t_head.id) {
                sqlx::query(sql::BRANCH_SET_HEAD)
                    .bind(tenant)
                    .bind(target.as_str())
                    .bind(&s_head.id)
                    .bind(s_head.seq)
                    .bind(s_head.line)
                    .bind(s_head.depth)
                    .bind(&s_head.lines)
                    .bind(&s_head.maxs)
                    .execute(&mut *tx)
                    .await
                    .map_err(be)?;
                tx.commit().await.map_err(be)?;
                return Ok(MergeOutcome::FastForward(CommitId::new(s_head.id.clone())));
            }
            let mut base: Option<(i32, String)> = None;
            for c in t_anc.intersection(&s_anc) {
                let depth = commits.get(c).map(|r| r.head.depth).unwrap_or(0);
                let better = match &base {
                    None => true,
                    Some((d, id)) => depth > *d || (depth == *d && c < id),
                };
                if better {
                    base = Some((depth, c.clone()));
                }
            }
            let (_, base_id) = base.ok_or_else(|| be("no common ancestor"))?;
            let base_head = commits
                .get(&base_id)
                .map(|r| r.head.clone())
                .ok_or_else(|| be("base commit missing"))?;
            let map: HashMap<Item, Choice> = resolutions
                .iter()
                .map(|r| (r.item, r.choice.clone()))
                .collect();
            // Linear in the graph: `three_way` is defined over whole snapshots (see AGENTS.md).
            let base_s = self.load_snapshot(&mut tx, ctx, &base_head).await?;
            let ours = self.load_snapshot(&mut tx, ctx, &t_head).await?;
            let theirs = self.load_snapshot(&mut tx, ctx, &s_head).await?;
            let merged = match three_way(&base_s, &ours, &theirs, &map)? {
                Merge::Conflicts(c) => return Ok(MergeOutcome::Conflicts(c)),
                Merge::Clean(s) => s,
            };
            merged.check_integrity()?;
            let changes = changes_from_diff(&ours.diff(&merged));
            let depth = t_head.depth.max(s_head.depth) + 1;
            let parents = vec![
                CommitId::new(t_head.id.clone()),
                CommitId::new(s_head.id.clone()),
            ];
            let written = write_commit(
                &mut tx,
                ctx,
                target.as_str(),
                &t_head,
                seq,
                parents,
                depth,
                &changes,
                meta.clone(),
                typed_text,
            )
            .await?;
            tx.commit().await.map_err(be)?;
            self.cache_put(tenant, &written.head);
            Ok(MergeOutcome::Merged(written.commit))
        })
        .await
    }

    async fn get_commit(&self, ctx: &TenantCtx, id: &CommitId) -> Result<Commit, StoreError> {
        let tenant = ctx.tenant().as_uuid();
        let row = sqlx::query(
            "SELECT id, parents, meta, changed_nodes, changed_edges FROM commits WHERE tenant = $1 AND id = $2",
        )
        .bind(tenant)
        .bind(id.as_str())
        .fetch_optional(&self.pool)
        .await
        .map_err(be)?;
        match row {
            Some(r) => commit_from_row(&r),
            None => Err(self
                .not_found(tenant, StoreError::CommitNotFound(id.to_string()))
                .await),
        }
    }

    async fn log(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        limit: usize,
    ) -> Result<Vec<Commit>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let rows = sqlx::query(AssertSqlSafe(sql::LOG.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(commit_from_row).collect()
    }

    async fn commit_at(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        at: DateTime<Utc>,
    ) -> Result<Option<CommitId>, StoreError> {
        let h = self.lineage(ctx, &Ref::Branch(branch.clone())).await?;
        let id: Option<String> = sqlx::query_scalar(AssertSqlSafe(sql::COMMIT_AT.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(at)
            .fetch_optional(&self.pool)
            .await
            .map_err(be)?;
        Ok(id.map(CommitId::new))
    }

    async fn diff(&self, ctx: &TenantCtx, from: &Ref, to: &Ref) -> Result<Diff, StoreError> {
        let a = self.lineage(ctx, from).await?;
        let b = self.lineage(ctx, to).await?;
        // A commit and its only parent differ in what the commit changed (spec 0190): read those
        // items on both sides, not the whole graph twice.
        if a.id != b.id {
            let commit = self.get_commit(ctx, &CommitId::new(b.id.clone())).await?;
            if commit.parents.len() == 1 && commit.parents[0].as_str() == a.id {
                return self.diff_with_parent(ctx, &a.id, &b.id, &commit).await;
            }
        }
        let mut conn = self.pool.acquire().await.map_err(be)?;
        let sa = self.load_snapshot(&mut conn, ctx, &a).await?;
        let sb = self.load_snapshot(&mut conn, ctx, &b).await?;
        Ok(Diff {
            entries: sa.diff(&sb),
        })
    }

    async fn get_node(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Node>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let k = key(|| format!("n|{}|{}", h.id, id.as_uuid()));
        scoped(ctx, k, opt_node_bytes, || async {
            let row = sqlx::query(AssertSqlSafe(sql::GET_NODE.as_str()))
                .bind(ctx.tenant().as_uuid())
                .bind(id.as_uuid())
                .bind(&h.lines)
                .bind(&h.maxs)
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
            match row {
                Some(r) if !r.try_get::<bool, _>("deleted").map_err(be)? => {
                    Ok(Some(node_from_row(&r)?))
                }
                _ => Ok(None),
            }
        })
        .await
    }

    /// One statement (`GET_NODES`) per chunk of [`GET_NODES_CHUNK`] distinct ids, after the
    /// lineage lookup `get_node` also makes; the visibility rules are those of `get_node`.
    async fn get_nodes(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ids: &[NodeId],
    ) -> Result<Vec<Option<Node>>, StoreError> {
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let h = self.lineage(ctx, at).await?;
        let mut distinct: Vec<Uuid> = ids.iter().map(|i| i.as_uuid()).collect();
        distinct.sort_unstable();
        distinct.dedup();
        // Inside a job read scope an id read before is not read again (the same answer
        // `get_node` remembers, so the two share it).
        let tenant = ctx.tenant();
        let ticket = job_reads::ticket(tenant);
        let mut found: HashMap<Uuid, Option<Node>> = HashMap::with_capacity(distinct.len());
        if ticket.is_some() {
            distinct.retain(|u| {
                match job_reads::recall::<Option<Node>>(tenant, &format!("n|{}|{u}", h.id)) {
                    Some(n) => {
                        found.insert(*u, n);
                        false
                    }
                    None => true,
                }
            });
        }
        let read = distinct.clone();
        let mut fetched: HashMap<Uuid, Node> = HashMap::with_capacity(read.len());
        for chunk in read.chunks(GET_NODES_CHUNK) {
            let rows = sqlx::query(AssertSqlSafe(sql::GET_NODES.as_str()))
                .bind(ctx.tenant().as_uuid())
                .bind(chunk)
                .bind(&h.lines)
                .bind(&h.maxs)
                .fetch_all(&self.pool)
                .await
                .map_err(be)?;
            for r in &rows {
                if !r.try_get::<bool, _>("deleted").map_err(be)? {
                    let n = node_from_row(r)?;
                    fetched.insert(n.id.as_uuid(), n);
                }
            }
        }
        for u in read {
            let n = fetched.remove(&u);
            if let Some(ticket) = ticket {
                job_reads::remember(
                    ticket,
                    tenant,
                    format!("n|{}|{u}", h.id),
                    &n,
                    opt_node_bytes(&n),
                );
            }
            found.insert(u, n);
        }
        Ok(ids
            .iter()
            .map(|i| found.get(&i.as_uuid()).cloned().flatten())
            .collect())
    }

    async fn get_edge(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        id: EdgeId,
    ) -> Result<Option<Edge>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let k = key(|| format!("g|{}|{}", h.id, id.as_uuid()));
        scoped(ctx, k, opt_edge_bytes, || async {
            let row = sqlx::query(AssertSqlSafe(sql::GET_EDGE.as_str()))
                .bind(ctx.tenant().as_uuid())
                .bind(id.as_uuid())
                .bind(&h.lines)
                .bind(&h.maxs)
                .fetch_optional(&self.pool)
                .await
                .map_err(be)?;
            match row {
                Some(r) if !r.try_get::<bool, _>("deleted").map_err(be)? => {
                    Ok(Some(edge_from_row(&r)?))
                }
                _ => Ok(None),
            }
        })
        .await
    }

    async fn nodes_by_type(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
    ) -> Result<Vec<Node>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let k = key(|| format!("t|{}|{}", h.id, ty.as_str()));
        scoped(
            ctx,
            k,
            |v: &Vec<Node>| nodes_bytes(v),
            || self.nodes_by_type_at(ctx, &h, ty, None, i64::MAX),
        )
        .await
    }

    async fn nodes_by_prop(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        key: &str,
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        self.nodes_by_prop_path(ctx, at, ty, &[key], value).await
    }

    /// The same statement as `nodes_by_prop` (`BY_PROP`), probed with the nested containment
    /// `props @> {"a": {"b": value}}` or `{"a": {"b": [value]}}`: the GIN `jsonb_path_ops` index
    /// holds hashes of whole paths, so a nested probe is as selective as a top-level one.
    async fn nodes_by_prop_path(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        ty: &TypeName,
        path: &[&str],
        value: &serde_json::Value,
    ) -> Result<Vec<Node>, StoreError> {
        ko_store::check_prop_path(path)?;
        ko_store::check_prop_value(value)?;
        let h = self.lineage(ctx, at).await?;
        let k = key(|| {
            format!(
                "p|{}|{}|{}|{}",
                h.id,
                ty.as_str(),
                serde_json::Value::from(path.to_vec()),
                value
            )
        });
        scoped(
            ctx,
            k,
            |v: &Vec<Node>| nodes_bytes(v),
            || async {
                let (exact, in_array) = crate::nested_probes(path, value);
                let tenant = ctx.tenant().as_uuid();
                let which = self.shapes.pick(tenant, ty.as_str(), path, Instant::now());
                let text = match which {
                    Statement::Narrow => sql::by_prop_narrow(tenant),
                    Statement::Wide => sql::by_prop(tenant),
                };
                let rows = sqlx::query(AssertSqlSafe(text))
                    .bind(tenant)
                    .bind(ty.as_str())
                    .bind(&h.lines)
                    .bind(&h.maxs)
                    .bind(&exact)
                    .bind(&in_array)
                    .fetch_all(&self.pool)
                    .await
                    .map_err(be)?;
                let mut out = Vec::with_capacity(rows.len());
                let mut matches = 0;
                for r in &rows {
                    // The narrow statement also returns a row, with no node, for each candidate the
                    // index produced that is not a visible node of the type.
                    let id: Option<Uuid> = r.try_get("node_id").map_err(be)?;
                    if id.is_none() {
                        continue;
                    }
                    matches += 1;
                    let n = crate::rows::node_from_row(r)?;
                    // jsonb equality is numeric (1 = 1.0); the contract is `serde_json` equality.
                    if ko_store::prop_path_matches(&n.props, path, value) {
                        out.push(n);
                    }
                }
                if which == Statement::Narrow {
                    self.shapes.saw(
                        tenant,
                        ty.as_str(),
                        path,
                        rows.len(),
                        matches,
                        Instant::now(),
                    );
                }
                Ok(out)
            },
        )
        .await
    }

    async fn edges_from(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.edges_at(ctx, at, node, ty, &sql::EDGES_FROM).await
    }

    async fn edges_to(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        node: NodeId,
        ty: Option<&str>,
    ) -> Result<Vec<Edge>, StoreError> {
        self.edges_at(ctx, at, node, ty, &sql::EDGES_TO).await
    }

    async fn search_text(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        query: &str,
        types: Option<&[TypeName]>,
        limit: usize,
    ) -> Result<Vec<SearchHit>, StoreError> {
        let h = self.lineage(ctx, at).await?;
        let q: Vec<String> = tokens(query).into_iter().collect();
        if q.is_empty() || limit == 0 {
            return Ok(Vec::new());
        }
        let tys: Option<Vec<String>> = types.map(|t| t.iter().map(|x| x.to_string()).collect());
        let rows = sqlx::query(AssertSqlSafe(sql::SEARCH.as_str()))
            .bind(ctx.tenant().as_uuid())
            .bind(&q)
            .bind(&h.lines)
            .bind(&h.maxs)
            .bind(tys)
            .bind(i64::try_from(limit).unwrap_or(i64::MAX))
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        let mut hits = Vec::with_capacity(rows.len());
        for r in &rows {
            let id: Uuid = r.try_get("node_id").map_err(be)?;
            let ov: i64 = r.try_get("ov").map_err(be)?;
            hits.push(SearchHit {
                node: NodeId::from_uuid(id),
                score: ov as f32 / q.len() as f32,
            });
        }
        Ok(hits)
    }

    async fn purge_history(&self, ctx: &TenantCtx, purge: &Purge) -> Result<Purged, StoreError> {
        // Every job read scope in this process drops what it holds once the purge is over (or
        // failed half way: some rows may be rewritten).
        let _mark = job_reads::PurgeMark(ctx.tenant());
        let done = self.purge_rows(ctx, purge).await?;
        if self.auto_scrub {
            let report = self.scrub(ctx).await?;
            if !report.complete {
                return Err(StoreError::Backend(format!(
                    "purged, but erased text may remain in the data files: {} sessions, {} prepared transactions, {} replication slots and {} replicas hold a snapshot older than the purge (run again when they are gone)",
                    report.sessions_holding_old_snapshots,
                    report.prepared_transactions,
                    report.replication_slots,
                    report.replicas,
                )));
            }
        }
        Ok(done)
    }

    async fn node_versions(
        &self,
        ctx: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        self.require_graph(ctx).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        let ids: Vec<Uuid> = ids.iter().map(|i| i.as_uuid()).collect();
        let rows = sqlx::query(sql::NODE_VERSIONS)
            .bind(ctx.tenant().as_uuid())
            .bind(&ids)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(version_from_row).collect()
    }

    async fn node_versions_mentioning(
        &self,
        ctx: &TenantCtx,
        ids: &[NodeId],
    ) -> Result<Vec<NodeVersion>, StoreError> {
        self.require_graph(ctx).await?;
        if ids.is_empty() {
            return Ok(Vec::new());
        }
        // The words of an id are its five groups of hex digits. The first and the last may be
        // the end of a longer word of the text that holds the id, so the probe asks for the three
        // between them only; the versions found are then checked for the id itself.
        let words: Vec<String> = ids
            .iter()
            .map(|id| {
                let text = id.to_string();
                let groups: Vec<&str> = text.split('-').collect();
                groups[1..groups.len() - 1].join(" ")
            })
            .collect();
        let rows = sqlx::query(sql::NODE_VERSIONS_BY_WORDS)
            .bind(ctx.tenant().as_uuid())
            .bind(&words)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        let mut seen: HashSet<(Uuid, i64)> = HashSet::new();
        let mut out = Vec::new();
        for r in &rows {
            let node_id: Uuid = r.try_get("node_id").map_err(be)?;
            let seq: i64 = r.try_get("seq").map_err(be)?;
            if !seen.insert((node_id, seq)) {
                continue;
            }
            let version = version_from_row(r)?;
            if ids.iter().any(|id| props_mention(&version.node.props, *id)) {
                out.push(version);
            }
        }
        Ok(out)
    }

    async fn edges_to_ever(
        &self,
        ctx: &TenantCtx,
        to: &[NodeId],
        ty: &str,
    ) -> Result<Vec<Edge>, StoreError> {
        self.require_graph(ctx).await?;
        if to.is_empty() {
            return Ok(Vec::new());
        }
        let to: Vec<Uuid> = to.iter().map(|i| i.as_uuid()).collect();
        let rows = sqlx::query(sql::EDGES_TO_EVER)
            .bind(ctx.tenant().as_uuid())
            .bind(&to)
            .bind(ty)
            .fetch_all(&self.pool)
            .await
            .map_err(be)?;
        rows.iter().map(edge_from_row).collect()
    }

    async fn redacted_commits(&self, ctx: &TenantCtx) -> Result<Vec<CommitId>, StoreError> {
        self.require_graph(ctx).await?;
        let ids: Vec<String> = sqlx::query_scalar(
            "SELECT id FROM commits WHERE tenant = $1 AND redacted ORDER BY id COLLATE \"C\"",
        )
        .bind(ctx.tenant().as_uuid())
        .fetch_all(&self.pool)
        .await
        .map_err(be)?;
        Ok(ids.into_iter().map(CommitId::new).collect())
    }
}

const INSERT_BRANCH: &str = "INSERT INTO branches (tenant, name, head_id, head_seq, head_line, head_depth, lin_lines, lin_max) VALUES ($1, $2, $3, $4, $5, $6, $7, $8) ON CONFLICT DO NOTHING";
