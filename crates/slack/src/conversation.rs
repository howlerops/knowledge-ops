//! Channel follow-up context, kept in the graph so it survives a restart.
//!
//! A dedicated node (`SlackConversation`), not a chat thread: chat threads belong to a person,
//! carry turns, memories and popularity counts, and queue `Remember` jobs, none of which a
//! public channel exchange should do. This node is a plain bookkeeping record: the id is a
//! UUIDv5 of (tenant, channel, thread), the only prop that holds text is `turns` (an array of
//! `{question, answer, focus}` objects, public answers only, last `HISTORY_TURNS`; `focus` is the
//! ids of the entities that answer was about, read back as the follow-up guard's `focus` and
//! `last_subjects`, spec 0065), it carries the
//! `internal` label so no human can read it, it is written by the system, and it has no
//! top-level string prop so it is never embedded. Nodes untouched for `KEEP_DAYS` are deleted
//! on the next write, so nothing lingers (an answer later made from an erased source ages out).

use std::collections::BTreeSet;

use chrono::{DateTime, Duration, Utc};
use ko_answer::{PriorTurn, public_principal};
use ko_kernel::{BranchName, Cause, Label, LabelSet, Node, NodeId, TenantCtx, TenantId, TypeName};
use ko_store::Ref;
use ko_worker::TenantRuntime;
use serde_json::{Value, json};
use uuid::Uuid;

/// Earlier exchanges passed to the answer engine.
pub(crate) const HISTORY_TURNS: usize = 6;
/// Characters of an earlier answer kept.
pub(crate) const HISTORY_ANSWER_CHARS: usize = 1_200;
/// Days a conversation is kept after its last exchange.
const KEEP_DAYS: i64 = 14;
/// Entities carried as the focus of a conversation (the same bound as `ko-chat`'s threads).
pub(crate) const MAX_FOCUS: usize = 12;
/// Attempts to write when another commit lands first.
const ATTEMPTS: usize = 4;

const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_736c_6163_6b43_6f6e_7665_7273_0001);
const TYPE: &str = "SlackConversation";

pub(crate) type Key = (TenantId, String, String);

fn node_id(key: &Key) -> NodeId {
    let name = format!("{}\u{1f}{}\u{1f}{}", key.0, key.1, key.2);
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, name.as_bytes()))
}

/// One kept exchange: the public question and answer, and what the answer was about.
struct Kept {
    turn: PriorTurn,
    focus: Vec<NodeId>,
}

fn turns_of(node: &Node) -> Vec<Kept> {
    let Some(Value::Array(items)) = node.props.get("turns") else {
        return Vec::new();
    };
    items
        .iter()
        .filter_map(|v| {
            let turn: PriorTurn = serde_json::from_value(v.clone()).ok()?;
            // Older nodes have no `focus`: an empty one.
            let focus = v
                .get("focus")
                .and_then(|f| serde_json::from_value(f.clone()).ok())
                .unwrap_or_default();
            Some(Kept { turn, focus })
        })
        .collect()
}

fn sys(tenant: &TenantRuntime) -> TenantCtx {
    tenant.system_ctx()
}

/// What `ask_with` is given for a follow-up in a channel thread.
#[derive(Debug, Default)]
pub(crate) struct Earlier {
    /// The earlier exchanges, oldest first.
    pub history: Vec<PriorTurn>,
    /// Entities the thread has been about, the latest first (`AskContext::focus`).
    pub focus: Vec<NodeId>,
    /// What the most recent answer was about (`AskContext::last_subjects`).
    pub last_subjects: Vec<NodeId>,
}

