//! Follow-ups keep their subjects (spec 0061): a deterministic guard after the router.
//!
//! A message that refers back ("the two", "both", "they", "und die beiden", "y esos") must come
//! out of the router naming what it refers to. When the standalone question names no entity at
//! all, the router is asked once more with the candidate subjects listed; if that still names
//! none, the subjects of the most recent answered turn are appended. A message that names its
//! own subject, or has no referring word, is never touched, and a standalone question that is
//! already fine costs no model call.

use ko_graph::View;
use ko_kernel::NodeId;
use ko_models::ChatModel;

use crate::engine::{NOT_FOCUS, NOT_KNOWLEDGE, capitalised_runs, name_words};
use crate::router::{Route, route};
use crate::types::{AnswerError, AskContext};

/// Single words that refer back to an earlier subject (English, German, Spanish). Compared in
/// lowercase against the words of the message.
const REFERRING_WORDS: &[&str] = &[
    // English
    "both", "they", "them", "their", "theirs", "those", "these", "it", "its", "there", "that",
    "this", "same", "other", "former", "latter", // German
    "beide", "beiden", "beides", "sie", "ihr", "ihre", "ihren", "ihrer", "ihrem", "ihnen", "diese",
    "diesen", "dieser", "dieses", "jene", "jenen", "es", "dort", "dasselbe", "derselbe", "andere",
    "anderen", "anderer", "gleiche", "gleichen", // Spanish
    "ambos", "ambas", "ellos", "ellas", "su", "sus", "esos", "esas", "estos", "estas", "ese",
    "esa", "eso", "esto", "allí", "alli", "ahí", "ahi", "otro", "otra", "mismo", "misma",
];

/// Two-word phrases that refer back ("the two", "los dos").
const REFERRING_PHRASES: &[&str] = &[
    "the two",
    "the 2",
    "die zwei",
    "los dos",
    "las dos",
    "die beiden",
];

/// Words that open a bare "and X?" follow-up.
const CONJUNCTIONS: &[&str] = &["and", "und", "y", "e"];

fn words(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric())
        .filter(|w| !w.is_empty())
        .map(str::to_lowercase)
        .collect()
}

/// True when the message leans on earlier turns: a referring word or phrase, or a bare
/// "and X?" (an opening conjunction with a short remainder).
pub(crate) fn refers_back(message: &str) -> bool {
    let w = words(message);
    if w.iter().any(|x| REFERRING_WORDS.contains(&x.as_str())) {
        return true;
    }
    if w.windows(2)
        .any(|p| REFERRING_PHRASES.contains(&format!("{} {}", p[0], p[1]).as_str()))
    {
        return true;
    }
    w.first()
        .is_some_and(|f| CONJUNCTIONS.contains(&f.as_str()))
        && w.len() <= 8
}

/// True when `text` contains the whole name (its words, plural `s` ignored, any order).
fn contains_name(text: &str, name: &str) -> bool {
    let in_text = name_words(text);
    let nw = name_words(name);
    !nw.is_empty() && nw.iter().all(|w| in_text.contains(w))
}

/// German function words: a text that has one capitalises its nouns, so a lone capitalised word
/// in it ("Jahr") is not taken for a name.
const GERMAN_MARKERS: &[&str] = &[
    "der", "die", "das", "den", "dem", "des", "ein", "eine", "einen", "ist", "sind", "wie", "wann",
    "welche", "welcher", "welches", "wer", "was", "im", "zum", "zur", "von", "mit", "bei", "wird",
    "hat", "haben",
];

/// True when `text` has a capitalised run that reads as a name: two or more words, or a single
/// word in a text that is not German.
fn has_own_name(text: &str) -> bool {
    let runs = capitalised_runs(text);
    if runs.iter().any(|r| r.contains(' ')) {
        return true;
    }
    !runs.is_empty()
        && !words(text)
            .iter()
            .any(|w| GERMAN_MARKERS.contains(&w.as_str()))
}

