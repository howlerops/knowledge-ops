//! Correction checks, re-check batches and interview work beside the lane (spec 0226, ADR 0020).
//!
//! After spec 0225 an `Ingest` group holds the tenant's lane only to start and to write. Three
//! more jobs made model calls with the lane held; with `Runtime::with_model_phase_in_flight` 2 or
//! more they now run as a group does:
//!
//! - `Detect` (a chat correction's claim) and each batch of the re-check pass (spec 0199) hold the
//!   lane only to start (a batch reads its pass and its statements there). They take their place
//!   in the order of the tenant's groups at once (`Flight`), plan their conflict checks beside the
//!   lane (`ConflictEngine::plan_detect`) after every group placed before them has ended, and take
//!   the lane again to apply the plan (`apply_detect`, a stale plan made again at most
//!   `MAX_REPLANS` times, then `detect` on the lane) and for the settle, the index and the graph
//!   events (and, for a batch, the pass's cursor and counters), as before.
//! - `InterviewWork` holds the lane only to start. The interviewer's next question is asked with
//!   no lane (the write is pinned and checked again by `ko-interview`); the job's own writes take
//!   the lane; a finished interview's sources go through the staged ingest of spec 0225, inside
//!   the job, so `done` still means the knowledge is in.
//!
//! A job's findings are written in its place in the order of groups, never after those of a
//! group placed later, and these jobs count toward the tenant's bound as groups do.

use std::time::Instant;

use async_trait::async_trait;
use ko_conflict::{Applied, ConflictEngine, Detection};
use ko_kernel::{InterviewId, PersonId, SourceId};

use super::recheck::{self, Begun};
use super::staged::MAX_REPLANS;
use super::*;
use crate::runtime::{Flight, LaneHold};
use crate::tenant::InterviewLane;

/// What conflict checks made beside the lane leave for the commit phase.
struct Checked {
    /// The tenant's lane, held since the plan was applied.
    lane: LaneHold,
    /// The head before the write (the settle, the index and the graph events start after it).
    before: ko_kernel::CommitId,
    /// The claims checked: those not erased when the plan was applied.
    live: Vec<ClaimId>,
    detection: Detection,
    replans: u32,
    off_lane: std::time::Duration,
}

impl Worker {
    /// Whether `job` runs beside the lane when ingest groups do (spec 0226).
    pub(super) fn runs_beside(job: &Job) -> bool {
        matches!(
            job,
            Job::Detect { .. } | Job::RecheckConflicts { .. } | Job::InterviewWork { .. }
        )
    }

