//! Extraction and conflict detection beside the lane (specs 0192, 0225, ADR 0020).
//!
//! An `Ingest` group used to hold the tenant's lane from its first read to its last commit,
//! which is mostly waiting for the model: the extraction requests (one per window of text), then
//! the conflict checks (2 to 3 rounds of calls), then beliefs and the marker. Now the group holds
//! the lane only to start (the head, the pack refresh schedule) and lets go. It extracts window by
//! window: each window's model request is made without the lane (`Extractor::plan_window`) and
//! only its write takes the lane, briefly, after a look at what the request was built from
//! (`Extractor::write_window_plan`; a stale plan is made again). Then it makes its conflict checks
//! without the lane (the model phase), and takes the lane again for the short commit phase: the
//! findings, the sweep, beliefs, the marker. Saves and erasures of the tenant run between two
//! windows of a long upload, and the next group extracts while this group's checks wait.
//!
//! Groups of a tenant end in the order their extractions were committed (`Flight::turn`; a group
//! takes its place while it holds the lane for its last window's write), so one group's checks
//! never run before the claims of a group committed earlier are written, indexed and scored, and
//! its findings never meet a conflict that group has not recorded yet.

use std::time::Instant;

use super::*;
use crate::runtime::{Flight, LaneHold};
use ko_conflict::{Applied, Detection};
use ko_interview::WindowWrite;

/// How many times a group's checks are made again because a claim they name changed while they
/// ran (retracted, superseded, erased), before the group runs them on the lane, as before.
pub(super) const MAX_REPLANS: u32 = 2;

/// What an ingest group starts with, read on the lane (spec 0225).
pub(super) struct Start {
    tenant: TenantId,
    sources: Vec<ko_kernel::SourceId>,
    cause: Cause,
    /// The head before the group's first write.
    before: ko_kernel::CommitId,
}

/// What the extraction of an ingest group leaves for its conflict checks.
pub(super) struct Extraction {
    tenant: TenantId,
    sources: Vec<ko_kernel::SourceId>,
    extracted: ko_interview::Extracted,
}

impl Worker {
    /// Whether ingest groups leave the lane for their model phase.
    pub(super) fn stages_ingest(&self) -> bool {
        self.runtime.model_phase_in_flight() >= 2
    }

