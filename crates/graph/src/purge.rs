//! Purging erased text from stored history (ADR 0014, spec 0066).
//!
//! Erasing a source shreds its key and redacts, at the head, every claim that rested only on
//! it ([`Graph::erase_source`]). The store is append-only, so the commits written before the
//! erasure still hold the claim statements, the names of the entities known only from the
//! source, and the text that was derived from them (pack summaries, conflict summaries,
//! questions, chat answers). This module finds those versions and has the store rewrite them
//! in place to the erased form. Structure stays: ids, types, edges, commit ids and order.
//!
//! The decision of *which versions* are affected is made here, by content: a version of a
//! derived node is affected when its own stored fields refer to an erased claim, a removed
//! entity or an erased source (a pack's `citations`, a conflict's `claims`, a turn's cited
//! claims, ...). Other versions of the same node are not touched. [`DERIVED_TEXT`] lists every
//! node type that can carry derived text and what happens to it.
//!
//! Nothing here logs or returns text; reports hold ids and counts.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use ko_kernel::{
    BranchName, Cause, Claim, CommitId, CommitMeta, KERNEL_TYPES, KernelType, Label, LabelSet,
    Node, NodeId, SPAWNED_BY, Source, SourceId, TenantCtx, TypeName,
};
use ko_store::{
    ChangeSet, Commit, ItemValue, Purge, Purged, Ref, Replacement, Store, StoreError, VersionPurge,
};
use serde_json::{Value, json};
use uuid::Uuid;

use crate::error::GraphError;
use crate::graph::Graph;
use crate::mark::{ERASURE_MARK_TYPE, ErasureMark, ErasureOrigin};
use crate::sources::{ERASED_STATEMENT, erased_source_of, is_erased_claim};

/// Node type of the record that an erasure's purge ran. One node per erasure commit, with a
/// deterministic id, so "has this erasure been purged" is one read. Ids, counts and a time
/// only (no string props, so it is never indexed as text).
pub const PURGE_RECORD_TYPE: &str = "ErasurePurge";
/// Environment variable naming the number of days within which a purge must have run and
/// every backup taken before it must have expired (ADR 0014).
pub const PURGE_DAYS_ENV: &str = "KO_ERASURE_PURGE_DAYS";
/// Default of [`PURGE_DAYS_ENV`].
pub const DEFAULT_PURGE_DAYS: u32 = 30;

const PURGE_NAMESPACE: Uuid = Uuid::from_u128(0x6b6f_6572_6173_7572_6570_7572_6765_0001);
/// How often the scrub of live nodes is retried when `main` moves under it.
const SCRUB_TRIES: usize = 5;

/// The value of [`PURGE_DAYS_ENV`] as the product states it: a positive number of days, else
/// [`DEFAULT_PURGE_DAYS`]. Takes the raw value so callers (and tests) decide where it is read.
pub fn purge_days_from(value: Option<&str>) -> u32 {
    value
        .and_then(|v| v.trim().parse::<u32>().ok())
        .filter(|d| *d > 0)
        .unwrap_or(DEFAULT_PURGE_DAYS)
}

/// What a purge does to a node type that can carry derived text.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Treatment {
    /// Old versions are rewritten to the erased form.
    Purged,
    /// Not purged: the text is not structurally linked to what was erased (or is a person's
    /// own words), so a purge cannot tell what to remove. Listed so the gap is visible.
    Reported,
}

/// One row of [`DERIVED_TEXT`].
#[derive(Debug, Clone, Copy)]
pub struct DerivedText {
    pub ty: &'static str,
    pub fields: &'static str,
    pub treatment: Treatment,
    /// How affected versions are decided, or why the type is not purged.
    pub how: &'static str,
}