    /// A `Detect`, `RecheckConflicts` or `InterviewWork` job, with `lane` held: started on the
    /// lane, then handed back to the drain to run beside the next lane job (`Lane::Detached`).
    pub(super) async fn run_beside<'a>(
        &'a self,
        mut held: Group,
        lane: Entered,
        now: DateTime<Utc>,
    ) -> Lane<'a> {
        let tenant = held[0].job.tenant();
        let lanes = self.runtime.lanes();
        match held[0].job.clone() {
            Job::Detect { claims, .. } => {
                // Counted, and placed in the order of the tenant's groups while the lane is held:
                // the groups committed before it end before its checks begin.
                let mut flight = lanes.board(tenant);
                flight.take_off();
                drop(lane);
                Lane::Detached(Box::pin(async move {
                    let work = self.detect_job(tenant, claims, &mut flight, now);
                    let outcome = ko_models::background(self.runtime.with_kept_scope(work)).await;
                    self.end_beside(held, flight, tenant, outcome, now).await;
                }))
            }
            Job::RecheckConflicts { pass, .. } => {
                let begun = async {
                    let rt = self.runtime.tenant(tenant).await?;
                    let sys = rt.system_ctx();
                    self.scoped(recheck::begin(&rt, &sys, pass, now)).await
                }
                .await;
                match begun {
                    Ok(Begun::Ended) => {
                        drop(lane);
                        if let [only] = held.as_mut_slice() {
                            self.conclude(only, Ok(()), now).await;
                        }
                        Lane::Ran
                    }
                    Ok(Begun::Batch(batch)) => {
                        let mut flight = lanes.board(tenant);
                        flight.take_off();
                        drop(lane);
                        Lane::Detached(Box::pin(async move {
                            let work = self.recheck_batch(tenant, *batch, &mut flight, now);
                            let outcome =
                                ko_models::background(self.runtime.with_kept_scope(work)).await;
                            self.end_beside(held, flight, tenant, outcome, now).await;
                        }))
                    }
                    Err(e) => {
                        self.after_failure(held, Some(lane), true, tenant, e, now)
                            .await;
                        Lane::Ran
                    }
                }
            }
            Job::InterviewWork {
                interview, person, ..
            } => {
                // Counted once it holds its interview's lock (`InterviewLane::working`): a second
                // job of the same interview that waits for the lock holds up nothing.
                drop(lane);
                Lane::Detached(Box::pin(
                    self.interview_job(held, tenant, interview, person, now),
                ))
            }
            _ => self.run_unstaged(held, lane, now).await,
        }
    }

    /// Tells the queue how a `Detect` job or a batch beside the lane ended. A lost head race is
    /// run again whole on the lane, as an ingest group's second stage is; anything else goes
    /// through the queue's rule. The flight ends after that, so the next group's turn comes.
    async fn end_beside(
        &self,
        mut held: Group,
        mut flight: Flight,
        tenant: TenantId,
        outcome: Result<(), RuntimeError>,
        now: DateTime<Utc>,
    ) {
        match outcome {
            Ok(()) => {
                flight.end();
                for job in held.iter_mut() {
                    self.conclude(job, Ok(()), now).await;
                }
            }
            Err(e) => {
                self.after_failure(held, None, true, tenant, e, now).await;
                flight.end();
            }
        }
    }

    /// The claims of `claims` that are not erased (spec 0187).
    async fn live_claims(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        claims: &[ClaimId],
    ) -> Result<Vec<ClaimId>, RuntimeError> {
        let erased = self.scoped(rt.graph.erased_claims(sys, claims)).await?;
        Ok(claims
            .iter()
            .filter(|c| !erased.contains(c))
            .copied()
            .collect())
    }

    /// The conflict checks of `claims`: planned beside the lane, applied on it. Claims erased
    /// before the plan are not checked; claims erased while it ran make it stale (it names them)
    /// or, when it found nothing, are left out of what is settled. A stale plan is made again at
    /// most [`MAX_REPLANS`] times, then the checks are made on the lane (`detect`), as before.
    /// Returns with the lane held.
    async fn check_beside(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        engine: &ConflictEngine,
        claims: &[ClaimId],
        now: DateTime<Utc>,
    ) -> Result<Checked, RuntimeError> {
        let tenant = rt.tenant.id;
        let lanes = self.runtime.lanes();
        let main = BranchName::main();
        let mut replans = 0u32;
        let mut off_lane = std::time::Duration::ZERO;
        loop {
            let live = self.live_claims(rt, sys, claims).await?;
            if live.is_empty() || replans >= MAX_REPLANS {
                // As before the spec: the checks and the write on the lane.
                let lane = lanes.hold(tenant, "detect on lane").await;
                let live = self.live_claims(rt, sys, &live).await?;
                let before = self.scoped(head(rt, sys)).await?;
                let detection = if live.is_empty() {
                    Detection::default()
                } else {
                    self.scoped(engine.detect(sys, &main, &live, now)).await?
                };
                return Ok(Checked {
                    lane,
                    before,
                    live,
                    detection,
                    replans,
                    off_lane,
                });
            }
            let started = Instant::now();
            let plan = self
                .scoped(engine.plan_detect(sys, &main, &live, now))
                .await?;
            off_lane += started.elapsed();
            let lane = lanes.hold(tenant, "detect write").await;
            let live = self.live_claims(rt, sys, &live).await?;
            let before = self.scoped(head(rt, sys)).await?;
            match self
                .scoped(engine.apply_detect(sys, &main, &plan, now))
                .await?
            {
                Applied::Done(found) => {
                    let mut detection = *found;
                    detection.unchecked.retain(|c| live.contains(c));
                    return Ok(Checked {
                        lane,
                        before,
                        live,
                        detection,
                        replans,
                        off_lane,
                    });
                }
                Applied::Stale => {
                    replans += 1;
                    tracing::debug!(%tenant, replans, "a claim the checks name changed: checking again");
                }
            }
        }
    }

    /// A `Detect` job beside the lane: its turn, its checks, then on the lane what `Job::Detect`
    /// does after `detect` (the settle, the index, the graph events).
    async fn detect_job(
        &self,
        tenant: TenantId,
        claims: Vec<ClaimId>,
        flight: &mut Flight,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let began = Instant::now();
        flight.turn().await;
        let waited = began.elapsed();
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let Checked {
            lane,
            before,
            live,
            detection,
            replans,
            off_lane,
        } = self
            .check_beside(&rt, &sys, &rt.conflicts, &claims, now)
            .await?;
        if live.is_empty() {
            // Claims erased since the job was queued say nothing to compare (spec 0187).
            tracing::info!("detect skipped: every claim is erased");
            return Ok(());
        }
        let commits: Vec<Commit> = detection.commit.into_iter().collect();
        let settled = self
            .scoped(async {
                settle_commits(&rt, &sys, &commits, &live, now).await?;
                rt.index_since(&before).await;
                trigger_since(&rt, &sys, &before).await
            })
            .await;
        tracing::info!(
            target: "ko_worker::lane",
            %tenant,
            claims = live.len(),
            turn_wait_ms = waited.as_secs_f64() * 1_000.0,
            off_lane_ms = off_lane.as_secs_f64() * 1_000.0,
            settle_lane_ms = lane.held_ms(),
            replans,
            "detect beside the lane"
        );
        drop(lane);
        settled
    }

    /// A re-check batch beside the lane (read on the lane by `recheck::begin`): its turn, its
    /// checks with the pass's counted model, then on the lane `recheck::end`, as `run_batch`
    /// ends a batch. A request refused at the ceiling writes nothing of the batch.
    async fn recheck_batch(
        &self,
        tenant: TenantId,
        batch: recheck::Batch,
        flight: &mut Flight,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        flight.turn().await;
        let rt = self.runtime.tenant(tenant).await?;
        let sys = rt.system_ctx();
        let lanes = self.runtime.lanes();
        let counter = batch.counter(&rt);
        let engine = batch.engine(&rt, &counter);
        let claims = batch.claims().to_vec();
        let (lane, before, checked, outcome) = if claims.is_empty() {
            let lane = lanes.hold(tenant, "recheck end").await;
            let before = self.scoped(head(&rt, &sys)).await?;
            (lane, before, Vec::new(), Ok(Detection::default()))
        } else {
            match self.check_beside(&rt, &sys, &engine, &claims, now).await {
                Ok(c) => (c.lane, c.before, c.live, Ok(c.detection)),
                // Refused at the ceiling: nothing was written; the pass says it stopped there.
                Err(e) if counter.refused() => {
                    let lane = lanes.hold(tenant, "recheck end").await;
                    let before = self.scoped(head(&rt, &sys)).await?;
                    (lane, before, claims, Err(e))
                }
                Err(e) => return Err(e),
            }
        };
        let ended = self
            .scoped(recheck::end(
                &rt, &sys, batch, &checked, &counter, &before, outcome, now,
            ))
            .await;
        drop(lane);
        ended
    }

    /// An `InterviewWork` job beside the lane. A lost head race runs it again here, at most `JobRetry::head_moved_retries` times, then it goes through
    /// the queue's rule. It is never run again with the lane held: the job takes its interview's
    /// lock before the lane, and a job that held the lane while it waited for the lock could wait
    /// for ever on one that holds the lock and waits for the lane.
    async fn interview_job(
        &self,
        mut held: Group,
        tenant: TenantId,
        interview: InterviewId,
        person: PersonId,
        now: DateTime<Utc>,
    ) {
        let retries = self.runtime.job_retry().head_moved_retries;
        let mut lost = 0u32;
        let outcome = loop {
            let stage = InterviewBeside {
                worker: self,
                tenant,
                flight: std::sync::Mutex::new(None),
            };
            let attempt = async {
                let rt = self.runtime.tenant(tenant).await?;
                rt.work_interview_with(tenant, interview, person, now, &stage)
                    .await
            };
            let outcome = ko_models::background(self.runtime.with_kept_scope(attempt)).await;
            // The flight, if the attempt did not ingest, is let go here.
            drop(stage);
            match outcome {
                Err(e) if e.is_head_moved() && lost < retries => {
                    lost += 1;
                    tracing::debug!(%tenant, %interview, lost, "head moved: working the interview again");
                    tokio::task::yield_now().await;
                }
                Err(e) if e.is_head_moved() => {
                    tracing::warn!(
                        %tenant,
                        kind = "interview_work",
                        lost,
                        "head moved again and again: counting it as a failure"
                    );
                    break Err(e);
                }
                other => break other,
            }
        };
        if let [only] = held.as_mut_slice() {
            self.conclude(only, outcome, now).await;
        }
    }
}

