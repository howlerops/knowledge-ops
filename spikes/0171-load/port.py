#!/usr/bin/env python3
"""Spike 0169 (0163's port.py ported to a5e878e, plus the pack-freshness events of a delayed refresh). Spike 0159: the pause file and the job accounting of spikes/0154-job-time/proto.patch, ported by hand.
Only the accounting and the pause file; none of the 0154 prototypes A, B, C (they landed as 0155 to 0158, or were negative).
Run from the repository root:  python3 -I spikes/0169-load/port.py apply
It edits crates/{kernel,api,models,vault,worker,interview,store-pg} and adds crates/kernel/src/spike_acct.rs.
Restore with spikes/0169-load/restore.sh (git checkout -- crates, remove the new file)."""
import os
import shutil
import sys

ROOT = os.getcwd()


def edit(path, old, new, count=1):
    p = os.path.join(ROOT, path)
    s = open(p).read()
    if s.count(old) != count:
        sys.exit(f"{path}: expected {count} of {old!r}, found {s.count(old)}")
    open(p, "w").write(s.replace(old, new))


def apply():
    here = os.path.dirname(os.path.abspath(__file__))
    shutil.copy(os.path.join(here, "spike_acct.rs"), os.path.join(ROOT, "crates/kernel/src/spike_acct.rs"))
    edit("crates/kernel/src/lib.rs", "pub mod ledger;\n", "pub mod ledger;\npub mod spike_acct;\n")

    # api: the driver's per-statement events feed the accounting
    edit("crates/api/src/main.rs", """fn main() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();
""", """/// SPIKE 0159 (temporary): feeds the driver's per-statement events to the job accounting.
struct SqlAcct;
struct SqlVisit {
    summary: String,
    secs: f64,
}
impl tracing::field::Visit for SqlVisit {
    fn record_str(&mut self, f: &tracing::field::Field, v: &str) {
        if f.name() == "summary" {
            self.summary = v.to_owned();
        }
    }
    fn record_f64(&mut self, f: &tracing::field::Field, v: f64) {
        if f.name() == "elapsed_secs" {
            self.secs = v;
        }
    }
    fn record_debug(&mut self, _: &tracing::field::Field, _: &dyn std::fmt::Debug) {}
}
impl<S: tracing::Subscriber> tracing_subscriber::Layer<S> for SqlAcct {
    fn on_event(&self, event: &tracing::Event<'_>, _: tracing_subscriber::layer::Context<'_, S>) {
        let mut v = SqlVisit { summary: String::new(), secs: 0.0 };
        event.record(&mut v);
        ko_kernel::spike_acct::sql_event(&v.summary, v.secs);
    }
}

fn main() -> ExitCode {
    ko_kernel::spike_acct::init();
    let filter = tracing_subscriber::EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    if ko_kernel::spike_acct::enabled() {
        use tracing_subscriber::Layer;
        use tracing_subscriber::layer::SubscriberExt;
        use tracing_subscriber::util::SubscriberInitExt;
        tracing_subscriber::registry()
            .with(tracing_subscriber::fmt::layer().with_filter(filter))
            .with(SqlAcct.with_filter(tracing_subscriber::filter::filter_fn(|m| m.target() == "sqlx::query")))
            .init();
    } else {
        tracing_subscriber::fmt().with_env_filter(filter).init();
    }
""")

    # models: limiter wait and model call
    edit("crates/models/src/resilient.rs", """            let permit = self.limiter.acquire_in(&self.tenant, lane).await;
            let outcome = self.inner.chat(sent).await;
""", """            let permit = ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Limiter, self.limiter.acquire_in(&self.tenant, lane)).await;
            let outcome = ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Model, self.inner.chat(sent)).await;
""")

    # vault
    edit("crates/vault/src/vault.rs", """        check_name(key_id)?;
        if self.is_shredded(tenant, key_id).await? {
            return Err(VaultError::Shredded);""", """        let _acct = ko_kernel::spike_acct::span(ko_kernel::spike_acct::Cat::Vault);
        check_name(key_id)?;
        if self.is_shredded(tenant, key_id).await? {
            return Err(VaultError::Shredded);""")
    edit("crates/vault/src/vault.rs", """        check_name(key_id)?;
        if sealed.alg != ALG {""", """        let _acct = ko_kernel::spike_acct::span(ko_kernel::spike_acct::Cat::Vault);
        check_name(key_id)?;
        if sealed.alg != ALG {""")

    # worker: text index, index_since, run_once, steps
    edit("crates/worker/src/text_search.rs", """    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        self.catch_up(ctx).await.map_err(|e| graph_err(&e))?;""", """    ) -> Result<Vec<(NodeId, f32)>, GraphError> {
        let _acct = ko_kernel::spike_acct::span(ko_kernel::spike_acct::Cat::Index);
        self.catch_up(ctx).await.map_err(|e| graph_err(&e))?;""")
    edit("crates/worker/src/tenant.rs", """    pub(crate) async fn index_since(&self, before: &CommitId) {
""", """    pub(crate) async fn index_since(&self, before: &CommitId) {
        let _acct = ko_kernel::spike_acct::step("index_since");
""")
    edit("crates/worker/src/worker.rs", """    pub async fn run_once(&self, now: DateTime<Utc>) -> bool {
        let queue = self.runtime.queue().clone();""", """    pub async fn run_once(&self, now: DateTime<Utc>) -> bool {
        ko_kernel::spike_acct::begin();
        let ran = self.run_once_inner(now).await;
        ko_kernel::spike_acct::finish(ran);
        ran
    }

    async fn run_once_inner(&self, now: DateTime<Utc>) -> bool {
        // SPIKE 0153/0159 (temporary): while the file named by KO_WORKER_PAUSE_FILE exists no job is taken (an identical backlog for every row).
        if let Ok(path) = std::env::var("KO_WORKER_PAUSE_FILE")
            && std::path::Path::new(&path).exists()
        {
            return false;
        }
        let queue = self.runtime.queue().clone();""")
    edit("crates/worker/src/worker.rs", """        self.join_remember(&queue, tenant, &mut held).await;

        if matches!(""", """        self.join_remember(&queue, tenant, &mut held).await;
        ko_kernel::spike_acct::set_kind(
            held.first().map_or("?", |h| h.job.kind()),
            held.iter().map(|h| match &h.job { Job::Ingest { sources, .. } => sources.len(), _ => 1 }).sum(),
        );

        if matches!(""")
    # the Remember group: steps (reads, model calls, writes) of ChatEngine::remember_group
    f = "crates/chat/src/memory.rs"
    edit(f, """        let read_at = sys.commit().clone();
        // The turns that need the curator, by person in order of first appearance.""", """        let read_at = sys.commit().clone();
        let spike_reads = ko_kernel::spike_acct::step("rg_reads");
        // The turns that need the curator, by person in order of first appearance.""")
    edit(f, """        // The model calls: every chain at once.
        let called = futures::future::join_all(chains.iter().map(|c| self.call_chain(c))).await;
""", """        drop(spike_reads);
        // The model calls: every chain at once.
        ko_kernel::spike_acct::note_group(turns.len(), chains.len());
        let spike_calls = ko_kernel::spike_acct::step("rg_calls");
        let called = futures::future::join_all(chains.iter().map(|c| self.call_chain(c))).await;
        drop(spike_calls);
        let _spike_writes = ko_kernel::spike_acct::step("rg_writes");
""")
    edit("crates/worker/src/worker.rs", """    if let Err(e) = rt.mark_ingested(sources, now).await {
        // Only repair relies on the marker; the ingest itself is done.
        tracing::warn!(%tenant, error = %e, "could not mark sources ingested");
    }
    trigger_since(rt, sys, &before).await""", """    let mark_step = ko_kernel::spike_acct::step("mark_ingested");
    if let Err(e) = rt.mark_ingested(sources, now).await {
        // Only repair relies on the marker; the ingest itself is done.
        tracing::warn!(%tenant, error = %e, "could not mark sources ingested");
    }
    drop(mark_step);
    let _trig = ko_kernel::spike_acct::step("trigger_since");
    trigger_since(rt, sys, &before).await""")

    # interview: the steps of the pipeline
    f = "crates/interview/src/ingest.rs"
    edit(f, """        let extracted = self
            .extractor
            .extract(ctx, &main, sources, cause, now)
            .await?;
""", """        let step = ko_kernel::spike_acct::step("extract");
        let extracted = self
            .extractor
            .extract(ctx, &main, sources, cause, now)
            .await?;
        drop(step);
""")
    edit(f, """            let detection = self
                .conflicts
                .detect(ctx, &main, &extracted.claims, now)
                .await?;
""", """            let step = ko_kernel::spike_acct::step("detect");
            let detection = self
                .conflicts
                .detect(ctx, &main, &extracted.claims, now)
                .await?;
            drop(step);
""")
    edit(f, """        for c in commits {
            to_score.extend(self.beliefs.affected_by(ctx, c).await?);
        }
""", """        let step = ko_kernel::spike_acct::step("affected_by");
        for c in commits {
            to_score.extend(self.beliefs.affected_by(ctx, c).await?);
        }
        drop(step);
""")
    edit(f, """        match self.conflicts.sweep(ctx, &main, now).await {""", """        let step = ko_kernel::spike_acct::step("sweep");
        let swept = self.conflicts.sweep(ctx, &main, now).await;
        drop(step);
        match swept {""")
    edit(f, """            let recomputed = self.beliefs.recompute(ctx, &main, &ids, now).await?;""", """            let _step = ko_kernel::spike_acct::step("beliefs");
            let recomputed = self.beliefs.recompute(ctx, &main, &ids, now).await?;""")
    edit(f, """        let refreshed: BTreeSet<PackId> = self
            .packs
            .refresh_many(ctx, &all, now)""", """        let _step = ko_kernel::spike_acct::step("packs");
        let refreshed: BTreeSet<PackId> = self
            .packs
            .refresh_many(ctx, &all, now)""")

    # store-pg: the whole commit call (message, head races), BEGIN and COMMIT
    f = "crates/store-pg/src/store_impl.rs"
    edit(f, """        let _moved = job_reads::head_guard(ctx.tenant(), branch.as_str());
        if expected_head.is_none() && self.group_on {
            return self.commit_grouped(ctx, branch, changes, meta).await;
        }""", """        let _moved = job_reads::head_guard(ctx.tenant(), branch.as_str());
        let spike_msg = meta.message.clone();
        let spike_t0 = std::time::Instant::now();
        let spike_r: Result<Commit, StoreError> = async {
        if expected_head.is_none() && self.group_on {
            return self.commit_grouped(ctx, branch, changes, meta).await;
        }""")
    edit(f, """        let typed_text = self.has_ty_column().await.map_err(be)?;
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
            meta,
            typed_text,
        )
        .await?;
        tx.commit().await.map_err(be)?;
        self.cache_put(tenant, &written.head);
        Ok(written.commit)
    }
""", """        let typed_text = self.has_ty_column().await.map_err(be)?;
        let mut tx = ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Sql, self.pool.begin()).await.map_err(be)?;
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
            meta,
            typed_text,
        )
        .await?;
        ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Commit, tx.commit()).await.map_err(be)?;
        self.cache_put(tenant, &written.head);
        Ok(written.commit)
        }
        .await;
        ko_kernel::spike_acct::note_commit(&spike_msg, spike_t0, matches!(spike_r, Err(StoreError::HeadMoved { .. })));
        spike_r
    }
""")
    edit("crates/store-pg/src/group.rs", "        tx.commit().await.map_err(be)?;", "        ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Commit, tx.commit()).await.map_err(be)?;")


