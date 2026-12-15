//! Side chats on a turn, and bringing them back (spec 0231, ADR 0023 rule 4).
//!
//! A side chat is a thread with origin `Side`, anchored to one turn of its parent, whose
//! records live in the parent's own `People` scope: its audience is the parent's, always.
//! Sharing the parent shares it, unsharing hides it, and it cannot be shared on its own. Roles
//! come from the parent (`load_thread`). Asking in a side chat reads the parent's turns up to
//! the anchor as context (`ask.rs::prepare`). Bringing it back posts a short summary of its
//! readable turns into the parent, as a turn labelled with everything it summarises.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_answer::{Intent, Outcome};
use ko_graph::View;
use ko_kernel::{Actor, Cause, NodeId, PersonId, Record, ScopeId, TenantCtx};
use ko_models::{ChatRequest, Purpose};
use ko_store::StoreError;
use serde_json::json;

use crate::ask::{outcome_text, still_readable};
use crate::engine::{ChatEngine, TURN_OF, cut, person_of, record_of, retry, side_parent};
use crate::fork::drew_on;
use crate::types::{
    ChatError, FromSide, Origin, OriginKind, SideSummary, Thread, ThreadId, ThreadRole, Turn,
    TurnId,
};

/// Edge from a side chat's Thread to its parent's Thread.
pub(crate) const SIDE_OF: &str = "side_of";

/// How many times a bring-back asks for its summary again when the side chat's readable turns
/// changed while the model was writing it.
const SUMMARY_ROUNDS: usize = 3;

const MAX_FOCUS: usize = 12;

/// What a bring-back reads, at one commit.
struct BringPlan {
    parent: Record<Thread>,
    parent_scope: ScopeId,
    /// The side chat's turns the caller can read and still read in full (spec 0218).
    turns: Vec<Record<Turn>>,
}

#[derive(serde::Deserialize)]
struct SummaryOut {
    #[serde(default)]
    summary: String,
}

