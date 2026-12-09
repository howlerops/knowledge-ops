#!/usr/bin/env python3
"""Spike 0169 (0163's port.py ported to a5e878e, plus the pack-freshness events of a delayed refresh). Spike 0159: the pause file and the job accounting of spikes/0154-job-time/proto.patch, ported by hand.
Only the accounting and the pause file; none of the 0154 prototypes A, B, C (they landed as 0155 to 0158, or were negative).
Run from the repository root:  python3 -I spikes/0181-load/port.py apply
It edits crates/{kernel,api,models,vault,worker,interview,store-pg} and adds crates/kernel/src/spike_acct.rs.
Restore with spikes/0177-load/restore.sh (git checkout -- crates, remove the new file)."""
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
    # spec 0181 (port to 78053fe, after 0180): the lane record is opened around run_lane_once, the refresh record inside run_refresh (selected by `in_refresh`);
    # the pause file holds both the lane and the refresh lease
    edit("crates/worker/src/worker.rs", """    async fn run_lane_once(&self, now: DateTime<Utc>) -> Lane {
        let queue = self.runtime.queue().clone();""", """    async fn run_lane_once(&self, now: DateTime<Utc>) -> Lane {
        let own = ko_kernel::spike_acct::begin();
        let out = self.run_lane_once_inner(now).await;
        if own {
            ko_kernel::spike_acct::finish(matches!(out, Lane::Ran));
        }
        out
    }

    async fn run_lane_once_inner(&self, now: DateTime<Utc>) -> Lane {
        // SPIKE 0153/0159 (temporary): while the file named by KO_WORKER_PAUSE_FILE exists no job is taken (an identical backlog for every row).
        if let Ok(path) = std::env::var("KO_WORKER_PAUSE_FILE")
            && std::path::Path::new(&path).exists()
        {
            return Lane::Idle;
        }
        let queue = self.runtime.queue().clone();""")
    edit("crates/worker/src/worker.rs", """    async fn lease_refresh(&self, now: DateTime<Utc>) -> Option<RefreshRun> {
        let queue = self.runtime.queue().clone();""", """    async fn lease_refresh(&self, now: DateTime<Utc>) -> Option<RefreshRun> {
        if let Ok(path) = std::env::var("KO_WORKER_PAUSE_FILE")
            && std::path::Path::new(&path).exists()
        {
            return None;
        }
        let queue = self.runtime.queue().clone();""")
    edit("crates/worker/src/worker.rs", """        let tenant = leased.job.tenant();
""", """        let tenant = leased.job.tenant();
        ko_kernel::spike_acct::repin_line(&format!("{{\\"ev\\":\\"clock\\",\\"kind\\":\\"{}\\",\\"lag_us\\":{},\\"t_us\\":{}}}\\n", leased.job.kind(), (Utc::now() - now).num_microseconds().unwrap_or(0), Utc::now().timestamp_micros()));
""")
    edit("crates/worker/src/worker.rs", """    async fn run_refresh(&self, mut run: RefreshRun, now: DateTime<Utc>) {
        let outcome = self.run_in_lane(&run.held.job, now).await;
        self.conclude(&mut run.held, outcome, now).await;
    }""", """    async fn run_refresh(&self, mut run: RefreshRun, now: DateTime<Utc>) {
        ko_kernel::spike_acct::in_refresh(async {
            let own = ko_kernel::spike_acct::begin();
            ko_kernel::spike_acct::set_kind("pack_refresh", 1);
            let outcome = self.run_in_lane(&run.held.job, now).await;
            self.conclude(&mut run.held, outcome, now).await;
            if own {
                ko_kernel::spike_acct::finish(true);
            }
        })
        .await
    }""")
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
    edit(f, """            let mut tries = 0usize;
            let recomputed = loop {
                match self.beliefs.recompute(ctx, &main, &ids, now).await {
                    Err(
                        BeliefError::Store(StoreError::HeadMoved { .. })
                        | BeliefError::Graph(GraphError::Store(StoreError::HeadMoved { .. })),
                    ) if tries < ko_conflict::repin::MAX_REPINS => {
                        tries += 1;
                    }
                    other => break other?,
                }
            };""", """            let mut tries = 0usize;
            let _step = ko_kernel::spike_acct::step("beliefs");
            let recomputed = loop {
                let spike_a = std::time::Instant::now();
                let spike_s = ko_kernel::spike_acct::stmt_count();
                let r = self.beliefs.recompute(ctx, &main, &ids, now).await;
                let spike_moved = matches!(
                    &r,
                    Err(BeliefError::Store(StoreError::HeadMoved { .. })
                        | BeliefError::Graph(GraphError::Store(StoreError::HeadMoved { .. })))
                );
                ko_kernel::spike_acct::repin_line(&format!(
                    "{{\\"ev\\":\\"write\\",\\"k\\":\\"beliefs\\",\\"n\\":{},\\"us\\":{},\\"stmts\\":{},\\"moved\\":{}}}\\n",
                    tries, spike_a.elapsed().as_micros(), ko_kernel::spike_acct::stmt_count() - spike_s, spike_moved
                ));
                match r {
                    Err(
                        BeliefError::Store(StoreError::HeadMoved { .. })
                        | BeliefError::Graph(GraphError::Store(StoreError::HeadMoved { .. })),
                    ) if tries < ko_conflict::repin::MAX_REPINS => {
                        tries += 1;
                        ko_kernel::spike_acct::repin_line("{\\"ev\\":\\"repin\\",\\"k\\":\\"beliefs\\",\\"ok\\":true}\\n");
                    }
                    Err(e) if spike_moved => {
                        ko_kernel::spike_acct::repin_line("{\\"ev\\":\\"repin\\",\\"k\\":\\"beliefs\\",\\"ok\\":false,\\"why\\":\\"max_repins\\"}\\n");
                        ko_kernel::spike_acct::set_why("beliefs:max_repins");
                        return Err(e.into());
                    }
                    other => break other?,
                }
            };""")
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
    edit(f, """            let mut tx = self.pool.begin().await.map_err(be)?;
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
            let written = write_commit(""", """            let mut tx = ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Sql, self.pool.begin()).await.map_err(be)?;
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
            let written = write_commit(""")
    edit(f, """                meta.clone(),
                typed_text,
            )
            .await?;
            tx.commit().await.map_err(be)?;
            self.cache_put(tenant, &written.head);
            Ok(written.commit)
        })
        .await
    }

    async fn merge(""", """                meta.clone(),
                typed_text,
            )
            .await?;
            ko_kernel::spike_acct::timed(ko_kernel::spike_acct::Cat::Commit, tx.commit()).await.map_err(be)?;
            self.cache_put(tenant, &written.head);
            Ok(written.commit)
        })
        .await
        }
        .await;
        ko_kernel::spike_acct::note_commit(&spike_msg, spike_t0, matches!(spike_r, Err(StoreError::HeadMoved { .. })));
        spike_r
    }

    async fn merge(""")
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


