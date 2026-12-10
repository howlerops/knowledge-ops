//! The bot's replies in Slack, recorded by id so erasing the person who asked can delete them
//! (spec 0077).
//!
//! A reply (the acknowledgement that becomes the answer, or the answer itself) can quote the
//! question and always carries answer text, and it stays in Slack after the person is erased
//! from the graph unless the bot deletes it with `chat.delete`, which needs the channel and the
//! message `ts`. So every reply to a question is recorded as a `SlackReply` node, id = UUIDv5
//! of (tenant, channel, ts), label `internal`, written by the system, with ids only: the one
//! prop is the object `reply` = `{channel, ts, person, posted, attempts, last_error}` (no
//! top-level string, so it is never embedded; `last_error` is Slack's snake_case error code or
//! a word of ours, never text). The node is deleted once Slack has deleted the message (or says
//! it is gone). A refused deletion keeps the node with `attempts` raised: it is *pending* until
//! [`MAX_ATTEMPTS`] attempts, then *failed* (still kept, still retried by an admin).

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_kernel::{BranchName, Cause, Label, LabelSet, Node, NodeId, PersonId, TenantCtx, TypeName};
use ko_policy::{Action, Resource};
use ko_store::{Ref, StoreError};
use ko_worker::TenantRuntime;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::api::{SlackApi, SlackError};
use crate::conversation::SlackEraseError;

/// Attempts after which a reply Slack keeps refusing to delete is reported `failed`.
pub(crate) const MAX_ATTEMPTS: u32 = 5;
const TYPE: &str = "SlackReply";
const ATTEMPTS: usize = 4;
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_736c_6163_6b52_6570_6c79_0000_0001);

/// Where erasing a person's replies stands. Counts only.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SlackReplies {
    /// Replies Slack deleted in this call (or said were already gone).
    pub deleted: usize,
    /// Replies Slack refused this time; they are kept and will be tried again.
    pub pending: usize,
    /// Replies refused [`MAX_ATTEMPTS`] times; they stay recorded until an admin retries.
    pub failed: usize,
}

/// Which recorded replies a call works on.
#[derive(Debug, Clone, Copy)]
pub(crate) enum Scope {
    /// Every reply recorded for this person.
    Person(PersonId),
    /// Replies a deletion was refused for; `failed` ones only when `include_failed`.
    Refused { include_failed: bool },
}

fn node_id(tenant: ko_kernel::TenantId, channel: &str, ts: &str) -> NodeId {
    let name = format!("{tenant}\u{1f}{channel}\u{1f}{ts}");
    NodeId::from_uuid(Uuid::new_v5(&NAMESPACE, name.as_bytes()))
}

struct Entry {
    id: NodeId,
    channel: String,
    ts: String,
    person: Option<PersonId>,
    attempts: u32,
}

fn entry_of(node: &Node) -> Option<Entry> {
    let r = node.props.get("reply")?;
    Some(Entry {
        id: node.id,
        channel: r.get("channel")?.as_str()?.to_owned(),
        ts: r.get("ts")?.as_str()?.to_owned(),
        person: r
            .get("person")
            .and_then(|p| serde_json::from_value(p.clone()).ok()),
        attempts: r
            .get("attempts")
            .and_then(Value::as_u64)
            .map_or(0, |n| u32::try_from(n).unwrap_or(u32::MAX)),
    })
}

/// Records that the bot posted `ts` in `channel` in answer to `person`. Failures are logged and
/// swallowed: a reply that could not be recorded never fails an answer.
pub(crate) async fn record(
    tenant: &TenantRuntime,
    channel: &str,
    ts: &str,
    person: PersonId,
    now: DateTime<Utc>,
) {
    for _ in 0..ATTEMPTS {
        match try_record(tenant, channel, ts, person, now).await {
            Ok(()) => return,
            Err(retry) if retry => {}
            Err(_) => break,
        }
    }
    tracing::warn!("could not record a reply posted to Slack");
}

/// `Err(true)` when another commit won the race and a retry may succeed.
async fn try_record(
    tenant: &TenantRuntime,
    channel: &str,
    ts: &str,
    person: PersonId,
    now: DateTime<Utc>,
) -> Result<(), bool> {
    let sys = tenant.system_ctx();
    let graph = &tenant.graph;
    let view = graph.view(&sys, &Ref::main()).await.map_err(|_| false)?;
    let id = node_id(tenant.tenant.id, channel, ts);
    if view.node(id).await.map_err(|_| false)?.is_some() {
        return Ok(());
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
        "reply".to_owned(),
        json!({
            "channel": channel,
            "ts": ts,
            "person": person,
            "posted": now.timestamp(),
            "attempts": 0,
        }),
    );
    let mut tx = graph
        .tx_at(&sys, &BranchName::main(), view.commit())
        .await
        .map_err(|_| false)?;
    tx.put_node(node).map_err(|_| false)?;
    tx.commit_at(
        Cause::System {
            job: "slack_reply".to_owned(),
        },
        "slack reply posted",
        Vec::new(),
        now,
    )
    .await
    .map(|_| ())
    .map_err(|e| matches!(e, ko_graph::GraphError::Store(StoreError::HeadMoved { .. })))
}

