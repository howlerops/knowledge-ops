//! What each cited source of an answer quotes (spec 0214): the vault item it was cut from, the
//! item's type and the start of its text, so the evidence panel can offer to play a video from
//! the moment a cited source starts at (`[12:40] ...`).
//!
//! Added to an answer as it is sent to one reader, never stored: the same stored answer is read
//! by everyone in a thread, and each reader gets quotes only for sources and files they may read
//! themselves (`ko_files::Files::quotes`). A citation with nothing to quote has no `quotes` key,
//! so older clients see what they always saw.

use std::collections::BTreeMap;

use ko_files::{Files, SourceQuote};
use ko_kernel::{SourceId, TenantCtx};
use serde_json::{Value, json};

/// Sources of one answer looked at, at most; any further ones get no quote. An answer cites a
/// handful of statements, each from a source or two.
pub(crate) const MAX_QUOTED_SOURCES: usize = 32;
/// Characters of a source's text quoted: room for the time and the start of what was said.
pub(crate) const QUOTE_CHARS: usize = 200;

/// The cited source ids of an answer (`{ citations: [{ sources: [...] }] }`), in order, each once,
/// at most [`MAX_QUOTED_SOURCES`].
fn cited_sources(answer: &Value) -> Vec<SourceId> {
    let mut out: Vec<SourceId> = Vec::new();
    let ids = answer
        .get("citations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|c| c.get("sources")?.as_array())
        .flatten()
        .filter_map(|s| s.as_str()?.parse::<SourceId>().ok());
    for id in ids {
        if out.len() >= MAX_QUOTED_SOURCES {
            break;
        }
        if !out.contains(&id) {
            out.push(id);
        }
    }
    out
}

/// Sets `quotes` on each citation of `answer` from `found`, and takes away any it had.
fn put_quotes(answer: &mut Value, found: &BTreeMap<SourceId, SourceQuote>) {
    let Some(citations) = answer.get_mut("citations").and_then(Value::as_array_mut) else {
        return;
    };
    for c in citations {
        let Some(obj) = c.as_object_mut() else {
            continue;
        };
        obj.remove("quotes");
        let quotes: Vec<Value> = obj
            .get("sources")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|s| found.get(&s.as_str()?.parse::<SourceId>().ok()?))
            .map(|q| {
                json!({
                    "source": q.source, "file": q.item, "mime": q.mime, "text": q.text,
                })
            })
            .collect();
        if !quotes.is_empty() {
            obj.insert("quotes".to_owned(), Value::Array(quotes));
        }
    }
}

/// Reads the quotes of `sources` as the reader. A failure leaves the answer without quotes: they
/// are a convenience, never a reason to fail an answer.
async fn read_quotes(
    files: &Files,
    ctx: &TenantCtx,
    sources: &[SourceId],
) -> BTreeMap<SourceId, SourceQuote> {
    match files.quotes(ctx, sources, QUOTE_CHARS).await {
        Ok(found) => found.into_iter().map(|q| (q.source, q)).collect(),
        Err(e) => {
            tracing::warn!(error = %e, "could not read the quotes of an answer's sources");
            BTreeMap::new()
        }
    }
}

/// Fills `quotes` on the citations of one answer (an `answer` event's data) for `ctx`'s reader.
pub(crate) async fn quote_answer(files: &Files, ctx: &TenantCtx, answer: &mut Value) {
    let sources = cited_sources(answer);
    let found = if sources.is_empty() {
        BTreeMap::new()
    } else {
        read_quotes(files, ctx, &sources).await
    };
    put_quotes(answer, &found);
}

/// The `answer` steps of stored turns (`turn_json`: `{ steps: [{ event, data }] }`).
fn answers_of(turn: &mut Value) -> impl Iterator<Item = &mut Value> {
    turn.get_mut("steps")
        .and_then(Value::as_array_mut)
        .into_iter()
        .flatten()
        .filter(|s| s.get("event").and_then(Value::as_str) == Some("answer"))
        .filter_map(|s| s.get_mut("data"))
}

/// Fills `quotes` on every answer of `turns` (as `turn_json` writes them) for `ctx`'s reader,
/// reading the quotes of all of them at once: each answer's sources are bounded as in
/// [`quote_answer`].
pub(crate) async fn quote_turns(files: &Files, ctx: &TenantCtx, turns: &mut [&mut Value]) {
    let mut sources: Vec<SourceId> = Vec::new();
    for turn in turns.iter_mut() {
        for answer in answers_of(turn) {
            for id in cited_sources(answer) {
                if !sources.contains(&id) {
                    sources.push(id);
                }
            }
        }
    }
    let found = if sources.is_empty() {
        BTreeMap::new()
    } else {
        read_quotes(files, ctx, &sources).await
    };
    for turn in turns.iter_mut() {
        for answer in answers_of(turn) {
            put_quotes(answer, &found);
        }
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use super::*;
    use ko_files::ItemId;

    #[test]
    fn only_found_sources_are_quoted_and_old_quotes_go() {
        let a = SourceId::new();
        let b = SourceId::new();
        let item = ItemId::new();
        let mut answer = json!({
            "citations": [
                { "index": 1, "sources": [a.to_string(), b.to_string()] },
                { "index": 2, "sources": [b.to_string()], "quotes": [{ "source": "x" }] },
            ]
        });
        assert_eq!(cited_sources(&answer), vec![a, b]);
        let found: BTreeMap<SourceId, SourceQuote> = [(
            a,
            SourceQuote {
                source: a,
                item,
                mime: "video/mp4".into(),
                text: "[0:12] Hello".into(),
            },
        )]
        .into();
        put_quotes(&mut answer, &found);
        let q = &answer["citations"][0]["quotes"];
        assert_eq!(q.as_array().unwrap().len(), 1);
        assert_eq!(q[0]["source"], json!(a));
        assert_eq!(q[0]["file"], json!(item));
        assert_eq!(q[0]["mime"], "video/mp4");
        assert_eq!(q[0]["text"], "[0:12] Hello");
        assert!(answer["citations"][1].get("quotes").is_none());
    }

    #[test]
    fn the_sources_looked_at_are_bounded() {
        let ids: Vec<String> = (0..MAX_QUOTED_SOURCES + 5)
            .map(|_| SourceId::new().to_string())
            .collect();
        let answer = json!({ "citations": [{ "sources": ids }] });
        assert_eq!(cited_sources(&answer).len(), MAX_QUOTED_SOURCES);
    }
}