/// Every node type found to carry text derived from sources, and what the purge does.
pub const DERIVED_TEXT: &[DerivedText] = &[
    DerivedText {
        ty: "Claim",
        fields: "statement, object",
        treatment: Treatment::Purged,
        how: "claims the erasure redacted: every older version (statement -> [erased], object -> null)",
    },
    DerivedText {
        ty: "<domain entity>",
        fields: "name and every other prop",
        treatment: Treatment::Purged,
        how: "entities the erasure deleted: every older version becomes a tombstone with no props",
    },
    DerivedText {
        ty: "Source",
        fields: "content",
        treatment: Treatment::Purged,
        how: "the erased source: older versions whose content is plain (written before a vault, or without one) become Shredded; sealed versions hold only ciphertext whose key is gone and are left",
    },
    DerivedText {
        ty: "Pack",
        fields: "summary",
        treatment: Treatment::Purged,
        how: "versions whose citations include an erased claim or whose target is a removed entity",
    },
    DerivedText {
        ty: "Conflict",
        fields: "summary",
        treatment: Treatment::Purged,
        how: "versions whose claims include an erased claim (the summary quotes both statements, so the living side is erased too)",
    },
    DerivedText {
        ty: "Conflict",
        fields: "resolution.note",
        treatment: Treatment::Reported,
        how: "a note typed by the person who resolved it; not derived from a source, may quote it",
    },
    DerivedText {
        ty: "Question",
        fields: "text",
        treatment: Treatment::Purged,
        how: "versions of a question spawned by a conflict with an erased claim (any spawned_by edge in history), or whose target is an erased claim or removed entity",
    },
    DerivedText {
        ty: "Answer",
        fields: "text",
        treatment: Treatment::Purged,
        how: "answers whose source is erased (the interviewee's words, copied from the source)",
    },
    DerivedText {
        ty: "Turn",
        fields: "outcome and steps: answer text and cited statements",
        treatment: Treatment::Purged,
        how: "versions in which an answer cites an erased claim: that answer's text and the cited statement become [erased]; other citations stay",
    },
    DerivedText {
        ty: "Turn",
        fields: "outcome text of a turn that brought a side chat back",
        treatment: Treatment::Purged,
        how: "versions whose `from_side.drew_on` (what the summarised answers drew on) includes an erased claim: the summary text becomes [erased]",
    },
    DerivedText {
        ty: "Turn",
        fields: "message, standalone_question, noted, tool details",
        treatment: Treatment::Reported,
        how: "the asker's own words; a turn that was captured as an erased source is counted in the report",
    },
    DerivedText {
        ty: "ThreadSummary",
        fields: "text",
        treatment: Treatment::Purged,
        how: "versions of the summary of a thread that has a purged turn below the summary's `through`",
    },
    DerivedText {
        ty: "CarriedSummary",
        fields: "text",
        treatment: Treatment::Purged,
        how: "versions of a summary carried into a new chat whose summarised answers drew on an erased claim",
    },
    DerivedText {
        ty: "CaptureProposal",
        fields: "text",
        treatment: Treatment::Purged,
        how: "proposals saved as an erased source (a verbatim copy of the source)",
    },
    DerivedText {
        ty: "Interview",
        fields: "transcript (interviewer messages)",
        treatment: Treatment::Reported,
        how: "interviewee turns are stored by source id only (the text is in the Source, purged above); interviewer messages are the model's own words and may echo",
    },
    DerivedText {
        ty: "SkillRun / SlackConversation / Memory / Feedback / Document / FileItem",
        fields: "outputs, message text, titles",
        treatment: Treatment::Reported,
        how: "no structural link to claims or sources, so the affected versions cannot be decided; files have their own erasure",
    },
];

/// Whether a purge has run for an erasure.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PurgeStatus {
    Pending,
    Done { at: DateTime<Utc> },
}

/// One erasure and the state of its purge.
#[derive(Debug, Clone, PartialEq)]
pub struct ErasureState {
    pub source: SourceId,
    /// The erasure's commit on `main`.
    pub commit: CommitId,
    pub erased_at: DateTime<Utc>,
    pub purge: PurgeStatus,
}

impl ErasureState {
    /// The time by which the purge must have run, given [`PURGE_DAYS_ENV`].
    pub fn purge_due(&self, days: u32) -> DateTime<Utc> {
        self.erased_at + chrono::Duration::days(i64::from(days))
    }
}

/// One erasure commit on `main` and the state of its purge, whatever kind of erasure it was
/// (a source, a person's sources, a file's own commit, a connector deletion). Ids and times
/// only. Found by the [`ErasureMark`] in the commit; an older commit with no mark is
/// recognised by its message and is an [`ErasureOrigin::Source`].
#[derive(Debug, Clone, PartialEq)]
pub struct ErasureRecord {
    pub commit: CommitId,
    pub origin: ErasureOrigin,
    /// The sources this commit erased (none for a file's own commit).
    pub sources: Vec<SourceId>,
    /// The nodes this commit blanked (a file's item and document).
    pub blanked: Vec<NodeId>,
    pub erased_at: DateTime<Utc>,
    pub purge: PurgeStatus,
}

impl ErasureRecord {
    /// The time by which the purge must have run, given [`PURGE_DAYS_ENV`].
    pub fn purge_due(&self, days: u32) -> DateTime<Utc> {
        self.erased_at + chrono::Duration::days(i64::from(days))
    }

    /// One [`ErasureState`] per source this commit erased.
    pub fn states(&self) -> Vec<ErasureState> {
        self.sources
            .iter()
            .map(|source| ErasureState {
                source: *source,
                commit: self.commit.clone(),
                erased_at: self.erased_at,
                purge: self.purge,
            })
            .collect()
    }
}

/// Text found that this purge could not safely remove, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Retained {
    pub ty: &'static str,
    pub nodes: usize,
    pub reason: &'static str,
}

/// What [`Graph::purge_erased`] did. Ids and counts only.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PurgeReport {
    /// The erasures this call handled: `Done` when their purge ran, `Pending` when it could not.
    pub erasures: Vec<ErasureState>,
    /// The same erasures as commits of any kind (see [`ErasureRecord`]).
    pub records: Vec<ErasureRecord>,
    /// Why the erasures stay pending (the store cannot purge); `None` when the purge ran.
    pub pending_reason: Option<String>,
    /// Nodes whose old versions were targeted: redacted claims and removed entities (the
    /// ones the retrieval index must forget) and derived nodes.
    pub nodes: Vec<NodeId>,
    /// Stored node versions rewritten (the store's count).
    pub versions_rewritten: usize,
    /// Commits whose stored content was rewritten.
    pub commits_redacted: Vec<CommitId>,
    /// Live nodes at the head of `main` that still held derived text and were rewritten by a
    /// commit of their own (their rebuild had not happened yet).
    pub scrubbed: Vec<NodeId>,
    pub scrub_commit: Option<CommitId>,
    /// The commit that records the purge (`None` when nothing was pending or it is pending).
    pub record_commit: Option<CommitId>,
    /// Derived text found and left, with why.
    pub retained: Vec<Retained>,
}