fn authorize(
    tenant: &TenantRuntime,
    view_principal: &ko_policy::Principal,
) -> Result<(), SlackEraseError> {
    tenant.graph.authorizer().authorize(
        view_principal,
        Action::Erase,
        &Resource::of_type(TYPE),
        (),
    )?;
    Ok(())
}

async fn entries(tenant: &TenantRuntime, scope: Scope) -> Result<Vec<Entry>, SlackEraseError> {
    let sys = tenant.system_ctx();
    let view = tenant.graph.view(&sys, &Ref::main()).await?;
    let mut out: Vec<Entry> = view
        .nodes_of_type(&TypeName::new(TYPE))
        .await?
        .iter()
        .filter_map(|n| entry_of(n))
        .filter(|e| match scope {
            Scope::Person(p) => e.person == Some(p),
            Scope::Refused { include_failed } => {
                e.attempts > 0 && (include_failed || e.attempts < MAX_ATTEMPTS)
            }
        })
        .collect();
    out.sort_by(|a, b| (&a.channel, &a.ts).cmp(&(&b.channel, &b.ts)));
    Ok(out)
}

/// How many replies are recorded for `person` (what a server without Slack configured cannot
/// delete). Needs `Action::Erase`.
pub async fn recorded_replies(
    tenant: &TenantRuntime,
    ctx: &TenantCtx,
    person: PersonId,
) -> Result<usize, SlackEraseError> {
    let caller = tenant.graph.view(ctx, &Ref::main()).await?;
    authorize(tenant, caller.principal())?;
    Ok(entries(tenant, Scope::Person(person)).await?.len())
}

enum Outcome {
    Gone,
    Refused(String),
}

fn code_of(e: &SlackError) -> String {
    match e {
        SlackError::Api(c) => c.clone(),
        SlackError::Transport => "transport".to_owned(),
        SlackError::Status(n) => format!("http_{n}"),
        _ => "error".to_owned(),
    }
}

/// Deletes the recorded replies in `scope` through `api` (`chat.delete`). A reply Slack says is
/// gone (`message_not_found`) counts as deleted. Every other refusal keeps the record, raises
/// its attempts and is reported `pending` (or `failed` after [`MAX_ATTEMPTS`]). Needs
/// `Action::Erase` (admins) or the system. Only this tenant's records are read.
pub(crate) async fn delete_replies(
    api: &SlackApi,
    tenant: &TenantRuntime,
    ctx: &TenantCtx,
    scope: Scope,
    now: DateTime<Utc>,
) -> Result<SlackReplies, SlackEraseError> {
    let caller = tenant.graph.view(ctx, &Ref::main()).await?;
    authorize(tenant, caller.principal())?;
    let todo = entries(tenant, scope).await?;
    if todo.is_empty() {
        return Ok(SlackReplies::default());
    }
    let mut results: Vec<(Entry, Outcome)> = Vec::new();
    for e in todo {
        let outcome = match api.delete(&e.channel, &e.ts).await {
            Ok(()) => Outcome::Gone,
            Err(SlackError::Api(c)) if c == "message_not_found" => Outcome::Gone,
            Err(err) => Outcome::Refused(code_of(&err)),
        };
        results.push((e, outcome));
    }
    let sys = tenant.system_ctx();
    for _ in 0..ATTEMPTS {
        let view = tenant.graph.view(&sys, &Ref::main()).await?;
        let mut tx = tenant
            .graph
            .tx_at(&sys, &BranchName::main(), view.commit())
            .await?;
        for (e, outcome) in &results {
            let Some(node) = view.node(e.id).await? else {
                continue;
            };
            match outcome {
                Outcome::Gone => {
                    tx.delete_node(e.id);
                }
                Outcome::Refused(code) => {
                    let mut n = (*node).clone();
                    let Some(Value::Object(r)) = n.props.get_mut("reply") else {
                        return Err(SlackEraseError::Malformed);
                    };
                    r.insert("attempts".to_owned(), json!(e.attempts + 1));
                    r.insert("last_error".to_owned(), json!(code));
                    tx.put_node(n)?;
                }
            }
        }
        match tx
            .commit_at(
                Cause::System {
                    job: "slack_reply_delete".to_owned(),
                },
                "slack replies deleted",
                Vec::new(),
                now,
            )
            .await
        {
            Ok(_) => {
                let mut out = SlackReplies::default();
                for (e, outcome) in &results {
                    match outcome {
                        Outcome::Gone => out.deleted += 1,
                        Outcome::Refused(_) if e.attempts + 1 >= MAX_ATTEMPTS => out.failed += 1,
                        Outcome::Refused(_) => out.pending += 1,
                    }
                }
                return Ok(out);
            }
            Err(ko_graph::GraphError::Store(StoreError::HeadMoved { .. })) => {}
            Err(e) => return Err(e.into()),
        }
    }
    Err(StoreError::Backend("commit retries exhausted".into()).into())
}
