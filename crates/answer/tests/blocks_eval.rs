//! Spec 0206: the blocks eval. Run by hand against a real model, never by `cargo test`
//! (the harness test is `#[ignore]`d).
//!
//!     KO_EVAL_BLOCKS_BASE=https://api.z.ai/api/coding/paas/v4 KO_EVAL_BLOCKS_MODEL=glm-5.4 \
//!     KO_EVAL_BLOCKS_THINKING=off KO_EVAL_BLOCKS_OUT=/path/results.json \
//!     cargo test -p ko-answer --test blocks_eval -- --ignored --nocapture
//!
//! The same path as `voice_eval.rs`: the crate's own `OpenAiCompatChat` with a placeholder key
//! (the session's proxy adds the credential). Every question of `evals/0206-blocks/` is asked of
//! one tenant, `KO_EVAL_BLOCKS_REPS` times. The raw reply of the composer is kept and run through
//! `sanitize_blocks` again, so the table can say what the model wrote (the block it chose, whether
//! it was valid on the first try, whether its numbers are in the cited statements) next to what the
//! server returned. `KO_EVAL_BLOCKS_ONLY` narrows the questions. Calls (the router's too) are
//! counted and refused past `KO_EVAL_BLOCKS_CAP` (default 150).

#![allow(clippy::unwrap_used)]

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use common::*;
use ko_answer::{
    AnswerConfig, AnswerEngine, BlockOutcome, CollectSteps, Outcome, Segment, check_voice,
    numbers_in, parse_blocks, render_fallback, sanitize_blocks,
};
use ko_kernel::*;
use ko_models::{
    ChatModel, ChatRequest, ChatResponse, ModelError, ModelSet, OpenAiCompatChat, ProviderInfo,
    Purpose,
};
use serde_json::{Value, json};

fn eval_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../evals/0206-blocks")
}

/// Counts calls, refuses past the cap and keeps the last composer prompt and raw reply.
struct Wrapped {
    inner: OpenAiCompatChat,
    calls: Arc<AtomicUsize>,
    cap: usize,
    last_answer: Mutex<Option<(String, Value)>>,
}

#[async_trait]
impl ChatModel for Wrapped {
    fn info(&self) -> ProviderInfo {
        self.inner.info()
    }

    async fn chat(&self, request: ChatRequest) -> Result<ChatResponse, ModelError> {
        if self.calls.fetch_add(1, Ordering::SeqCst) >= self.cap {
            return Err(ModelError::NotPermitted(
                "the eval's call cap is reached".into(),
            ));
        }
        let purpose = request.purpose;
        let prompt = request
            .messages
            .first()
            .map(|m| m.content.clone())
            .unwrap_or_default();
        let resp = self.inner.chat(request).await?;
        if purpose == Purpose::Answer {
            let raw = resp
                .json
                .clone()
                .unwrap_or_else(|| serde_json::from_str(&resp.text).unwrap_or(Value::Null));
            *self.last_answer.lock().unwrap() = Some((prompt, raw));
        }
        Ok(resp)
    }
}

/// `[n] (kind, probability p) statement` lines of the composer's prompt.
fn numbered(prompt: &str) -> BTreeMap<usize, String> {
    prompt
        .lines()
        .filter_map(|l| {
            let rest = l.strip_prefix('[')?;
            let close = rest.find(']')?;
            let n: usize = rest[..close].parse().ok()?;
            let stmt = rest[close + 1..].split_once(") ")?.1;
            Some((n, stmt.to_owned()))
        })
        .collect()
}

/// Whether `plain` (lowercase, without commas) shows the figure `e`, in the magnitude it is
/// written in the statements or scaled by a thousand or a million (`4.1` as `4100000`).
fn shows(plain: &str, e: &str) -> bool {
    let e = e.to_lowercase();
    plain.contains(&e)
        || e.parse::<f64>().is_ok_and(|n| {
            [1e3, 1e6, 1e9]
                .iter()
                .any(|m| plain.contains(&format!("{}", (n * m).round() as i64)))
        })
}

/// The figures the question itself carries, and those of the cited statements, are allowed in the
/// prose; the figures of the blocks were checked by the server (their fallbacks are not read here)
/// but every figure of `expect` must show somewhere.
fn numbers_right(
    prose: &str,
    shown: &str,
    question: &str,
    cited: &[String],
    expect: &[String],
) -> (bool, Vec<String>) {
    let mut allowed: Vec<String> = numbers_in(question);
    for s in cited {
        allowed.extend(numbers_in(s));
    }
    let mut bad: Vec<String> = numbers_in(prose)
        .into_iter()
        .filter(|n| !allowed.contains(n))
        .collect();
    let plain = shown.replace(',', "").to_lowercase();
    for e in expect {
        if !shows(&plain, e) {
            bad.push(format!("missing {e}"));
        }
    }
    (bad.is_empty(), bad)
}

