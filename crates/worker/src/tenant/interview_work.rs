//! Interview replies and completion on the queue (spec 0062, ADR 0013).
//!
//! The request stores the person's words and queues `Job::InterviewWork`. The job answers
//! every reply nobody has answered (in order), then, if the person asked to finish, completes
//! the session and ingests its sources. What is answered and what is owed is read from the
//! interview's transcript and the sources' ingest markers, never counted, so a duplicated or
//! retried job stores nothing twice.
//!
//! Failure and the finish request live in a `work` prop of the Interview node (like `paused`):
//! `{ "complete": bool, "failed": { "message": string } }`.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_graph::GraphError;
use ko_interview::InterviewError;
use ko_kernel::{
    Actor, BranchName, Cause, CommitId, Interview, InterviewId, InterviewStatus, KernelType, Node,
    PersonId, Record, SourceId, TenantCtx, TenantId,
};
use ko_store::{Ref, StoreError};
use serde_json::{Value, json};

use super::TenantRuntime;
use crate::error::RuntimeError;
use crate::queue::Job;
use crate::runtime::LaneHold;

/// The `work` prop of an Interview node.
const WORK: &str = "work";
/// Tries at a pinned write that another commit overtook.
const HEAD_TRIES: usize = 8;
/// Upper bound on steps one job takes (a reply per step), so a bug cannot spin forever.
const MAX_STEPS: usize = 500;

const MODEL_FAILED: &str =
    "The interviewer could not get an answer from the language model. Your replies are saved.";
const WORK_FAILED: &str = "The interview work could not be finished. Your replies are saved.";

/// How an interview's job reaches the tenant's lane (spec 0226).
///
/// On the lane ([`OnLane`]) the whole job runs with the lane held, as before. Beside it (the
/// worker's staged path) the interviewer's next question is asked with no lane, the job's own
/// writes take the lane, and a finished interview's sources go through the staged ingest of spec
/// 0225. The job takes its interview's lock before the lane, never the other way round.
#[async_trait]
pub(crate) trait InterviewLane: Send + Sync {
    /// The job holds its interview's lock and starts working: from here it counts toward the
    /// tenant's bound on work beside the lane (a job that only waits for the lock does not).
    fn working(&self) {}

    /// The lane, held around one of the job's own writes (the completion, its flags). `None`
    /// when the caller already holds it.
    async fn enter(&self) -> Option<LaneHold>;

    /// The ingest of a finished interview's sources: extraction, conflict checks, beliefs, the
    /// metric, the ingest markers, the index and the graph events, as `Job::Ingest` does.
    async fn ingest(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        sources: &[SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError>;
}

/// The job runs with the lane held by its caller: the ingest is `run_ingest`, in line.
pub(crate) struct OnLane;

#[async_trait]
impl InterviewLane for OnLane {
    async fn enter(&self) -> Option<LaneHold> {
        None
    }

    async fn ingest(
        &self,
        rt: &TenantRuntime,
        sys: &TenantCtx,
        sources: &[SourceId],
        cause: Cause,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        crate::worker::run_ingest(rt, sys, rt.tenant.id, sources, cause, now).await
    }
}

/// Where interview work stands.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WorkState {
    Queued,
    Running,
    Done,
    Failed,
}

impl WorkState {
    pub fn as_str(self) -> &'static str {
        match self {
            WorkState::Queued => "queued",
            WorkState::Running => "running",
            WorkState::Done => "done",
            WorkState::Failed => "failed",
        }
    }
}

/// The `work` object clients see: `{ state, pending, error }`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterviewWork {
    pub state: WorkState,
    /// Replies still to be answered, plus one while the finish is still to be done.
    pub pending: usize,
    /// A plain message, only when `state` is `Failed`. Never provider text or reply text.
    pub error: Option<String>,
}

impl InterviewWork {
    /// Nothing is left to do, or it failed: waiting longer will not change the answer.
    pub fn settled(&self) -> bool {
        matches!(self.state, WorkState::Done | WorkState::Failed)
    }
}

#[derive(Debug, Default, Clone)]
struct Flags {
    complete: bool,
    failed: Option<String>,
}

struct Snapshot {
    head: CommitId,
    node: Node,
    interview: Interview,
}

fn flags_of(node: &Node) -> Flags {
    let Some(work) = node.props.get(WORK) else {
        return Flags::default();
    };
    Flags {
        complete: work.get("complete").and_then(Value::as_bool) == Some(true),
        failed: work
            .get("failed")
            .and_then(|f| f.get("message"))
            .and_then(Value::as_str)
            .map(str::to_owned),
    }
}