/// How an interview's job beside the lane reaches it (spec 0226): the lane around the job's own
/// writes, and the staged ingest of spec 0225 for a finished interview's sources.
struct InterviewBeside<'w> {
    worker: &'w Worker,
    tenant: TenantId,
    /// Counted from the moment the attempt holds its interview's lock; an attempt run again
    /// counts a new one.
    flight: std::sync::Mutex<Option<Flight>>,
}

#[async_trait]
impl InterviewLane for InterviewBeside<'_> {
    fn working(&self) {
        let mut flight = self.flight.lock().unwrap_or_else(|e| e.into_inner());
        if flight.is_none() {
            *flight = Some(self.worker.runtime.lanes().board(self.tenant));
        }
    }

    async fn enter(&self) -> Option<LaneHold> {
        Some(
            self.worker
                .runtime
                .lanes()
                .hold(self.tenant, "interview write")
                .await,
        )
    }

    async fn ingest(
        &self,
        _rt: &TenantRuntime,
        _sys: &TenantCtx,
        sources: &[SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let w = self.worker;
        let lanes = w.runtime.lanes();
        let counted = self.flight.lock().unwrap_or_else(|e| e.into_inner()).take();
        let mut flight = counted.unwrap_or_else(|| lanes.board(self.tenant));
        // The start of an ingest group, on the lane (spec 0225): the head before its first write
        // and the pack refresh scheduled from it.
        let start = {
            let _lane = lanes.hold(self.tenant, "interview ingest start").await;
            w.scoped(w.start_group(self.tenant, sources, cause, now))
                .await?
        };
        match w.extract_beside(&start, &mut flight, now).await? {
            Some(extraction) => w.finish_ingest(&extraction, &mut flight, now).await,
            // Every source was erased before it was read: nothing to ingest, as `run_ingest`.
            None => Ok(()),
        }
    }
}
