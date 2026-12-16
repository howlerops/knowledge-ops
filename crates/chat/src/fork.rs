//! Branch from here and New chat from here (spec 0227, ADR 0023 rules 1 to 3).
//!
//! A fork is a new thread, private to the person who made it. A branch copies the turns up to
//! the chosen one that the forker can read now (and whose answers they can still read); a new
//! chat from here carries a short summary of those turns instead. Copies and the carried summary
//! keep the labels of what they came from, and every restrictive scope of it except the parent
//! thread's own, which is replaced by the new thread's scope and, when the parent had other
//! members, by an audience scope of the parent's members at fork time. So sharing the fork
//! later never shows the parent conversation to anyone who was not in it.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_answer::{Answered, Outcome};
use ko_graph::View;
use ko_kernel::{
    Actor, Cause, KernelType, LabelSet, NodeId, PersonId, Record, Scope, ScopeId, ScopeKind,
    TenantCtx,
};
use ko_models::{ChatRequest, Purpose};
use ko_store::{Ref, StoreError};
use serde_json::json;

use crate::ask::{outcome_text, still_readable};
use crate::engine::{ChatEngine, TURN_OF, cut, det_id, person_of, record_of, retry};
use crate::threads::scope_name;
use crate::types::{
    CarriedSummary, ChatError, ForkMode, Forked, Origin, OriginKind, Thread, ThreadId, ThreadRole,
    Turn, TurnId,
};

/// How many times a new chat from here asks for its summary again when the turns it would
/// summarise changed while the model was writing it.
const SUMMARY_ROUNDS: usize = 3;

const CARRIED_PREFIX: &str = "Earlier, in the chat this one came from: ";

pub(crate) fn carried_id(thread: ThreadId) -> NodeId {
    det_id("carried", &thread.to_string())
}

fn audience_name(thread: ThreadId) -> String {
    format!("fork-audience:{thread}")
}

/// What a fork reads from the parent, at one commit.
struct Plan {
    members: BTreeSet<PersonId>,
    parent_scope: ScopeId,
    at_index: usize,
    /// The parent's turns up to `at` that the forker can read and whose answers they can
    /// still read, oldest first.
    carried: Vec<Record<Turn>>,
    left_out: usize,
}

/// The parts of an answer that say what it drew on, without any text.
pub(crate) fn drew_on(answered: &Answered) -> Answered {
    let mut a = answered.clone();
    a.text = String::new();
    for c in &mut a.citations {
        c.statement = String::new();
    }
    a.attachments_used.clear();
    a.model = None;
    a
}

#[derive(serde::Deserialize)]
struct SummaryOut {
    #[serde(default)]
    summary: String,
}

impl ChatEngine {
    /// Makes a new thread, owned by the caller, from `parent` at its turn `at`: a branch that
    /// copies the turns up to it, or a new chat that carries a summary of them. The caller must
    /// read the parent (any role) and the turn; nothing the caller cannot read is carried.
    pub async fn fork(
        &self,
        ctx: &TenantCtx,
        parent: ThreadId,
        at: TurnId,
        mode: ForkMode,
        now: DateTime<Utc>,
    ) -> Result<Forked, ChatError> {
        let person = person_of(ctx)?;
        let thread = ThreadId::new();
        let scope = ScopeId::new();
        let audience = ScopeId::new();
        let ids = (thread, scope, audience);
        match mode {
            ForkMode::Branch => {
                retry(|| async {
                    let (sys, tx) = self.begin(ctx, Actor::Person(person)).await?;
                    let user = self.user_view_at(ctx, &sys).await?;
                    let plan = self.fork_plan(&sys, &user, person, parent, at).await?;
                    if plan.carried.is_empty() {
                        return Err(ChatError::NothingToCarry);
                    }
                    self.write_fork(&sys, tx, person, parent, at, &plan, ids, None, now)
                        .await
                })
                .await
            }
            ForkMode::Split => {
                for _ in 0..SUMMARY_ROUNDS {
                    let sys = self.sys_view(ctx).await?;
                    let user = self.user_view_at(ctx, &sys).await?;
                    let plan = self.fork_plan(&sys, &user, person, parent, at).await?;
                    if plan.carried.is_empty() {
                        return Err(ChatError::NothingToCarry);
                    }
                    let text = self.summarise_for_fork(&plan.carried).await?;
                    if text.is_empty() {
                        return Err(ChatError::NothingToCarry);
                    }
                    let summarised: Vec<TurnId> = plan.carried.iter().map(|t| t.value.id).collect();
                    let text = &text;
                    let summarised = &summarised;
                    let written = retry(|| async move {
                        let (sys, tx) = self.begin(ctx, Actor::Person(person)).await?;
                        let user = self.user_view_at(ctx, &sys).await?;
                        let plan = self.fork_plan(&sys, &user, person, parent, at).await?;
                        let now_carried: Vec<TurnId> =
                            plan.carried.iter().map(|t| t.value.id).collect();
                        // The turns changed while the summary was written: it may hold what
                        // the forker can no longer read, or miss what they now can. Ask again.
                        if &now_carried != summarised {
                            return Ok(None);
                        }
                        self.write_fork(
                            &sys,
                            tx,
                            person,
                            parent,
                            at,
                            &plan,
                            ids,
                            Some(text.as_str()),
                            now,
                        )
                        .await
                        .map(Some)
                    })
                    .await?;
                    if let Some(forked) = written {
                        return Ok(forked);
                    }
                }
                Err(
                    StoreError::Backend("the conversation kept changing during the fork".into())
                        .into(),
                )
            }
        }
    }

