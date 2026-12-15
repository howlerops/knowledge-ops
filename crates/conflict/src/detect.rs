//! Detection of contradictions and support between claims (runs as the system).

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use futures::future::BoxFuture;
use futures::{FutureExt, StreamExt};
use ko_graph::{Graph, TextSearch};
use ko_index::EmbeddingIndex;
use ko_kernel::KernelType;
use ko_kernel::{
    BranchName, CONTRADICTS, Cause, Claim, ClaimId, CommitMeta, Conflict, ConflictId,
    ConflictStatus, Edge, EdgeId, NodeId, OWNED_BY, PersonId, Question, QuestionId, QuestionStatus,
    Record, SPAWNED_BY, SUPPORTS, TenantCtx, TypeName,
};
use ko_models::{ChatModel, ChatRequest, Embedder, ModelError, Purpose};
use ko_store::{ChangeSet, Ref, Store, StoreError, get_record, records_of};

use crate::sweep::Retries;
use serde::Deserialize;
use serde_json::json;

use crate::carry::{Carry, Kept};
use crate::recheck::{Mark, Scope};
use crate::repin;
use crate::{ConflictError, DetectConfig, Detection, Relation, eligible, structurally_contradict};

const JOB: &str = "conflict-detect";

/// Appended to a candidate the structural rule matched. Scripted models in tests key on it.
pub const STRUCTURAL_HINT: &str = " (filed: same subject and attribute, different value)";

const SYSTEM_PROMPT: &str = "You compare a new statement with numbered existing statements \
from a company knowledge base. For each candidate decide whether it contradicts the new \
statement, supports it, or is unrelated.\n\
\n\
Two statements contradict only if they cannot both be true about the same thing at the same \
time. Everything else is not a contradiction. In particular these do not contradict:\n\
\n\
1. Different attributes of one entity. Example: \"Acme has payment terms of net 30\" and \
\"Acme pays an annual platform fee of 12,000 euros\" (terms and fee are different facts). \
Example: \"Initech is based in Berlin\" and \"Initech has 40 employees\".\n\
2. Different time periods. Example: \"Acme's current contract runs to 2027\" and \"Acme's \
previous contract ran to 2024\". Example: \"In 2023 Globex paid net 60\" and \"Since 2025 \
Globex pays net 30\".\n\
3. A fact and an opinion about it. Example: \"Acme pays net 30\" and \"Priya thinks Acme \
should be on net 45\". Example: \"The Berlin office has 12 desks\" and \"Tom feels the \
Berlin office is too small\".\n\
\n\
Reported speech: when statements attribute different values for the same attribute of the \
same thing to different people or documents, judge the underlying claims, not the act of \
saying. The attribution tells you who to ask; it does not make both true. Example: \"Maria \
from finance reports that Initech's contract specifies net 30\" and \"Tom says Initech's \
payment terms are net 60\" contradict (net 30 versus net 60 for one customer). Example: \
\"according to the price list Acme's fee is 9,000 euros\" and \"Lea says Acme's fee is \
12,000 euros\" contradict. An explicit opinion or impression (\"thinks\", \"feels\") \
against a fact still does not.\n\
\n\
Corrections: when the same person gives an earlier account and then corrects it, about the \
same attribute (\"Acme pays net 30\", then \"no wait, Acme pays net 45\"), the later statement \
replaces the earlier one. That is a supersession, not a disagreement between people: answer \
unrelated and leave the replacement to the step that records corrections. Two different people \
or documents that give different values for one attribute still contradict.\n\
\n\
Different customers or other different things never contradict each other, however alike \
the wording: \"Alpha renews every March\" and \"Beta renews every June\" are two facts about \
two customers. A candidate about another subject is related to the new statement only when it \
is about the very same thing under another name or role.\n\
\n\
Rules, limits, thresholds, targets and periods for the same purpose contradict when their \
values differ, even when they come from different documents or are worded differently: how \
long customer data is kept after a contract ends, the amount a manager may approve alone, the \
nightly limit for a hotel, a response-time commitment, the smallest team the company sells to, \
the length of an on-call rotation, a recovery objective, how long an outage lasted. Different \
words for one measure (a rotation and a shift, a limit and a maximum, \"at least 6\" and \"8 or \
more\") are not different attributes. A rule that is stated for a subset (one city, one plan, \
one customer) does not contradict a rule for another subset; a rule stated for all of them, or \
with no exception, contradicts one that gives a different value for the same case. A higher \
and a lower limit for the same approval or the same period never support each other: unless \
one statement says it is an exception to the other, they cannot both be the rule.\n\
\n\
These do contradict: \"Acme pays net 30\" and \"Acme pays net 60\" (one customer, one \
attribute, same period); \"Zed's headquarters is in Oslo\" and \"Zed's headquarters is in \
Bergen\". A statement may be about the same thing as the new one even when it is phrased \
around a different subject (a customer and its contract, a person and their statement about \
the customer): judge the meaning, not the wording. A candidate that agrees with the new \
statement supports it. A candidate marked \"(filed: same subject and attribute, different \
value)\" was recorded that way by an automatic step, which can file things wrongly: treat the \
mark as a hint to look closely, not as a verdict. When unsure, answer unrelated. Keep each explanation to one short \
sentence. Reply with JSON only.";

/// How many conflict checks of one run may be in flight at once (spec 0176).
///
/// The checks of a run do not depend on one another (each reads the stored head and its own
/// candidates; the verdicts are applied afterwards, in claim order), so the cap is only a
/// ceiling on fan-out: the model limiter (`ko_models::RetryPolicy::max_concurrency`, 8 by
/// default, at most 32) decides how many reach the provider and queues the rest in its
/// background lane. It was 8 before spec 0176, the limiter's default, which made a group of
/// 20 to 25 claims three rounds of calls; it is 32, the largest limit the server accepts
/// (`KO_MODEL_MAX_CONCURRENCY`), so that the limiter is the bound and a group is one round
/// whenever the limiter has the places. [`crate::ConflictEngine::with_check_concurrency`] sets
/// another cap for one engine (1 is the one-call-at-a-time reference).
pub const MAX_CONCURRENT_CHECKS: usize = 32;

/// One new claim's model check, prepared before any call is made.
pub(crate) struct Job {
    pub claim: ClaimId,
    pub candidates: Vec<ClaimId>,
    pub request: ChatRequest,
}

/// One model call. A reply that lacks `results` after the retries, or was cut off, means
/// "nothing found" for that claim only (`Ok(None)`): one unhelpful reply must not fail the
/// whole detection (and with it the ingest job). Any other error is returned.
pub(crate) async fn judge(
    model: &dyn ChatModel,
    request: ChatRequest,
) -> Result<Option<ModelReply>, ConflictError> {
    match model.chat(request).await {
        Ok(r) => Ok(Some(r.parse()?)),
        Err(ModelError::SchemaViolation(_)) => {
            tracing::warn!(
                purpose = "conflict_check",
                error_kind = "schema_violation",
                "model reply did not match the schema; treating it as no findings"
            );
            Ok(None)
        }
        Err(ModelError::Truncated { .. }) => {
            tracing::warn!(
                purpose = "conflict_check",
                error_kind = "truncated",
                "model reply was cut off; treating it as no findings"
            );
            Ok(None)
        }
        Err(e) => Err(e.into()),
    }
}

#[derive(Deserialize)]
pub(crate) struct ModelReply {
    /// Absent means the model found nothing to report.
    #[serde(default)]
    pub(crate) results: Vec<ModelResult>,
}

