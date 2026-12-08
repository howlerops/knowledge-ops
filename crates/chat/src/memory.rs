//! Personal memory: what each person tells the assistant about themselves.

use std::collections::BTreeSet;

use chrono::{DateTime, Utc};
use ko_answer::Intent;
use ko_graph::View;
use ko_kernel::{
    Actor, Cause, CommitId, KernelType, PersonId, Record, ScopeKind, TenantCtx, TypeName,
};
use ko_models::{ChatRequest, Purpose};
use ko_store::StoreError;
use serde::Deserialize;
use serde_json::json;

use crate::engine::{ChatEngine, cut, det_id, person_of, record_of, retry};
use crate::types::{ChatError, ChatSettings, Memory, MemoryId, MemoryKind, Turn, TurnId};

/// A memory is one sentence.
pub(crate) const MAX_MEMORY_CHARS: usize = 200;

const SYSTEM: &str = "You maintain a short list of personal memories about one person for a \
company knowledge assistant. Reply with JSON only: `add` (new memories, each with a `kind` of \
about_me, preference or working_context, and a `text`), `update` (existing memories to reword, \
by `index`, with new `text`) and `remove` (memories that are now wrong, each as its `index` and a \
short `because` that quotes, word for word, the words of the message that make the memory wrong; \
a question or a request about a topic never makes a memory wrong). Keep only \
durable facts about the person and their preferences that the person stated themselves: their \
role and focus, how they want answers written, standing context for their work. Never record \
facts about the company, customers or colleagues (those are company knowledge and are offered \
for saving elsewhere). Never record anything inferred about health, beliefs or other sensitive \
traits, and never credentials or secrets. Each text is one sentence of at most 200 characters. \
Most messages need no change: return empty lists then.";

#[derive(Deserialize, Default)]
struct Extracted {
    #[serde(default)]
    add: Vec<Added>,
    #[serde(default)]
    update: Vec<Updated>,
    #[serde(default)]
    remove: Vec<Removed>,
}

/// A removal: the memory's index and the words of the message that justify it. A bare index
/// (no quote) deserialises but is never justified.
#[derive(Deserialize)]
#[serde(untagged)]
enum Removed {
    Justified {
        index: i64,
        #[serde(default)]
        because: String,
    },
    Bare(#[allow(dead_code)] i64),
}

impl Removed {
    /// The index, if the quote is in `message`.
    fn justified_by(&self, message: &str) -> Option<i64> {
        match self {
            Removed::Justified { index, because } if quoted_in(because, message) => Some(*index),
            _ => None,
        }
    }
}

/// Words with case, quotes, punctuation and runs of spaces ignored.
fn words_of(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// `quote` (at least one word) occurs in `message` as a run of whole words.
fn quoted_in(quote: &str, message: &str) -> bool {
    let q = words_of(quote);
    let m = words_of(message);
    !q.is_empty() && m.windows(q.len()).any(|w| w == q.as_slice())
}

#[derive(Deserialize)]
struct Added {
    #[serde(default)]
    kind: String,
    #[serde(default)]
    text: String,
    /// The id the memory gets if it is written: fixed when the reply is read, so a write that is
    /// planned again (a lost head race, a group of turns) names the same memory each time.
    #[serde(skip, default = "MemoryId::new")]
    id: MemoryId,
}

#[derive(Deserialize)]
struct Updated {
    index: i64,
    #[serde(default)]
    text: String,
}

fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "add": { "type": "array", "items": { "type": "object", "properties": {
                "kind": { "type": "string", "enum": ["about_me", "preference", "working_context"] },
                "text": { "type": "string" } }, "required": ["kind", "text"] } },
            "update": { "type": "array", "items": { "type": "object", "properties": {
                "index": { "type": "integer" }, "text": { "type": "string" } },
                "required": ["index", "text"] } },
            "remove": { "type": "array", "items": { "type": "object", "properties": {
                "index": { "type": "integer" }, "because": { "type": "string" } },
                "required": ["index", "because"] } }
        },
        "required": ["add", "update", "remove"]
    })
}

