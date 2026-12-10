//! Interview sessions: proposal, approval, adaptive conversation, completion.
//!
//! Interview state lives on the Interview node. The interviewer's own messages are kept in its
//! `transcript` prop; an interviewee turn is recorded there by source id only (the text lives
//! in the Source, which may carry a stricter label than the Interview).

use std::collections::BTreeSet;
use std::str::FromStr;
use std::sync::Arc;

use chrono::{DateTime, Utc};
use ko_graph::{Graph, LABEL_CONFIDENTIAL, Tx};
use ko_kernel::{
    ABOUT, Actor, BranchName, Cause, DERIVED_FROM, Interview, InterviewId, InterviewMode,
    InterviewStatus, Label, LabelSet, MEMBER_OF, Node, NodeId, PersonId, Question, QuestionId,
    QuestionStatus, Record, ScopeId, ScopeKind, Source, SourceContent, SourceId, SourceKind,
    TeamId, TenantCtx, TypeName,
};
use ko_models::{ChatMessage, ChatModel, ChatRequest, ChatRole, Purpose};
use ko_policy::{Action, Resource};
use ko_store::{Commit, Ref};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::autonomy::{AutonomyDecision, AutonomyFacts, AutonomyPolicy, TopicTrust, decide};
use crate::error::InterviewError;

/// Fixed namespace for topic-trust node ids.
const TRUST_NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_7472_7573_7400_0000_0000_0001);
const TRUST_TYPE: &str = "TopicTrust";
const LABEL_INTERNAL: &str = "internal";

const SYSTEM_PROMPT: &str = "You are an interviewer capturing tribal knowledge for a company. \
Ask exactly one question at a time. Follow up on vague or incomplete answers before moving on. \
Speak in the interview language given in the briefing. Never reveal or paraphrase what other \
people have said. Set \"done\" to true only when all the questions are covered or the person \
wants to stop. Reply as JSON: {\"message\": string, \"done\": boolean}.";

#[derive(Debug, Clone, PartialEq)]
pub struct Proposal {
    pub interviewee: PersonId,
    pub topic: String,
    pub questions: Vec<QuestionId>,
    pub mode: InterviewMode,
    pub language: String,
    pub facts: AutonomyFacts,
}

/// Tries at a pinned write that another commit overtook.
const HEAD_TRIES: usize = 8;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Turn {
    pub interviewer: String,
    pub done: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Completed {
    pub interview: InterviewId,
    pub sources: Vec<SourceId>,
    pub commit: Option<Commit>,
}

#[derive(Deserialize)]
struct TurnOut {
    message: String,
    done: bool,
}

pub struct Sessions {
    graph: Graph,
    model: Arc<dyn ChatModel>,
    policy: AutonomyPolicy,
}

/// Trimmed, lowercase topic used for storage and trust accounting.
fn normalise_topic(topic: &str) -> String {
    topic.trim().to_lowercase()
}

fn trust_node_id(topic: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&TRUST_NAMESPACE, topic.as_bytes()))
}

fn to_json<T: serde::Serialize>(value: &T) -> Result<Value, InterviewError> {
    serde_json::to_value(value).map_err(|e| ko_kernel::KernelError::Decode(e.to_string()).into())
}

fn transcript_of(node: &Node) -> Vec<Value> {
    match node.props.get("transcript") {
        Some(Value::Array(a)) => a.clone(),
        _ => Vec::new(),
    }
}

/// The `paused` prop of an Interview node: stored with the session, so a pause survives a
/// restart. `InterviewStatus` is a kernel type; a pause is a flag on an `Active` interview.
const PAUSED: &str = "paused";

fn is_paused_node(node: &Node) -> bool {
    node.props.get(PAUSED).and_then(Value::as_bool) == Some(true)
}

fn push_entry(node: &mut Node, entry: Value) {
    let mut entries = transcript_of(node);
    entries.push(entry);
    node.props
        .insert("transcript".to_owned(), Value::Array(entries));
}

fn is_interviewer(entry: &Value) -> bool {
    entry.get("speaker").and_then(Value::as_str) == Some("interviewer")
}