    pub(super) async fn scoped<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        if self.read_scopes {
            ko_store::job_reads::scope(work).await
        } else {
            work.await
        }
    }

    /// The start of a group, on the lane: the head before its first write and, when packs are
    /// refreshed later, their refresh scheduled from it (spec 0164), before anything is written.
    pub(super) async fn start_group(
        &self,
        tenant: TenantId,
        sources: &[ko_kernel::SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<Start, RuntimeError> {
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let before = head(&rt, &sys).await?;
        if rt.defers_packs() {
            // Before the first write (spec 0164): see `run_ingest`.
            rt.schedule_pack_refresh(&before, now).await?;
        }
        Ok(Start {
            tenant,
            sources: sources.to_vec(),
            cause,
            before,
        })
    }

    /// The group's extraction, beside the lane (spec 0225). `None` when every source was erased
    /// before it was read. What was committed before a failure is indexed, as before.
    pub(super) async fn extract_beside(
        &self,
        start: &Start,
        flight: &mut Flight,
        now: DateTime<Utc>,
    ) -> Result<Option<Extraction>, RuntimeError> {
        let rt = self.runtime.tenant(start.tenant).await?;
        let sys = rt.system_ctx();
        match self.extract_windows(&rt, &sys, start, flight, now).await {
            Ok(Some(extracted)) => Ok(Some(Extraction {
                tenant: start.tenant,
                sources: start.sources.clone(),
                extracted,
            })),
            Ok(None) => {
                tracing::info!(tenant = %start.tenant, "ingest skipped: every source is erased");
                self.scoped(rt.index_since(&start.before)).await;
                Ok(None)
            }
            Err(e) => {
                // Commits made before the failure are indexed too; a retry resumes after them.
                self.scoped(rt.index_since(&start.before)).await;
                Err(e)
            }
        }
    }

    /// Window by window: the model request without the lane, the write with it. A window whose
    /// plan went stale `ko_interview::MAX_REPLANS` times is extracted on the lane, as before (a
    /// lost head race there is run again at once, as `run_in_lane` runs a job). The flight takes
    /// its place while the lane is held for the last write.
    async fn extract_windows(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        start: &Start,
        flight: &mut Flight,
        now: DateTime<Utc>,
    ) -> Result<Option<ko_interview::Extracted>, RuntimeError> {
        let began = Instant::now();
        let tenant = start.tenant;
        let lanes = self.runtime.lanes();
        let extractor = ko_interview::Extractor::new(rt.graph.clone(), rt.models.chat.clone());
        let main = BranchName::main();
        // Erased sources are not read, as in `run_ingest` (spec 0187).
        let erased = self
            .scoped(rt.graph.erased_sources(sys, &start.sources))
            .await?;
        let live: Vec<ko_kernel::SourceId> = start
            .sources
            .iter()
            .filter(|s| !erased.contains(s))
            .copied()
            .collect();
        if live.is_empty() {
            return Ok(None);
        }
        let mut run = self
            .scoped(extractor.begin(sys, &main, &live, start.cause.clone(), now))
            .await?;
        let retries = self.runtime.job_retry().head_moved_retries;
        let mut off_lane = std::time::Duration::ZERO;
        let mut lane_ms = 0.0f64;
        let (mut windows, mut replans, mut on_lane) = (0usize, 0u32, 0usize);
        let mut lost_races = 0u32;
        while !run.is_done() {
            if run.replans() >= ko_interview::MAX_REPLANS {
                // As before the spec: the request and the write on the lane.
                let lane = lanes.hold(tenant, "ingest extract on lane").await;
                let mut lost = 0u32;
                let mut erasures = 0usize;
                loop {
                    match self
                        .scoped(extractor.extract_next_window(sys, &mut run))
                        .await
                    {
                        Ok(()) => break,
                        Err(ko_interview::IngestError::Graph(e))
                            if e.is_source_erased() && erasures < start.sources.len() =>
                        {
                            // Erased between the read and the commit: dropped from the run.
                            erasures += 1;
                            if !self
                                .scoped(extractor.refresh_sources(sys, &mut run))
                                .await?
                            {
                                return Err(ko_interview::IngestError::Graph(e).into());
                            }
                            if run.replans() < ko_interview::MAX_REPLANS {
                                break;
                            }
                        }
                        Err(e) => {
                            let e = RuntimeError::from(e);
                            if e.is_head_moved() && lost < retries {
                                lost += 1;
                                tokio::task::yield_now().await;
                            } else {
                                return Err(e);
                            }
                        }
                    }
                }
                on_lane += 1;
                if run.is_done() {
                    flight.take_off();
                }
                lane_ms += lane.held_ms();
                drop(lane);
                continue;
            }
            let started = Instant::now();
            let Some(plan) = self.scoped(extractor.plan_window(sys, &mut run)).await? else {
                break;
            };
            off_lane += started.elapsed();
            let lane = lanes.hold(tenant, "ingest extract write").await;
            let written = self
                .scoped(extractor.write_window_plan(sys, &mut run, plan))
                .await;
            if written.is_ok() && run.is_done() {
                flight.take_off();
            }
            lane_ms += lane.held_ms();
            drop(lane);
            match written.map_err(RuntimeError::from) {
                Ok(WindowWrite::Written) => windows += 1,
                Ok(WindowWrite::Stale) => {
                    replans += 1;
                    tracing::debug!(%tenant, replans, "what a window was planned on changed: planning it again");
                }
                // The window is back in the run: planned and written again, as the lane ran the
                // whole extraction again (the same bound).
                Err(e) if e.is_head_moved() && lost_races < retries => {
                    lost_races += 1;
                    tracing::debug!(%tenant, lost = lost_races, "head moved: extracting the window again");
                    tokio::task::yield_now().await;
                }
                Err(e) => {
                    if e.is_head_moved() {
                        tracing::warn!(
                            %tenant,
                            lost = lost_races,
                            "head moved again and again: counting it as a failure"
                        );
                    }
                    return Err(e);
                }
            }
        }
        // Nothing left to write (the last window was cut and could not be split): no commit to
        // keep in order with.
        flight.take_off();
        tracing::info!(
            target: "ko_worker::lane",
            %tenant,
            sources = live.len(),
            windows,
            on_lane,
            replans,
            off_lane_ms = off_lane.as_secs_f64() * 1_000.0,
            extract_lane_ms = lane_ms,
            wall_ms = began.elapsed().as_secs_f64() * 1_000.0,
            "ingest group extraction"
        );
        Ok(Some(run.finish()))
    }

    /// An `Ingest` group (one job or several coalesced), run in stages. `lane` is held; it is let
    /// go as soon as the group has started, and the rest (extraction, checks, commit phase) is
    /// handed back to the drain to run beside the next lane job (`Lane::Detached`), or awaited by
    /// `run_once`.
    pub(super) async fn run_staged<'a>(
        &'a self,
        held: Group,
        mut lane: Entered,
        now: DateTime<Utc>,
    ) -> Lane<'a> {
        let tenant = held[0].job.tenant();
        let job = if held.len() == 1 {
            held[0].job.clone()
        } else {
            combine(&held)
        };
        let Job::Ingest { sources, cause, .. } = &job else {
            // The caller checks the kind; run anything else the ordinary way.
            return self.run_unstaged(held, lane, now).await;
        };
        lane._lane.what = "ingest start";
        match self
            .scoped(self.start_group(tenant, sources, cause.clone(), now))
            .await
        {
            Ok(start) => {
                // Counted while the lane is held, so the drain takes no more groups than allowed.
                let flight = self.runtime.lanes().board(tenant);
                drop(lane);
                Lane::Detached(Box::pin(self.finish_group(held, start, flight, now)))
            }
            Err(e) => {
                self.after_failure(held, Some(lane), false, tenant, e, now)
                    .await;
                Lane::Ran
            }
        }
    }

    /// What `run_lane_once` does with a group when it is not staged (the ordinary path).
    pub(super) async fn run_unstaged<'a>(
        &'a self,
        mut held: Group,
        lane: Entered,
        now: DateTime<Utc>,
    ) -> Lane<'a> {
        let tenant = held[0].job.tenant();
        if let [only] = held.as_mut_slice() {
            let outcome = self.run_in_lane(&only.job, now).await;
            drop(lane);
            self.conclude(only, outcome, now).await;
            return Lane::Ran;
        }
        let combined = combine(&held);
        match self.run_in_lane(&combined, now).await {
            Ok(()) => {
                drop(lane);
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
            }
            Err(e) => {
                self.after_failure(held, Some(lane), false, tenant, e, now)
                    .await
            }
        }
        Lane::Ran
    }

    /// A group (or a job) whose staged run failed with `e`.
    ///
    /// One job: a lost head race of the checks' commit phase (`rerun_lost_race`) runs the job
    /// again, the whole of it, on the lane at once (as `run_in_lane` does); any other failure goes
    /// through the queue's rule. Several jobs: nothing is failed on the group's account; each is run alone,
    /// on the lane, in queue order (the rule of spec 0110).
    pub(super) async fn after_failure(
        &self,
        mut held: Group,
        lane: Option<Entered>,
        rerun_lost_race: bool,
        tenant: TenantId,
        e: RuntimeError,
        now: DateTime<Utc>,
    ) {
        // A failure at the group's start or in its extraction already used the stated bound of
        // reruns (or is the queue's to retry); only a lost race of the checks' commit phase (the
        // lane was let go) is run again whole.
        let from_stage_two = rerun_lost_race;
        let lane = match lane {
            Some(lane) => lane,
            None => Entered {
                _lane: self.runtime.lanes().hold(tenant, "ingest rerun").await,
                _slot: None,
            },
        };
        if let [only] = held.as_mut_slice() {
            let outcome = if from_stage_two && e.is_head_moved() {
                self.run_in_lane(&only.job, now).await
            } else {
                Err(e)
            };
            drop(lane);
            self.conclude(only, outcome, now).await;
            return;
        }
        tracing::warn!(
            %tenant,
            jobs = held.len(),
            error = %e,
            "combined ingest failed; running its jobs one by one"
        );
        let mut failed = Vec::new();
        for (i, job) in held.iter_mut().enumerate() {
            match self.run_in_lane(&job.job, now).await {
                Ok(()) => self.conclude(job, Ok(()), now).await,
                Err(e) => failed.push((i, e)),
            }
        }
        drop(lane);
        for (i, e) in failed {
            self.conclude(&mut held[i], Err(e), now).await;
        }
    }

    /// The rest of a group: its extraction and its checks, off the lane, then its commit phase;
    /// then the queue is told. Ends the flight, so the next group's turn comes.
    async fn finish_group(
        &self,
        mut held: Group,
        start: Start,
        mut flight: Flight,
        now: DateTime<Utc>,
    ) {
        let tenant = start.tenant;
        // A failed extraction already ran its lost head races again (the stated bound, as the
        // lane did); a lost race of the checks' commit phase is run again whole.
        let work = async {
            let extraction = match self.extract_beside(&start, &mut flight, now).await {
                Ok(Some(extraction)) => extraction,
                Ok(None) => return Ok(()),
                Err(e) => return Err((e, false)),
            };
            self.finish_ingest(&extraction, &mut flight, now)
                .await
                .map_err(|e| (e, true))
        };
        let outcome = ko_models::background(self.runtime.with_kept_scope(work)).await;
        match outcome {
            Ok(()) => {
                flight.end();
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
            }
            Err((e, rerun)) => {
                self.after_failure(held, None, rerun, tenant, e, now).await;
                flight.end();
            }
        }
    }

    pub(super) async fn finish_ingest(
        &self,
        ex: &Extraction,
        flight: &mut Flight,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let began = Instant::now();
        let tenant = ex.tenant;
        let lanes = self.runtime.lanes();
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let main = BranchName::main();
        let claims = &ex.extracted.claims;

        flight.turn().await;
        let waited = began.elapsed();

        // The model phase, off the lane. A plan is written only on the lane, after a look at the
        // claims it names (`ConflictEngine::apply_detect`); a plan that went stale is made again.
        let mut off_lane = std::time::Duration::ZERO;
        let mut replans = 0u32;
        let (lane, detection): (LaneHold, Detection) = loop {
            if claims.is_empty() {
                let lane = lanes.hold(tenant, "ingest settle").await;
                break (lane, Detection::default());
            }
            if replans >= MAX_REPLANS {
                // As before the spec: the checks and the write on the lane.
                let lane = lanes.hold(tenant, "ingest settle").await;
                let found = self
                    .scoped(rt.conflicts.detect(&sys, &main, claims, now))
                    .await?;
                break (lane, found);
            }
            let started = Instant::now();
            let plan = self
                .scoped(rt.conflicts.plan_detect(&sys, &main, claims, now))
                .await?;
            off_lane += started.elapsed();
            let lane = lanes.hold(tenant, "ingest settle").await;
            if plan.is_empty() {
                break (lane, Detection::default());
            }
            match self
                .scoped(rt.conflicts.apply_detect(&sys, &main, &plan, now))
                .await?
            {
                Applied::Done(found) => break (lane, *found),
                Applied::Stale => {
                    replans += 1;
                    tracing::debug!(%tenant, replans, "a claim the checks name changed: checking again");
                }
            }
        };

        // The commit phase, on the lane.
        let settled = self
            .scoped(self.settle_group(&rt, &sys, ex, &detection, now))
            .await;
        let lane_ms = lane.held_ms();
        drop(lane);
        let (own, beliefs) = settled?;

        rt.index_commits(&own).await;
        for commit in &own {
            if !matches!(commit.meta.cause, Cause::Skill(_)) {
                rt.enqueue_triggered(commit).await?;
            }
        }
        flight.end();
        tracing::info!(
            %tenant,
            entities = ex.extracted.entities_created.len(),
            claims = claims.len(),
            questions = ex.extracted.questions.len(),
            skipped = ex.extracted.skipped.len(),
            conflicts = detection.conflicts.len(),
            beliefs,
            replans,
            "ingest finished"
        );
        tracing::info!(
            target: "ko_worker::lane",
            %tenant,
            sources = ex.sources.len(),
            claims = claims.len(),
            turn_wait_ms = waited.as_secs_f64() * 1_000.0,
            off_lane_ms = off_lane.as_secs_f64() * 1_000.0,
            settle_lane_ms = lane_ms,
            wall_ms = began.elapsed().as_secs_f64() * 1_000.0,
            replans,
            "ingest group second stage"
        );
        Ok(())
    }

    /// What `Pipeline::ingest` does after detection (beliefs, the sweep, packs when they are not
    /// delayed), then the metric and the marker of `run_ingest`. Returns the commits this group
    /// made (for the index and the graph events) and how many beliefs changed. The lane is held.
    async fn settle_group(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        ex: &Extraction,
        detection: &Detection,
        now: DateTime<Utc>,
    ) -> Result<(Vec<Commit>, usize), RuntimeError> {
        let main = BranchName::main();
        let claims = &ex.extracted.claims;
        let mut all: Vec<Commit> = ex.extracted.commits.clone();
        all.extend(detection.commit.clone());
        let mut to_score: BTreeSet<ClaimId> = claims.iter().copied().collect();
        for c in &all {
            to_score.extend(rt.beliefs.affected_by(sys, c).await?);
        }
        // A claim the pairwise checks left outside an open conflict about its subject joins it
        // here (spec 0063). A failed sweep costs nothing that was stored.
        match rt.conflicts.sweep(sys, &main, now).await {
            Ok(sweep) => {
                for commit in sweep.commits {
                    to_score.extend(rt.beliefs.affected_by(sys, &commit).await?);
                    all.push(commit);
                }
            }
            Err(e) => {
                tracing::warn!(error_kind = %e, "conflict sweep failed; left for the next pass")
            }
        }
        let mut beliefs = 0usize;
        if !to_score.is_empty() {
            let ids: Vec<ClaimId> = to_score.into_iter().collect();
            // Scoring reads the claims at the head and makes no model call: a lost race is
            // scored again on the new head, whatever the other writer did (spec 0172).
            let mut tries = 0usize;
            let recomputed = loop {
                match rt.beliefs.recompute(sys, &main, &ids, now).await {
                    Ok(done) => break done,
                    Err(e) => {
                        let e = RuntimeError::from(e);
                        if e.is_head_moved() && tries < ko_conflict::repin::MAX_REPINS {
                            tries += 1;
                        } else {
                            return Err(e);
                        }
                    }
                }
            };
            if let Some(commit) = recomputed.commit {
                beliefs = commit.changed_nodes.len();
                all.push(commit);
            }
        }
        if !rt.defers_packs() {
            // The pack step at delay zero (tests, development): on the lane, as before.
            rt.packs.refresh_many(sys, &all, now).await?;
        }
        for reason in &ex.extracted.skipped {
            tracing::warn!(tenant = %ex.tenant, %reason, "extraction item skipped");
        }
        record(
            &**rt.meter(),
            ex.tenant,
            Metric::SourcesIngested,
            ex.sources.len() as u64,
            now,
        )
        .await;
        if let Err(e) = rt.mark_ingested(&ex.sources, now).await {
            // Only repair relies on the marker; the ingest itself is done.
            tracing::warn!(tenant = %ex.tenant, error = %e, "could not mark sources ingested");
        }
        Ok((all, beliefs))
    }
}