/// The erasures waiting for a purge and what they erased, read from the ledger. Built by
/// [`Graph::plan_purge`]; the worker reads [`PurgePlan::index_nodes`] to drop them from the
/// retrieval index before [`Graph::apply_purge`] rewrites history.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct PurgePlan {
    pending: Vec<ErasureState>,
    records: Vec<ErasureRecord>,
    /// Nodes an erasure blanked, with the props it gave them.
    blanked: BTreeMap<NodeId, ko_kernel::Props>,
    claims: BTreeSet<NodeId>,
    entities: BTreeSet<NodeId>,
    /// Every node an erasure deleted (entities and the packs that went with them).
    removed: BTreeSet<NodeId>,
    /// Erased sources and what their content became.
    sources: BTreeMap<NodeId, Value>,
}

impl PurgePlan {
    /// Nothing is waiting for a purge.
    pub fn is_empty(&self) -> bool {
        self.records.is_empty()
    }

    /// The source erasures this plan covers, oldest first (one per source).
    pub fn erasures(&self) -> &[ErasureState] {
        &self.pending
    }

    /// Every erasure commit this plan covers, oldest first, of any kind.
    pub fn records(&self) -> &[ErasureRecord] {
        &self.records
    }

    /// The redacted claims and removed entities: the only nodes the retrieval index can hold
    /// that a purge makes obsolete. Sorted.
    pub fn index_nodes(&self) -> Vec<NodeId> {
        self.claims.union(&self.entities).copied().collect()
    }
}

impl PurgePlan {
    /// Every node an erasure rewrote or deleted, of any type: the redacted claims, the removed
    /// entities, the other blanked nodes, the deleted ones (packs that went with an entity) and
    /// the erased sources. The text index covers every node type, so it forgets all of them
    /// (spec 0143). Sorted.
    pub fn text_nodes(&self) -> Vec<NodeId> {
        let mut all: BTreeSet<NodeId> = self.claims.union(&self.entities).copied().collect();
        all.extend(self.blanked.keys().copied());
        all.extend(self.removed.iter().copied());
        all.extend(self.sources.keys().copied());
        all.into_iter().collect()
    }
}

fn record_id(erasure: &CommitId) -> NodeId {
    NodeId::from_uuid(Uuid::new_v5(&PURGE_NAMESPACE, erasure.as_str().as_bytes()))
}

fn str_of<'a>(props: &'a ko_kernel::Props, key: &str) -> Option<&'a str> {
    props.get(key).and_then(Value::as_str)
}

fn strings_of(props: &ko_kernel::Props, key: &str) -> Vec<String> {
    match props.get(key) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect(),
        _ => Vec::new(),
    }
}

fn erased_value() -> Value {
    Value::String(ERASED_STATEMENT.to_owned())
}

/// Versions of the node types a purge looks at, by content, read once from the whole ledger.
#[derive(Default)]
struct History {
    /// Distinct stored versions (by props) of each node, for the types in `INTEREST`.
    versions: BTreeMap<NodeId, Vec<Node>>,
    /// `spawned_by` edges seen anywhere in history: (question, conflict).
    spawned: BTreeSet<(NodeId, NodeId)>,
}

/// Node types whose versions are read from history.
const INTEREST: &[&str] = &[
    "Pack",
    "Conflict",
    "Question",
    "Source",
    "Answer",
    "Turn",
    "CaptureProposal",
    "ThreadSummary",
    "CarriedSummary",
];

/// What the decisions found, before anything is written.
#[derive(Default)]
struct Decisions {
    versions: Vec<VersionPurge>,
    retained: Vec<Retained>,
}

/// Rewrites, in `value` (a `Turn`'s `outcome` or `steps`), every answer that cites an erased
/// claim: the cited statement and the answer text become `[erased]`. Returns whether anything
/// changed. An answer is any object with a `citations` array of objects with a `claim` id.
/// Whether any string anywhere in `value` is one of `ids`.
fn mentions(value: &Value, ids: &BTreeSet<String>) -> bool {
    match value {
        Value::String(s) => ids.contains(s),
        Value::Array(items) => items.iter().any(|v| mentions(v, ids)),
        Value::Object(map) => map.values().any(|v| mentions(v, ids)),
        _ => false,
    }
}

/// Sets every string under a `text` key anywhere in `value` to `[erased]`. Returns whether
/// anything changed.
fn blank_texts(value: &mut Value) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            for (k, v) in map.iter_mut() {
                if k == "text" && v.is_string() {
                    if *v != erased_value() {
                        *v = erased_value();
                        changed = true;
                    }
                } else {
                    changed |= blank_texts(v);
                }
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for v in items {
                changed |= blank_texts(v);
            }
            changed
        }
        _ => false,
    }
}