def repin177():
    """Spike 0177: counts re-pins (extraction, detection, beliefs), what stopped one (the commit between that was not harmless), the worker's reruns with their cause, and the cost of writing again."""
    L = lambda s: s  # noqa: E731
    # repin.rs: the reason of every false (by the line numbers of 78053fe: the sites in source order; 0180 added the pack branch at 218)
    f = "crates/conflict/src/repin.rs"
    path = os.path.join(ROOT, f)
    lines = open(path).read().split("\n")
    sites = {139: 'ko_kernel::spike_acct::why_false("same_head", "")', 142: 'ko_kernel::spike_acct::why_false("log_gap", "")',
             164: 'ko_kernel::spike_acct::why_false("merge_or_big", &commit.meta.message)', 167: 'ko_kernel::spike_acct::why_false("", "")',
             181: 'ko_kernel::spike_acct::why_false("no_parent", &commit.meta.message)', 188: 'ko_kernel::spike_acct::why_false("watched", &commit.meta.message)',
             200: 'ko_kernel::spike_acct::why_false("node_deleted", &commit.meta.message)', 206: 'ko_kernel::spike_acct::why_false("source_existing_changed", &commit.meta.message)',
             213: 'ko_kernel::spike_acct::why_false("", "")',
             221: 'ko_kernel::spike_acct::why_false("type_not_allowed", &format!("{}|{}", commit.meta.message, ty))', 227: 'ko_kernel::spike_acct::why_false("edge_deleted", &commit.meta.message)',
             230: 'ko_kernel::spike_acct::why_false("edge_from_not_added", &commit.meta.message)', 234: 'ko_kernel::spike_acct::why_false("edge_to_deleted", &commit.meta.message)',
             237: 'ko_kernel::spike_acct::why_false("edge_to_not_scope", &commit.meta.message)',
             276: 'ko_kernel::spike_acct::why_false("scope_existed", &commit.meta.message)', 279: 'ko_kernel::spike_acct::why_false("scope_bad_record", &commit.meta.message)',
             284: 'ko_kernel::spike_acct::why_false("scope_not_people", &commit.meta.message)', 289: 'ko_kernel::spike_acct::why_false("scope_watched", &commit.meta.message)',
             292: 'ko_kernel::spike_acct::why_false("scope_watched", &commit.meta.message)'}
    sites[218] = 'ko_kernel::spike_acct::why_false("pack_tenant_type", &commit.meta.message)'
    for n, expr in sites.items():
        assert lines[n - 1].strip() == "return Ok(false);", (n, lines[n - 1])
        lines[n - 1] = lines[n - 1].replace("return Ok(false);", "return Ok(" + expr + ");")
    open(path, "w").write("\n".join(lines))
    # extract_batch: lines for each write, check and repin
    f = "crates/interview/src/ingest.rs"
    edit(f, """        let mut repins = 0usize;
        loop {
            let tx = self.graph.tx_at(ctx, branch, &head).await?;
            // On the heap: the window's write is a very large future, and this one is polled
            // again for each re-pin.
            let written = Box::pin(self.write_window(""", """        let mut repins = 0usize;
        loop {
            let spike_a = std::time::Instant::now();
            let spike_s = ko_kernel::spike_acct::stmt_count();
            let tx = self.graph.tx_at(ctx, branch, &head).await?;
            // On the heap: the window's write is a very large future, and this one is polled
            // again for each re-pin.
            let written = Box::pin(self.write_window(""")
    edit(f, """            .await;
            match written {
                Ok((out, resolved)) => {
                    for e in resolved {""", """            .await;
            ko_kernel::spike_acct::repin_line(&format!(
                "{{\\"ev\\":\\"write\\",\\"k\\":\\"extract\\",\\"n\\":{},\\"us\\":{},\\"stmts\\":{},\\"moved\\":{}}}\\n",
                repins, spike_a.elapsed().as_micros(), ko_kernel::spike_acct::stmt_count() - spike_s, written.as_ref().err().is_some_and(is_head_moved)
            ));
            match written {
                Ok((out, resolved)) => {
                    for e in resolved {""")
    edit(f, """                Err(e) if is_head_moved(&e) && repins < ko_conflict::repin::MAX_REPINS => {
                    let moved = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
                    if !ko_conflict::repin::only_adds_unread(store, ctx, &head, &moved, &watched)
                        .await?
                    {
                        return Err(e);
                    }
                    repins += 1;
                    head = moved;
                }
                Err(e) => return Err(e),""", """                Err(e) if is_head_moved(&e) && repins < ko_conflict::repin::MAX_REPINS => {
                    let spike_c = std::time::Instant::now();
                    let moved = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
                    let spike_ok = ko_conflict::repin::only_adds_unread(store, ctx, &head, &moved, &watched)
                        .await?;
                    ko_kernel::spike_acct::repin_check("extract", spike_ok, spike_c.elapsed().as_micros());
                    if !spike_ok {
                        return Err(e);
                    }
                    repins += 1;
                    head = moved;
                }
                Err(e) => {
                    if is_head_moved(&e) {
                        ko_kernel::spike_acct::repin_check_why("extract", "max_repins");
                    }
                    return Err(e);
                }""")
    # detection
    f = "crates/conflict/src/detect.rs"
    edit(f, """    loop {
        match run.finish(branch, &head, JOB, message.clone()).await {""", """    loop {
        let spike_a = std::time::Instant::now();
        let spike_s = ko_kernel::spike_acct::stmt_count();
        let spike_r = run.finish(branch, &head, JOB, message.clone()).await;
        ko_kernel::spike_acct::repin_line(&format!(
            "{{\\"ev\\":\\"write\\",\\"k\\":\\"detect\\",\\"n\\":{},\\"us\\":{},\\"stmts\\":{},\\"moved\\":{}}}\\n",
            repins, spike_a.elapsed().as_micros(), ko_kernel::spike_acct::stmt_count() - spike_s,
            matches!(&spike_r, Err(ConflictError::Store(StoreError::HeadMoved { .. })))
        ));
        match spike_r {""")
    edit(f, """                let moved = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
                let watched: BTreeSet<NodeId> = order.iter().map(|c| NodeId::from(*c)).collect();
                if !repin::only_adds_unread(&*store, ctx, &head, &moved, &watched).await? {
                    return Err(e);
                }""", """                let spike_c = std::time::Instant::now();
                let moved = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
                let watched: BTreeSet<NodeId> = order.iter().map(|c| NodeId::from(*c)).collect();
                let spike_ok = repin::only_adds_unread(&*store, ctx, &head, &moved, &watched).await?;
                ko_kernel::spike_acct::repin_check("detect", spike_ok, spike_c.elapsed().as_micros());
                if !spike_ok {
                    return Err(e);
                }""")
    edit(f, """            other => return other,
        }
    }
}

/// Records what the model found""", """            other => {
                if matches!(&other, Err(ConflictError::Store(StoreError::HeadMoved { .. }))) {
                    ko_kernel::spike_acct::repin_check_why("detect", if judged_by_model { "max_repins" } else { "no_model_no_repin" });
                }
                return other;
            }
        }
    }
}

/// Records what the model found""")
    edit(f, """    let verdicts: Vec<Result<Option<ModelReply>, ConflictError>> = futures::stream::iter(calls)
        .buffered(max_checks.max(1))
        .collect()
        .await;
""", """    let spike_calls = calls.len();
    let spike_t = std::time::Instant::now();
    let verdicts: Vec<Result<Option<ModelReply>, ConflictError>> = futures::stream::iter(calls)
        .buffered(max_checks.max(1))
        .collect()
        .await;
    ko_kernel::spike_acct::repin_line(&format!("{{\\"ev\\":\\"detect_calls\\",\\"n\\":{},\\"us\\":{}}}\\n", spike_calls, spike_t.elapsed().as_micros()));
""")
    edit("crates/api/src/main.rs", """    store
        .migrate()
        .await
        .map_err(|e| format!("store migrations failed: {e}"))?;
""", """    let spike_m = std::time::Instant::now();
    let spike_mr = store.migrate().await;
    eprintln!("SPIKE migrate_ms={:.1} ok={}", spike_m.elapsed().as_secs_f64() * 1e3, spike_mr.is_ok());
    spike_mr.map_err(|e| format!("store migrations failed: {e}"))?;
""")
    edit("crates/worker/src/worker.rs", """        let tenant = first.job.tenant();
        let erasing = first.job.is_erasure();
        // From here on a dropped future gives the job back (spec 0105).
        let mut held = Group(vec![Held::new(&queue, first)]);""", """        let tenant = first.job.tenant();
        let erasing = first.job.is_erasure();
        ko_kernel::spike_acct::repin_line(&format!("{{\\"ev\\":\\"clock\\",\\"kind\\":\\"{}\\",\\"lag_us\\":{},\\"t_us\\":{}}}\\n", first.job.kind(), (Utc::now() - now).num_microseconds().unwrap_or(0), Utc::now().timestamp_micros()));
        // From here on a dropped future gives the job back (spec 0105).
        let mut held = Group(vec![Held::new(&queue, first)]);""")
    # worker: the rerun and its cause
    f = "crates/worker/src/worker.rs"
    edit(f, """        let mut lost = 0u32;
        loop {
            // Every model call of a job is in the background lane""", """        let mut lost = 0u32;
        loop {
            let spike_a = std::time::Instant::now();
            ko_kernel::spike_acct::take_why();
            // Every model call of a job is in the background lane""")
    edit(f, """                Err(e) if e.is_head_moved() && lost < limit => {
                    lost += 1;""", """                Err(e) if e.is_head_moved() && lost < limit => {
                    lost += 1;
                    ko_kernel::spike_acct::rerun(job.kind(), lost, spike_a.elapsed().as_micros(), false);""")
    edit(f, """                Err(e) if e.is_head_moved() => {
                    tracing::warn!(""", """                Err(e) if e.is_head_moved() => {
                    ko_kernel::spike_acct::rerun(job.kind(), lost, spike_a.elapsed().as_micros(), true);
                    tracing::warn!(""")