/// True when `text` names an entity: one of the known subjects, or a name of its own.
fn names_entity(text: &str, known: &[String]) -> bool {
    known.iter().any(|n| contains_name(text, n)) || has_own_name(text)
}

fn join_names(names: &[String]) -> String {
    match names {
        [] => String::new(),
        [one] => one.clone(),
        [init @ .., last] => format!("{} and {}", init.join(", "), last),
    }
}

/// Names of the readable entities among `ids`, in order, without repeats.
async fn names_of(view: &View, ids: &[NodeId], limit: usize) -> Result<Vec<String>, AnswerError> {
    let mut out: Vec<String> = Vec::new();
    for id in ids {
        if out.len() >= limit {
            break;
        }
        let Some(node) = view.node(*id).await? else {
            continue;
        };
        if NOT_FOCUS.contains(&node.ty.as_str()) || NOT_KNOWLEDGE.contains(&node.ty.as_str()) {
            continue;
        }
        if let Some(name) = node.props.get("name").and_then(|v| v.as_str())
            && !name.trim().is_empty()
            && !out.iter().any(|o| o == name)
        {
            out.push(name.to_owned());
        }
    }
    Ok(out)
}

const MAX_CANDIDATES: usize = 8;
const MAX_APPENDED: usize = 3;

/// The guard. Leaves `route` alone unless the message refers back, names no subject itself, and
/// the standalone question names no entity either.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn keep_subjects(
    chat: &dyn ChatModel,
    view: &View,
    first_name: &str,
    message: &str,
    context: &AskContext,
    ontology: &str,
    route_out: &mut Route,
) -> Result<(), AnswerError> {
    if route_out.standalone.trim().is_empty()
        || !context.has_conversation()
        || !refers_back(message)
        || has_own_name(message)
    {
        return Ok(());
    }
    let known = names_of(view, &context.focus, MAX_CANDIDATES).await?;
    if known.is_empty()
        || known.iter().any(|n| contains_name(message, n))
        || names_entity(&route_out.standalone, &known)
    {
        return Ok(());
    }
    // Second attempt, with the candidates listed.
    let again = route(chat, first_name, message, context, ontology, &known).await;
    if !again.standalone.trim().is_empty() && names_entity(&again.standalone, &known) {
        route_out.standalone = again.standalone;
        if !again.terms.is_empty() {
            route_out.terms = again.terms;
        }
        return Ok(());
    }
    // Still nothing: append the subjects of the most recent answered turn.
    let last = if context.last_subjects.is_empty() {
        known.iter().take(2).cloned().collect()
    } else {
        names_of(view, &context.last_subjects, MAX_APPENDED).await?
    };
    let last = if last.is_empty() {
        known.into_iter().take(2).collect()
    } else {
        last
    };
    route_out.standalone = format!(
        "{} (about {})",
        route_out.standalone.trim(),
        join_names(&last)
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn referring_words_in_three_languages() {
        for m in [
            "Which of the two renews first?",
            "And which of them is longer?",
            "What about both?",
            "Does it renew in May?",
            "Und die beiden?",
            "Wann erneuern sie?",
            "¿Cuál de los dos renueva primero?",
            "¿Y sus condiciones?",
            "And Orbit?",
        ] {
            assert!(refers_back(m), "{m}");
        }
        for m in [
            "How long is the standard pallet warranty?",
            "What does net 30 mean?",
            "Wie lange gilt die Palettengarantie?",
            "¿Cuánto dura la garantía?",
        ] {
            assert!(!refers_back(m), "{m}");
        }
    }

    #[test]
    fn names_are_matched_whole() {
        assert!(contains_name(
            "Which of Vantage Corp and Orbit renews?",
            "Vantage Corp"
        ));
        assert!(!contains_name("Which of the two renews?", "Vantage Corp"));
        assert!(!names_entity(
            "Which of the two renews first?",
            &["Orbit Systems".into()]
        ));
    }
}