fn source_of(entry: &Value) -> Option<SourceId> {
    if entry.get("speaker").and_then(Value::as_str) != Some("interviewee") {
        return None;
    }
    entry
        .get("source")
        .and_then(Value::as_str)
        .and_then(|s| SourceId::from_str(s).ok())
}

fn status_name(status: &InterviewStatus) -> &'static str {
    match status {
        InterviewStatus::Proposed => "Proposed",
        InterviewStatus::AwaitingApproval => "AwaitingApproval",
        InterviewStatus::Scheduled => "Scheduled",
        InterviewStatus::Active => "Active",
        InterviewStatus::Completed => "Completed",
        InterviewStatus::Declined => "Declined",
        InterviewStatus::Cancelled => "Cancelled",
    }
}

fn confidential_label() -> Result<Label, InterviewError> {
    Ok(Label::new(LABEL_CONFIDENTIAL)?)
}

impl Sessions {
    pub fn new(graph: Graph, model: Arc<dyn ChatModel>, policy: AutonomyPolicy) -> Self {
        Self {
            graph,
            model,
            policy,
        }
    }

    fn system(ctx: &TenantCtx) -> TenantCtx {
        ctx.with_actor(Actor::System)
    }

    /// A write tx on main: as the caller when they are cleared for `labels`; otherwise (the
    /// caller's identity has already been checked) as the system on their behalf, so the
    /// ledger still records the person.
    async fn tx_for(&self, ctx: &TenantCtx, labels: &LabelSet) -> Result<Tx, InterviewError> {
        let main = BranchName::main();
        let principal = self.graph.principal(ctx, &Ref::main()).await?;
        if self.graph.authorizer().cleared_for(&principal, labels) {
            Ok(self.graph.tx(ctx, &main).await?)
        } else {
            Ok(self
                .graph
                .tx_on_behalf(&Self::system(ctx), &main, ctx.actor().clone())
                .await?)
        }
    }

    async fn load(
        &self,
        ctx: &TenantCtx,
        id: InterviewId,
    ) -> Result<(Node, Interview), InterviewError> {
        let view = self.graph.view(&Self::system(ctx), &Ref::main()).await?;
        Self::interview_in(&view, id).await
    }

    async fn interview_in(
        view: &ko_graph::View,
        id: InterviewId,
    ) -> Result<(Node, Interview), InterviewError> {
        match view.node(id.into()).await? {
            Some(n) if n.ty.as_str() == "Interview" => {
                let node = n.into_inner();
                let interview = Record::<Interview>::from_node(&node)?.value;
                Ok((node, interview))
            }
            _ => Err(InterviewError::UnknownInterview(id)),
        }
    }

    fn require_interviewee(ctx: &TenantCtx, interview: &Interview) -> Result<(), InterviewError> {
        if ctx.principal_person() == Some(interview.interviewee) {
            Ok(())
        } else {
            Err(InterviewError::NotInterviewee)
        }
    }