#[tokio::test]
#[ignore = "calls a real model; run by hand (see the module docs)"]
async fn blocks_against_a_real_model() {
    let base = std::env::var("KO_EVAL_BLOCKS_BASE").unwrap();
    let model = std::env::var("KO_EVAL_BLOCKS_MODEL").unwrap();
    let thinking = match std::env::var("KO_EVAL_BLOCKS_THINKING").ok().as_deref() {
        Some("off") => Some(false),
        Some("on") => Some(true),
        _ => None,
    };
    let cap: usize = std::env::var("KO_EVAL_BLOCKS_CAP")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(150);
    let reps: usize = std::env::var("KO_EVAL_BLOCKS_REPS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(1);
    let only = std::env::var("KO_EVAL_BLOCKS_ONLY").ok();
    let out_path = std::env::var("KO_EVAL_BLOCKS_OUT").unwrap();
    let dir = eval_dir();
    let context: Value =
        serde_json::from_str(&std::fs::read_to_string(dir.join("context.json")).unwrap()).unwrap();
    let questions: Vec<Value> =
        serde_json::from_str(&std::fs::read_to_string(dir.join("questions.json")).unwrap())
            .unwrap();

    let calls = Arc::new(AtomicUsize::new(0));
    // A placeholder key: the session's proxy adds the credential.
    let inner = OpenAiCompatChat::new(base.clone(), Some("placeholder".into()), model.clone())
        .thinking(thinking);
    let chat = Arc::new(Wrapped {
        inner,
        calls: calls.clone(),
        cap,
        last_answer: Mutex::new(None),
    });
    let t = T::scripted(json!({}), json!({})).await;
    let engine = AnswerEngine::new(
        t.graph.clone(),
        ModelSet::offline(chat.clone()),
        AnswerConfig::default(),
    );
    for e in context["entities"].as_array().unwrap() {
        let node = t
            .node(e["type"].as_str().unwrap(), e["name"].as_str().unwrap())
            .await;
        for c in e["claims"].as_array().unwrap() {
            let kind = if c["kind"] == "perception" {
                ClaimKind::Perception
            } else {
                ClaimKind::Fact
            };
            t.claim_full(
                node,
                ClaimObject::Value(json!(1)),
                c["statement"].as_str().unwrap(),
                c["p"].as_f64().unwrap(),
                kind,
                &[],
                &[],
            )
            .await;
        }
    }
    let asker = t.add_person("Grace Hopper", &["member"]).await;

    let mut results = Vec::new();
    for q in &questions {
        let id = q["id"].as_str().unwrap();
        if only
            .as_deref()
            .is_some_and(|o| !o.split(',').any(|x| x == id))
        {
            continue;
        }
        let question = q["question"].as_str().unwrap();
        let expect_block = q["expect_block"].as_str().unwrap();
        let expect: Vec<String> = q["expect"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect();
        for rep in 0..reps {
            *chat.last_answer.lock().unwrap() = None;
            let sink = CollectSteps::new();
            let outcome = engine
                .ask_read_only(&t.ctx(asker), question, &sink, ts())
                .await;
            let raw = chat.last_answer.lock().unwrap().take();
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
            // What the model wrote, run through the server's pass again.
            let mut written = Vec::new();
            let mut raw_text = String::new();
            if let Some((prompt, reply)) = &raw {
                raw_text = reply["answer"].as_str().unwrap_or_default().to_owned();
                let statements = numbered(prompt);
                let used: BTreeMap<usize, String> = reply["used"]
                    .as_array()
                    .map(|a| {
                        a.iter()
                            .filter_map(Value::as_u64)
                            .filter_map(|n| {
                                let n = n as usize;
                                statements.get(&n).map(|s| (n, s.clone()))
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                for n in sanitize_blocks(&raw_text, &used, true).notes {
                    written.push(json!({
                        "type": n.kind,
                        "valid_as_written": n.valid_as_written,
                        "outcome": match &n.outcome {
                            BlockOutcome::Kept { .. } => "kept".to_owned(),
                            BlockOutcome::Fallback(w) => format!("fallback: {w}"),
                            BlockOutcome::Removed(w) => format!("removed: {w}"),
                        },
                    }));
                }
            }
            // What the server returned.
            let segs = parse_blocks(&text);
            let returned: Vec<&str> = segs
                .iter()
                .filter_map(|s| match s {
                    Segment::Block(b) => Some(b.type_name()),
                    _ => None,
                })
                .collect();
            let prose: String = segs
                .iter()
                .filter_map(|s| match s {
                    Segment::Markdown(m) => Some(m.clone()),
                    _ => None,
                })
                .collect();
            let visible: String = segs
                .iter()
                .map(|s| match s {
                    Segment::Markdown(m) => m.clone(),
                    Segment::Block(b) => format!("\n{}\n", render_fallback(b)),
                    Segment::Rejected { raw, .. } => raw.clone(),
                })
                .collect();
            // A block replaces the list it would repeat: a list or table right after a block whose
            // figures are all the block's is a repeat.
            let mut repeats = false;
            for pair in segs.windows(2) {
                if let [Segment::Block(b), Segment::Markdown(m)] = pair {
                    let block_numbers = numbers_in(&render_fallback(b));
                    let after = numbers_in(m);
                    let structured = m.lines().any(|l| {
                        let t = l.trim_start();
                        t.starts_with("- ") || t.starts_with('|') || t.starts_with("1. ")
                    });
                    repeats |= structured
                        && !after.is_empty()
                        && after.iter().all(|n| block_numbers.contains(n));
                }
            }
            let r = check_voice(&text);
            let answered = kind == "answered";
            let (right, bad) = if answered {
                numbers_right(&prose, &visible, question, &cited, &expect)
            } else {
                (true, Vec::new())
            };
            results.push(json!({
                "id": id, "rep": rep, "shape": q["shape"], "question": question,
                "expect_block": expect_block, "outcome": kind,
                "raw_answer": raw_text, "written": written,
                "answer": text, "returned_blocks": returned,
                "words": r.words, "repeats_block": repeats, "block_first": r.block_first, "well_formed": r.well_formed(),
                "malformed": r.malformed, "numbers_right": right, "number_problems": bad,
            }));
            println!(
                "{id} rep {rep}: {kind}, blocks {returned:?}, written {}",
                written.len()
            );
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
