//! The interview agenda: coverage gaps become Questions, ranked by value.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ko_graph::{Graph, View};
use ko_kernel::{
    ABOUT, ASSERTED_BY, BranchName, Cause, Claim, ClaimStatus, Conflict, ConflictStatus, Goal,
    NodeId, OWNED_BY, PersonId, Question, QuestionId, QuestionStatus, Record, SERVES_GOAL,
    SPAWNED_BY, TenantCtx, TypeName,
};
use ko_policy::Authorized;
use ko_store::Ref;
use uuid::Uuid;

use crate::error::InterviewError;

/// Fixed namespace for deterministic question ids.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_7175_6573_7469_0000_0000_0001);
const GAP_PRIORITY: f64 = 0.3;
const CONFLICT_BOOST: f64 = 1.0;
const UNCOVERED_BOOST: f64 = 0.2;
/// Weight of `ln(asks)`: how often people hit a gap, as a boost.
const ASKS_WEIGHT: f64 = 0.3;
/// The most a frequently hit gap can gain.
const ASKS_CAP: f64 = 1.0;

fn question_id(text: &str) -> QuestionId {
    QuestionId::from_uuid(Uuid::new_v5(&NAMESPACE, text.as_bytes()))
}

pub struct Agenda {
    graph: Graph,
}

/// Does `node` have at least one claim about it, as seen by `view`?
async fn has_claims(view: &View, node: NodeId) -> Result<bool, InterviewError> {
    Ok(view
        .inn(node, Some(ABOUT))
        .await?
        .iter()
        .any(|(_, n)| n.ty.as_str() == "Claim"))
}

fn display_name(props: &ko_kernel::Props, id: NodeId) -> String {
    ["name", "title"]
        .iter()
        .find_map(|k| props.get(*k).and_then(|v| v.as_str()))
        .map_or_else(|| id.to_string(), str::to_owned)
}

impl Agenda {
    pub fn new(graph: Graph) -> Self {
        Self { graph }
    }

    /// Creates Questions for coverage gaps on `main` (system ctx). Deterministic, no model.
    /// Returns the ids of the questions created by this call (none on a rerun).
    pub async fn find_gaps(
        &self,
        ctx: &TenantCtx,
        now: DateTime<Utc>,
    ) -> Result<Vec<QuestionId>, InterviewError> {
        let store = self.graph.system_store(ctx)?;
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let ontology = ko_ontology::load(&*store, ctx, &Ref::main()).await?;
        let existing: BTreeSet<QuestionId> = view
            .records::<Question>()
            .await?
            .iter()
            .map(|q| q.value.id)
            .collect();

        // text -> target, in discovery order
        let mut wanted: BTreeMap<String, Option<NodeId>> = BTreeMap::new();

        for goal in view.records::<Goal>().await? {
            let gid: NodeId = goal.value.id.into();
            let mut covered = has_claims(&view, gid).await?;
            if !covered {
                for (_, server) in view.inn(gid, Some(SERVES_GOAL)).await? {
                    if has_claims(&view, server.id).await? {
                        covered = true;
                        break;
                    }
                }
            }
            if !covered {
                wanted.insert(
                    format!("What should we know about {}?", goal.value.title),
                    Some(gid),
                );
            }
        }

        for ty in &ontology.types {
            let nodes = view.nodes_of_type(&TypeName::new(&ty.name)).await?;
            if nodes.is_empty() {
                wanted.insert(
                    format!(
                        "We have no {} recorded yet. Which ones matter and why?",
                        ty.name
                    ),
                    None,
                );
                continue;
            }
            for node in nodes {
                if !has_claims(&view, node.id).await? {
                    wanted.insert(
                        format!(
                            "What should we know about {}?",
                            display_name(&node.props, node.id)
                        ),
                        Some(node.id),
                    );
                }
            }
        }

        let mut tx = self.graph.tx(ctx, &BranchName::main()).await?;
        let mut created = Vec::new();
        for (text, target) in wanted {
            let id = question_id(&text);
            if existing.contains(&id) {
                continue;
            }
            tx.put(Record::new(Question {
                id,
                text,
                status: QuestionStatus::Open,
                priority: GAP_PRIORITY,
                target,
            }))?;
            created.push(id);
        }
        if tx.is_empty() {
            return Ok(created);
        }
        tx.commit_at(
            Cause::System {
                job: "find_gaps".to_owned(),
            },
            "interview agenda: coverage gaps",
            Vec::new(),
            now,
        )
        .await?;
        Ok(created)
    }