FRESH_FN = '''

/// SPIKE 0169 (temporary): for a delayed pack refresh, the time of the save that made each stale pack stale. Walks the covered commits oldest first; the time of a commit's save is
/// the earliest `captured_at` of the sources it derives from (the last one seen when a commit names none, the commit's own time before any); a pack's is that of the first commit
/// whose `stale_after` names it. One line to KO_ACCT_FILE.fresh with the time the refresh finished.
async fn spike_fresh(rt: &TenantRuntime, sys: &TenantCtx, commits: &[Commit], t_done_us: i64, wall_us: u64) {
    if !ko_kernel::spike_acct::fresh_enabled() {
        return;
    }
    let p0 = std::time::Instant::now();
    let Ok(store) = rt.graph.system_store(sys) else { return };
    let mut first: BTreeMap<String, i64> = BTreeMap::new();
    let mut cur: Option<i64> = None;
    for c in commits {
        if !c.meta.derived_from.is_empty() && c.meta.message != "save chat capture" {
            let ids: Vec<NodeId> = c.meta.derived_from.iter().map(|s| NodeId::from(*s)).collect();
            if let Ok(nodes) = store.get_nodes(sys, &Ref::main(), &ids).await {
                let m = nodes
                    .into_iter()
                    .flatten()
                    .filter_map(|n| ko_kernel::Record::<ko_kernel::Source>::from_node(&n).ok())
                    .map(|r| r.value.captured_at.timestamp_micros())
                    .min();
                if m.is_some() {
                    cur = m;
                }
            }
        }
        let save_us = cur.unwrap_or_else(|| c.meta.at.timestamp_micros());
        if let Ok(keys) = rt.packs.stale_after(sys, c).await {
            for k in keys {
                first.entry(format!("{:?}|{:?}|{:?}", k.scope, k.target, k.profile)).or_insert(save_us);
            }
        }
    }
    let stale: Vec<String> = first.values().map(|v| v.to_string()).collect();
    ko_kernel::spike_acct::fresh_line(&format!(
        "{{\\"t_done_us\\":{},\\"commits\\":{},\\"refresh_us\\":{},\\"probe_us\\":{},\\"stale\\":[{}]}}\\n",
        t_done_us,
        commits.len(),
        wall_us,
        p0.elapsed().as_micros(),
        stale.join(",")
    ));
}
'''


