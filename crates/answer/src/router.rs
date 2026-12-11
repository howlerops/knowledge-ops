//! The router: acknowledgement and plan, with a never-fail fallback.

use ko_models::{ChatModel, ChatRequest, ModelError, Purpose};
use serde::Deserialize;
use serde_json::json;

use crate::types::{AskContext, Intent};

pub(crate) struct Route {
    pub ack: String,
    pub clarify: Option<String>,
    pub terms: Vec<String>,
    pub types: Vec<String>,
    /// The message rewritten to stand alone. Empty only for a noting intent with no question.
    pub standalone: String,
    pub intent: Intent,
    pub noted: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
struct RouterOut {
    #[serde(default)]
    ack: String,
    #[serde(default)]
    plan: String,
    #[serde(default)]
    clarifying_question: Option<String>,
    #[serde(default)]
    search_terms: Vec<String>,
    #[serde(default)]
    types: Vec<String>,
    #[serde(default)]
    standalone_question: Option<String>,
    #[serde(default)]
    intent: Option<String>,
    #[serde(default)]
    noted: Option<String>,
}

const SYSTEM: &str = "You are the front door of a company knowledge assistant. Reply with JSON only. \
Write `ack`: an acknowledgement of at most 20 words that addresses the person by first name and \
names what is being looked up. Never claim or hint at a result, never answer the question. \
Set `plan` to \"answer\" when the question can be looked up, or \"clarify\" when it is too \
ambiguous, and then put one short question in `clarifying_question`. List `search_terms` (short \
phrases likely to appear in stored statements) and `types` (names of ontology types the question \
concerns; only names from the ontology). \
Write `standalone_question`: the message rewritten so it can be understood with no conversation \
history, resolving pronouns and ellipsis from the history given. Keep the question's scope: only add \
what the history supplies (who \"their\" is) and never narrow, sharpen or reinterpret what is \
asked; \"How reliable are their deliveries?\" becomes \"How reliable are Contoso's deliveries?\", \
not a question about one metric such as the share delivered by a deadline. When the \
conversation so far is given and the message leans on it (\"that\", \"before that\", \"what about\", \
\"and ...?\", \"it\", \"their\", \"the two\", \"both\", \"those companies\", \"which one\"), the \
standalone question must name in full the companies, products or topics the history supplies, \
each of them when the message says \"the two\" or \"both\" or \"those\": copying such a message \
unchanged is wrong, and so is a clarifying question when the history already says who or what \
is meant (\"What about before that?\" after a question about Vantage Corp's current contract \
becomes \"What about Vantage Corp's contract before the current one?\"; \"Which of the two renews \
first?\" after questions about Vantage Corp and Orbit Systems becomes \"Which of Vantage Corp and \
Orbit Systems renews first in the year?\"). A message that names its own subject stands alone: \
copy it, whatever the history says, and do not ask to clarify it. When the message contains no \
question, leave it empty. Classify the message in `intent` as one of question, statement, \
correction, preference or other. Copy a stated fact, correction or preference verbatim from the \
message into `noted` (null when there is none). A message can be both a statement and a \
question: then give the statement intent, fill `noted` and still write `standalone_question`. \
The history, summary and memories are context for understanding the message only.\n\
Intent rules. `preference`: the message tells you about the person themselves or how they want \
answers (their role, what they work on, tone, length, language, format). A preference is never a \
question: leave `standalone_question` empty, and never treat it as company knowledge. \
`statement` or `correction`: the message states or corrects a fact about the company, its \
customers, products or processes. `question`: the message asks something. `other`: greetings, \
thanks, anything else. `standalone_question` must be empty when the message asks nothing. When a \
message both states something and asks something, give the statement intent, put the statement in \
`noted` and write the question in `standalone_question`.\n\
Use plan `clarify` only for a question that cannot be answered without more detail. Never ask a \
clarifying question in reply to a preference or a statement: acknowledge it and use plan `answer`.\n\
Examples. \"I run renewals for the EMEA accounts, keep answers short.\" is intent preference, \
noted is the whole message, standalone_question is empty, plan answer. \"Our Leeds depot closed \
in March.\" is intent statement, noted is the sentence, standalone_question is empty. \"Acme moved \
to net 45, does that change their rebate?\" is intent statement, noted \"Acme moved to net 45\", \
standalone_question \"Does Acme moving to net 45 change Acme's rebate?\". \"Thanks!\" is intent other.";

pub(crate) fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "ack": { "type": "string" },
            "plan": { "type": "string", "enum": ["answer", "clarify"] },
            "clarifying_question": { "type": ["string", "null"] },
            "search_terms": { "type": "array", "items": { "type": "string" } },
            "types": { "type": "array", "items": { "type": "string" } },
            "standalone_question": { "type": "string" },
            "intent": {
                "type": "string",
                "enum": ["question", "statement", "correction", "preference", "other"]
            },
            "noted": { "type": ["string", "null"] }
        },
        "required": [
            "ack", "plan", "clarifying_question", "search_terms", "types",
            "standalone_question", "intent", "noted"
        ]
    })
}

