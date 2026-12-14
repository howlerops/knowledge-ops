//! JSON renderings shared by the HTTP and MCP surfaces. Everything here reads through a
//! `View`, so only what the caller may read is rendered.

use std::str::FromStr;

use ko_graph::View;
use ko_kernel::{
    Claim, Conflict, ConflictStatus, Edge, KernelType, Node, NodeId, Record, TypeName,
};
use ko_ontology::TOPIC_TYPE;
use ko_store::Ref;
use ko_worker::TenantRuntime;
use serde_json::{Value, json};

use crate::error::ApiError;

pub fn parse_id<T: FromStr>(raw: &str) -> Result<T, ApiError> {
    raw.parse().map_err(|_| ApiError::bad_request("invalid id"))
}

pub fn node_json(n: &Node) -> Value {
    json!({
        "id": n.id,
        "type": n.ty.as_str(),
        "props": n.props,
        "labels": n.labels,
    })
}

pub fn edge_json(e: &Edge) -> Value {
    json!({ "id": e.id, "type": e.ty.as_str(), "from": e.from, "to": e.to })
}

/// The node types search returns: knowledge only. Domain entities (the tenant's ontology
/// types and the built-in `Topic`), claims, documents and people; never turns, threads,
/// memories, interviews, sources, questions, packs, skill runs or ontology definitions.
pub async fn knowledge_types(rt: &TenantRuntime) -> Result<Vec<TypeName>, ApiError> {
    let sys = rt.system_ctx();
    let store = rt.graph.system_store(&sys)?;
    let ontology = ko_ontology::load(&*store, &sys, &Ref::main()).await?;
    let mut types: Vec<TypeName> = ontology
        .types
        .iter()
        .map(|t| TypeName::new(t.name.as_str()))
        .collect();
    for t in [TOPIC_TYPE, "Claim", "Document", "Person"] {
        if !types.iter().any(|x| x.as_str() == t) {
            types.push(TypeName::new(t));
        }
    }
    Ok(types)
}

pub async fn search(
    rt: &TenantRuntime,
    view: &View,
    query: &str,
    limit: usize,
) -> Result<Vec<Value>, ApiError> {
    let types = knowledge_types(rt).await?;
    let hits = view.search(query, Some(&types), limit).await?;
    // A retracted claim (its source was erased, or it was corrected away) is not current
    // knowledge: search does not offer it.
    Ok(hits
        .into_iter()
        .filter(|(node, _)| {
            let n = node.get();
            !(n.ty.as_str() == "Claim"
                && n.props.get("status").and_then(Value::as_str) == Some("retracted"))
        })
        .map(|(node, score)| {
            let mut v = node_json(node.get());
            v["score"] = json!(score);
            v
        })
        .collect())
}

/// The node and its readable edges, or `None` when missing or unreadable.
pub async fn node_with_edges(view: &View, id: NodeId) -> Result<Option<Value>, ApiError> {
    let Some(node) = view.node(id).await? else {
        return Ok(None);
    };
    let mut out = Vec::new();
    for (edge, other) in view.out(id, None).await? {
        let mut e = edge_json(&edge);
        e["other"] = json!({ "id": other.id, "type": other.ty.as_str() });
        out.push(e);
    }
    let mut inn = Vec::new();
    for (edge, other) in view.inn(id, None).await? {
        let mut e = edge_json(&edge);
        e["other"] = json!({ "id": other.id, "type": other.ty.as_str() });
        inn.push(e);
    }
    Ok(Some(json!({
        "node": node_json(node.get()),
        "edges": { "out": out, "in": inn },
    })))
}

/// Open conflicts the caller may read, with the claims on each side they may read.
pub async fn conflicts(_rt: &TenantRuntime, view: &View) -> Result<Vec<Value>, ApiError> {
    let (found, sides) = conflict_candidates(view, false).await?;
    conflict_items(found, &sides, false)
}

/// The most conflicts one page of the list holds, and how many it holds without `limit`.
pub const CONFLICTS_MAX_LIMIT: usize = 200;
pub const CONFLICTS_DEFAULT_LIMIT: usize = 50;

/// One page of the conflicts list: the items, and the cursor of the next page when there is
/// one.
pub struct ConflictsPage {
    pub items: Vec<Value>,
    pub next_cursor: Option<String>,
}

/// A page of the open (or, with `closed`, the closed) conflicts the caller may read, in the
/// order of the whole list (opened first, then id), starting after `cursor` (a value this
/// function returned) and holding at most `limit`. The claims of the page are read together.
pub async fn conflicts_page(
    view: &View,
    closed: bool,
    cursor: Option<&str>,
    limit: usize,
) -> Result<ConflictsPage, ApiError> {
    let after = cursor.map(parse_cursor).transpose()?;
    let (mut found, sides) = conflict_candidates(view, closed).await?;
    if let Some(after) = after {
        found.retain(|(c, _)| (c.opened_at, c.id) > after);
    }
    let next_cursor = if found.len() > limit {
        found.truncate(limit);
        found.last().map(|(c, _)| cursor_of(c))
    } else {
        None
    };
    Ok(ConflictsPage {
        items: conflict_items(found, &sides, closed)?,
        next_cursor,
    })
}