def packs171():
    f = "crates/packs/src/build.rs"
    # summary calls
    edit(f, """                        Plan::Summarise(p) if !known => {
                            Some(summarise(model, p.request.clone()).await)""", """                        Plan::Summarise(p) if !known => {
                            ko_kernel::spike_acct::PK_CALLS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                            Some(summarise(model, p.request.clone()).await)""")
    # refresh_keys: stats at every exit
    edit(f, """    pub async fn refresh_keys(
        &self,
        ctx: &TenantCtx,
        keys: &[PackKey],
        now: DateTime<Utc>,
    ) -> Result<Refreshed, PackError> {
        let store = self.graph.system_store(ctx)?;""", """    pub async fn refresh_keys(
        &self,
        ctx: &TenantCtx,
        keys: &[PackKey],
        now: DateTime<Utc>,
    ) -> Result<Refreshed, PackError> {
        let t0 = std::time::Instant::now();
        let c0 = ko_kernel::spike_acct::PK_CALLS.load(std::sync::atomic::Ordering::Relaxed);
        let mut st = [0usize; 4]; // repins, passes, keys planned again, moved_keys None
        let r = self.refresh_keys_171(ctx, keys, now, &mut st).await;
        let at = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64);
        ko_kernel::spike_acct::refresh_line(&format!(
            "{{\\"t_end_us\\":{},\\"ok\\":{},\\"keys\\":{},\\"repins\\":{},\\"passes\\":{},\\"replanned\\":{},\\"none\\":{},\\"calls\\":{},\\"dur_us\\":{}}}\\n",
            at, r.is_ok(), keys.len(), st[0], st[1], st[2], st[3],
            ko_kernel::spike_acct::PK_CALLS.load(std::sync::atomic::Ordering::Relaxed) - c0,
            t0.elapsed().as_micros()
        ));
        r
    }

    async fn refresh_keys_171(
        &self,
        ctx: &TenantCtx,
        keys: &[PackKey],
        now: DateTime<Utc>,
        st: &mut [usize; 4],
    ) -> Result<Refreshed, PackError> {
        let store = self.graph.system_store(ctx)?;""")
    edit(f, """        let mut passes = 1;
        let mut repins = 0;
        loop {""", """        let mut passes = 1;
        let mut repins = 0;
        st[1] = 1;
        loop {""")
    edit(f, """                    repins += 1;
                    let moved""", """                    repins += 1;
                    st[0] = repins;
                    let moved""")
    edit(f, """                            None => all.clone(),
                        };
                    if !redo.is_empty() {
                        passes += 1;""", """                            None => { st[3] += 1; all.clone() }
                        };
                    st[2] += redo.len();
                    if !redo.is_empty() {
                        passes += 1;
                        st[1] = passes;""")