#[derive(Deserialize)]
pub(crate) struct ModelResult {
    pub(crate) index: i64,
    pub(crate) relation: Relation,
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

/// The JSON a record stores for `v` (ids and enums are strings), as `nodes_by_prop` compares it.
pub(crate) fn prop_value<T: serde::Serialize>(v: T) -> Result<serde_json::Value, ConflictError> {
    serde_json::to_value(v)
        .map_err(|e| ConflictError::Kernel(ko_kernel::KernelError::Decode(e.to_string())))
}

fn ordered(a: NodeId, b: NodeId) -> (NodeId, NodeId) {
    if a <= b { (a, b) } else { (b, a) }
}

/// Claims of one run whose conflicts are read one claim at a time before the open conflicts are
/// read once instead (two reads: `open` and `in_review`).
pub(crate) const PER_CLAIM_READS: usize = 2;

pub(crate) struct Run<'a> {
    pub(crate) store: &'a dyn Store,
    pub(crate) ctx: &'a TenantCtx,
    pub(crate) at: Ref,
    pub(crate) now: DateTime<Utc>,
    /// The text index, for a run at the head of `main` (spec 0143): the lexical candidate
    /// sources ask it for ids instead of the store. `None`: the store's search and listing.
    pub(crate) text: Option<Arc<dyn TextSearch>>,
    /// Claims read so far (a cache of the stored head; nothing in a run changes a claim).
    pub(crate) claims: BTreeMap<ClaimId, Record<Claim>>,
    /// Ids asked for by id and found missing or not a claim: not asked again.
    absent_claims: BTreeSet<ClaimId>,
    /// Claim ids per subject, once the claims of that subject were read.
    by_subject: BTreeMap<NodeId, Vec<ClaimId>>,
    /// `true` once every claim was listed (only the lexical candidate source needs it).
    all_claims: bool,
    /// The claim ids of the subjects read in earlier runs of the engine, at this run's head
    /// (spec 0161). `None`: every subject is read in this run (the path before 0161).
    carried: Option<Kept>,
    /// The epoch of the engine's memory when this run took it (see `Carry::put`).
    carried_epoch: u64,
    /// Conflicts read so far, with this run's edits. Never overwritten by a later read.
    pub(crate) conflicts: BTreeMap<ConflictId, Record<Conflict>>,
    /// Claims whose conflicts were read (a conflict names its claims in the `claims` array).
    conflicts_of: BTreeSet<ClaimId>,
    /// `ensure_conflicts_of` reads made one claim at a time in this run.
    pub(crate) per_claim_reads: usize,
    /// `true` once every open and in-review conflict was read (`ensure_open_conflicts`): the
    /// conflicts naming a claim that matter to a run (the open ones) are all in `conflicts`.
    open_read: bool,
    /// Never answer from the open set (the reference path of spec 0156).
    pub(crate) only_per_claim: bool,
    /// Conflicts merged away in this run: a later read must not bring them back.
    merged_away: BTreeSet<ConflictId>,
    touched: BTreeSet<ConflictId>,
    /// Questions made in this run, by the conflict they follow up; written at the end.
    new_questions: BTreeMap<ConflictId, Record<Question>>,
    /// Stored nodes and edges to delete at the end (merged-away conflicts and questions).
    drop_nodes: Vec<NodeId>,
    drop_edges: Vec<EdgeId>,
    pub(crate) changes: ChangeSet,
    contradicts: BTreeSet<(NodeId, NodeId)>,
    supports: BTreeSet<(NodeId, NodeId)>,
    /// Pairs of claims about different, unconnected subjects that a second check (spec 0188)
    /// confirmed to be about one matter: the cross-subject gate of `record_contradiction` lets
    /// them through. Ordered ids.
    pub(crate) vouched: BTreeSet<(NodeId, NodeId)>,
    /// Conflicts this run opened (not extended): reported as `Detection::opened` unless merged away.
    created: BTreeSet<ConflictId>,
    pub(crate) out: Detection,
}