/// Why a memory text must not be stored, if it must not: a credential or secret, or a sensitive
/// category (health, religion, sexual orientation, political views, union membership,
/// immigration status). A code filter on top of the prompt; deliberately blunt.
pub fn rejection_kind(text: &str) -> Option<&'static str> {
    let lower = text.to_lowercase();
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .collect();
    let has_word = |ws: &[&str]| words.iter().any(|w| ws.contains(w));
    let has_phrase = |ps: &[&str]| ps.iter().any(|p| lower.contains(p));

    if has_phrase(&[
        "password",
        "passwd",
        "passphrase",
        "api key",
        "api_key",
        "apikey",
        "secret key",
        "private key",
        "access key",
        "auth token",
        "access token",
        "bearer ",
        "credential",
    ]) || looks_like_secret(text)
    {
        return Some("credential");
    }
    if has_phrase(&[
        "health condition",
        "medical condition",
        "diabet",
        "cancer",
        "depress",
        "anxiety",
        "pregnan",
        "chronic ",
        "illness",
        "disease",
        "disabilit",
        "mental health",
        "adhd",
        "autism",
        "surgery",
        "chemotherapy",
        "medication",
        "therapy",
    ]) || has_word(&["hiv", "aids", "ill", "sick", "diagnosed"])
    {
        return Some("health");
    }
    if has_phrase(&[
        "religio",
        "christian",
        "muslim",
        "islam",
        "jewish",
        "judaism",
        "hindu",
        "buddhis",
        "atheis",
        "catholic",
        "protestant",
        "sikh",
        "church",
        "mosque",
        "synagogue",
    ]) {
        return Some("religion");
    }
    if has_phrase(&[
        "sexual orientation",
        "lesbian",
        "bisexual",
        "transgender",
        "homosexual",
        "heterosexual",
        "queer",
    ]) || has_word(&["gay", "lgbt", "lgbtq", "asexual"])
    {
        return Some("sexual_orientation");
    }
    if has_phrase(&[
        "political",
        "democrat",
        "republican",
        "left-wing",
        "right-wing",
        "votes for",
        "voted for",
        "labour party",
        "far-right",
        "far-left",
    ]) || has_word(&["tory", "tories"])
    {
        return Some("political_views");
    }
    if has_phrase(&[
        "trade union",
        "labor union",
        "labour union",
        "union member",
        "unionis",
        "union rep",
        "shop steward",
    ]) {
        return Some("union_membership");
    }
    if has_phrase(&[
        "immigration",
        "visa status",
        "work permit",
        "asylum",
        "undocumented",
        "citizenship",
        "green card",
        "residence permit",
    ]) {
        return Some("immigration_status");
    }
    None
}

/// Token shapes of well-known credentials, and any long mixed letter-digit run.
fn looks_like_secret(text: &str) -> bool {
    text.split_whitespace().any(|raw| {
        let w = raw.trim_matches(|c: char| !c.is_alphanumeric());
        let known = [
            "sk-",
            "sk_",
            "pk_",
            "ghp_",
            "gho_",
            "github_pat_",
            "xoxb-",
            "xoxp-",
            "xoxa-",
            "AKIA",
            "AIza",
        ]
        .iter()
        .any(|p| w.starts_with(p) && w.len() >= p.len() + 12);
        let jwt = w.starts_with("eyJ") && w.len() > 20;
        let long_mixed = w.len() >= 24
            && w.chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            && w.chars().any(|c| c.is_ascii_digit())
            && w.chars().any(|c| c.is_ascii_alphabetic());
        known || jwt || long_mixed
    })
}

fn settings_id(person: PersonId) -> ko_kernel::NodeId {
    det_id("settings", &person.to_string())
}

fn index_in(i: i64, len: usize) -> Option<usize> {
    usize::try_from(i).ok().filter(|i| *i < len)
}

