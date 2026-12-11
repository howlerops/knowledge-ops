//! Spec 0204: the voice eval. Run by hand against a real model, never by `cargo test`
//! (every test here is `#[ignore]`d except the offline ones).
//!
//!     KO_EVAL_VOICE_BASE=https://api.z.ai/api/coding/paas/v4 KO_EVAL_VOICE_MODEL=glm-5.4 \
//!     KO_EVAL_VOICE_THINKING=off KO_EVAL_VOICE_OUT=/path/results.json \
//!     cargo test -p ko-answer --test voice_eval -- --ignored --nocapture
//!
//! The provider is the crate's own `OpenAiCompatChat` (the path the server uses for
//! `KO_PROVIDER=openai`). The key is a placeholder: the session's proxy adds the credential.
//! Every question is asked twice over the fixed context in `evals/0204-voice/`: once with the
//! system prompt the composer had before the spec (`old_system.txt`) and once with today's.
//! `KO_EVAL_VOICE_ONLY` (question ids), `KO_EVAL_VOICE_VARIANTS` (`old`, `new`) and
//! `KO_EVAL_VOICE_REPS` narrow or repeat a run. Calls are counted and refused past `KO_EVAL_VOICE_CAP` (default 150).

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use common::*;
use ko_answer::{AnswerConfig, AnswerEngine, CollectSteps, Outcome, check_voice};
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, OpenAiCompatChat, ProviderInfo,
    Purpose,
};
use serde_json::{Value, json};

fn eval_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals/0204-voice")
}

/// Counts calls, refuses past the cap and, for `legacy`, swaps the answer prompt for the old one.
struct Wrapped {
    inner: OpenAiCompatChat,
    calls: Arc<AtomicUsize>,
    cap: usize,
    old_system: Option<String>,
}

#[async_trait]
impl ChatModel for Wrapped {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, mut request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) >= self.cap {
            return Err(ModelError::NotPermitted(
                "the eval's call cap is reached".into(),
            ));
        }
        if request.purpose == Purpose::Answer
            && let Some(old) = &self.old_system
        {
            request.system = Some(old.clone());
        }
        self.inner.chat(request).await
    }
}

