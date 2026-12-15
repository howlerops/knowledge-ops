//! Threads: creation, listing, reading, sharing, deletion.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_graph::View;
use ko_kernel::TenantCtx;
use ko_kernel::{Actor, Cause, KernelType, NodeId, Person, PersonId, Record, Scope, ScopeKind};

use crate::engine::{ChatEngine, cut, det_id, person_of, record_of, retry, side_parent};
use crate::fork::carried_id;
use crate::types::{
    CaptureProposal, ChatError, Feedback, Thread, ThreadId, ThreadRole, ThreadSummary, ThreadView,
    Turn, TurnView,
};

pub(crate) fn summary_id(thread: ThreadId) -> NodeId {
    det_id("summary", &thread.to_string())
}

pub(crate) fn scope_name(thread: ThreadId) -> String {
    format!("thread:{thread}")
}

impl ChatEngine {
    /// Starts an empty thread owned by the caller, in a private scope of its own.
    pub async fn create_thread(
        &self,
        ctx: &TenantCtx,
        title: Option<&str>,
        now: DateTime<Utc>,
    ) -> Result<Thread, ChatError> {
        let owner = person_of(ctx)?;
        let title = title.map(|t| cut(t.trim(), 80)).unwrap_or_default();
        let thread = Thread {
            id: ThreadId::new(),
            title,
            owner,
            participants: BTreeSet::new(),
            viewers: BTreeSet::new(),
            summary: None,
            summarised_through: 0,
            created_at: now,
            updated_at: now,
            origin: None,
        };
        retry(|| self.create_once(ctx, &thread, now)).await?;
        Ok(thread)
    }

    async fn create_once(
        &self,
        ctx: &TenantCtx,
        thread: &Thread,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let (view, mut tx) = self.begin(ctx, Actor::Person(thread.owner)).await?;
        if view.node(thread.owner.into()).await?.is_none() {
            return Err(ChatError::UnknownPerson(thread.owner));
        }
        // A scope per thread, never shared between threads with the same members. The scope
        // node is itself private to the thread, so outsiders cannot even list its members.
        let scope = ko_kernel::ScopeId::new();
        tx.put(
            Record::new(Scope {
                id: scope,
                kind: ScopeKind::People(thread.members()),
                name: scope_name(thread.id),
            })
            .with_scope(scope),
        )?;
        tx.put(Record::new(thread.clone()).with_scope(scope))?;
        tx.commit_at(Cause::Human, "create chat thread", Vec::new(), now)
            .await?;
        Ok(())
    }