impl Run<'_> {
    /// Reads the claims with these ids that are not read yet (one `get_node` each).
    pub(crate) async fn ensure_claims(&mut self, ids: &[ClaimId]) -> Result<(), ConflictError> {
        for id in ids {
            if self.claims.contains_key(id) || self.absent_claims.contains(id) {
                continue;
            }
            let node = self
                .store
                .get_node(self.ctx, &self.at, (*id).into())
                .await?;
            match node {
                Some(n) if n.ty.as_str() == Claim::TYPE => {
                    let rec = Record::<Claim>::from_node(&n)?;
                    self.claims.insert(*id, rec);
                }
                _ => {
                    self.absent_claims.insert(*id);
                }
            }
        }
        Ok(())
    }

    /// The ids of every claim whose `subject` is `subject`, sorted (one `nodes_by_prop`).
    pub(crate) async fn claims_about(
        &mut self,
        subject: NodeId,
    ) -> Result<Vec<ClaimId>, ConflictError> {
        if let Some(ids) = self.by_subject.get(&subject) {
            return Ok(ids.clone());
        }
        let nodes = self
            .store
            .nodes_by_prop(
                self.ctx,
                &self.at,
                &TypeName::new(Claim::TYPE),
                "subject",
                &prop_value(subject)?,
            )
            .await?;
        let mut ids = Vec::with_capacity(nodes.len());
        for node in &nodes {
            let rec = Record::<Claim>::from_node(node)?;
            let id = rec.value.id;
            self.claims.entry(id).or_insert(rec);
            ids.push(id);
        }
        ids.sort();
        if let Some(kept) = &mut self.carried {
            let flags = ids
                .iter()
                .filter_map(|id| self.claims.get(id).map(|r| (*id, eligible(&r.value))))
                .collect();
            kept.track(subject, flags);
        }
        self.by_subject.insert(subject, ids.clone());
        Ok(ids)
    }

    /// Makes the run use what earlier runs learned about the claims of subjects: takes the
    /// tenant's memory out of `carry` and brings it to this run's head. A memory the log cannot
    /// bring forward is dropped and a fresh one started.
    pub(crate) async fn attach(&mut self, carry: Option<&Carry>) -> Result<(), ConflictError> {
        let (Some(carry), Ref::Commit(head)) = (carry, &self.at) else {
            return Ok(());
        };
        let head = head.clone();
        let taken = carry.take(self.ctx.tenant());
        self.carried_epoch = taken.epoch;
        let mut kept = taken.kept.unwrap_or_else(|| Kept::new(head.clone()));
        if !kept.head_is(&head) && !kept.advance(self.store, self.ctx, &head).await? {
            kept = Kept::new(head);
        }
        self.carried = Some(kept);
        Ok(())
    }

    /// Gives the memory back to the engine (a run that fails drops it instead).
    pub(crate) fn release(&mut self, carry: Option<&Carry>) {
        if let (Some(carry), Some(kept)) = (carry, self.carried.take()) {
            carry.put(self.ctx.tenant(), kept, self.carried_epoch);
        }
    }

    /// Reads the claims with these ids that are not read yet, in one `get_nodes`.
    async fn ensure_claims_bulk(&mut self, ids: &[ClaimId]) -> Result<(), ConflictError> {
        let want: Vec<ClaimId> = ids
            .iter()
            .filter(|id| !self.claims.contains_key(id) && !self.absent_claims.contains(id))
            .copied()
            .collect();
        if want.is_empty() {
            return Ok(());
        }
        let nodes: Vec<NodeId> = want.iter().map(|id| (*id).into()).collect();
        let found = self.store.get_nodes(self.ctx, &self.at, &nodes).await?;
        for (id, node) in want.iter().zip(found) {
            match node {
                Some(n) if n.ty.as_str() == Claim::TYPE => {
                    let rec = Record::<Claim>::from_node(&n)?;
                    self.claims.insert(*id, rec);
                }
                _ => {
                    self.absent_claims.insert(*id);
                }
            }
        }
        Ok(())
    }

    /// Lists every claim. Only for the one step that matches text (see `gather_candidates`).
    async fn ensure_all_claims(&mut self) -> Result<(), ConflictError> {
        if self.all_claims {
            return Ok(());
        }
        for rec in records_of::<Claim>(self.store, self.ctx, &self.at).await? {
            self.claims.entry(rec.value.id).or_insert(rec);
        }
        self.all_claims = true;
        Ok(())
    }

    fn adopt_conflict(&mut self, rec: Record<Conflict>) {
        let id = rec.value.id;
        if !self.merged_away.contains(&id) {
            self.conflicts.entry(id).or_insert(rec);
        }
    }

    /// Makes the conflicts that name `claim` known to the run (`open_conflict_of` looks at open
    /// and in-review ones only).
    ///
    /// The first [`PER_CLAIM_READS`] claims of a run are read one at a time (one `nodes_by_prop`
    /// on `claims` each: no dearer than the two status reads that would replace them). A later
    /// claim is answered by reading the open and in-review conflicts once (`status`, two reads),
    /// after which no claim needs a read: a conflict that names a claim and is open is in that
    /// set, and the resolved and dismissed ones the per-claim read also returned are never
    /// looked at (`open_conflict_of`). The reads are at the run's one head, so the set is the
    /// one a per-claim read would give; edits made in the run are never overwritten.
    pub(crate) async fn ensure_conflicts_of(
        &mut self,
        claim: ClaimId,
    ) -> Result<(), ConflictError> {
        if !self.only_per_claim {
            if self.open_read {
                return Ok(());
            }
            if self.per_claim_reads >= PER_CLAIM_READS {
                return self.ensure_open_conflicts().await;
            }
        }
        if !self.conflicts_of.insert(claim) {
            return Ok(());
        }
        self.per_claim_reads += 1;
        let nodes = self
            .store
            .nodes_by_prop(
                self.ctx,
                &self.at,
                &TypeName::new(Conflict::TYPE),
                "claims",
                &prop_value(claim)?,
            )
            .await?;
        for node in &nodes {
            self.adopt_conflict(Record::<Conflict>::from_node(node)?);
        }
        Ok(())
    }

    /// Reads the open and in-review conflicts (`status` is stored as `open` / `in_review`).
    pub(crate) async fn ensure_open_conflicts(&mut self) -> Result<(), ConflictError> {
        if self.open_read {
            return Ok(());
        }
        self.open_read = true;
        // A memory of earlier runs that knows the open conflicts (brought to this head from the
        // log) names them: one read of those nodes at this head instead of the two status reads.
        if let Some(ids) = self.carried.as_ref().and_then(|k| k.open_conflicts()) {
            let ids: Vec<NodeId> = ids.iter().copied().collect();
            let nodes = self.store.get_nodes(self.ctx, &self.at, &ids).await?;
            for node in nodes.iter().flatten() {
                if node.ty.as_str() == Conflict::TYPE {
                    self.adopt_conflict(Record::<Conflict>::from_node(node)?);
                }
            }
            return Ok(());
        }
        let mut found: BTreeSet<NodeId> = BTreeSet::new();
        for status in [ConflictStatus::Open, ConflictStatus::InReview] {
            let nodes = self
                .store
                .nodes_by_prop(
                    self.ctx,
                    &self.at,
                    &TypeName::new(Conflict::TYPE),
                    "status",
                    &prop_value(&status)?,
                )
                .await?;
            for node in &nodes {
                found.insert(node.id);
                self.adopt_conflict(Record::<Conflict>::from_node(node)?);
            }
        }
        if let Some(kept) = &mut self.carried {
            kept.set_open_conflicts(found);
        }
        Ok(())
    }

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

    pub(crate) fn open_conflict_of(&self, claim: ClaimId) -> Option<ConflictId> {
        self.conflicts
            .values()
            .find(|c| {
                matches!(
                    c.value.status,
                    ConflictStatus::Open | ConflictStatus::InReview
                ) && c.value.claims.contains(&claim)
            })
            .map(|c| c.value.id)
    }

    /// Adds `claim` to the conflict, widening its labels and scopes to cover the claim's.
    fn join(&mut self, cid: ConflictId, claim: ClaimId) {
        let Some(rec) = self.claims.get(&claim).cloned() else {
            return;
        };
        if let Some(c) = self.conflicts.get_mut(&cid) {
            if !c.value.claims.contains(&claim) {
                c.value.claims.push(claim);
            }
            c.labels = c.labels.union(&rec.labels);
            c.scopes.extend(rec.scopes.iter().copied());
        }
        self.mark(cid);
    }

    /// Merges the newer of two open conflicts into the older: claims, labels and scopes are
    /// unioned, the newer conflict is removed and its follow-up question dropped.
    async fn merge(&mut self, a: ConflictId, b: ConflictId) -> Result<(), ConflictError> {
        let (Some(ra), Some(rb)) = (self.conflicts.get(&a), self.conflicts.get(&b)) else {
            return Ok(());
        };
        let (keep, gone) = if (ra.value.opened_at, ra.value.id) <= (rb.value.opened_at, rb.value.id)
        {
            (a, b)
        } else {
            (b, a)
        };
        let Some(gone_rec) = self.conflicts.remove(&gone) else {
            return Ok(());
        };
        self.merged_away.insert(gone);
        if let Some(k) = self.conflicts.get_mut(&keep) {
            for c in &gone_rec.value.claims {
                if !k.value.claims.contains(c) {
                    k.value.claims.push(*c);
                }
            }
            k.labels = k.labels.union(&gone_rec.labels);
            k.scopes.extend(gone_rec.scopes.iter().copied());
            if gone_rec.value.status == ConflictStatus::InReview {
                k.value.status = ConflictStatus::InReview;
            }
        }
        self.mark(keep);
        self.touched.remove(&gone);
        self.out.conflicts.retain(|c| *c != gone);

        if let Some(q) = self.new_questions.remove(&gone) {
            self.out.questions.retain(|id| *id != q.value.id);
            return Ok(());
        }
        // A stored conflict: remove it, its spawn edge and (if still pending) its question.
        self.drop_nodes.push(gone.into());
        let spawned = self
            .store
            .edges_to(self.ctx, &self.at, gone.into(), Some(SPAWNED_BY))
            .await?;
        for edge in spawned {
            self.drop_edges.push(edge.id);
            let question =
                get_record::<Question>(self.store, self.ctx, &self.at, edge.from).await?;
            if question.is_some_and(|q| {
                matches!(q.value.status, QuestionStatus::Open | QuestionStatus::Asked)
            }) {
                self.drop_nodes.push(edge.from);
            }
        }
        Ok(())
    }

    /// Two claims are about one matter when they share a subject, when their subjects are
    /// linked in the graph, or when one's statement names the other's subject. Neighbours
    /// found only by lexical or semantic similarity are not: "Alpha renews every March" and
    /// "Beta renews every June" are alike in wording and about different customers.
    async fn same_matter(&self, a: &Claim, b: &Claim) -> Result<bool, ConflictError> {
        if a.subject == b.subject {
            return Ok(true);
        }
        let (x, y): (NodeId, NodeId) = (a.subject, b.subject);
        if self.edge_exists_any(x, y).await? {
            return Ok(true);
        }
        for (subject, other) in [(x, b), (y, a)] {
            if let Some(name) = subject_name(self, subject).await?
                && other
                    .statement
                    .to_lowercase()
                    .contains(&name.to_lowercase())
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// An edge of any type between the two nodes, in either direction.
    async fn edge_exists_any(&self, a: NodeId, b: NodeId) -> Result<bool, ConflictError> {
        for (from, to) in [(a, b), (b, a)] {
            if self
                .store
                .edges_from(self.ctx, &self.at, from, None)
                .await?
                .iter()
                .any(|e| e.to == to)
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Two open conflicts may merge only when they are about one subject and one attribute:
    /// some side of one and some side of the other share a subject and a predicate, or sit
    /// on different subjects that are about one matter (a customer and its contract).
    async fn may_merge(&self, a: ConflictId, b: ConflictId) -> Result<bool, ConflictError> {
        let (Some(ca), Some(cb)) = (self.conflicts.get(&a), self.conflicts.get(&b)) else {
            return Ok(false);
        };
        let side = |c: &Record<Conflict>| -> Vec<Claim> {
            c.value
                .claims
                .iter()
                .filter_map(|id| self.claims.get(id).map(|r| r.value.clone()))
                .collect()
        };
        for x in side(ca) {
            for y in side(cb) {
                let together = if x.subject == y.subject {
                    x.predicate.trim().to_lowercase() == y.predicate.trim().to_lowercase()
                } else {
                    self.same_matter(&x, &y).await?
                };
                if together {
                    return Ok(true);
                }
            }
        }
        Ok(false)
    }

    pub(crate) async fn record_contradiction(
        &mut self,
        n: ClaimId,
        e: ClaimId,
    ) -> Result<(), ConflictError> {
        let (nn, en): (NodeId, NodeId) = (n.into(), e.into());
        if self.contradicts.contains(&ordered(nn, en))
            || self.edge_exists(CONTRADICTS, nn, en, true).await?
        {
            return Ok(());
        }
        // A conflict's sides are about one subject: a verdict that pairs claims about
        // unrelated things is a mistake of the judge (or of a hint) and is not recorded.
        let (Some(nrec0), Some(erec0)) = (self.claims.get(&n), self.claims.get(&e)) else {
            return Ok(());
        };
        let (nclaim, eclaim) = (nrec0.value.clone(), erec0.value.clone());
        if !self.vouched.contains(&ordered(nn, en)) && !self.same_matter(&nclaim, &eclaim).await? {
            tracing::warn!(
                purpose = "conflict_check",
                new = %n,
                other = %e,
                "contradiction between claims about unrelated subjects ignored"
            );
            return Ok(());
        }
        self.contradicts.insert(ordered(nn, en));
        self.changes.put_edge(Edge::new(CONTRADICTS, nn, en));
        self.out.contradictions.push((n, e));

        let (Some(nrec), Some(erec)) = (self.claims.get(&n).cloned(), self.claims.get(&e).cloned())
        else {
            return Ok(());
        };
        self.ensure_conflicts_of(e).await?;
        self.ensure_conflicts_of(n).await?;
        match (self.open_conflict_of(e), self.open_conflict_of(n)) {
            (Some(a), Some(b)) if a == b => {
                self.mark(a);
                return Ok(());
            }
            (Some(a), Some(b)) => {
                let sides: Vec<ClaimId> = [a, b]
                    .iter()
                    .filter_map(|c| self.conflicts.get(c))
                    .flat_map(|c| c.value.claims.iter().copied())
                    .collect();
                self.ensure_claims(&sides).await?;
                if self.may_merge(a, b).await? {
                    return self.merge(a, b).await;
                }
                return Ok(());
            }
            (Some(cid), None) => {
                self.join(cid, n);
                return Ok(());
            }
            (None, Some(cid)) => {
                self.join(cid, e);
                return Ok(());
            }
            (None, None) => {}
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
        self.created.insert(cid);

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
        self.out.questions.push(question.id);
        self.new_questions.insert(
            cid,
            Record {
                value: question,
                labels,
                scopes,
            },
        );
        Ok(())
    }

    async fn record_support(&mut self, n: ClaimId, e: ClaimId) -> Result<(), ConflictError> {
        let (nn, en): (NodeId, NodeId) = (n.into(), e.into());
        if self.supports.contains(&(nn, en)) || self.edge_exists(SUPPORTS, nn, en, false).await? {
            return Ok(());
        }
        // Support raises belief: claims about unrelated things never lend each other any.
        let (Some(nrec), Some(erec)) = (self.claims.get(&n), self.claims.get(&e)) else {
            return Ok(());
        };
        let (nclaim, eclaim) = (nrec.value.clone(), erec.value.clone());
        if !self.same_matter(&nclaim, &eclaim).await? {
            return Ok(());
        }
        self.supports.insert((nn, en));
        self.changes.put_edge(Edge::new(SUPPORTS, nn, en));
        self.out.supports.push((n, e));
        Ok(())
    }
}

/// The linked neighbours of `subject`: the other end of any edge, in either direction.
async fn linked_nodes(run: &Run<'_>, subject: NodeId) -> Result<BTreeSet<NodeId>, ConflictError> {
    let mut out = BTreeSet::new();
    for e in run
        .store
        .edges_from(run.ctx, &run.at, subject, None)
        .await?
    {
        out.insert(e.to);
    }
    for e in run.store.edges_to(run.ctx, &run.at, subject, None).await? {
        out.insert(e.from);
    }
    out.remove(&subject);
    Ok(out)
}

/// A subject's own name (never a type-name fallback), if it has one.
async fn subject_name(run: &Run<'_>, subject: NodeId) -> Result<Option<String>, ConflictError> {
    let Some(node) = run.store.get_node(run.ctx, &run.at, subject).await? else {
        return Ok(None);
    };
    for key in ["name", "title", "display_name"] {
        if let Some(s) = node.props.get(key).and_then(|v| v.as_str()) {
            let s = s.trim();
            if s.chars().count() >= 3 {
                return Ok(Some(s.to_owned()));
            }
        }
    }
    Ok(None)
}

/// The claims to put before the model for `n`, at most `config.neighbours`, deduplicated.
/// Structurally matching claims come first; then the sources take turns so that no one
/// source (say, a subject with many claims) crowds out the others: same subject, subjects
/// linked to this one, statements naming this subject, lexical neighbours, and the nearest
/// claims by meaning when an index is supplied. Everything is read as the system.
/// Whether `c` may be a candidate for `n`: another eligible claim that is not a later new claim.
///
/// A re-check pass (spec 0199) also leaves out a candidate the pass will check itself later: that
/// pair is judged once, from the later statement.
#[derive(Clone, Copy)]
struct Excl<'a> {
    later: &'a [ClaimId],
    pass: Option<&'a Scope>,
}

fn mark_of(c: &Claim) -> Mark {
    Mark {
        at: c.asserted_at,
        id: c.id,
    }
}

fn is_other(c: &Claim, n: &Claim, ex: Excl<'_>) -> bool {
    c.id != n.id
        && eligible(c)
        && !ex.later.contains(&c.id)
        && !ex
            .pass
            .is_some_and(|s| s.postpones(&mark_of(n), &mark_of(c)))
}

/// With a text index, the claims asked for to find the statements that name a subject: this
/// many per neighbour wanted (at least `NAME_MATCH_MIN`), best ranked first. The full scan
/// this replaces tests every claim; the index returns only claims that share a whole word
/// with the name, so it can miss a claim whose statement contains the name only inside a
/// longer word (`Ann` in `Anna`, `Acme` in `AcmeCorp`), and, when more claims than this share
/// a word with the name, the ones ranked below the limit.
const NAME_MATCH_PER_NEIGHBOUR: usize = 8;
const NAME_MATCH_MIN: usize = 64;

async fn gather_candidates(
    run: &mut Run<'_>,
    n: &Claim,
    later: Excl<'_>,
    config: &DetectConfig,
    index: Option<&NearIndex>,
) -> Result<Vec<Claim>, ConflictError> {
    let mut sources: Vec<Vec<ClaimId>> = Vec::new();

    // Same subject: one read by `subject`. The structural verdict (same trimmed,
    // case-folded predicate, different object) is a filter over these, never a property match.
    let same_subject: Vec<ClaimId> = {
        let ids = run.claims_about(n.subject).await?;
        ids.into_iter()
            .filter(|id| {
                run.claims
                    .get(id)
                    .is_some_and(|r| is_other(&r.value, n, later))
            })
            .collect()
    };
    let structural: Vec<ClaimId> = same_subject
        .iter()
        .filter(|id| {
            run.claims
                .get(id)
                .is_some_and(|r| structurally_contradict(n, &r.value))
        })
        .copied()
        .collect();
    sources.push(structural);
    sources.push(same_subject);

    // Linked subjects (any edge, either direction). A subject the engine already knows (from an
    // earlier run, brought to this head) is answered from the kept ids; any other is read by
    // `subject`. Only the first `2 * neighbours` of the sorted eligible ids can be picked (each
    // position the round-robin passes is a pick or a claim another source picked, and at most
    // `neighbours` are picked), so only those records are read, in one `get_nodes`.
    let linked = linked_nodes(run, n.subject).await?;
    let mut about_linked: Vec<ClaimId> = Vec::new();
    for l in &linked {
        let known = run
            .carried
            .as_ref()
            .filter(|_| !run.by_subject.contains_key(l))
            .and_then(|k| k.claims_of(*l));
        if let Some(known) = known {
            about_linked.extend(
                known
                    .iter()
                    .filter(|(id, eligible)| {
                        **eligible && **id != n.id && !later.later.contains(id)
                    })
                    .map(|(id, _)| *id),
            );
            continue;
        }
        for id in run.claims_about(*l).await? {
            if run
                .claims
                .get(&id)
                .is_some_and(|r| is_other(&r.value, n, later))
            {
                about_linked.push(id);
            }
        }
    }
    about_linked.sort();
    if run.carried.is_some() {
        about_linked.truncate(config.neighbours.saturating_mul(2));
        run.ensure_claims_bulk(&about_linked).await?;
    }
    sources.push(about_linked);

    // Statements naming the subject: a case-folded substring test over statements. With a text
    // index, the index is asked for the claims that share a word with the name (ranked, at most
    // `name_limit`) and the same substring test is applied to those; without one, every claim
    // is listed and tested. See `NAME_MATCH_PER_NEIGHBOUR` for what the index can miss.
    let limit = config.neighbours.saturating_mul(4).max(8);
    if let Some(name) = subject_name(run, n.subject).await? {
        let needle = name.to_lowercase();
        if let Some(text) = run.text.clone() {
            let name_limit = config
                .neighbours
                .saturating_mul(NAME_MATCH_PER_NEIGHBOUR)
                .max(NAME_MATCH_MIN);
            let hits = text
                .search(run.ctx, &name, Some(&[TypeName::new("Claim")]), name_limit)
                .await?;
            let mut ids: Vec<ClaimId> = hits.into_iter().map(|(id, _)| id.into()).collect();
            ids.sort();
            run.ensure_claims(&ids).await?;
            sources.push(
                ids.into_iter()
                    .filter(|id| {
                        run.claims.get(id).is_some_and(|r| {
                            is_other(&r.value, n, later)
                                && r.value.statement.to_lowercase().contains(&needle)
                        })
                    })
                    .collect(),
            );
        } else {
            run.ensure_all_claims().await?;
            sources.push(
                run.claims
                    .values()
                    .map(|r| &r.value)
                    .filter(|c| {
                        is_other(c, n, later) && c.statement.to_lowercase().contains(&needle)
                    })
                    .map(|c| c.id)
                    .collect(),
            );
        }
    }

    // Lexical neighbours: the statement as it is, and the statement without its values (numbers,
    // amounts, dates). Two documents that disagree about a fact share its words and differ in
    // its value, so the values only pull in claims that repeat them, and rarer words rank higher
    // without them (spec 0188).
    let mut queries: Vec<String> = vec![n.statement.clone()];
    if let Some(bare) = without_values(&n.statement) {
        queries.push(bare);
    }
    let mut lexical: Vec<Vec<ClaimId>> = Vec::new();
    for query in &queries {
        let hits: Vec<ko_kernel::NodeId> = match run.text.clone() {
            Some(text) => text
                .search(run.ctx, query, Some(&[TypeName::new("Claim")]), limit)
                .await?
                .into_iter()
                .map(|(id, _)| id)
                .collect(),
            None => run
                .store
                .search_text(
                    run.ctx,
                    &run.at,
                    query,
                    Some(&[TypeName::new("Claim")]),
                    limit,
                )
                .await?
                .into_iter()
                .map(|h| h.node)
                .collect(),
        };
        let ids: Vec<ClaimId> = hits.into_iter().map(Into::into).collect();
        run.ensure_claims(&ids).await?;
        lexical.push(ids);
    }
    let lexical = interleave(lexical);
    sources.push(lexical.clone());

    let mut near_ids: Vec<ClaimId> = Vec::new();
    if let Some((idx, embedder)) = index {
        let near = async {
            let vectors = embedder
                .embed(std::slice::from_ref(&n.statement))
                .await
                .map_err(|e| e.to_string())?;
            let query = vectors.first().ok_or_else(|| "no vector".to_owned())?;
            idx.nearest(run.ctx.tenant(), query, limit)
                .await
                .map_err(|e| e.to_string())
        }
        .await;
        match near {
            Ok(hits) => {
                let ids: Vec<ClaimId> = hits.into_iter().map(|(id, _)| id.into()).collect();
                run.ensure_claims(&ids).await?;
                near_ids = ids.clone();
                sources.push(ids);
            }
            Err(error) => tracing::warn!(
                purpose = "conflict_check",
                error,
                "embedding lookup failed; continuing without nearest-by-meaning candidates"
            ),
        }
    }

    let claims = &run.claims;
    let mut picked: Vec<Claim> = Vec::new();
    let mut seen: BTreeSet<ClaimId> = BTreeSet::new();
    let mut take = |id: &ClaimId, picked: &mut Vec<Claim>| {
        if let Some(c) = claims
            .get(id)
            .map(|r| &r.value)
            .filter(|c| is_other(c, n, later))
            && seen.insert(*id)
        {
            picked.push(c.clone());
        }
    };
    let mut rest = sources.split_off(1);
    for id in &sources[0] {
        take(id, &mut picked);
    }
    // A share of the places goes to what the words and the meaning find about other subjects:
    // the same-subject and linked sources can fill every place on a subject with many claims, and
    // the second document that states the same fact is under another subject (spec 0188). They
    // are counted against the cap first and listed last.
    let reserve = (config.neighbours / 3).max(1);
    let mut reserved: Vec<Claim> = Vec::new();
    let new_words = word_set(&n.statement);
    let mut reserved_words: Vec<BTreeSet<String>> = Vec::new();
    for id in interleave(vec![lexical, near_ids]) {
        if picked.len() + reserved.len() >= config.neighbours || reserved.len() >= reserve {
            break;
        }
        let Some(c) = claims.get(&id).map(|r| &r.value) else {
            continue;
        };
        if c.subject == n.subject {
            continue;
        }
        // A restatement of the new claim, or of a claim already reserved, adds nothing the
        // first one did not: the places go to different statements (the rival is not a copy).
        let words = word_set(&c.statement);
        if restates(&words, &new_words) || reserved_words.iter().any(|w| restates(&words, w)) {
            continue;
        }
        let before = reserved.len();
        take(&id, &mut reserved);
        if reserved.len() > before {
            reserved_words.push(words);
        }
    }
    let room = config.neighbours.saturating_sub(reserved.len());
    let mut depth = 0;
    while picked.len() < room && rest.iter().any(|s| depth < s.len()) {
        for s in &mut rest {
            if picked.len() >= room {
                break;
            }
            if let Some(id) = s.get(depth) {
                take(id, &mut picked);
            }
        }
        depth += 1;
    }
    picked.truncate(room);
    picked.extend(reserved);
    picked.truncate(config.neighbours);
    Ok(picked)
}

/// The lists taken in turns: the first of each, the second of each, and so on, once each.
fn interleave(lists: Vec<Vec<ClaimId>>) -> Vec<ClaimId> {
    let mut out: Vec<ClaimId> = Vec::new();
    let mut seen: BTreeSet<ClaimId> = BTreeSet::new();
    let longest = lists.iter().map(Vec::len).max().unwrap_or(0);
    for depth in 0..longest {
        for list in &lists {
            if let Some(id) = list.get(depth)
                && seen.insert(*id)
            {
                out.push(*id);
            }
        }
    }
    out
}

/// The lower-cased words of a statement that hold a letter or a digit, without the markers
/// of a parenthesis or a list.
fn word_set(statement: &str) -> BTreeSet<String> {
    statement
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// The words of a statement that carry its value: anything with a digit, and the number words.
fn value_words(words: &BTreeSet<String>) -> BTreeSet<&str> {
    const NUMBER_WORDS: [&str; 10] = [
        "one", "two", "three", "four", "five", "six", "seven", "eight", "nine", "ten",
    ];
    words
        .iter()
        .map(String::as_str)
        .filter(|w| w.chars().any(|c| c.is_ascii_digit()) || NUMBER_WORDS.contains(w))
        .collect()
}

/// Whether two statements are, but for a word or two, the same words and the same values (a
/// restatement). Same words with another value is a rival, not a restatement.
fn restates(a: &BTreeSet<String>, b: &BTreeSet<String>) -> bool {
    let union = a.union(b).count();
    union > 0 && a.intersection(b).count() * 4 >= union * 3 && value_words(a) == value_words(b)
}

/// `statement` with every word that holds a digit left out (a number, an amount, a date, a
/// version), or `None` when that leaves fewer than three words or changes nothing.
fn without_values(statement: &str) -> Option<String> {
    let words: Vec<&str> = statement.split_whitespace().collect();
    let kept: Vec<&str> = words
        .iter()
        .copied()
        .filter(|w| !w.chars().any(|c| c.is_ascii_digit()))
        .collect();
    (kept.len() >= 3 && kept.len() < words.len()).then(|| kept.join(" "))
}

/// An embedding index with the embedder that fills it.
pub(crate) type NearIndex = (Arc<dyn EmbeddingIndex>, Arc<dyn Embedder>);

/// What `detect` runs with, besides the tenant and the claims.
pub(crate) struct Setup<'a> {
    pub model: &'a dyn ChatModel,
    pub config: &'a DetectConfig,
    pub index: Option<&'a NearIndex>,
    pub retries: &'a Retries,
    /// Read the conflicts naming each claim one claim at a time, never from the open set (the
    /// path before spec 0156, kept so a test can compare the two).
    pub per_claim_reads: bool,
    /// What earlier runs learned about the claims of subjects (spec 0161); `None`: read every
    /// subject in every run, as before.
    pub carry: Option<&'a Carry>,
    /// Most conflict checks in flight at once (at least 1).
    pub max_checks: usize,
    /// The re-check pass this run is part of, if any (spec 0199): a pair with a statement the
    /// pass checks later is left to that check.
    pub postpone: Option<Scope>,
}

/// The conflict-check request for `n` against `candidates` (numbered from 0).
pub(crate) fn check_request(n: &Claim, candidates: &[&Claim]) -> ChatRequest {
    let mut prompt = format!("New statement:\n{}\n\nCandidates:\n", n.statement);
    for (idx, c) in candidates.iter().enumerate() {
        let hint = if structurally_contradict(n, c) {
            STRUCTURAL_HINT
        } else {
            ""
        };
        prompt.push_str(&format!("[{idx}] {}{hint}\n", c.statement));
    }
    prompt.push_str("\nJudge every candidate by its index (0-based).");
    ChatRequest::new(Purpose::ConflictCheck, prompt)
        .with_system(SYSTEM_PROMPT)
        .with_schema(schema())
        .with_max_tokens(4096)
}

const CONFIRM_SYSTEM: &str = "You decide whether two statements from a company knowledge base \
are about one matter. Each was recorded under its own subject (a policy, a guide, a call note, a \
person, a customer), and a first check found that they give different values. They are about one \
matter when they describe the same attribute of the same thing, so that only one of them can be \
true: how long customer data is kept after a contract ends, the length of one named outage, the \
limit up to which a manager approves an expense, the price of one plan, the date one customer \
renews. Different documents, different wording and a different person saying it do not make them \
two matters. They are not about one matter when they describe different things that merely read \
alike: the renewal dates of two customers, the start dates of two people, the prices of two \
products, a target and an actual result. The subjects are given to help you; a statement does \
not have to name its subject. A threshold, limit or period that two documents set for the same \
purpose is one matter even when one is a profile or a guide and the other a rule or a note. When \
unsure, say they are not one matter. Reply with JSON only.";

fn confirm_schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "same_matter": { "type": "boolean" },
            "explanation": { "type": "string" }
        },
        "required": ["same_matter", "explanation"]
    })
}