/// Numbers in `text` as digit strings without `$`, `%` and thousands commas; citation marks and
/// list numbers (`1. `) are not numbers.
fn numbers(text: &str) -> Vec<String> {
    let mut plain = String::new();
    for line in text.lines() {
        let t = line.trim_start();
        let digits = t.chars().take_while(char::is_ascii_digit).count();
        let line = if digits > 0
            && t[digits..].starts_with(['.', ')'])
            && t[digits + 1..].starts_with(' ')
        {
            &t[digits + 1..]
        } else {
            line
        };
        plain.push_str(line);
        plain.push('\n');
    }
    let mut out = Vec::new();
    let mut rest = plain.as_str();
    let mut stripped = String::new();
    while let Some(open) = rest.find('[') {
        stripped.push_str(&rest[..open]);
        let after = &rest[open..];
        match after.find(']') {
            Some(close)
                if after[1..close]
                    .chars()
                    .all(|c| c.is_ascii_digit() || c == ',' || c == ' ' || c == 'A') =>
            {
                stripped.push(' ');
                rest = &after[close + 1..];
            }
            _ => {
                stripped.push('[');
                rest = &after[1..];
            }
        }
    }
    stripped.push_str(rest);
    let mut cur = String::new();
    let chars: Vec<char> = stripped.chars().collect();
    for (i, c) in chars.iter().enumerate() {
        let continues = (*c == ',' || *c == '.')
            && !cur.is_empty()
            && chars.get(i + 1).is_some_and(char::is_ascii_digit);
        if c.is_ascii_digit() || continues {
            if *c != ',' {
                cur.push(*c);
            }
        } else if !cur.is_empty() {
            out.push(std::mem::take(&mut cur));
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

/// The figures the question itself carries, and those of the cited statements, are allowed.
fn numbers_right(
    answer: &str,
    question: &str,
    cited: &[String],
    expect: &[String],
    answered: bool,
) -> (bool, Vec<String>) {
    let mut allowed: Vec<String> = numbers(question);
    for s in cited {
        allowed.extend(numbers(s));
    }
    let mut bad: Vec<String> = numbers(answer)
        .into_iter()
        .filter(|n| !allowed.contains(n))
        .collect();
    if answered {
        let plain = answer.replace(',', "").to_lowercase();
        for e in expect {
            let want = e.replace(',', "").to_lowercase();
            if !plain.contains(&want) {
                bad.push(format!("missing {e}"));
            }
        }
    }
    (bad.is_empty(), bad)
}

#[tokio::test]
#[ignore = "calls a real model; run by hand (see the module docs)"]
async fn voice_old_prompt_against_new() {
    let base = std::env::var("KO_EVAL_VOICE_BASE").unwrap();
    let model = std::env::var("KO_EVAL_VOICE_MODEL").unwrap();
    let thinking = match std::env::var("KO_EVAL_VOICE_THINKING").ok().as_deref() {
        Some("off") => Some(false),
        Some("on") => Some(true),
        _ => None,
    };
    let cap: usize = std::env::var("KO_EVAL_VOICE_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    let reps: usize = std::env::var("KO_EVAL_VOICE_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let only = std::env::var("KO_EVAL_VOICE_ONLY").ok();
    let out_path = std::env::var("KO_EVAL_VOICE_OUT").unwrap();
    let dir = eval_dir();
    let old_system = std::fs::read_to_string(dir.join("old_system.txt")).unwrap();
    let context: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("context.json")).unwrap()).unwrap();
    let questions: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("questions.json")).unwrap())
            .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    let mut results = Vec::new();
    let variants = std::env::var("KO_EVAL_VOICE_VARIANTS").unwrap_or_else(|_| "old,new".into());
    for (variant, old) in [("old", Some(old_system.clone())), ("new", None)] {
        if !variants.split(',').any(|v| v == variant) {
            continue;
        }
        // A placeholder key: the session's proxy adds the credential.
        let inner = OpenAiCompatChat::new(base.clone(), Some("placeholder".into()), model.clone())
            .thinking(thinking);
        let chat = Arc::new(Wrapped {
            inner,
            calls: calls.clone(),
            cap,
            old_system: old,
        });
        // One tenant per variant, the same data.
        let t = T::scripted(json!({}), json!({})).await;
        let engine = AnswerEngine::new(
            t.graph.clone(),
            ModelSet::offline(chat.clone()),
            AnswerConfig::default(),
        );
        let mut claims: BTreeMap<String, ClaimId> = BTreeMap::new();
        for e in context["entities"].as_array().unwrap() {
            let node = t
                .node(e["type"].as_str().unwrap(), e["name"].as_str().unwrap())
                .await;
            for (i, c) in e["claims"].as_array().unwrap().iter().enumerate() {
                let kind = if c["kind"] == "perception" {
                    ClaimKind::Perception
                } else {
                    ClaimKind::Fact
                };
                let id = t
                    .claim_full(
                        node,
                        ClaimObject::Value(json!(1)),
                        c["statement"].as_str().unwrap(),
                        c["p"].as_f64().unwrap(),
                        kind,
                        &[],
                        &[],
                    )
                    .await;
                claims.insert(format!("{}:{i}", e["name"].as_str().unwrap()), id);
            }
        }
        for c in context["conflicts"].as_array().unwrap() {
            let ids: Vec<ClaimId> = c["claims"]
                .as_array()
                .unwrap()
                .iter()
                .map(|k| claims[k.as_str().unwrap()])
                .collect();
            t.conflict(&ids, c["summary"].as_str().unwrap(), &[]).await;
        }
        let asker = t.add_person("Grace Hopper", &["member"]).await;
        for q in &questions {
            let id = q["id"].as_str().unwrap();
            if only
                .as_deref()
                .is_some_and(|o| !o.split(',').any(|x| x == id))
            {
                continue;
            }
            let question = q["question"].as_str().unwrap();
            let expect: Vec<String> = q["expect"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap().to_owned())
                .collect();
            for rep in 0..reps {
                let sink = CollectSteps::new();
                let outcome = engine
                    .ask_read_only(&t.ctx(asker), question, &sink, ts())
                    .await;
                let (kind, text, cited) = match outcome {
                    Ok(Outcome::Answered(a)) => (
                        "answered",
                        a.text.clone(),
                        a.citations
                            .iter()
                            .map(|c| c.statement.clone())
                            .collect::<Vec<_>>(),
                    ),
                    Ok(Outcome::Unanswered { text, .. }) => ("unanswered", text, Vec::new()),
                    Ok(other) => ("other", format!("{other:?}"), Vec::new()),
                    Err(e) => ("error", e.to_string(), Vec::new()),
                };
                let r = check_voice(&text);
                let (right, bad) =
                    numbers_right(&text, question, &cited, &expect, kind == "answered");
                results.push(json!({
                    "variant": variant, "id": id, "rep": rep, "shape": q["shape"],
                    "question": question, "outcome": kind, "answer": text,
                    "words": r.words, "longest_paragraph": r.longest_paragraph,
                    "preamble": r.banned_preamble, "closing": r.banned_closing,
                    "max_marks_per_sentence": r.max_marks_per_sentence,
                    "max_marks_in_a_row": r.max_marks_in_a_row,
                    "stray_bold": r.stray_bold,
                    "bullets": r.bullets, "headings": r.headings, "tables": r.tables,
                    "well_formed": r.well_formed(), "malformed": r.malformed,
                    "numbers_right": right, "number_problems": bad,
                    "citations": cited.len(),
                }));
                println!("{variant} {id} rep {rep}: {kind}, {} words", r.words);
            }
        }
    }
    let used = calls.load(Ordering::SeqCst);
    println!("model calls: {used}");
    std::fs::write(
        out_path,
        serde_json::to_string_pretty(&json!({
            "model": model, "base": base.split('/').nth(2), "calls": used, "results": results
        }))
        .unwrap(),
    )
    .unwrap();
    assert!(used <= cap);
}

#[test]
fn figures_are_read_without_marks_commas_or_list_numbers() {
    assert_eq!(
        numbers("About $2,100 a month [1, 2]. 35% off [3]."),
        ["2100", "35"]
    );
    assert_eq!(numbers("1. Do this\n2. Then 99.95% uptime [4]"), ["99.95"]);
    let (ok, bad) = numbers_right(
        "It is $900 [1].",
        "How much?",
        &["Costs about $900 a month".into()],
        &["900".into()],
        true,
    );
    assert!(ok, "{bad:?}");
    let (ok, bad) = numbers_right(
        "It is $950 [1].",
        "How much?",
        &["Costs $900".into()],
        &[],
        true,
    );
    assert!(!ok && bad == ["950"], "{bad:?}");
    let (ok, _) = numbers_right("Nothing.", "Q", &[], &["900".into()], true);
    assert!(!ok);
}