    /// The caller's threads, newest activity first.
    pub async fn list_threads(
        &self,
        ctx: &TenantCtx,
    ) -> Result<Vec<(Thread, ThreadRole)>, ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        let mut out = Vec::new();
        for rec in view.records::<Thread>().await? {
            // Side chats are listed under their parent (`sides_of`), never here (spec 0231).
            if side_parent(&rec.value).is_some() {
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

    /// The thread with the turns the caller may see; the others are `Hidden`.
    pub async fn thread(&self, ctx: &TenantCtx, id: ThreadId) -> Result<ThreadView, ChatError> {
        let (rec, role) = self.load_thread(ctx, id).await?;
        let mut thread = rec.value;
        let user = self.user_view(ctx).await?;
        thread.summary = self.visible_summary(&user, id).await?.map(|s| s.text);
        let sys = self.sys_view(ctx).await?;
        let mut turns = Vec::new();
        for t in self.turns_of(&sys, id).await? {
            if user.node(t.value.id.into()).await?.is_some() {
                turns.push(TurnView::Visible(t.value));
            } else {
                turns.push(TurnView::Hidden {
                    index: t.value.index,
                    asker: t.value.asker,
                    at: t.value.at,
                });
            }
        }
        Ok(ThreadView {
            thread,
            role,
            turns,
        })
    }

    /// The thread summary, if `view`'s reader may read it (so may read every turn it covers).
    pub(crate) async fn visible_summary(
        &self,
        view: &View,
        thread: ThreadId,
    ) -> Result<Option<ThreadSummary>, ChatError> {
        match view.node(summary_id(thread)).await? {
            Some(n) if n.ty.as_str() == ThreadSummary::TYPE => {
                Ok(Some(record_of::<ThreadSummary>(&n)?.value))
            }
            _ => Ok(None),
        }
    }

    /// The thread, when the caller may rename or delete it: its owner, and for a side chat
    /// (spec 0231) also its creator and the parent's owner.
    async fn owned(&self, ctx: &TenantCtx, id: ThreadId) -> Result<Record<Thread>, ChatError> {
        let person = person_of(ctx)?;
        let (rec, role) = self.load_thread(ctx, id).await?;
        let creator = side_parent(&rec.value).is_some() && rec.value.owner == person;
        if role != ThreadRole::Owner && !creator {
            return Err(ChatError::NotOwner);
        }
        Ok(rec)
    }

    /// Like `owned`, for sharing: a side chat is shared with its parent only (spec 0231).
    async fn owned_for_sharing(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
    ) -> Result<Record<Thread>, ChatError> {
        let (rec, _) = self.load_thread(ctx, id).await?;
        if side_parent(&rec.value).is_some() {
            return Err(ChatError::SideFollowsParent);
        }
        self.owned(ctx, id).await
    }

    /// Owner only.
    pub async fn rename(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
        title: &str,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let owner = person_of(ctx)?;
        self.owned(ctx, id).await?;
        let title = cut(title.trim(), 80);
        let title = &title;
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(owner)).await?;
            let mut rec = view
                .record::<Thread>(id.into())
                .await?
                .ok_or(ChatError::UnknownThread(id))?
                .into_inner();
            rec.value.title = title.clone();
            tx.put(rec)?;
            tx.commit_at(Cause::Human, "rename chat thread", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// Owner only. Removes the thread, its turns, proposals and feedback; saved captures and
    /// corrections are company knowledge and stay. Deleting a thread deletes its side chats in
    /// the same commit; deleting a side chat (its creator or the parent's owner) leaves the
    /// scope it shares with its parent (spec 0231).
    pub async fn delete_thread(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let owner = person_of(ctx)?;
        self.owned(ctx, id).await?;
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(owner)).await?;
            let rec = view
                .record::<Thread>(id.into())
                .await?
                .ok_or(ChatError::UnknownThread(id))?
                .into_inner();
            let is_side = side_parent(&rec.value).is_some();
            // The thread and, for a thread that is not a side chat, its side chats.
            let mut threads: BTreeSet<ThreadId> = BTreeSet::from([id]);
            if !is_side {
                threads.extend(self.sides_in(&view, id).await?.iter().map(|s| s.value.id));
            }
            let mut doomed: Vec<NodeId> = Vec::new();
            for t in &threads {
                doomed.extend([NodeId::from(*t), summary_id(*t), carried_id(*t)]);
                doomed.extend(
                    self.turns_of(&view, *t)
                        .await?
                        .iter()
                        .map(|t| NodeId::from(t.value.id)),
                );
            }
            // A fork's audience scope (spec 0227) was made for this thread alone.
            if let Some(audience) = rec.value.origin.as_ref().and_then(|o| o.audience) {
                doomed.push(audience.into());
            }
            for n in view
                .nodes_of_type(&ko_kernel::TypeName::new(CaptureProposal::TYPE))
                .await?
            {
                if threads.contains(&record_of::<CaptureProposal>(&n)?.value.thread) {
                    doomed.push(n.id);
                }
            }
            for n in view
                .nodes_of_type(&ko_kernel::TypeName::new(Feedback::TYPE))
                .await?
            {
                if threads.contains(&record_of::<Feedback>(&n)?.value.thread) {
                    doomed.push(n.id);
                }
            }
            // A side chat's scope is its parent's: it goes with the parent, once.
            if !is_side {
                doomed.extend(rec.scopes.iter().map(|s| NodeId::from(*s)));
            }
            let doomed: Vec<NodeId> = {
                let mut seen = BTreeSet::new();
                doomed.into_iter().filter(|d| seen.insert(*d)).collect()
            };
            // Edges go with their nodes.
            let mut edges = BTreeSet::new();
            for d in &doomed {
                for (e, _) in view.out(*d, None).await? {
                    edges.insert(e.id);
                }
                for (e, _) in view.inn(*d, None).await? {
                    edges.insert(e.id);
                }
            }
            for e in edges {
                tx.unlink(e);
            }
            for d in doomed {
                tx.delete_node(d);
            }
            tx.commit_at(Cause::Human, "delete chat thread", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// Owner only: adds `with` as a participant (may ask) or viewer (may read). Sharing again
    /// changes the role. The thread's scope and record change in one commit.
    pub async fn share(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
        with: PersonId,
        role: ThreadRole,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let owner = person_of(ctx)?;
        let rec = self.owned_for_sharing(ctx, id).await?;
        if role == ThreadRole::Owner || with == rec.value.owner {
            return Err(ChatError::OwnerImmutable);
        }
        retry(move || async move {
            let (view, tx) = self.begin(ctx, Actor::Person(owner)).await?;
            match view.node(with.into()).await? {
                Some(n) if n.ty.as_str() == Person::TYPE => {}
                _ => return Err(ChatError::UnknownPerson(with)),
            }
            self.rewrite_members(&view, tx, id, now, "share chat thread", |t| {
                t.participants.remove(&with);
                t.viewers.remove(&with);
                match role {
                    ThreadRole::Participant => t.participants.insert(with),
                    _ => t.viewers.insert(with),
                };
            })
            .await
        })
        .await
    }

    /// Owner only: removes a participant or viewer.
    pub async fn unshare(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
        person: PersonId,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let owner = person_of(ctx)?;
        let rec = self.owned_for_sharing(ctx, id).await?;
        if person == rec.value.owner {
            return Err(ChatError::OwnerImmutable);
        }
        retry(move || async move {
            let (view, tx) = self.begin(ctx, Actor::Person(owner)).await?;
            self.rewrite_members(&view, tx, id, now, "unshare chat thread", |t| {
                t.participants.remove(&person);
                t.viewers.remove(&person);
            })
            .await
        })
        .await
    }

    async fn rewrite_members(
        &self,
        view: &View,
        mut tx: ko_graph::Tx,
        id: ThreadId,
        now: DateTime<Utc>,
        message: &str,
        change: impl FnOnce(&mut Thread),
    ) -> Result<(), ChatError> {
        let mut rec = view
            .record::<Thread>(id.into())
            .await?
            .ok_or(ChatError::UnknownThread(id))?
            .into_inner();
        let scope = Self::thread_scope(view, &rec)?;
        change(&mut rec.value);
        tx.put(
            Record::new(Scope {
                id: scope,
                kind: ScopeKind::People(rec.value.members()),
                name: scope_name(id),
            })
            .with_scope(scope),
        )?;
        tx.put(rec)?;
        tx.commit_at(Cause::Human, message, Vec::new(), now).await?;
        Ok(())
    }

    /// Looks up a turn the caller may read, and the role they hold in its thread.
    pub(crate) async fn load_turn(
        &self,
        ctx: &TenantCtx,
        turn: crate::types::TurnId,
    ) -> Result<(Record<Turn>, Record<Thread>, ThreadRole), ChatError> {
        let view = self.user_view(ctx).await?;
        let rec = view
            .record::<Turn>(turn.into())
            .await?
            .ok_or(ChatError::UnknownTurn(turn))?
            .into_inner();
        let (thread, role) =
            self.load_thread(ctx, rec.value.thread)
                .await
                .map_err(|e| match e {
                    ChatError::UnknownThread(_) => ChatError::UnknownTurn(turn),
                    other => other,
                })?;
        Ok((rec, thread, role))
    }
}