fn scrub_answers(value: &mut Value, erased: &BTreeSet<String>) -> bool {
    match value {
        Value::Object(map) => {
            let mut changed = false;
            let mut cites_erased = false;
            if let Some(Value::Array(cites)) = map.get_mut("citations") {
                for cite in cites {
                    let Value::Object(c) = cite else { continue };
                    let hit = c
                        .get("claim")
                        .and_then(Value::as_str)
                        .is_some_and(|id| erased.contains(id));
                    if hit {
                        cites_erased = true;
                        if c.get("statement") != Some(&erased_value()) {
                            c.insert("statement".to_owned(), erased_value());
                            changed = true;
                        }
                    }
                }
            }
            if cites_erased && map.get("text") != Some(&erased_value()) {
                map.insert("text".to_owned(), erased_value());
                changed = true;
            }
            for v in map.values_mut() {
                changed |= scrub_answers(v, erased);
            }
            changed
        }
        Value::Array(items) => {
            let mut changed = false;
            for v in items {
                changed |= scrub_answers(v, erased);
            }
            changed
        }
        _ => false,
    }
}

impl History {
    fn of(&self, ty: &str) -> impl Iterator<Item = &Node> {
        let ty = ty.to_owned();
        self.versions
            .values()
            .flatten()
            .filter(move |n| n.ty.as_str() == ty)
    }
}

fn decide(plan: &PurgePlan, history: &History) -> Decisions {
    let claims: BTreeSet<String> = plan.claims.iter().map(ToString::to_string).collect();
    let removed: BTreeSet<String> = plan.removed.iter().map(ToString::to_string).collect();
    let entities: BTreeSet<String> = plan.entities.iter().map(ToString::to_string).collect();
    let sources: BTreeSet<String> = plan.sources.keys().map(ToString::to_string).collect();
    let mut out = Decisions::default();
    let mut push = |node: &Node, set: &[(&str, Value)]| {
        let mut new = node.props.clone();
        for (k, v) in set {
            new.insert((*k).to_owned(), v.clone());
        }
        if new != node.props {
            out.versions.push(VersionPurge {
                node: node.id,
                old: node.props.clone(),
                new,
            });
        }
    };

    // Conflicts: the summary quotes the statements of its claims.
    let mut conflicts: BTreeSet<NodeId> = BTreeSet::new();
    let mut resolved_notes: BTreeSet<NodeId> = BTreeSet::new();
    for node in history.of("Conflict") {
        if strings_of(&node.props, "claims")
            .iter()
            .any(|c| claims.contains(c))
        {
            conflicts.insert(node.id);
            push(node, &[("summary", erased_value())]);
            if node.props.get("resolution").is_some_and(|r| !r.is_null()) {
                resolved_notes.insert(node.id);
            }
        }
    }
    // Packs: the summary is built from the cited claims and the target.
    for node in history.of("Pack") {
        let cites = strings_of(&node.props, "citations")
            .iter()
            .any(|c| claims.contains(c));
        let target = node
            .props
            .get("target")
            .and_then(|t| t.get("node"))
            .and_then(Value::as_str)
            .is_some_and(|n| removed.contains(n));
        if cites || target {
            push(node, &[("summary", erased_value())]);
        }
    }
    // Questions: spawned by an affected conflict (they quote both statements), or about an
    // erased claim or removed entity.
    for node in history.of("Question") {
        let spawned = history
            .spawned
            .iter()
            .any(|(q, c)| *q == node.id && conflicts.contains(c));
        let about = str_of(&node.props, "target")
            .is_some_and(|t| claims.contains(t) || entities.contains(t));
        if spawned || about {
            push(node, &[("text", erased_value())]);
        }
    }
    // Sources: plain-text versions of an erased source.
    for node in history.of("Source") {
        let Some(content) = plan.sources.get(&node.id) else {
            continue;
        };
        if node
            .props
            .get("content")
            .is_some_and(|c| c.get("inline").is_some())
        {
            push(node, &[("content", content.clone())]);
        }
    }
    // Answers: the interviewee's words, copied from the source.
    for node in history.of("Answer") {
        if str_of(&node.props, "source").is_some_and(|s| sources.contains(s)) {
            push(node, &[("text", erased_value())]);
        }
    }
    // Capture proposals saved as an erased source; the turns they came from keep the
    // person's own message (reported).
    let mut captured_turns: BTreeSet<String> = BTreeSet::new();
    for node in history.of("CaptureProposal") {
        let saved = node
            .props
            .get("status")
            .and_then(|s| s.get("saved"))
            .and_then(|s| s.get("source"))
            .and_then(Value::as_str)
            .is_some_and(|s| sources.contains(s));
        if saved {
            push(node, &[("text", erased_value())]);
            if let Some(t) = str_of(&node.props, "turn") {
                captured_turns.insert(t.to_owned());
            }
        }
    }
    // Turns: an answer that cites an erased claim. Remember the lowest affected index per
    // thread for the thread summaries.
    let mut lowest: BTreeMap<String, u64> = BTreeMap::new();
    for node in history.of("Turn") {
        let mut props = node.props.clone();
        let mut changed = false;
        for key in ["outcome", "steps"] {
            if let Some(v) = props.get_mut(key) {
                changed |= scrub_answers(v, &claims);
            }
        }
        // A turn that brought a side chat back (spec 0231) summarises answers it does not
        // quote: what they drew on is in `from_side.drew_on`.
        let summarised_erased = node
            .props
            .get("from_side")
            .and_then(|f| f.get("drew_on"))
            .is_some_and(|v| mentions(v, &claims));
        if summarised_erased {
            for key in ["outcome", "steps"] {
                if let Some(v) = props.get_mut(key) {
                    changed |= blank_texts(v);
                }
            }
        }
        if changed {
            if let (Some(thread), Some(index)) = (
                str_of(&node.props, "thread"),
                node.props.get("index").and_then(Value::as_u64),
            ) {
                let slot = lowest.entry(thread.to_owned()).or_insert(index);
                *slot = (*slot).min(index);
            }
            let set: Vec<(&str, Value)> = ["outcome", "steps"]
                .into_iter()
                .filter_map(|k| props.get(k).map(|v| (k, v.clone())))
                .collect();
            push(node, &set);
        }
    }
    // Thread summaries cover the turns below `through`.
    for node in history.of("ThreadSummary") {
        let covers = str_of(&node.props, "thread")
            .and_then(|t| lowest.get(t))
            .zip(node.props.get("through").and_then(Value::as_u64))
            .is_some_and(|(low, through)| *low < through);
        if covers {
            push(node, &[("text", erased_value())]);
        }
    }
    // Summaries carried into a new chat (spec 0227) record what their answers drew on.
    for node in history.of("CarriedSummary") {
        if node
            .props
            .get("drew_on")
            .is_some_and(|v| mentions(v, &claims))
        {
            push(node, &[("text", erased_value())]);
        }
    }

    // Nodes an erasure blanked (a file's item and document): every other stored version gets
    // the props the erasure commit gave the node.
    for (id, after) in &plan.blanked {
        for node in history.versions.get(id).into_iter().flatten() {
            if node.props != *after {
                out.versions.push(VersionPurge {
                    node: node.id,
                    old: node.props.clone(),
                    new: after.clone(),
                });
            }
        }
    }

    let mut turns_kept: BTreeSet<NodeId> = BTreeSet::new();
    for node in history.of("Turn") {
        if captured_turns.contains(&node.id.to_string()) {
            turns_kept.insert(node.id);
        }
    }
    if !turns_kept.is_empty() {
        out.retained.push(Retained {
            ty: "Turn",
            nodes: turns_kept.len(),
            reason: "the person's own message that was captured as an erased source stays in their thread",
        });
    }
    if !resolved_notes.is_empty() {
        out.retained.push(Retained {
            ty: "Conflict",
            nodes: resolved_notes.len(),
            reason: "the resolution note was typed by a person and may quote the erased text",
        });
    }
    // Several versions can be identical in content; one rewrite covers them all.
    out.versions.sort_by(|a, b| {
        a.node
            .cmp(&b.node)
            .then_with(|| format!("{:?}", a.old).cmp(&format!("{:?}", b.old)))
    });
    out.versions
        .dedup_by(|a, b| a.node == b.node && a.old == b.old);
    out
}