    /// The caller's own view at the commit `sys` reads.
    pub(crate) async fn user_view_at(
        &self,
        ctx: &TenantCtx,
        sys: &View,
    ) -> Result<View, ChatError> {
        Ok(self
            .graph
            .view(ctx, &Ref::Commit(sys.commit().clone()))
            .await?
            .with_memo())
    }

    /// Reads the parent and the turns to carry. `user` is the forker's view, `sys` the system's,
    /// both at the same commit.
    async fn fork_plan(
        &self,
        sys: &View,
        user: &View,
        person: PersonId,
        parent: ThreadId,
        at: TurnId,
    ) -> Result<Plan, ChatError> {
        let rec = user
            .record::<Thread>(parent.into())
            .await?
            .ok_or(ChatError::UnknownThread(parent))?
            .into_inner();
        if rec.value.role_of(person).is_none() {
            return Err(ChatError::UnknownThread(parent));
        }
        // A side chat lives in its parent's scope; forking one is not offered (spec 0227).
        if rec
            .value
            .origin
            .as_ref()
            .is_some_and(|o| o.kind == OriginKind::Side)
        {
            return Err(ChatError::UnknownThread(parent));
        }
        let turn = user
            .record::<Turn>(at.into())
            .await?
            .ok_or(ChatError::UnknownTurn(at))?
            .into_inner();
        if turn.value.thread != parent {
            return Err(ChatError::UnknownTurn(at));
        }
        let at_index = turn.value.index;
        let parent_scope = Self::thread_scope(sys, &rec)?;
        let mut carried = Vec::new();
        let mut left_out = 0;
        for t in self.turns_of(sys, parent).await? {
            if t.value.index > at_index {
                continue;
            }
            if user.node(t.value.id.into()).await?.is_some()
                && still_readable(user, &t.value).await?
            {
                carried.push(t);
            } else {
                left_out += 1;
            }
        }
        Ok(Plan {
            members: rec.value.members(),
            parent_scope,
            at_index,
            carried,
            left_out,
        })
    }