#[derive(Deserialize)]
struct ConfirmReply {
    same_matter: bool,
}

/// The second check of a contradiction between claims about different, unconnected subjects:
/// is it one matter? (spec 0188). `a` and `b` are the statements with the names of their
/// subjects, when they have one.
pub(crate) fn confirm_request(a: (&str, Option<&str>), b: (&str, Option<&str>)) -> ChatRequest {
    let about = |name: Option<&str>| match name {
        Some(n) => format!(" (recorded under \"{n}\")"),
        None => String::new(),
    };
    let prompt = format!(
        "Statement A{}:\n{}\n\nStatement B{}:\n{}\n\nAre A and B about the same attribute of \
         the same thing, so that a difference between them is a real disagreement?",
        about(a.1),
        a.0,
        about(b.1),
        b.0
    );
    ChatRequest::new(Purpose::ConflictCheck, prompt)
        .with_system(CONFIRM_SYSTEM)
        .with_schema(confirm_schema())
        .with_max_tokens(512)
}

/// `true` only for a usable reply that says the pair is one matter. A reply that is truncated or
/// breaks the schema confirms nothing (the verdict stays unrecorded, as before spec 0188).
async fn confirm(model: &dyn ChatModel, request: ChatRequest) -> Result<bool, ConflictError> {
    match model.chat(request).await {
        Ok(r) => Ok(r.parse::<ConfirmReply>().is_ok_and(|c| c.same_matter)),
        Err(ModelError::SchemaViolation(_) | ModelError::Truncated { .. }) => Ok(false),
        Err(e) => Err(e.into()),
    }
}

