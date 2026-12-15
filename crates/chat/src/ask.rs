//! Asking in a thread: context from what the asker may read, storing the turn, summarising.

use async_trait::async_trait;
use chrono::{DateTime, Utc};
use ko_answer::{
    AskContext, CollectSteps, Intent, Outcome, PriorTurn, Step, StepSink, answer_sources_readable,
};
use ko_graph::View;
use ko_kernel::{Actor, Cause, Claim, KernelType, NodeId, Pack, PersonId, Record, TenantCtx};
use ko_models::{ChatRequest, Purpose, cosine};
use serde_json::json;

use crate::engine::{ChatEngine, TURN_OF, cut, det_id, person_of, record_of, retry, title_from};
use crate::threads::summary_id;
use crate::types::{
    Asked, CaptureProposal, ChatError, Memory, ProposalId, ProposalKind, ProposalStatus, Stop,
    Thread, ThreadId, ThreadRole, ThreadSummary, TopicStats, Turn, TurnId,
};

const TITLE_CHARS: usize = 60;
const MAX_FOCUS: usize = 12;

/// Forwards steps to the caller's sink and keeps a copy for the stored turn.
struct Tee<'a> {
    inner: &'a dyn StepSink,
    seen: CollectSteps,
}

#[async_trait]
impl StepSink for Tee<'_> {
    async fn emit(&self, step: Step) {
        self.seen.emit(step.clone()).await;
        self.inner.emit(step).await;
    }
}

/// A short, content-free description of a failure, for logs.
pub(crate) fn chat_error_kind(e: &ChatError) -> String {
    match e {
        ChatError::Model(m) | ChatError::Answer(ko_answer::AnswerError::Model(m)) => {
            ko_answer::model_error_kind(m)
        }
        ChatError::Graph(_) | ChatError::Store(_) => "store".to_owned(),
        _ => "other".to_owned(),
    }
}

/// The text of an outcome, as shown in a conversation.
pub(crate) fn outcome_text(outcome: &Outcome) -> String {
    match outcome {
        Outcome::Answered(a) => a.text.clone(),
        Outcome::Clarify(q) => q.clone(),
        Outcome::Unanswered { text, .. } | Outcome::Noted { text } => text.clone(),
    }
}

/// Whether the person may still read everything a turn's answer drew on (spec 0218). A turn
/// that is not an answer drew on no claim.
pub(crate) async fn still_readable(view: &View, turn: &Turn) -> Result<bool, ChatError> {
    // A turn that brought a side chat back (spec 0231) summarises answers: it is readable in
    // full only while everything they drew on is.
    if let Some(side) = &turn.from_side {
        for a in &side.drew_on {
            if !answer_sources_readable(view, a).await? {
                return Ok(false);
            }
        }
    }
    match &turn.outcome {
        Outcome::Answered(a) => Ok(answer_sources_readable(view, a).await?),
        _ => Ok(true),
    }
}

/// What `ask` read before calling the answer engine.
struct Prepared {
    context: AskContext,
    /// Stored nodes (history turns, summary) whose content shaped the answer: the new turn
    /// must carry their labels too.
    sources: Vec<NodeId>,
}