SPIKE_ACCT_ADD = r'''

// ---- Spike 0177: re-pins, the reason one stopped, worker reruns with their cause.
use std::sync::atomic::AtomicU64;
static WHY: Mutex<String> = Mutex::new(String::new());
static STMTS: AtomicU64 = AtomicU64::new(0);

pub fn stmt_count() -> u64 {
    STMTS.load(Ordering::Relaxed)
}

pub fn repin_line(line: &str) {
    let Ok(p) = std::env::var("KO_ACCT_FILE") else { return };
    if let Ok(mut f) = OpenOptions::new().create(true).append(true).open(format!("{p}.repin")) {
        let _ = f.write_all(line.as_bytes());
    }
}

/// The reason of the last `only_adds_unread` that answered false (or of the last place a loss ended), kept for the worker's rerun line.
pub fn set_why(s: &str) {
    *WHY.lock().unwrap_or_else(|e| e.into_inner()) = s.to_owned();
}

pub fn take_why() -> String {
    std::mem::take(&mut *WHY.lock().unwrap_or_else(|e| e.into_inner()))
}

/// Called at each `return Ok(false)` of repin.rs; the reason is recorded, the answer is false. An empty reason keeps the one already set (the walk's own false).
pub fn why_false(reason: &str, detail: &str) -> bool {
    if !reason.is_empty() {
        *WHY.lock().unwrap_or_else(|e| e.into_inner()) = format!("{reason}|{detail}");
    }
    false
}

/// An `only_adds_unread` call ended (`ok`: harmless, the job writes again); `us` is the resolve and the log walk.
pub fn repin_check(k: &str, ok: bool, us: u128) {
    let why = if ok { String::new() } else { take_why() };
    repin_line(&format!(r#"{{"ev":"repin","k":"{k}","ok":{ok},"check_us":{us},"why":{}}}
"#, serde_json::Value::String(why.clone())));
    if !ok {
        set_why(&format!("{k}:{why}"));
    }
}

/// A loss that ended the job's own writing (no re-pin tried).
pub fn repin_check_why(k: &str, why: &str) {
    repin_line(&format!(r#"{{"ev":"repin","k":"{k}","ok":false,"check_us":0,"why":"{why}"}}
"#));
    set_why(&format!("{k}:{why}"));
}

/// The worker ran a job again (or gave up) after `HeadMoved`; `us` is the length of the lost attempt.
pub fn rerun(kind: &str, lost: u32, us: u128, gave_up: bool) {
    let why = take_why();
    repin_line(&format!(r#"{{"ev":"rerun","kind":"{kind}","lost":{lost},"attempt_us":{us},"gave_up":{gave_up},"why":{}}}
"#, serde_json::Value::String(why)));
}
'''


if __name__ == "__main__":
    if sys.argv[1:] == ["apply"]:
        apply()
        fresh()
        packs171()
        repin177()
        # spike_acct.rs in this directory already holds the 0177 additions (re-pin lines) and the statement counter
        print("applied")
    else:
        print(__doc__)