    /// Open questions the principal may read, most valuable first, with their score.
    pub async fn ranked(
        &self,
        view: &View,
    ) -> Result<Vec<(Authorized<Record<Question>>, f64)>, InterviewError> {
        let mut out = Vec::new();
        for q in view.records::<Question>().await? {
            if q.value.status != QuestionStatus::Open {
                continue;
            }
            let mut score = q.value.priority;
            let qid: NodeId = q.value.id.into();
            let mut conflict_open = false;
            for (_, node) in view.out(qid, Some(SPAWNED_BY)).await? {
                if node.ty.as_str() != "Conflict" {
                    continue;
                }
                let c: Record<Conflict> = Record::from_node(&node)?;
                if c.value.status == ConflictStatus::Open {
                    conflict_open = true;
                }
            }
            if conflict_open {
                score += CONFLICT_BOOST;
            }
            if let Some(target) = q.value.target
                && view.node(target).await?.is_some()
                && !has_claims(view, target).await?
            {
                score += UNCOVERED_BOOST;
            }
            if let Some(node) = view.node(qid).await? {
                let asks = node
                    .get()
                    .props
                    .get("asks")
                    .and_then(serde_json::Value::as_u64)
                    .unwrap_or(1);
                if asks > 1 {
                    score += (ASKS_WEIGHT * (asks as f64).ln()).min(ASKS_CAP);
                }
            }
            out.push((q, score));
        }
        out.sort_by(|a, b| {
            b.1.total_cmp(&a.1)
                .then_with(|| a.0.value.id.cmp(&b.0.value.id))
        });
        Ok(out)
    }

    /// Who should be asked (system ctx).
    pub async fn interviewee_for(
        &self,
        ctx: &TenantCtx,
        question: QuestionId,
    ) -> Result<Option<PersonId>, InterviewError> {
        self.graph.system_store(ctx)?;
        let view = self.graph.view(ctx, &Ref::main()).await?;
        let qid: NodeId = question.into();
        let Some(q) = view.record::<Question>(qid).await? else {
            return Err(InterviewError::UnknownQuestion(question));
        };
        for (_, node) in view.out(qid, Some(SPAWNED_BY)).await? {
            if node.ty.as_str() != "Conflict" {
                continue;
            }
            let c: Record<Conflict> = Record::from_node(&node)?;
            if let Some(owner) = c.value.owner {
                return Ok(Some(owner));
            }
        }
        let Some(target) = q.value.target else {
            return Ok(None);
        };
        for (_, node) in view.out(target, Some(OWNED_BY)).await? {
            if node.ty.as_str() == "Person" {
                return Ok(Some(node.id.into()));
            }
        }
        let mut counts: BTreeMap<PersonId, usize> = BTreeMap::new();
        for (_, node) in view.inn(target, Some(ABOUT)).await? {
            if node.ty.as_str() != "Claim" {
                continue;
            }
            let claim: Record<Claim> = Record::from_node(&node)?;
            if claim.value.status != ClaimStatus::Active {
                continue;
            }
            for (_, who) in view.out(node.id, Some(ASSERTED_BY)).await? {
                if who.ty.as_str() == "Person" {
                    *counts.entry(who.id.into()).or_default() += 1;
                }
            }
        }
        // BTreeMap iterates by ascending id; keep the first maximum so ties go to the lowest id.
        let mut best: Option<(PersonId, usize)> = None;
        for (p, n) in counts {
            if best.is_none_or(|(_, bn)| n > bn) {
                best = Some((p, n));
            }
        }
        Ok(best.map(|(p, _)| p))
    }
}