    /// One `Purpose::Summary` call over the turns to carry. Returns the trimmed text.
    async fn summarise_for_fork(&self, turns: &[Record<Turn>]) -> Result<String, ChatError> {
        let mut prompt = String::from("The conversation so far:\n");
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
                "You summarise a conversation between a person and a company knowledge assistant \
for someone continuing it in a new chat. Write one summary of at most 150 words: what was asked, \
what was established, and any open points. Reply with JSON only.",
            )
            .with_schema(json!({
                "type": "object",
                "properties": { "summary": { "type": "string" } },
                "required": ["summary"]
            }))
            .with_max_tokens(600);
        let reply = self.models.chat.chat(request).await?;
        let out: SummaryOut = reply.parse()?;
        Ok(out.summary.trim().to_owned())
    }

    /// One commit: the scope(s), the thread, and the copies (Branch) or the carried summary
    /// (Split, when `summary` is given), with their edges.
    #[allow(clippy::too_many_arguments)]
    async fn write_fork(
        &self,
        sys: &View,
        mut tx: ko_graph::Tx,
        person: PersonId,
        parent: ThreadId,
        at: TurnId,
        plan: &Plan,
        (thread_id, scope, audience_id): (ThreadId, ScopeId, ScopeId),
        summary: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Forked, ChatError> {
        if sys.node(person.into()).await?.is_none() {
            return Err(ChatError::UnknownPerson(person));
        }
        let audience = (plan.members != BTreeSet::from([person])).then_some(audience_id);
        let thread = Thread {
            id: thread_id,
            title: String::new(),
            owner: person,
            participants: BTreeSet::new(),
            viewers: BTreeSet::new(),
            summary: None,
            summarised_through: 0,
            created_at: now,
            updated_at: now,
            origin: Some(Origin {
                kind: if summary.is_some() {
                    OriginKind::Split
                } else {
                    OriginKind::Branch
                },
                parent,
                turn: at,
                at_index: plan.at_index,
                audience,
            }),
        };
        // The thread's own scope, made as `create_thread` makes it: never shared.
        tx.put(
            Record::new(Scope {
                id: scope,
                kind: ScopeKind::People(thread.members()),
                name: scope_name(thread_id),
            })
            .with_scope(scope),
        )?;
        if let Some(a) = audience {
            tx.put(
                Record::new(Scope {
                    id: a,
                    kind: ScopeKind::People(plan.members.clone()),
                    name: audience_name(thread_id),
                })
                .with_scope(a),
            )?;
        }
        tx.put(Record::new(thread.clone()).with_scope(scope))?;

        // Every scope of the source except the parent thread's own, plus the new ones.
        let scopes_of = |src: &BTreeSet<ScopeId>| -> BTreeSet<ScopeId> {
            let mut out: BTreeSet<ScopeId> = src
                .iter()
                .copied()
                .filter(|s| *s != plan.parent_scope)
                .collect();
            out.insert(scope);
            out.extend(audience);
            out
        };

        match summary {
            None => {
                for (index, src) in plan.carried.iter().enumerate() {
                    let id = TurnId::new();
                    let copy = Turn {
                        id,
                        thread: thread_id,
                        index,
                        ..src.value.clone()
                    };
                    tx.put(Record {
                        value: copy,
                        labels: src.labels.clone(),
                        scopes: scopes_of(&src.scopes),
                    })?;
                    tx.link(TURN_OF, id.into(), thread_id.into());
                }
            }
            Some(text) => {
                let mut labels = LabelSet::empty();
                let mut src_scopes = BTreeSet::new();
                let mut askers = BTreeSet::new();
                let mut drew = Vec::new();
                for t in &plan.carried {
                    labels = labels.union(&t.labels);
                    src_scopes.extend(t.scopes.iter().copied());
                    askers.insert(t.value.asker);
                    if let Outcome::Answered(a) = &t.value.outcome {
                        drew.push(drew_on(a));
                    }
                }
                tx.put(Record {
                    value: CarriedSummary {
                        id: carried_id(thread_id),
                        thread: thread_id,
                        text: text.to_owned(),
                        askers,
                        drew_on: drew,
                    },
                    labels,
                    scopes: scopes_of(&src_scopes),
                })?;
            }
        }
        tx.commit_at(Cause::Human, "fork chat thread", Vec::new(), now)
            .await?;
        Ok(Forked {
            thread,
            carried: plan.carried.len(),
            left_out: plan.left_out,
        })
    }

    /// The carried summary of `thread`, when `view`'s reader may read it and may still read
    /// everything the summarised answers drew on (spec 0218).
    pub(crate) async fn visible_carried(
        &self,
        view: &View,
        thread: ThreadId,
    ) -> Result<Option<CarriedSummary>, ChatError> {
        let Some(node) = view.node(carried_id(thread)).await? else {
            return Ok(None);
        };
        if node.ty.as_str() != CarriedSummary::TYPE {
            return Ok(None);
        }
        let carried = record_of::<CarriedSummary>(&node)?.value;
        for a in &carried.drew_on {
            if !ko_answer::answer_sources_readable(view, a).await? {
                return Ok(None);
            }
        }
        Ok(Some(carried))
    }

    /// Branches and new chats made from `parent` that the caller can read, newest first.
    pub async fn forks_of(
        &self,
        ctx: &TenantCtx,
        parent: ThreadId,
    ) -> Result<Vec<(Thread, ThreadRole)>, ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        let mut out = Vec::new();
        for rec in view.records::<Thread>().await? {
            let is_fork = rec.value.origin.as_ref().is_some_and(|o| {
                o.parent == parent && matches!(o.kind, OriginKind::Branch | OriginKind::Split)
            });
            if !is_fork {
                continue;
            }
            if let Some(role) = rec.value.role_of(person) {
                out.push((rec.value.clone(), role));
            }
        }
        out.sort_by(|a, b| {
            b.0.updated_at
                .cmp(&a.0.updated_at)
                .then(b.0.id.cmp(&a.0.id))
        });
        Ok(out)
    }

    /// The summary a new chat from here carries, when the caller may read it.
    pub async fn carried(
        &self,
        ctx: &TenantCtx,
        thread: ThreadId,
    ) -> Result<Option<String>, ChatError> {
        self.load_thread(ctx, thread).await?;
        let view = self.user_view(ctx).await?;
        Ok(self.visible_carried(&view, thread).await?.map(|c| c.text))
    }

    /// The text `prepare` gives the answer engine for a fork's carried summary.
    pub(crate) fn carried_context(carried: &str, summary: Option<&str>) -> String {
        match summary {
            Some(s) => format!("{CARRIED_PREFIX}{carried}\n\n{s}"),
            None => format!("{CARRIED_PREFIX}{carried}"),
        }
    }
}