/// The earlier exchanges of a Slack thread with what they were about, built the way
/// `ko-chat` builds them for a thread (`prepare`): the focus is every earlier answer's, newest
/// first, without repeats, up to [`MAX_FOCUS`]; `last_subjects` is the latest answer's. Only
/// entities a plain member may read are returned, because the answer is made with that view
/// (and the asker's own view includes it): an entity erased or restricted since is dropped.
pub(crate) async fn earlier(tenant: &TenantRuntime, key: &Key) -> Earlier {
    let sys = sys(tenant);
    let Ok(view) = tenant.graph.view(&sys, &Ref::main()).await else {
        return Earlier::default();
    };
    let kept = match view.node(node_id(key)).await {
        Ok(Some(node)) => turns_of(&node),
        _ => return Earlier::default(),
    };
    let member = tenant
        .graph
        .view_as(&sys, &Ref::main(), public_principal())
        .await
        .ok();
    let mut ids: Vec<NodeId> = Vec::new();
    for k in &kept {
        for f in &k.focus {
            if !ids.contains(f) {
                ids.push(*f);
            }
        }
    }
    let mut ok: Vec<NodeId> = Vec::new();
    if let Some(member) = &member {
        for id in ids {
            if matches!(member.node(id).await, Ok(Some(_))) {
                ok.push(id);
            }
        }
    }
    let mut focus: Vec<NodeId> = Vec::new();
    for k in kept.iter().rev() {
        for f in &k.focus {
            if ok.contains(f) && !focus.contains(f) && focus.len() < MAX_FOCUS {
                focus.push(*f);
            }
        }
    }
    let last_subjects = kept
        .iter()
        .rev()
        .map(|k| {
            k.focus
                .iter()
                .filter(|f| ok.contains(f))
                .take(MAX_FOCUS)
                .copied()
                .collect::<Vec<_>>()
        })
        .find(|f| !f.is_empty())
        .unwrap_or_default();
    Earlier {
        history: kept.into_iter().map(|k| k.turn).collect(),
        focus,
        last_subjects,
    }
}

/// Adds one public exchange. Failures are logged and swallowed: a lost follow-up context
/// never fails an answer.
pub(crate) async fn remember(
    tenant: &TenantRuntime,
    key: &Key,
    turn: PriorTurn,
    mut focus: Vec<NodeId>,
    now: DateTime<Utc>,
) {
    focus.truncate(MAX_FOCUS);
    let kept = Kept { turn, focus };
    for _ in 0..ATTEMPTS {
        match try_remember(tenant, key, &kept, now).await {
            Ok(()) => return,
            Err(retry) if retry => {}
            Err(_) => break,
        }
    }
    tracing::warn!("could not keep the context of a channel thread");
}

/// `Err(true)` when another commit won the race and a retry may succeed.
async fn try_remember(
    tenant: &TenantRuntime,
    key: &Key,
    turn: &Kept,
    now: DateTime<Utc>,
) -> Result<(), bool> {
    let sys = sys(tenant);
    let graph = &tenant.graph;
    let view = graph.view(&sys, &Ref::main()).await.map_err(|_| false)?;
    let id = node_id(key);
    let mut turns = match view.node(id).await.map_err(|_| false)? {
        Some(node) => turns_of(&node),
        None => Vec::new(),
    };
    turns.push(Kept {
        turn: turn.turn.clone(),
        focus: turn.focus.clone(),
    });
    if turns.len() > HISTORY_TURNS {
        let extra = turns.len() - HISTORY_TURNS;
        turns.drain(..extra);
    }
    let label = Label::new("internal").map_err(|_| false)?;
    let mut node = Node {
        id,
        ty: TypeName::new(TYPE),
        props: Default::default(),
        labels: LabelSet::from_labels([label]),
        scopes: BTreeSet::new(),
    };
    node.props.insert(
        "turns".to_owned(),
        Value::Array(
            turns
                .iter()
                .map(|t| {
                    json!({ "question": t.turn.question, "answer": t.turn.answer, "focus": t.focus })
                })
                .collect(),
        ),
    );
    node.props
        .insert("updated".to_owned(), json!(now.timestamp()));

    let mut tx = graph
        .tx_at(&sys, &BranchName::main(), view.commit())
        .await
        .map_err(|_| false)?;
    tx.put_node(node).map_err(|_| false)?;
    // Old conversations age out.
    let cutoff = (now - Duration::days(KEEP_DAYS)).timestamp();
    let store = graph.system_store(&sys).map_err(|_| false)?;
    let stale = store
        .nodes_by_type(
            &sys,
            &Ref::Commit(view.commit().clone()),
            &TypeName::new(TYPE),
        )
        .await
        .map_err(|_| false)?;
    for old in stale {
        let updated = old
            .props
            .get("updated")
            .and_then(Value::as_i64)
            .unwrap_or(0);
        if old.id != id && updated < cutoff {
            tx.delete_node(old.id);
        }
    }
    tx.commit_at(
        Cause::System {
            job: "slack_context".to_owned(),
        },
        "slack channel context",
        Vec::new(),
        now,
    )
    .await
    .map(|_| ())
    .map_err(|e| {
        matches!(
            e,
            ko_graph::GraphError::Store(ko_store::StoreError::HeadMoved { .. })
        )
    })
}