/// Puts the contradictions the judge found between claims that are not about one subject, or
/// linked subjects, or a statement that names the other's subject, to a second check, and
/// lets the confirmed ones through the cross-subject gate (`Run::vouched`). Before spec 0188 the
/// gate threw them all away, which lost a real disagreement whenever two documents state one
/// fact under different subjects. The claims must be in `run.claims`. At most one call per pair.
pub(crate) async fn vouch_cross_subject(
    run: &mut Run<'_>,
    model: &dyn ChatModel,
    pairs: &[(ClaimId, ClaimId)],
    max_checks: usize,
) -> Result<(), ConflictError> {
    let mut todo: Vec<((NodeId, NodeId), ChatRequest)> = Vec::new();
    for (n, e) in pairs {
        let (nn, en): (NodeId, NodeId) = ((*n).into(), (*e).into());
        let key = ordered(nn, en);
        if run.vouched.contains(&key) || todo.iter().any(|(k, _)| *k == key) {
            continue;
        }
        let (Some(nr), Some(er)) = (run.claims.get(n), run.claims.get(e)) else {
            continue;
        };
        let (nc, ec) = (nr.value.clone(), er.value.clone());
        if run.same_matter(&nc, &ec).await? {
            continue;
        }
        let (nname, ename) = (
            subject_name(run, nc.subject).await?,
            subject_name(run, ec.subject).await?,
        );
        todo.push((
            key,
            confirm_request(
                (&ec.statement, ename.as_deref()),
                (&nc.statement, nname.as_deref()),
            ),
        ));
    }
    if todo.is_empty() {
        return Ok(());
    }
    let calls: Vec<BoxFuture<'_, Result<bool, ConflictError>>> = todo
        .iter()
        .map(|(_, req)| confirm(model, req.clone()).boxed())
        .collect();
    let answers: Vec<Result<bool, ConflictError>> = futures::stream::iter(calls)
        .buffered(max_checks.max(1))
        .collect()
        .await;
    for ((key, _), answer) in todo.iter().zip(answers) {
        let same = answer?;
        tracing::info!(
            purpose = "conflict_check",
            phase = "cross_subject",
            same_matter = same,
            "cross-subject contradiction checked"
        );
        if same {
            run.vouched.insert(*key);
        }
    }
    Ok(())
}

