//! The engine type and the helpers shared by its operations.

use std::collections::BTreeSet;
use std::future::Future;

use ko_answer::AnswerEngine;
use ko_graph::{Graph, GraphError, Tx, View};
use ko_kernel::{
    Actor, BranchName, KernelType, LabelSet, Node, NodeId, PersonId, Record, ScopeId, ScopeKind,
    TenantCtx,
};
use ko_models::ModelSet;
use ko_store::{Ref, StoreError};
use uuid::Uuid;

use crate::types::{ChatConfig, ChatError, OriginKind, Thread, ThreadId, ThreadRole, Turn};

/// Edge from a Turn to its Thread.
pub(crate) const TURN_OF: &str = "turn_of";
const ATTEMPTS: usize = 100;
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6368_6174_0000_0000_0000_0000_0001);

pub struct ChatEngine {
    pub(crate) graph: Graph,
    pub(crate) models: ModelSet,
    pub(crate) answers: AnswerEngine,
    pub(crate) config: ChatConfig,
}

/// A deterministic node id for internal records.
pub(crate) fn det_id(kind: &str, key: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, format!("{kind}:{key}").as_bytes()))
}

pub(crate) fn sys_ctx(ctx: &TenantCtx) -> TenantCtx {
    ctx.with_actor(Actor::System)
}

pub(crate) fn person_of(ctx: &TenantCtx) -> Result<PersonId, ChatError> {
    ctx.principal_person().ok_or(ChatError::NotAPerson)
}

