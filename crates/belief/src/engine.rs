//! The belief engine: gathers claim evidence from the graph, rescores claims and learns
//! per-person reliability from resolved conflicts.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ko_graph::{Graph, GraphError};
use ko_kernel::{
    BranchName, CONTRADICTS, Cause, Claim, ClaimId, ClaimStatus, Conflict, ConflictId,
    ConflictStatus, DERIVED_FROM, Document, KernelError, KernelType, Label, LabelSet, Node, NodeId,
    PersonId, Record, SUPPORTS, Source, SourceContent, SourceId, TenantCtx, TypeName,
};
use ko_ontology::Ontology;
use ko_store::{ChangeSet, Commit, Ref, Store, StoreError};
use uuid::Uuid;

use crate::config::BeliefConfig;
use crate::reliability::Reliability;
use crate::score::{Assertion, ClaimEvidence, Linked, ResolutionOutcome, Score, score};

/// Node type of the internal per-(person, area) reliability records.
pub const RELIABILITY_TYPE: &str = "Reliability";
/// Label carried by internal nodes; no role is ever cleared for it.
pub const LABEL_INTERNAL: &str = "internal";

/// Area used when a claim's subject node does not exist.
const UNKNOWN_AREA: &str = "unknown";
/// Reliability used when a source has no author.
const NEUTRAL_RELIABILITY: f64 = 0.5;
/// Beliefs closer than this are considered unchanged.
const BELIEF_EPSILON: f64 = 1e-9;
/// Namespace for deterministic reliability node ids.
const NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6f6e_6265_6c69_6566_0000_0000_0001);

/// Deterministic node id of the reliability record of `person` in `area`.
pub fn reliability_node_id(person: PersonId, area: &str) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(
        &NAMESPACE,
        format!("reliability:{person}:{area}").as_bytes(),
    ))
}