    async fn read_trust(&self, ctx: &TenantCtx, topic: &str) -> Result<TopicTrust, InterviewError> {
        let view = self.graph.view(&Self::system(ctx), &Ref::main()).await?;
        let Some(node) = view.node(trust_node_id(topic)).await? else {
            return Ok(TopicTrust::default());
        };
        let count = |k: &str| {
            node.props
                .get(k)
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0)
        };
        Ok(TopicTrust {
            approved_unchanged: count("approved_unchanged"),
            changed_or_rejected: count("changed_or_rejected"),
        })
    }

    /// Topic trust recorded so far for a topic (system ctx).
    pub async fn trust(&self, ctx: &TenantCtx, topic: &str) -> Result<TopicTrust, InterviewError> {
        self.graph.system_store(ctx)?;
        self.read_trust(ctx, &normalise_topic(topic)).await
    }

    fn trust_node(topic: &str, trust: TopicTrust) -> Result<Node, InterviewError> {
        let mut props = ko_kernel::Props::new();
        props.insert("topic".to_owned(), json!(topic));
        props.insert(
            "approved_unchanged".to_owned(),
            json!(trust.approved_unchanged),
        );
        props.insert(
            "changed_or_rejected".to_owned(),
            json!(trust.changed_or_rejected),
        );
        Ok(Node {
            id: trust_node_id(topic),
            ty: TypeName::new(TRUST_TYPE),
            props,
            labels: LabelSet::from_labels([Label::new(LABEL_INTERNAL)?]),
            scopes: BTreeSet::new(),
        })
    }

    /// System proposes an interview; status follows the autonomy decision.
    pub async fn propose(
        &self,
        ctx: &TenantCtx,
        proposal: Proposal,
        now: DateTime<Utc>,
    ) -> Result<Record<Interview>, InterviewError> {
        let status = match decide(&self.policy, &proposal.facts) {
            AutonomyDecision::Invite => InterviewStatus::Scheduled,
            AutonomyDecision::NeedsApproval(_) => InterviewStatus::AwaitingApproval,
            AutonomyDecision::RateLimited => return Err(InterviewError::RateLimited),
        };
        let view = self.graph.view(ctx, &Ref::main()).await?;
        for q in &proposal.questions {
            if view.record::<Question>((*q).into()).await?.is_none() {
                return Err(InterviewError::UnknownQuestion(*q));
            }
        }
        let id = InterviewId::new();
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await?;
        let scope = tx.ensure_scope(
            ScopeKind::PersonProfile(proposal.interviewee),
            &format!("profile:{}", proposal.interviewee),
        )?;
        let record = Record {
            value: Interview {
                id,
                interviewee: proposal.interviewee,
                mode: proposal.mode,
                status,
                topic: normalise_topic(&proposal.topic),
                language: proposal.language,
                created_at: now,
                consent_at: None,
            },
            labels: proposal.facts.topic_labels.clone(),
            scopes: BTreeSet::from([scope]),
        };
        tx.put(record.clone())?;
        for q in &proposal.questions {
            tx.link(ABOUT, id.into(), (*q).into());
        }
        tx.commit_at(Cause::Interview(id), "propose interview", Vec::new(), now)
            .await?;
        Ok(record)
    }

    /// A person starts an interview with themselves on a topic (always allowed).
    pub async fn self_start(
        &self,
        ctx: &TenantCtx,
        topic: &str,
        mode: InterviewMode,
        language: &str,
        now: DateTime<Utc>,
    ) -> Result<Record<Interview>, InterviewError> {
        let person = ctx
            .principal_person()
            .ok_or(InterviewError::NotInterviewee)?;
        let id = InterviewId::new();
        let mut tx = self.graph.tx(ctx, &BranchName::main()).await?;
        let scope = tx.ensure_scope(
            ScopeKind::PersonProfile(person),
            &format!("profile:{person}"),
        )?;
        let record = Record {
            value: Interview {
                id,
                interviewee: person,
                mode,
                status: InterviewStatus::Scheduled,
                topic: normalise_topic(topic),
                language: language.to_owned(),
                created_at: now,
                consent_at: None,
            },
            labels: LabelSet::empty(),
            scopes: BTreeSet::from([scope]),
        };
        tx.put(record.clone())?;
        tx.commit_at(
            Cause::Interview(id),
            "self-started interview",
            Vec::new(),
            now,
        )
        .await?;
        Ok(record)
    }

    async fn decide_approval(
        &self,
        ctx: &TenantCtx,
        id: InterviewId,
        approve: bool,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        let principal = self.graph.principal(ctx, &Ref::main()).await?;
        self.graph.authorizer().authorize(
            &principal,
            Action::ApproveInterview,
            &Resource::of_type("Interview"),
            (),
        )?;
        let (mut node, interview) = self.load(ctx, id).await?;
        if interview.status != InterviewStatus::AwaitingApproval {
            return Err(InterviewError::WrongStatus {
                expected: status_name(&InterviewStatus::AwaitingApproval),
                found: interview.status,
            });
        }
        let new_status = if approve {
            InterviewStatus::Scheduled
        } else {
            InterviewStatus::Cancelled
        };
        node.props
            .insert("status".to_owned(), to_json(&new_status)?);
        let mut trust = self.read_trust(ctx, &interview.topic).await?;
        if approve {
            trust.approved_unchanged = trust.approved_unchanged.saturating_add(1);
        } else {
            trust.changed_or_rejected = trust.changed_or_rejected.saturating_add(1);
        }
        let mut tx = self
            .graph
            .tx_on_behalf(&Self::system(ctx), &BranchName::main(), ctx.actor().clone())
            .await?;
        tx.put_node(node)?;
        tx.put_node(Self::trust_node(&interview.topic, trust)?)?;
        tx.commit_at(
            Cause::Interview(id),
            if approve {
                "approve interview"
            } else {
                "reject interview"
            },
            Vec::new(),
            now,
        )
        .await?;
        Ok(())
    }

    pub async fn approve(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        self.decide_approval(ctx, interview, true, now).await
    }

    pub async fn reject(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        self.decide_approval(ctx, interview, false, now).await
    }

    pub async fn decline(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        let (mut node, iv) = self.load(ctx, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        if !matches!(
            iv.status,
            InterviewStatus::Scheduled | InterviewStatus::AwaitingApproval
        ) {
            return Err(InterviewError::WrongStatus {
                expected: "Scheduled or AwaitingApproval",
                found: iv.status,
            });
        }
        node.props
            .insert("status".to_owned(), to_json(&InterviewStatus::Declined)?);
        let mut tx = self.tx_for(ctx, &node.labels).await?;
        tx.put_node(node)?;
        tx.commit_at(
            Cause::Interview(interview),
            "decline interview",
            Vec::new(),
            now,
        )
        .await?;
        Ok(())
    }

    /// Asks the model for the next interviewer message given the stored transcript.
    async fn next_turn(&self, ctx: &TenantCtx, id: InterviewId) -> Result<TurnOut, InterviewError> {
        let (node, iv) = self.load(ctx, id).await?;
        let view = self.graph.view(&Self::system(ctx), &Ref::main()).await?;
        self.ask_model(&view, &iv, &transcript_of(&node)).await
    }

    /// The one place the interviewer prompt is built and sent: the briefing (language, topic,
    /// the questions the interview is about), then `entries` as alternating turns, ending with
    /// the last of them. `view` is the graph the questions and reply sources are read from.
    async fn ask_model(
        &self,
        view: &ko_graph::View,
        iv: &Interview,
        entries: &[Value],
    ) -> Result<TurnOut, InterviewError> {
        let id = iv.id;
        let mut questions = Vec::new();
        for (_, q) in view.out(id.into(), Some(ABOUT)).await? {
            if q.ty.as_str() == "Question" {
                questions.push(Record::<Question>::from_node(&q)?.value.text);
            }
        }
        let mut briefing = format!(
            "Interview language: {}\nTopic: {}\nQuestions to cover:\n",
            iv.language, iv.topic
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
            if let Some(sid) = source_of(entry) {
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
        Ok(self.model.chat(request).await?.parse::<TurnOut>()?)
    }

    /// The interviewee opens the session and gets the first question.
    pub async fn start(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        consent_to_recording: bool,
        now: DateTime<Utc>,
    ) -> Result<Turn, InterviewError> {
        let (_, iv) = self.load(ctx, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        if iv.status != InterviewStatus::Scheduled {
            return Err(InterviewError::WrongStatus {
                expected: "Scheduled",
                found: iv.status,
            });
        }
        if iv.mode == InterviewMode::Voice && !consent_to_recording {
            return Err(InterviewError::ConsentRequired);
        }
        // Model first: a failure leaves the interview Scheduled and retryable.
        let out = self.next_turn(ctx, interview).await?;

        let (mut node, _) = self.load(ctx, interview).await?;
        node.props
            .insert("status".to_owned(), to_json(&InterviewStatus::Active)?);
        node.props
            .insert("consent_at".to_owned(), to_json(&Some(now))?);
        push_entry(
            &mut node,
            json!({ "speaker": "interviewer", "text": out.message }),
        );
        let mut tx = self.tx_for(ctx, &node.labels).await?;
        tx.put_node(node)?;
        tx.commit_at(
            Cause::Interview(interview),
            "start interview",
            Vec::new(),
            now,
        )
        .await?;

        // Proposed questions are now being asked.
        let sys = Self::system(ctx);
        let view = self.graph.view(&sys, &Ref::main()).await?;
        let mut tx = self
            .graph
            .tx_on_behalf(&sys, &BranchName::main(), ctx.actor().clone())
            .await?;
        for (_, q) in view.out(interview.into(), Some(ABOUT)).await? {
            if q.ty.as_str() != "Question" {
                continue;
            }
            let mut node = q.into_inner();
            if node.props.get("status") == Some(&json!("open")) {
                node.props
                    .insert("status".to_owned(), to_json(&QuestionStatus::Asked)?);
                tx.put_node(node)?;
            }
        }
        if !tx.is_empty() {
            tx.commit_at(
                Cause::Interview(interview),
                "questions asked",
                Vec::new(),
                now,
            )
            .await?;
        }
        Ok(Turn {
            interviewer: out.message,
            done: out.done,
        })
    }

    /// Scopes for a reply Source: the Tenant scope plus the Team scope of each team the
    /// interviewee belongs to (when such scopes exist). Never the personal profile scope.
    async fn reply_scopes(
        &self,
        ctx: &TenantCtx,
        interviewee: PersonId,
    ) -> Result<BTreeSet<ScopeId>, InterviewError> {
        let view = self.graph.view(&Self::system(ctx), &Ref::main()).await?;
        let tenant = view
            .scope_for(&ScopeKind::Tenant)
            .ok_or(ko_graph::GraphError::UnknownScope(ScopeId::new()))?;
        let mut scopes = BTreeSet::from([tenant]);
        for (_, team) in view.out(interviewee.into(), Some(MEMBER_OF)).await? {
            let team_id = TeamId::from(team.id);
            if let Some(scope) = view.scope_for(&ScopeKind::Team(team_id)) {
                scopes.insert(scope);
            }
        }
        Ok(scopes)
    }

    /// The interviewee answers; the reply is stored as a Source and the next question returned.
    /// This is [`Sessions::store_reply`] and then [`Sessions::next_message`], in sequence.
    pub async fn reply(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        text: &str,
        language: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<Turn, InterviewError> {
        let reply = self
            .store_reply(ctx, interview, text, language, confidential, now)
            .await?;
        // The answer is durable; only now call the model.
        match self.next_message(ctx, interview, reply, now).await? {
            Some(turn) => Ok(turn),
            // Answered by someone else between the two halves (a queued job): their message
            // is the next one.
            None => self.answer_of(ctx, interview, reply).await,
        }
    }

    /// First half of a reply: checks the interviewee, that the interview is `Active` and not
    /// paused, and stores the person's words as a Source and in the transcript. No model call.
    /// Returns the Source, which names the reply to [`Sessions::next_message`].
    pub async fn store_reply(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        text: &str,
        language: &str,
        confidential: bool,
        now: DateTime<Utc>,
    ) -> Result<SourceId, InterviewError> {
        let (mut node, iv) = self.load(ctx, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        if iv.status != InterviewStatus::Active {
            return Err(InterviewError::WrongStatus {
                expected: "Active",
                found: iv.status,
            });
        }
        if is_paused_node(&node) {
            // A paused session takes no reply until it is resumed.
            return Err(InterviewError::WrongStatus {
                expected: "Active and not paused",
                found: iv.status,
            });
        }
        let mut labels = node.labels.clone();
        if confidential {
            labels.insert(confidential_label()?);
        }
        let source_scopes = self.reply_scopes(ctx, iv.interviewee).await?;
        let source_id = SourceId::new();
        let record = Record {
            value: Source {
                id: source_id,
                kind: SourceKind::InterviewTurn,
                uri: None,
                content: SourceContent::Inline {
                    text: text.to_owned(),
                    language: language.to_owned(),
                },
                author: Some(iv.interviewee),
                captured_at: now,
            },
            labels: labels.clone(),
            scopes: source_scopes,
        };
        push_entry(
            &mut node,
            json!({ "speaker": "interviewee", "source": source_id.to_string() }),
        );
        let mut tx = self.tx_for(ctx, &labels).await?;
        tx.add_source(record)?;
        tx.link(DERIVED_FROM, source_id.into(), interview.into());
        tx.put_node(node)?;
        tx.commit_at(
            Cause::Interview(interview),
            "interview reply",
            vec![source_id],
            now,
        )
        .await?;
        Ok(source_id)
    }

    /// Second half of a reply: asks the model for the interviewer's message after the stored
    /// reply `upto` (the model sees the transcript up to and including that reply, not later
    /// ones) and stores it right after that reply.
    ///
    /// Idempotent: when `upto` is not in the transcript, the interview is no longer `Active`,
    /// or the reply already has an interviewer message after it, nothing is asked and nothing
    /// is stored (`Ok(None)`). A failed model call stores nothing, so the call can be made
    /// again; a second call after success does not add a second message. The message is
    /// written pinned to the head it was checked against; when another commit overtakes the
    /// write it checks again.
    pub async fn next_message(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        upto: SourceId,
        now: DateTime<Utc>,
    ) -> Result<Option<Turn>, InterviewError> {
        let sys = Self::system(ctx);
        let store = self.graph.system_store(&sys)?;
        let head = store.resolve(&sys, &Ref::main()).await?;
        let view = self.graph.view(&sys, &Ref::Commit(head)).await?;
        let (node, iv) = Self::interview_in(&view, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        if iv.status != InterviewStatus::Active {
            return Ok(None);
        }
        let entries = transcript_of(&node);
        let Some(at) = entries.iter().position(|e| source_of(e) == Some(upto)) else {
            return Ok(None);
        };
        if entries.get(at + 1).is_some_and(is_interviewer) {
            return Ok(None);
        }
        let out = self.ask_model(&view, &iv, &entries[..=at]).await?;
        let actor = ctx.actor().clone();
        for _ in 0..HEAD_TRIES {
            let store = self.graph.system_store(&sys)?;
            let head = store.resolve(&sys, &Ref::main()).await?;
            let view = self.graph.view(&sys, &Ref::Commit(head.clone())).await?;
            let (mut node, iv) = Self::interview_in(&view, interview).await?;
            if iv.status != InterviewStatus::Active {
                return Ok(None);
            }
            let mut entries = transcript_of(&node);
            let Some(at) = entries.iter().position(|e| source_of(e) == Some(upto)) else {
                return Ok(None);
            };
            if entries.get(at + 1).is_some_and(is_interviewer) {
                return Ok(None);
            }
            entries.insert(
                at + 1,
                json!({ "speaker": "interviewer", "text": out.message, "done": out.done }),
            );
            node.props
                .insert("transcript".to_owned(), Value::Array(entries));
            let mut tx = self
                .graph
                .tx_on_behalf_at(&sys, &BranchName::main(), actor.clone(), &head)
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
                Ok(_) => {
                    return Ok(Some(Turn {
                        interviewer: out.message,
                        done: out.done,
                    }));
                }
                Err(ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })) => {
                    continue;
                }
                Err(e) => return Err(e.into()),
            }
        }
        Err(
            ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved {
                expected: "the head read".to_owned(),
                actual: "a newer head".to_owned(),
            })
            .into(),
        )
    }

    /// The interviewer message stored after reply `upto`, as a `Turn`.
    async fn answer_of(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        upto: SourceId,
    ) -> Result<Turn, InterviewError> {
        let (node, _) = self.load(ctx, interview).await?;
        let entries = transcript_of(&node);
        entries
            .iter()
            .position(|e| source_of(e) == Some(upto))
            .and_then(|at| entries.get(at + 1))
            .filter(|e| is_interviewer(e))
            .map(|e| Turn {
                interviewer: e
                    .get("text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned(),
                done: e.get("done").and_then(Value::as_bool) == Some(true),
            })
            .ok_or(InterviewError::UnknownInterview(interview))
    }

    /// Whether an active interview is paused (interviewee only).
    pub async fn is_paused(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
    ) -> Result<bool, InterviewError> {
        let (node, iv) = self.load(ctx, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        Ok(iv.status == InterviewStatus::Active && is_paused_node(&node))
    }

    /// Pauses an `Active` interview: it keeps its transcript but takes no reply until
    /// `resume`. Stored on the interview, so it survives a restart. Pausing a paused
    /// interview does nothing. Interviewee only.
    pub async fn pause(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        self.set_paused(ctx, interview, true, now).await
    }

    /// Lifts a pause. Resuming an interview that is not paused does nothing. Interviewee only.
    pub async fn resume(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        self.set_paused(ctx, interview, false, now).await
    }

    async fn set_paused(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        paused: bool,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        let (mut node, iv) = self.load(ctx, interview).await?;
        Self::require_interviewee(ctx, &iv)?;
        if iv.status != InterviewStatus::Active {
            return Err(InterviewError::WrongStatus {
                expected: "Active",
                found: iv.status,
            });
        }
        if is_paused_node(&node) == paused {
            return Ok(());
        }
        if paused {
            node.props.insert(PAUSED.to_owned(), Value::Bool(true));
        } else {
            node.props.remove(PAUSED);
        }
        let mut tx = self.tx_for(ctx, &node.labels).await?;
        tx.put_node(node)?;
        tx.commit_at(
            Cause::Interview(interview),
            if paused {
                "pause interview"
            } else {
                "resume interview"
            },
            Vec::new(),
            now,
        )
        .await?;
        Ok(())
    }

    /// Marks an earlier reply confidential (interviewee only).
    pub async fn mark_confidential(
        &self,
        ctx: &TenantCtx,
        source: SourceId,
        now: DateTime<Utc>,
    ) -> Result<(), InterviewError> {
        let view = self.graph.view(&Self::system(ctx), &Ref::main()).await?;
        let node = match view.node(source.into()).await? {
            Some(n) if n.ty.as_str() == "Source" => n.into_inner(),
            _ => return Err(ko_graph::GraphError::UnknownSource(source).into()),
        };
        let author = Record::<Source>::from_node(&node)?.value.author;
        match (author, ctx.principal_person()) {
            (Some(a), Some(p)) if a == p => {}
            _ => return Err(InterviewError::NotInterviewee),
        }
        let label = confidential_label()?;
        if node.labels.contains(&label) {
            return Ok(());
        }
        let mut node = node;
        node.labels.insert(label);
        let mut tx = self.tx_for(ctx, &node.labels).await?;
        tx.put_node(node)?;
        tx.commit_at(Cause::Human, "mark reply confidential", vec![source], now)
            .await?;
        Ok(())
    }

    /// Ends the session and returns the reply sources for the ingest pipeline.
    pub async fn complete(
        &self,
        ctx: &TenantCtx,
        interview: InterviewId,
        now: DateTime<Utc>,
    ) -> Result<Completed, InterviewError> {
        let (mut node, iv) = self.load(ctx, interview).await?;
        if !matches!(ctx.actor(), Actor::System) {
            Self::require_interviewee(ctx, &iv)?;
        }
        if iv.status != InterviewStatus::Active {
            return Err(InterviewError::WrongStatus {
                expected: "Active",
                found: iv.status,
            });
        }
        let sources: Vec<SourceId> = transcript_of(&node).iter().filter_map(source_of).collect();
        node.props
            .insert("status".to_owned(), to_json(&InterviewStatus::Completed)?);
        let mut tx = self.tx_for(ctx, &node.labels).await?;
        tx.put_node(node)?;
        let commit = tx
            .commit_at(
                Cause::Interview(interview),
                "complete interview",
                sources.clone(),
                now,
            )
            .await?;
        Ok(Completed {
            interview,
            sources,
            commit: Some(commit),
        })
    }
}
