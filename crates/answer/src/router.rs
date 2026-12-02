//! The router: acknowledgement and plan, with a never-fail fallback.

use ko_models::{ChatModel, ChatRequest, Purpose};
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
history, resolving pronouns and ellipsis from the history given; when the message contains no \
question, leave it empty. Classify the message in `intent` as one of question, statement, \
correction, preference or other. Copy a stated fact, correction or preference verbatim from the \
message into `noted` (null when there is none). A message can be both a statement and a \
question: then give the statement intent, fill `noted` and still write `standalone_question`. \
The history, summary and memories are context for understanding the message only.";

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
            user.push_str(&format!("User: {}\nAssistant: {}\n", t.question, t.answer));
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

/// Never fails: any model or parse problem yields the fallback route.
pub(crate) async fn route(
    chat: &dyn ChatModel,
    first_name: &str,
    question: &str,
    ctx: &AskContext,
    ontology: &str,
) -> Route {
    let user = user_prompt(first_name, question, ctx, ontology);
    let request = ChatRequest::new(Purpose::Router, user)
        .with_system(SYSTEM)
        .with_schema(schema())
        .with_max_tokens(512);
    let out: RouterOut = match chat.chat(request).await.and_then(|r| r.parse()) {
        Ok(o) => o,
        Err(_) => return fallback(first_name, question),
    };
    let ack = out.ack.trim();
    if ack.is_empty() {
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
    let standalone = if standalone.is_empty() && !intent.is_noting() {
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
