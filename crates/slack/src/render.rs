//! Slack message formatting: mrkdwn text and Block Kit blocks.

use ko_answer::Outcome;
use serde_json::{Value, json};

pub(crate) const UNKNOWN_PERSON: &str = "I don't know who you are here.";
pub(crate) const DM_HINT: &str = "I can answer that in a direct message.";
pub(crate) const FAILED: &str = "Sorry, I could not answer that right now.";
pub(crate) const EMPTY_QUESTION: &str = "Ask me a question and I will look it up.";
pub(crate) const PAUSED: &str =
    "Paused. Send /interview whenever you want to carry on, and nothing you said is lost.";
pub(crate) const INTERVIEW_DONE: &str = "That is everything I wanted to ask. Thank you.";

/// Slack renders `&`, `<` and `>` specially; escaping also stops a model from pinging people.
pub(crate) fn escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
}

pub(crate) fn truncate(s: &str, max: usize) -> String {
    if s.chars().count() <= max {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max.saturating_sub(1)).collect();
    out.push('…');
    out
}

fn section(text: &str) -> Value {
    json!({ "type": "section", "text": { "type": "mrkdwn", "text": truncate(text, 2900) } })
}

/// What to put in Slack for an outcome.
pub(crate) struct Rendered {
    pub text: String,
    pub blocks: Option<Value>,
}

impl Rendered {
    pub(crate) fn plain(text: &str) -> Self {
        Self {
            text: text.to_owned(),
            blocks: None,
        }
    }
}

/// `quote` is the asker's question, shown above the answer for slash commands (nobody else in
/// the channel saw the command).
pub(crate) fn render(outcome: &Outcome, notes: &[String], quote: Option<&str>) -> Rendered {
    let lead = quote.map_or_else(String::new, |q| format!("> {}\n", escape(q)));
    match outcome {
        Outcome::Answered(a) => {
            let text = format!("{lead}{}", escape(&a.text));
            let mut blocks = vec![section(&text)];
            for note in notes {
                blocks.push(section(note));
            }
            if !a.citations.is_empty() {
                // A context block holds at most ten elements: the title and nine sources.
                let mut elements = vec![json!({ "type": "mrkdwn", "text": "*Sources*" })];
                for c in a.citations.iter().take(9) {
                    elements.push(json!({
                        "type": "mrkdwn",
                        "text": format!("{}. {}", c.index, escape(&truncate(&c.statement, 280)))
                    }));
                }
                blocks.push(json!({ "type": "context", "elements": elements }));
            }
            let mut fallback = text;
            for note in notes {
                fallback.push('\n');
                fallback.push_str(note);
            }
            Rendered {
                text: truncate(&fallback, 3500),
                blocks: Some(Value::Array(blocks)),
            }
        }
        Outcome::Clarify(q) => Rendered::plain(&format!("{lead}{}", escape(q))),
        Outcome::Unanswered { text, .. } | Outcome::Noted { text } => {
            Rendered::plain(&format!("{lead}{}", escape(text)))
        }
    }
}

/// The note for an answer that touches an open disagreement.
pub(crate) fn conflict_note(owner: Option<&str>) -> String {
    match owner {
        Some(name) => format!(
            ":warning: This touches an open disagreement. {} has been asked to settle it.",
            escape(name)
        ),
        None => ":warning: This touches an open disagreement that nobody has been asked to \
                 settle yet."
            .to_owned(),
    }
}