impl Graph {
    /// Every erasure commit on `main`, oldest first, with the state of its purge. A commit is
    /// an erasure when it carries an [`ErasureMark`] (read at that commit) or, for commits
    /// written before marks existed, when its message is the one `Graph::erase_source` wrote.
    async fn erasure_states(
        &self,
        ctx: &TenantCtx,
        store: &dyn Store,
    ) -> Result<Vec<(ErasureRecord, Commit)>, GraphError> {
        let main = Ref::main();
        let marks: BTreeSet<NodeId> = store
            .nodes_by_type(ctx, &main, &TypeName::new(ERASURE_MARK_TYPE))
            .await?
            .into_iter()
            .map(|n| n.id)
            .collect();
        let mut out = Vec::new();
        for commit in store.log(ctx, &main, usize::MAX).await? {
            let at = Ref::Commit(commit.id.clone());
            let mut mark = None;
            for id in commit.changed_nodes.iter().filter(|id| marks.contains(id)) {
                if let Some(node) = store.get_node(ctx, &at, *id).await? {
                    mark = ErasureMark::from_node(&node);
                    if mark.is_some() {
                        break;
                    }
                }
            }
            let mark = match mark {
                Some(m) => m,
                None => match erased_source_of(&commit.meta.message) {
                    Some(source) => ErasureMark::source(ErasureOrigin::Source, source),
                    None => continue,
                },
            };
            let purge = match store.get_node(ctx, &main, record_id(&commit.id)).await? {
                Some(node) => PurgeStatus::Done {
                    at: node
                        .props
                        .get("purged_at_ms")
                        .and_then(Value::as_i64)
                        .and_then(DateTime::from_timestamp_millis)
                        .unwrap_or(DateTime::UNIX_EPOCH),
                },
                None => PurgeStatus::Pending,
            };
            out.push((
                ErasureRecord {
                    commit: commit.id.clone(),
                    origin: mark.origin,
                    sources: mark.sources,
                    blanked: mark.blanked,
                    erased_at: commit.meta.at,
                    purge,
                },
                commit,
            ));
        }
        out.reverse();
        Ok(out)
    }

    /// Erased at, and whether the purge of the old text has run, for one source (system ctx).
    /// `None` when the source was not erased by an erasure commit (never erased, or shredded
    /// at write time by a connector deletion made before 0068).
    pub async fn purge_state(
        &self,
        ctx: &TenantCtx,
        source: SourceId,
    ) -> Result<Option<ErasureState>, GraphError> {
        Ok(self
            .purge_states(ctx)
            .await?
            .into_iter()
            .find(|s| s.source == source))
    }