fn flags_value(flags: &Flags) -> Option<Value> {
    if !flags.complete && flags.failed.is_none() {
        return None;
    }
    let mut work = serde_json::Map::new();
    if flags.complete {
        work.insert("complete".to_owned(), Value::Bool(true));
    }
    if let Some(message) = &flags.failed {
        work.insert("failed".to_owned(), json!({ "message": message }));
    }
    Some(Value::Object(work))
}

fn transcript_of(node: &Node) -> Vec<Value> {
    match node.props.get("transcript") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

fn is_interviewer(entry: &Value) -> bool {
    entry.get("speaker").and_then(Value::as_str) == Some("interviewer")
}

fn reply_source(entry: &Value) -> Option<SourceId> {
    if entry.get("speaker").and_then(Value::as_str) != Some("interviewee") {
        return None;
    }
    entry
        .get("source")
        .and_then(Value::as_str)
        .and_then(|s| s.parse().ok())
}

/// Positions of replies whose next entry is not an interviewer message.
fn unanswered(entries: &[Value]) -> Vec<usize> {
    (0..entries.len())
        .filter(|&i| {
            reply_source(&entries[i]).is_some() && !entries.get(i + 1).is_some_and(is_interviewer)
        })
        .collect()
}

fn head_moved(e: &GraphError) -> bool {
    matches!(e, GraphError::Store(StoreError::HeadMoved { .. }))
}

fn exhausted() -> RuntimeError {
    RuntimeError::Store(StoreError::HeadMoved {
        expected: "the head read".to_owned(),
        actual: "a newer head".to_owned(),
    })
}

/// What a failed job tells the person: one of two fixed messages.
fn failure_message(e: &RuntimeError) -> &'static str {
    match e {
        RuntimeError::Model(_)
        | RuntimeError::Interview(InterviewError::Model(_))
        | RuntimeError::Ingest(ko_interview::IngestError::Model(_)) => MODEL_FAILED,
        _ => WORK_FAILED,
    }
}

/// A fixed word for the log. Never the error's text: provider errors can quote the prompt.
fn failure_kind(e: &RuntimeError) -> &'static str {
    if failure_message(e) == MODEL_FAILED {
        "model"
    } else {
        "other"
    }
}

impl TenantRuntime {
    /// Reads the interview at the head of `main` and checks that `ctx` is its interviewee.
    async fn interview_snapshot(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
    ) -> Result<Snapshot, RuntimeError> {
        let sys = self.system_ctx();
        let store = self.graph.system_store(&sys)?;
        let head = store.resolve(&sys, &Ref::main()).await?;
        let view = self.graph.view(&sys, &Ref::Commit(head.clone())).await?;
        let node = match view.node(interview.into()).await? {
            Some(n) if n.ty.as_str() == Interview::TYPE => n.into_inner(),
            _ => return Err(InterviewError::UnknownInterview(interview).into()),
        };
        let record = Record::<Interview>::from_node(&node)?.value;
        if ctx.principal_person() != Some(record.interviewee) {
            return Err(InterviewError::NotInterviewee.into());
        }
        Ok(Snapshot {
            head,
            node,
            interview: record,
        })
    }

    /// Whether a source already went through ingest.
    async fn reply_unmarked(&self, node: &Node) -> Result<Vec<SourceId>, RuntimeError> {
        let mut owed = Vec::new();
        for source in transcript_of(node).iter().filter_map(reply_source) {
            if !self.is_marked(source).await? {
                owed.push(source);
            }
        }
        Ok(owed)
    }

    async fn work_of(&self, snap: &Snapshot) -> Result<InterviewWork, RuntimeError> {
        let flags = flags_of(&snap.node);
        let active = snap.interview.status == InterviewStatus::Active;
        let waiting = if active {
            unanswered(&transcript_of(&snap.node)).len()
        } else {
            0
        };
        let finish_owed = flags.complete
            && (active
                || (snap.interview.status == InterviewStatus::Completed
                    && !self.reply_unmarked(&snap.node).await?.is_empty()));
        let pending = waiting + usize::from(finish_owed);
        let (state, error) = if pending == 0 {
            (WorkState::Done, None)
        } else if let Some(message) = flags.failed {
            (WorkState::Failed, Some(message))
        } else if self.board.is_running(self.tenant.id, snap.interview.id) {
            (WorkState::Running, None)
        } else {
            (WorkState::Queued, None)
        };
        Ok(InterviewWork {
            state,
            pending,
            error,
        })
    }

    /// Where the interview's work stands. Only the interviewee may ask: anyone else gets the
    /// same error as for a missing interview.
    pub async fn interview_work(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
    ) -> Result<InterviewWork, RuntimeError> {
        let snap = self.interview_snapshot(ctx, interview).await?;
        self.work_of(&snap).await
    }