/// At most `n` characters.
pub(crate) fn cut(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// A thread title from the person's own first message: whitespace collapsed, cut at a word
/// boundary within `n` characters with an ellipsis. A single word longer than `n` is cut hard.
pub(crate) fn title_from(message: &str, n: usize) -> String {
    let text = message.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= n {
        return text;
    }
    // Keep room for the ellipsis so the result never exceeds `n` characters.
    let room = n.saturating_sub(1);
    let head: String = text.chars().take(room).collect();
    // The cut is on a boundary already when the next character is a space.
    let on_boundary = text.chars().nth(room).is_some_and(char::is_whitespace);
    let kept = if on_boundary {
        head.as_str()
    } else {
        match head.rfind(char::is_whitespace) {
            Some(i) if i > 0 => &head[..i],
            _ => head.as_str(),
        }
    };
    let kept = kept.trim_end_matches(|c: char| c.is_whitespace() || ",;:.-".contains(c));
    format!("{kept}\u{2026}")
}

/// The parent of a side chat (spec 0231); `None` for every other thread.
pub(crate) fn side_parent(thread: &Thread) -> Option<ThreadId> {
    thread
        .origin
        .as_ref()
        .filter(|o| o.kind == OriginKind::Side)
        .map(|o| o.parent)
}

/// Scope kinds that only some people may read.
pub(crate) fn restrictive(kind: &ScopeKind) -> bool {
    matches!(
        kind,
        ScopeKind::PersonPrivate(_) | ScopeKind::PersonProfile(_) | ScopeKind::People(_)
    )
}

fn is_head_moved(e: &ChatError) -> bool {
    matches!(
        e,
        ChatError::Graph(GraphError::Store(StoreError::HeadMoved { .. }))
            | ChatError::Store(StoreError::HeadMoved { .. })
    )
}

/// Runs `attempt` again when another writer moved the head under it.
pub(crate) async fn retry<T, F, Fut>(mut attempt: F) -> Result<T, ChatError>
where
    F: FnMut() -> Fut,
    Fut: Future<Output = Result<T, ChatError>>,
{
    let mut last = None;
    for _ in 0..ATTEMPTS {
        match attempt().await {
            Err(e) if is_head_moved(&e) => last = Some(e),
            other => return other,
        }
    }
    Err(last.unwrap_or_else(|| StoreError::Backend("commit retries exhausted".into()).into()))
}

pub(crate) fn record_of<T: KernelType>(node: &Node) -> Result<Record<T>, ChatError> {
    Ok(Record::<T>::from_node(node)?)
}

impl ChatEngine {
    pub fn new(graph: Graph, models: ModelSet, answers: AnswerEngine, config: ChatConfig) -> Self {
        Self {
            graph,
            models,
            answers,
            config,
        }
    }

    /// The caller's own view of `main`.
    pub(crate) async fn user_view(&self, ctx: &TenantCtx) -> Result<View, ChatError> {
        Ok(self.graph.view(ctx, &Ref::main()).await?)
    }

    pub(crate) async fn sys_view(&self, ctx: &TenantCtx) -> Result<View, ChatError> {
        Ok(self.graph.view(&sys_ctx(ctx), &Ref::main()).await?)
    }

    /// A system view of `main` and a write pinned to the commit it reads, attributed to
    /// `actor`. Callers verify the actor's entitlement first (through the actor's own view).
    pub(crate) async fn begin(
        &self,
        ctx: &TenantCtx,
        actor: Actor,
    ) -> Result<(View, Tx), ChatError> {
        let sys = sys_ctx(ctx);
        // A memo for this one read-then-write: a node the turn or capture looks at twice is read
        // once (the view is pinned to one commit and one principal, and dies with the call).
        let view = self.graph.view(&sys, &Ref::main()).await?.with_memo();
        let tx = self
            .graph
            .tx_on_behalf_at(&sys, &BranchName::main(), actor, view.commit())
            .await?;
        Ok((view, tx))
    }

    /// The thread as the caller may read it, and the caller's role in it. A thread the caller
    /// is not in does not exist.
    pub(crate) async fn load_thread(
        &self,
        ctx: &TenantCtx,
        id: ThreadId,
    ) -> Result<(Record<Thread>, ThreadRole), ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        let rec = view
            .record::<Thread>(id.into())
            .await?
            .ok_or(ChatError::UnknownThread(id))?
            .into_inner();
        let role = match side_parent(&rec.value) {
            None => rec
                .value
                .role_of(person)
                .ok_or(ChatError::UnknownThread(id))?,
            // A side chat (spec 0231) has its parent's audience and roles: no parent the caller
            // can read, no side chat. Its creator is its owner while they may still ask.
            Some(parent) => {
                let parent = view
                    .record::<Thread>(parent.into())
                    .await?
                    .ok_or(ChatError::UnknownThread(id))?;
                let role = parent
                    .value
                    .role_of(person)
                    .ok_or(ChatError::UnknownThread(id))?;
                if rec.value.owner == person && role != ThreadRole::Viewer {
                    ThreadRole::Owner
                } else {
                    role
                }
            }
        };
        Ok((rec, role))
    }

    /// The thread's own scope: the `People` scope it carries.
    pub(crate) fn thread_scope(view: &View, rec: &Record<Thread>) -> Result<ScopeId, ChatError> {
        rec.scopes
            .iter()
            .copied()
            .find(|s| matches!(view.scope_kind(*s), Some(ScopeKind::People(_))))
            .ok_or_else(|| GraphError::UnknownScope(ScopeId::new()).into())
    }

    /// Every turn of the thread, oldest first. `view` must be a system view: the caller
    /// decides what each reader may see.
    pub(crate) async fn turns_of(
        &self,
        view: &View,
        thread: ThreadId,
    ) -> Result<Vec<Record<Turn>>, ChatError> {
        let mut turns = Vec::new();
        for (_, node) in view.inn(thread.into(), Some(TURN_OF)).await? {
            if node.ty.as_str() == Turn::TYPE {
                turns.push(record_of::<Turn>(&node)?);
            }
        }
        turns.sort_by_key(|t| (t.value.index, t.value.id));
        Ok(turns)
    }

    /// The union of the labels of `ids`, and their restrictive scopes. A turn derived from
    /// these must carry both, so it can only be read by someone who could read them.
    pub(crate) async fn restrictions(
        &self,
        view: &View,
        ids: &[NodeId],
    ) -> Result<(LabelSet, BTreeSet<ScopeId>), ChatError> {
        let mut labels = LabelSet::empty();
        let mut scopes = BTreeSet::new();
        for id in ids {
            let Some(node) = view.node(*id).await? else {
                continue;
            };
            labels = labels.union(&node.labels);
            for s in &node.scopes {
                if view.scope_kind(*s).as_ref().is_some_and(restrictive) {
                    scopes.insert(*s);
                }
            }
        }
        Ok((labels, scopes))
    }
}

#[cfg(test)]
mod title_tests {
    use super::title_from;

    #[test]
    fn short_message_is_kept_whole() {
        assert_eq!(
            title_from("  When does Acme\n renew? ", 60),
            "When does Acme renew?"
        );
    }

    #[test]
    fn long_message_is_cut_at_a_word_boundary() {
        let t = title_from(
            "What payment terms apply to Contoso, and does Contoso receive a rebate under its current contract?",
            60,
        );
        assert!(t.ends_with('\u{2026}'));
        assert!(t.chars().count() <= 60);
        let body = t.trim_end_matches('\u{2026}');
        assert_eq!(
            body,
            "What payment terms apply to Contoso, and does Contoso"
        );
    }

    #[test]
    fn a_very_long_single_word_is_cut_hard() {
        let t = title_from(&"x".repeat(200), 60);
        assert_eq!(t.chars().count(), 60);
        assert!(t.ends_with('\u{2026}'));
    }

    #[test]
    fn exact_boundary_keeps_the_whole_word() {
        let t = title_from("aaaa bbbb cccc dddd", 10);
        assert_eq!(t, "aaaa bbbb\u{2026}");
    }
}
