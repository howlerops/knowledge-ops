//! JSON renderings shared by the HTTP and MCP surfaces. Everything here reads through a
//! `View`, so only what the caller may read is rendered.

use std::str::FromStr;

use ko_graph::View;
use ko_kernel::{Claim, Edge, Node, NodeId, TypeName};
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
pub async fn conflicts(rt: &TenantRuntime, view: &View) -> Result<Vec<Value>, ApiError> {
    let mut out = Vec::new();
    for c in rt.conflicts.open(view).await? {
        let mut claims = Vec::new();
        for id in &c.value.claims {
            if let Some(claim) = view.record::<Claim>((*id).into()).await? {
                claims.push(json!({
                    "id": claim.value.id,
                    "statement": claim.value.statement,
                    "kind": claim.value.kind,
                    "probability": claim.value.belief.probability(),
                }));
            }
        }
        out.push(json!({
            "id": c.value.id,
            "status": c.value.status,
            "summary": c.value.summary,
            "owner": c.value.owner,
            "opened_at": c.value.opened_at,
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