    /// Writes the interview's `work` prop through `change`, pinned to the head it read.
    /// Does nothing when `change` leaves the flags as they were.
    async fn update_flags(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
        change: impl Fn(&mut Flags),
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        let actor = Actor::Person(
            ctx.principal_person()
                .ok_or(InterviewError::NotInterviewee)?,
        );
        for _ in 0..HEAD_TRIES {
            let snap = self.interview_snapshot(ctx, interview).await?;
            let mut flags = flags_of(&snap.node);
            let before = (flags.complete, flags.failed.clone());
            change(&mut flags);
            if before == (flags.complete, flags.failed.clone()) {
                return Ok(());
            }
            let mut node = snap.node;
            match flags_value(&flags) {
                Some(v) => node.props.insert(WORK.to_owned(), v),
                None => node.props.remove(WORK),
            };
            let mut tx = self
                .graph
                .tx_on_behalf_at(&sys, &BranchName::main(), actor.clone(), &snap.head)
                .await?;
            tx.put_node(node)?;
            match tx
                .commit_at(
                    Cause::Interview(interview),
                    "interview work",
                    Vec::new(),
                    now,
                )
                .await
            {
                Ok(_) => return Ok(()),
                Err(e) if head_moved(&e) => continue,
                Err(e) => return Err(e.into()),
            }
        }
        Err(exhausted())
    }

    async fn enqueue_work(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
    ) -> Result<(), RuntimeError> {
        let person = ctx
            .principal_person()
            .ok_or(InterviewError::NotInterviewee)?;
        self.queue
            .enqueue(Job::InterviewWork {
                tenant: self.tenant.id,
                interview,
                person,
            })
            .await?;
        Ok(())
    }

