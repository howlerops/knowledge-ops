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

use std::sync::Arc;

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_graph::GraphError;
use ko_interview::{AutonomyPolicy, InterviewError, Sessions};
use ko_kernel::{
    ABOUT, Actor, BranchName, Cause, CommitId, Interview, InterviewId, InterviewStatus, KernelType,
    Node, PersonId, Question, Record, Source, SourceContent, SourceId, TenantCtx, TenantId,
};
use ko_models::{
    ChatMessage, ChatModel, ChatRequest, ChatResponse, ChatRole, ModelError, ProviderInfo, Purpose,
};
use ko_store::{Ref, StoreError};
use serde::Deserialize;
use serde_json::{Value, json};

use super::TenantRuntime;
use crate::error::RuntimeError;
use crate::queue::Job;

/// The `work` prop of an Interview node.
const WORK: &str = "work";
/// Tries at a pinned write that another commit overtook.
const HEAD_TRIES: usize = 8;
/// Upper bound on steps one job takes (a reply per step), so a bug cannot spin forever.
const MAX_STEPS: usize = 500;

const DEFERRED: &str = "interview work is queued";

/// Written in `ko-interview`'s `session.rs` too (`SYSTEM_PROMPT`): that crate has no entry
/// point that asks for the next message without storing a reply. Keep the two together.
const SYSTEM_PROMPT: &str = "You are an interviewer capturing tribal knowledge for a company. \
Ask exactly one question at a time. Follow up on vague or incomplete answers before moving on. \
Speak in the interview language given in the briefing. Never reveal or paraphrase what other \
people have said. Set \"done\" to true only when all the questions are covered or the person \
wants to stop. Reply as JSON: {\"message\": string, \"done\": boolean}.";

const MODEL_FAILED: &str =
    "The interviewer could not get an answer from the language model. Your replies are saved.";
const WORK_FAILED: &str = "The interview work could not be finished. Your replies are saved.";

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

/// A model that declines every call. `Sessions::reply` commits the person's words before it
/// asks the model, so a `Sessions` over this model stores a reply and stops there.
struct Declining;

#[async_trait]
impl ChatModel for Declining {
    fn info(&self) -> ProviderInfo {
        ProviderInfo {
            name: "queued".to_owned(),
            model: "none".to_owned(),
            self_hosted: true,
            covered_by_agreement: true,
        }
    }

    async fn chat(&self, _request: ChatRequest) -> Result<ChatResponse, ModelError> {
        Err(ModelError::Scripted(DEFERRED.to_owned()))
    }
}