    /// The state of every source erasure, oldest first (system ctx).
    pub async fn purge_states(&self, ctx: &TenantCtx) -> Result<Vec<ErasureState>, GraphError> {
        Ok(self
            .erasures(ctx)
            .await?
            .iter()
            .flat_map(ErasureRecord::states)
            .collect())
    }

    /// Every erasure commit of any kind, oldest first, with the state of its purge (system
    /// ctx). Ids and times only.
    pub async fn erasures(&self, ctx: &TenantCtx) -> Result<Vec<ErasureRecord>, GraphError> {
        let store = self.system_store(ctx)?;
        Ok(self
            .erasure_states(ctx, &*store)
            .await?
            .into_iter()
            .map(|(r, _)| r)
            .collect())
    }

    /// Whether `commit` is an erasure commit: it carries an [`ErasureMark`], or has the message
    /// `Graph::erase_source` wrote before marks existed (system ctx).
    pub async fn is_erasure_commit(
        &self,
        ctx: &TenantCtx,
        commit: &Commit,
    ) -> Result<bool, GraphError> {
        if erased_source_of(&commit.meta.message).is_some() {
            return Ok(true);
        }
        let store = self.system_store(ctx)?;
        let at = Ref::Commit(commit.id.clone());
        for id in &commit.changed_nodes {
            if let Some(node) = store.get_node(ctx, &at, *id).await?
                && node.ty.as_str() == ERASURE_MARK_TYPE
            {
                return Ok(true);
            }
        }
        Ok(false)
    }

    /// Reads what the erasures not yet purged redacted and removed (system ctx). Reads only.
    pub async fn plan_purge(&self, ctx: &TenantCtx) -> Result<PurgePlan, GraphError> {
        let store = self.system_store(ctx)?;
        let mut plan = PurgePlan::default();
        for (record, commit) in self.erasure_states(ctx, &*store).await? {
            if record.purge != PurgeStatus::Pending {
                continue;
            }
            if let Some(parent) = commit.parents.first() {
                let diff = store
                    .diff(
                        ctx,
                        &Ref::Commit(parent.clone()),
                        &Ref::Commit(commit.id.clone()),
                    )
                    .await?;
                for entry in diff.entries {
                    let ko_store::Item::Node(id) = entry.item else {
                        continue;
                    };
                    match (entry.before, entry.after) {
                        (Some(ItemValue::Node(before)), Some(ItemValue::Node(after))) => {
                            if before.ty.as_str() == Claim::TYPE
                                && is_erased_claim(&after)
                                && !is_erased_claim(&before)
                            {
                                plan.claims.insert(id);
                            } else if before.ty.as_str() == Source::TYPE
                                && record.sources.iter().any(|s| NodeId::from(*s) == id)
                                && let Some(content) = after.props.get("content")
                                && content.get("shredded").is_some()
                            {
                                plan.sources.insert(id, content.clone());
                            } else if record.blanked.contains(&id) {
                                plan.blanked.insert(id, after.props.clone());
                            }
                        }
                        (Some(ItemValue::Node(before)), None) => {
                            plan.removed.insert(id);
                            if !KERNEL_TYPES.contains(&before.ty.as_str()) {
                                plan.entities.insert(id);
                            }
                        }
                        _ => {}
                    }
                }
            }
            plan.pending.extend(record.states());
            plan.records.push(record);
        }
        Ok(plan)
    }

    /// Plans and applies the purge of every erasure that has none yet. Idempotent: when
    /// nothing is pending it reads and writes nothing. See [`Graph::apply_purge`].
    pub async fn purge_erased(
        &self,
        ctx: &TenantCtx,
        now: DateTime<Utc>,
    ) -> Result<PurgeReport, GraphError> {
        let plan = self.plan_purge(ctx).await?;
        self.apply_purge(ctx, plan, now).await
    }