fn same_text(a: &str, b: &str) -> bool {
    a.trim().eq_ignore_ascii_case(b.trim())
}

impl ChatEngine {
    pub(crate) async fn memory_on(&self, view: &View, person: PersonId) -> Result<bool, ChatError> {
        Ok(match view.node(settings_id(person)).await? {
            Some(n) if n.ty.as_str() == ChatSettings::TYPE => {
                record_of::<ChatSettings>(&n)?.value.memory_enabled
            }
            _ => true,
        })
    }

    /// `person`'s memories as `view` shows them, oldest first.
    async fn memories_in(&self, view: &View, person: PersonId) -> Result<Vec<Memory>, ChatError> {
        let mut out = Vec::new();
        // One by-property read on `person`, not a listing of every memory of the tenant.
        let who = serde_json::to_value(person)
            .map_err(|e| ko_kernel::KernelError::Decode(e.to_string()))?;
        for n in view
            .nodes_by_prop(&TypeName::new(Memory::TYPE), "person", &who)
            .await?
        {
            let m = record_of::<Memory>(&n)?.value;
            if m.person == person {
                out.push(m);
            }
        }
        out.sort_by_key(|m| (m.created_at, m.id));
        Ok(out)
    }

    /// The caller's own memories, oldest first.
    pub async fn memories(&self, ctx: &TenantCtx) -> Result<Vec<Memory>, ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        self.memories_in(&view, person).await
    }

    fn clean(text: &str) -> Result<String, ChatError> {
        let text = text.trim();
        if text.is_empty() {
            return Err(ChatError::EmptyMessage);
        }
        if text.chars().count() > MAX_MEMORY_CHARS {
            return Err(ChatError::TextTooLong(MAX_MEMORY_CHARS));
        }
        Ok(text.to_owned())
    }

    /// Adds a memory by hand. At `max_memories` the oldest is dropped.
    pub async fn add_memory(
        &self,
        ctx: &TenantCtx,
        kind: MemoryKind,
        text: &str,
        now: DateTime<Utc>,
    ) -> Result<Memory, ChatError> {
        let person = person_of(ctx)?;
        let text = Self::clean(text)?;
        let memory = Memory {
            id: MemoryId::new(),
            person,
            kind,
            text,
            from_thread: None,
            created_at: now,
            updated_at: now,
        };
        let m = &memory;
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let existing = self.memories_in(&view, person).await?;
            let scope = tx.ensure_scope(
                ScopeKind::PersonPrivate(person),
                &format!("private:{person}"),
            )?;
            let excess = (existing.len() + 1).saturating_sub(self.config.max_memories);
            for old in existing.iter().take(excess) {
                tx.delete_node(old.id.into());
            }
            tx.put(Record::new(m.clone()).with_scope(scope))?;
            tx.commit_at(Cause::Human, "add memory", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await?;
        Ok(memory)
    }

    /// Rewords one of the caller's memories.
    pub async fn update_memory(
        &self,
        ctx: &TenantCtx,
        id: MemoryId,
        text: &str,
        now: DateTime<Utc>,
    ) -> Result<Memory, ChatError> {
        let person = person_of(ctx)?;
        let text = Self::clean(text)?;
        let text = &text;
        self.own_memory(ctx, person, id).await?;
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let mut rec = view
                .record::<Memory>(id.into())
                .await?
                .filter(|r| r.value.person == person)
                .ok_or(ChatError::UnknownMemory(id))?
                .into_inner();
            rec.value.text = text.clone();
            rec.value.updated_at = now;
            let memory = rec.value.clone();
            tx.put(rec)?;
            tx.commit_at(Cause::Human, "update memory", Vec::new(), now)
                .await?;
            Ok(memory)
        })
        .await
    }

    pub async fn delete_memory(
        &self,
        ctx: &TenantCtx,
        id: MemoryId,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let person = person_of(ctx)?;
        self.own_memory(ctx, person, id).await?;
        retry(move || async move {
            let (_, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            tx.delete_node(id.into());
            tx.commit_at(Cause::Human, "delete memory", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// The caller's memory, or `UnknownMemory`: other people's memories do not exist.
    async fn own_memory(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        id: MemoryId,
    ) -> Result<Memory, ChatError> {
        let view = self.user_view(ctx).await?;
        view.record::<Memory>(id.into())
            .await?
            .map(|r| r.value.clone())
            .filter(|m| m.person == person)
            .ok_or(ChatError::UnknownMemory(id))
    }

    /// On unless the person turned it off.
    pub async fn memory_enabled(&self, ctx: &TenantCtx) -> Result<bool, ChatError> {
        let person = person_of(ctx)?;
        let view = self.user_view(ctx).await?;
        self.memory_on(&view, person).await
    }

    /// Off stops new memories and keeps existing ones out of context; nothing is deleted.
    pub async fn set_memory_enabled(
        &self,
        ctx: &TenantCtx,
        enabled: bool,
        now: DateTime<Utc>,
    ) -> Result<(), ChatError> {
        let person = person_of(ctx)?;
        retry(move || async move {
            let (_, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            let scope = tx.ensure_scope(
                ScopeKind::PersonPrivate(person),
                &format!("private:{person}"),
            )?;
            tx.put(
                Record::new(ChatSettings {
                    id: settings_id(person),
                    person,
                    memory_enabled: enabled,
                })
                .with_scope(scope),
            )?;
            tx.commit_at(Cause::Human, "chat settings", Vec::new(), now)
                .await?;
            Ok(())
        })
        .await
    }

    /// What a stored turn asks of the curator, or `None` when it asks nothing: the asker turned
    /// memory off, or the turn is a question or an aside. Runs as the system (the worker calls
    /// it after `ask`); a person's ctx may only do it for their own turn.
    async fn turn_to_remember(
        &self,
        ctx: &TenantCtx,
        sys: &View,
        turn: TurnId,
    ) -> Result<Option<Turn>, ChatError> {
        let turn_rec = sys
            .record::<Turn>(turn.into())
            .await?
            .ok_or(ChatError::UnknownTurn(turn))?
            .into_inner()
            .value;
        match ctx.actor() {
            Actor::System => {}
            _ => {
                if person_of(ctx)? != turn_rec.asker {
                    return Err(ChatError::UnknownTurn(turn));
                }
                self.load_turn(ctx, turn).await?;
            }
        }
        if !self.memory_on(sys, turn_rec.asker).await? {
            return Ok(None);
        }
        // A question or an aside says nothing about the person: it can add, reword and remove
        // nothing, so the curator is not asked (one model call saved per question). Before
        // this a question that invited a long answer made the model drop a "one sentence"
        // preference it had just been told to keep.
        if matches!(turn_rec.intent, Intent::Question | Intent::Other) {
            return Ok(None);
        }
        Ok(Some(turn_rec))
    }

    /// The curator's answer for `turn_rec`, given the memories shown to it. A model failure is
    /// returned and changes nothing.
    async fn extract(&self, turn_rec: &Turn, existing: &[Memory]) -> Result<Extracted, ChatError> {
        let mut prompt = format!("Message: {}\n", turn_rec.message);
        if turn_rec.intent == Intent::Preference
            && let Some(n) = &turn_rec.noted
        {
            prompt.push_str(&format!("Stated preference: {n}\n"));
        }
        prompt.push_str("\nExisting memories:\n");
        if existing.is_empty() {
            prompt.push_str("(none)\n");
        }
        for (i, m) in existing.iter().enumerate() {
            prompt.push_str(&format!("[{i}] {}\n", m.text));
        }
        let request = ChatRequest::new(Purpose::Memory, prompt)
            .with_system(SYSTEM)
            .with_schema(schema())
            .with_max_tokens(600);
        let mut out: Extracted = match self.models.chat.chat(request).await.and_then(|r| r.parse())
        {
            Ok(o) => o,
            Err(e) => {
                tracing::warn!(
                    purpose = "memory",
                    error_kind = %ko_answer::model_error_kind(&e),
                    "memory extraction failed; nothing remembered"
                );
                return Err(e.into());
            }
        };
        // A stated preference is remembered whether or not the model thought to add it: the
        // person was told it was noted (seen on glm-5.4: "Please give all amounts in euros."
        // noted, nothing added). The duplicate check in `plan` still applies.
        if turn_rec.intent == Intent::Preference
            && out.add.is_empty()
            && out.update.is_empty()
            && let Some(noted) = &turn_rec.noted
        {
            out.add.push(Added {
                kind: "preference".to_owned(),
                text: noted.clone(),
                id: MemoryId::new(),
            });
        }
        Ok(out)
    }

    /// Extracts memories from a stored turn. Runs as the system (the worker calls it after
    /// `ask`); a person's ctx may only do it for their own turn. Does nothing when the asker
    /// turned memory off. A model failure is returned and changes nothing.
    ///
    /// The turn-at-a-time path: [`ChatEngine::remember_group`] writes the same memories for the
    /// same turns, with the model calls of different people running together.
    pub async fn remember(
        &self,
        ctx: &TenantCtx,
        turn: TurnId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Memory>, ChatError> {
        let sys = self.sys_view(ctx).await?;
        let Some(turn_rec) = self.turn_to_remember(ctx, &sys, turn).await? else {
            return Ok(Vec::new());
        };
        let person = turn_rec.asker;
        // The one read of the person's memories in this job (spec 0157). It is the list shown to
        // the model, and the list the write starts from when the head has not moved since.
        let read_at = sys.commit().clone();
        let existing = self.memories_in(&sys, person).await?;
        let out = self.extract(&turn_rec, &existing).await?;
        let (out, existing, read_at, turn_rec) = (&out, &existing, &read_at, &turn_rec);
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            // Both views are the system's view of `main`: at the same commit they show the same
            // memories, so the list read above is passed along. If any commit landed since (the
            // model call takes time), the write is pinned to a newer head and starts from a
            // fresh read, so a memory changed in between is never overwritten from a stale list.
            let current = if view.commit() == read_at {
                existing.clone()
            } else {
                self.memories_in(&view, person).await?
            };
            let scope = tx.ensure_scope(
                ScopeKind::PersonPrivate(person),
                &format!("private:{person}"),
            )?;
            // Indexes refer to the list shown to the model, which is what `existing` was.
            let plan = self.plan(turn_rec, now, existing, current, out);
            if plan.changed.is_empty() && plan.doomed.is_empty() {
                return Ok(Vec::new());
            }
            for id in &plan.doomed {
                tx.delete_node((*id).into());
            }
            for m in &plan.changed {
                if !plan.doomed.contains(&m.id) {
                    tx.put(Record::new(m.clone()).with_scope(scope))?;
                }
            }
            tx.commit_at(Cause::Human, "remember", Vec::new(), now)
                .await?;
            Ok(plan.changed)
        })
        .await
    }

    /// What the curator's answer `out` does to a person's memories. `shown` is the list the
    /// model saw (its indexes mean those memories); `current` is the list the write starts from
    /// (the same list, or a fresher one when another writer committed in between). Pure: the
    /// same inputs give the same plan, so a write can be planned again after a lost head race.
    /// The plan's `current` is the list after the write, in the order a read gives it.
    fn plan(
        &self,
        turn_rec: &Turn,
        now: DateTime<Utc>,
        shown: &[Memory],
        mut current: Vec<Memory>,
        out: &Extracted,
    ) -> Plan {
        let person = turn_rec.asker;
        let message = turn_rec.message.as_str();
        let mut changed: Vec<Memory> = Vec::new();
        let mut doomed: Vec<MemoryId> = Vec::new();
        for u in &out.update {
            let (Some(i), Some(text)) =
                (index_in(u.index, shown.len()), Self::clean_model(&u.text))
            else {
                continue;
            };
            if let Some(m) = current.iter_mut().find(|m| m.id == shown[i].id) {
                m.text = text;
                m.updated_at = now;
                changed.push(m.clone());
            }
        }
        for r in &out.remove {
            match r.justified_by(message) {
                Some(i) => {
                    if let Some(i) = index_in(i, shown.len()) {
                        doomed.push(shown[i].id);
                    }
                }
                None => tracing::info!(
                    purpose = "memory",
                    "removal dropped: its quote is not in the message"
                ),
            }
        }
        current.retain(|m| !doomed.contains(&m.id));
        for a in &out.add {
            let (Some(kind), Some(text)) = (MemoryKind::parse(&a.kind), Self::clean_model(&a.text))
            else {
                continue;
            };
            if current
                .iter()
                .chain(changed.iter())
                .any(|m| same_text(&m.text, &text))
            {
                continue;
            }
            let m = Memory {
                id: a.id,
                person,
                kind,
                text,
                from_thread: Some(turn_rec.thread),
                created_at: now,
                updated_at: now,
            };
            // At the cap the oldest goes.
            while current.len() >= self.config.max_memories && !current.is_empty() {
                let old = current.remove(0);
                doomed.push(old.id);
                changed.retain(|c| c.id != old.id);
            }
            current.push(m.clone());
            changed.push(m);
        }
        // The order a read gives: the next turn of this person is shown this list.
        current.sort_by_key(|m| (m.created_at, m.id));
        Plan {
            current,
            changed,
            doomed,
        }
    }

    /// Extracts memories from several stored turns of one tenant at once, each with its own
    /// time. Returns one result per turn, in order, as [`ChatEngine::remember`] would for that
    /// turn: the memories written, or the error that turn alone ended with.
    ///
    /// The memories written are those the turn-at-a-time path writes for the same turns in this
    /// order. To get that:
    /// - reads: each turn once, and each person's memories once, at one head;
    /// - model calls: one chain per person, the chains running together (the calls queue in the
    ///   model limiter, which decides how many are in flight). Within a chain the turns are in
    ///   order, each shown the list the earlier turns of that person left: a later turn's
    ///   decision depends on an earlier turn's memory, so two turns of one person are never in
    ///   flight together;
    /// - writes: after all calls, one commit per person for as many of that person's turns as
    ///   touch different memories (all of them, as a rule), attributed to that person as a
    ///   single turn's commit is. A turn that touches a memory an earlier turn of the group
    ///   touched starts a new commit, so every memory has the versions the one-by-one path gives
    ///   it. Commits of different people stay separate: the commit names who wrote it.
    ///
    /// A turn whose model call fails is returned as its own error and changes nothing; the
    /// others are written. A lost head race repeats no model call: the write is planned again
    /// from a fresh read of the person's memories, as a single turn's is. A write that fails
    /// for good fails the turns of that person from there on (their later turns were planned on
    /// it), not other people's.
    pub async fn remember_group(
        &self,
        ctx: &TenantCtx,
        turns: &[(TurnId, DateTime<Utc>)],
    ) -> Vec<Result<Vec<Memory>, ChatError>> {
        let mut results: Vec<Option<Result<Vec<Memory>, ChatError>>> =
            turns.iter().map(|_| None).collect();
        let sys = match self.sys_view(ctx).await {
            Ok(v) => v,
            Err(e) => return fail_all(turns.len(), &e),
        };
        let read_at = sys.commit().clone();
        // The turns that need the curator, by person in order of first appearance.
        let mut chains: Vec<Chain> = Vec::new();
        for (index, (turn, now)) in turns.iter().enumerate() {
            match self.turn_to_remember(ctx, &sys, *turn).await {
                Ok(None) => results[index] = Some(Ok(Vec::new())),
                Err(e) => results[index] = Some(Err(e)),
                Ok(Some(rec)) => {
                    let queued = Queued {
                        index,
                        rec,
                        now: *now,
                    };
                    match chains.iter_mut().find(|c| c.person == queued.rec.asker) {
                        Some(chain) => chain.turns.push(queued),
                        None => {
                            let person = queued.rec.asker;
                            match self.memories_in(&sys, person).await {
                                Ok(base) => chains.push(Chain {
                                    person,
                                    base,
                                    turns: vec![queued],
                                }),
                                Err(e) => results[index] = Some(Err(e)),
                            }
                        }
                    }
                }
            }
        }

        // The model calls: every chain at once.
        let called = futures::future::join_all(chains.iter().map(|c| self.call_chain(c))).await;

        // The writes, person by person.
        let mut trusted: Vec<CommitId> = vec![read_at];
        for (chain, called) in chains.iter().zip(called) {
            let mut ready: Vec<Ready> = Vec::new();
            for (queued, outcome) in chain.turns.iter().zip(called) {
                match outcome {
                    Ok((shown, out)) => ready.push(Ready {
                        index: queued.index,
                        rec: &queued.rec,
                        now: queued.now,
                        shown,
                        out,
                    }),
                    Err(e) => results[queued.index] = Some(Err(e)),
                }
            }
            let person = chain.person;
            let mut list = chain.base.clone();
            let mut at = 0;
            while at < ready.len() {
                let (steps, held, from) = (&ready, &list, &trusted);
                let segment = retry(move || async move {
                    self.write_segment(ctx, person, steps, at, held, from).await
                })
                .await;
                match segment {
                    Ok(seg) => {
                        if let Some(commit) = seg.commit
                            && seg.on_trusted
                        {
                            trusted.push(commit);
                        }
                        for (index, made) in seg.made {
                            results[index] = Some(Ok(made));
                        }
                        list = seg.list;
                        at = seg.end;
                    }
                    Err(e) => {
                        // The later turns of this person were planned on this write.
                        let why = e.to_string();
                        for r in &ready[at..] {
                            results[r.index] =
                                Some(Err(ChatError::Store(StoreError::Backend(why.clone()))));
                        }
                        break;
                    }
                }
            }
        }
        results
            .into_iter()
            .map(|r| {
                r.unwrap_or_else(|| {
                    Err(ChatError::Store(StoreError::Backend(
                        "remember: no outcome for the turn".to_owned(),
                    )))
                })
            })
            .collect()
    }

    /// The model calls of one person's turns, in order. Each is shown the memories the earlier
    /// turns of the chain leave (as the plan of each turn gives them); a failed call leaves the
    /// list as it was. Returns, per turn, the list shown and the curator's answer, or the error.
    async fn call_chain(&self, chain: &Chain) -> Vec<Result<(Vec<Memory>, Extracted), ChatError>> {
        let mut list = chain.base.clone();
        let mut done = Vec::with_capacity(chain.turns.len());
        for queued in &chain.turns {
            match self.extract(&queued.rec, &list).await {
                Ok(out) => {
                    let plan = self.plan(&queued.rec, queued.now, &list, list.clone(), &out);
                    let shown = std::mem::replace(&mut list, plan.current);
                    done.push(Ok((shown, out)));
                }
                Err(e) => done.push(Err(e)),
            }
        }
        done
    }

    /// One commit of `person`'s planned turns from `steps[at]` on: as many as touch different
    /// memories. `held` is the person's memories as the turns before `at` left them, true at
    /// every head in `trusted` (the head the group read at, and the commits it made on top of
    /// it: none of them touched this person's memories except through `held`'s own history); at
    /// any other head the list is read again.
    async fn write_segment(
        &self,
        ctx: &TenantCtx,
        person: PersonId,
        steps: &[Ready<'_>],
        at: usize,
        held: &[Memory],
        trusted: &[CommitId],
    ) -> Result<Segment, ChatError> {
        let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
        let on_trusted = trusted.contains(view.commit());
        let mut current = if on_trusted {
            held.to_vec()
        } else {
            self.memories_in(&view, person).await?
        };
        let scope = tx.ensure_scope(
            ScopeKind::PersonPrivate(person),
            &format!("private:{person}"),
        )?;
        let mut touched: BTreeSet<MemoryId> = BTreeSet::new();
        let mut puts: Vec<Memory> = Vec::new();
        let mut deletes: Vec<MemoryId> = Vec::new();
        let mut made = Vec::new();
        let mut at_time = None;
        let mut end = at;
        while let Some(step) = steps.get(end) {
            let plan = self.plan(step.rec, step.now, &step.shown, current.clone(), &step.out);
            let ids: BTreeSet<MemoryId> = plan
                .changed
                .iter()
                .map(|m| m.id)
                .chain(plan.doomed.iter().copied())
                .collect();
            if !touched.is_disjoint(&ids) {
                break;
            }
            touched.extend(ids);
            for id in &plan.doomed {
                deletes.push(*id);
            }
            for m in &plan.changed {
                if !plan.doomed.contains(&m.id) {
                    puts.push(m.clone());
                }
            }
            if !(plan.changed.is_empty() && plan.doomed.is_empty()) {
                at_time = at_time.max(Some(step.now));
            }
            made.push((step.index, plan.changed));
            current = plan.current;
            end += 1;
        }
        let Some(time) = at_time else {
            return Ok(Segment {
                end,
                list: current,
                made,
                commit: None,
                on_trusted,
            });
        };
        for id in &deletes {
            tx.delete_node((*id).into());
        }
        for m in &puts {
            tx.put(Record::new(m.clone()).with_scope(scope))?;
        }
        let commit = tx
            .commit_at(Cause::Human, "remember", Vec::new(), time)
            .await?;
        Ok(Segment {
            end,
            list: current,
            made,
            commit: Some(commit.id),
            on_trusted,
        })
    }

    /// Model output: one sentence, cut to the limit. Empty text and text the code filter
    /// rejects (credentials, sensitive categories) give `None`; only the rejection kind is
    /// logged, never the text.
    fn clean_model(text: &str) -> Option<String> {
        let text = cut(text.trim(), MAX_MEMORY_CHARS);
        if text.is_empty() {
            return None;
        }
        if let Some(kind) = rejection_kind(&text) {
            tracing::warn!(
                purpose = "memory",
                rejected = kind,
                "memory rejected by the filter"
            );
            return None;
        }
        Some(text)
    }
}

/// What a curator's answer does to a person's memories (see `ChatEngine::plan`).
struct Plan {
    /// The person's memories after the write, in the order a read gives them.
    current: Vec<Memory>,
    /// The memories written (or, at the cap, replaced), in the order the answer made them.
    changed: Vec<Memory>,
    /// The memories deleted.
    doomed: Vec<MemoryId>,
}

/// One person's turns in a group, in queue order, and the person's memories at the group's head.
struct Chain {
    person: PersonId,
    base: Vec<Memory>,
    turns: Vec<Queued>,
}

struct Queued {
    /// Position in the group.
    index: usize,
    rec: Turn,
    now: DateTime<Utc>,
}

/// A turn whose model call succeeded: what it was shown and what it answered.
struct Ready<'a> {
    index: usize,
    rec: &'a Turn,
    now: DateTime<Utc>,
    shown: Vec<Memory>,
    out: Extracted,
}

/// One commit of a person's planned turns.
struct Segment {
    /// The first step not in this commit.
    end: usize,
    /// The person's memories after it.
    list: Vec<Memory>,
    /// Per turn of the commit: the memories it changed.
    made: Vec<(usize, Vec<Memory>)>,
    commit: Option<CommitId>,
    /// The commit was made on a head the group knows, so `list` is what that head shows.
    on_trusted: bool,
}

fn fail_all(n: usize, e: &ChatError) -> Vec<Result<Vec<Memory>, ChatError>> {
    (0..n)
        .map(|_| Err(ChatError::Store(StoreError::Backend(e.to_string()))))
        .collect()
}