/// One info line per conflict check, ids only (never statement text), so that a missing side
/// can be traced from the server log: the claim, its candidates, the verdict per candidate
/// and whether the reply was unusable.
pub(crate) fn log_check(
    claim: ClaimId,
    conflict: Option<ConflictId>,
    candidates: &[ClaimId],
    reply: Option<&ModelReply>,
) {
    let verdicts: Vec<String> = candidates
        .iter()
        .enumerate()
        .map(|(i, id)| {
            let relation = reply.and_then(|r| {
                r.results
                    .iter()
                    .rev()
                    .find(|x| usize::try_from(x.index).is_ok_and(|x| x == i))
                    .map(|x| x.relation)
            });
            let word = match relation {
                Some(Relation::Contradicts) => "contradicts",
                Some(Relation::Supports) => "supports",
                Some(Relation::Unrelated) => "unrelated",
                None => "unjudged",
            };
            format!("{id}={word}")
        })
        .collect();
    tracing::info!(
        purpose = "conflict_check",
        phase = if conflict.is_some() { "sweep" } else { "pairwise" },
        claim = %claim,
        conflict = conflict.map(|c| c.to_string()).unwrap_or_default(),
        candidates = candidates.len(),
        verdicts = %verdicts.join(","),
        unusable = reply.is_none(),
        "conflict check"
    );
}

