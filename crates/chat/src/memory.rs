//! Personal memory: what each person tells the assistant about themselves.

use chrono::{DateTime, Utc};
use ko_answer::Intent;
use ko_graph::View;
use ko_kernel::{Actor, Cause, KernelType, PersonId, Record, ScopeKind, TenantCtx, TypeName};
use ko_models::{ChatRequest, Purpose};
use serde::Deserialize;
use serde_json::json;

use crate::engine::{ChatEngine, cut, det_id, person_of, record_of, retry};
use crate::types::{ChatError, ChatSettings, Memory, MemoryId, MemoryKind, TurnId};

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

    /// Extracts memories from a stored turn. Runs as the system (the worker calls it after
    /// `ask`); a person's ctx may only do it for their own turn. Does nothing when the asker
    /// turned memory off. A model failure is returned and changes nothing.
    pub async fn remember(
        &self,
        ctx: &TenantCtx,
        turn: TurnId,
        now: DateTime<Utc>,
    ) -> Result<Vec<Memory>, ChatError> {
        let sys = self.sys_view(ctx).await?;
        let turn_rec = sys
            .record::<crate::types::Turn>(turn.into())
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
        let person = turn_rec.asker;
        if !self.memory_on(&sys, person).await? {
            return Ok(Vec::new());
        }
        // A question or an aside says nothing about the person: it can add, reword and remove
        // nothing, so the curator is not asked (one model call saved per question). Before
        // this a question that invited a long answer made the model drop a "one sentence"
        // preference it had just been told to keep.
        if matches!(turn_rec.intent, Intent::Question | Intent::Other) {
            return Ok(Vec::new());
        }
        // The one read of the person's memories in this job (spec 0157). It is the list shown to
        // the model, and the list the write starts from when the head has not moved since.
        let read_at = sys.commit().clone();
        let existing = self.memories_in(&sys, person).await?;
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
        let out: Extracted = match self.models.chat.chat(request).await.and_then(|r| r.parse()) {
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
        let mut out = out;
        // A stated preference is remembered whether or not the model thought to add it: the
        // person was told it was noted (seen on glm-5.4: "Please give all amounts in euros."
        // noted, nothing added). The duplicate check below still applies.
        if turn_rec.intent == Intent::Preference
            && out.add.is_empty()
            && out.update.is_empty()
            && let Some(noted) = &turn_rec.noted
        {
            out.add.push(Added {
                kind: "preference".to_owned(),
                text: noted.clone(),
            });
        }
        let out = &out;
        let existing = &existing;
        let read_at = &read_at;
        let thread = turn_rec.thread;
        let message = turn_rec.message.as_str();
        retry(move || async move {
            let (view, mut tx) = self.begin(ctx, Actor::Person(person)).await?;
            // Both views are the system's view of `main`: at the same commit they show the same
            // memories, so the list read above is passed along. If any commit landed since (the
            // model call takes time), the write is pinned to a newer head and starts from a
            // fresh read, so a memory changed in between is never overwritten from a stale list.
            let mut current = if view.commit() == read_at {
                existing.clone()
            } else {
                self.memories_in(&view, person).await?
            };
            // Indexes refer to the list shown to the model, which is what `existing` was.
            let shown = existing;
            let scope = tx.ensure_scope(
                ScopeKind::PersonPrivate(person),
                &format!("private:{person}"),
            )?;
            let mut changed = Vec::new();
            let mut doomed = Vec::new();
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
                let (Some(kind), Some(text)) =
                    (MemoryKind::parse(&a.kind), Self::clean_model(&a.text))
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
                    id: MemoryId::new(),
                    person,
                    kind,
                    text,
                    from_thread: Some(thread),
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
            if changed.is_empty() && doomed.is_empty() {
                return Ok(Vec::new());
            }
            for id in &doomed {
                tx.delete_node((*id).into());
            }
            for m in &changed {
                if !doomed.contains(&m.id) {
                    tx.put(Record::new(m.clone()).with_scope(scope))?;
                }
            }
            tx.commit_at(Cause::Human, "remember", Vec::new(), now)
                .await?;
            Ok(changed)
        })
        .await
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