impl ChatEngine {
    /// Opens a side chat on the parent's turn `at`, owned by the caller (owner or participant
    /// of the parent, reading `at`). It has no members of its own and lives in the parent's
    /// scope. A side chat of a side chat is `UnknownTurn`.
    pub async fn open_side(
        &self,
        ctx: &TenantCtx,
        parent: ThreadId,
        at: TurnId,
        now: DateTime<Utc>,
    ) -> Result<Thread, ChatError> {
        let person = person_of(ctx)?;
        let id = ThreadId::new();
        retry(|| async {
            let (sys, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let user = self.user_view_at(ctx, &sys).await?;
            let rec = user
                .record::<Thread>(parent.into())
                .await?
                .ok_or(ChatError::UnknownThread(parent))?
                .into_inner();
            // No side chat of a side chat.
            if side_parent(&rec.value).is_some() {
                return Err(ChatError::UnknownTurn(at));
            }
            match rec.value.role_of(person) {
                None => return Err(ChatError::UnknownThread(parent)),
                Some(ThreadRole::Viewer) => return Err(ChatError::ReadOnly),
                Some(_) => {}
            }
            let turn = user
                .record::<Turn>(at.into())
                .await?
                .ok_or(ChatError::UnknownTurn(at))?
                .into_inner();
            if turn.value.thread != parent {
                return Err(ChatError::UnknownTurn(at));
            }
            let scope = Self::thread_scope(&sys, &rec)?;
            let thread = Thread {
                id,
                title: String::new(),
                owner: person,
                participants: BTreeSet::new(),
                viewers: BTreeSet::new(),
                summary: None,
                summarised_through: 0,
                created_at: now,
                updated_at: now,
                origin: Some(Origin {
                    kind: OriginKind::Side,
                    parent,
                    turn: at,
                    at_index: turn.value.index,
                    audience: None,
                }),
            };
            // The parent's own scope: the side chat follows its sharing.
            tx.put(Record::new(thread.clone()).with_scope(scope))?;
            tx.link(SIDE_OF, id.into(), parent.into());
            tx.commit_at(Cause::Human, "open side chat", Vec::new(), now)
                .await?;
            Ok(thread)
        })
        .await
    }

    /// The side chats of `parent`, as `view` reads them (a system view: the caller decides
    /// what each reader may see).
    pub(crate) async fn sides_in(
        &self,
        view: &View,
        parent: ThreadId,
    ) -> Result<Vec<Record<Thread>>, ChatError> {
        let mut out = Vec::new();
        for (_, node) in view.inn(parent.into(), Some(SIDE_OF)).await? {
            if node.ty.as_str() != <Thread as ko_kernel::KernelType>::TYPE {
                continue;
            }
            let rec = record_of::<Thread>(&node)?;
            if side_parent(&rec.value) == Some(parent) {
                out.push(rec);
            }
        }
        Ok(out)
    }

    /// The side chats of `parent` the caller can read, with their anchor and the number of
    /// their turns the caller can read, newest activity first.
    pub async fn sides_of(
        &self,
        ctx: &TenantCtx,
        parent: ThreadId,
    ) -> Result<Vec<SideSummary>, ChatError> {
        self.load_thread(ctx, parent).await?;
        let user = self.user_view(ctx).await?.with_memo();
        let sys = self.sys_view(ctx).await?;
        let mut out = Vec::new();
        for side in self.sides_in(&sys, parent).await? {
            let Some(rec) = user.record::<Thread>(side.value.id.into()).await? else {
                continue;
            };
            let Some(anchor) = rec.value.origin.as_ref().map(|o| o.turn) else {
                continue;
            };
            let mut turns = 0;
            for t in self.turns_of(&sys, side.value.id).await? {
                if user.node(t.value.id.into()).await?.is_some() {
                    turns += 1;
                }
            }
            out.push(SideSummary {
                thread: rec.value.clone(),
                anchor,
                turns,
            });
        }
        out.sort_by(|a, b| {
            b.thread
                .updated_at
                .cmp(&a.thread.updated_at)
                .then(b.thread.id.cmp(&a.thread.id))
        });
        Ok(out)
    }

    /// Posts a short summary of the side chat's turns the caller can read into its parent, as
    /// a new turn of the parent asked by the caller (owner or participant).
    pub async fn bring_back(
        &self,
        ctx: &TenantCtx,
        side: ThreadId,
        now: DateTime<Utc>,
    ) -> Result<Turn, ChatError> {
        let person = person_of(ctx)?;
        let turn_id = TurnId::new();
        for _ in 0..SUMMARY_ROUNDS {
            let sys = self.sys_view(ctx).await?;
            let user = self.user_view_at(ctx, &sys).await?;
            let plan = self.bring_plan(&sys, &user, person, side).await?;
            let text = self.summarise_side(&plan.turns).await?;
            if text.is_empty() {
                return Err(ChatError::NothingToBring);
            }
            let summarised: Vec<TurnId> = plan.turns.iter().map(|t| t.value.id).collect();
            let text = &text;
            let summarised = &summarised;
            let written = retry(|| async move {
                let (sys, tx) = self.begin(ctx, Actor::Person(person)).await?;
                let user = self.user_view_at(ctx, &sys).await?;
                let plan = self.bring_plan(&sys, &user, person, side).await?;
                let now_turns: Vec<TurnId> = plan.turns.iter().map(|t| t.value.id).collect();
                // The readable turns changed while the summary was written: it may hold what
                // the caller can no longer read, or miss what they now can. Ask again.
                if &now_turns != summarised {
                    return Ok(None);
                }
                self.write_bring_back(&sys, tx, person, side, turn_id, &plan, text, now)
                    .await
                    .map(Some)
            })
            .await?;
            if let Some(turn) = written {
                return Ok(turn);
            }
        }
        Err(StoreError::Backend("the side chat kept changing during the bring-back".into()).into())
    }

    /// Reads the side chat, its parent and the turns to summarise. `user` is the caller's view,
    /// `sys` the system's, both at the same commit.
    async fn bring_plan(
        &self,
        sys: &View,
        user: &View,
        person: PersonId,
        side: ThreadId,
    ) -> Result<BringPlan, ChatError> {
        let rec = user
            .record::<Thread>(side.into())
            .await?
            .ok_or(ChatError::UnknownThread(side))?
            .into_inner();
        let parent = match side_parent(&rec.value) {
            Some(p) => p,
            None if rec.value.role_of(person).is_some() => return Err(ChatError::NotASide),
            None => return Err(ChatError::UnknownThread(side)),
        };
        let parent = user
            .record::<Thread>(parent.into())
            .await?
            .ok_or(ChatError::UnknownThread(side))?
            .into_inner();
        match parent.value.role_of(person) {
            None => return Err(ChatError::UnknownThread(side)),
            Some(ThreadRole::Viewer) => return Err(ChatError::ReadOnly),
            Some(_) => {}
        }
        let parent_scope = Self::thread_scope(sys, &parent)?;
        let mut turns = Vec::new();
        for t in self.turns_of(sys, side).await? {
            if user.node(t.value.id.into()).await?.is_some()
                && still_readable(user, &t.value).await?
            {
                turns.push(t);
            }
        }
        if turns.is_empty() {
            return Err(ChatError::NothingToBring);
        }
        Ok(BringPlan {
            parent,
            parent_scope,
            turns,
        })
    }

    /// One `Purpose::Summary` call over the turns to bring back. Returns the trimmed text.
    async fn summarise_side(&self, turns: &[Record<Turn>]) -> Result<String, ChatError> {
        let mut prompt = String::from("The side conversation:\n");
        for t in turns {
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
                "You summarise a side conversation between people and a company knowledge \
assistant, to post it back into the main conversation it branched off. Write one summary of at \
most 120 words of what was worked out. Reply with JSON only.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } },
                "required": ["summary"]
            }))
            .with_max_tokens(500);
        let reply = self.models.chat.chat(request).await?;
        let out: SummaryOut = reply.parse()?;
        Ok(out.summary.trim().to_owned())
    }

    /// One commit: the new parent turn, its edge, and the parent's `updated_at`.
    #[allow(clippy::too_many_arguments)]
    async fn write_bring_back(
        &self,
        sys: &View,
        mut tx: ko_graph::Tx,
        person: PersonId,
        side: ThreadId,
        turn_id: TurnId,
        plan: &BringPlan,
        text: &str,
        now: DateTime<Utc>,
    ) -> Result<Turn, ChatError> {
        let parent = plan.parent.value.id;
        let index = self.turns_of(sys, parent).await?.len();
        let ids: Vec<NodeId> = plan.turns.iter().map(|t| t.value.id.into()).collect();
        // The union of the labels of the turns summarised, and their restrictive scopes (the
        // parent's own scope among them).
        let (labels, mut scopes) = self.restrictions(sys, &ids).await?;
        scopes.insert(plan.parent_scope);
        let mut focus: Vec<NodeId> = Vec::new();
        let mut askers = BTreeSet::new();
        let mut drew = Vec::new();
        for t in &plan.turns {
            askers.insert(t.value.asker);
            for f in &t.value.focus {
                if !focus.contains(f) && focus.len() < MAX_FOCUS {
                    focus.push(*f);
                }
            }
            if let Outcome::Answered(a) = &t.value.outcome {
                drew.push(drew_on(a));
            }
        }
        let turn = Turn {
            id: turn_id,
            thread: parent,
            index,
            asker: person,
            message: String::new(),
            standalone_question: String::new(),
            intent: Intent::Other,
            noted: None,
            steps: Vec::new(),
            outcome: Outcome::Noted {
                text: text.to_owned(),
            },
            focus,
            at: now,
            from_side: Some(FromSide {
                thread: side,
                askers,
                drew_on: drew,
            }),
        };
        tx.put(Record {
            value: turn.clone(),
            labels,
            scopes,
        })?;
        tx.link(TURN_OF, turn_id.into(), parent.into());
        let mut updated = sys
            .record::<Thread>(parent.into())
            .await?
            .ok_or(ChatError::UnknownThread(side))?
            .into_inner();
        updated.value.updated_at = now;
        tx.put(updated)?;
        tx.commit_at(Cause::Human, "bring back side chat", Vec::new(), now)
            .await?;
        Ok(turn)
    }
}