/// How many open conflicts the caller may read: the length of the unpaged open list, from one
/// read of the conflicts and one of all their sides.
pub async fn open_conflict_count(view: &View) -> Result<usize, ApiError> {
    Ok(conflict_candidates(view, false).await?.0.len())
}

fn cursor_of(c: &Conflict) -> String {
    format!(
        "{}|{}",
        c.opened_at
            .to_rfc3339_opts(chrono::SecondsFormat::Nanos, true),
        c.id
    )
}

fn parse_cursor(
    raw: &str,
) -> Result<(chrono::DateTime<chrono::Utc>, ko_kernel::ConflictId), ApiError> {
    let bad = || ApiError::bad_request("invalid cursor");
    let (at, id) = raw.split_once('|').ok_or_else(bad)?;
    let at = chrono::DateTime::parse_from_rfc3339(at).map_err(|_| bad())?;
    let id = id.parse().map_err(|_| bad())?;
    Ok((at.with_timezone(&chrono::Utc), id))
}

/// The claims a list of conflicts shows, by id: every side the caller may read that is a claim.
type Sides = std::collections::HashMap<NodeId, Record<Claim>>;

/// The conflicts of one status group the caller may read, sorted as the list is, and the claims
/// on their sides (one read of all of them).
async fn conflict_candidates(
    view: &View,
    closed: bool,
) -> Result<(Vec<(Conflict, Option<String>)>, Sides), ApiError> {
    let mut found = Vec::new();
    for n in view.nodes_of_type(&TypeName::new(Conflict::TYPE)).await? {
        let n = n.into_inner();
        let reason = n
            .props
            .get(ko_conflict::CLOSED_REASON_PROP)
            .and_then(Value::as_str)
            .map(str::to_owned);
        let Ok(c) = Record::<Conflict>::from_node(&n) else {
            continue;
        };
        let open = matches!(
            c.value.status,
            ConflictStatus::Open | ConflictStatus::InReview
        );
        if open != !closed {
            continue;
        }
        found.push((c.value, reason));
    }
    // A conflict's summary quotes every side, so a caller who may not read one of them (a file
    // restricted, or a claim relabelled, after the conflict was found) does not see the conflict
    // at all, as an answer leaves it out (spec 0224). One read covers every side of every one.
    let sides: Vec<NodeId> = found
        .iter()
        .flat_map(|(c, _)| c.claims.iter().map(|id| NodeId::from(*id)))
        .collect();
    let read = view.nodes(&sides).await?;
    let mut readable: std::collections::HashSet<NodeId> = std::collections::HashSet::new();
    let mut by_id: Sides = std::collections::HashMap::new();
    for (id, node) in sides.iter().zip(read) {
        let Some(n) = node else { continue };
        readable.insert(*id);
        if n.ty.as_str() == Claim::TYPE && !by_id.contains_key(id) {
            let record = Record::<Claim>::from_node(&n).map_err(ko_graph::GraphError::from)?;
            by_id.insert(*id, record);
        }
    }
    found.retain(|(c, _)| {
        c.claims
            .iter()
            .all(|id| readable.contains(&NodeId::from(*id)))
    });
    found.sort_by_key(|(c, _)| (c.opened_at, c.id));
    Ok((found, by_id))
}

/// The JSON of `found`, with the claims `conflict_candidates` read for all of them (in the
/// order of each conflict's sides; a side that is not a claim is left out).
fn conflict_items(
    found: Vec<(Conflict, Option<String>)>,
    by_id: &Sides,
    closed: bool,
) -> Result<Vec<Value>, ApiError> {
    let mut out = Vec::new();
    for (c, reason) in found {
        let mut claims = Vec::new();
        for id in &c.claims {
            if let Some(claim) = by_id.get(&NodeId::from(*id)) {
                claims.push(json!({
                    "id": claim.value.id,
                    "statement": claim.value.statement,
                    "kind": claim.value.kind,
                    "probability": claim.value.belief.probability(),
                }));
            }
        }
        // The summary was written from both statements when the conflict was found, so it
        // still holds the text of a side that was erased since. A closed conflict whose side
        // is gone shows a fixed line instead (an open one is not changed here).
        let withdrawn = reason.is_some()
            || claims
                .iter()
                .any(|k| k["statement"] == ko_graph::ERASED_STATEMENT);
        let summary = if closed && withdrawn {
            "These statements disagreed; one of them has since been withdrawn.".to_owned()
        } else {
            c.summary
        };
        out.push(json!({
            "id": c.id,
            "status": c.status,
            "closed_reason": reason,
            "summary": summary,
            "owner": c.owner,
            "opened_at": c.opened_at,
            "claims": claims,
        }));
    }
    Ok(out)
}

/// A skill definition as the API shows it.
pub fn skill_json(s: &ko_kernel::Skill) -> Value {
    json!({
        "id": s.id, "name": s.name, "instructions": s.instructions, "tools": s.tools,
        "triggers": s.triggers, "delivery": s.delivery, "actions": s.actions,
        "audience_roles": s.audience_roles, "enabled": s.enabled,
    })
}

/// A skill run as the API shows it (never the audience: callers only see their own).
pub fn run_json(r: &ko_skills::SkillRun) -> Value {
    json!({
        "skill": r.skill, "output": r.output, "tools_used": r.tools_used,
        "actions": r.actions, "delivered": r.delivered, "at": r.at,
    })
}
