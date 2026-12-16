//! Erasing the text a person wrote in chat (spec 0069).
//!
//! `ko-graph` erases the sources a person authored. The words they typed into chat are not
//! sources: they are in the turns they asked (in threads of any owner), in the summaries of
//! those threads, in the titles of the threads they own, and in their memories. This blanks
//! them to `[erased]` in a commit that carries an `ErasureMark`, so `Graph::purge_erased`
//! rewrites every older stored version too. Other people's turns in a shared thread are left
//! alone. Memories are blanked in that commit and deleted in the next, so that the purge reaches
//! their older versions (it only rewrites nodes that still exist after the marked commit).

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_answer::{Answered, Outcome, Step};
use ko_graph::{ERASED_STATEMENT, ErasureMark};
use ko_kernel::TypeName;
use ko_kernel::{BranchName, Cause, CommitId, KernelType, NodeId, PersonId, Record, TenantCtx};
use ko_policy::{Action, Resource};

use crate::engine::{ChatEngine, record_of, retry, sys_ctx};
use crate::threads::summary_id;
use crate::types::{
    CaptureProposal, CarriedSummary, ChatError, Feedback, Memory, Thread, ThreadId, ThreadSummary,
    Turn,
};

/// What [`ChatEngine::erase_person_text`] blanked. Ids and counts only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TextErasure {
    /// Turns the person asked that were blanked (question, rewritten question, answer text
    /// and quoted evidence), in threads of any owner, and turns that brought back a side chat
    /// in which they asked (spec 0231).
    pub turns: Vec<ko_kernel::NodeId>,
    /// Threads the person owns whose title was blanked.
    pub titles: usize,
    /// Thread summaries (of threads with a blanked turn) and carried summaries of new chats
    /// that cover a turn the person asked (spec 0227) that were blanked.
    pub summaries: usize,
    /// The person's memories that were deleted.
    pub memories: usize,
    /// The commits written (the marked blanking commit, then the memory deletion).
    pub commits: Vec<CommitId>,
}

fn e() -> String {
    ERASED_STATEMENT.to_owned()
}

fn blank_answered(a: &mut Answered) {
    a.text = e();
    for c in &mut a.citations {
        c.statement = e();
    }
    for name in &mut a.attachments_used {
        *name = e();
    }
}

fn blank_outcome(o: &mut Outcome) {
    match o {
        Outcome::Answered(a) => blank_answered(a),
        Outcome::Clarify(t) => *t = e(),
        Outcome::Unanswered { text, .. } | Outcome::Noted { text } => *text = e(),
    }
}

fn blank_step(s: &mut Step) {
    match s {
        Step::Ack { text } | Step::Unanswered { text, .. } | Step::Noted { text, .. } => {
            *text = e();
        }
        Step::Tool { detail, .. } => *detail = e(),
        Step::Clarify { question } => *question = e(),
        Step::Answer(a) => blank_answered(a),
    }
}

/// The turn with every word of the asker's and every quoted statement replaced.
pub(crate) fn blanked_turn(turn: &Turn) -> Turn {
    let mut t = turn.clone();
    t.message = e();
    t.standalone_question = e();
    if let Some(n) = &mut t.noted {
        *n = e();
    }
    t.steps.iter_mut().for_each(blank_step);
    blank_outcome(&mut t.outcome);
    t
}

/// Titles of threads made for Slack are `slack:{channel}:{ts}` (a key, not words).
fn is_key_title(title: &str) -> bool {
    title.starts_with("slack:")
}