impl<'a> Run<'a> {
    /// The claims and conflicts at `at`, with nothing recorded yet.
    pub(crate) async fn load(
        store: &'a dyn Store,
        ctx: &'a TenantCtx,
        at: Ref,
        now: DateTime<Utc>,
    ) -> Result<Run<'a>, ConflictError> {
        Ok(Run {
            store,
            ctx,
            at,
            now,
            text: None,
            claims: BTreeMap::new(),
            absent_claims: BTreeSet::new(),
            by_subject: BTreeMap::new(),
            all_claims: false,
            carried: None,
            carried_epoch: 0,
            conflicts: BTreeMap::new(),
            conflicts_of: BTreeSet::new(),
            per_claim_reads: 0,
            open_read: false,
            only_per_claim: false,
            merged_away: BTreeSet::new(),
            touched: BTreeSet::new(),
            new_questions: BTreeMap::new(),
            drop_nodes: Vec::new(),
            drop_edges: Vec::new(),
            changes: ChangeSet::new(),
            contradicts: BTreeSet::new(),
            supports: BTreeSet::new(),
            vouched: BTreeSet::new(),
            created: BTreeSet::new(),
            out: Detection {
                conflicts: Vec::new(),
                questions: Vec::new(),
                supports: Vec::new(),
                contradictions: Vec::new(),
                opened: Vec::new(),
                unchecked: Vec::new(),
                commit: None,
            },
        })
    }

    /// Writes everything recorded as one commit on `branch` (expected head `head`), or
    /// nothing when no change was recorded.
    pub(crate) async fn finish(
        mut self,
        branch: &BranchName,
        head: &ko_kernel::CommitId,
        job: &str,
        message: String,
    ) -> Result<Detection, ConflictError> {
        self.out.opened = std::mem::take(&mut self.created)
            .into_iter()
            .filter(|c| !self.merged_away.contains(c))
            .collect();
        for cid in std::mem::take(&mut self.touched) {
            if let Some(rec) = self.conflicts.get(&cid) {
                self.changes.put_record(rec)?;
            }
        }
        for (cid, question) in std::mem::take(&mut self.new_questions) {
            // The question may follow a conflict that was merged away: those are removed above.
            let qid = question.value.id;
            self.changes.put_record(&question)?;
            self.changes
                .put_edge(Edge::new(SPAWNED_BY, qid.into(), cid.into()));
        }
        for id in std::mem::take(&mut self.drop_edges) {
            self.changes.delete_edge(id);
        }
        for id in std::mem::take(&mut self.drop_nodes) {
            self.changes.delete_node(id);
        }
        if self.changes.is_empty() {
            return Ok(self.out);
        }
        let meta = CommitMeta {
            actor: self.ctx.actor().clone(),
            cause: Cause::System {
                job: job.to_owned(),
            },
            message,
            derived_from: Vec::new(),
            at: self.now,
        };
        let commit = self
            .store
            .commit(self.ctx, branch, Some(head), self.changes, meta)
            .await?;
        self.out.commit = Some(commit);
        Ok(self.out)
    }
}

/// Phases 1 to 3 of a detection: the candidates and prompts of every new claim (serial reads
/// at the run's head), the model checks (concurrent), the verdicts read in claim order and the
/// second check of cross-subject contradictions (spec 0188). Returns what the model found as
/// `(new claim, candidate, relation)`, so that it can be applied on this head or a later one.
/// Without a model the structural verdicts are recorded in `run` and nothing is returned.
async fn check_claims(
    run: &mut Run<'_>,
    setup: &Setup<'_>,
    ctx: &TenantCtx,
    order: &[ClaimId],
) -> Result<Vec<(ClaimId, ClaimId, Relation)>, ConflictError> {
    let Setup {
        model,
        config,
        index,
        retries,
        max_checks,
        ..
    } = setup;
    // Phase 1 (serial): candidates and prompts. They read only the stored head and the claim
    // map, which the verdicts below never change, so they do not depend on earlier verdicts.
    run.ensure_claims(order).await?;

    let mut jobs: Vec<Job> = Vec::new();
    for (i, nid) in order.iter().enumerate() {
        let Some(n) = run.claims.get(nid).map(|r| r.value.clone()) else {
            continue;
        };
        if !eligible(&n) {
            continue;
        }
        let later = Excl {
            later: &order[i + 1..],
            pass: setup.postpone.as_ref(),
        };

        let judged_by_model = config.use_model && config.neighbours > 0;
        if !judged_by_model {
            let same_subject = run.claims_about(n.subject).await?;
            let structural: Vec<ClaimId> = same_subject
                .into_iter()
                .filter(|id| {
                    run.claims.get(id).is_some_and(|r| {
                        is_other(&r.value, &n, later) && structurally_contradict(&n, &r.value)
                    })
                })
                .collect();
            for id in structural {
                run.record_contradiction(n.id, id).await?;
            }
            continue;
        }

        let candidates = gather_candidates(run, &n, later, config, *index).await?;
        if candidates.is_empty() {
            continue;
        }
        jobs.push(Job {
            claim: n.id,
            candidates: candidates.iter().map(|c| c.id).collect(),
            request: check_request(&n, &candidates.iter().collect::<Vec<_>>()),
        });
    }

    // Phase 2 (concurrent, bounded): the independent model calls. `buffered` yields the
    // results in job order whatever order the calls finish in.
    let calls: Vec<BoxFuture<'_, Result<Option<ModelReply>, ConflictError>>> = jobs
        .iter()
        .map(|job| judge(*model, job.request.clone()).boxed())
        .collect();
    let verdicts: Vec<Result<Option<ModelReply>, ConflictError>> = futures::stream::iter(calls)
        .buffered((*max_checks).max(1))
        .collect()
        .await;

    // Phase 3 (serial, original claim order): read the verdicts. The first hard error, in
    // claim order, aborts before anything is written. What the model found is kept as
    // `(new claim, candidate, relation)` so that it can be applied again on a later head.
    let mut findings: Vec<(ClaimId, ClaimId, Relation)> = Vec::new();
    for (job, verdict) in jobs.iter().zip(verdicts) {
        let reply = verdict?;
        log_check(job.claim, None, &job.candidates, reply.as_ref());
        // `None`: the reply was unusable for this claim alone. That is no finding, but it is
        // not "no contradiction" either: the claim is marked unchecked and the next settle
        // pass checks it again.
        let Some(reply) = reply else {
            retries.unusable_pairwise(ctx.tenant(), job.claim);
            run.out.unchecked.push(job.claim);
            continue;
        };
        retries.usable_pairwise(ctx.tenant(), job.claim);
        for r in reply.results {
            let Some(e) = usize::try_from(r.index)
                .ok()
                .and_then(|i| job.candidates.get(i))
            else {
                continue;
            };
            findings.push((job.claim, *e, r.relation));
        }
    }
    // A contradiction between claims of unconnected subjects is recorded only if a second
    // check says the two are one matter (spec 0188); it is made once, here, so a re-pin below
    // applies the same answer without another call.
    let pairs: Vec<(ClaimId, ClaimId)> = findings
        .iter()
        .filter(|(_, _, r)| *r == Relation::Contradicts)
        .map(|(n, e, _)| (*n, *e))
        .collect();
    vouch_cross_subject(run, *model, &pairs, *max_checks).await?;
    Ok(findings)
}

/// Distinct new claims, in call order.
fn distinct(new_claims: &[ClaimId]) -> Vec<ClaimId> {
    let mut order: Vec<ClaimId> = Vec::new();
    for id in new_claims {
        if !order.contains(id) {
            order.push(*id);
        }
    }
    order
}

pub(crate) async fn detect(
    graph: &Graph,
    setup: Setup<'_>,
    ctx: &TenantCtx,
    branch: &BranchName,
    new_claims: &[ClaimId],
    now: DateTime<Utc>,
) -> Result<Detection, ConflictError> {
    let store = graph.system_store(ctx)?;
    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let at = Ref::Commit(head.clone());
    let mut run = Run::load(&*store, ctx, at, now).await?;
    run.only_per_claim = setup.per_claim_reads;
    run.attach(setup.carry).await?;
    // The index reflects `main` only; another branch keeps the store's search.
    run.text = graph.text_search().filter(|_| branch.is_main()).cloned();

    // A new claim is compared with every other eligible claim except new claims that come
    // after it (those compare against it in their turn).
    let order = distinct(new_claims);
    let findings = check_claims(&mut run, &setup, ctx, &order).await?;
    let vouched = run.vouched.clone();
    apply_findings(&mut run, &findings).await?;

    run.release(setup.carry);
    let per_claim_reads = setup.per_claim_reads;
    let message = format!("detect conflicts for {} new claim(s)", order.len());
    let judged_by_model = setup.config.use_model && setup.config.neighbours > 0;
    let mut head = head;
    let mut repins = 0usize;
    loop {
        match run.finish(branch, &head, JOB, message.clone()).await {
            // The head moved between the plan and the commit (spec 0172). With a model the
            // checks are the cost, and they do not depend on a commit that only adds what
            // detection never reads (a save): apply the same findings on the new head and
            // commit again. Anything else, or too many times, is the caller's rerun. Without a
            // model the structural verdicts were recorded while planning and a rerun is cheap.
            Err(e @ ConflictError::Store(StoreError::HeadMoved { .. }))
                if judged_by_model && repins < repin::MAX_REPINS =>
            {
                let moved = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
                let watched: BTreeSet<NodeId> = order.iter().map(|c| NodeId::from(*c)).collect();
                if !repin::only_adds_unread(&*store, ctx, &head, &moved, &watched).await? {
                    return Err(e);
                }
                repins += 1;
                head = moved;
                run = Run::load(&*store, ctx, Ref::Commit(head.clone()), now).await?;
                run.only_per_claim = per_claim_reads;
                let mut ids: Vec<ClaimId> = order.clone();
                for (n, e, _) in &findings {
                    ids.push(*n);
                    ids.push(*e);
                }
                run.ensure_claims(&ids).await?;
                run.vouched = vouched.clone();
                apply_findings(&mut run, &findings).await?;
            }
            other => return other,
        }
    }
}