#[derive(Debug, thiserror::Error)]
pub enum BeliefError {
    #[error(transparent)]
    Graph(#[from] GraphError),
    #[error(transparent)]
    Store(#[from] StoreError),
    #[error(transparent)]
    Kernel(#[from] KernelError),
    #[error("unknown claim: {0}")]
    UnknownClaim(ClaimId),
    #[error("unknown conflict: {0}")]
    UnknownConflict(ConflictId),
    /// The ontology stored in the graph could not be read.
    #[error("ontology error: {0}")]
    Ontology(String),
}

impl From<ko_ontology::OntologyError> for BeliefError {
    fn from(e: ko_ontology::OntologyError) -> Self {
        match e {
            ko_ontology::OntologyError::Store(e) => BeliefError::Store(e),
            ko_ontology::OntologyError::Kernel(e) => BeliefError::Kernel(e),
            other => BeliefError::Ontology(other.to_string()),
        }
    }
}

/// Every score computed by [`BeliefEngine::recompute`] and the commit that stored the changes.
#[derive(Debug, Clone)]
pub struct Recomputed {
    pub scores: Vec<(ClaimId, Score)>,
    pub commit: Option<Commit>,
}

/// Keeps claim beliefs equal to the score of their evidence.
#[derive(Clone)]
pub struct BeliefEngine {
    graph: Graph,
    config: BeliefConfig,
}

/// A source of a claim, resolved from the graph.
struct SourceInfo {
    source: Source,
    origin: String,
}

impl BeliefEngine {
    pub fn new(graph: Graph, config: BeliefConfig) -> Self {
        Self { graph, config }
    }

    /// Gathers the evidence for one claim at `at`. `ctx` must be a system ctx.
    pub async fn evidence_for(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        claim: ClaimId,
    ) -> Result<ClaimEvidence, BeliefError> {
        let store = self.graph.system_store(ctx)?;
        let ontology = ko_ontology::load(&*store, ctx, at).await?;
        let record = load_claim(&*store, ctx, at, claim).await?;
        self.evidence(&*store, ctx, at, &ontology, &record.value)
            .await
    }

    /// Rescores the claims and writes changed beliefs in one commit on `branch`.
    /// Returns every (claim, score) computed; `None` commit when nothing changed.
    pub async fn recompute(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        claims: &[ClaimId],
        now: DateTime<Utc>,
    ) -> Result<Recomputed, BeliefError> {
        let store = self.graph.system_store(ctx)?;
        let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
        let at = Ref::Commit(head.clone());
        let ontology = ko_ontology::load(&*store, ctx, &at).await?;

        let mut seen = BTreeSet::new();
        let mut scores = Vec::new();
        let mut changes = ChangeSet::new();
        for &id in claims {
            if !seen.insert(id) {
                continue;
            }
            let mut record = load_claim(&*store, ctx, &at, id).await?;
            if record.value.status != ClaimStatus::Active {
                continue;
            }
            let evidence = self
                .evidence(&*store, ctx, &at, &ontology, &record.value)
                .await?;
            let computed = score(&self.config, &evidence, now);
            if (computed.belief.value() - record.value.belief.value()).abs() > BELIEF_EPSILON {
                record.value.belief = computed.belief;
                changes.put_record(&record)?;
            }
            scores.push((id, computed));
        }
        let commit = if changes.is_empty() {
            None
        } else {
            let meta = ko_kernel::CommitMeta {
                actor: ctx.actor().clone(),
                cause: Cause::System {
                    job: "belief".to_owned(),
                },
                message: "recompute claim beliefs".to_owned(),
                derived_from: Vec::new(),
                at: now,
            };
            Some(
                store
                    .commit(ctx, branch, Some(&head), changes, meta)
                    .await?,
            )
        };
        Ok(Recomputed { scores, commit })
    }

    /// Claims whose belief may have changed because of `commit`: claims it touched, plus
    /// claims linked to those by `supports`/`contradicts`, plus claims named in conflicts it
    /// touched. Sorted, deduplicated.
    pub async fn affected_by(
        &self,
        ctx: &TenantCtx,
        commit: &Commit,
    ) -> Result<Vec<ClaimId>, BeliefError> {
        let store = self.graph.system_store(ctx)?;
        let at = Ref::Commit(commit.id.clone());
        let parent = commit.parents.first().map(|p| Ref::Commit(p.clone()));
        let claim_ty = TypeName::new(Claim::TYPE);

        // Touched claims, and claims named by touched conflicts or derived from touched sources.
        let mut touched: BTreeSet<NodeId> = BTreeSet::new();
        for &id in &commit.changed_nodes {
            let Some(node) = store.get_node(ctx, &at, id).await? else {
                continue;
            };
            match node.ty.as_str() {
                Claim::TYPE => {
                    touched.insert(id);
                }
                Conflict::TYPE => {
                    let record = Record::<Conflict>::from_node(&node)?;
                    touched.extend(record.value.claims.iter().map(|c| NodeId::from(*c)));
                }
                Source::TYPE => {
                    for e in store.edges_to(ctx, &at, id, Some(DERIVED_FROM)).await? {
                        touched.insert(e.from);
                    }
                }
                _ => {}
            }
        }
        // Touched edges: both endpoints of a changed support/contradiction link.
        for &id in &commit.changed_edges {
            let mut edge = store.get_edge(ctx, &at, id).await?;
            if edge.is_none()
                && let Some(p) = &parent
            {
                edge = store.get_edge(ctx, p, id).await?;
            }
            if let Some(e) = edge
                && matches!(e.ty.as_str(), SUPPORTS | CONTRADICTS)
            {
                touched.insert(e.from);
                touched.insert(e.to);
            }
        }

        let mut out: BTreeSet<ClaimId> = BTreeSet::new();
        let is_claim = |node: Option<Node>, id: NodeId, out: &mut BTreeSet<ClaimId>| {
            if node.is_some_and(|n| n.ty == claim_ty) {
                out.insert(ClaimId::from(id));
            }
        };
        for &id in &touched {
            let node = store.get_node(ctx, &at, id).await?;
            if !node.as_ref().is_some_and(|n| n.ty == claim_ty) {
                continue;
            }
            out.insert(ClaimId::from(id));
            for ty in [SUPPORTS, CONTRADICTS] {
                for e in store.edges_from(ctx, &at, id, Some(ty)).await? {
                    let n = store.get_node(ctx, &at, e.to).await?;
                    is_claim(n, e.to, &mut out);
                }
                for e in store.edges_to(ctx, &at, id, Some(ty)).await? {
                    let n = store.get_node(ctx, &at, e.from).await?;
                    is_claim(n, e.from, &mut out);
                }
            }
        }
        Ok(out.into_iter().collect())
    }

    /// Reliability of a person for claims about nodes of type `area`.
    pub async fn reliability(
        &self,
        ctx: &TenantCtx,
        at: &Ref,
        person: PersonId,
        area: &str,
    ) -> Result<Reliability, BeliefError> {
        let store = self.graph.system_store(ctx)?;
        Ok(read_reliability(&*store, ctx, at, person, area)
            .await?
            .map(|(r, _)| r)
            .unwrap_or(Reliability::UNKNOWN))
    }

    /// Applies a resolved conflict to the reliability of the people who asserted its claims.
    /// Idempotent per conflict.
    pub async fn learn_from_resolution(
        &self,
        ctx: &TenantCtx,
        branch: &BranchName,
        conflict: ConflictId,
        now: DateTime<Utc>,
    ) -> Result<Option<Commit>, BeliefError> {
        let store = self.graph.system_store(ctx)?;
        let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
        let at = Ref::Commit(head.clone());

        let node = store
            .get_node(ctx, &at, conflict.into())
            .await?
            .filter(|n| n.ty.as_str() == Conflict::TYPE)
            .ok_or(BeliefError::UnknownConflict(conflict))?;
        let record = Record::<Conflict>::from_node(&node)?;
        let conflict_value = record.value;
        let resolution = match (&conflict_value.status, &conflict_value.resolution) {
            (ConflictStatus::Resolved, Some(r)) => r,
            _ => return Err(BeliefError::UnknownConflict(conflict)),
        };
        let Some(winner) = resolution.winner else {
            return Ok(None);
        };

        let mut claim_ids: BTreeSet<ClaimId> = conflict_value.claims.iter().copied().collect();
        claim_ids.insert(winner);

        // (person, area) -> outcomes to observe, one per claim.
        let mut observations: BTreeMap<(PersonId, String), Vec<ResolutionOutcome>> =
            BTreeMap::new();
        for id in claim_ids {
            let Some(claim) = store
                .get_node(ctx, &at, id.into())
                .await?
                .filter(|n| n.ty.as_str() == Claim::TYPE)
            else {
                continue;
            };
            let claim = Record::<Claim>::from_node(&claim)?.value;
            let area = area_of(&*store, ctx, &at, &claim).await?;
            let outcome = if id == winner {
                ResolutionOutcome::Won
            } else {
                ResolutionOutcome::Lost
            };
            let authors: BTreeSet<PersonId> = sources_of(&*store, ctx, &at, id)
                .await?
                .into_iter()
                .filter_map(|s| s.source.author)
                .collect();
            for person in authors {
                observations
                    .entry((person, area.clone()))
                    .or_default()
                    .push(outcome);
            }
        }

        let conflict_key = conflict.to_string();
        let mut changes = ChangeSet::new();
        for ((person, area), outcomes) in observations {
            let (mut rel, mut applied) = read_reliability(&*store, ctx, &at, person, &area)
                .await?
                .unwrap_or((Reliability::UNKNOWN, Vec::new()));
            if applied.contains(&conflict_key) {
                continue;
            }
            for o in outcomes {
                rel = rel.observe(o);
            }
            applied.push(conflict_key.clone());
            applied.sort();
            changes.put_node(reliability_node(person, &area, rel, &applied)?);
        }
        if changes.is_empty() {
            return Ok(None);
        }
        let meta = ko_kernel::CommitMeta {
            actor: ctx.actor().clone(),
            cause: Cause::System {
                job: "belief".to_owned(),
            },
            message: format!("learn reliability from conflict {conflict}"),
            derived_from: Vec::new(),
            at: now,
        };
        Ok(Some(
            store
                .commit(ctx, branch, Some(&head), changes, meta)
                .await?,
        ))
    }

    async fn evidence(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        at: &Ref,
        ontology: &Ontology,
        claim: &Claim,
    ) -> Result<ClaimEvidence, BeliefError> {
        let subject = store.get_node(ctx, at, claim.subject).await?;
        let area = subject
            .as_ref()
            .map_or(UNKNOWN_AREA.to_owned(), |n| n.ty.as_str().to_owned());
        let half_life_days = subject
            .as_ref()
            .and_then(|n| ontology.type_def(n.ty.as_str()))
            .and_then(|t| t.half_life_days);

        // Assertions.
        let retracted = claim.status == ClaimStatus::Retracted;
        let mut assertions = Vec::new();
        for s in sources_of(store, ctx, at, claim.id).await? {
            if retracted && matches!(s.source.content, SourceContent::Shredded { .. }) {
                continue;
            }
            let reliability = match s.source.author {
                Some(author) => read_reliability(store, ctx, at, author, &area)
                    .await?
                    .map_or(Reliability::UNKNOWN, |(r, _)| r)
                    .mean(),
                None => NEUTRAL_RELIABILITY,
            };
            assertions.push(Assertion {
                source_kind: s.source.kind.clone(),
                origin: s.origin.clone(),
                reliability,
                at: s.source.captured_at,
            });
        }

        // Links.
        let node_id: NodeId = claim.id.into();
        let mut supports = Vec::new();
        for e in store.edges_to(ctx, at, node_id, Some(SUPPORTS)).await? {
            if let Some(l) = self.linked(store, ctx, at, e.from).await? {
                supports.push(l);
            }
        }
        let mut contradicts = Vec::new();
        let mut other_ends = BTreeSet::new();
        for e in store.edges_to(ctx, at, node_id, Some(CONTRADICTS)).await? {
            other_ends.insert(e.from);
        }
        for e in store
            .edges_from(ctx, at, node_id, Some(CONTRADICTS))
            .await?
        {
            other_ends.insert(e.to);
        }
        for other in other_ends {
            if let Some(l) = self.linked(store, ctx, at, other).await? {
                contradicts.push(l);
            }
        }

        // Resolution: the most recent resolved conflict listing this claim decides.
        let mut decisive: Option<(DateTime<Utc>, ConflictId, Option<ClaimId>)> = None;
        // `Conflict.claims` is stored as a top-level array prop of claim id strings (the id
        // newtypes serialise transparently as hyphenated UUIDs), so `nodes_by_prop` returns
        // exactly the conflicts listing this claim, whatever their number elsewhere.
        let claim_key =
            serde_json::to_value(claim.id).map_err(|e| KernelError::Decode(e.to_string()))?;
        for node in store
            .nodes_by_prop(
                ctx,
                at,
                &TypeName::new(Conflict::TYPE),
                "claims",
                &claim_key,
            )
            .await?
        {
            let c = Record::<Conflict>::from_node(&node)?.value;
            let (ConflictStatus::Resolved, Some(r)) = (&c.status, &c.resolution) else {
                continue;
            };
            if !c.claims.contains(&claim.id) {
                continue;
            }
            let key = (r.at, c.id);
            if decisive.is_none_or(|(at, id, _)| key > (at, id)) {
                decisive = Some((r.at, c.id, r.winner));
            }
        }
        let resolution = decisive.and_then(|(_, _, winner)| match winner {
            Some(w) if w == claim.id => Some(ResolutionOutcome::Won),
            Some(_) => Some(ResolutionOutcome::Lost),
            None => None,
        });

        Ok(ClaimEvidence {
            assertions,
            supports,
            contradicts,
            resolution,
            half_life_days,
        })
    }

    /// The linked claim as evidence, or `None` when it is missing or not active.
    async fn linked(
        &self,
        store: &dyn Store,
        ctx: &TenantCtx,
        at: &Ref,
        id: NodeId,
    ) -> Result<Option<Linked>, BeliefError> {
        let Some(node) = store
            .get_node(ctx, at, id)
            .await?
            .filter(|n| n.ty.as_str() == Claim::TYPE)
        else {
            return Ok(None);
        };
        let claim = Record::<Claim>::from_node(&node)?.value;
        if claim.status != ClaimStatus::Active {
            return Ok(None);
        }
        let origin = sources_of(store, ctx, at, claim.id)
            .await?
            .into_iter()
            .next()
            .map(|s| s.origin)
            .unwrap_or_default();
        Ok(Some(Linked {
            belief: claim.belief,
            origin,
        }))
    }
}

async fn load_claim(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    id: ClaimId,
) -> Result<Record<Claim>, BeliefError> {
    let node = store
        .get_node(ctx, at, id.into())
        .await?
        .filter(|n| n.ty.as_str() == Claim::TYPE)
        .ok_or(BeliefError::UnknownClaim(id))?;
    Ok(Record::from_node(&node)?)
}

/// Type name of the claim's subject node, or `"unknown"`.
async fn area_of(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    claim: &Claim,
) -> Result<String, BeliefError> {
    Ok(store
        .get_node(ctx, at, claim.subject)
        .await?
        .map_or(UNKNOWN_AREA.to_owned(), |n| n.ty.as_str().to_owned()))
}

/// Sources reached by `derived_from` edges from the claim, sorted by source id, each with its
/// independence origin.
async fn sources_of(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    claim: ClaimId,
) -> Result<Vec<SourceInfo>, BeliefError> {
    let mut found: BTreeMap<SourceId, Source> = BTreeMap::new();
    for e in store
        .edges_from(ctx, at, claim.into(), Some(DERIVED_FROM))
        .await?
    {
        let Some(node) = store
            .get_node(ctx, at, e.to)
            .await?
            .filter(|n| n.ty.as_str() == Source::TYPE)
        else {
            continue;
        };
        let source = Record::<Source>::from_node(&node)?.value;
        found.insert(source.id, source);
    }
    let mut out = Vec::with_capacity(found.len());
    for (id, source) in found {
        let mut documents = BTreeSet::new();
        for e in store
            .edges_from(ctx, at, id.into(), Some(DERIVED_FROM))
            .await?
        {
            if let Some(n) = store.get_node(ctx, at, e.to).await?
                && n.ty.as_str() == Document::TYPE
            {
                documents.insert(n.id);
            }
        }
        let origin = match (documents.first(), source.author) {
            (Some(doc), _) => doc.to_string(),
            (None, Some(author)) => author.to_string(),
            (None, None) => id.to_string(),
        };
        out.push(SourceInfo { source, origin });
    }
    Ok(out)
}

/// The stored reliability and its applied conflict ids, if the node exists.
async fn read_reliability(
    store: &dyn Store,
    ctx: &TenantCtx,
    at: &Ref,
    person: PersonId,
    area: &str,
) -> Result<Option<(Reliability, Vec<String>)>, BeliefError> {
    let Some(node) = store
        .get_node(ctx, at, reliability_node_id(person, area))
        .await?
        .filter(|n| n.ty.as_str() == RELIABILITY_TYPE)
    else {
        return Ok(None);
    };
    let num = |key: &str| {
        node.props
            .get(key)
            .and_then(serde_json::Value::as_f64)
            .unwrap_or(1.0)
    };
    let applied = node
        .props
        .get("applied_conflicts")
        .and_then(serde_json::Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(|v| v.as_str().map(str::to_owned))
                .collect()
        })
        .unwrap_or_default();
    Ok(Some((
        Reliability {
            alpha: num("alpha"),
            beta: num("beta"),
        },
        applied,
    )))
}

fn reliability_node(
    person: PersonId,
    area: &str,
    rel: Reliability,
    applied: &[String],
) -> Result<Node, BeliefError> {
    let mut props = ko_kernel::Props::new();
    props.insert("person".to_owned(), serde_json::json!(person.to_string()));
    props.insert("area".to_owned(), serde_json::json!(area));
    props.insert("alpha".to_owned(), serde_json::json!(rel.alpha));
    props.insert("beta".to_owned(), serde_json::json!(rel.beta));
    props.insert("applied_conflicts".to_owned(), serde_json::json!(applied));
    Ok(Node {
        id: reliability_node_id(person, area),
        ty: TypeName::new(RELIABILITY_TYPE),
        props,
        labels: LabelSet::from_labels([Label::new(LABEL_INTERNAL)?]),
        scopes: BTreeSet::new(),
    })
}