impl ChatEngine {
    /// Blanks what `person` wrote in chat and deletes their memories (see the module doc).
    /// Allowed to whoever holds `Action::Erase` (admins) and to the system. Idempotent: a
    /// second call finds nothing to blank and writes nothing.
    pub async fn erase_person_text(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<TextErasure, ChatError> {
        let caller = self.graph.view(ctx, &ko_store::Ref::main()).await?;
        self.graph.authorizer().authorize(
            caller.principal(),
            Action::Erase,
            &Resource::of_type(Turn::TYPE),
            (),
        )?;
        let sys = sys_ctx(ctx);
        let mut out = TextErasure::default();
        let blank = retry(|| async {
            let view = self.sys_view(ctx).await?;
            let mut turns: Vec<Record<Turn>> = Vec::new();
            for n in view.nodes_of_type(&TypeName::new(Turn::TYPE)).await? {
                let rec = record_of::<Turn>(&n)?;
                // A turn that brought a side chat back (spec 0231) summarises its askers' words.
                let covers = rec.value.asker == person
                    || rec
                        .value
                        .from_side
                        .as_ref()
                        .is_some_and(|s| s.askers.contains(&person));
                if covers && blanked_turn(&rec.value) != rec.value {
                    turns.push(rec);
                }
            }
            let mut threads: Vec<Record<Thread>> = Vec::new();
            for n in view.nodes_of_type(&TypeName::new(Thread::TYPE)).await? {
                let rec = record_of::<Thread>(&n)?;
                let t = &rec.value;
                if t.owner == person
                    && !t.title.is_empty()
                    && t.title != ERASED_STATEMENT
                    && !is_key_title(&t.title)
                {
                    threads.push(rec);
                }
            }
            let touched: BTreeSet<ThreadId> = turns.iter().map(|t| t.value.thread).collect();
            let mut summaries: Vec<Record<ThreadSummary>> = Vec::new();
            for thread in &touched {
                if let Some(n) = view.node(summary_id(*thread)).await?
                    && n.ty.as_str() == ThreadSummary::TYPE
                {
                    let rec = record_of::<ThreadSummary>(&n)?;
                    if rec.value.text != ERASED_STATEMENT {
                        summaries.push(rec);
                    }
                }
            }
            // The summary a new chat from here carries covers the turns of its askers.
            let mut carried: Vec<Record<CarriedSummary>> = Vec::new();
            for n in view
                .nodes_of_type(&TypeName::new(CarriedSummary::TYPE))
                .await?
            {
                let rec = record_of::<CarriedSummary>(&n)?;
                if rec.value.askers.contains(&person) && rec.value.text != ERASED_STATEMENT {
                    carried.push(rec);
                }
            }
            let mut memories: Vec<Record<Memory>> = Vec::new();
            for n in view.nodes_of_type(&TypeName::new(Memory::TYPE)).await? {
                let rec = record_of::<Memory>(&n)?;
                if rec.value.person == person {
                    memories.push(rec);
                }
            }
            if turns.is_empty()
                && threads.is_empty()
                && summaries.is_empty()
                && carried.is_empty()
                && memories.is_empty()
            {
                return Ok(None);
            }

            let mut tx = self
                .graph
                .tx_at(&sys, &BranchName::main(), view.commit())
                .await?;
            let mut blanked: Vec<NodeId> = Vec::new();
            let mut turn_ids = Vec::new();
            for mut rec in turns {
                rec.value = blanked_turn(&rec.value);
                blanked.push(rec.value.id.into());
                turn_ids.push(NodeId::from(rec.value.id));
                tx.put(rec)?;
            }
            let titles = threads.len();
            for mut rec in threads {
                rec.value.title = e();
                blanked.push(rec.value.id.into());
                tx.put(rec)?;
            }
            let summary_count = summaries.len() + carried.len();
            for mut rec in summaries {
                rec.value.text = e();
                blanked.push(rec.value.id);
                tx.put(rec)?;
            }
            for mut rec in carried {
                rec.value.text = e();
                blanked.push(rec.value.id);
                tx.put(rec)?;
            }
            let memory_ids: Vec<NodeId> = memories.iter().map(|m| m.value.id.into()).collect();
            for mut rec in memories {
                if rec.value.text != ERASED_STATEMENT {
                    rec.value.text = e();
                    blanked.push(rec.value.id.into());
                    tx.put(rec)?;
                }
            }
            if blanked.is_empty() {
                // Only memories that were blanked by an earlier call and not yet deleted.
                return Ok(Some((turn_ids, 0, 0, memory_ids, None)));
            }
            tx.put_node(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?)?;
            let commit = tx
                .commit_at(Cause::Human, "erase person's chat text", Vec::new(), now)
                .await?;
            Ok(Some((
                turn_ids,
                titles,
                summary_count,
                memory_ids,
                Some(commit.id),
            )))
        })
        .await?;
        let Some((turn_ids, titles, summaries, memory_ids, commit)) = blank else {
            return Ok(out);
        };
        out.turns = turn_ids;
        out.titles = titles;
        out.summaries = summaries;
        out.commits.extend(commit);
        if !memory_ids.is_empty() {
            let id = retry(|| async {
                let view = self.sys_view(ctx).await?;
                let mut tx = self
                    .graph
                    .tx_at(&sys, &BranchName::main(), view.commit())
                    .await?;
                for m in &memory_ids {
                    tx.delete_node(*m);
                }
                Ok(tx
                    .commit_at(Cause::Human, "delete person's memories", Vec::new(), now)
                    .await?
                    .id)
            })
            .await?;
            out.memories = memory_ids.len();
            out.commits.push(id);
        }
        Ok(out)
    }
}

/// What [`ChatEngine::erase_person_records`] blanked. Ids and counts only.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct RecordErasure {
    /// Capture proposals of the person whose text was blanked.
    pub capture_proposals: Vec<NodeId>,
    /// Feedback of the person whose comment was blanked.
    pub feedback: Vec<NodeId>,
    /// Carried summaries (spec 0227) covering the person whose thread was deleted: blanked in
    /// the marked commit when not blank yet, then deleted.
    pub carried_summaries: Vec<NodeId>,
    /// The commit that carries the erasure mark (`None` when nothing was blanked).
    pub commit: Option<CommitId>,
}