impl ChatEngine {
    /// Asks in a thread as the caller. Owner and participants only.
    pub async fn ask(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        message: &str,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, ChatError> {
        self.ask_stoppable(ctx, thread, message, sink, &Stop::new(), now)
            .await
    }

    /// [`ChatEngine::ask`] that `stop` can stop (spec 0229). A stop before the answer engine
    /// returned, or after it returned and before the turn began to be stored, is
    /// [`ChatError::Stopped`] and stores nothing. Once storing began the stop no longer counts:
    /// the turn is stored and the ask ends as usual.
    pub async fn ask_stoppable(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        message: &str,
        sink: &dyn StepSink,
        stop: &Stop,
        now: DateTime<Utc>,
    ) -> Result<Asked, ChatError> {
        let person = person_of(ctx)?;
        let message = message.trim();
        if message.is_empty() {
            return Err(ChatError::EmptyMessage);
        }
        let (_, role) = self.load_thread(ctx, thread).await?;
        if role == ThreadRole::Viewer {
            return Err(ChatError::ReadOnly);
        }
        if stop.is_stopped() {
            return Err(ChatError::Stopped);
        }

        let tee = Tee {
            inner: sink,
            seen: CollectSteps::new(),
        };
        // The reading and the answer race the stop: a stop drops them where they are.
        let work = async {
            let prepared = self.prepare(ctx, person, thread, message).await?;
            let asked = self
                .answers
                .ask_with(ctx, message, &prepared.context, &tee, now)
                .await?;
            Ok::<_, ChatError>((prepared, asked))
        };
        let (prepared, asked) = tokio::select! {
            biased;
            () = stop.stopped() => return Err(ChatError::Stopped),
            done = work => done?,
        };
        // The point of no return: a stop that came first wins and nothing is stored.
        if !stop.begin_storing() {
            return Err(ChatError::Stopped);
        }
        let steps = tee.seen.steps();

        let turn_id = TurnId::new();
        let proposal_id = ProposalId::new();
        let (turn, capture) = retry(|| {
            self.store_turn(
                ctx,
                person,
                thread,
                (turn_id, proposal_id),
                message,
                &asked,
                &steps,
                &prepared.sources,
                now,
            )
        })
        .await?;
        // Best effort: a summary failure never fails the question.
        if let Err(e) = self.summarise(ctx, thread, now).await {
            tracing::warn!(
                purpose = "summary",
                error_kind = %chat_error_kind(&e),
                "summary failed; the turn is kept without one"
            );
        }
        Ok(Asked { turn, capture })
    }

    /// History, summary, focus and memories: only what `person` may read.
    async fn prepare(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        thread: ThreadId,
        message: &str,
    ) -> Result<Prepared, ChatError> {
        // Remembers what it read for this one question: the checks below read the same
        // claims, conflicts and packs for several turns.
        let user = self.user_view(ctx).await?.with_memo();
        let sys = self.sys_view(ctx).await?;
        let mut visible = Vec::new();
        for t in self.turns_of(&sys, thread).await? {
            if user.node(t.value.id.into()).await?.is_some() {
                visible.push(t.value);
            }
        }
        let side = user
            .record::<Thread>(thread.into())
            .await?
            .and_then(|t| t.value.origin.clone())
            .filter(|o| o.kind == crate::types::OriginKind::Side);
        // A side chat (spec 0231) reads its parent up to the anchor first: the parent's turns
        // the asker can read and still read in full (spec 0218), then its own turns.
        let mut sequence: Vec<Turn> = Vec::new();
        if let Some(origin) = &side {
            for t in self.turns_of(&sys, origin.parent).await? {
                if t.value.index <= origin.at_index
                    && user.node(t.value.id.into()).await?.is_some()
                    && still_readable(&user, &t.value).await?
                {
                    sequence.push(t.value);
                }
            }
        }
        let own_from = sequence.len();
        sequence.extend(visible);
        let keep = self.config.history_turns;
        let split = sequence.len().saturating_sub(keep);
        let (before, window) = sequence.split_at(split);
        let mut recent: Vec<&Turn> = window.iter().collect();
        // A side chat always keeps its anchor.
        if let Some(origin) = &side
            && let Some(anchor) = before.iter().find(|t| t.id == origin.turn)
        {
            if keep > 0 && recent.len() >= keep {
                recent.remove(0);
            }
            recent.insert(0, anchor);
        }
        // The thread's own turns that are not in the window: its summary covers them.
        let older: Vec<&Turn> = sequence[own_from..]
            .iter()
            .filter(|t| !recent.iter().any(|r| r.id == t.id))
            .collect();
        // A turn's labels were fixed when it was written. An answer built on a claim the
        // person can no longer read (relabelled, erased) is not shown to the model again
        // (spec 0218): it may hold that claim's text.
        let mut kept: Vec<&Turn> = Vec::with_capacity(recent.len());
        for t in recent {
            if still_readable(&user, t).await? {
                kept.push(t);
            }
        }
        let history: Vec<PriorTurn> = kept
            .iter()
            .map(|t| PriorTurn {
                question: t.message.clone(),
                answer: cut(
                    &outcome_text(&t.outcome),
                    self.config.answer_chars_in_history,
                ),
            })
            .collect();
        let mut sources: Vec<NodeId> = kept.iter().map(|t| t.id.into()).collect();

        // Readable only if every turn it covers is readable: its labels are their union.
        // The summary folds the older turns' answers together, so it is left out when any of
        // them is no longer readable in full (spec 0218).
        let mut summary = self.visible_summary(&user, thread).await?;
        if summary.is_some() {
            for t in older.iter().copied() {
                if !still_readable(&user, t).await? {
                    summary = None;
                    break;
                }
            }
        }
        if summary.is_some() {
            sources.push(summary_id(thread));
        }
        // A new chat from here carries a summary of the chat it came from (spec 0227): given
        // before the thread's own summary, and a basis of the turn, when the asker may read it.
        let carried = self.visible_carried(&user, thread).await?;
        if carried.is_some() {
            sources.push(crate::fork::carried_id(thread));
        }
        let summary = match (carried, summary) {
            (Some(c), s) => Some(Self::carried_context(
                &c.text,
                s.as_ref().map(|s| s.text.as_str()),
            )),
            (None, s) => s.map(|s| s.text),
        };

        // Focus and the last subjects come from the whole sequence (for a side chat, the
        // parent's turns up to the anchor too).
        let mut focus: Vec<NodeId> = Vec::new();
        for t in sequence.iter().rev() {
            for f in &t.focus {
                if !focus.contains(f) && focus.len() < MAX_FOCUS {
                    focus.push(*f);
                }
            }
        }

        // The subjects of the most recent answered turn (spec 0061), for a follow-up that
        // refers back and still names nothing after the router's second attempt.
        let last_subjects: Vec<NodeId> = sequence
            .iter()
            .rev()
            .find(|t| matches!(t.outcome, Outcome::Answered(_)) && !t.focus.is_empty())
            .map(|t| t.focus.iter().take(MAX_FOCUS).copied().collect())
            .unwrap_or_default();

        let memories = self.relevant_memories(&user, person, message).await?;
        Ok(Prepared {
            context: AskContext {
                history,
                summary,
                focus,
                last_subjects,
                memories,
                queue_unanswered: true,
            },
            sources,
        })
    }

    /// Up to `memories_in_context` of the person's own memories, most similar to the message.
    async fn relevant_memories(
        &self,
        user: &View,
        person: PersonId,
        message: &str,
    ) -> Result<Vec<String>, ChatError> {
        if self.config.memories_in_context == 0 || !self.memory_on(user, person).await? {
            return Ok(Vec::new());
        }
        // Only this person's Memory nodes (one by-property read on `person`), not every
        // memory of the tenant; the view still shows only what the asker may read.
        let mut memories: Vec<Memory> = Vec::new();
        for n in user
            .nodes_by_prop(
                &ko_kernel::TypeName::new(Memory::TYPE),
                "person",
                &serde_json::to_value(person)
                    .map_err(|e| ko_kernel::KernelError::Decode(e.to_string()))?,
            )
            .await?
        {
            let m = record_of::<Memory>(&n)?.value;
            if m.person == person {
                memories.push(m);
            }
        }
        if memories.is_empty() {
            return Ok(Vec::new());
        }
        // Newest first, so ties favour recent memories.
        memories.sort_by(|a, b| b.updated_at.cmp(&a.updated_at).then(b.id.cmp(&a.id)));
        let mut texts = vec![message.to_owned()];
        texts.extend(memories.iter().map(|m| m.text.clone()));
        let vecs = self.models.embedder.embed(&texts).await?;
        let Some((q, rest)) = vecs.split_first() else {
            return Ok(Vec::new());
        };
        let mut scored: Vec<(f32, usize)> = rest
            .iter()
            .enumerate()
            .map(|(i, v)| (cosine(q, v), i))
            .collect();
        scored.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.cmp(&b.1)));
        scored.truncate(self.config.memories_in_context);
        Ok(scored
            .into_iter()
            .filter_map(|(_, i)| memories.get(i).map(|m| m.text.clone()))
            .collect())
    }

    /// One commit: the turn (labelled by what it cites), the thread update, topic counters
    /// and, for a stated fact or correction, an offer to save it.
    #[allow(clippy::too_many_arguments)]
    async fn store_turn(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        thread: ThreadId,
        ids: (TurnId, ProposalId),
        message: &str,
        asked: &ko_answer::Asked,
        steps: &[Step],
        sources: &[NodeId],
        now: DateTime<Utc>,
    ) -> Result<(Turn, Option<CaptureProposal>), ChatError> {
        let (turn_id, proposal_id) = ids;
        let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
        let rec = view
            .record::<Thread>(thread.into())
            .await?
            .ok_or(ChatError::UnknownThread(thread))?
            .into_inner();
        let scope = Self::thread_scope(&view, &rec)?;
        let index = self.turns_of(&view, thread).await?.len();

        // What this turn's labels derive from (spec 0034, change 12): the history turns and
        // summary used as context, the claims it cited, the conflicts it reported, and the
        // claims and conflicts actually present in the pack summaries the composer was given.
        // A pack's own labels are the clearance profile it was built for, not its content, so
        // they are not used. When in doubt the turn stays hidden: these only ever add labels.
        let mut basis: Vec<NodeId> = sources.to_vec();
        // Nodes that only contribute restrictive scopes (private / people scopes), never labels:
        // the packs loaded and the focus entities, which are stored as ids only.
        let mut scope_only: Vec<NodeId> = asked.focus.clone();
        let mut subjects: Vec<NodeId> = Vec::new();
        if let Outcome::Answered(a) = &asked.outcome {
            basis.extend(a.citations.iter().map(|c| NodeId::from(c.claim)));
            basis.extend(a.open_conflicts.iter().map(|c| NodeId::from(*c)));
            for p in &a.packs_used {
                let pid = NodeId::from(*p);
                scope_only.push(pid);
                if let Some(pack) = view.record::<Pack>(pid).await? {
                    basis.extend(pack.value.citations.iter().map(|c| NodeId::from(*c)));
                    basis.extend(pack.value.open_conflicts.iter().map(|c| NodeId::from(*c)));
                }
            }
            for c in &a.citations {
                if let Some(claim) = view.record::<Claim>(NodeId::from(c.claim)).await?
                    && !subjects.contains(&claim.value.subject)
                {
                    subjects.push(claim.value.subject);
                }
            }
        }
        let (labels, mut scopes) = self.restrictions(&view, &basis).await?;
        let (_, extra_scopes) = self.restrictions(&view, &scope_only).await?;
        scopes.extend(extra_scopes);
        scopes.insert(scope);

        let mut focus = asked.focus.clone();
        focus.truncate(MAX_FOCUS);
        let turn = Turn {
            id: turn_id,
            thread,
            index,
            asker: person,
            message: message.to_owned(),
            standalone_question: asked.standalone_question.clone(),
            intent: asked.intent,
            noted: asked.noted.clone(),
            steps: steps.to_vec(),
            outcome: asked.outcome.clone(),
            focus,
            at: now,
            from_side: None,
        };
        tx.put(Record {
            value: turn.clone(),
            labels,
            scopes,
        })?;
        tx.link(TURN_OF, turn_id.into(), thread.into());

        let mut updated = rec.clone();
        updated.value.updated_at = now;
        if updated.value.title.trim().is_empty() {
            updated.value.title = title_from(message, TITLE_CHARS);
        }
        tx.put(updated)?;

        // Topic counters: the subject only; no person, thread or wording.
        for subject in subjects {
            let id = det_id("topic", &subject.to_string());
            let count = match view.node(id).await? {
                Some(n) => record_of::<TopicStats>(&n)?.value.count,
                None => 0,
            };
            tx.put(
                Record::new(TopicStats {
                    id,
                    subject,
                    count: count + 1,
                })
                .with_labels(ko_kernel::LabelSet::from_labels([
                    ko_kernel::Label::new("internal")?,
                ])),
            )?;
        }

        // Offered, never saved: the proposal is private to the asker.
        let mut capture = None;
        if matches!(asked.intent, Intent::Statement | Intent::Correction)
            && let Some(text) = asked
                .noted
                .as_deref()
                .map(str::trim)
                .filter(|t| !t.is_empty())
        {
            let private = tx.ensure_scope(
                ko_kernel::ScopeKind::PersonPrivate(person),
                &format!("private:{person}"),
            )?;
            let proposal = CaptureProposal {
                id: proposal_id,
                thread,
                turn: turn_id,
                person,
                text: text.to_owned(),
                kind: ProposalKind::Statement,
                status: ProposalStatus::Offered,
            };
            tx.put(Record::new(proposal.clone()).with_scope(private))?;
            capture = Some(proposal);
        }
        tx.commit_at(Cause::Human, "chat turn", Vec::new(), now)
            .await?;
        Ok((turn, capture))
    }

    /// Folds turns older than the newest `history_turns` into the thread summary, once the
    /// thread is longer than twice that.
    async fn summarise(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        retry(|| async {
            let (view, mut tx) = self.begin(ctx, Actor::System).await?;
            let rec = view
                .record::<Thread>(thread.into())
                .await?
                .ok_or(ChatError::UnknownThread(thread))?
                .into_inner();
            let turns = self.turns_of(&view, thread).await?;
            let keep = self.config.history_turns;
            if turns.len() <= 2 * keep {
                return Ok(());
            }
            let fold_to = turns.len() - keep;
            let done = rec.value.summarised_through;
            if fold_to <= done {
                return Ok(());
            }
            let previous = match view.node(summary_id(thread)).await? {
                Some(n) if done > 0 => Some(record_of::<ThreadSummary>(&n)?.value.text),
                _ => None,
            };
            let mut prompt = String::new();
            if let Some(p) = &previous {
                prompt.push_str(&format!("Summary so far:\n{p}\n\n"));
            }
            prompt.push_str("New exchanges to fold in:\n");
            for t in &turns[done..fold_to] {
                prompt.push_str(&format!(
                    "User: {}\nAssistant: {}\n",
                    t.value.message,
                    cut(
                        &outcome_text(&t.value.outcome),
                        self.config.answer_chars_in_history
                    )
                ));
            }
            let request = ChatRequest::new(Purpose::Summary, prompt)
                .with_system(
                    "You keep a short running summary of a conversation between a person and a \
company knowledge assistant. Merge the summary so far with the new exchanges into one summary \
of at most 150 words: what was asked, what was established, and any open points. Reply with \
JSON only.",
                )
                .with_schema(json!({
                    "type": "object",
                    "properties": { "summary": { "type": "string" } },
                    "required": ["summary"]
                }))
                .with_max_tokens(600);
            let reply = self.models.chat.chat(request).await?;
            let out: SummaryOut = reply.parse()?;
            let text = out.summary.trim().to_owned();
            if text.is_empty() {
                return Ok(());
            }
            // Labels and restrictive scopes: the union over every turn the summary covers.
            let mut labels = ko_kernel::LabelSet::empty();
            let mut scopes = rec.scopes.clone();
            for t in &turns[..fold_to] {
                labels = labels.union(&t.labels);
                for s in &t.scopes {
                    scopes.insert(*s);
                }
            }
            tx.put(Record {
                value: ThreadSummary {
                    id: summary_id(thread),
                    thread,
                    text,
                    through: fold_to,
                },
                labels,
                scopes,
            })?;
            let mut updated = rec;
            updated.value.summarised_through = fold_to;
            tx.put(updated)?;
            tx.commit_at(Cause::Human, "summarise chat thread", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// The time of the newest stored turn in each of `threads` that the caller can read (spec
    /// 0229, the thread list's `last_turn_at`). A thread with none the caller can read, or one
    /// the caller is not in, is left out. Reads the turns newest first and stops at the first
    /// readable one.
    pub async fn last_turn_times(
        &self,
        ctx: &TenantCtx,
        threads: &[ThreadId],
    ) -> Result<std::collections::BTreeMap<ThreadId, DateTime<Utc>>, ChatError> {
        let person = person_of(ctx)?;
        let user = self.user_view(ctx).await?.with_memo();
        let sys = self.sys_view(ctx).await?;
        let mut out = std::collections::BTreeMap::new();
        for thread in threads {
            // Only a thread the caller is in: the system view below reads any thread.
            let member = user
                .record::<Thread>((*thread).into())
                .await?
                .is_some_and(|t| t.value.role_of(person).is_some());
            if !member {
                continue;
            }
            for t in self.turns_of(&sys, *thread).await?.iter().rev() {
                if user.node(t.value.id.into()).await?.is_some() {
                    out.insert(*thread, t.value.at);
                    break;
                }
            }
        }
        Ok(out)
    }

    /// How often each entity has been the subject of an answered question, most asked first.
    /// Needs a system ctx: the counters are internal.
    pub async fn popular_subjects(
        &self,
        ctx: &TenantCtx,
        limit: usize,
    ) -> Result<Vec<(NodeId, u64)>, ChatError> {
        let view = self.user_view(ctx).await?;
        let mut out = Vec::new();
        for n in view
            .nodes_of_type(&ko_kernel::TypeName::new(TopicStats::TYPE))
            .await?
        {
            let s = record_of::<TopicStats>(&n)?.value;
            out.push((s.subject, s.count));
        }
        out.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
        out.truncate(limit);
        Ok(out)
    }
}

#[derive(serde::Deserialize)]
struct SummaryOut {
    #[serde(default)]
    summary: String,
}