    /// Stores the person's reply and queues the interviewer's answer to it. Returns as soon
    /// as both are done; the model is not called. The checks are `Sessions::reply`'s (the
    /// interviewee, an `Active` and unpaused interview), plus: a finish already asked for
    /// takes no more replies.
    pub async fn queue_interview_reply(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        text: &str,
        language: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<InterviewWork, RuntimeError> {
        let snap = self.interview_snapshot(ctx, interview).await?;
        if flags_of(&snap.node).complete {
            return Err(InterviewError::WrongStatus {
                expected: "Active and not being finished",
                found: snap.interview.status,
            }
            .into());
        }
        let mut tries = 0;
        loop {
            match self
                .sessions
                .store_reply(ctx, interview, text, language, confidential, now)
                .await
            {
                Ok(_) => break,
                Err(InterviewError::Graph(ref g)) if head_moved(g) && tries < HEAD_TRIES => {
                    tries += 1;
                }
                Err(e) => return Err(e.into()),
            }
        }
        self.queue_work(ctx, interview, now).await
    }

    /// Asks for the interview to be finished once every stored reply has been answered. The
    /// checks are `Sessions::complete`'s (the interviewee, an `Active` interview). Asking
    /// twice queues the work twice and finishes once.
    pub async fn queue_interview_complete(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<InterviewWork, RuntimeError> {
        let snap = self.interview_snapshot(ctx, interview).await?;
        if snap.interview.status != InterviewStatus::Active {
            return Err(InterviewError::WrongStatus {
                expected: "Active",
                found: snap.interview.status,
            }
            .into());
        }
        self.update_flags(ctx, interview, now, |f| f.complete = true)
            .await?;
        self.queue_work(ctx, interview, now).await
    }

    /// Queues the interview's backlog again (after a failure, or when queueing was refused).
    /// Nothing owed: nothing queued.
    pub async fn retry_interview_work(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<InterviewWork, RuntimeError> {
        let work = self.interview_work(ctx, interview).await?;
        if work.pending == 0 {
            return Ok(work);
        }
        self.queue_work(ctx, interview, now).await
    }

    /// Clears an earlier failure, queues the job and reports where the work stands.
    async fn queue_work(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<InterviewWork, RuntimeError> {
        self.update_flags(ctx, interview, now, |f| f.failed = None)
            .await?;
        self.enqueue_work(ctx, interview).await?;
        self.interview_work(ctx, interview).await
    }

    /// The job (`Job::InterviewWork`). Re-checks that `person` is the interviewee, works the
    /// backlog and records a failure on the interview. Returns an error when even that could
    /// not be recorded, and for any lost head race (never recorded as a failure): the worker
    /// then runs the job again, and the queue offers it again after that.
    pub(crate) async fn work_interview(
        &self,
        tenant: TenantId,
        interview: InterviewId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        self.work_interview_with(tenant, interview, person, now, &OnLane)
            .await
    }

    /// [`TenantRuntime::work_interview`], reaching the lane through `lane` (spec 0226).
    pub(crate) async fn work_interview_with(
        &self,
        tenant: TenantId,
        interview: InterviewId,
        person: PersonId,
        now: DateTime<Utc>,
        lane: &dyn InterviewLane,
    ) -> Result<(), RuntimeError> {
        let ctx = self.ctx(Actor::Person(person));
        let guard = self.board.lock(tenant, interview).await;
        lane.working();
        self.board.set_running(tenant, interview, true);
        self.board.changed();
        let outcome = self.work_steps(&ctx, interview, now, lane).await;
        self.board.set_running(tenant, interview, false);
        let recorded = match outcome {
            Ok(()) => Ok(()),
            // Gone, or not this person's: nothing to work, nothing to record.
            Err(RuntimeError::Interview(
                InterviewError::UnknownInterview(_) | InterviewError::NotInterviewee,
            )) => {
                tracing::warn!(%tenant, %interview, "interview work skipped: not found for this person");
                Ok(())
            }
            // Another writer moved the head under a pinned write: a lost race, not a failure
            // of the work. Nothing is recorded on the interview; the error goes back to the
            // worker, which runs the job again against the new head (and, past its bound,
            // sends it to the queue, which retries and then dead-letters it, logged).
            // Turning it into a `failed` flag and `Ok` would drop the replies' ingest.
            Err(e) if e.is_head_moved() => {
                tracing::debug!(%tenant, %interview, "interview work lost a head race");
                Err(e)
            }
            Err(e) => {
                tracing::warn!(%tenant, %interview, kind = failure_kind(&e), "interview work failed");
                let message = failure_message(&e).to_owned();
                let _lane = lane.enter().await;
                self.update_flags(&ctx, interview, now, |f| f.failed = Some(message.clone()))
                    .await
            }
        };
        self.board.release(guard);
        self.board.changed();
        recorded
    }

    /// Shows on the interview that its work was given up on (the job was dead-lettered), so
    /// the person is told and can ask for a retry. Best effort: a fixed message, no cause.
    pub(crate) async fn record_interview_work_dead(
        &self,
        interview: InterviewId,
        person: PersonId,
        now: DateTime<Utc>,
    ) {
        let ctx = self.ctx(Actor::Person(person));
        let message = WORK_FAILED.to_owned();
        if let Err(e) = self
            .update_flags(&ctx, interview, now, |f| f.failed = Some(message.clone()))
            .await
        {
            tracing::warn!(tenant = %self.tenant.id, %interview, error = %e, "could not record the dead interview work");
        }
    }

    async fn work_steps(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
        lane: &dyn InterviewLane,
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        for _ in 0..MAX_STEPS {
            let snap = self.interview_snapshot(ctx, interview).await?;
            let flags = flags_of(&snap.node);
            if snap.interview.status == InterviewStatus::Active {
                let entries = transcript_of(&snap.node);
                if let Some(&at) = unanswered(&entries).first() {
                    let Some(reply) = reply_source(&entries[at]) else {
                        continue;
                    };
                    // The prompt, the model call and the pinned write are `ko-interview`'s. The
                    // write is pinned to the head it checked and checks again when overtaken, so
                    // it needs no lane: beside the lane the model call holds none (spec 0226).
                    self.sessions
                        .next_message(ctx, interview, reply, now)
                        .await?;
                    continue;
                }
                if !flags.complete {
                    break;
                }
                let _lane = lane.enter().await;
                let completed = self.sessions.complete(ctx, interview, now).await?;
                if !completed.sources.is_empty() {
                    crate::runtime::record(
                        &*self.meter,
                        self.tenant.id,
                        ko_control::Metric::InterviewTurns,
                        completed.sources.len() as u64,
                        now,
                    )
                    .await;
                }
                continue;
            }
            if snap.interview.status == InterviewStatus::Completed && flags.complete {
                let replies = self.reply_unmarked(&snap.node).await?;
                let sources = self.interview_sources(ctx, interview, &replies).await?;
                if !sources.is_empty() {
                    // In the job, so that `done` means the knowledge is in (ADR 0013); beside
                    // the lane it is the staged ingest of spec 0225 (spec 0226).
                    lane.ingest(self, &sys, &sources, Cause::Interview(interview), now)
                        .await?;
                }
            }
            break;
        }
        // Everything the job set out to do is done: a failure shown before is out of date.
        let _lane = lane.enter().await;
        self.update_flags(ctx, interview, now, |f| f.failed = None)
            .await
    }
}