impl ChatEngine {
    /// Blanks the text of every `CaptureProposal` the person made or was offered and the comment
    /// of every `Feedback` they wrote (spec 0072), in one commit with an `ErasureMark`, so the
    /// purge rewrites the older stored versions. Ids, threads, turns, ratings, kinds and statuses
    /// stay. A proposal's `Correction` target is an id, not text. Needs `Action::Erase`
    /// (admins) or the system. Idempotent. Other people's records are not touched.
    pub async fn erase_person_records(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<RecordErasure, ChatError> {
        let caller = self.graph.view(ctx, &ko_store::Ref::main()).await?;
        self.graph.authorizer().authorize(
            caller.principal(),
            Action::Erase,
            &Resource::of_type(CaptureProposal::TYPE),
            (),
        )?;
        let sys = sys_ctx(ctx);
        let out = retry(|| async {
            let view = self.sys_view(ctx).await?;
            let mut proposals: Vec<Record<CaptureProposal>> = Vec::new();
            for n in view
                .nodes_of_type(&TypeName::new(CaptureProposal::TYPE))
                .await?
            {
                let rec = record_of::<CaptureProposal>(&n)?;
                if rec.value.person == person && rec.value.text != ERASED_STATEMENT {
                    proposals.push(rec);
                }
            }
            let mut feedback: Vec<Record<Feedback>> = Vec::new();
            for n in view.nodes_of_type(&TypeName::new(Feedback::TYPE)).await? {
                let rec = record_of::<Feedback>(&n)?;
                if rec.value.person == person
                    && rec
                        .value
                        .comment
                        .as_deref()
                        .is_some_and(|c| c != ERASED_STATEMENT)
                {
                    feedback.push(rec);
                }
            }
            // A carried summary goes with its thread; one whose thread is gone is removed here.
            let mut orphans: Vec<Record<CarriedSummary>> = Vec::new();
            for n in view
                .nodes_of_type(&TypeName::new(CarriedSummary::TYPE))
                .await?
            {
                let rec = record_of::<CarriedSummary>(&n)?;
                if rec.value.askers.contains(&person)
                    && view.node(rec.value.thread.into()).await?.is_none()
                {
                    orphans.push(rec);
                }
            }
            if proposals.is_empty() && feedback.is_empty() && orphans.is_empty() {
                return Ok(RecordErasure::default());
            }
            let mut tx = self
                .graph
                .tx_at(&sys, &BranchName::main(), view.commit())
                .await?;
            let mut out = RecordErasure::default();
            let mut blanked: Vec<NodeId> = Vec::new();
            for mut rec in proposals {
                rec.value.text = e();
                let id = NodeId::from(rec.value.id);
                blanked.push(id);
                out.capture_proposals.push(id);
                tx.put(rec)?;
            }
            for mut rec in feedback {
                rec.value.comment = Some(e());
                blanked.push(rec.value.id);
                out.feedback.push(rec.value.id);
                tx.put(rec)?;
            }
            for mut rec in orphans {
                out.carried_summaries.push(rec.value.id);
                if rec.value.text != ERASED_STATEMENT {
                    rec.value.text = e();
                    blanked.push(rec.value.id);
                    tx.put(rec)?;
                }
            }
            if !blanked.is_empty() {
                tx.put_node(ErasureMark::text(person, blanked, now.timestamp_millis()).to_node()?)?;
                let commit = tx
                    .commit_at(
                        Cause::Human,
                        "erase person's capture proposals and feedback",
                        Vec::new(),
                        now,
                    )
                    .await?;
                out.commit = Some(commit.id);
            }
            Ok(out)
        })
        .await?;
        // Deleted after the marked commit, so the purge still reaches their older versions.
        if !out.carried_summaries.is_empty() {
            let doomed = out.carried_summaries.clone();
            retry(|| async {
                let view = self.sys_view(ctx).await?;
                let mut tx = self
                    .graph
                    .tx_at(&sys, &BranchName::main(), view.commit())
                    .await?;
                for id in &doomed {
                    tx.delete_node(*id);
                }
                tx.commit_at(
                    Cause::Human,
                    "delete carried chat summaries",
                    Vec::new(),
                    now,
                )
                .await?;
                Ok(())
            })
            .await?;
        }
        Ok(out)
    }
}
