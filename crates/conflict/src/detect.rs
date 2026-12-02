//! Detection of contradictions and support between claims (runs as the system).

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ko_graph::Graph;
use ko_kernel::{
    BranchName, CONTRADICTS, Cause, Claim, ClaimId, CommitMeta, Conflict, ConflictId,
    ConflictStatus, Edge, NodeId, OWNED_BY, PersonId, Question, QuestionId, QuestionStatus, Record,
    SPAWNED_BY, SUPPORTS, TenantCtx, TypeName,
};
use ko_models::{ChatModel, ChatRequest, ModelError, Purpose};
use ko_store::{ChangeSet, Ref, Store, records_of};
use serde::Deserialize;
use serde_json::json;

use crate::{ConflictError, DetectConfig, Detection, Relation, eligible, structurally_contradict};

const JOB: &str = "conflict-detect";

const SYSTEM_PROMPT: &str = "You compare a new statement with numbered existing statements \
from a company knowledge base. For each candidate decide whether it contradicts the new \
statement (they cannot both be true in the same situation), supports it (they agree), or is \
unrelated. Reply with JSON only.";

#[derive(Deserialize)]
struct ModelReply {
    /// Absent means the model found nothing to report.
    #[serde(default)]
    results: Vec<ModelResult>,
}

#[derive(Deserialize)]
struct ModelResult {
    index: i64,
    relation: Relation,
    #[allow(dead_code)]
    #[serde(default)]
    explanation: String,
}

fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "results": {
                "type": "array",
                "items": {
                    "type": "object",
                    "properties": {
                        "index": { "type": "integer" },
                        "relation": {
                            "type": "string",
                            "enum": ["contradicts", "supports", "unrelated"]
                        },
                        "explanation": { "type": "string" }
                    },
                    "required": ["index", "relation", "explanation"]
                }
            }
        },
        "required": ["results"]
    })
}

fn ordered(a: NodeId, b: NodeId) -> (NodeId, NodeId) {
    if a <= b { (a, b) } else { (b, a) }
}

struct Run<'a> {
    store: &'a dyn Store,
    ctx: &'a TenantCtx,
    at: Ref,
    now: DateTime<Utc>,
    claims: BTreeMap<ClaimId, Record<Claim>>,
    conflicts: BTreeMap<ConflictId, Record<Conflict>>,
    touched: BTreeSet<ConflictId>,
    changes: ChangeSet,
    contradicts: BTreeSet<(NodeId, NodeId)>,
    supports: BTreeSet<(NodeId, NodeId)>,
    out: Detection,
}