/// What the model phase of a detection found (spec 0192): everything `detect` computes before
/// it writes, so that the write can be made later, at a head the caller chooses, and the lane
/// held only for that.
#[derive(Debug, Clone)]
pub struct DetectPlan {
    /// The head the checks were made at.
    head: ko_kernel::CommitId,
    order: Vec<ClaimId>,
    findings: Vec<(ClaimId, ClaimId, Relation)>,
    vouched: BTreeSet<(NodeId, NodeId)>,
    /// Every claim the write depends on (the new claims, and the candidate of each finding),
    /// as read at `head`, belief left out: it is rescored all the time and nothing here reads it.
    read: BTreeMap<ClaimId, Record<Claim>>,
    /// No model judges (`use_model` off or no neighbours): nothing was planned, `apply` runs the
    /// whole structural detection.
    structural: bool,
    /// Claims whose check got no usable answer from the model, in claim order (spec 0226: what
    /// `Detection::unchecked` says after `detect`, which a re-check pass counts).
    unchecked: Vec<ClaimId>,
}

impl DetectPlan {
    /// Whether applying the plan writes nothing and so needs no head and no lane: the model found
    /// no contradiction and no support.
    pub fn is_empty(&self) -> bool {
        !self.structural && self.findings.is_empty()
    }

    /// Whether detection has no model phase (structural verdicts): `apply` does all the work,
    /// and the caller should run it as `detect` is run.
    pub fn is_structural(&self) -> bool {
        self.structural
    }

    /// The head the model phase read.
    pub fn head(&self) -> &ko_kernel::CommitId {
        &self.head
    }

    /// The claims the plan was made for, in call order.
    pub fn claims(&self) -> &[ClaimId] {
        &self.order
    }

    /// The findings, as `(new claim, candidate, relation)`.
    pub fn findings(&self) -> &[(ClaimId, ClaimId, Relation)] {
        &self.findings
    }

    /// The claims whose check got no usable answer from the model, in claim order: what
    /// `Detection::unchecked` says after `detect` (spec 0226). `apply` returns them in its
    /// detection, whether it writes or not.
    pub fn unchecked(&self) -> &[ClaimId] {
        &self.unchecked
    }
}

/// What `apply` did with a plan.
#[derive(Debug, Clone, PartialEq)]
pub enum Applied {
    /// Written (or nothing to write).
    Done(Box<Detection>),
    /// A claim the plan depends on changed between the plan and now (retracted, superseded,
    /// reworded, erased): the findings may no longer hold, and the caller plans again.
    Stale,
}

/// The claim as the plan read it, without its belief.
fn unscored(record: &Record<Claim>) -> Record<Claim> {
    let mut r = record.clone();
    r.value.belief = ko_kernel::LogOdds::ZERO;
    r
}

/// The model phase of `detect`: reads at the head, makes every check and returns what it found,
/// writing nothing and holding nothing. See [`DetectPlan`].
pub(crate) async fn plan(
    graph: &Graph,
    setup: Setup<'_>,
    ctx: &TenantCtx,
    branch: &BranchName,
    new_claims: &[ClaimId],
    now: DateTime<Utc>,
) -> Result<DetectPlan, ConflictError> {
    let store = graph.system_store(ctx)?;
    let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
    let order = distinct(new_claims);
    if !(setup.config.use_model && setup.config.neighbours > 0) {
        return Ok(DetectPlan {
            head,
            order,
            findings: Vec::new(),
            vouched: BTreeSet::new(),
            read: BTreeMap::new(),
            structural: true,
            unchecked: Vec::new(),
        });
    }
    let mut run = Run::load(&*store, ctx, Ref::Commit(head.clone()), now).await?;
    run.only_per_claim = setup.per_claim_reads;
    run.attach(setup.carry).await?;
    run.text = graph.text_search().filter(|_| branch.is_main()).cloned();
    // Only what is recorded is kept: an unrelated pair writes nothing and depends on nothing.
    let findings: Vec<_> = check_claims(&mut run, &setup, ctx, &order)
        .await?
        .into_iter()
        .filter(|(_, _, r)| !matches!(r, Relation::Unrelated))
        .collect();
    let mut read = BTreeMap::new();
    for id in order
        .iter()
        .chain(findings.iter().flat_map(|(n, e, _)| [n, e]))
    {
        if let Some(record) = run.claims.get(id) {
            read.insert(*id, unscored(record));
        }
    }
    let vouched = run.vouched.clone();
    let unchecked = std::mem::take(&mut run.out.unchecked);
    run.release(setup.carry);
    Ok(DetectPlan {
        head,
        order,
        findings,
        vouched,
        read,
        structural: false,
        unchecked,
    })
}

/// The write phase of `detect` for a plan made by [`plan`]: records what the model found on the
/// head of `branch` now and commits pinned to it, again on the new head when another writer
/// moved it meanwhile (at most `MAX_REPINS` times).
///
/// What the findings depend on is the claims they name, not the head: the contradictions and
/// supports are recorded from the conflicts and edges of the head they are written on, which
/// is read here. So the plan stays valid across any commit that leaves those claims as they were
/// when the model saw them (belief aside); [`Applied::Stale`] is returned as soon as one of them
/// was changed or is gone. Claims added in between are logically later than the plan (a claim
/// the plan did not see is compared with it by its own detection), so they are not read.
pub(crate) async fn apply(
    graph: &Graph,
    setup: Setup<'_>,
    ctx: &TenantCtx,
    branch: &BranchName,
    plan: &DetectPlan,
    now: DateTime<Utc>,
) -> Result<Applied, ConflictError> {
    if plan.structural {
        let detection = detect(graph, setup, ctx, branch, &plan.order, now).await?;
        return Ok(Applied::Done(Box::new(detection)));
    }
    if plan.findings.is_empty() {
        return Ok(Applied::Done(Box::new(Detection {
            unchecked: plan.unchecked.clone(),
            ..Detection::default()
        })));
    }
    let store = graph.system_store(ctx)?;
    let message = format!("detect conflicts for {} new claim(s)", plan.order.len());
    let ids: Vec<ClaimId> = plan.read.keys().copied().collect();
    let mut repins = 0usize;
    loop {
        let head = store.resolve(ctx, &Ref::Branch(branch.clone())).await?;
        let mut run = Run::load(&*store, ctx, Ref::Commit(head.clone()), now).await?;
        run.only_per_claim = setup.per_claim_reads;
        run.ensure_claims(&ids).await?;
        for (id, seen) in &plan.read {
            match run.claims.get(id) {
                Some(now_read) if unscored(now_read) == *seen => {}
                _ => return Ok(Applied::Stale),
            }
        }
        run.vouched = plan.vouched.clone();
        apply_findings(&mut run, &plan.findings).await?;
        match run.finish(branch, &head, JOB, message.clone()).await {
            Err(ConflictError::Store(StoreError::HeadMoved { .. }))
                if repins < repin::MAX_REPINS =>
            {
                repins += 1;
            }
            other => {
                return other.map(|mut found| {
                    found.unchecked = plan.unchecked.clone();
                    Applied::Done(Box::new(found))
                });
            }
        }
    }
}

/// Records what the model found, in order, in `run`.
async fn apply_findings(
    run: &mut Run<'_>,
    findings: &[(ClaimId, ClaimId, Relation)],
) -> Result<(), ConflictError> {
    for (claim, candidate, relation) in findings {
        match relation {
            Relation::Contradicts => run.record_contradiction(*claim, *candidate).await?,
            Relation::Supports => run.record_support(*claim, *candidate).await?,
            Relation::Unrelated => {}
        }
    }
    Ok(())
}