/// A short, content-free description of a model failure, for logs: the error kind (and the HTTP
/// status when there is one), never the provider's message or any prompt text.
pub fn model_error_kind(e: &ModelError) -> String {
    match e {
        ModelError::Http(_) => "http".to_owned(),
        ModelError::Status { status, .. } => format!("status_{status}"),
        ModelError::InvalidResponse(_) => "invalid_response".to_owned(),
        ModelError::SchemaViolation(_) => "schema_violation".to_owned(),
        ModelError::NoFixture(_) => "no_fixture".to_owned(),
        ModelError::NotPermitted(_) => "not_permitted".to_owned(),
        ModelError::Truncated { .. } => "truncated".to_owned(),
        ModelError::Scripted(_) => "scripted".to_owned(),
    }
}

/// Words that open a question in English (checked on the standalone question).
const INTERROGATIVES: &[&str] = &[
    "what", "when", "where", "who", "whom", "whose", "which", "why", "how", "is", "are", "was",
    "were", "do", "does", "did", "can", "could", "will", "would", "should", "shall", "has", "have",
    "had",
];

/// True when the message asks something: a `?` in it, or a standalone question that opens with
/// an interrogative word.
pub(crate) fn asks_something(message: &str, standalone: &str) -> bool {
    if message.contains('?') || message.contains('\u{ff1f}') {
        return true;
    }
    standalone
        .split(|c: char| !c.is_alphabetic())
        .find(|w| !w.is_empty())
        .is_some_and(|w| INTERROGATIVES.contains(&w.to_lowercase().as_str()))
}

/// Phrases of a standing instruction about how answers should look.
const PREFERENCE_MARKERS: &[&str] = &[
    "always answer",
    "always give",
    "always reply",
    "always use",
    "always write",
    "always respond",
    "never answer",
    "never give",
    "never use",
    "from now on",
    "answer in",
    "reply in",
    "respond in",
    "give all",
    "keep answers",
    "keep your answers",
    "i prefer",
];

/// True for a message that asks nothing and only states how the person wants answers.
pub(crate) fn looks_like_preference(message: &str) -> bool {
    if message.contains('?') || message.contains('\u{ff1f}') {
        return false;
    }
    let m = message.to_lowercase();
    let first = m
        .split(|c: char| !c.is_alphabetic())
        .find(|w| !w.is_empty())
        .unwrap_or_default();
    !INTERROGATIVES.contains(&first) && PREFERENCE_MARKERS.iter().any(|p| m.contains(p))
}

pub(crate) fn default_ack(first_name: &str) -> String {
    format!("Got it {first_name}, looking into that now.")
}

/// The question's own words (3+ characters), lowercased and de-duplicated.
pub(crate) fn fallback_terms(question: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for w in question.split(|c: char| !c.is_alphanumeric()) {
        let w = w.to_lowercase();
        if w.chars().count() >= 3 && !out.contains(&w) {
            out.push(w);
        }
    }
    out
}

fn fallback(first_name: &str, question: &str) -> Route {
    Route {
        ack: default_ack(first_name),
        clarify: None,
        terms: fallback_terms(question),
        types: Vec::new(),
        standalone: question.to_owned(),
        intent: Intent::Question,
        noted: None,
    }
}

