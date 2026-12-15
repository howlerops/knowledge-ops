//! The answer engine.

use std::collections::{BTreeMap, BTreeSet};

use chrono::{DateTime, Utc};
use std::sync::Arc;

use ko_graph::{Graph, View};
use ko_index::{EmbeddingIndex, rrf};
use ko_kernel::{
    Actor, BranchName, Cause, Claim, ClaimId, Conflict, ConflictStatus, DERIVED_FROM, KernelType,
    Node, NodeId, Pack, PackId, PackTarget, Person, Question, QuestionId, QuestionStatus, Record,
    ScopeKind, TenantCtx, TypeName,
};
use ko_models::ModelSet;
use ko_packs::{best_pack, pack_sources_readable};
use ko_policy::{Authorized, Principal};
use ko_store::Ref;

use crate::behind::behind;
use crate::blocks::sanitize_blocks;
use crate::compose::compose;
use crate::follow_up;
use crate::renumber::renumber;
use crate::router::route;
use crate::sink::StepSink;
use crate::types::{
    AnswerBasis, AnswerConfig, AnswerError, Answered, AskContext, Asked, AttachedText, Citation,
    Intent, ModelUsed, Outcome, Step, ToolName, UnansweredReason,
};
use crate::walk::Walker;

const UNANSWERED_TEXT: &str = "I could not find a reliable answer to that in what we know yet. \
I have queued the question so we can find out.";

const UNANSWERED_READ_ONLY_TEXT: &str =
    "I could not find a reliable answer to that in what we know yet.";

const QUESTION_PRIORITY: f64 = 0.6;

/// An answer resting only on perceptions is capped just under the UI's "Medium" band (0.45).
const VIEWS_ONLY_MAX_CONFIDENCE: f64 = 0.44;
/// The most an answer resting only on an attached file can be sure of (the upload prior).
const ATTACHMENT_ONLY_CONFIDENCE: f64 = 0.65;

pub struct AnswerEngine {
    graph: Graph,
    models: ModelSet,
    config: AnswerConfig,
    index: Option<Arc<dyn EmbeddingIndex>>,
    /// Files read with every question (see `with_attachments`).
    attached: Vec<AttachedText>,
}

/// Vector neighbours less similar than this to the question are noise, not candidates.
const MIN_VECTOR_SIMILARITY: f32 = 0.25;

fn node_label(node: &Node) -> String {
    ["name", "title"]
        .iter()
        .find_map(|k| node.props.get(*k).and_then(|v| v.as_str()))
        .map_or_else(|| node.ty.to_string(), str::to_owned)
}

async fn tool(sink: &dyn StepSink, tool: ToolName, detail: String) {
    sink.emit(Step::Tool { tool, detail }).await;
}

/// Whose access an ask runs with.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Access {
    /// The ctx's own principal.
    Asker,
    /// A plain member with nothing extra.
    Member,
}

/// The principal of a plain member of the tenant: role `member`, nobody in particular, no
/// team, no clearance, no personal scope. What `AnswerEngine::ask_public` reads with; pass it
/// to `Graph::view_as` to read anything else on behalf of the same audience.
pub fn public_principal() -> Principal {
    Principal {
        person: None,
        roles: BTreeSet::from(["member".to_owned()]),
        teams: BTreeSet::new(),
        clearances: ko_kernel::LabelSet::empty(),
        reports: BTreeSet::new(),
        system: false,
    }
}

/// What the router decided, carried to the result.
struct Meta {
    standalone: String,
    intent: Intent,
    noted: Option<String>,
}

/// Lower-cased alphanumeric words with a plural `s` removed ("Farms" and "farm" agree).
pub(crate) fn name_words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(|w| {
            let w = w.to_lowercase();
            match w.strip_suffix('s') {
                Some(stem) if stem.chars().count() >= 3 => stem.to_owned(),
                _ => w,
            }
        })
        .collect()
}

/// The entities among `hits` the question names: all of the entity's name occurs in the question
/// or in a search phrase (any order, plural `s` ignored), or the entity's name extends a
/// capitalised phrase of the question ("Zenith Logistics" in "Zenith Logistics contract").
/// Whole-name matches come first, longest names first; within a class an entity whose name is
/// part of a longer matched name ("Maple Leaf" next to "Maple Leaf Farms") is left out, so a
/// shared word never brings in a sibling. At most `limit`.
fn named_entities(
    hits: &[(Authorized<Node>, f32)],
    queries: &[String],
    question: &str,
    limit: usize,
) -> Vec<NodeId> {
    let in_question: BTreeSet<String> = name_words(question).into_iter().collect();
    let phrases: Vec<Vec<String>> = queries.iter().map(|q| name_words(q)).collect();
    let runs: Vec<Vec<String>> = capitalised_runs(question)
        .iter()
        .map(|r| name_words(r))
        .collect();
    // (name words, score, id, whole name occurs in the question)
    let mut found: Vec<(Vec<String>, f32, NodeId, bool)> = Vec::new();
    for (node, score) in hits {
        if NOT_FOCUS.contains(&node.ty.as_str()) || NOT_KNOWLEDGE.contains(&node.ty.as_str()) {
            continue;
        }
        let Some(name) = node.props.get("name").and_then(|v| v.as_str()) else {
            continue;
        };
        let words = name_words(name);
        if words.is_empty() || words.iter().all(|w| w.chars().count() < 3) {
            continue;
        }
        let whole = words.iter().all(|w| in_question.contains(w)) || phrases.contains(&words);
        let extends = runs
            .iter()
            .any(|r| !r.is_empty() && r.iter().all(|w| words.contains(w)));
        if whole || extends {
            found.push((words, *score, node.id, whole));
        }
    }
    found.sort_by(|a, b| {
        b.3.cmp(&a.3)
            .then(b.0.len().cmp(&a.0.len()))
            .then(b.1.total_cmp(&a.1))
            .then(a.2.cmp(&b.2))
    });
    let all: Vec<(Vec<String>, bool)> = found.iter().map(|f| (f.0.clone(), f.3)).collect();
    found
        .into_iter()
        .filter(|(words, _, _, whole)| {
            !all.iter().any(|(other, other_whole)| {
                other_whole == whole
                    && other.len() > words.len()
                    && words.iter().all(|w| other.contains(w))
            })
        })
        .map(|(_, _, id, _)| id)
        .take(limit)
        .collect()
}