    /// Applies a plan (system ctx only):
    ///
    /// 1. asks the store whether it can purge at all; if not, nothing is written and the
    ///    report says every erasure stays pending, with the reason;
    /// 2. reads every version of the derived node types from the whole ledger and decides
    ///    which are affected ([`DERIVED_TEXT`]);
    /// 3. rewrites, in one commit of its own, the live nodes at the head of `main` that still
    ///    hold affected text (a pack not yet rebuilt, say), so the head is clean;
    /// 4. has the store rewrite every older version (the redacted claims, the removed
    ///    entities, the affected derived versions);
    /// 5. commits an `ErasurePurge` record per erasure, which is what makes a second call do
    ///    nothing.
    ///
    /// A crash between steps is repaired by the next call: every step is idempotent and the
    /// record is written last.
    pub async fn apply_purge(
        &self,
        ctx: &TenantCtx,
        plan: PurgePlan,
        now: DateTime<Utc>,
    ) -> Result<PurgeReport, GraphError> {
        let store = self.system_store(ctx)?;
        let mut report = PurgeReport::default();
        if plan.records.is_empty() {
            return Ok(report);
        }
        report.erasures = plan.pending.clone();
        report.records = plan.records.clone();
        let pending = |reason: String, mut report: PurgeReport| {
            report.pending_reason = Some(reason);
            report
        };
        match store.redacted_commits(ctx).await {
            Ok(_) => {}
            Err(e @ StoreError::Unsupported) => return Ok(pending(e.to_string(), report)),
            Err(e) => return Err(e.into()),
        }

        let blanked: BTreeSet<NodeId> = plan.blanked.keys().copied().collect();
        // The store reads the versions that mention the erased ids; a store that cannot walks
        // every commit (spec 0190).
        let history = match self
            .read_history_probed(ctx, &*store, &plan, &blanked)
            .await
        {
            Ok(h) => h,
            Err(GraphError::Store(StoreError::Unsupported)) => {
                self.read_history(ctx, &*store, &blanked).await?
            }
            Err(e) => return Err(e),
        };
        let decisions = decide(&plan, &history);
        report.retained = decisions.retained;

        let (before, scrubbed, scrub_commit) = self
            .scrub_live(ctx, &*store, &decisions.versions, now)
            .await?;
        report.scrubbed = scrubbed;
        report.scrub_commit = scrub_commit;

        let mut purge = Purge::new(before.clone());
        for id in &plan.claims {
            purge.nodes.insert(
                *id,
                Replacement::Props(
                    [
                        ("statement".to_owned(), erased_value()),
                        ("object".to_owned(), json!({ "value": Value::Null })),
                    ]
                    .into_iter()
                    .collect(),
                ),
            );
        }
        for id in &plan.entities {
            purge.nodes.insert(*id, Replacement::Remove);
        }
        purge.versions = decisions.versions;
        let mut nodes: BTreeSet<NodeId> = purge.nodes.keys().copied().collect();
        nodes.extend(purge.versions.iter().map(|v| v.node));
        report.nodes = nodes.into_iter().collect();

        let purged = if purge.is_empty() {
            Purged::default()
        } else {
            // History is rewritten under unchanged commit ids: drop what was cached from it, and
            // again afterwards so a load that raced the rewrite cannot be kept.
            self.scope_cache.forget_tenant(ctx.tenant());
            let result = store.purge_history(ctx, &purge).await;
            self.scope_cache.forget_tenant(ctx.tenant());
            match result {
                Ok(p) => p,
                Err(e @ StoreError::Unsupported) => return Ok(pending(e.to_string(), report)),
                Err(e) => return Err(e.into()),
            }
        };
        report.versions_rewritten = purged.versions;
        report.commits_redacted = purged.commits;

        let mut changes = ChangeSet::new();
        for state in &plan.records {
            let mut props = ko_kernel::Props::new();
            props.insert(
                "sources".to_owned(),
                json!(
                    state
                        .sources
                        .iter()
                        .map(ToString::to_string)
                        .collect::<Vec<_>>()
                ),
            );
            props.insert(
                "erasure_commits".to_owned(),
                json!([state.commit.to_string()]),
            );
            props.insert("purged_before".to_owned(), json!([before.to_string()]));
            props.insert("purged_at_ms".to_owned(), json!(now.timestamp_millis()));
            props.insert("versions".to_owned(), json!(purged.versions));
            props.insert("commits".to_owned(), json!(report.commits_redacted.len()));
            changes.put_node(Node {
                id: record_id(&state.commit),
                ty: TypeName::new(PURGE_RECORD_TYPE),
                props,
                labels: LabelSet::from_labels([Label::new("internal")?]),
                scopes: BTreeSet::new(),
            });
        }
        let meta = CommitMeta {
            actor: ctx.actor().clone(),
            cause: Cause::System {
                job: "purge_erased".to_owned(),
            },
            message: format!(
                "purged erased text from history of {} erasure(s): {} version(s) in {} commit(s)",
                plan.records.len(),
                purged.versions,
                report.commits_redacted.len()
            ),
            derived_from: Vec::new(),
            at: now,
        };
        // The records are new nodes nobody else writes: no head to pin.
        let commit = store
            .commit(ctx, &BranchName::main(), None, changes, meta)
            .await?;
        report.record_commit = Some(commit.id);
        for state in &mut report.erasures {
            state.purge = PurgeStatus::Done { at: now };
        }
        for record in &mut report.records {
            record.purge = PurgeStatus::Done { at: now };
        }
        Ok(report)
    }