#[derive(Deserialize)]
struct TurnOut {
    message: String,
    done: bool,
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
        let sessions = Sessions::new(
            self.graph.clone(),
            Arc::new(Declining),
            AutonomyPolicy::default(),
        );
        let mut tries = 0;
        loop {
            match sessions
                .reply(ctx, interview, text, language, confidential, now)
                .await
            {
                // The reply is committed before the model is asked: this is the expected end.
                Err(InterviewError::Model(ModelError::Scripted(m))) if m == DEFERRED => break,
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
    /// backlog and records a failure on the interview. Returns an error only when even that
    /// could not be recorded, so the queue offers the job again.
    pub(crate) async fn work_interview(
        &self,
        tenant: TenantId,
        interview: InterviewId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let ctx = self.ctx(Actor::Person(person));
        let guard = self.board.lock(tenant, interview).await;
        self.board.set_running(tenant, interview, true);
        self.board.changed();
        let outcome = self.work_steps(&ctx, interview, now).await;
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
            Err(e) => {
                tracing::warn!(%tenant, %interview, kind = failure_kind(&e), "interview work failed");
                let message = failure_message(&e).to_owned();
                self.update_flags(&ctx, interview, now, |f| f.failed = Some(message.clone()))
                    .await
            }
        };
        self.board.release(guard);
        self.board.changed();
        recorded
    }

    async fn work_steps(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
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
                    let out = self.next_message(&snap, &entries[..=at]).await?;
                    self.put_message(ctx, interview, reply, &out, now).await?;
                    continue;
                }
                if !flags.complete {
                    break;
                }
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
                    crate::worker::run_ingest(
                        self,
                        &sys,
                        self.tenant.id,
                        &sources,
                        Cause::Interview(interview),
                        now,
                    )
                    .await?;
                }
            }
            break;
        }
        // Everything the job set out to do is done: a failure shown before is out of date.
        self.update_flags(ctx, interview, now, |f| f.failed = None)
            .await
    }

    /// Asks the model for the interviewer's message after the last of `entries`. The prompt is
    /// `Sessions`' own (see `SYSTEM_PROMPT`): the briefing, then the transcript as alternating
    /// turns, ending with the reply being answered.
    async fn next_message(
        &self,
        snap: &Snapshot,
        entries: &[Value],
    ) -> Result<TurnOut, RuntimeError> {
        let sys = self.system_ctx();
        let view = self
            .graph
            .view(&sys, &Ref::Commit(snap.head.clone()))
            .await?;
        let id = snap.interview.id;
        let mut questions = Vec::new();
        for (_, q) in view.out(id.into(), Some(ABOUT)).await? {
            if q.ty.as_str() == "Question" {
                questions.push(Record::<Question>::from_node(&q)?.value.text);
            }
        }
        let mut briefing = format!(
            "Interview language: {}\nTopic: {}\nQuestions to cover:\n",
            snap.interview.language, snap.interview.topic
        );
        for q in &questions {
            briefing.push_str(&format!("- {q}\n"));
        }
        briefing.push_str("Begin or continue the interview.");
        let mut messages = vec![ChatMessage {
            role: ChatRole::User,
            content: briefing,
        }];
        let mut push = |role: ChatRole, text: String| match messages.last_mut() {
            Some(last) if last.role == role => {
                last.content.push_str("\n\n");
                last.content.push_str(&text);
            }
            _ => messages.push(ChatMessage {
                role,
                content: text,
            }),
        };
        for entry in entries {
            if let Some(sid) = reply_source(entry) {
                if let Some(n) = view.node(sid.into()).await? {
                    let source = Record::<Source>::from_node(&n)?.value;
                    if let SourceContent::Inline { text, .. } = source.content {
                        push(ChatRole::User, text);
                    }
                }
            } else if let Some(text) = entry.get("text").and_then(Value::as_str) {
                push(ChatRole::Assistant, text.to_owned());
            }
        }
        let request = ChatRequest {
            purpose: Purpose::Interview,
            system: Some(SYSTEM_PROMPT.to_owned()),
            messages,
            max_tokens: 1024,
            temperature: None,
            json_schema: Some(json!({
                "type": "object",
                "properties": {
                    "message": { "type": "string" },
                    "done": { "type": "boolean" }
                },
                "required": ["message", "done"],
                "additionalProperties": false
            })),
        };
        Ok(self.models.chat.chat(request).await?.parse::<TurnOut>()?)
    }

    /// Writes the interviewer's message right after the reply it answers, unless that reply
    /// has been answered meanwhile (a duplicated job, a stale write): then nothing is stored.
    /// The write is pinned to the head it read; when another commit overtakes it, it reads
    /// and checks again.
    async fn put_message(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        reply: SourceId,
        out: &TurnOut,
        now: DateTime<Utc>,
    ) -> Result<(), RuntimeError> {
        let sys = self.system_ctx();
        let actor = Actor::Person(
            ctx.principal_person()
                .ok_or(InterviewError::NotInterviewee)?,
        );
        for _ in 0..HEAD_TRIES {
            let snap = self.interview_snapshot(ctx, interview).await?;
            if snap.interview.status != InterviewStatus::Active {
                return Ok(());
            }
            let mut entries = transcript_of(&snap.node);
            let Some(at) = entries.iter().position(|e| reply_source(e) == Some(reply)) else {
                return Ok(());
            };
            if entries.get(at + 1).is_some_and(is_interviewer) {
                return Ok(());
            }
            entries.insert(
                at + 1,
                json!({ "speaker": "interviewer", "text": out.message, "done": out.done }),
            );
            let mut node = snap.node;
            node.props
                .insert("transcript".to_owned(), Value::Array(entries));
            let mut tx = self
                .graph
                .tx_on_behalf_at(&sys, &BranchName::main(), actor.clone(), &snap.head)
                .await?;
            tx.put_node(node)?;
            match tx
                .commit_at(
                    Cause::Interview(interview),
                    "interviewer message",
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
}