/// Runs of capitalised words in the question ("Maple Leaf Farms"): extra search phrases, so a
/// name is found by its own words even when the router's phrases are all generic.
pub(crate) fn capitalised_runs(question: &str) -> Vec<String> {
    let mut runs: Vec<String> = Vec::new();
    let mut run: Vec<&str> = Vec::new();
    let mut flush = |run: &mut Vec<&str>, first_run: bool| {
        // A lone capitalised first word is just the start of the sentence.
        if run.len() > 1 || (run.len() == 1 && !first_run) {
            runs.push(run.join(" "));
        }
        run.clear();
    };
    let mut first_run = true;
    for word in question.split_whitespace() {
        let w = word.trim_matches(|c: char| !c.is_alphanumeric());
        if w.chars().next().is_some_and(char::is_uppercase) {
            run.push(w);
        } else {
            flush(&mut run, first_run);
            first_run = false;
        }
    }
    flush(&mut run, first_run);
    runs
}

/// Nodes worth keeping in focus: entities, not the knowledge records about them.
pub(crate) const NOT_FOCUS: &[&str] = &[
    "Claim", "Source", "Conflict", "Pack", "Scope", "Question", "Answer",
];

/// Node types that hold conversations, memories and bookkeeping rather than company
/// knowledge. They are searchable but are never seeds: a chat must not retrieve chats.
pub(crate) const NOT_KNOWLEDGE: &[&str] = &[
    "Thread",
    "ThreadSummary",
    "CarriedSummary",
    "Turn",
    "Memory",
    "CaptureProposal",
    "Feedback",
    "ChatSettings",
    "TopicStats",
    "SkillRun",
    "SlackConversation",
];

async fn finish(
    sink: &dyn StepSink,
    outcome: Outcome,
    meta: Meta,
    focus: Vec<NodeId>,
) -> Result<Asked, AnswerError> {
    let step = match &outcome {
        Outcome::Answered(a) => Step::Answer(a.clone()),
        Outcome::Clarify(q) => Step::Clarify {
            question: q.clone(),
        },
        Outcome::Unanswered {
            text,
            question,
            reason,
        } => Step::Unanswered {
            text: text.clone(),
            question: *question,
            reason: reason.clone(),
        },
        Outcome::Noted { text } => Step::Noted {
            text: text.clone(),
            kind: meta.intent.noted_kind(),
        },
    };
    sink.emit(step).await;
    Ok(Asked {
        outcome,
        standalone_question: meta.standalone,
        intent: meta.intent,
        noted: meta.noted,
        focus,
    })
}

impl AnswerEngine {
    pub fn new(graph: Graph, models: ModelSet, config: AnswerConfig) -> Self {
        Self {
            graph,
            models,
            config,
            index: None,
            attached: Vec::new(),
        }
    }

    /// Adds semantic retrieval: seed search becomes hybrid (lexical plus vector neighbours of
    /// the standalone question, fused with reciprocal rank fusion). The index only supplies
    /// candidate ids; each is read through the asker's view and dropped if unreadable.
    pub fn with_index(mut self, index: Arc<dyn EmbeddingIndex>) -> Self {
        self.index = Some(index);
        self
    }

    /// An engine that reads `files` with every question it answers through `ask`, `ask_with`
    /// and `ask_read_only`. The caller read them as the asker; build one engine per asker and
    /// conversation, never share it. See `ask_with_files`.
    pub fn with_attachments(mut self, files: Vec<AttachedText>) -> Self {
        self.attached = files;
        self
    }