    /// The same history as [`Graph::read_history`], restricted to the versions a purge can
    /// decide on, read from the store by what they mention (spec 0190): the versions that name
    /// an erased claim, a removed node or an erased source; the versions of the erased sources
    /// and of the blanked nodes; the questions a `spawned_by` edge ties to a conflict found;
    /// the thread summaries of the threads whose turns were found. Work proportional to what
    /// the erasure touched, not to the commits of the tenant.
    async fn read_history_probed(
        &self,
        ctx: &TenantCtx,
        store: &dyn Store,
        plan: &PurgePlan,
        blanked: &BTreeSet<NodeId>,
    ) -> Result<History, GraphError> {
        let mut history = History::default();
        let take = |history: &mut History, versions: Vec<ko_store::NodeVersion>| {
            for v in versions {
                let node = v.node;
                if !INTEREST.contains(&node.ty.as_str()) && !blanked.contains(&node.id) {
                    continue;
                }
                let slot = history.versions.entry(node.id).or_default();
                if !slot.iter().any(|x| x.props == node.props) {
                    slot.push(node);
                }
            }
        };
        let mut named: BTreeSet<NodeId> = plan.claims.clone();
        named.extend(plan.removed.iter().copied());
        named.extend(plan.entities.iter().copied());
        named.extend(plan.sources.keys().copied());
        let named: Vec<NodeId> = named.into_iter().collect();
        take(
            &mut history,
            store.node_versions_mentioning(ctx, &named).await?,
        );
        let mut own: Vec<NodeId> = plan.sources.keys().copied().collect();
        own.extend(blanked.iter().copied());
        take(&mut history, store.node_versions(ctx, &own).await?);

        // Questions spawned by a conflict that quotes an erased claim.
        let claims: BTreeSet<String> = plan.claims.iter().map(ToString::to_string).collect();
        let conflicts: Vec<NodeId> = history
            .of("Conflict")
            .filter(|n| {
                strings_of(&n.props, "claims")
                    .iter()
                    .any(|c| claims.contains(c))
            })
            .map(|n| n.id)
            .collect();
        if !conflicts.is_empty() {
            let edges = store.edges_to_ever(ctx, &conflicts, SPAWNED_BY).await?;
            let questions: Vec<NodeId> = edges.iter().map(|e| e.from).collect();
            for e in edges {
                history.spawned.insert((e.from, e.to));
            }
            take(&mut history, store.node_versions(ctx, &questions).await?);
        }
        // The turns a capture proposal came from (the report says the person's message stays).
        let turns: Vec<NodeId> = history
            .of("CaptureProposal")
            .filter_map(|n| str_of(&n.props, "turn"))
            .filter_map(|t| t.parse::<Uuid>().ok())
            .map(NodeId::from_uuid)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !turns.is_empty() {
            take(&mut history, store.node_versions(ctx, &turns).await?);
        }
        // Thread summaries cover the turns below an index: the threads of the turns found.
        let threads: Vec<NodeId> = history
            .of("Turn")
            .filter_map(|n| str_of(&n.props, "thread"))
            .filter_map(|t| t.parse::<Uuid>().ok())
            .map(NodeId::from_uuid)
            .collect::<BTreeSet<_>>()
            .into_iter()
            .collect();
        if !threads.is_empty() {
            take(
                &mut history,
                store.node_versions_mentioning(ctx, &threads).await?,
            );
        }
        Ok(history)
    }

    /// Every version of the derived node types, and every `spawned_by` edge, in the commits
    /// reachable from any branch head.
    async fn read_history(
        &self,
        ctx: &TenantCtx,
        store: &dyn Store,
        blanked: &BTreeSet<NodeId>,
    ) -> Result<History, GraphError> {
        let mut history = History::default();
        let mut seen: BTreeSet<CommitId> = BTreeSet::new();
        let mut stack: Vec<CommitId> = store
            .branches(ctx)
            .await?
            .into_iter()
            .map(|b| b.head)
            .collect();
        while let Some(id) = stack.pop() {
            if !seen.insert(id.clone()) {
                continue;
            }
            let commit = store.get_commit(ctx, &id).await?;
            stack.extend(commit.parents.iter().cloned());
            let at = Ref::Commit(id);
            for node_id in &commit.changed_nodes {
                let Some(node) = store.get_node(ctx, &at, *node_id).await? else {
                    continue;
                };
                if !INTEREST.contains(&node.ty.as_str()) && !blanked.contains(&node.id) {
                    continue;
                }
                let versions = history.versions.entry(node.id).or_default();
                if !versions.iter().any(|v| v.props == node.props) {
                    versions.push(node);
                }
            }
            for edge_id in &commit.changed_edges {
                if let Some(edge) = store.get_edge(ctx, &at, *edge_id).await?
                    && edge.ty.as_str() == SPAWNED_BY
                {
                    history.spawned.insert((edge.from, edge.to));
                }
            }
        }
        Ok(history)
    }

    /// Rewrites the live nodes at the head of `main` that equal an affected version, in one
    /// commit, and returns the boundary for the purge: that commit, or the head when nothing
    /// was live. Retried when `main` moves.
    async fn scrub_live(
        &self,
        ctx: &TenantCtx,
        store: &dyn Store,
        versions: &[VersionPurge],
        now: DateTime<Utc>,
    ) -> Result<(CommitId, Vec<NodeId>, Option<CommitId>), GraphError> {
        let main = BranchName::main();
        let mut tries = 0;
        loop {
            let head = store.resolve(ctx, &Ref::Branch(main.clone())).await?;
            let at = Ref::Commit(head.clone());
            let mut changes = ChangeSet::new();
            let mut scrubbed = Vec::new();
            for v in versions {
                if let Some(mut node) = store.get_node(ctx, &at, v.node).await?
                    && node.props == v.old
                {
                    node.props = v.new.clone();
                    scrubbed.push(node.id);
                    changes.put_node(node);
                }
            }
            if changes.is_empty() {
                return Ok((head, Vec::new(), None));
            }
            let meta = CommitMeta {
                actor: ctx.actor().clone(),
                cause: Cause::System {
                    job: "purge_erased".to_owned(),
                },
                message: format!(
                    "erased text still held by {} live node(s) rewritten",
                    scrubbed.len()
                ),
                derived_from: Vec::new(),
                at: now,
            };
            match store.commit(ctx, &main, Some(&head), changes, meta).await {
                Ok(c) => return Ok((c.id.clone(), scrubbed, Some(c.id))),
                Err(StoreError::HeadMoved { .. }) if tries < SCRUB_TRIES => tries += 1,
                Err(e) => return Err(e.into()),
            }
        }
    }
}