impl Run<'_> {
    async fn edge_exists(
        &self,
        ty: &str,
        from: NodeId,
        to: NodeId,
        either: bool,
    ) -> Result<bool, ConflictError> {
        let forward = self
            .store
            .edges_from(self.ctx, &self.at, from, Some(ty))
            .await?
            .iter()
            .any(|e| e.to == to);
        if forward || !either {
            return Ok(forward);
        }
        Ok(self
            .store
            .edges_from(self.ctx, &self.at, to, Some(ty))
            .await?
            .iter()
            .any(|e| e.to == from))
    }

    async fn subject_title(&self, subject: NodeId) -> Result<String, ConflictError> {
        let Some(node) = self.store.get_node(self.ctx, &self.at, subject).await? else {
            return Ok("unknown".to_owned());
        };
        for key in ["name", "title", "display_name"] {
            if let Some(s) = node.props.get(key).and_then(|v| v.as_str()) {
                return Ok(s.to_owned());
            }
        }
        Ok(node.ty.as_str().to_owned())
    }

    async fn owner_of(&self, subject: NodeId) -> Result<Option<PersonId>, ConflictError> {
        let mut owners: Vec<NodeId> = self
            .store
            .edges_from(self.ctx, &self.at, subject, Some(OWNED_BY))
            .await?
            .into_iter()
            .map(|e| e.to)
            .collect();
        owners.sort();
        for o in owners {
            if let Some(n) = self.store.get_node(self.ctx, &self.at, o).await?
                && n.ty.as_str() == "Person"
            {
                return Ok(Some(o.into()));
            }
        }
        Ok(None)
    }

    fn mark(&mut self, id: ConflictId) {
        self.touched.insert(id);
        if !self.out.conflicts.contains(&id) {
            self.out.conflicts.push(id);
        }
    }

    async fn record_contradiction(&mut self, n: ClaimId, e: ClaimId) -> Result<(), ConflictError> {
        let (nn, en): (NodeId, NodeId) = (n.into(), e.into());
        if self.contradicts.contains(&ordered(nn, en))
            || self.edge_exists(CONTRADICTS, nn, en, true).await?
        {
            return Ok(());
        }
        self.contradicts.insert(ordered(nn, en));
        self.changes.put_edge(Edge::new(CONTRADICTS, nn, en));

        let (Some(nrec), Some(erec)) = (self.claims.get(&n).cloned(), self.claims.get(&e).cloned())
        else {
            return Ok(());
        };
        let existing = self
            .conflicts
            .values()
            .find(|c| {
                matches!(
                    c.value.status,
                    ConflictStatus::Open | ConflictStatus::InReview
                ) && c.value.claims.contains(&e)
            })
            .map(|c| c.value.id);
        if let Some(cid) = existing {
            if let Some(c) = self.conflicts.get_mut(&cid) {
                if !c.value.claims.contains(&n) {
                    c.value.claims.push(n);
                }
                c.labels = c.labels.union(&nrec.labels);
                c.scopes.extend(nrec.scopes.iter().copied());
            }
            self.mark(cid);
            return Ok(());
        }

        let subject = erec.value.subject;
        let title = self.subject_title(subject).await?;
        let owner = self.owner_of(subject).await?;
        let cid = ConflictId::new();
        let labels = erec.labels.union(&nrec.labels);
        let mut scopes = erec.scopes.clone();
        scopes.extend(nrec.scopes.iter().copied());
        let conflict = Conflict {
            id: cid,
            claims: vec![e, n],
            status: ConflictStatus::Open,
            owner,
            summary: format!(
                "Claims about \"{title}\" disagree: \"{}\" vs \"{}\"",
                erec.value.statement, nrec.value.statement
            ),
            resolution: None,
            opened_at: self.now,
        };
        self.conflicts.insert(
            cid,
            Record {
                value: conflict,
                labels: labels.clone(),
                scopes: scopes.clone(),
            },
        );
        self.mark(cid);

        let question = Question {
            id: QuestionId::new(),
            text: format!(
                "Two statements about \"{title}\" disagree: (1) \"{}\" (2) \"{}\". Which is \
                 correct, or are both true in different situations?",
                erec.value.statement, nrec.value.statement
            ),
            status: QuestionStatus::Open,
            priority: 1.0,
            target: Some(subject),
        };
        let qid = question.id;
        self.changes.put_record(&Record {
            value: question,
            labels,
            scopes,
        })?;
        self.changes
            .put_edge(Edge::new(SPAWNED_BY, qid.into(), cid.into()));
        self.out.questions.push(qid);
        Ok(())
    }

    async fn record_support(&mut self, n: ClaimId, e: ClaimId) -> Result<(), ConflictError> {
        let (nn, en): (NodeId, NodeId) = (n.into(), e.into());
        if self.supports.contains(&(nn, en)) || self.edge_exists(SUPPORTS, nn, en, false).await? {
            return Ok(());
        }
        self.supports.insert((nn, en));
        self.changes.put_edge(Edge::new(SUPPORTS, nn, en));
        self.out.supports.push((n, e));
        Ok(())
    }
}