/// The user prompt: the message first, then whatever conversation context there is.
fn user_prompt(first_name: &str, message: &str, ctx: &AskContext, ontology: &str) -> String {
    let mut user = format!("Person: {first_name}\nQuestion: {message}\n");
    if let Some(summary) = &ctx.summary {
        user.push_str(&format!(
            "\nSummary of the earlier conversation:\n{summary}\n"
        ));
    }
    if !ctx.history.is_empty() {
        user.push_str("\nConversation so far:\n");
        for t in &ctx.history {
            user.push_str(&format!(
                "User: {}\nAssistant: {}\n",
                t.question,
                crate::blocks::for_context(&t.answer)
            ));
        }
    }
    if !ctx.memories.is_empty() {
        user.push_str("\nAbout the person:\n");
        for m in &ctx.memories {
            user.push_str(&format!("- {m}\n"));
        }
    }
    user.push_str(&format!("\nOntology:\n{ontology}"));
    user
}

/// Never fails: any model or parse problem yields the fallback route. `candidates` are the
/// subjects the conversation has been about (empty on the first attempt); when given they are
/// listed in the prompt (spec 0061).
pub(crate) async fn route(
    chat: &dyn ChatModel,
    first_name: &str,
    question: &str,
    ctx: &AskContext,
    ontology: &str,
    candidates: &[String],
) -> Route {
    let mut user = user_prompt(first_name, question, ctx, ontology);
    if !candidates.is_empty() {
        user.push_str(&format!(
            "\n\nThe message refers back to the conversation, but your last rewrite named no \
             subject. Subjects the conversation has been about: {}.\nWrite `standalone_question` \
             again, naming in full the ones the message refers to.\n",
            candidates.join("; ")
        ));
    }
    let request = ChatRequest::new(Purpose::Router, user)
        .with_system(SYSTEM)
        .with_schema(schema())
        .with_max_tokens(1024);
    let out: RouterOut = match chat.chat(request).await.and_then(|r| r.parse()) {
        Ok(o) => o,
        Err(e) => {
            tracing::warn!(
                purpose = "router",
                error_kind = %model_error_kind(&e),
                "model call failed; using the default route"
            );
            return fallback(first_name, question);
        }
    };
    let ack = out.ack.trim();
    if ack.is_empty() {
        tracing::warn!(
            purpose = "router",
            error_kind = "empty_ack",
            "model reply unusable; using the default route"
        );
        return fallback(first_name, question);
    }
    let clarify = out
        .clarifying_question
        .map(|q| q.trim().to_owned())
        .filter(|q| !q.is_empty() && out.plan.eq_ignore_ascii_case("clarify"));
    let terms: Vec<String> = out
        .search_terms
        .iter()
        .map(|t| t.trim().to_owned())
        .filter(|t| !t.is_empty())
        .collect();
    let intent = out
        .intent
        .as_deref()
        .and_then(Intent::parse)
        .unwrap_or(Intent::Question);
    let standalone = out
        .standalone_question
        .as_deref()
        .map(str::trim)
        .unwrap_or_default();
    // Code guard: a standing instruction about how to answer ("Always answer in one
    // sentence.") is a preference even when the model called it a question.
    let forced_preference = intent == Intent::Question && looks_like_preference(question);
    let intent = if forced_preference {
        Intent::Preference
    } else {
        intent
    };
    // Code guard: a noting message with no question in it is noted only, even when the model
    // filled `standalone_question`.
    // A forced preference asks nothing, whatever the model made of the history (it rewrote the
    // previous question into `standalone_question`).
    let standalone =
        if forced_preference || (intent.is_noting() && !asks_something(question, standalone)) {
            String::new()
        } else if standalone.is_empty() && !intent.is_noting() {
            question.to_owned()
        } else {
            standalone.to_owned()
        };
    // `noted` must come from the message itself: a model may not put words in the person's mouth.
    let noted = out
        .noted
        .as_deref()
        .map(str::trim)
        .filter(|n| !n.is_empty() && question.contains(n))
        .map(str::to_owned)
        .or_else(|| intent.is_noting().then(|| question.to_owned()));
    Route {
        ack: ack.to_owned(),
        clarify,
        terms,
        types: out.types,
        standalone,
        intent,
        noted,
    }
}
