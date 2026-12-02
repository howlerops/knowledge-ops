//! The router: acknowledgement and plan, with a never-fail fallback.

use ko_models::{ChatModel, ChatRequest, Purpose};
use serde::Deserialize;
use serde_json::json;

pub(crate) struct Route {
    pub ack: String,
    pub clarify: Option<String>,
    pub terms: Vec<String>,
    pub types: Vec<String>,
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
}

const SYSTEM: &str = "You are the front door of a company knowledge assistant. Reply with JSON only. \
Write `ack`: an acknowledgement of at most 20 words that addresses the person by first name and \
names what is being looked up. Never claim or hint at a result, never answer the question. \
Set `plan` to \"answer\" when the question can be looked up, or \"clarify\" when it is too \
ambiguous, and then put one short question in `clarifying_question`. List `search_terms` (short \
phrases likely to appear in stored statements) and `types` (names of ontology types the question \
concerns; only names from the ontology).";

pub(crate) fn schema() -> serde_json::Value {
    json!({
        "type": "object",
        "properties": {
            "ack": { "type": "string" },
            "plan": { "type": "string", "enum": ["answer", "clarify"] },
            "clarifying_question": { "type": ["string", "null"] },
            "search_terms": { "type": "array", "items": { "type": "string" } },
            "types": { "type": "array", "items": { "type": "string" } }
        },
        "required": ["ack", "plan", "clarifying_question", "search_terms", "types"]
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
    }
}

/// Never fails: any model or parse problem yields the fallback route.
pub(crate) async fn route(
    chat: &dyn ChatModel,
    first_name: &str,
    question: &str,
    ontology: &str,
) -> Route {
    let user = format!("Person: {first_name}\nQuestion: {question}\n\nOntology:\n{ontology}");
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
    Route {
        ack: ack.to_owned(),
        clarify,
        terms,
        types: out.types,
    }
}