pub(crate) async fn detect(
    graph: &Graph,
    model: &dyn ChatModel,
    config: &DetectConfig,
    ctx: &TenantCtx,
    branch: &BranchName,
    new_claims: &[ClaimId],
    now: DateTime<Utc>,
) -> Result<Detection, ConflictError> {
    let store = graph.system_store(ctx)?;
    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let at = Ref::Commit(head.clone());

    let claims: BTreeMap<ClaimId, Record<Claim>> = records_of::<Claim>(&*store, ctx, &at)
        .await?
        .into_iter()
        .map(|r| (r.value.id, r))
        .collect();
    let conflicts: BTreeMap<ConflictId, Record<Conflict>> =
        records_of::<Conflict>(&*store, ctx, &at)
            .await?
            .into_iter()
            .map(|r| (r.value.id, r))
            .collect();

    let mut run = Run {
        store: &*store,
        ctx,
        at: at.clone(),
        now,
        claims,
        conflicts,
        touched: BTreeSet::new(),
        changes: ChangeSet::new(),
        contradicts: BTreeSet::new(),
        supports: BTreeSet::new(),
        out: Detection {
            conflicts: Vec::new(),
            questions: Vec::new(),
            supports: Vec::new(),
            commit: None,
        },
    };

    // Distinct new claims, in call order. A new claim is compared with every other eligible
    // claim except new claims that come after it (those compare against it in their turn).
    let mut order: Vec<ClaimId> = Vec::new();
    for id in new_claims {
        if !order.contains(id) {
            order.push(*id);
        }
    }

    for (i, nid) in order.iter().enumerate() {
        let Some(n) = run.claims.get(nid).map(|r| r.value.clone()) else {
            continue;
        };
        if !eligible(&n) {
            continue;
        }
        let later: &[ClaimId] = &order[i + 1..];
        let others: Vec<Claim> = run
            .claims
            .values()
            .map(|r| &r.value)
            .filter(|c| c.id != n.id && eligible(c) && !later.contains(&c.id))
            .cloned()
            .collect();

        let mut decided: BTreeSet<ClaimId> = BTreeSet::new();
        for e in &others {
            if structurally_contradict(&n, e) {
                decided.insert(e.id);
                run.record_contradiction(n.id, e.id).await?;
            }
        }

        if !config.use_model || config.neighbours == 0 {
            continue;
        }
        let mut candidates: Vec<&Claim> = others
            .iter()
            .filter(|c| c.subject == n.subject && !decided.contains(&c.id))
            .take(config.neighbours)
            .collect();
        if candidates.len() < config.neighbours {
            let limit = config.neighbours.saturating_mul(4).max(8);
            let hits = store
                .search_text(
                    ctx,
                    &at,
                    &n.statement,
                    Some(&[TypeName::new("Claim")]),
                    limit,
                )
                .await?;
            for hit in hits {
                if candidates.len() >= config.neighbours {
                    break;
                }
                let id: ClaimId = hit.node.into();
                if decided.contains(&id) || candidates.iter().any(|c| c.id == id) {
                    continue;
                }
                if let Some(c) = others.iter().find(|c| c.id == id) {
                    candidates.push(c);
                }
            }
        }
        if candidates.is_empty() {
            continue;
        }

        let mut prompt = format!("New statement:\n{}\n\nCandidates:\n", n.statement);
        for (idx, c) in candidates.iter().enumerate() {
            prompt.push_str(&format!("[{idx}] {}\n", c.statement));
        }
        prompt.push_str("\nJudge every candidate by its index (0-based).");
        let request = ChatRequest::new(Purpose::ConflictCheck, prompt)
            .with_system(SYSTEM_PROMPT)
            .with_schema(schema());
        // A reply that still lacks `results` after the retries means "nothing found": one
        // unhelpful reply must not fail the whole detection (and with it the ingest job).
        let reply: ModelReply = match model.chat(request).await {
            Ok(r) => r.parse()?,
            Err(ModelError::SchemaViolation(_)) => {
                tracing::warn!(
                    purpose = "conflict_check",
                    error_kind = "schema_violation",
                    "model reply did not match the schema; treating it as no findings"
                );
                continue;
            }
            Err(e) => return Err(e.into()),
        };
        let ids: Vec<ClaimId> = candidates.iter().map(|c| c.id).collect();
        for r in reply.results {
            let Some(e) = usize::try_from(r.index).ok().and_then(|i| ids.get(i)) else {
                continue;
            };
            match r.relation {
                Relation::Contradicts => run.record_contradiction(n.id, *e).await?,
                Relation::Supports => run.record_support(n.id, *e).await?,
                Relation::Unrelated => {}
            }
        }
    }

    for cid in std::mem::take(&mut run.touched) {
        if let Some(rec) = run.conflicts.get(&cid) {
            run.changes.put_record(rec)?;
        }
    }
    if run.changes.is_empty() {
        return Ok(run.out);
    }
    let meta = CommitMeta {
        actor: ctx.actor().clone(),
        cause: Cause::System {
            job: JOB.to_owned(),
        },
        message: format!("detect conflicts for {} new claim(s)", order.len()),
        derived_from: Vec::new(),
        at: now,
    };
    let commit = store
        .commit(ctx, branch, Some(&head), run.changes, meta)
        .await?;
    run.out.commit = Some(commit);
    Ok(run.out)
}