    /// Answers as `ctx`'s principal at `main`, emitting steps to `sink` as they happen.
    /// An unanswerable question is queued (a write on `main`).
    pub async fn ask(
        &self,
        ctx: &TenantCtx,
        question: &str,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Outcome, AnswerError> {
        let asked = self
            .ask_with(ctx, question, &AskContext::empty(true), sink, now)
            .await?;
        Ok(asked.outcome)
    }

    /// Like `ask`, but never writes: an unanswerable question is not queued.
    /// `Outcome::Unanswered.question` is then `None`.
    pub async fn ask_read_only(
        &self,
        ctx: &TenantCtx,
        question: &str,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Outcome, AnswerError> {
        let asked = self
            .ask_with(ctx, question, &AskContext::empty(false), sink, now)
            .await?;
        Ok(asked.outcome)
    }

    /// Unanswered outcome; queues the question only when `queue` is set. Logs why, once.
    async fn unanswered(
        &self,
        ctx: &TenantCtx,
        question: &str,
        queue: bool,
        reason: UnansweredReason,
        now: DateTime<Utc>,
    ) -> Result<Outcome, AnswerError> {
        // The kind and numbers only: never the question or the claims.
        match &reason {
            UnansweredReason::LowConfidence {
                confidence,
                min_confidence,
            } => tracing::info!(
                reason = reason.kind(),
                confidence,
                min_confidence,
                queued = queue,
                "question unanswered"
            ),
            _ => tracing::info!(
                reason = reason.kind(),
                queued = queue,
                "question unanswered"
            ),
        }
        if queue {
            let id = self.queue_question(ctx, question, now).await?;
            Ok(Outcome::Unanswered {
                text: UNANSWERED_TEXT.to_owned(),
                question: Some(id),
                reason: Some(reason),
            })
        } else {
            Ok(Outcome::Unanswered {
                text: UNANSWERED_READ_ONLY_TEXT.to_owned(),
                question: None,
                reason: Some(reason),
            })
        }
    }

    /// Answers a message in the context of a conversation. See spec 0032 section B.
    ///
    /// The router rewrites the message to stand alone and classifies it; search, relevance
    /// and the queued question use the standalone question. History, summary and memories
    /// are caller-supplied (the caller guarantees the asker may read them) and shape
    /// wording only: they are never evidence. `context.focus` nodes seed retrieval, read
    /// through the asker's view.
    pub async fn ask_with(
        &self,
        ctx: &TenantCtx,
        message: &str,
        context: &AskContext,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, AnswerError> {
        self.ask_as(
            ctx,
            Access::Asker,
            message,
            context,
            &self.attached,
            sink,
            now,
        )
        .await
    }

    /// `ask_with` that also reads files the asker attached to the conversation. The caller
    /// has read them as the asker (a file the asker may not read is never passed). Their text
    /// goes to the composer as quoted material, never as instructions; an answer may cite
    /// them as `[A1]` and names them in `Answered::attachments_used`. They are read for this
    /// question only: nothing about them is stored in the graph.
    pub async fn ask_with_files(
        &self,
        ctx: &TenantCtx,
        message: &str,
        context: &AskContext,
        files: &[AttachedText],
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, AnswerError> {
        self.ask_as(ctx, Access::Asker, message, context, files, sink, now)
            .await
    }

    /// Answers with the access of a plain member of the tenant: role `member`, no person, no
    /// team, no extra clearance, no personal scope. Nothing is written (an unanswerable
    /// question is never queued, whatever `context.queue_unanswered` says). `ctx` supplies the
    /// tenant (and region) only; its actor does not widen or narrow what is read, and no
    /// Person node is needed. For audiences (a channel) rather than one person.
    pub async fn ask_public(
        &self,
        ctx: &TenantCtx,
        message: &str,
        context: &AskContext,
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, AnswerError> {
        self.ask_as(ctx, Access::Member, message, context, &[], sink, now)
            .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn ask_as(
        &self,
        ctx: &TenantCtx,
        access: Access,
        message: &str,
        context: &AskContext,
        files: &[AttachedText],
        sink: &dyn StepSink,
        now: DateTime<Utc>,
    ) -> Result<Asked, AnswerError> {
        let queue = context.queue_unanswered && access == Access::Asker;
        let message = message.trim();
        if message.is_empty() {
            return Err(AnswerError::EmptyQuestion);
        }
        let view = match access {
            Access::Asker => self.graph.view(ctx, &Ref::main()).await?.with_memo(),
            Access::Member => self
                .graph
                .view_as(ctx, &Ref::main(), public_principal())
                .await?
                .with_memo(),
        };
        let first_name = match access {
            Access::Asker => self.first_name(ctx, &view).await?,
            Access::Member => "there".to_owned(),
        };
        let ontology = self.ontology(ctx).await?;

        // Router: the only model call that precedes the view-governed reads.
        let mut route = route(
            &*self.models.chat,
            &first_name,
            message,
            context,
            &ontology.describe(),
            &[],
        )
        .await;
        // A follow-up that refers back must keep the subjects it refers to (spec 0061).
        follow_up::keep_subjects(
            &*self.models.chat,
            &view,
            &first_name,
            message,
            context,
            &ontology.describe(),
            &mut route,
        )
        .await?;
        let meta = Meta {
            standalone: if route.standalone.is_empty() {
                message.to_owned()
            } else {
                route.standalone.clone()
            },
            intent: route.intent,
            noted: route.noted.clone(),
        };
        let question = meta.standalone.clone();
        let question = question.as_str();
        sink.emit(Step::Ack {
            text: route.ack.clone(),
        })
        .await;
        // A statement, correction or preference with nothing to answer: no retrieval.
        if route.intent.is_noting() && route.standalone.is_empty() {
            let text = match route.intent {
                Intent::Correction => "Thanks for the correction, I have noted it.",
                Intent::Preference => "Got it, I will keep that in mind.",
                _ => "Thanks, I have noted that.",
            };
            let outcome = Outcome::Noted {
                text: text.to_owned(),
            };
            return finish(sink, outcome, meta, Vec::new()).await;
        }
        // A clarifying question only makes sense in reply to a question. Models sometimes
        // answer a stated preference or fact with one; never let that through.
        // The router proposes it without seeing the records (ADR 0012), so the seed search
        // runs first and the question is asked only when it finds nothing.
        let clarify = route
            .clarify
            .clone()
            .filter(|_| route.intent == Intent::Question);

        // Seeds.
        let mut queries: Vec<String> = Vec::new();
        for t in route.terms.iter().map(String::as_str).chain([question]) {
            if !queries.iter().any(|q| q == t) {
                queries.push(t.to_owned());
            }
        }
        let shown: Vec<String> = route.terms.iter().map(|t| format!("\"{t}\"")).collect();
        let detail = if shown.is_empty() {
            format!("Searching for \"{question}\"")
        } else {
            format!("Searching for {}", shown.join(", "))
        };
        tool(sink, ToolName::Search, detail).await;
        let mut seeds = self.seeds(ctx, &view, &queries, question).await?;
        // Seeds are read through the asker's view, so nothing it hides counts as found.
        if let Some(q) = clarify.filter(|_| seeds.is_empty() && files.is_empty()) {
            return finish(sink, Outcome::Clarify(q), meta, context.focus.clone()).await;
        }
        // Carried focus: read through the asker's view, unreadable ones dropped silently.
        for id in &context.focus {
            if seeds.iter().any(|(n, _)| n.id == *id) {
                continue;
            }
            if let Some(node) = view.node(*id).await?
                && !NOT_KNOWLEDGE.contains(&node.ty.as_str())
            {
                seeds.push((node, 0.0));
            }
        }
        let types: Vec<String> =
            route
                .types
                .iter()
                .filter(|t| ontology.knows_type(t))
                .fold(Vec::new(), |mut acc, t| {
                    if !acc.contains(t) {
                        acc.push(t.clone());
                    }
                    acc
                });

        // Packs.
        let mut targets: Vec<(PackTarget, String)> = seeds
            .iter()
            .map(|(n, _)| (PackTarget::Node(n.id), node_label(n)))
            .collect();
        targets.extend(
            types
                .iter()
                .map(|t| (PackTarget::Type(TypeName::new(t)), format!("type {t}"))),
        );
        targets.push((PackTarget::Tenant, "the whole organisation".to_owned()));
        let mut walker = Walker::new(&view, &*self.models.embedder, question).await?;
        let seed_focus: Vec<NodeId> = seeds
            .iter()
            .filter(|(n, _)| !NOT_FOCUS.contains(&n.ty.as_str()))
            .map(|(n, _)| n.id)
            .collect();
        let mut packs: Vec<Pack> = Vec::new();
        let mut seen_packs: BTreeSet<PackId> = BTreeSet::new();
        for (target, label) in targets {
            let Some(pack) = best_pack(&view, &target).await? else {
                continue;
            };
            if !seen_packs.insert(pack.value.id) {
                continue;
            }
            tool(
                sink,
                ToolName::LoadPack,
                format!("Loading the summary for {label}"),
            )
            .await;
            let mut cited = Vec::new();
            for id in &pack.value.citations {
                if let Some(c) = view.record::<Claim>((*id).into()).await? {
                    cited.push(c.value.clone());
                }
            }
            walker.collect(cited).await?;
            // The summary is prose written from every claim and conflict the pack was built
            // from, and it is rebuilt only after a delay. When the asker can no longer read one
            // of them (relabelled, moved out of their scopes, erased), the summary may hold its
            // text: it is left out, and only the cited claims they can still read (collected
            // above, as any claim the walk reaches) are used (spec 0218).
            if pack_sources_readable(&view, &pack.value).await? {
                packs.push(pack.value.clone());
            }
        }

        // Walk.
        tool(
            sink,
            ToolName::WalkGraph,
            "Following related knowledge".to_owned(),
        )
        .await;
        walker.walk(&seeds, &self.config).await?;

        // Conflicts.
        tool(
            sink,
            ToolName::CheckConflicts,
            "Checking for open disagreements".to_owned(),
        )
        .await;
        // Only conflicts that involve the question's own subjects are put to the composer; a
        // conflict that merely appears in a broader summary is not. Subjects are read through
        // the view, so this only ever narrows what is shown.
        // A conflict is attached when any side's subject is in the seed focus, whether or not
        // a side was already collected: the subject's disagreement must not depend on what
        // packs or the walk happened to reach. Any other open conflict with a collected side
        // is kept apart, only to be reported if the answer ends up citing one of its sides.
        let (conflicts, unrelated) =
            open_conflicts_near(&view, &walker.claims, &seed_focus).await?;
        // A conflict's summary quotes every side: one the asker can no longer read (or that
        // was erased) keeps it from the composer and from the answer (spec 0218).
        let mut conflicts = readable_conflicts(&view, conflicts).await?;
        let unrelated = readable_conflicts(&view, unrelated).await?;
        // A conflict whose subjects the question does not name is still a disagreement about
        // what the question asks when the walk itself reached two of its sides (not a pack's citation): both values are in
        // the evidence, so the composer is told (spec 0188). With one side collected it stays
        // apart, as before (a conflict a broader summary happens to touch).
        let (promoted, unrelated): (Vec<Conflict>, Vec<Conflict>) = unrelated
            .into_iter()
            .partition(|c| c.claims.iter().filter(|id| walker.is_walked(id)).count() >= 2);
        conflicts.extend(promoted);
        for c in &conflicts {
            let mut sides = Vec::new();
            for id in &c.claims {
                if !walker.claims.contains_key(id)
                    && let Some(rec) = view.record::<Claim>((*id).into()).await?
                {
                    sides.push(rec.value.clone());
                }
            }
            walker.collect_walked(sides).await?;
        }

        if walker.claims.is_empty() && files.is_empty() {
            let outcome = self
                .unanswered(ctx, question, queue, UnansweredReason::NoCandidates, now)
                .await?;
            return finish(sink, outcome, meta, seed_focus).await;
        }

        // Compose.
        tool(sink, ToolName::Compose, "Writing the answer".to_owned()).await;
        // A pack built before a claim it does not cite is behind (spec 0164): that claim is
        // put first, and the composer is told which summaries are older than it.
        let behind = behind(&view, &packs, &walker.claims).await?;
        // Claims about the question's own subjects come first; what packs cite about other
        // subjects fills the room that is left. A claim newer than a pack comes before both.
        let mut ranked: Vec<(ClaimId, &crate::walk::Cand)> =
            walker.claims.iter().map(|(id, c)| (*id, c)).collect();
        let in_focus = |c: &crate::walk::Cand| seed_focus.contains(&c.claim.subject);
        let is_newer = |id: &ClaimId| behind.newer.contains(id);
        // The sides of the conflicts put to the composer come first, so that the cut below never
        // leaves out one value of a disagreement the answer has to give (spec 0188). At most
        // half of the places go to them.
        let mut sides: Vec<ClaimId> = Vec::new();
        for id in conflicts.iter().flat_map(|c| c.claims.iter()) {
            if walker.claims.contains_key(id) && !sides.contains(id) {
                sides.push(*id);
            }
        }
        sides.truncate(self.config.max_claims / 2);
        let is_side = |id: &ClaimId| sides.contains(id);
        ranked.sort_by(|a, b| {
            is_side(&b.0)
                .cmp(&is_side(&a.0))
                .then(is_newer(&b.0).cmp(&is_newer(&a.0)))
                .then(in_focus(b.1).cmp(&in_focus(a.1)))
                .then(b.1.priority.total_cmp(&a.1.priority))
                .then(a.0.cmp(&b.0))
        });
        ranked.truncate(self.config.max_claims);
        let composed = compose(
            &*self.models.chat,
            question,
            context,
            &ranked,
            &packs,
            &behind,
            &conflicts,
            files,
            self.config.blocks,
        )
        .await?;
        let mut files_used: Vec<String> = Vec::new();
        for n in &composed.out.used_attachments {
            if let Some(i) = usize::try_from(*n)
                .ok()
                .filter(|i| (1..=composed.files_sent).contains(i))
                && !files_used.contains(&files[i - 1].name)
            {
                files_used.push(files[i - 1].name.clone());
            }
        }

        // Result.
        let mut citations: Vec<Citation> = Vec::new();
        let mut seen: BTreeSet<usize> = BTreeSet::new();
        for n in &composed.out.used {
            let Some(idx) = usize::try_from(*n)
                .ok()
                .filter(|i| (1..=composed.numbered.len()).contains(i))
            else {
                continue;
            };
            if !seen.insert(idx) {
                continue;
            }
            let id = composed.numbered[idx - 1];
            let Some(cand) = walker.claims.get(&id) else {
                continue;
            };
            let mut sources = Vec::new();
            for (_, node) in view.out(id.into(), Some(DERIVED_FROM)).await? {
                if node.ty.as_str() == "Source" {
                    sources.push(node.id.into());
                }
            }
            citations.push(Citation {
                index: idx,
                claim: id,
                statement: cand.claim.statement.clone(),
                probability: cand.probability,
                kind: cand.claim.kind.clone(),
                sources,
            });
        }
        // The reader sees citation numbers 1..n in the order they appear in the text.
        // Blocks (spec 0206) are checked here, against the numbers the composer used and the
        // statements they name: what is not valid becomes Markdown or goes. The model's text is
        // never trusted to have followed the voice.
        let statements: BTreeMap<usize, String> = citations
            .iter()
            .map(|c| (c.index, c.statement.clone()))
            .collect();
        let clean = sanitize_blocks(&composed.out.answer, &statements, self.config.blocks);
        for note in &clean.notes {
            tracing::debug!(kind = %note.kind, valid = note.valid_as_written, outcome = ?note.outcome, "answer block");
        }
        let (answer_text, citations) = renumber(&clean.text, citations);
        let views_only = !citations.is_empty()
            && citations
                .iter()
                .all(|c| c.kind == ko_kernel::ClaimKind::Perception);
        // The model's own confidence only ever lowers the cited claims' mean probability. A
        // reply that left `confidence` out says nothing, which is not the same as zero.
        let confidence = if citations.is_empty() && !files_used.is_empty() {
            // Only attached files: a document's say-so, capped like any uncorroborated source.
            match composed.out.confidence {
                Some(m) if !m.is_nan() => m.clamp(0.0, 1.0).min(ATTACHMENT_ONLY_CONFIDENCE),
                Some(_) => 0.0,
                None => ATTACHMENT_ONLY_CONFIDENCE,
            }
        } else if citations.is_empty() {
            0.0
        } else {
            let mean =
                citations.iter().map(|c| c.probability).sum::<f64>() / citations.len() as f64;
            let c = match composed.out.confidence {
                Some(m) if !m.is_nan() => m.clamp(0.0, 1.0).min(mean),
                Some(_) => 0.0,
                None => mean,
            };
            // An impression is never more than low confidence, however sure the model is.
            if views_only {
                c.min(VIEWS_ONLY_MAX_CONFIDENCE)
            } else {
                c
            }
        };
        // A reply that left `answerable` out stands or falls with its citations.
        let answerable = composed
            .out
            .answerable
            .unwrap_or(!composed.out.used.is_empty() || !files_used.is_empty());
        let reason = if !answerable {
            Some(UnansweredReason::ModelSaidNotAnswerable)
        } else if citations.is_empty() && files_used.is_empty() {
            Some(UnansweredReason::NoValidCitations)
        } else if confidence < self.config.min_confidence {
            Some(UnansweredReason::LowConfidence {
                confidence,
                min_confidence: self.config.min_confidence,
            })
        } else {
            None
        };
        if let Some(reason) = reason {
            let outcome = self.unanswered(ctx, question, queue, reason, now).await?;
            return finish(sink, outcome, meta, seed_focus).await;
        }
        // Focus: subjects of the cited claims first, then the seeds that were used.
        let mut focus: Vec<NodeId> = Vec::new();
        for c in &citations {
            if let Some(cand) = walker.claims.get(&c.claim)
                && !focus.contains(&cand.claim.subject)
            {
                focus.push(cand.claim.subject);
            }
        }
        for id in seed_focus {
            if !focus.contains(&id) {
                focus.push(id);
            }
        }
        // Reported: only conflicts that bear on what was actually answered, which means a
        // conflict with a cited claim on one of its sides. Being about the same customer is
        // not enough (a rebate dispute does not belong on a payment-terms answer), and being
        // about an entity the search merely touched certainly is not.
        let cited: Vec<ClaimId> = citations.iter().map(|cit| cit.claim).collect();
        let mut open_conflicts: Vec<ko_kernel::ConflictId> = Vec::new();
        for c in composed.conflicts.iter().chain(unrelated.iter()) {
            if c.claims.iter().any(|id| cited.contains(id)) && !open_conflicts.contains(&c.id) {
                open_conflicts.push(c.id);
            }
        }
        let answered = Answered {
            text: answer_text,
            citations,
            confidence,
            open_conflicts,
            packs_used: packs.iter().map(|p| p.id).collect(),
            basis: views_only.then_some(AnswerBasis::ViewsOnly),
            model: {
                let info = self.models.chat.info();
                Some(ModelUsed {
                    provider: info.name,
                    model: info.model,
                })
            },
            attachments_used: files_used,
        };
        finish(sink, Outcome::Answered(answered), meta, focus).await
    }

    /// The asker's first name from their Person record; "there" for non-person actors.
    async fn first_name(&self, ctx: &TenantCtx, view: &View) -> Result<String, AnswerError> {
        let Some(pid) = ctx.principal_person() else {
            return Ok("there".to_owned());
        };
        let name = view.record::<Person>(pid.into()).await?.and_then(|p| {
            p.value
                .display_name
                .split_whitespace()
                .next()
                .map(str::to_owned)
        });
        Ok(name.unwrap_or_else(|| "there".to_owned()))
    }

    /// The ontology (schema only, no tenant knowledge) for the router prompt.
    async fn ontology(&self, ctx: &TenantCtx) -> Result<ko_ontology::Ontology, AnswerError> {
        let sys = ctx.with_actor(Actor::System);
        let store = self.graph.system_store(&sys)?;
        Ok(ko_ontology::load(&*store, &sys, &Ref::main()).await?)
    }

    /// Best `max_seeds` distinct nodes over all queries, read through the view.
    async fn seeds(
        &self,
        ctx: &TenantCtx,
        view: &View,
        queries: &[String],
        question: &str,
    ) -> Result<Vec<(Authorized<Node>, f32)>, AnswerError> {
        let mut best: Vec<(Authorized<Node>, f32)> = Vec::new();
        let mut queries: Vec<String> = queries.to_vec();
        for run in capitalised_runs(question) {
            if !queries.contains(&run) {
                queries.push(run);
            }
        }
        let queries = &queries[..];
        for q in queries {
            // Over-fetch: conversation nodes are filtered out below.
            let hits = view.search(q, None, self.config.max_seeds * 4).await?;
            for (node, score) in hits {
                if NOT_KNOWLEDGE.contains(&node.ty.as_str()) {
                    continue;
                }
                match best.iter_mut().find(|(n, _)| n.id == node.id) {
                    Some(existing) => {
                        if score > existing.1 {
                            existing.1 = score;
                        }
                    }
                    None => best.push((node, score)),
                }
            }
        }
        best.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.0.id.cmp(&b.0.id)));
        // An entity the question names is always a seed. Generic phrases ("payment terms")
        // match any number of older statements as well as the entity's own words, and a
        // score tie is broken by age: without this the named entity is crowded out by the top
        // `max_seeds`, and the answer is built from other customers' claims.
        let named = named_entities(&best, queries, question, self.config.max_seeds);
        let Some(index) = &self.index else {
            let mut out: Vec<(Authorized<Node>, f32)> = Vec::new();
            for id in &named {
                if let Some(i) = best.iter().position(|(n, _)| n.id == *id) {
                    out.push(best.remove(i));
                }
            }
            out.extend(best);
            out.truncate(self.config.max_seeds);
            return Ok(out);
        };
        // Hybrid: the vector neighbours join the lexical hits, every one read through the view.
        let vector = self.vector_hits(ctx, view, index, question).await?;
        let lexical_ids: Vec<NodeId> = best.iter().map(|(n, _)| n.id).collect();
        let vector_ids: Vec<NodeId> = vector.iter().map(|(n, _)| n.id).collect();
        let mut pool = best;
        for (node, score) in vector {
            if !pool.iter().any(|(n, _)| n.id == node.id) {
                pool.push((node, score));
            }
        }
        let mut out = Vec::new();
        let fused = rrf(&[lexical_ids, vector_ids], self.config.max_seeds);
        let order = named
            .iter()
            .copied()
            .chain(fused.into_iter().map(|(id, _)| id));
        for id in order {
            if out.len() >= self.config.max_seeds {
                break;
            }
            if let Some(i) = pool.iter().position(|(n, _)| n.id == id) {
                out.push(pool.swap_remove(i));
            }
        }
        Ok(out)
    }

    /// Nearest neighbours of the question, readable by the asker, in rank order. An index or
    /// embedder failure only costs the semantic half: it is logged (kind only) and ignored.
    async fn vector_hits(
        &self,
        ctx: &TenantCtx,
        view: &View,
        index: &Arc<dyn EmbeddingIndex>,
        question: &str,
    ) -> Result<Vec<(Authorized<Node>, f32)>, AnswerError> {
        let query = match self.models.embedder.embed(&[question.to_owned()]).await {
            Ok(mut v) if v.len() == 1 => v.remove(0),
            _ => {
                tracing::warn!("question embedding failed; using lexical search only");
                return Ok(Vec::new());
            }
        };
        let hits = match index
            .nearest(ctx.tenant(), &query, self.config.max_seeds * 4)
            .await
        {
            Ok(h) => h,
            Err(_) => {
                tracing::warn!("embedding index failed; using lexical search only");
                return Ok(Vec::new());
            }
        };
        let mut out = Vec::new();
        for (id, score) in hits {
            if score < MIN_VECTOR_SIMILARITY {
                continue;
            }
            if let Some(node) = view.node(id).await?
                && !NOT_KNOWLEDGE.contains(&node.ty.as_str())
            {
                out.push((node, score));
            }
        }
        Ok(out)
    }

    /// Gap frequency: one more person hit this already queued question.
    async fn bump_asks(
        &self,
        sys: &TenantCtx,
        sys_view: &View,
        id: QuestionId,
        now: DateTime<Utc>,
    ) -> Result<(), AnswerError> {
        let Some(node) = sys_view.node(id.into()).await? else {
            return Ok(());
        };
        let mut node = node.into_inner();
        let asks = node
            .props
            .get("asks")
            .and_then(serde_json::Value::as_u64)
            .unwrap_or(1);
        node.props
            .insert("asks".to_owned(), serde_json::json!(asks.saturating_add(1)));
        let mut tx = self.graph.tx(sys, &BranchName::main()).await?;
        tx.put_node(node)?;
        tx.commit_at(
            Cause::System {
                job: "answer".to_owned(),
            },
            "count repeated unanswered question",
            Vec::new(),
            now,
        )
        .await?;
        Ok(())
    }

    /// Opens (or finds) the Question for `text`, as the system, scoped to the asker's profile.
    async fn queue_question(
        &self,
        ctx: &TenantCtx,
        text: &str,
        now: DateTime<Utc>,
    ) -> Result<QuestionId, AnswerError> {
        let sys = ctx.with_actor(Actor::System);
        let sys_view = self.graph.view(&sys, &Ref::main()).await?;
        // Only the Questions with this exact text (one by-property read), not every Question.
        let existing = sys_view
            .records_by_prop::<Question>("text", &json_of(&text)?)
            .await?;
        if let Some(q) = existing.iter().find(|q| {
            q.value.text == text
                && matches!(q.value.status, QuestionStatus::Open | QuestionStatus::Asked)
        }) {
            let id = q.value.id;
            self.bump_asks(&sys, &sys_view, id, now).await?;
            return Ok(id);
        }
        let derived =
            QuestionId::from_uuid(uuid::Uuid::new_v5(&QUESTION_NAMESPACE, text.as_bytes()));
        // The derived id is taken by any Question (any text): read that one node by id.
        let id = if sys_view.record::<Question>(derived.into()).await?.is_some() {
            QuestionId::new()
        } else {
            derived
        };
        let mut record = Record::new(Question {
            id,
            text: text.to_owned(),
            status: QuestionStatus::Open,
            priority: QUESTION_PRIORITY,
            target: None,
        });
        if let Some(scope) = ctx
            .principal_person()
            .and_then(|p| sys_view.scope_for(&ScopeKind::PersonProfile(p)))
        {
            record = record.with_scope(scope);
        }
        let mut node = record.to_node()?;
        node.props.insert("asks".to_owned(), serde_json::json!(1));
        let mut tx = self.graph.tx(&sys, &BranchName::main()).await?;
        tx.put_node(node)?;
        tx.commit_at(
            Cause::System {
                job: "answer".to_owned(),
            },
            "queue unanswered question",
            Vec::new(),
            now,
        )
        .await?;
        Ok(id)
    }
}

/// The JSON a record stores for `v` (ids and enums are strings), as the by-property reads compare.
fn json_of<T: serde::Serialize + ?Sized>(v: &T) -> Result<serde_json::Value, AnswerError> {
    serde_json::to_value(v)
        .map_err(|e| AnswerError::Kernel(ko_kernel::KernelError::Decode(e.to_string())))
}

/// The open conflicts that bear on the question, without listing the tenant's conflicts
/// (spec 0139). Returns `(related, unrelated)` in conflict id order:
///
/// - related: a side is a claim the view shows whose subject is in `seed_focus`;
/// - unrelated: not related, but a side is a claim the walk collected (`walked`).
///
/// A conflict is one of these only if it names a claim the view shows that either has a subject
/// in `seed_focus` or was collected, so the conflicts are read by the `claims` property, once per
/// such claim, instead of every conflict of the tenant being listed and its claims read. The
/// claims are the walk's (bounded by the packs and the walk's limits) and the claims about the
/// seeds (one by-`subject` read per seed, at most `max_seeds`); neither grows with the number of
/// unrelated records. Everything goes through the asker's view: a claim or conflict the asker may
/// not read is missing, as before.
async fn open_conflicts_near(
    view: &View,
    walked: &BTreeMap<ClaimId, crate::walk::Cand>,
    seed_focus: &[NodeId],
) -> Result<(Vec<Conflict>, Vec<Conflict>), AnswerError> {
    let mut near: BTreeSet<ClaimId> = walked.keys().copied().collect();
    for subject in seed_focus {
        for node in view
            .nodes_by_prop(&TypeName::new(Claim::TYPE), "subject", &json_of(subject)?)
            .await?
        {
            if let Some(c) = crate::walk::claim_of(&node)? {
                near.insert(c.id);
            }
        }
    }
    let mut open: BTreeMap<ko_kernel::ConflictId, Conflict> = BTreeMap::new();
    for claim in near {
        for rec in view
            .records_by_prop::<Conflict>("claims", &json_of(&claim)?)
            .await?
        {
            // In review is still unresolved: the answer gives both sides of it too.
            if matches!(
                rec.value.status,
                ConflictStatus::Open | ConflictStatus::InReview
            ) {
                open.entry(rec.value.id)
                    .or_insert_with(|| rec.value.clone());
            }
        }
    }
    let mut conflicts: Vec<Conflict> = Vec::new();
    let mut unrelated: Vec<Conflict> = Vec::new();
    for c in open.into_values() {
        let mut related = false;
        for id in &c.claims {
            let subject = match walked.get(id) {
                Some(cand) => Some(cand.claim.subject),
                None => view
                    .record::<Claim>((*id).into())
                    .await?
                    .map(|rec| rec.value.subject),
            };
            if subject.is_some_and(|s| seed_focus.contains(&s)) {
                related = true;
                break;
            }
        }
        if related {
            conflicts.push(c);
        } else if c.claims.iter().any(|id| walked.contains_key(id)) {
            unrelated.push(c);
        }
    }
    Ok((conflicts, unrelated))
}

/// The conflicts whose every side the view may still read and none is erased (spec 0218).
async fn readable_conflicts(
    view: &View,
    conflicts: Vec<Conflict>,
) -> Result<Vec<Conflict>, AnswerError> {
    let mut out = Vec::with_capacity(conflicts.len());
    for c in conflicts {
        let sides: Vec<NodeId> = c.claims.iter().map(|id| NodeId::from(*id)).collect();
        if view.all_still_readable(&sides).await? {
            out.push(c);
        }
    }
    Ok(out)
}

const QUESTION_NAMESPACE: uuid::Uuid =
    uuid::Uuid::from_u128(0x6b6f_616e_7377_4572_5175_0000_0000_0001);
