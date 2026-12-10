//! Conflict detection beside the lane (spec 0192, ADR 0020).
//!
//! An `Ingest` group used to hold the tenant's lane from its first read to its last commit,
//! which is mostly waiting for the model: one extraction request, then the conflict checks (the
//! largest part, 2 to 3 rounds of calls), then beliefs and the marker. Now the group holds the
//! lane for its extraction (stage one), lets go, makes its conflict checks without it (the model
//! phase), and takes the lane again for the short commit phase: the findings, the sweep, beliefs,
//! the marker. The next group's extraction runs while this group's checks wait for the model.
//!
//! Groups of a tenant end in the order their extractions were committed (`Flight::turn`), so one
//! group's checks never run before the previous group's claims are written, indexed and scored,
//! and its findings never meet a conflict the previous group has not recorded yet.

use std::time::Instant;

use super::*;
use crate::runtime::{Flight, LaneHold};
use ko_conflict::{Applied, Detection};

/// How many times a group's checks are made again because a claim they name changed while they
/// ran (retracted, superseded, erased), before the group runs them on the lane, as before.
const MAX_REPLANS: u32 = 2;

/// What stage one of an ingest group leaves for stage two.
pub(super) struct Extraction {
    tenant: TenantId,
    sources: Vec<ko_kernel::SourceId>,
    extracted: ko_interview::Extracted,
}

pub(super) enum StageOne {
    /// Nothing left to do: every source was erased before it was read.
    Skipped,
    Extracted(Box<Extraction>),
}

impl Worker {
    /// Whether ingest groups leave the lane for their model phase.
    pub(super) fn stages_ingest(&self) -> bool {
        self.runtime.model_phase_in_flight() >= 2
    }

    async fn scoped<T>(&self, work: impl std::future::Future<Output = T>) -> T {
        if self.read_scopes {
            ko_store::job_reads::scope(work).await
        } else {
            work.await
        }
    }

    /// Stage one, on the lane: reads the sources, extracts and commits. Run again at once when
    /// another writer moved the head, as `run_in_lane` runs a job (the same bound).
    async fn stage_one(
        &self,
        tenant: TenantId,
        sources: &[ko_kernel::SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<StageOne, RuntimeError> {
        let limit = self.runtime.job_retry().head_moved_retries;
        let mut lost = 0u32;
        loop {
            let attempt = self.scoped(self.extract_stage(tenant, sources, cause.clone(), now));
            match ko_models::background(self.runtime.with_kept_scope(attempt)).await {
                Err(e) if e.is_head_moved() && lost < limit => {
                    lost += 1;
                    tracing::debug!(%tenant, lost, "head moved: extracting again");
                    tokio::task::yield_now().await;
                }
                Err(e) if e.is_head_moved() => {
                    tracing::warn!(
                        %tenant,
                        lost,
                        "head moved again and again: counting it as a failure"
                    );
                    return Err(e);
                }
                other => return other,
            }
        }
    }

    async fn extract_stage(
        &self,
        tenant: TenantId,
        sources: &[ko_kernel::SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<StageOne, RuntimeError> {
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let before = head(&rt, &sys).await?;
        if rt.defers_packs() {
            // Before the first write (spec 0164): see `run_ingest`.
            rt.schedule_pack_refresh(&before, now).await?;
        }
        let extractor = ko_interview::Extractor::new(rt.graph.clone(), rt.models.chat.clone());
        let main = BranchName::main();
        // Erased sources are not read, as in `run_ingest` (spec 0187).
        let mut live: Vec<ko_kernel::SourceId> = sources.to_vec();
        let mut rounds = 0usize;
        let extracted = loop {
            let erased = rt.graph.erased_sources(&sys, &live).await?;
            live.retain(|s| !erased.contains(s));
            if live.is_empty() {
                tracing::info!(%tenant, "ingest skipped: every source is erased");
                rt.index_since(&before).await;
                return Ok(StageOne::Skipped);
            }
            match extractor
                .extract(&sys, &main, &live, cause.clone(), now)
                .await
            {
                Err(ko_interview::IngestError::Graph(e))
                    if e.is_source_erased() && rounds < sources.len() =>
                {
                    rounds += 1;
                    let gone = rt.graph.erased_sources(&sys, &live).await?;
                    if gone.is_empty() {
                        break Err(ko_interview::IngestError::Graph(e));
                    }
                }
                other => break other,
            }
        };
        match extracted {
            Ok(extracted) => Ok(StageOne::Extracted(Box::new(Extraction {
                tenant,
                sources: sources.to_vec(),
                extracted,
            }))),
            Err(e) => {
                // Commits made before the failure are indexed too; a retry resumes after them.
                rt.index_since(&before).await;
                Err(e.into())
            }
        }
    }

    /// An `Ingest` group (one job or several coalesced), run in two stages. `lane` is held; it is
    /// let go as soon as stage one has committed, and stage two is handed back to the drain to
    /// run beside the next lane job (`Lane::Detached`), or awaited by `run_once`.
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
        lane._lane.what = "ingest extract";
        let mut held = held;
        match self.stage_one(tenant, sources, cause.clone(), now).await {
            Ok(StageOne::Skipped) => {
                drop(lane);
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
                Lane::Ran
            }
            Ok(StageOne::Extracted(extraction)) => {
                // Taken while the lane is held: the order of flights is the order of commits.
                let flight = self.runtime.lanes().take_off(tenant);
                drop(lane);
                Lane::Detached(Box::pin(self.finish_group(held, *extraction, flight, now)))
            }
            Err(e) => {
                self.after_failure(held, Some(lane), tenant, e, now).await;
                Lane::Ran
            }
        }
    }

    /// What `run_lane_once` does with a group when it is not staged (the ordinary path).
    async fn run_unstaged<'a>(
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
            Err(e) => self.after_failure(held, Some(lane), tenant, e, now).await,
        }
        Lane::Ran
    }

    /// A group (or a job) whose staged run failed with `e`.
    ///
    /// One job: a lost head race that the stages could not absorb runs the job again, the whole
    /// of it, on the lane at once (as `run_in_lane` does); any other failure goes through the
    /// queue's rule. Several jobs: nothing is failed on the group's account; each is run alone,
    /// on the lane, in queue order (the rule of spec 0110).
    async fn after_failure(
        &self,
        mut held: Group,
        lane: Option<Entered>,
        tenant: TenantId,
        e: RuntimeError,
        now: DateTime<Utc>,
    ) {
        // A failure of stage one already used the stated bound of reruns; only a lost race of
        // stage two (the lane was let go) is run again whole.
        let from_stage_two = lane.is_none();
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

    /// Stage two of a group: its checks, off the lane, then its commit phase; then the queue is
    /// told. Ends the flight, so the next group's turn comes.
    async fn finish_group(
        &self,
        mut held: Group,
        extraction: Extraction,
        mut flight: Flight,
        now: DateTime<Utc>,
    ) {
        let tenant = extraction.tenant;
        let work = self.finish_ingest(&extraction, &mut flight, now);
        let outcome = ko_models::background(self.runtime.with_kept_scope(work)).await;
        match outcome {
            Ok(()) => {
                flight.end();
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
            }
            Err(e) => {
                self.after_failure(held, None, tenant, e, now).await;
                flight.end();
            }
        }
    }

    async fn finish_ingest(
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