def fresh():
    edit("crates/worker/src/worker.rs", """    let own = |c: &Commit| matches!(&c.meta.cause, Cause::System { job } if job == PACKS_JOB);
    let refreshed = match since {
        Some(mut commits) => {
            commits.reverse();
            commits.retain(|c| !own(c));
            rt.packs
                .refresh_many_report(sys, &commits, built_at)
                .await?
        }
        None => {
            tracing::warn!(
                tenant = %rt.tenant.id,
                "pack refresh lost its starting commit: checking every pack"
            );
            let mut commits = scanned;
            commits.reverse();
            commits.retain(|c| !own(c));
            rt.packs.refresh_all_report(sys, &commits, built_at).await?
        }
    };
""", """    let own = |c: &Commit| matches!(&c.meta.cause, Cause::System { job } if job == PACKS_JOB);
    let spike_t0 = std::time::Instant::now();
    let spike_step = ko_kernel::spike_acct::step("refresh_packs");
    let mut spike_commits: Vec<Commit> = Vec::new();
    let refreshed = match since {
        Some(mut commits) => {
            commits.reverse();
            commits.retain(|c| !own(c));
            spike_commits = commits.clone();
            rt.packs
                .refresh_many_report(sys, &commits, built_at)
                .await?
        }
        None => {
            tracing::warn!(
                tenant = %rt.tenant.id,
                "pack refresh lost its starting commit: checking every pack"
            );
            let mut commits = scanned;
            commits.reverse();
            commits.retain(|c| !own(c));
            spike_commits = commits.clone();
            rt.packs.refresh_all_report(sys, &commits, built_at).await?
        }
    };
    drop(spike_step);
    let spike_done = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_micros() as i64);
    let spike_wall = spike_t0.elapsed().as_micros() as u64;
    let _spike_probe = ko_kernel::spike_acct::step("fresh_probe");
    spike_fresh(rt, sys, &spike_commits, spike_done, spike_wall).await;
""")
    p = os.path.join(ROOT, "crates/worker/src/worker.rs")
    open(p, "a").write(FRESH_FN)


if __name__ == "__main__":
    if sys.argv[1:] == ["apply"]:
        apply()
        fresh()
        packs171()
        print("applied")
    else:
        print(__doc__)
